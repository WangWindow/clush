//! Per-subscription schedules and the background updater.

use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::num::NonZeroU32;
use std::os::unix::fs::OpenOptionsExt;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::core::CoreState;
use crate::engine::Engine;
use crate::subscriptions::Subscription;
use crate::util::now_unix;

/// The schedule is retained while automatic updates are disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AutoUpdate {
    pub enabled: bool,
    #[serde(flatten)]
    pub schedule: Schedule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Schedule {
    IntervalMinutes(NonZeroU32),
    DailyAt(LocalTime),
}

impl Default for Schedule {
    fn default() -> Self {
        Self::IntervalMinutes(NonZeroU32::new(360).unwrap())
    }
}

/// Minute of the day in the updater's local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LocalTime(u16);

impl FromStr for LocalTime {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        if let Some((hour, minute)) = value.split_once(':')
            && hour.len() == 2
            && minute.len() == 2
            && hour
                .bytes()
                .chain(minute.bytes())
                .all(|b| b.is_ascii_digit())
            && let (Ok(hour @ 0..24), Ok(minute @ 0..60)) =
                (hour.parse::<u16>(), minute.parse::<u16>())
        {
            return Ok(Self(hour * 60 + minute));
        }
        bail!("expected a local time in HH:MM format (00:00-23:59)")
    }
}

impl TryFrom<String> for LocalTime {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self> {
        value.parse()
    }
}

impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60, self.0 % 60)
    }
}

impl From<LocalTime> for String {
    fn from(value: LocalTime) -> Self {
        value.to_string()
    }
}

impl FromStr for Schedule {
    type Err = anyhow::Error;

    fn from_str(input: &str) -> Result<Self> {
        let input = input.trim();
        if input.contains(':') {
            Ok(Self::DailyAt(input.parse()?))
        } else if let Ok(minutes) = input.parse() {
            Ok(Self::IntervalMinutes(minutes))
        } else {
            bail!("enter a positive number of minutes or HH:MM")
        }
    }
}

impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IntervalMinutes(minutes) => write!(f, "{minutes}"),
            Self::DailyAt(time) => write!(f, "{time}"),
        }
    }
}

impl fmt::Display for AutoUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.enabled {
            return f.write_str("off");
        }
        match self.schedule {
            Schedule::IntervalMinutes(minutes) => write!(f, "{minutes}m"),
            Schedule::DailyAt(time) => write!(f, "{time}"),
        }
    }
}

impl AutoUpdate {
    fn due(self, updated_at: i64, now: i64) -> bool {
        if !self.enabled || now < updated_at {
            return false;
        }
        match self.schedule {
            Schedule::IntervalMinutes(minutes) => {
                now.saturating_sub(updated_at) >= i64::from(minutes.get()) * 60
            }
            Schedule::DailyAt(time) => {
                let Some((year, day, minute)) = local_minute(now) else {
                    return false;
                };
                // Compare civil times so the repeated hour at the end of DST
                // cannot cause a second successful refresh on the same day.
                minute >= time.0
                    && local_minute(updated_at).is_some_and(|last| last < (year, day, time.0))
            }
        }
    }
}

fn local_minute(unix: i64) -> Option<(i32, i32, u16)> {
    let timestamp = unix as _;
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r writes a complete tm to the supplied buffer on success.
    let tm = unsafe {
        if libc::localtime_r(&timestamp, tm.as_mut_ptr()).is_null() {
            return None;
        }
        tm.assume_init()
    };
    Some((tm.tm_year, tm.tm_yday, (tm.tm_hour * 60 + tm.tm_min) as u16))
}

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const RETRY_DELAY: Duration = Duration::from_secs(300);

/// Called under the home lock by both the launcher and the worker.
pub(crate) fn try_lock_worker(paths: &Paths) -> Result<Option<File>> {
    let worker = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(paths.home.join(".auto-update.lock"))?;
    match worker.try_lock() {
        Ok(()) => Ok(Some(worker)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

fn active_schedules(engine: &Engine) -> Result<Option<(CoreState, Vec<Subscription>)>> {
    let Some(core) = engine.live_core_state() else {
        return Ok(None);
    };
    let mut subs = engine.subscriptions()?.subscriptions;
    subs.retain(|s| s.auto_update.enabled);
    Ok((!subs.is_empty()).then_some((core, subs)))
}

fn still_current(engine: &Engine, core: &CoreState, sub: &Subscription) -> Result<bool> {
    Ok(engine
        .live_core_state()
        .is_some_and(|live| live.pid == core.pid && live.start_ticks == core.start_ticks)
        && engine.subscriptions()?.subscriptions.iter().any(|current| {
            current.id == sub.id
                && current.url == sub.url
                && current.auto_update == sub.auto_update
                && current.updated_at == sub.updated_at
        }))
}

/// Only one worker per home may issue downloads, even across rapid restarts.
pub(crate) fn run(engine: &Engine) -> Result<()> {
    let home_lock = engine.lock()?;
    let Some(worker) = try_lock_worker(&engine.paths)? else {
        return Ok(());
    };
    drop(home_lock);
    let mut failures = HashMap::new();
    loop {
        let Some((core, subs)) = active_schedules(engine)? else {
            if !engine.paths.home.is_dir() {
                return Ok(());
            }
            // Serialize the final check and lock release with starts and enables.
            let _lock = engine.lock()?;
            if active_schedules(engine)?.is_some() {
                continue;
            }
            drop(worker);
            return Ok(());
        };
        let now = Instant::now();
        failures.retain(|_, (_, retry_at)| now < *retry_at);
        for sub in subs {
            if !sub.auto_update.due(sub.updated_at, now_unix())
                || failures
                    .get(&sub.id)
                    .is_some_and(|(settings, _)| *settings == sub.auto_update)
                || !still_current(engine, &core, &sub)?
            {
                continue;
            }
            // Keep URLs and provider responses out of the shared core log.
            match engine.refresh_subscription(&sub, Some(&core)) {
                Ok(_) => {
                    failures.remove(&sub.id);
                    eprintln!("clush: auto-updated subscription [{}]", sub.id);
                }
                Err(_) if !still_current(engine, &core, &sub)? => continue,
                Err(_) => {
                    eprintln!("clush: auto-update failed for [{}], retry in 5 min", sub.id);
                    failures.insert(sub.id, (sub.auto_update, Instant::now() + RETRY_DELAY));
                }
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_subscriptions_default_to_disabled_and_new_schedules_round_trip() {
        let old = "id = 'old'\nname = 'Legacy'\nurl = 'file:///tmp/test'\n";
        let mut sub: crate::subscriptions::Subscription = toml::from_str(old).unwrap();
        assert!(!sub.auto_update.enabled);
        assert_eq!(sub.auto_update.schedule.to_string(), "360");
        assert!(!sub.auto_update.due(0, 86_400));
        for value in ["00:00", "23:59", "12:34", "1", "1440"] {
            sub.auto_update = AutoUpdate {
                enabled: true,
                schedule: value.parse().unwrap(),
            };
            let text = toml::to_string_pretty(&sub).unwrap();
            let saved: crate::subscriptions::Subscription = toml::from_str(&text).unwrap();
            assert_eq!(saved.auto_update, sub.auto_update);
            assert_eq!(saved.auto_update.schedule.to_string(), value);
        }
        for value in [
            "0", "-10", "1:00", "12:1", "24:00", "12:60", "12:00:00", "０:00", "",
        ] {
            assert!(value.parse::<Schedule>().is_err(), "{value}");
        }
        let bad = format!("{old}[auto_update]\nenabled = true\ninterval_minutes = 0\n");
        assert!(toml::from_str::<crate::subscriptions::Subscription>(&bad).is_err());
    }

    #[test]
    fn interval_is_measured_from_the_last_success() {
        let settings = AutoUpdate {
            enabled: true,
            schedule: "10".parse().unwrap(),
        };
        assert!(!settings.due(1000, 999));
        assert!(!settings.due(1000, 1599));
        assert!(settings.due(1000, 1600));
        assert!(settings.due(1000, 4000));
        assert!(!settings.due(4000, 4001));
    }

    #[test]
    fn daily_updates_use_the_local_clock_and_catch_up_once() {
        // Pick an ordinary local midday without changing the process time zone.
        let now = (0..24)
            .map(|h| 1_700_000_000 + h * 3600)
            .find(|&t| local_minute(t).unwrap().2 / 60 == 12)
            .unwrap();
        let minute = local_minute(now).unwrap().2;
        let settings = AutoUpdate {
            enabled: true,
            schedule: Schedule::DailyAt(LocalTime(minute)),
        };
        assert!(!settings.due(now - 86_400, now - 60));
        assert!(settings.due(now - 60, now));
        assert!(settings.due(now - 86_400, now + 3600));
        assert!(!settings.due(now, now + 3600));
        assert!(settings.due(now + 3600, now + 90_000));
    }
}
