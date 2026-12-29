//! Client for the mihomo external controller (REST API).

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::ProxyMode;
use crate::util::percent_encode;

#[derive(Debug, Clone)]
pub struct ApiClient {
    base: String,
    secret: String,
    timeout: Duration,
    agent: ureq::Agent,
}

#[derive(Debug, Clone)]
pub enum ApiError {
    Timeout,
    Transport(String),
    Http { status: u16, message: String },
    Decode(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("controller request timed out"),
            Self::Transport(msg) => write!(f, "controller unreachable: {msg}"),
            Self::Http { status, message } => {
                if message.is_empty() {
                    write!(f, "controller returned HTTP {status}")
                } else {
                    write!(f, "controller returned HTTP {status}: {message}")
                }
            }
            Self::Decode(msg) => write!(f, "invalid controller response: {msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<ureq::Error> for ApiError {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(_) => Self::Timeout,
            ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => Self::Timeout,
            other => Self::Transport(other.to_string()),
        }
    }
}

impl ApiClient {
    pub fn new(addr: &str, secret: &str) -> Self {
        let addr = normalize_client_addr(addr);
        let base = if addr.starts_with("http://") || addr.starts_with("https://") {
            addr.trim_end_matches('/').to_string()
        } else {
            format!("http://{}", addr.trim_end_matches('/'))
        };
        Self {
            base,
            secret: secret.to_string(),
            timeout: Duration::from_secs(5),
            // Clones share the connection pool. Keep authenticated requests
            // on the configured controller, even on redirects.
            agent: ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .build()
                .new_agent(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn addr(&self) -> &str {
        self.base.strip_prefix("http://").unwrap_or(&self.base)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<String, ApiError> {
        let url = self.url(path);
        let timeout = Some(timeout.unwrap_or(self.timeout));
        let auth = format!("Bearer {}", self.secret);
        let mut response = match method {
            "GET" => self
                .agent
                .get(&url)
                .header("Authorization", auth)
                .config()
                .timeout_global(timeout)
                .build()
                .call()?,
            "PUT" | "PATCH" => {
                let request = if method == "PUT" {
                    self.agent.put(&url)
                } else {
                    self.agent.patch(&url)
                };
                request
                    .header("Authorization", auth)
                    .config()
                    .timeout_global(timeout)
                    .build()
                    .send_json(body)?
            }
            other => {
                return Err(ApiError::Transport(format!(
                    "unsupported HTTP method {other}"
                )));
            }
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            // Preserve the HTTP status even if the error page is huge, truncated
            // or not UTF-8. Bound and sanitize both JSON and plain-text messages.
            let mut bytes = Vec::new();
            let _ = response
                .body_mut()
                .as_reader()
                .take(8192)
                .read_to_end(&mut bytes);
            let text = String::from_utf8_lossy(&bytes);
            let json = serde_json::from_str::<Value>(&text).ok();
            let message = json
                .as_ref()
                .and_then(|v| v.get("message")?.as_str())
                .unwrap_or(&text)
                .trim()
                .chars()
                .take(300)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            return Err(ApiError::Http { status, message });
        }
        response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_string()
            .map_err(ApiError::from)
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, ApiError> {
        let text = self.send("GET", path, None, None)?;
        serde_json::from_str(&text).map_err(|e| ApiError::Decode(e.to_string()))
    }

    /// `GET /version`; used as the readiness probe.
    pub fn version(&self) -> Result<VersionInfo, ApiError> {
        self.get_json("/version")
    }

    pub fn configs(&self) -> Result<ConfigsView, ApiError> {
        self.get_json("/configs")
    }

    /// All proxies and proxy groups, keyed by name.
    pub fn proxies(&self) -> Result<HashMap<String, ProxyInfo>, ApiError> {
        #[derive(Deserialize)]
        struct Wrapper {
            proxies: HashMap<String, ProxyInfo>,
        }
        let wrapper: Wrapper = self.get_json("/proxies")?;
        Ok(wrapper.proxies)
    }

    /// Select `node` inside selector group `group`.
    pub fn select_proxy(&self, group: &str, node: &str) -> Result<(), ApiError> {
        let path = proxy_path(group);
        self.send("PUT", &path, Some(&json!({ "name": node })), None)?;
        Ok(())
    }

    /// Change routing mode (`rule`, `global`, `direct`) at runtime.
    pub fn set_mode(&self, mode: ProxyMode) -> Result<(), ApiError> {
        self.send(
            "PATCH",
            "/configs",
            Some(&json!({ "mode": mode.as_str() })),
            None,
        )?;
        Ok(())
    }

    /// Hot-reload a config file. Used after subscription / rule edits.
    pub fn reload_config(&self, path: &str) -> Result<(), ApiError> {
        self.send(
            "PUT",
            "/configs?force=true",
            Some(&json!({ "path": path })),
            Some(Duration::from_secs(20)),
        )?;
        Ok(())
    }

    /// Measure delay of one proxy/group through `url`.
    pub fn delay(&self, name: &str, url: &str, timeout_ms: u64) -> DelayOutcome {
        let path = format!(
            "{}/delay?timeout={}&url={}",
            proxy_path(name),
            timeout_ms,
            percent_encode(url)
        );
        let timeout = Duration::from_millis(timeout_ms.saturating_add(3_000).max(4_000));
        let text = match self.send("GET", &path, None, Some(timeout)) {
            Ok(t) => t,
            Err(ApiError::Timeout) => return DelayOutcome::Timeout,
            Err(ApiError::Http { status, message }) => {
                if status == 408
                    || status == 504
                    || message.to_ascii_lowercase().contains("timeout")
                {
                    return DelayOutcome::Timeout;
                }
                return DelayOutcome::Failed {
                    message: if message.is_empty() {
                        format!("HTTP {status}")
                    } else {
                        message
                    },
                };
            }
            Err(e) => {
                return DelayOutcome::Failed {
                    message: e.to_string(),
                };
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => match v.get("delay").and_then(Value::as_u64) {
                Some(delay) if delay > 0 => DelayOutcome::Ok {
                    delay_ms: delay.min(u32::MAX as u64) as u32,
                },
                _ => DelayOutcome::Failed {
                    message: "missing delay in response".to_string(),
                },
            },
            Err(e) => DelayOutcome::Failed {
                message: format!("invalid delay response: {e}"),
            },
        }
    }
}

/// Turn wildcard bind addresses into loopback addresses usable by a client.
fn normalize_client_addr(addr: &str) -> String {
    let addr = addr.trim();
    let (scheme, rest) = match addr.split_once("://") {
        Some((s, r)) => (Some(s), r),
        None => (None, addr),
    };
    let (host, port) = if let Some(rest) = rest.strip_prefix('[') {
        match rest.split_once("]:") {
            Some((h, p)) => (h, p),
            None => return addr.to_string(),
        }
    } else {
        match rest.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h, p),
            _ => return addr.to_string(),
        }
    };
    let normalized = match host {
        "*" | "0.0.0.0" => format!("127.0.0.1:{port}"),
        "::" => format!("[::1]:{port}"),
        _ => return addr.to_string(),
    };
    match scheme {
        Some(s) => format!("{s}://{normalized}"),
        None => normalized,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct VersionInfo {
    #[serde(default)]
    pub meta: bool,
    pub version: String,
}

impl fmt::Display for VersionInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.version)
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ConfigsView {
    #[serde(default)]
    pub mode: String,
    #[serde(rename = "mixed-port", default)]
    pub mixed_port: u16,
    #[serde(rename = "allow-lan", default)]
    pub allow_lan: bool,
    #[serde(rename = "bind-address", default)]
    pub bind_address: Option<String>,
    #[serde(default)]
    pub tun: Option<TunView>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct TunView {
    #[serde(default)]
    pub enable: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ProxyInfo {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub now: Option<String>,
    #[serde(default)]
    pub all: Option<Vec<String>>,
    #[serde(default)]
    pub history: Vec<HistoryItem>,
    #[serde(default)]
    pub alive: Option<bool>,
    #[serde(default)]
    pub udp: Option<bool>,
}

impl ProxyInfo {
    /// Latest delay stored by mihomo, if any.
    pub fn last_delay(&self) -> Option<u32> {
        self.history.iter().rev().find_map(|h| {
            if h.delay > 0 {
                Some(h.delay.min(u32::MAX as u64) as u32)
            } else {
                None
            }
        })
    }

    pub fn is_group(&self) -> bool {
        self.all.is_some()
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct HistoryItem {
    #[serde(default)]
    pub delay: u64,
    #[serde(default)]
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum DelayOutcome {
    Ok { delay_ms: u32 },
    Timeout,
    Failed { message: String },
}

impl DelayOutcome {
    pub fn delay(&self) -> Option<u32> {
        match self {
            Self::Ok { delay_ms } => Some(*delay_ms),
            _ => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Ok { delay_ms } => format!("{delay_ms} ms"),
            Self::Timeout => "timeout".to_string(),
            Self::Failed { message } => {
                if message.is_empty() {
                    "failed".to_string()
                } else {
                    format!("failed: {message}")
                }
            }
        }
    }
}

impl fmt::Display for DelayOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// Parse a URL-encoded path segment for tests / diagnostics.
pub fn proxy_path(name: &str) -> String {
    format!("/proxies/{}", percent_encode(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_normalization() {
        let c = ApiClient::new("127.0.0.1:9090", "s");
        assert_eq!(c.addr(), "127.0.0.1:9090");
        assert_eq!(c.url("/version"), "http://127.0.0.1:9090/version");
        let c = ApiClient::new("http://[::1]:9090/", "s");
        assert_eq!(c.url("/version"), "http://[::1]:9090/version");
        let c = ApiClient::new("*:9090", "s");
        assert_eq!(c.addr(), "127.0.0.1:9090");
        let c = ApiClient::new("0.0.0.0:9090", "s");
        assert_eq!(c.addr(), "127.0.0.1:9090");
        let c = ApiClient::new("[::]:9090", "s");
        assert_eq!(c.addr(), "[::1]:9090");
    }

    #[test]
    fn delay_outcome_labels() {
        assert_eq!(DelayOutcome::Ok { delay_ms: 42 }.label(), "42 ms");
        assert_eq!(DelayOutcome::Timeout.label(), "timeout");
        assert_eq!(
            DelayOutcome::Failed {
                message: "boom".into()
            }
            .label(),
            "failed: boom"
        );
        assert_eq!(DelayOutcome::Timeout.delay(), None);
    }

    #[test]
    fn proxy_path_encodes_names() {
        assert_eq!(proxy_path("Proxy Group"), "/proxies/Proxy%20Group");
        assert_eq!(proxy_path("香港 01"), "/proxies/%E9%A6%99%E6%B8%AF%2001");
    }
}
