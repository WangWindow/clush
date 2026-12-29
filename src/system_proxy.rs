//! System proxy integration: shell environment files and GNOME `gsettings`.
//!
//! Headless Linux servers rarely run a desktop proxy daemon, so the default
//! backend publishes standard proxy variables (`proxy.env` / `proxy.fish`).
//! Interactive shells can pick them up with `eval "$(clush shell-hook)"`.
//! For GNOME-based workstations an optional `gsettings` backend is provided.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::config::{AppConfig, Paths, SystemProxyBackend};
use crate::util::{atomic_write_str, ensure_private_dir, fish_quote, shell_quote};

const PROXY_ENV_VARS: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    #[default]
    Bash,
    Zsh,
    Fish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolvedBackend {
    Env,
    Gsettings,
}

impl ResolvedBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Gsettings => "gsettings",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemProxyStatus {
    pub desired: bool,
    /// Effective artifacts currently exist on disk (proxy files or gsettings backup).
    pub active: bool,
    pub backend: SystemProxyBackend,
    pub resolved_backend: ResolvedBackend,
    pub active_backend: Option<String>,
    pub proxy_url: String,
    pub detail: String,
}

impl fmt::Display for SystemProxyStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if self.active { "on" } else { "off" };
        write!(
            f,
            "{state} (desired: {}, backend: {}",
            if self.desired { "on" } else { "off" },
            self.resolved_backend.as_str()
        )?;
        if let Some(active) = &self.active_backend
            && active != self.resolved_backend.as_str()
        {
            write!(f, ", active via {active}")?;
        }
        if !self.active && self.desired {
            write!(f, ", waiting for core")?;
        }
        write!(f, ") {}", self.detail)
    }
}

/// Proxy URL used by local applications (always a loopback address).
pub fn proxy_url(cfg: &AppConfig) -> String {
    let mut host = cfg.proxy.bind_address.trim().to_string();
    if matches!(host.as_str(), "*" | "0.0.0.0" | "::" | "[::]") {
        host = "127.0.0.1".to_string();
    }
    if host.contains(':') && !host.starts_with('[') {
        host = format!("[{host}]");
    }
    format!("http://{host}:{}", cfg.proxy.mixed_port)
}

pub fn socks_url(cfg: &AppConfig) -> String {
    let http = proxy_url(cfg);
    http.replacen("http://", "socks5h://", 1)
}

pub fn no_proxy_list(cfg: &AppConfig) -> String {
    let mut seen = Vec::new();
    for item in &cfg.system_proxy.no_proxy {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !seen.iter().any(|s: &String| s == trimmed) {
            seen.push(trimmed.to_string());
        }
    }
    seen.join(",")
}

/// Build POSIX shell exports for the active proxy settings.
pub fn build_posix_exports(cfg: &AppConfig) -> String {
    let http = proxy_url(cfg);
    let socks = socks_url(cfg);
    let no_proxy = no_proxy_list(cfg);
    let mut out = String::new();
    out.push_str("# Managed by clush; generated while the system proxy is enabled.\n");
    out.push_str(&format!("export http_proxy={}\n", shell_quote(&http)));
    out.push_str(&format!("export https_proxy={}\n", shell_quote(&http)));
    out.push_str(&format!("export all_proxy={}\n", shell_quote(&socks)));
    out.push_str(&format!("export HTTP_PROXY={}\n", shell_quote(&http)));
    out.push_str(&format!("export HTTPS_PROXY={}\n", shell_quote(&http)));
    out.push_str(&format!("export ALL_PROXY={}\n", shell_quote(&socks)));
    out.push_str(&format!("export no_proxy={}\n", shell_quote(&no_proxy)));
    out.push_str(&format!("export NO_PROXY={}\n", shell_quote(&no_proxy)));
    out
}

/// Build fish shell exports.
pub fn build_fish_exports(cfg: &AppConfig) -> String {
    let http = proxy_url(cfg);
    let socks = socks_url(cfg);
    let no_proxy = no_proxy_list(cfg);
    let q = fish_quote;
    let mut out = String::new();
    out.push_str("# Managed by clush; generated while the system proxy is enabled.\n");
    for (var, val) in [
        ("http_proxy", http.as_str()),
        ("https_proxy", http.as_str()),
        ("all_proxy", socks.as_str()),
        ("HTTP_PROXY", http.as_str()),
        ("HTTPS_PROXY", http.as_str()),
        ("ALL_PROXY", socks.as_str()),
        ("no_proxy", no_proxy.as_str()),
        ("NO_PROXY", no_proxy.as_str()),
    ] {
        out.push_str(&format!("set -gx {var} {}\n", q(val)));
    }
    out
}

/// Shell code printed by `clush env`: exports when active, unsets otherwise.
pub fn env_script(cfg: &AppConfig, active: bool, shell: ShellKind) -> String {
    if active {
        return match shell {
            ShellKind::Fish => build_fish_exports(cfg),
            ShellKind::Bash | ShellKind::Zsh => build_posix_exports(cfg),
        };
    }
    match shell {
        ShellKind::Fish => {
            let mut out = String::from("# clush system proxy is not active.\n");
            for var in PROXY_ENV_VARS {
                out.push_str(&format!("set -e {var}\n"));
            }
            out
        }
        ShellKind::Bash | ShellKind::Zsh => {
            let mut out = String::from("# clush system proxy is not active.\n");
            out.push_str("unset");
            for var in PROXY_ENV_VARS {
                out.push(' ');
                out.push_str(var);
            }
            out.push('\n');
            out
        }
    }
}

/// Static shell snippet which sources the managed env file when present.
pub fn shell_hook(paths: &Paths, shell: ShellKind) -> String {
    match shell {
        ShellKind::Fish => format!(
            "if test -f {}; source {}; end\n",
            fish_quote(&paths.proxy_fish().to_string_lossy()),
            fish_quote(&paths.proxy_fish().to_string_lossy())
        ),
        ShellKind::Bash | ShellKind::Zsh => format!(
            "[ -f {} ] && . {}\n",
            shell_quote(&paths.proxy_env().to_string_lossy()),
            shell_quote(&paths.proxy_env().to_string_lossy())
        ),
    }
}

/// Decide which backend `auto`/`gsettings`/`env` resolves to right now.
pub fn resolve_backend(cfg: &AppConfig) -> ResolvedBackend {
    match cfg.system_proxy.backend {
        SystemProxyBackend::Env => ResolvedBackend::Env,
        SystemProxyBackend::Gsettings => ResolvedBackend::Gsettings,
        SystemProxyBackend::Auto => {
            if gsettings_available() {
                ResolvedBackend::Gsettings
            } else {
                ResolvedBackend::Env
            }
        }
    }
}

pub fn gsettings_available() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS")
        .map(|v| v.is_empty())
        .unwrap_or(true)
    {
        return false;
    }
    Command::new("gsettings")
        .args(["get", "org.gnome.system.proxy", "mode"])
        .output()
        .map(|o| o.status.success() && !o.stdout.is_empty())
        .unwrap_or(false)
}

/// Current effective status, computed from on-disk artifacts (safe to call often).
pub fn status(cfg: &AppConfig, paths: &Paths) -> SystemProxyStatus {
    let env_active = paths.proxy_env().exists();
    let gs_active = paths.gsettings_backup().exists();
    let active_backend = if gs_active {
        Some("gsettings".to_string())
    } else if env_active {
        Some("env".to_string())
    } else {
        None
    };
    let resolved = resolve_backend(cfg);
    let mut parts = Vec::new();
    if env_active {
        parts.push(format!("env file {}", paths.proxy_env().display()));
    }
    if gs_active {
        parts.push("GNOME gsettings managed".to_string());
    }
    if parts.is_empty() {
        parts.push("not applied".to_string());
    }
    SystemProxyStatus {
        desired: cfg.system_proxy.enable,
        active: env_active || gs_active,
        backend: cfg.system_proxy.backend,
        resolved_backend: resolved,
        active_backend,
        proxy_url: proxy_url(cfg),
        detail: parts.join("; "),
    }
}

/// Publish the system proxy according to the configured backend.
pub fn apply(cfg: &AppConfig, paths: &Paths) -> Result<SystemProxyStatus> {
    ensure_private_dir(&paths.home)?;
    match resolve_backend(cfg) {
        ResolvedBackend::Env => {
            // If a previous gsettings session exists, restore it before switching.
            if paths.gsettings_backup().exists() {
                let _ = restore_gsettings(paths);
            }
            atomic_write_str(&paths.proxy_env(), &build_posix_exports(cfg), 0o600)?;
            atomic_write_str(&paths.proxy_fish(), &build_fish_exports(cfg), 0o600)?;
        }
        ResolvedBackend::Gsettings => {
            let _ = remove_env_files(paths);
            gsettings_apply(cfg, paths)?;
        }
    }
    Ok(status(cfg, paths))
}

/// Remove all effective system proxy settings managed by this tool.
pub fn deactivate(paths: &Paths) -> Result<()> {
    remove_env_files(paths)?;
    if paths.gsettings_backup().exists() {
        restore_gsettings(paths)?;
    }
    Ok(())
}

fn remove_env_files(paths: &Paths) -> Result<()> {
    for path in [paths.proxy_env(), paths.proxy_fish()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
    }
    Ok(())
}

fn gsettings_get(schema: &str, key: &str) -> Result<String> {
    let output = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .with_context(|| format!("running gsettings get {schema} {key}"))?;
    if !output.status.success() {
        bail!(
            "gsettings get {schema} {key} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<()> {
    let output = Command::new("gsettings")
        .args(["set", schema, key, value])
        .output()
        .with_context(|| format!("running gsettings set {schema} {key}"))?;
    if !output.status.success() {
        bail!(
            "gsettings set {schema} {key} {value} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct GSettingsBackup {
    #[serde(default)]
    entries: BTreeMap<String, String>,
}

fn gs_keys() -> Vec<(&'static str, &'static str)> {
    vec![
        ("org.gnome.system.proxy", "mode"),
        ("org.gnome.system.proxy.http", "host"),
        ("org.gnome.system.proxy.http", "port"),
        ("org.gnome.system.proxy.https", "host"),
        ("org.gnome.system.proxy.https", "port"),
        ("org.gnome.system.proxy.socks", "host"),
        ("org.gnome.system.proxy.socks", "port"),
        ("org.gnome.system.proxy", "ignore-hosts"),
    ]
}

fn gvariant_string_list(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('\'');
        for ch in item.chars() {
            if ch == '\'' || ch == '\\' {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('\'');
    }
    out.push(']');
    out
}

fn gsettings_apply(cfg: &AppConfig, paths: &Paths) -> Result<()> {
    if !gsettings_available() {
        bail!(
            "GNOME gsettings backend requires gsettings and a D-Bus session bus; \
             use backend = \"env\" on headless servers"
        );
    }
    let backup_path = paths.gsettings_backup();
    if !backup_path.exists() {
        let mut entries = BTreeMap::new();
        for (schema, key) in gs_keys() {
            let value = gsettings_get(schema, key)?;
            entries.insert(format!("{schema}|{key}"), value);
        }
        let backup = GSettingsBackup { entries };
        let body = toml::to_string_pretty(&backup).context("serializing gsettings backup")?;
        atomic_write_str(&backup_path, &body, 0o600)?;
    }

    let port = cfg.proxy.mixed_port.to_string();
    let no_proxy = cfg
        .system_proxy
        .no_proxy
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let ignore = gvariant_string_list(&no_proxy);

    let updates = [
        ("org.gnome.system.proxy.http", "host", "'127.0.0.1'"),
        ("org.gnome.system.proxy.http", "port", port.as_str()),
        ("org.gnome.system.proxy.https", "host", "'127.0.0.1'"),
        ("org.gnome.system.proxy.https", "port", port.as_str()),
        ("org.gnome.system.proxy.socks", "host", "'127.0.0.1'"),
        ("org.gnome.system.proxy.socks", "port", port.as_str()),
        ("org.gnome.system.proxy", "ignore-hosts", ignore.as_str()),
        ("org.gnome.system.proxy", "mode", "'manual'"),
    ];
    let mut failure: Option<anyhow::Error> = None;
    for (schema, key, value) in updates {
        if let Err(e) = gsettings_set(schema, key, value) {
            failure = Some(e);
            break;
        }
    }
    if let Some(err) = failure {
        // Best effort rollback of whatever was changed.
        let _ = restore_gsettings(paths);
        return Err(err);
    }
    Ok(())
}

fn restore_gsettings(paths: &Paths) -> Result<()> {
    let backup_path = paths.gsettings_backup();
    let text = std::fs::read_to_string(&backup_path)
        .with_context(|| format!("reading {}", backup_path.display()))?;
    let backup: GSettingsBackup =
        toml::from_str(&text).with_context(|| format!("parsing {}", backup_path.display()))?;
    let mut first_error: Option<anyhow::Error> = None;
    for (compound, value) in &backup.entries {
        let Some((schema, key)) = compound.split_once('|') else {
            continue;
        };
        if let Err(e) = gsettings_set(schema, key, value)
            && first_error.is_none()
        {
            first_error = Some(e);
        }
    }
    if let Some(err) = first_error {
        return Err(err.context("restoring previous GNOME proxy settings"));
    }
    match std::fs::remove_file(&backup_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", backup_path.display())),
    }
    Ok(())
}

/// Pretty status line for CLI output.
pub fn status_line(cfg: &AppConfig, paths: &Paths) -> String {
    format!("{}", status(cfg, paths))
}

/// True when the env files exist.
pub fn env_files_present(paths: &Paths) -> bool {
    Path::new(&paths.proxy_env()).exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    fn test_cfg() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.proxy.secret = "s".into();
        cfg.proxy.mixed_port = 17890;
        cfg
    }

    #[test]
    fn proxy_urls_and_exports() {
        let mut cfg = test_cfg();
        cfg.proxy.bind_address = "*".into();
        assert_eq!(proxy_url(&cfg), "http://127.0.0.1:17890");
        let text = build_posix_exports(&cfg);
        assert!(text.contains("export http_proxy='http://127.0.0.1:17890'"));
        assert!(text.contains("export all_proxy='socks5h://127.0.0.1:17890'"));
        assert!(text.contains("export NO_PROXY='localhost,127.0.0.1,::1,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16'"));
        let fish = build_fish_exports(&cfg);
        assert!(fish.contains("set -gx https_proxy 'http://127.0.0.1:17890'"));
        cfg.proxy.bind_address = "::1".into();
        assert_eq!(proxy_url(&cfg), "http://[::1]:17890");
    }

    #[test]
    fn env_apply_and_deactivate_roundtrip() {
        let cfg = test_cfg();
        let dir = std::env::temp_dir().join(format!(
            "clush-sysproxy-test-{}",
            crate::util::random_hex(6)
        ));
        let paths = Paths::new(&dir);
        paths.ensure_dirs().unwrap();
        apply(&cfg, &paths).unwrap();
        assert!(paths.proxy_env().exists());
        assert!(paths.proxy_fish().exists());
        let st = status(&cfg, &paths);
        assert!(st.active);
        assert_eq!(st.active_backend.as_deref(), Some("env"));
        let script = env_script(&cfg, true, ShellKind::Bash);
        assert!(script.contains("http_proxy"));
        let unset = env_script(&cfg, false, ShellKind::Bash);
        assert!(unset.starts_with("# clush system proxy is not active.\nunset http_proxy"));
        deactivate(&paths).unwrap();
        assert!(!paths.proxy_env().exists());
        assert!(!status(&cfg, &paths).active);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gvariant_escaping() {
        assert_eq!(
            gvariant_string_list(&["localhost".into(), "a'b".into()]),
            "['localhost', 'a\\'b']"
        );
    }

    #[test]
    fn shell_hook_paths_are_quoted() {
        let paths = Paths::new("/tmp/a b/clash");
        let hook = shell_hook(&paths, ShellKind::Bash);
        assert!(hook.contains("'/tmp/a b/clash/proxy.env'"));
        let fish = shell_hook(&paths, ShellKind::Fish);
        assert!(fish.contains("test -f '/tmp/a b/clash/proxy.fish'"));
    }
}
