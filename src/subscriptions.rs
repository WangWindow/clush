//! Subscription metadata, URL handling and Clash YAML snapshot inspection.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use crate::auto_update::AutoUpdate;
use crate::config::{Paths, validate_http_url};
use crate::util::{atomic_write_str, random_hex, validate_display_name};

pub const SUBSCRIPTIONS_VERSION: u32 = 1;
/// Reject oversized subscription snapshots (32 MiB is far above normal configs).
pub const MAX_SUBSCRIPTION_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub auto_update: AutoUpdate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionsFile {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Active subscription id. Always kept consistent by the engine.
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
}

fn default_version() -> u32 {
    SUBSCRIPTIONS_VERSION
}

impl Default for SubscriptionsFile {
    fn default() -> Self {
        Self {
            version: SUBSCRIPTIONS_VERSION,
            active: None,
            subscriptions: Vec::new(),
        }
    }
}

impl SubscriptionsFile {
    pub fn load(paths: &Paths) -> Result<Self> {
        let path = paths.subscriptions_meta();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let file: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if file.version != SUBSCRIPTIONS_VERSION {
            bail!(
                "unsupported subscriptions file version {} in {}",
                file.version,
                path.display()
            );
        }
        // Snapshot paths are derived from IDs, including on update and removal.
        let mut ids = HashSet::new();
        for sub in &file.subscriptions {
            if sub.id.is_empty() || sub.id.contains('/') || sub.id.chars().any(char::is_control) {
                bail!("invalid subscription id in {}", path.display());
            }
            if !ids.insert(&sub.id) {
                bail!("duplicate subscription id in {}", path.display());
            }
        }
        Ok(file)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let body = toml::to_string_pretty(self).context("serializing subscriptions metadata")?;
        atomic_write_str(&paths.subscriptions_meta(), &body, 0o600)
    }

    pub fn active(&self) -> Option<&Subscription> {
        let id = self.active.as_deref()?;
        self.subscriptions.iter().find(|s| s.id == id)
    }

    /// Resolve a subscription by exact id, name or unique id prefix.
    pub fn resolve(&self, query: &str) -> Result<&Subscription> {
        let query = query.trim();
        if query.is_empty() {
            bail!("subscription identifier cannot be empty");
        }
        if let Some(sub) = self.subscriptions.iter().find(|s| s.id == query) {
            return Ok(sub);
        }
        if let Some(sub) = self.subscriptions.iter().find(|s| s.name == query) {
            return Ok(sub);
        }
        let lower = query.to_ascii_lowercase();
        let by_name: Vec<&Subscription> = self
            .subscriptions
            .iter()
            .filter(|s| s.name.eq_ignore_ascii_case(&lower))
            .collect();
        if by_name.len() == 1 {
            return Ok(by_name[0]);
        }
        let by_prefix: Vec<&Subscription> = self
            .subscriptions
            .iter()
            .filter(|s| s.id.starts_with(&lower))
            .collect();
        if by_prefix.len() == 1 {
            return Ok(by_prefix[0]);
        }
        if by_name.len() > 1 || by_prefix.len() > 1 {
            bail!("subscription `{query}` is ambiguous; use its id");
        }
        bail!("subscription `{query}` not found")
    }

    /// Pick a unique display name, appending `-2`, `-3`, ... when needed.
    pub fn unique_name(&self, desired: &str, ignore_id: Option<&str>) -> String {
        let base = desired.trim();
        let taken = |candidate: &str| {
            self.subscriptions
                .iter()
                .any(|s| Some(s.id.as_str()) != ignore_id && s.name.eq_ignore_ascii_case(candidate))
        };
        if !taken(base) {
            return base.to_string();
        }
        for n in 2..10_000 {
            let candidate = format!("{base}-{n}");
            if !taken(&candidate) {
                return candidate;
            }
        }
        format!("{base}-{}", random_hex(2))
    }

    pub fn contains_name(&self, name: &str, ignore_id: Option<&str>) -> bool {
        self.subscriptions
            .iter()
            .any(|s| Some(s.id.as_str()) != ignore_id && s.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn new_id(&self) -> String {
        let existing: HashSet<&str> = self.subscriptions.iter().map(|s| s.id.as_str()).collect();
        loop {
            let id = random_hex(5);
            if !existing.contains(id.as_str()) {
                return id;
            }
        }
    }
}

/// Basic facts extracted from a Clash/mihomo YAML snapshot.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SnapshotInfo {
    pub proxies: usize,
    pub groups: usize,
    pub providers: usize,
    pub rules: usize,
    pub group_names: Vec<String>,
}

/// Validate subscription URL forms we accept: HTTP(S) and `file://`.
pub fn validate_subscription_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() {
        bail!("subscription URL cannot be empty");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("subscription URL cannot contain whitespace or control characters");
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        validate_http_url("subscription URL", url)?;
        return Ok(url.to_string());
    }
    if url.starts_with("file://") {
        let path = file_url_to_path(url)?;
        if path.as_os_str().is_empty() {
            bail!("file:// subscription URL has no path");
        }
        return Ok(url.to_string());
    }
    bail!("subscription URL must start with http://, https:// or file://");
}

/// Convert a `file://` URL to a local path (minimal percent decoding).
pub fn file_url_to_path(url: &str) -> Result<PathBuf> {
    let rest = url
        .strip_prefix("file://")
        .ok_or_else(|| anyhow!("not a file:// URL: {url}"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let rest = if let Some(after) = rest.strip_prefix("localhost/") {
        format!("/{after}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        bail!("file:// URL must point to an absolute path (file:///path/to/file)");
    };
    let bytes = percent_decode(&rest)?;
    let path = String::from_utf8(bytes).map_err(|_| anyhow!("file:// URL is not valid UTF-8"))?;
    if path.contains('\0') {
        bail!("file:// URL contains a NUL byte");
    }
    Ok(PathBuf::from(path))
}

fn percent_decode(input: &str) -> Result<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                bail!("invalid percent escape in file:// URL");
            }
            let hi = hex_val(bytes[i + 1]).ok_or_else(|| anyhow!("invalid percent escape"))?;
            let lo = hex_val(bytes[i + 2]).ok_or_else(|| anyhow!("invalid percent escape"))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse and lightly validate subscription bytes.
///
/// Returns the parsed YAML document and some counts used by the CLI/TUI.
pub fn parse_snapshot_bytes(bytes: &[u8]) -> Result<(Value, SnapshotInfo)> {
    if bytes.is_empty() {
        bail!("subscription response is empty");
    }
    if bytes.len() > MAX_SUBSCRIPTION_BYTES {
        bail!(
            "subscription response is too large ({} bytes, limit {} bytes)",
            bytes.len(),
            MAX_SUBSCRIPTION_BYTES
        );
    }
    let text = std::str::from_utf8(bytes).context("subscription is not valid UTF-8 text")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('<') {
        bail!("subscription returned HTML/XML instead of Clash YAML (check the URL or User-Agent)");
    }
    if text.trim().is_empty() {
        bail!("subscription response is empty");
    }
    let value: Value = serde_yaml::from_str(text).context("subscription is not valid YAML")?;
    let info = snapshot_info(&value)?;
    Ok((value, info))
}

/// Extract and validate basic subscription structure from a YAML document.
pub fn snapshot_info(value: &Value) -> Result<SnapshotInfo> {
    let map = value
        .as_mapping()
        .ok_or_else(|| anyhow!("subscription YAML must be a mapping at the top level"))?;
    let get = |key: &str| map.get(Value::String(key.to_string()));

    let seq_len = |key: &str| -> Result<usize> {
        match get(key) {
            None | Some(Value::Null) => Ok(0),
            Some(Value::Sequence(seq)) => Ok(seq.len()),
            Some(_) => bail!("`{key}` must be a YAML list"),
        }
    };

    let proxies = seq_len("proxies")?;
    let groups = seq_len("proxy-groups")?;
    let rules = seq_len("rules")?;
    let providers = match get("proxy-providers") {
        None | Some(Value::Null) => 0,
        Some(Value::Mapping(m)) => m.len(),
        Some(_) => bail!("`proxy-providers` must be a YAML mapping"),
    };
    if proxies == 0 && providers == 0 && groups == 0 {
        bail!("not a Clash/mihomo subscription: no proxies, proxy-providers or proxy-groups found");
    }

    let mut group_names = Vec::new();
    if let Some(Value::Sequence(seq)) = get("proxy-groups") {
        for item in seq {
            if let Some(name) = item
                .as_mapping()
                .and_then(|m| m.get(Value::String("name".to_string())))
                .and_then(Value::as_str)
            {
                group_names.push(name.to_string());
            }
        }
    }

    Ok(SnapshotInfo {
        proxies,
        groups,
        providers,
        rules,
        group_names,
    })
}

/// Compare in bounded chunks instead of keeping two full snapshots in memory.
pub(crate) fn snapshot_matches(path: &Path, bytes: &[u8]) -> bool {
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
    {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buffer = [0; 16 * 1024];
    bytes.chunks(buffer.len()).all(|chunk| {
        let part = &mut buffer[..chunk.len()];
        file.read_exact(part).is_ok() && part == chunk
    })
}

/// Parse a saved snapshot file.
pub fn load_snapshot(path: &Path) -> Result<(Value, SnapshotInfo)> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    parse_snapshot_bytes(&bytes).with_context(|| format!("parsing snapshot {}", path.display()))
}

/// Derive a friendly name from a subscription URL.
pub fn derive_name(url: &str, existing: &SubscriptionsFile) -> String {
    let raw = if url.starts_with("file://") {
        file_url_to_path(url)
            .ok()
            .and_then(|path| path.file_stem()?.to_str().map(str::to_owned))
    } else {
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
    }
    .unwrap_or_default();
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(48).collect();
    let base =
        validate_display_name("subscription", &cleaned).unwrap_or_else(|_| "subscription".into());
    existing.unique_name(&base, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
mixed-port: 1234
proxies:
  - name: n1
    type: ss
    server: 127.0.0.1
    port: 1
    cipher: aes-128-gcm
    password: x
proxy-groups:
  - name: Proxy
    type: select
    proxies: [n1, DIRECT]
rules:
  - MATCH,Proxy
"#;

    #[test]
    fn parses_valid_snapshot() {
        let (_, info) = parse_snapshot_bytes(SAMPLE.as_bytes()).unwrap();
        assert_eq!(info.proxies, 1);
        assert_eq!(info.groups, 1);
        assert_eq!(info.rules, 1);
        assert_eq!(info.group_names, vec!["Proxy"]);
    }

    #[test]
    fn rejects_html_and_non_clash_yaml() {
        assert!(parse_snapshot_bytes(b"<html>oops</html>").is_err());
        assert!(parse_snapshot_bytes(b"foo: bar\n").is_err());
        assert!(parse_snapshot_bytes(b"just text").is_err());
        let err = parse_snapshot_bytes(b"proxies: []\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no proxies"));
    }

    #[test]
    fn derived_names_never_include_url_credentials_or_queries() {
        let empty = SubscriptionsFile::default();
        assert_eq!(
            derive_name("https://user:pass@example.org?token=x@y", &empty),
            "example.org"
        );
        assert_eq!(derive_name("http://[::1]:8080/sub", &empty), "[::1]");
        assert_eq!(
            derive_name("file:///tmp/my%20proxy.yaml#tag", &empty),
            "my proxy"
        );
        for url in [
            "https://?token=x",
            "http://example.org:99999",
            "file:///tmp/%00x",
        ] {
            assert!(validate_subscription_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn file_urls() {
        assert_eq!(
            file_url_to_path("file:///tmp/a%20b.yaml").unwrap(),
            PathBuf::from("/tmp/a b.yaml")
        );
        assert_eq!(
            file_url_to_path("file://localhost/tmp/x.yaml").unwrap(),
            PathBuf::from("/tmp/x.yaml")
        );
        assert!(file_url_to_path("file://relative.yaml").is_err());
        assert!(validate_subscription_url("https://example.com/sub").is_ok());
        assert!(validate_subscription_url("ftp://example.com/sub").is_err());
        assert!(validate_subscription_url("file:///tmp/x").is_ok());
    }

    #[test]
    fn unique_names_and_resolution() {
        let mut file = SubscriptionsFile::default();
        file.subscriptions.push(Subscription {
            id: "aaaa1111".into(),
            name: "Provider".into(),
            url: "https://example.com/a".into(),
            created_at: 1,
            updated_at: 1,
            auto_update: Default::default(),
        });
        assert_eq!(file.unique_name("Provider", None), "Provider-2");
        assert_eq!(file.unique_name("provider", Some("aaaa1111")), "provider");
        assert_eq!(file.resolve("Provider").unwrap().id, "aaaa1111");
        assert_eq!(file.resolve("aaaa").unwrap().id, "aaaa1111");
        assert!(file.resolve("nope").is_err());
        file.subscriptions.push(Subscription {
            id: "bbbb2222".into(),
            name: "Other".into(),
            url: "https://example.com/b".into(),
            created_at: 1,
            updated_at: 1,
            auto_update: Default::default(),
        });
        assert_eq!(file.resolve("b").unwrap().id, "bbbb2222");
        assert!(file.resolve("c").is_err());
    }
}
