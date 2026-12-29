//! Application configuration and filesystem layout.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::util::{HomeLock, atomic_write_str, ensure_private_dir, random_hex};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CONFIG_VERSION: u32 = 1;

pub const DEFAULT_GEOIP_URL: &str =
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat";
pub const DEFAULT_GEOSITE_URL: &str =
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat";
pub const DEFAULT_MMDB_URL: &str =
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/country.mmdb";
pub const DEFAULT_ASN_URL: &str =
    "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/GeoLite2-ASN.mmdb";

/// Resolve the default data directory.
pub fn default_home() -> PathBuf {
    if let Some(home) = std::env::var_os("CLUSH_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("clush");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".config").join("clush");
    }
    PathBuf::from(".clush")
}

/// All files owned by clush live below one directory.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }

    pub fn subscriptions_meta(&self) -> PathBuf {
        self.home.join("subscriptions.toml")
    }

    pub fn subscriptions_dir(&self) -> PathBuf {
        self.home.join("subscriptions")
    }

    pub fn snapshot(&self, id: &str) -> PathBuf {
        self.subscriptions_dir().join(format!("{id}.yaml"))
    }

    pub fn overrides(&self) -> PathBuf {
        self.home.join("overrides.yaml")
    }
    pub fn node_overrides(&self) -> PathBuf {
        self.home.join("node-overrides.yaml")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.home.join("runtime")
    }

    pub fn runtime_config(&self) -> PathBuf {
        self.runtime_dir().join("config.yaml")
    }

    pub fn core_state(&self) -> PathBuf {
        self.home.join("core.state")
    }

    pub fn core_log(&self) -> PathBuf {
        self.home.join("core.log")
    }

    pub fn core_log_old(&self) -> PathBuf {
        self.home.join("core.log.1")
    }

    pub fn proxy_env(&self) -> PathBuf {
        self.home.join("proxy.env")
    }

    pub fn proxy_fish(&self) -> PathBuf {
        self.home.join("proxy.fish")
    }

    pub fn gsettings_backup(&self) -> PathBuf {
        self.home.join("gsettings-proxy.backup")
    }

    pub fn geo_meta(&self) -> PathBuf {
        self.home.join("geo.meta.toml")
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        ensure_private_dir(&self.home)?;
        ensure_private_dir(&self.subscriptions_dir())?;
        ensure_private_dir(&self.runtime_dir())?;
        Ok(())
    }
}

/// Proxy mode understood by mihomo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl ProxyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Global => "global",
            Self::Direct => "direct",
        }
    }
}

impl fmt::Display for ProxyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProxyMode {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rule" => Ok(Self::Rule),
            "global" => Ok(Self::Global),
            "direct" => Ok(Self::Direct),
            other => bail!("invalid mode `{other}` (expected rule, global or direct)"),
        }
    }
}

/// TUN network stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum TunStack {
    #[default]
    Mixed,
    System,
    Gvisor,
    Mips,
}

impl TunStack {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mixed => "mixed",
            Self::System => "system",
            Self::Gvisor => "gvisor",
            Self::Mips => "mips",
        }
    }
}

impl fmt::Display for TunStack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the "system proxy" setting is published to the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum SystemProxyBackend {
    /// Write `proxy.env` / `proxy.fish` for shells (`eval "$(clush env)"`).
    #[default]
    Env,
    /// Configure GNOME proxy settings through `gsettings`.
    Gsettings,
    /// Use GNOME settings when a session bus is available, otherwise env files.
    Auto,
}

impl SystemProxyBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Gsettings => "gsettings",
            Self::Auto => "auto",
        }
    }
}

impl fmt::Display for SystemProxyBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub core: CoreConfig,
    pub proxy: ProxyConfig,
    pub test: TestConfig,
    pub tun: TunConfig,
    pub system_proxy: SystemProxyConfig,
    pub geo: GeoConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CoreConfig {
    /// Optional explicit path to the mihomo core binary.
    pub path: Option<PathBuf>,
    /// Mihomo log level: debug, info, warning, error or silent.
    pub log_level: String,
    /// Seconds to wait for the REST API after launching the core.
    pub startup_timeout_secs: u64,
    /// Seconds to wait after SIGTERM before escalating to SIGKILL.
    pub stop_timeout_secs: u64,
    /// User-Agent used when downloading subscriptions and geo databases.
    pub user_agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    /// Mixed HTTP + SOCKS5 inbound port.
    pub mixed_port: u16,
    pub allow_lan: bool,
    pub bind_address: String,
    pub mode: ProxyMode,
    /// External controller address, e.g. `127.0.0.1:9090`.
    pub controller: String,
    /// REST API bearer secret. Automatically generated when empty.
    pub secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TestConfig {
    pub url: String,
    pub timeout_ms: u64,
    pub concurrency: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TunConfig {
    pub enable: bool,
    pub stack: TunStack,
    /// Interface name; empty lets mihomo choose its default.
    pub device: String,
    pub auto_route: bool,
    pub auto_detect_interface: bool,
    pub strict_route: bool,
    pub mtu: u32,
    pub dns_hijack: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemProxyConfig {
    /// Desired state. Effective only while the core is running.
    pub enable: bool,
    pub backend: SystemProxyBackend,
    pub no_proxy: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeoConfig {
    pub geoip_url: String,
    pub geosite_url: String,
    pub mmdb_url: String,
    pub asn_url: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            core: CoreConfig::default(),
            proxy: ProxyConfig::default(),
            test: TestConfig::default(),
            tun: TunConfig::default(),
            system_proxy: SystemProxyConfig::default(),
            geo: GeoConfig::default(),
        }
    }
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            path: None,
            log_level: "info".to_string(),
            startup_timeout_secs: 12,
            stop_timeout_secs: 8,
            user_agent: "clash.meta".to_string(),
        }
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mixed_port: 7890,
            allow_lan: false,
            bind_address: "127.0.0.1".to_string(),
            mode: ProxyMode::Rule,
            controller: "127.0.0.1:9090".to_string(),
            secret: String::new(),
        }
    }
}

impl Default for TestConfig {
    fn default() -> Self {
        Self {
            url: "https://www.gstatic.com/generate_204".to_string(),
            timeout_ms: 5000,
            concurrency: 8,
        }
    }
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            enable: false,
            stack: TunStack::Mixed,
            device: String::new(),
            auto_route: true,
            auto_detect_interface: true,
            strict_route: false,
            mtu: 9000,
            dns_hijack: vec!["any:53".to_string(), "tcp://any:53".to_string()],
        }
    }
}

impl Default for SystemProxyConfig {
    fn default() -> Self {
        Self {
            enable: false,
            backend: SystemProxyBackend::Env,
            no_proxy: vec![
                "localhost".to_string(),
                "127.0.0.1".to_string(),
                "::1".to_string(),
                "10.0.0.0/8".to_string(),
                "172.16.0.0/12".to_string(),
                "192.168.0.0/16".to_string(),
                "169.254.0.0/16".to_string(),
            ],
        }
    }
}

impl Default for GeoConfig {
    fn default() -> Self {
        Self {
            geoip_url: DEFAULT_GEOIP_URL.to_string(),
            geosite_url: DEFAULT_GEOSITE_URL.to_string(),
            mmdb_url: DEFAULT_MMDB_URL.to_string(),
            asn_url: DEFAULT_ASN_URL.to_string(),
        }
    }
}

impl AppConfig {
    /// Load `config.toml`, creating it with defaults on first use.
    pub fn load_or_init(paths: &Paths) -> Result<Self> {
        paths.ensure_dirs()?;
        if paths.config().try_exists()? {
            let cfg = Self::load(paths)?;
            if !cfg.proxy.secret.trim().is_empty() {
                return Ok(cfg);
            }
        }

        // Another process may have initialized or edited the config while we
        // waited. Publish a validated config with a secret in a single rename.
        let _lock = HomeLock::acquire(&paths.home)?;
        let mut cfg = if paths.config().try_exists()? {
            Self::load(paths)?
        } else {
            Self::default()
        };
        if cfg.proxy.secret.trim().is_empty() {
            cfg.proxy.secret = random_hex(24);
            cfg.validate()?;
            cfg.save(paths)?;
        }
        Ok(cfg)
    }

    /// Read without taking the lock or writing files, including inside a transaction.
    pub(crate) fn load(paths: &Paths) -> Result<Self> {
        let path = paths.config();
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate semantic constraints and normalize simple values.
    pub fn validate(&self) -> Result<()> {
        if self.version != CONFIG_VERSION {
            bail!(
                "unsupported config version {} (this build understands version {})",
                self.version,
                CONFIG_VERSION
            );
        }
        if self.proxy.mixed_port == 0 {
            bail!("proxy.mixed_port must be between 1 and 65535");
        }
        let bind = self.proxy.bind_address.trim();
        if bind.is_empty()
            || !bind.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '.' | ':' | '-' | '_' | '*' | '[' | ']' | '%')
            })
        {
            bail!(
                "proxy.bind_address must be an IP address, hostname, `*` or `0.0.0.0` \
                 (letters, digits, `. : - _ * [ ] %` only)"
            );
        }
        validate_host_port("proxy.controller", &self.proxy.controller)?;
        if controller_port(&self.proxy.controller) == Some(self.proxy.mixed_port) {
            bail!(
                "proxy.controller and proxy.mixed_port cannot use the same port ({})",
                self.proxy.mixed_port
            );
        }
        if self.proxy.secret.chars().any(|c| c.is_control()) {
            bail!("proxy.secret cannot contain control characters");
        }
        let valid_levels = ["debug", "info", "warning", "error", "silent"];
        if !valid_levels.contains(&self.core.log_level.as_str()) {
            bail!("core.log_level must be one of: {}", valid_levels.join(", "));
        }
        if self.core.startup_timeout_secs == 0 || self.core.startup_timeout_secs > 300 {
            bail!("core.startup_timeout_secs must be between 1 and 300");
        }
        if self.core.stop_timeout_secs == 0 || self.core.stop_timeout_secs > 120 {
            bail!("core.stop_timeout_secs must be between 1 and 120");
        }
        if self.core.user_agent.trim().is_empty() {
            bail!("core.user_agent cannot be empty");
        }
        validate_test_url("test.url", &self.test.url)?;
        if !(100..=60_000).contains(&self.test.timeout_ms) {
            bail!("test.timeout_ms must be between 100 and 60000");
        }
        if !(1..=64).contains(&self.test.concurrency) {
            bail!("test.concurrency must be between 1 and 64");
        }
        if !(576..=65_535).contains(&self.tun.mtu) {
            bail!("tun.mtu must be between 576 and 65535");
        }
        if self
            .tun
            .device
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("tun.device cannot contain whitespace or control characters");
        }
        if self.tun.dns_hijack.is_empty() {
            bail!("tun.dns_hijack must contain at least one entry");
        }
        for url in [
            &self.geo.geoip_url,
            &self.geo.geosite_url,
            &self.geo.mmdb_url,
            &self.geo.asn_url,
        ] {
            validate_http_url("geo url", url)?;
        }
        for item in &self.system_proxy.no_proxy {
            if item
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
            {
                bail!(
                    "system_proxy.no_proxy entries cannot contain spaces, quotes, \
                     backslashes or control characters"
                );
            }
        }
        Ok(())
    }

    /// Persist the config, creating parent directories as needed.
    pub fn save(&self, paths: &Paths) -> Result<()> {
        ensure_private_dir(&paths.home)?;
        let mut body = toml::to_string_pretty(self).context("serializing config")?;
        if !body.ends_with('\n') {
            body.push('\n');
        }
        let text = format!("# clush configuration (see docs/reference/configuration.md)\n{body}");
        atomic_write_str(&paths.config(), &text, 0o600)
    }
}

/// Validate a `host:port` endpoint (IPv6 hosts use `[addr]:port`).
pub fn validate_host_port(label: &str, value: &str) -> Result<()> {
    let value = value.trim();
    if value.is_empty() {
        bail!("{label} cannot be empty");
    }
    let (host, port) = split_host_port(value)
        .ok_or_else(|| anyhow!("{label} must have the form host:port, got `{value}`"))?;
    if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
        bail!("{label} has an invalid host in `{value}`");
    }
    let port: u16 = port
        .parse()
        .map_err(|_| anyhow!("{label} has an invalid port in `{value}`"))?;
    if port == 0 {
        bail!("{label} port must be non-zero");
    }
    Ok(())
}

/// Extract the port from a validated `host:port` string.
pub fn controller_port(endpoint: &str) -> Option<u16> {
    split_host_port(endpoint).and_then(|(_, p)| p.parse().ok())
}

pub fn split_host_port(endpoint: &str) -> Option<(&str, &str)> {
    let endpoint = endpoint.trim();
    if let Some(rest) = endpoint.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let port = rest.get(end + 1..)?.strip_prefix(':')?;
        return Some((host, port));
    }
    let idx = endpoint.rfind(':')?;
    let host = &endpoint[..idx];
    let port = &endpoint[idx + 1..];
    if host.contains(':') {
        // Unbracketed IPv6 is ambiguous and not supported for endpoints.
        return None;
    }
    Some((host, port))
}

pub fn validate_http_url(label: &str, url: &str) -> Result<()> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("{label} must start with http:// or https://");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("{label} cannot contain whitespace or control characters");
    }
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or("");
    if rest.is_empty()
        || rest.starts_with('/')
        || rest.contains('\\')
        || url::Url::parse(url).is_err()
    {
        bail!("{label} must have a valid host and port");
    }
    Ok(())
}

fn validate_test_url(label: &str, url: &str) -> Result<()> {
    validate_http_url(label, url)
}

/// Ensure the home directory exists (used by code paths that touch files directly).
pub fn ensure_home(path: &Path) -> Result<()> {
    ensure_private_dir(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let mut cfg = AppConfig::default();
        cfg.proxy.secret = "secret".to_string();
        cfg.validate().unwrap();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let round: AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(round.proxy.mixed_port, 7890);
        assert_eq!(round.proxy.mode, ProxyMode::Rule);
        assert_eq!(round.tun.stack, TunStack::Mixed);
        assert_eq!(round.system_proxy.backend, SystemProxyBackend::Env);
        assert_eq!(round.geo.geoip_url, DEFAULT_GEOIP_URL);
    }

    #[test]
    fn parses_partial_config_with_defaults() {
        let cfg: AppConfig = toml::from_str("[proxy]\nmixed_port = 8888\n").unwrap();
        assert_eq!(cfg.proxy.mixed_port, 8888);
        assert_eq!(cfg.test.timeout_ms, 5000);
        assert_eq!(cfg.proxy.controller, "127.0.0.1:9090");
    }

    #[test]
    fn concurrent_initialization_publishes_one_secret() {
        let home = std::env::temp_dir().join(format!("clush-init-{}", random_hex(6)));
        let paths = Paths::new(&home);
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        AppConfig::load_or_init(&paths).unwrap().proxy.secret
                    })
                })
                .collect::<Vec<_>>();
            let secrets = handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>();
            let persisted = AppConfig::load(&paths).unwrap().proxy.secret;
            assert_eq!(persisted.len(), 48);
            assert!(secrets.iter().all(|s| s == &persisted));
        });
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn rejects_conflicting_ports() {
        let mut cfg = AppConfig::default();
        cfg.proxy.secret = "s".into();
        cfg.proxy.controller = "127.0.0.1:7890".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn rejects_shell_unsafe_bind_and_no_proxy() {
        let mut cfg = AppConfig::default();
        cfg.proxy.secret = "s".into();
        cfg.proxy.bind_address = "127.0.0.1; rm -rf /".into();
        assert!(cfg.validate().is_err());
        cfg.proxy.bind_address = "0.0.0.0".into();
        cfg.validate().unwrap();
        cfg.proxy.bind_address = "*".into();
        cfg.validate().unwrap();
        cfg.system_proxy.no_proxy.push("bad'value".into());
        assert!(cfg.validate().is_err());
        cfg.system_proxy.no_proxy.pop();
        cfg.system_proxy.no_proxy.push("bad value".into());
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn host_port_parsing() {
        assert_eq!(
            split_host_port("127.0.0.1:9090"),
            Some(("127.0.0.1", "9090"))
        );
        assert_eq!(split_host_port("[::1]:9090"), Some(("::1", "9090")));
        assert_eq!(split_host_port("::1:9090"), None);
        assert_eq!(split_host_port("localhost"), None);
        assert!(validate_host_port("x", "localhost:abc").is_err());
        assert!(validate_host_port("x", "localhost:0").is_err());
        assert!(validate_host_port("x", "localhost:443").is_ok());
    }

    #[test]
    fn mode_roundtrip() {
        for mode in [ProxyMode::Rule, ProxyMode::Global, ProxyMode::Direct] {
            let s = mode.to_string();
            assert_eq!(s.parse::<ProxyMode>().unwrap(), mode);
        }
        assert!("bogus".parse::<ProxyMode>().is_err());
    }
}
