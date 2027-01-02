//! High-level orchestration: subscriptions, overrides, geo data, core lifecycle
//! and proxy operations. Every mutating method takes the home lock, so the CLI,
//! the TUI workers and concurrent invocations cannot corrupt state or race the
//! core process.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::api::{ApiClient, ConfigsView, DelayOutcome, VersionInfo};
use crate::auto_update::AutoUpdate;
use crate::config::{AppConfig, Paths, ProxyMode, default_home, ensure_home, split_host_port};
use crate::converter::normalize_bytes;
use crate::core::{
    self, CoreState, load_state, log_tail_text, make_state, remove_state, resolve_core, rotate_log,
    save_state, spawn_detached, spawn_foreground, state_matches_process, terminate_core,
    test_config, wait_for_api,
};
use crate::geo::{
    GeoEntry, GeoFile, GeoMeta, GeoTarget, all_geo_files, files_for, geo_path, validate_geo_payload,
};
use crate::http::{fetch_bytes, install_crypto_provider};
use crate::merge::{RuntimePlan, RuntimeSummary, prepare_runtime};
use crate::node_overrides::{NodeOverrides, normalize_mask_list};
use crate::overrides::{OverrideMode, Overrides, validate_rule};
use crate::subscriptions::{
    MAX_SUBSCRIPTION_BYTES, SnapshotInfo, Subscription, SubscriptionsFile, derive_name,
    load_snapshot, parse_snapshot_bytes, snapshot_matches, validate_subscription_url,
};
use crate::system_proxy::{self, ShellKind, SystemProxyStatus};
use crate::util::{HomeLock, atomic_write, atomic_write_str, now_unix, validate_display_name};

/// Downloaded geo databases are capped at 128 MiB each.
pub const MAX_GEO_BYTES: usize = 128 * 1024 * 1024;
const SUBSCRIPTION_TIMEOUT: Duration = Duration::from_secs(60);
const GEO_TIMEOUT: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------
// Public result types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StartOutcome {
    pub already_running: bool,
    pub state: CoreState,
    pub version: VersionInfo,
    pub system_proxy: SystemProxyStatus,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct StopOutcome {
    pub was_running: bool,
    pub stale_cleaned: bool,
    pub pid: Option<i32>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RestartOutcome {
    pub stop: StopOutcome,
    pub start: StartOutcome,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum TunChange {
    /// The requested preference was already stored.
    Unchanged,
    /// The preference was saved; the core is stopped and will apply it next start.
    Saved,
    /// The preference was saved, but a foreground-managed core (for example a
    /// systemd unit) must be restarted to apply it.
    RestartRequired,
    /// A detached core was restarted with the new TUN setting.
    Restarted(Box<StartOutcome>),
}

impl TunChange {
    pub fn restarted(&self) -> Option<&StartOutcome> {
        match self {
            Self::Restarted(outcome) => Some(outcome.as_ref()),
            _ => None,
        }
    }

    pub fn restart_required(&self) -> bool {
        matches!(self, Self::RestartRequired)
    }
}

#[derive(Debug, Clone)]
pub struct ForegroundOutcome {
    pub pid: i32,
    pub success: bool,
    pub code: Option<i32>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RemoveOutcome {
    pub removed: Subscription,
    pub new_active: Option<Subscription>,
    pub stopped_core: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeMaskOutcome {
    pub subscription_id: String,
    pub subscription_name: String,
    /// Total number of masked node names after this change.
    pub masked: usize,
    pub changed: bool,
    pub active: bool,
    pub reloaded: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeoUpdated {
    pub filename: String,
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct GeoUpdateOutcome {
    pub updated: Vec<GeoUpdated>,
    pub restarted_core: bool,
    /// True when the running core is foreground-managed (e.g. systemd) and
    /// must be restarted externally to load the new databases.
    pub restart_required: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeoStatus {
    pub key: String,
    pub filename: String,
    pub exists: bool,
    pub size: u64,
    pub updated_at: i64,
    pub source_url: Option<String>,
    pub configured_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeView {
    pub name: String,
    pub kind: String,
    pub selected: bool,
    pub delay: Option<u32>,
    pub alive: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub name: String,
    pub kind: String,
    pub now: Option<String>,
    pub nodes: Vec<NodeView>,
}

#[derive(Debug, Clone)]
pub struct TestOptions {
    pub url: String,
    pub timeout_ms: u64,
    pub concurrency: usize,
}

impl TestOptions {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            url: cfg.test.url.clone(),
            timeout_ms: cfg.test.timeout_ms,
            concurrency: cfg.test.concurrency,
        }
    }

    pub fn with_overrides(
        cfg: &AppConfig,
        url: Option<String>,
        timeout_ms: Option<u64>,
        concurrency: Option<usize>,
    ) -> Result<Self> {
        let mut opts = Self::from_config(cfg);
        if let Some(u) = url {
            let u = u.trim().to_string();
            opts.url = u;
        }
        if let Some(t) = timeout_ms {
            opts.timeout_ms = t;
        }
        if let Some(c) = concurrency {
            opts.concurrency = c;
        }
        opts.validate()?;
        Ok(opts)
    }

    fn validate(&self) -> Result<()> {
        crate::config::validate_http_url("test URL", &self.url)?;
        if !(100..=60_000).contains(&self.timeout_ms) {
            bail!("test timeout must be between 100 and 60000 ms");
        }
        if !(1..=64).contains(&self.concurrency) {
            bail!("test concurrency must be between 1 and 64");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusInfo {
    pub home: PathBuf,
    pub core_path: Option<PathBuf>,
    pub core_banner: Option<String>,
    pub core_error: Option<String>,
    pub running: bool,
    pub stale_state: Option<CoreState>,
    pub state: Option<CoreState>,
    pub api_version: Option<String>,
    pub api_error: Option<String>,
    pub active_tun: Option<bool>,
    pub active_allow_lan: Option<bool>,
    pub active_mixed_port: Option<u16>,
    pub mode: ProxyMode,
    pub mixed_port: u16,
    pub allow_lan: bool,
    pub desired_tun: bool,
    pub active_subscription: Option<Subscription>,
    pub system_proxy: SystemProxyStatus,
    pub runtime_present: bool,
    pub runtime_summary: Option<RuntimeSummary>,
    pub runtime_error: Option<String>,
    pub geo: Vec<GeoStatus>,
}

#[derive(Debug, Clone)]
pub struct SubscriptionDetails {
    pub subscription: Subscription,
    pub active: bool,
    pub snapshot: SnapshotInfo,
}

// ---------------------------------------------------------------------------
// File backup used for transactional edits
// ---------------------------------------------------------------------------

struct FileBackup {
    path: PathBuf,
    old: Option<Vec<u8>>,
}

impl FileBackup {
    fn capture(path: &Path) -> Result<Self> {
        let old = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("backing up {}", path.display())),
        };
        Ok(Self {
            path: path.to_path_buf(),
            old,
        })
    }

    fn restore(&self) -> Result<()> {
        match &self.old {
            Some(bytes) => atomic_write(&self.path, bytes, 0o600),
            None => remove_if_present(&self.path),
        }
    }
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Engine {
    pub paths: Paths,
    core_override: Option<PathBuf>,
    worker_program: Option<PathBuf>,
}

impl Engine {
    /// Open (and initialise if needed) the data directory.
    pub fn new(home: impl Into<PathBuf>, core_override: Option<PathBuf>) -> Result<Self> {
        install_crypto_provider();
        let home = home.into();
        ensure_home(&home)?;
        let home = fs::canonicalize(&home).unwrap_or(home);
        let paths = Paths::new(home);
        // Creates config.toml on first use and validates it.
        let _ = AppConfig::load_or_init(&paths)?;
        Ok(Self {
            paths,
            core_override,
            worker_program: None,
        })
    }

    /// Allow the CLI and TUI to launch a detached updater using the clush binary.
    pub fn with_auto_update_worker(mut self, program: impl Into<PathBuf>) -> Self {
        self.worker_program = Some(program.into());
        self
    }

    /// Open the default data directory (`$CLUSH_HOME` or XDG config).
    pub fn open_default(core_override: Option<PathBuf>) -> Result<Self> {
        Self::new(default_home(), core_override)
    }

    pub fn lock(&self) -> Result<HomeLock> {
        HomeLock::acquire(&self.paths.home)
    }

    pub fn config(&self) -> Result<AppConfig> {
        let cfg = AppConfig::load(&self.paths)?;
        if cfg.proxy.secret.trim().is_empty() {
            bail!("proxy.secret was cleared; reopen clush to generate a new secret");
        }
        Ok(cfg)
    }

    pub fn subscriptions(&self) -> Result<SubscriptionsFile> {
        SubscriptionsFile::load(&self.paths)
    }

    pub fn overrides(&self) -> Result<Overrides> {
        Overrides::load(&self.paths)
    }

    fn api_client_default(&self, state: &CoreState) -> ApiClient {
        ApiClient::new(&state.api_addr, &state.secret).with_timeout(Duration::from_secs(6))
    }

    fn owns_core(&self, state: &CoreState) -> bool {
        Path::new(&state.config_path) == self.paths.runtime_config() && state_matches_process(state)
    }

    /// Return the verified running core, if any. Never mutates files.
    pub fn live_core_state(&self) -> Option<CoreState> {
        match load_state(&self.paths) {
            Ok(Some(state)) if self.owns_core(&state) => Some(state),
            _ => None,
        }
    }

    /// Raw state file contents, even if stale or unreadable.
    pub fn stored_state(&self) -> Result<Option<CoreState>> {
        load_state(&self.paths)
    }

    fn running_api(&self) -> Result<(CoreState, ApiClient)> {
        let state = self
            .live_core_state()
            .ok_or_else(|| anyhow!("core is not running (start it with `clush start`)"))?;
        let api = self.api_client_default(&state);
        Ok((state, api))
    }

    /// Remove stale/unreadable state before a lifecycle operation.
    fn cleanup_state_locked(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        match load_state(&self.paths) {
            Ok(Some(state)) => {
                if !self.owns_core(&state) {
                    remove_state(&self.paths);
                    warnings.push(format!(
                        "removed stale core state (pid {} is no longer our core)",
                        state.pid
                    ));
                }
            }
            Ok(None) => {}
            Err(e) => {
                remove_state(&self.paths);
                warnings.push(format!("removed unreadable core state: {e}"));
            }
        }
        warnings
    }

    // -----------------------------------------------------------------------
    // Runtime plan / build
    // -----------------------------------------------------------------------

    /// Build the runtime YAML in memory for the given state (no files written).
    pub fn plan_runtime(
        &self,
        cfg: &AppConfig,
        meta: &SubscriptionsFile,
        overrides: &Overrides,
    ) -> Result<(String, RuntimeSummary)> {
        self.prepare_plan(cfg, meta, overrides)?.render()
    }

    fn prepare_plan(
        &self,
        cfg: &AppConfig,
        meta: &SubscriptionsFile,
        overrides: &Overrides,
    ) -> Result<RuntimePlan> {
        let active_id = meta.active.as_deref().ok_or_else(|| {
            anyhow!("no active subscription; add one with `clush sub add --name <NAME> <URL>`")
        })?;
        let sub = meta
            .subscriptions
            .iter()
            .find(|s| s.id == active_id)
            .ok_or_else(|| anyhow!("active subscription `{active_id}` is missing from metadata"))?;
        let snapshot_path = self.paths.snapshot(&sub.id);
        let (base, _) = load_snapshot(&snapshot_path)?;
        let node_ov = NodeOverrides::load(&self.paths)?;
        self.plan_runtime_with_masks(cfg, overrides, sub, base, node_ov.masks_for(&sub.id))
    }

    fn plan_runtime_with_masks(
        &self,
        cfg: &AppConfig,
        overrides: &Overrides,
        sub: &Subscription,
        base: serde_yaml::Value,
        masks: &[String],
    ) -> Result<RuntimePlan> {
        let mut plan = prepare_runtime(cfg, &sub.name, base, overrides, masks)?;
        plan.summary.subscription = sub.id.clone();
        Ok(plan)
    }

    /// Build a runtime plan from in-memory snapshot bytes (used before the
    /// snapshot is committed to disk, e.g. add/update/edit).
    fn plan_runtime_with_bytes(
        &self,
        cfg: &AppConfig,
        overrides: &Overrides,
        sub: &Subscription,
        bytes: &[u8],
        masks: &[String],
    ) -> Result<(String, RuntimeSummary)> {
        let (base, _) = parse_snapshot_bytes(bytes)?;
        self.plan_runtime_with_masks(cfg, overrides, sub, base, masks)?
            .render()
    }

    /// Plan using the current files on disk.
    pub fn current_plan(&self) -> Result<Option<(String, RuntimeSummary)>> {
        let cfg = self.config()?;
        self.current_plan_with_config(&cfg)
    }

    fn write_runtime_yaml(&self, yaml: &str) -> Result<()> {
        atomic_write_str(&self.paths.runtime_config(), yaml, 0o600)
    }

    /// Regenerate runtime/config.yaml from the current files.
    pub fn ensure_runtime_config(&self) -> Result<RuntimeSummary> {
        let _lock = self.lock()?;
        let (yaml, summary) = self.current_plan()?.ok_or_else(|| {
            anyhow!("no active subscription; add one with `clush sub add --name <NAME> <URL>`")
        })?;
        self.write_runtime_yaml(&yaml)?;
        Ok(summary)
    }

    /// Back up the files a locked operation will change. Supplying a plan
    /// additionally backs up, writes and hot-reloads the runtime config.
    fn commit_change_locked<T>(
        &self,
        operation: &str,
        files: &[PathBuf],
        plan: Option<(String, RuntimeSummary)>,
        write_files: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let runtime = self.paths.runtime_config();
        let backups = files
            .iter()
            .chain(plan.as_ref().map(|_| &runtime))
            .map(|path| FileBackup::capture(path))
            .collect::<Result<Vec<_>>>()?;
        let mut reload = None;
        let result = write_files().and_then(|output| {
            if let Some((yaml, _)) = plan {
                self.write_runtime_yaml(&yaml)?;
                if let Some(state) = self.live_core_state() {
                    let api = reload.insert(self.api_client_default(&state));
                    api.reload_config(&runtime.to_string_lossy())
                        .context("reloading the running core failed")?;
                }
            }
            Ok(output)
        });
        let error = match result {
            Ok(output) => return Ok(output),
            Err(error) => error,
        };

        let mut failures = Vec::new();
        for backup in backups.iter().rev() {
            if let Err(e) = backup.restore() {
                failures.push(format!("{}: {e:#}", backup.path.display()));
            }
        }
        if !failures.is_empty() {
            return Err(error.context(format!(
                "{operation}: rollback incomplete ({})",
                failures.join(", ")
            )));
        }
        if let Some(api) = reload
            && let Err(e) = api.reload_config(&runtime.to_string_lossy())
        {
            return Err(error.context(format!(
                "{operation}: files rolled back, reloading previous configuration failed: {e}"
            )));
        }
        Err(error.context(format!("{operation} was rolled back")))
    }

    // -----------------------------------------------------------------------
    // Core lifecycle
    // -----------------------------------------------------------------------

    pub fn resolve_core_path(&self, cfg: &AppConfig) -> Result<PathBuf> {
        resolve_core(self.core_override.as_deref(), cfg, &self.paths)
    }

    /// Resolve the core and return its `-v` banner.
    pub fn core_info(&self, cfg: &AppConfig) -> Result<(PathBuf, String)> {
        let path = self.resolve_core_path(cfg)?;
        let banner = core::core_version(&path)?;
        Ok((path, banner))
    }

    /// Validate the current runtime plan with `<core> -t` without touching the
    /// running core or its runtime config file.
    pub fn validate_current(&self) -> Result<RuntimeSummary> {
        let cfg = self.config()?;
        let (yaml, summary) = self.current_plan_with_config(&cfg)?.ok_or_else(|| {
            anyhow!("no active subscription; add one with `clush sub add --name <NAME> <URL>`")
        })?;
        let core_path = self.resolve_core_path(&cfg)?;
        // TUN privilege problems do not invalidate the config itself; they are
        // reported when starting. Here we only test mihomo parsing.
        let tmp = self
            .paths
            .runtime_dir()
            .join(format!("validate-{}.yaml", crate::util::random_hex(12)));
        atomic_write_str(&tmp, &yaml, 0o600)?;
        let timeout = Duration::from_secs((cfg.core.startup_timeout_secs * 8).max(60));
        let result = test_config(&core_path, &self.paths, &tmp, timeout);
        let _ = fs::remove_file(&tmp);
        result?;
        Ok(summary)
    }

    fn check_ports(&self, cfg: &AppConfig) -> Result<()> {
        let ctrl_host = split_host_port(&cfg.proxy.controller)
            .map(|(h, _)| h)
            .context("invalid proxy.controller")?;
        check_bind(
            ctrl_host,
            split_host_port(&cfg.proxy.controller)
                .map(|(_, p)| p.parse::<u16>().unwrap_or(0))
                .unwrap_or(0),
            "controller",
        )?;
        check_bind(
            cfg.proxy.bind_address.trim(),
            cfg.proxy.mixed_port,
            "mixed proxy",
        )?;
        Ok(())
    }

    fn preflight_locked(&self, cfg: &AppConfig) -> Result<(PathBuf, String, RuntimeSummary)> {
        let core_path = self.resolve_core_path(cfg)?;
        if cfg.tun.enable {
            core::check_tun_privileges_for(Some(&core_path))?;
        }
        let (yaml, summary) = self.current_plan_with_config(cfg)?.ok_or_else(|| {
            anyhow!("no active subscription; add one with `clush sub add --name <NAME> <URL>`")
        })?;
        self.write_runtime_yaml(&yaml)?;
        let banner = core::core_version(&core_path)?;
        self.check_ports(cfg)?;
        let test_timeout = Duration::from_secs((cfg.core.startup_timeout_secs * 8).max(60));
        test_config(
            &core_path,
            &self.paths,
            &self.paths.runtime_config(),
            test_timeout,
        )?;
        Ok((core_path, banner, summary))
    }

    fn current_plan_with_config(
        &self,
        cfg: &AppConfig,
    ) -> Result<Option<(String, RuntimeSummary)>> {
        let meta = self.subscriptions()?;
        let ov = self.overrides()?;
        if meta.active().is_none() {
            return Ok(None);
        }
        Ok(Some(self.plan_runtime(cfg, &meta, &ov)?))
    }

    fn apply_startup_system_proxy(
        &self,
        cfg: &AppConfig,
        warnings: &mut Vec<String>,
    ) -> SystemProxyStatus {
        if cfg.system_proxy.enable {
            match system_proxy::apply(cfg, &self.paths) {
                Ok(st) => st,
                Err(e) => {
                    warnings.push(format!("system proxy was not applied: {e}"));
                    system_proxy::status(cfg, &self.paths)
                }
            }
        } else {
            if let Err(e) = system_proxy::deactivate(&self.paths) {
                warnings.push(format!("system proxy cleanup: {e}"));
            }
            system_proxy::status(cfg, &self.paths)
        }
    }

    /// Start the core in the background (detached). Idempotent: if it is already
    /// running, returns the existing state with `already_running = true`.
    pub fn start_core(&self) -> Result<StartOutcome> {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        if let Some(live) = self.live_core_state() {
            let probe = ApiClient::new(&live.api_addr, &live.secret)
                .with_timeout(Duration::from_millis(800));
            let version = probe.version().unwrap_or(VersionInfo {
                meta: true,
                version: live.version.clone(),
            });
            let mut warnings = Vec::new();
            let st = system_proxy::status(&cfg, &self.paths);
            let sp = if cfg.system_proxy.enable && !st.active {
                match system_proxy::apply(&cfg, &self.paths) {
                    Ok(s) => s,
                    Err(e) => {
                        warnings.push(format!("system proxy was not applied: {e}"));
                        system_proxy::status(&cfg, &self.paths)
                    }
                }
            } else {
                st
            };
            self.start_auto_updates_locked(&mut warnings);
            return Ok(StartOutcome {
                already_running: true,
                state: live,
                version,
                system_proxy: sp,
                warnings,
            });
        }
        let warnings = self.cleanup_state_locked();
        self.start_detached_locked(&cfg, warnings)
    }

    fn start_detached_locked(
        &self,
        cfg: &AppConfig,
        mut warnings: Vec<String>,
    ) -> Result<StartOutcome> {
        let (core_path, _banner, _summary) = self.preflight_locked(cfg)?;
        rotate_log(&self.paths)?;
        let runtime = self.paths.runtime_config();
        let pid = spawn_detached(&core_path, &self.paths, &runtime)?;
        let mut state = make_state(
            pid,
            true,
            &cfg.proxy.controller,
            &cfg.proxy.secret,
            &core_path,
            &runtime,
            "",
        );
        let probe =
            ApiClient::new(&state.api_addr, &state.secret).with_timeout(Duration::from_millis(600));
        let ready = wait_for_api(
            &probe,
            Some(pid),
            Duration::from_secs(cfg.core.startup_timeout_secs),
        );
        let version = match ready {
            Ok(v) => v,
            Err(e) => {
                let _ = terminate_core(&state, Duration::from_secs(2));
                remove_state(&self.paths);
                let tail = log_tail_text(&self.paths, 14);
                if tail.trim().is_empty() {
                    return Err(e.context("core failed to become ready"));
                }
                return Err(e.context(format!(
                    "core failed to become ready; last lines of core.log:\n{tail}"
                )));
            }
        };
        state.version = version.version.clone();
        if let Err(e) = save_state(&self.paths, &state) {
            let _ = terminate_core(&state, Duration::from_secs(2));
            remove_state(&self.paths);
            return Err(e.context("saving core state failed; the newly started core was stopped"));
        }
        let system_proxy = self.apply_startup_system_proxy(cfg, &mut warnings);
        self.start_auto_updates_locked(&mut warnings);
        Ok(StartOutcome {
            already_running: false,
            state,
            version,
            system_proxy,
            warnings,
        })
    }

    fn stop_core_locked(&self, cfg: &AppConfig) -> Result<StopOutcome> {
        let mut warnings = Vec::new();
        let loaded = match load_state(&self.paths) {
            Ok(s) => s,
            Err(e) => {
                remove_state(&self.paths);
                warnings.push(format!("removed unreadable core state: {e}"));
                None
            }
        };
        let mut was_running = false;
        let mut stale_cleaned = false;
        let mut pid = None;
        if let Some(state) = loaded {
            pid = Some(state.pid);
            if self.owns_core(&state) {
                terminate_core(&state, Duration::from_secs(cfg.core.stop_timeout_secs))?;
                was_running = true;
            } else {
                stale_cleaned = true;
            }
        }
        remove_state(&self.paths);
        if let Err(e) = system_proxy::deactivate(&self.paths) {
            warnings.push(format!("system proxy cleanup failed: {e}"));
        }
        Ok(StopOutcome {
            was_running,
            stale_cleaned,
            pid,
            warnings,
        })
    }

    /// Stop the core (SIGTERM to its process group, then SIGKILL after timeout)
    /// and remove the effective system proxy.
    pub fn stop_core(&self) -> Result<StopOutcome> {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        self.stop_core_locked(&cfg)
    }

    /// Stop (if needed) and start the core detached.
    pub fn restart_core(&self) -> Result<RestartOutcome> {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        let stop = self.stop_core_locked(&cfg)?;
        let mut warnings = stop.warnings.clone();
        let start = self.start_detached_locked(&cfg, Vec::new())?;
        warnings.extend(start.warnings.clone());
        Ok(RestartOutcome {
            stop,
            start,
            warnings,
        })
    }

    /// Run the core attached to this process (systemd `Type=simple`, debugging).
    /// The home lock is only held during setup and cleanup so that another
    /// terminal can still call `clush stop`.
    pub fn run_foreground(&self) -> Result<ForegroundOutcome> {
        let (state, mut child, mut warnings) = {
            let _lock = self.lock()?;
            let cfg = self.config()?;
            if let Some(live) = self.live_core_state() {
                bail!("core is already running (pid {})", live.pid);
            }
            let mut warnings = self.cleanup_state_locked();
            let (core_path, _banner, _summary) = self.preflight_locked(&cfg)?;
            install_foreground_signal_handlers();
            let mut child =
                spawn_foreground(&core_path, &self.paths, &self.paths.runtime_config())?;
            let pid = child.id() as i32;
            let mut state = make_state(
                pid,
                false,
                &cfg.proxy.controller,
                &cfg.proxy.secret,
                &core_path,
                &self.paths.runtime_config(),
                "",
            );
            // Record state early so `status` and `stop` can see the starting core.
            if let Err(e) = save_state(&self.paths, &state) {
                let _ = terminate_core(&state, Duration::from_secs(2));
                remove_state(&self.paths);
                let _ = child.wait();
                return Err(e.context("saving core state failed; foreground core was stopped"));
            }
            let probe = ApiClient::new(&state.api_addr, &state.secret)
                .with_timeout(Duration::from_millis(600));
            let ready = wait_for_api(
                &probe,
                Some(pid),
                Duration::from_secs(cfg.core.startup_timeout_secs),
            );
            let version = match ready {
                Ok(v) => v,
                Err(e) => {
                    let _ = terminate_core(&state, Duration::from_secs(2));
                    remove_state(&self.paths);
                    let _ = child.wait();
                    return Err(e.context("core failed to become ready in foreground mode"));
                }
            };
            state.version = version.version.clone();
            if let Err(e) = save_state(&self.paths, &state) {
                let _ = terminate_core(&state, Duration::from_secs(2));
                remove_state(&self.paths);
                let _ = child.wait();
                return Err(e.context("saving core state failed; foreground core was stopped"));
            }
            let _ = self.apply_startup_system_proxy(&cfg, &mut warnings);
            self.start_auto_updates_locked(&mut warnings);
            eprintln!(
                "clush: core ready (pid {pid}, mihomo {}), press Ctrl-C to stop",
                version.version
            );
            (state, child, warnings)
        };

        let pid = state.pid;
        let mut stop_requested = false;
        let exit_status = loop {
            if let Some(status) = child.try_wait().context("waiting for foreground core")? {
                break status;
            }
            if FOREGROUND_SIGNAL.swap(0, Ordering::SeqCst) != 0 {
                stop_requested = true;
                // SAFETY: our unreaped child still owns this PID.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            thread::sleep(Duration::from_millis(250));
        };

        let _lock = self.lock()?;
        // A concurrent restart may already have installed its own proxy settings.
        if let Some(current) = load_state(&self.paths)?
            && current.pid == pid
            && current.start_ticks == state.start_ticks
        {
            remove_state(&self.paths);
            if let Err(e) = system_proxy::deactivate(&self.paths) {
                warnings.push(format!("system proxy cleanup failed: {e}"));
            }
        }
        use std::os::unix::process::ExitStatusExt;
        let graceful_signal = matches!(
            exit_status.signal(),
            Some(libc::SIGTERM) | Some(libc::SIGINT) | Some(libc::SIGHUP)
        );
        let success = exit_status.success() || stop_requested || graceful_signal;
        let code = exit_status.code();
        Ok(ForegroundOutcome {
            pid,
            success,
            code,
            warnings,
        })
    }

    // -----------------------------------------------------------------------
    // Status
    // -----------------------------------------------------------------------

    fn geo_status_for(&self, cfg: &AppConfig, meta: &GeoMeta) -> Vec<GeoStatus> {
        all_geo_files()
            .into_iter()
            .map(|file| {
                let path = geo_path(&self.paths, file.filename);
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let exists = path.is_file();
                let entry = meta.files.get(file.filename);
                GeoStatus {
                    key: file.key.to_string(),
                    filename: file.filename.to_string(),
                    exists,
                    size,
                    updated_at: entry.map(|e| e.updated_at).unwrap_or(0),
                    source_url: entry.map(|e| e.url.clone()),
                    configured_url: file.url(cfg).to_string(),
                }
            })
            .collect()
    }

    pub fn geo_status(&self) -> Result<Vec<GeoStatus>> {
        let cfg = self.config()?;
        let meta = GeoMeta::load(&self.paths)?;
        Ok(self.geo_status_for(&cfg, &meta))
    }

    /// Collect a comprehensive snapshot for `status`, the TUI and `doctor`.
    /// Set `probe_core` to run `<core> -v` when the core is stopped.
    pub fn status(&self, probe_core: bool) -> Result<StatusInfo> {
        self.status_for(
            &self.config()?,
            &self.subscriptions()?,
            &self.overrides()?,
            probe_core,
        )
    }

    pub(crate) fn status_for(
        &self,
        cfg: &AppConfig,
        meta_file: &SubscriptionsFile,
        ov: &Overrides,
        probe_core: bool,
    ) -> Result<StatusInfo> {
        let geo_meta = GeoMeta::load(&self.paths).unwrap_or_default();

        let raw_state = self.stored_state().ok().flatten();
        let live = raw_state.as_ref().filter(|s| self.owns_core(s)).cloned();
        let stale_state = raw_state.filter(|_| live.is_none());

        let mut api_version = None;
        let mut api_error = None;
        let mut active_tun = None;
        let mut active_allow_lan = None;
        let mut active_mixed_port = None;
        let mut mode = cfg.proxy.mode;

        if let Some(state) = &live {
            let api = ApiClient::new(&state.api_addr, &state.secret)
                .with_timeout(Duration::from_millis(900));
            match api.version() {
                Ok(v) => api_version = Some(v.version),
                Err(e) => api_error = Some(e.to_string()),
            }
            match api.configs() {
                Ok(cfg_view) => apply_configs_view(
                    &cfg_view,
                    &mut mode,
                    &mut active_tun,
                    &mut active_allow_lan,
                    &mut active_mixed_port,
                ),
                Err(e) => {
                    if api_error.is_none() {
                        api_error = Some(e.to_string());
                    }
                }
            }
        }

        let (core_path, core_banner, core_error) = match self.resolve_core_path(cfg) {
            Ok(path) => {
                if probe_core && live.is_none() {
                    match core::core_version(&path) {
                        Ok(banner) => (Some(path), Some(banner), None),
                        Err(e) => (Some(path), None, Some(e.to_string())),
                    }
                } else {
                    (Some(path), None, None)
                }
            }
            Err(e) => (None, None, Some(e.to_string())),
        };

        let runtime_present = self.paths.runtime_config().is_file();
        let (runtime_summary, runtime_error) = match self.prepare_plan(cfg, meta_file, ov) {
            Ok(plan) => (Some(plan.summary), None),
            Err(e) if meta_file.active().is_some() => (None, Some(e.to_string())),
            Err(_) => (None, None),
        };

        Ok(StatusInfo {
            home: self.paths.home.clone(),
            core_path,
            core_banner,
            core_error,
            running: live.is_some(),
            stale_state,
            state: live,
            api_version,
            api_error,
            active_tun,
            active_allow_lan,
            active_mixed_port,
            mode,
            mixed_port: cfg.proxy.mixed_port,
            allow_lan: cfg.proxy.allow_lan,
            desired_tun: cfg.tun.enable,
            active_subscription: meta_file.active().cloned(),
            system_proxy: system_proxy::status(cfg, &self.paths),
            runtime_present,
            runtime_summary,
            runtime_error,
            geo: self.geo_status_for(cfg, &geo_meta),
        })
    }

    // -----------------------------------------------------------------------
    // System proxy / mode / TUN toggles
    // -----------------------------------------------------------------------

    pub fn system_proxy_status(&self) -> Result<SystemProxyStatus> {
        let cfg = self.config()?;
        Ok(system_proxy::status(&cfg, &self.paths))
    }

    /// Set the persistent system proxy preference; applies it immediately if
    /// the core is running. Stopping the core removes effective settings while
    /// keeping the preference for the next start.
    pub fn set_system_proxy(&self, enable: bool) -> Result<SystemProxyStatus> {
        let _lock = self.lock()?;
        let mut cfg = self.config()?;
        if cfg.system_proxy.enable != enable {
            cfg.system_proxy.enable = enable;
            cfg.validate()?;
            cfg.save(&self.paths)?;
        }
        if self.live_core_state().is_some() {
            if enable {
                system_proxy::apply(&cfg, &self.paths)?;
            } else {
                system_proxy::deactivate(&self.paths)?;
            }
        } else {
            // No core -> no effective proxy; clean up leftovers from a crash.
            system_proxy::deactivate(&self.paths)?;
        }
        Ok(system_proxy::status(&cfg, &self.paths))
    }

    /// Script for `eval "$(clush env)"`.
    pub fn env_script(&self, shell: ShellKind) -> Result<String> {
        let cfg = self.config()?;
        let st = system_proxy::status(&cfg, &self.paths);
        let core_running = self.live_core_state().is_some();
        let active = core_running && st.active;
        Ok(system_proxy::env_script(&cfg, active, shell))
    }

    /// Change the routing mode; persisted in config and applied via the API.
    pub fn set_mode(&self, new_mode: ProxyMode) -> Result<()> {
        let _lock = self.lock()?;
        let mut cfg = self.config()?;
        let old = cfg.proxy.mode;
        if let Some(state) = self.live_core_state() {
            let api = self.api_client_default(&state);
            if let Err(e) = api.set_mode(new_mode) {
                // Do not persist a mode the running core rejected.
                bail!("changing mode to {new_mode} failed: {e}");
            }
        }
        cfg.proxy.mode = new_mode;
        if let Err(e) = cfg.save(&self.paths) {
            // Best effort: restore previous mode in the running core.
            if old != new_mode
                && let Some(state) = self.live_core_state()
            {
                let _ = self.api_client_default(&state).set_mode(old);
            }
            return Err(e);
        }
        // Keep the generated file in sync for documentation/troubleshooting.
        if let Ok(Some((yaml, _))) = self.current_plan_with_config(&cfg) {
            let _ = self.write_runtime_yaml(&yaml);
        }
        Ok(())
    }

    /// Persist the TUN preference without touching a running core. Used by
    /// `start`/`restart` flags before the lifecycle transition.
    pub fn set_tun_preference(&self, enable: bool) -> Result<bool> {
        let _lock = self.lock()?;
        let mut cfg = self.config()?;
        if cfg.tun.enable == enable {
            return Ok(false);
        }
        cfg.tun.enable = enable;
        cfg.validate()?;
        cfg.save(&self.paths)?;
        Ok(true)
    }

    /// Ensure the mihomo core can create a TUN device, asking for `sudo setcap`
    /// when running in an interactive terminal. Non-interactive callers get an
    /// actionable permission error instead of a blocking password prompt.
    pub fn ensure_tun_privileges(&self, enable: bool) -> Result<()> {
        if !enable {
            return Ok(());
        }
        let cfg = self.config()?;
        let core_path = self.resolve_core_path(&cfg)?;
        core::ensure_tun_privileges(&core_path, true)
    }

    /// Return the core path when enabling TUN would need a `sudo setcap`
    /// elevation prompt in an interactive frontend (the TUN device exists but
    /// neither this process nor the mihomo binary has CAP_NET_ADMIN yet).
    pub fn tun_core_needing_elevation(&self) -> Result<Option<PathBuf>> {
        if !Path::new("/dev/net/tun").exists() {
            return Ok(None);
        }
        let cfg = self.config()?;
        let core_path = self.resolve_core_path(&cfg)?;
        if core::check_tun_privileges_for(Some(&core_path)).is_ok() {
            return Ok(None);
        }
        Ok(Some(core_path))
    }

    /// Enable or disable TUN. If a detached core is running it is restarted so
    /// the new TUN device is created/removed cleanly. A foreground-managed core
    /// (for example under systemd) cannot be restarted by clush, so the
    /// preference is saved and callers are told to restart the service.
    ///
    /// Privilege checks and plan validation happen before writing files or
    /// stopping a working core.
    pub fn set_tun(&self, enable: bool) -> Result<TunChange> {
        let _lock = self.lock()?;
        let mut cfg = self.config()?;
        let was_enabled = cfg.tun.enable;
        let live = self.live_core_state();
        let running = live.is_some();
        let foreground = live.as_ref().is_some_and(|state| !state.detached);
        if enable && running && !foreground {
            let core_path = self.resolve_core_path(&cfg)?;
            core::check_tun_privileges_for(Some(&core_path))?;
        }
        if was_enabled == enable {
            return Ok(TunChange::Unchanged);
        }
        cfg.tun.enable = enable;
        cfg.validate()?;

        // Reject a broken subscription snapshot before saving preferences,
        // rewriting runtime YAML, or stopping a working core.
        let plan = self.current_plan_with_config(&cfg)?;
        if running && !foreground {
            if plan.is_none() {
                bail!("cannot restart the core without an active subscription");
            }
            self.resolve_core_path(&cfg)?;
        }
        let mut files = vec![self.paths.config()];
        if plan.is_some() {
            files.push(self.paths.runtime_config());
        }

        if !running || foreground {
            // Core is stopped, or it is a foreground-managed core (systemd)
            // that clush must not restart itself: persist the preference and
            // runtime YAML only.
            self.commit_change_locked("TUN change", &files, None, || {
                cfg.save(&self.paths)?;
                if let Some((yaml, _)) = plan {
                    self.write_runtime_yaml(&yaml)?;
                }
                Ok(())
            })?;
            return Ok(if running {
                TunChange::RestartRequired
            } else {
                TunChange::Saved
            });
        }

        // Detached core: stop and start it transactionally so a failure rolls
        // back config/runtime files and restores the previous core.
        let mut stopped = false;
        let result = self.commit_change_locked("TUN change", &files, None, || {
            cfg.save(&self.paths)?;
            self.stop_core_locked(&cfg)?;
            stopped = true;
            self.start_detached_locked(&cfg, Vec::new())
                .map(|outcome| TunChange::Restarted(Box::new(outcome)))
        });
        match result {
            Err(error) if stopped => {
                cfg.tun.enable = was_enabled;
                let note = match self.start_detached_locked(&cfg, Vec::new()) {
                    Ok(_) => "previous core configuration was restored".to_string(),
                    Err(e) => format!("previous core configuration also failed to start: {e}"),
                };
                Err(error.context(format!("changing TUN failed: {note}")))
            }
            other => other,
        }
    }

    // -----------------------------------------------------------------------
    // Subscriptions
    // -----------------------------------------------------------------------

    fn launch_updater_locked(&self) -> Result<()> {
        if let Some(program) = &self.worker_program
            && let Some(_reservation) = crate::auto_update::try_lock_worker(&self.paths)?
        {
            core::spawn_detached_command(
                program,
                &[
                    "--home".as_ref(),
                    self.paths.home.as_os_str(),
                    "auto-update-worker".as_ref(),
                ],
                &self.paths,
            )?;
        }
        Ok(())
    }

    fn start_auto_updates_locked(&self, warnings: &mut Vec<String>) {
        if let Ok(meta) = self.subscriptions()
            && meta.subscriptions.iter().any(|s| s.auto_update.enabled)
            && let Err(err) = self.launch_updater_locked()
        {
            warnings.push(format!(
                "could not start subscription auto-updates: {err:#}"
            ));
        }
    }

    fn fetch_snapshot(&self, cfg: &AppConfig, url: &str) -> Result<Vec<u8>> {
        validate_subscription_url(url)?;
        let bytes = fetch_bytes(
            url,
            &cfg.core.user_agent,
            MAX_SUBSCRIPTION_BYTES,
            SUBSCRIPTION_TIMEOUT,
        )?;
        // Accept Clash/mihomo YAML as well as base64/URI-list subscriptions,
        // normalising everything to a Clash YAML snapshot before storing it.
        let normalized = normalize_bytes(bytes.into())?;
        Ok(normalized.yaml)
    }

    pub fn subscription_details(&self, query: &str) -> Result<SubscriptionDetails> {
        let meta = self.subscriptions()?;
        let sub = meta.resolve(query)?.clone();
        let (_, snapshot) = load_snapshot(&self.paths.snapshot(&sub.id))?;
        Ok(SubscriptionDetails {
            active: meta.active.as_deref() == Some(&sub.id),
            subscription: sub,
            snapshot,
        })
    }

    pub fn add_subscription(
        &self,
        name: Option<&str>,
        url: &str,
        use_now: bool,
    ) -> Result<Subscription> {
        self.add_subscription_with_auto_update(name, url, use_now, AutoUpdate::default())
    }

    /// Save the schedule and first snapshot together, after a successful download.
    pub fn add_subscription_with_auto_update(
        &self,
        name: Option<&str>,
        url: &str,
        use_now: bool,
        auto_update: AutoUpdate,
    ) -> Result<Subscription> {
        let url = validate_subscription_url(url)?;
        let explicit_name = match name {
            Some(n) => Some(validate_display_name("subscription", n)?),
            None => None,
        };
        let cfg = self.config()?;
        let bytes = self.fetch_snapshot(&cfg, &url)?;

        let _lock = self.lock()?;
        let cfg = self.config()?;
        let meta = self.subscriptions()?;
        let ov = self.overrides()?;
        let chosen_name = match &explicit_name {
            Some(n) => {
                if meta.contains_name(n, None) {
                    bail!("a subscription named `{n}` already exists");
                }
                n.clone()
            }
            None => derive_name(&url, &meta),
        };
        let id = meta.new_id();
        let now = now_unix();
        let sub = Subscription {
            id: id.clone(),
            name: chosen_name,
            url: url.clone(),
            created_at: now,
            updated_at: now,
            auto_update,
        };
        let make_active = use_now || meta.active.is_none();
        let mut new_meta = meta;
        new_meta.subscriptions.push(sub.clone());
        if make_active {
            new_meta.active = Some(sub.id.clone());
        }

        // Build the new runtime before touching files when this becomes active.
        let plan = if make_active {
            Some(self.plan_runtime_with_bytes(&cfg, &ov, &sub, &bytes, &[])?)
        } else {
            None
        };
        let snapshot = self.paths.snapshot(&sub.id);
        if auto_update.enabled && self.live_core_state().is_some() {
            self.launch_updater_locked()?;
        }
        self.commit_change_locked(
            "adding the subscription",
            &[snapshot.clone(), self.paths.subscriptions_meta()],
            plan,
            || {
                atomic_write(&snapshot, &bytes, 0o600)?;
                new_meta.save(&self.paths)
            },
        )?;
        Ok(sub)
    }

    pub fn update_subscription(&self, query: &str) -> Result<Subscription> {
        let meta = self.subscriptions()?;
        self.refresh_subscription(meta.resolve(query)?, None)
    }

    pub(crate) fn refresh_subscription(
        &self,
        target: &Subscription,
        scheduled_core: Option<&CoreState>,
    ) -> Result<Subscription> {
        let cfg = self.config()?;
        let bytes = self.fetch_snapshot(&cfg, &target.url)?;

        let _lock = self.lock()?;
        let meta = self.subscriptions()?;
        // Re-resolve under the lock in case the subscription was removed.
        let idx = meta
            .subscriptions
            .iter()
            .position(|s| s.id == target.id)
            .ok_or_else(|| anyhow!("subscription `{}` no longer exists", target.id))?;
        if meta.subscriptions[idx].url != target.url {
            bail!(
                "subscription `{}` was edited while updating; run the update again",
                target.name
            );
        }
        // The network request runs outside the lock. Discard stale results
        // after a stop, restart, manual update or schedule change.
        if let Some(core) = scheduled_core
            && (meta.subscriptions[idx].updated_at != target.updated_at
                || meta.subscriptions[idx].auto_update != target.auto_update
                || !self.live_core_state().is_some_and(|live| {
                    live.pid == core.pid && live.start_ticks == core.start_ticks
                }))
        {
            bail!("automatic update superseded");
        }
        let mut new_meta = meta;
        new_meta.subscriptions[idx].updated_at = now_unix();
        let snapshot = self.paths.snapshot(&target.id);
        // Scheduled checks with identical content only advance the timestamp.
        // Explicit manual updates can still regenerate and reload the runtime.
        if scheduled_core.is_some() && snapshot_matches(&snapshot, &bytes) {
            new_meta.save(&self.paths)?;
            return Ok(new_meta.subscriptions[idx].clone());
        }
        let plan = if new_meta.active.as_deref() == Some(&target.id) {
            let node_ov = NodeOverrides::load(&self.paths)?;
            Some(self.plan_runtime_with_bytes(
                &self.config()?,
                &self.overrides()?,
                &new_meta.subscriptions[idx],
                &bytes,
                node_ov.masks_for(&target.id),
            )?)
        } else {
            None
        };
        self.commit_change_locked(
            "subscription update",
            &[snapshot.clone(), self.paths.subscriptions_meta()],
            plan,
            || {
                atomic_write(&snapshot, &bytes, 0o600)?;
                new_meta.save(&self.paths)
            },
        )?;
        Ok(new_meta.subscriptions[idx].clone())
    }

    /// Update every subscription; returns per-subscription results in list order.
    pub fn update_all_subscriptions(&self) -> Result<Vec<(Subscription, Result<Subscription>)>> {
        Ok(self
            .subscriptions()?
            .subscriptions
            .into_iter()
            .map(|sub| {
                let res = self.update_subscription(&sub.id);
                (sub, res)
            })
            .collect())
    }

    pub fn use_subscription(&self, query: &str) -> Result<Subscription> {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        let meta = self.subscriptions()?;
        let ov = self.overrides()?;
        let sub = meta.resolve(query)?.clone();
        if meta.active.as_deref() == Some(&sub.id) {
            return Ok(sub);
        }
        let mut new_meta = meta;
        new_meta.active = Some(sub.id.clone());
        // Build before changing files; a broken snapshot leaves the state untouched.
        let plan = self.plan_runtime(&cfg, &new_meta, &ov)?;
        self.commit_change_locked(
            "switching subscription",
            &[self.paths.subscriptions_meta()],
            Some(plan),
            || new_meta.save(&self.paths),
        )?;
        Ok(sub)
    }

    pub fn rename_subscription(&self, query: &str, new_name: &str) -> Result<Subscription> {
        self.edit_subscription(query, Some(new_name), None)
    }

    /// Edit a subscription's name and/or URL. A new URL is fetched before any
    /// file is changed, so a failed download leaves the old snapshot intact.
    pub fn edit_subscription(
        &self,
        query: &str,
        new_name: Option<&str>,
        new_url: Option<&str>,
    ) -> Result<Subscription> {
        let meta = self.subscriptions()?;
        self.edit_subscription_with_auto_update(meta.resolve(query)?, new_name, new_url, None)
    }

    /// Compare edited fields with the subscription that the caller originally read.
    /// Schedule-only changes keep the snapshot, timestamp and running core intact.
    pub fn edit_subscription_with_auto_update(
        &self,
        target: &Subscription,
        new_name: Option<&str>,
        new_url: Option<&str>,
        auto_update: Option<AutoUpdate>,
    ) -> Result<Subscription> {
        let name = match new_name {
            Some(n) => Some(validate_display_name("subscription", n)?),
            None => None,
        };
        let url = match new_url {
            Some(u) => Some(validate_subscription_url(u)?),
            None => None,
        };
        let fetched = match &url {
            Some(u) if u != &target.url => Some(self.fetch_snapshot(&self.config()?, u)?),
            _ => None,
        };

        let _lock = self.lock()?;
        let mut meta = self.subscriptions()?;
        let idx = meta
            .subscriptions
            .iter()
            .position(|s| s.id == target.id)
            .ok_or_else(|| anyhow!("subscription no longer exists"))?;
        let current = &meta.subscriptions[idx];
        if (url.is_some() && current.url != target.url)
            || (name.is_some() && current.name != target.name)
            || (auto_update.is_some() && current.auto_update != target.auto_update)
        {
            bail!("subscription was edited concurrently; reload and try again");
        }
        if let Some(name) = name {
            if meta.contains_name(&name, Some(&target.id)) {
                bail!("a subscription named `{name}` already exists");
            }
            meta.subscriptions[idx].name = name;
        }
        if let Some(settings) = auto_update {
            // The worker cannot read the new settings until we release the home lock.
            if settings.enabled && self.live_core_state().is_some() {
                self.launch_updater_locked()?;
            }
            meta.subscriptions[idx].auto_update = settings;
        }
        if let (Some(bytes), Some(url)) = (fetched, url) {
            let sub = &mut meta.subscriptions[idx];
            sub.url = url;
            sub.updated_at = now_unix();
            let plan = if meta.active.as_deref() == Some(&target.id) {
                let node_ov = NodeOverrides::load(&self.paths)?;
                Some(self.plan_runtime_with_bytes(
                    &self.config()?,
                    &self.overrides()?,
                    sub,
                    &bytes,
                    node_ov.masks_for(&target.id),
                )?)
            } else {
                None
            };
            let snapshot = self.paths.snapshot(&target.id);
            self.commit_change_locked(
                "editing the subscription",
                &[snapshot.clone(), self.paths.subscriptions_meta()],
                plan,
                || {
                    atomic_write(&snapshot, &bytes, 0o600)?;
                    meta.save(&self.paths)
                },
            )?;
        } else if meta.subscriptions[idx].name != target.name
            || meta.subscriptions[idx].auto_update != target.auto_update
        {
            // Names and schedules only affect metadata.
            meta.save(&self.paths)?;
        }
        Ok(meta.subscriptions[idx].clone())
    }

    pub fn remove_subscription(&self, query: &str) -> Result<RemoveOutcome> {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        let ov = self.overrides()?;
        let meta = self.subscriptions()?;
        let sub = meta.resolve(query)?.clone();
        let was_active = meta.active.as_deref() == Some(&sub.id);
        let mut new_meta = meta;
        new_meta.subscriptions.retain(|s| s.id != sub.id);
        let new_active = if was_active {
            let next = new_meta.subscriptions.first().cloned();
            new_meta.active = next.as_ref().map(|s| s.id.clone());
            next
        } else {
            new_meta.active().cloned()
        };
        let plan = if was_active {
            match new_meta.active() {
                Some(_) => Some(self.plan_runtime(&cfg, &new_meta, &ov)?),
                None => None,
            }
        } else {
            None
        };
        let snapshot = self.paths.snapshot(&sub.id);
        let mut files = vec![self.paths.subscriptions_meta(), snapshot.clone()];
        let last = was_active && new_active.is_none();
        if last {
            files.push(self.paths.runtime_config());
        }
        let mut node_ov = NodeOverrides::load(&self.paths)?;
        let had_masks = node_ov.remove_subscription(&sub.id);
        if had_masks {
            files.push(self.paths.node_overrides());
        }
        let stopped_core =
            self.commit_change_locked("removing the subscription", &files, plan, || {
                new_meta.save(&self.paths)?;
                remove_if_present(&snapshot)?;
                if had_masks {
                    node_ov.save(&self.paths)?;
                }
                if last {
                    remove_if_present(&self.paths.runtime_config())?;
                    return Ok(self.stop_core_locked(&cfg)?.was_running);
                }
                Ok(false)
            })?;
        Ok(RemoveOutcome {
            removed: sub,
            new_active,
            stopped_core,
        })
    }

    // -----------------------------------------------------------------------
    // Node overrides (mask)
    // -----------------------------------------------------------------------

    /// Resolve a subscription (active when target is None) and its masked nodes.
    pub fn node_masks(&self, target: Option<&str>) -> Result<(Subscription, Vec<String>)> {
        let meta = self.subscriptions()?;
        let sub = match target {
            Some(query) => meta.resolve(query)?.clone(),
            None => meta
                .active()
                .ok_or_else(|| anyhow!("no active subscription"))?
                .clone(),
        };
        let ov = NodeOverrides::load(&self.paths)?;
        let masks = ov.masks_for(&sub.id).to_vec();
        Ok((sub, masks))
    }

    /// List the top-level proxies of the active subscription snapshot
    /// (name, type), including masked nodes. Used by the TUI node editor.
    pub fn active_snapshot_proxies(&self) -> Result<Vec<(String, String)>> {
        let meta = self.subscriptions()?;
        let Some(sub) = meta.active() else {
            return Ok(Vec::new());
        };
        let (base, _) = load_snapshot(&self.paths.snapshot(&sub.id))?;
        let mut out = Vec::new();
        if let Some(serde_yaml::Value::Sequence(seq)) = base.get("proxies") {
            for item in seq {
                let Some(map) = item.as_mapping() else {
                    continue;
                };
                let Some(name) = map
                    .get(serde_yaml::Value::String("name".into()))
                    .and_then(serde_yaml::Value::as_str)
                else {
                    continue;
                };
                let kind = map
                    .get(serde_yaml::Value::String("type".into()))
                    .and_then(serde_yaml::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                out.push((name.to_string(), kind));
            }
        }
        Ok(out)
    }

    fn set_node_masks_locked(
        &self,
        target: Option<&str>,
        masks: &[String],
    ) -> Result<NodeMaskOutcome> {
        let masks = normalize_mask_list(masks.iter().cloned())?;
        let _lock = self.lock()?;
        let meta = self.subscriptions()?;
        let sub = match target {
            Some(query) => meta.resolve(query)?.clone(),
            None => meta
                .active()
                .ok_or_else(|| anyhow!("no active subscription"))?
                .clone(),
        };
        let is_active = meta.active.as_deref() == Some(&sub.id);
        let mut node_ov = NodeOverrides::load(&self.paths)?;
        let old = node_ov.masks_for(&sub.id).to_vec();
        if old == masks {
            return Ok(NodeMaskOutcome {
                subscription_id: sub.id,
                subscription_name: sub.name,
                masked: masks.len(),
                changed: false,
                active: is_active,
                reloaded: false,
                warnings: Vec::new(),
            });
        }
        let plan = if is_active {
            let cfg = self.config()?;
            let ov = self.overrides()?;
            let (base, _) = load_snapshot(&self.paths.snapshot(&sub.id))?;
            Some(
                self.plan_runtime_with_masks(&cfg, &ov, &sub, base, &masks)?
                    .render()?,
            )
        } else {
            None
        };
        let warnings = plan
            .as_ref()
            .map(|(_, summary)| summary.warnings.clone())
            .unwrap_or_default();
        let core_running = is_active && self.live_core_state().is_some();
        node_ov.set_masks(&sub.id, masks.clone());
        self.commit_change_locked(
            "node mask change",
            &[self.paths.node_overrides()],
            plan,
            || node_ov.save(&self.paths),
        )?;
        Ok(NodeMaskOutcome {
            subscription_id: sub.id,
            subscription_name: sub.name,
            masked: masks.len(),
            changed: true,
            active: is_active,
            reloaded: core_running,
            warnings,
        })
    }

    /// Replace the masked node list of the active (or given) subscription.
    pub fn set_node_masks(
        &self,
        target: Option<&str>,
        masks: &[String],
    ) -> Result<NodeMaskOutcome> {
        self.set_node_masks_locked(target, masks)
    }

    /// Add node names to the active subscription's mask list.
    pub fn mask_nodes(&self, names: &[String]) -> Result<NodeMaskOutcome> {
        let (sub, current) = self.node_masks(None)?;
        let added = normalize_mask_list(names.iter().cloned())?;
        if added.is_empty() {
            bail!("specify at least one node name to mask");
        }
        let mut combined = current;
        for name in added {
            if !combined.contains(&name) {
                combined.push(name);
            }
        }
        self.set_node_masks_locked(Some(&sub.id), &combined)
    }

    /// Remove node names from the active subscription's mask list.
    pub fn unmask_nodes(&self, names: &[String]) -> Result<NodeMaskOutcome> {
        let (sub, current) = self.node_masks(None)?;
        let remove = normalize_mask_list(names.iter().cloned())?;
        if remove.is_empty() {
            bail!("specify at least one node name to unmask");
        }
        let remaining: Vec<String> = current
            .into_iter()
            .filter(|name| !remove.contains(name))
            .collect();
        self.set_node_masks_locked(Some(&sub.id), &remaining)
    }

    /// Remove every mask for the active subscription.
    pub fn clear_node_masks(&self) -> Result<NodeMaskOutcome> {
        let (sub, _) = self.node_masks(None)?;
        self.set_node_masks_locked(Some(&sub.id), &[])
    }

    // -----------------------------------------------------------------------
    // Rule overrides
    // -----------------------------------------------------------------------

    fn mutate_overrides<F>(&self, mutate: F) -> Result<String>
    where
        F: FnOnce(&mut Overrides) -> Result<String>,
    {
        let _lock = self.lock()?;
        let cfg = self.config()?;
        let meta = self.subscriptions()?;
        let mut ov = self.overrides()?;
        let message = mutate(&mut ov)?;
        let plan = if meta.active().is_some() {
            Some(self.plan_runtime(&cfg, &meta, &ov)?)
        } else {
            None
        };
        self.commit_change_locked(
            "rule override change",
            &[self.paths.overrides()],
            plan,
            || ov.save(&self.paths),
        )?;
        Ok(message)
    }

    /// Append a custom rule (1-based index returned in the message by caller).
    pub fn add_rule(&self, raw: &str) -> Result<String> {
        let rule = validate_rule(raw)?;
        self.mutate_overrides(move |ov| {
            ov.rules.push(rule.clone());
            Ok(rule)
        })
    }

    /// Remove the override at 1-based position `index`; returns the removed rule.
    pub fn remove_rule(&self, index: usize) -> Result<String> {
        self.mutate_overrides(|ov| {
            if index == 0 || index > ov.rules.len() {
                bail!(
                    "rule index {index} is out of range (there are {} override rules)",
                    ov.rules.len()
                );
            }
            Ok(ov.rules.remove(index - 1))
        })
    }

    pub fn clear_rules(&self) -> Result<usize> {
        self.mutate_overrides(|ov| {
            let count = ov.rules.len();
            if count == 0 {
                bail!("there are no override rules to clear");
            }
            ov.rules.clear();
            Ok(format!("{count}"))
        })
        .map(|s| s.parse().unwrap_or(0))
    }

    pub fn set_overrides_mode(&self, mode: OverrideMode) -> Result<()> {
        self.mutate_overrides(|ov| {
            if ov.mode == mode {
                return Ok(format!("mode remains {mode}"));
            }
            ov.mode = mode;
            Ok(format!("mode set to {mode}"))
        })
        .map(|_| ())
    }

    // -----------------------------------------------------------------------
    // Geo databases
    // -----------------------------------------------------------------------

    pub fn update_geo(
        &self,
        target: GeoTarget,
        url_override: Option<&str>,
    ) -> Result<GeoUpdateOutcome> {
        let cfg = self.config()?;
        let files: Vec<GeoFile> = files_for(target);
        if url_override.is_some() && files.len() != 1 {
            bail!(
                "--url can only be used with a single target (geoip, geosite, mmdb or asn); \
                 use `all` only with the URLs from config.toml"
            );
        }
        let mut downloads: Vec<(GeoFile, String, Vec<u8>)> = Vec::new();
        for file in files {
            let url = match url_override {
                Some(u) => {
                    let u = u.trim();
                    if !(u.starts_with("http://") || u.starts_with("https://")) {
                        bail!("geo URL must start with http:// or https://");
                    }
                    u.to_string()
                }
                None => file.url(&cfg).to_string(),
            };
            let bytes = fetch_bytes(&url, &cfg.core.user_agent, MAX_GEO_BYTES, GEO_TIMEOUT)
                .with_context(|| {
                    format!(
                        "downloading {} from {}",
                        file.filename,
                        crate::http::redact_url(&url)
                    )
                })?;
            validate_geo_payload(file.filename, &bytes)
                .with_context(|| format!("validating download for {}", file.filename))?;
            downloads.push((file, url, bytes));
        }

        let _lock = self.lock()?;
        let cfg = self.config()?;
        let mut geo_meta = GeoMeta::load(&self.paths)?;
        let now = now_unix();
        let mut updated = Vec::new();
        for (file, url, bytes) in &downloads {
            let path = geo_path(&self.paths, file.filename);
            atomic_write(&path, bytes, 0o644)?;
            geo_meta.files.insert(
                file.filename.to_string(),
                GeoEntry {
                    filename: file.filename.to_string(),
                    url: url.clone(),
                    size: bytes.len() as u64,
                    updated_at: now,
                },
            );
            updated.push(GeoUpdated {
                filename: file.filename.to_string(),
                url: url.clone(),
                size: bytes.len() as u64,
            });
        }
        geo_meta.save(&self.paths)?;
        let mut warnings = Vec::new();
        let mut restarted_core = false;
        let mut restart_required = false;
        if let Some(state) = self.live_core_state() {
            if !state.detached {
                restart_required = true;
                warnings.push(
                    "Geo files were updated; restart the foreground service/core to load them"
                        .into(),
                );
            } else {
                let stop = self.stop_core_locked(&cfg)?;
                warnings.extend(stop.warnings);
                match self.start_detached_locked(&cfg, Vec::new()) {
                    Ok(start) => {
                        restarted_core = true;
                        warnings.extend(start.warnings);
                    }
                    Err(e) => {
                        return Err(e.context(
                            "geo files were updated, but restarting the core failed; the core is now stopped",
                        ));
                    }
                }
            }
        }
        Ok(GeoUpdateOutcome {
            updated,
            restarted_core,
            restart_required,
            warnings,
        })
    }

    // -----------------------------------------------------------------------
    // Proxies / nodes / delay tests
    // -----------------------------------------------------------------------

    /// Fetch proxy groups in a stable, useful order (config order, GLOBAL last;
    /// GLOBAL first while in global mode).
    pub fn groups(&self) -> Result<Vec<GroupView>> {
        let (_, api) = self.running_api()?;
        let cfg = self.config()?;
        let order = self
            .current_plan_with_config(&cfg)
            .ok()
            .flatten()
            .map(|(_, summary)| summary.groups)
            .unwrap_or_default();
        Self::fetch_groups(api, cfg.proxy.mode, order)
    }

    /// Reuse the runtime summary from this refresh instead of rebuilding the YAML.
    pub(crate) fn groups_for_status(&self, status: &StatusInfo) -> Result<Vec<GroupView>> {
        let Some(state) = &status.state else {
            return Ok(Vec::new());
        };
        let order = status
            .runtime_summary
            .as_ref()
            .map(|s| s.groups.clone())
            .unwrap_or_default();
        let api = self
            .api_client_default(state)
            .with_timeout(Duration::from_millis(900));
        Self::fetch_groups(api, status.mode, order)
    }

    fn fetch_groups(
        api: ApiClient,
        mode: ProxyMode,
        mut order: Vec<String>,
    ) -> Result<Vec<GroupView>> {
        let proxies = api.proxies().context("listing proxies failed")?;

        // Built-in GLOBAL is useful in global mode (and as a fallback).
        let has_global = proxies.get("GLOBAL").map(|p| p.is_group()).unwrap_or(false);
        if has_global && !order.iter().any(|n| n == "GLOBAL") {
            order.push("GLOBAL".to_string());
        }
        // Include any other groups returned by the API (e.g. from providers).
        let mut extras: Vec<String> = proxies
            .iter()
            .filter(|(name, info)| {
                info.is_group()
                    && name.as_str() != "COMPATIBLE"
                    && !order.iter().any(|n| n == *name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        extras.sort();
        order.extend(extras);
        order.dedup();

        if mode == ProxyMode::Global && has_global {
            order.retain(|n| n != "GLOBAL");
            order.insert(0, "GLOBAL".to_string());
        }

        let mut groups = Vec::new();
        for name in order {
            let Some(info) = proxies.get(&name) else {
                continue;
            };
            let Some(members) = &info.all else {
                continue;
            };
            let nodes = members
                .iter()
                .map(|m| {
                    let member = proxies.get(m);
                    NodeView {
                        name: m.clone(),
                        kind: member.map(|p| p.kind.clone()).unwrap_or_default(),
                        selected: info.now.as_deref() == Some(m.as_str()),
                        delay: member.and_then(|p| p.last_delay()),
                        alive: member.and_then(|p| p.alive),
                    }
                })
                .collect();
            groups.push(GroupView {
                name: info.name.clone(),
                kind: info.kind.clone(),
                now: info.now.clone(),
                nodes,
            });
        }
        Ok(groups)
    }

    /// Pick the group to test when the user did not name one: the first
    /// non-GLOBAL group from the active config, or GLOBAL as a fallback.
    pub fn default_test_group(&self, groups: &[GroupView]) -> Option<String> {
        groups
            .iter()
            .find(|g| g.name != "GLOBAL")
            .or_else(|| groups.iter().find(|g| g.name == "GLOBAL"))
            .map(|g| g.name.clone())
    }

    pub fn group(&self, name: &str) -> Result<GroupView> {
        let groups = self.groups()?;
        groups
            .into_iter()
            .find(|g| g.name == name)
            .ok_or_else(|| anyhow!("proxy group `{name}` not found"))
    }

    /// Select a node inside a group. Group resolution can be automatic when
    /// `group` is `None` and exactly one non-GLOBAL group contains the node.
    pub fn select_node(
        &self,
        group: Option<&str>,
        node: &str,
        index: Option<usize>,
    ) -> Result<String> {
        let _lock = self.lock()?;
        let groups = self.groups()?;
        let (group_name, node_name) = match group {
            Some(g) => {
                let grp = groups
                    .iter()
                    .find(|x| x.name == g)
                    .ok_or_else(|| anyhow!("proxy group `{g}` not found"))?;
                let n = grp
                    .nodes
                    .iter()
                    .find(|n| n.name == node)
                    .map(|n| n.name.clone())
                    .or_else(|| {
                        index.and_then(|i| {
                            i.checked_sub(1)
                                .and_then(|idx| grp.nodes.get(idx))
                                .map(|n| n.name.clone())
                        })
                    })
                    .ok_or_else(|| anyhow!("node `{node}` not found in group `{g}`"))?;
                (grp.name.clone(), n)
            }
            None => {
                if let Some(i) = index {
                    let Some(pos) = i.checked_sub(1) else {
                        bail!("node index must be 1 or greater");
                    };
                    // Only resolve numeric index without a group when unique across custom groups.
                    let mut matches = Vec::new();
                    for grp in groups.iter().filter(|g| g.name != "GLOBAL") {
                        if let Some(n) = grp.nodes.get(pos) {
                            matches.push((grp.name.clone(), n.name.clone()));
                        }
                    }
                    if matches.len() == 1 {
                        matches.remove(0)
                    } else {
                        bail!("node index {i} is ambiguous without --group");
                    }
                } else {
                    let mut matches: Vec<(String, String)> = Vec::new();
                    for grp in groups.iter().filter(|g| g.name != "GLOBAL") {
                        if let Some(n) = grp.nodes.iter().find(|n| n.name == node) {
                            matches.push((grp.name.clone(), n.name.clone()));
                        }
                    }
                    if matches.is_empty() {
                        // Fall back to GLOBAL's member list.
                        if let Some(grp) = groups.iter().find(|g| g.name == "GLOBAL")
                            && let Some(n) = grp.nodes.iter().find(|n| n.name == node)
                        {
                            matches.push((grp.name.clone(), n.name.clone()));
                        }
                    }
                    match matches.len() {
                        0 => bail!(
                            "node `{node}` is not a member of any proxy group (use --group to inspect)"
                        ),
                        1 => matches.remove(0),
                        _ => {
                            let names: Vec<String> =
                                matches.iter().map(|(g, _)| g.clone()).collect();
                            bail!(
                                "node `{node}` appears in multiple groups ({}); pass --group",
                                names.join(", ")
                            );
                        }
                    }
                }
            }
        };

        let (_state, api) = self.running_api()?;
        api.select_proxy(&group_name, &node_name)
            .map_err(|e| anyhow!("selecting `{node_name}` in `{group_name}` failed: {e}"))?;
        Ok(format!("{group_name} -> {node_name}"))
    }

    /// Run delay tests with a small bounded worker pool.
    pub fn test_targets<F>(
        &self,
        targets: &[String],
        opts: &TestOptions,
        mut on_result: F,
    ) -> Result<Vec<(String, DelayOutcome)>>
    where
        F: FnMut(usize, &str, &DelayOutcome),
    {
        opts.validate()?;
        let (_, client) = self.running_api()?;
        let workers = opts.concurrency.min(targets.len());
        if workers <= 1 {
            return Ok(targets
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let outcome = client.delay(name, &opts.url, opts.timeout_ms);
                    on_result(i, name, &outcome);
                    (name.clone(), outcome)
                })
                .collect());
        }

        let next = AtomicUsize::new(0);
        let (tx, rx) = mpsc::channel();
        let mut results = vec![None; targets.len()];
        thread::scope(|scope| -> Result<()> {
            for _ in 0..workers {
                let tx = tx.clone();
                let client = &client;
                let next = &next;
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(name) = targets.get(i) else { break };
                            let outcome = client.delay(name, &opts.url, opts.timeout_ms);
                            if tx.send((i, outcome)).is_err() {
                                break;
                            }
                        }
                    })
                    .context("starting delay test worker")?;
            }
            drop(tx);
            // Requests have individual deadlines. A separate receiver timeout
            // would discard late results while the scope still joins workers.
            for (i, outcome) in rx {
                on_result(i, &targets[i], &outcome);
                results[i] = Some((targets[i].clone(), outcome));
            }
            Ok(())
        })?;
        results
            .into_iter()
            .collect::<Option<_>>()
            .context("incomplete delay test results")
    }

    // -----------------------------------------------------------------------
    // Logs
    // -----------------------------------------------------------------------

    pub fn log_lines(&self, max_lines: usize) -> Vec<String> {
        crate::util::tail_lines(&self.paths.core_log(), max_lines, 512 * 1024).unwrap_or_default()
    }

    pub fn log_path(&self) -> PathBuf {
        self.paths.core_log()
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn check_bind(host: &str, port: u16, label: &str) -> Result<()> {
    let host = host.trim();
    let bind_host = match host {
        "" | "*" => "0.0.0.0",
        h => h,
    };
    match TcpListener::bind((bind_host, port)) {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            bail!(
                "{label} address {bind_host}:{port} is already in use (change it in config.toml or stop the other process)"
            )
        }
        Err(e) => bail!("cannot bind {label} address {bind_host}:{port}: {e}"),
    }
}

fn apply_configs_view(
    view: &ConfigsView,
    mode: &mut ProxyMode,
    active_tun: &mut Option<bool>,
    active_allow_lan: &mut Option<bool>,
    active_mixed_port: &mut Option<u16>,
) {
    if let Ok(m) = view.mode.parse::<ProxyMode>() {
        *mode = m;
    }
    *active_allow_lan = Some(view.allow_lan);
    if view.mixed_port > 0 {
        *active_mixed_port = Some(view.mixed_port);
    }
    if let Some(tun) = &view.tun {
        *active_tun = Some(tun.enable);
    }
}

static FOREGROUND_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn foreground_signal_handler(sig: i32) {
    FOREGROUND_SIGNAL.store(sig, Ordering::SeqCst);
}

fn install_foreground_signal_handlers() {
    FOREGROUND_SIGNAL.store(0, Ordering::SeqCst);
    // SAFETY: installing a minimal async-signal-safe handler which stores to an atomic.
    unsafe {
        libc::signal(
            libc::SIGINT,
            foreground_signal_handler as *const () as usize,
        );
        libc::signal(
            libc::SIGTERM,
            foreground_signal_handler as *const () as usize,
        );
        libc::signal(
            libc::SIGHUP,
            foreground_signal_handler as *const () as usize,
        );
    }
}
