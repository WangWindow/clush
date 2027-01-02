//! Subscription compatibility layer.
//!
//! Providers do not all return Clash YAML. This module accepts:
//!   * Clash/mihomo YAML (used as-is)
//!   * base64-wrapped Clash YAML
//!   * a plain or base64-wrapped newline-separated proxy URI list
//!     (`ss`, `ssr`, `vmess`, `vless`, `trojan`, `hysteria`, `hysteria2`/`hy2`,
//!     `tuic`, `socks`/`socks5`, `http`/`https`, `anytls`)
//!
//! Everything is normalised into a small Clash YAML document with a `Proxy`
//! selector group (all nodes + `DIRECT`) and a `MATCH,Proxy` rule. The rest of
//! `clush` therefore only needs to understand one snapshot format.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::percent_decode_str;
use serde_json::Value as Json;
use serde_yaml::{Mapping, Value};
use url::form_urlencoded;
use url::{Host, Url};

use crate::subscriptions::{MAX_SUBSCRIPTION_BYTES, parse_snapshot_bytes};

/// Detected format of a downloaded subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionFormat {
    Clash,
    ClashBase64,
    UriList,
    UriListBase64,
    Sip008,
    Sip008Base64,
}

impl SubscriptionFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clash => "clash",
            Self::ClashBase64 => "clash+base64",
            Self::UriList => "uri-list",
            Self::UriListBase64 => "uri-list+base64",
            Self::Sip008 => "sip008",
            Self::Sip008Base64 => "sip008+base64",
        }
    }
}

impl fmt::Display for SubscriptionFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A subscription normalised to Clash/mihomo YAML.
#[derive(Debug, Clone)]
pub struct NormalizedSubscription {
    pub yaml: Vec<u8>,
    pub format: SubscriptionFormat,
    pub node_count: usize,
}

type Params = HashMap<String, String>;

/// Detect the subscription format and convert it to Clash YAML when needed.
pub fn normalize_subscription(bytes: &[u8]) -> Result<NormalizedSubscription> {
    normalize_bytes(Cow::Borrowed(bytes))
}

/// Reuse the download buffer when the provider already returns Clash YAML.
pub(crate) fn normalize_bytes(bytes: Cow<'_, [u8]>) -> Result<NormalizedSubscription> {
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

    // Already Clash/mihomo YAML: keep the original bytes untouched.
    let clash_error = match parse_snapshot_bytes(&bytes) {
        Ok((_, info)) => {
            return Ok(NormalizedSubscription {
                yaml: bytes.into_owned(),
                format: SubscriptionFormat::Clash,
                node_count: info.proxies,
            });
        }
        Err(e) => e,
    };

    let text = match std::str::from_utf8(&bytes) {
        Ok(t) => t.strip_prefix('\u{feff}').unwrap_or(t),
        Err(_) => {
            bail!("unsupported subscription format: not UTF-8 text and not valid Clash/mihomo YAML")
        }
    };
    if text.trim_start().starts_with('<') {
        // Preserve the clear HTML/XML error from the Clash parser.
        return Err(clash_error);
    }
    if text.trim().is_empty() {
        bail!("subscription response is empty");
    }

    let mut uri_error: Option<anyhow::Error> = None;

    // Shadowsocks SIP008 JSON (raw).
    if let Some(result) = parse_sip008(text) {
        match result {
            Ok(nodes) => {
                let (yaml, count) = build_clash_yaml(nodes)?;
                return Ok(NormalizedSubscription {
                    yaml,
                    format: SubscriptionFormat::Sip008,
                    node_count: count,
                });
            }
            Err(e) => uri_error = Some(e),
        }
    }

    // base64(Clash YAML), base64(SIP008 JSON) or base64(URI list).
    if let Some(decoded) = decode_base64_text(text) {
        if let Ok((_, info)) = parse_snapshot_bytes(decoded.as_bytes()) {
            return Ok(NormalizedSubscription {
                yaml: decoded.into_bytes(),
                format: SubscriptionFormat::ClashBase64,
                node_count: info.proxies,
            });
        }
        if let Some(result) = parse_sip008(&decoded) {
            match result {
                Ok(nodes) => {
                    let (yaml, count) = build_clash_yaml(nodes)?;
                    return Ok(NormalizedSubscription {
                        yaml,
                        format: SubscriptionFormat::Sip008Base64,
                        node_count: count,
                    });
                }
                Err(e) => uri_error = Some(e),
            }
        } else {
            match parse_uri_lines(&decoded) {
                Ok((nodes, _skipped)) => {
                    let (yaml, count) = build_clash_yaml(nodes)?;
                    return Ok(NormalizedSubscription {
                        yaml,
                        format: SubscriptionFormat::UriListBase64,
                        node_count: count,
                    });
                }
                Err(e) => uri_error = Some(e),
            }
        }
    }

    // Plain newline-separated proxy URIs.
    match parse_uri_lines(text) {
        Ok((nodes, _skipped)) => {
            let (yaml, count) = build_clash_yaml(nodes)?;
            return Ok(NormalizedSubscription {
                yaml,
                format: SubscriptionFormat::UriList,
                node_count: count,
            });
        }
        Err(e) => {
            if uri_error.is_none() {
                uri_error = Some(e);
            }
        }
    }

    let hint = uri_error
        .map(|e| format!(" ({e:#})"))
        .unwrap_or_else(|| format!(" ({clash_error:#})"));
    bail!(
        "unsupported subscription format: expected Clash/mihomo YAML, base64-encoded Clash YAML, \
         SIP008 JSON, or a plain/base64 proxy URI list (ss, ssr, vmess, vless, trojan, hysteria, hysteria2, \
         tuic, socks, http, anytls){hint}"
    )
}

// ---------------------------------------------------------------------------
// Base64 helpers
// ---------------------------------------------------------------------------

fn decode_base64_any(raw: &str) -> Option<Vec<u8>> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    let trimmed = compact.trim_end_matches('=');
    if trimmed.len() % 4 == 1 {
        return None;
    }
    let mut normalized = String::with_capacity(trimmed.len() + 3);
    for ch in trimmed.chars() {
        match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '+' | '/' => normalized.push(ch),
            '-' => normalized.push('+'),
            '_' => normalized.push('/'),
            _ => return None,
        }
    }
    while !normalized.len().is_multiple_of(4) {
        normalized.push('=');
    }
    STANDARD.decode(normalized.as_bytes()).ok()
}

fn decode_base64_text(raw: &str) -> Option<String> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    // Avoid treating tiny or plain identifiers as base64 payloads.
    if compact.len() < 12 {
        return None;
    }
    let bytes = decode_base64_any(&compact)?;
    if bytes.is_empty() {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn decode_base64_string(raw: &str) -> String {
    match decode_base64_any(raw) {
        Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        None => raw.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Small YAML helpers
// ---------------------------------------------------------------------------

fn ystr(s: impl Into<String>) -> Value {
    Value::String(s.into())
}

fn insert_str(map: &mut Mapping, key: &str, value: impl Into<String>) {
    map.insert(ystr(key), ystr(value));
}

fn insert_bool(map: &mut Mapping, key: &str, value: bool) {
    map.insert(ystr(key), Value::Bool(value));
}

fn insert_num(map: &mut Mapping, key: &str, value: u64) {
    map.insert(ystr(key), Value::Number(value.into()));
}

fn base_node(name: &str, kind: &str, server: &str, port: u16) -> Result<Mapping> {
    if port == 0 {
        bail!("port must be non-zero");
    }
    if server.trim().is_empty() {
        bail!("missing server host");
    }
    let mut node = Mapping::new();
    insert_str(&mut node, "name", name);
    insert_str(&mut node, "type", kind);
    insert_str(&mut node, "server", server);
    insert_num(&mut node, "port", port as u64);
    Ok(node)
}

fn pct_decode(input: &str) -> String {
    percent_decode_str(input).decode_utf8_lossy().into_owned()
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn pget<'a>(params: &'a Params, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(value) = params.get(*key)
            && !value.is_empty()
        {
            return Some(value.as_str());
        }
    }
    None
}

fn query_params(url: &Url) -> Params {
    url.query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect()
}

fn url_host_port(url: &Url) -> Result<(String, u16)> {
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_string(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => bail!("missing server host"),
    };
    let port = url
        .port_or_known_default()
        .ok_or_else(|| anyhow!("missing server port"))?;
    Ok((host, port))
}

fn split_host_port(raw: &str) -> Result<(String, u16)> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        bail!("missing server address");
    }
    let (host, port_text) = if let Some(rest) = raw.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| anyhow!("unterminated IPv6 address"))?;
        let port = after
            .strip_prefix(':')
            .ok_or_else(|| anyhow!("missing port after IPv6 address"))?;
        (host.to_string(), port)
    } else {
        let (host, port) = raw
            .rsplit_once(':')
            .ok_or_else(|| anyhow!("address must be host:port"))?;
        (host.to_string(), port)
    };
    if host.is_empty() || host.contains('/') {
        bail!("invalid server host `{host}`");
    }
    let port: u16 = port_text
        .trim()
        .parse()
        .with_context(|| format!("invalid port `{port_text}`"))?;
    Ok((host, port))
}

fn strip_scheme(line: &str) -> &str {
    line.split_once("://").map(|(_, rest)| rest).unwrap_or(line)
}

fn split_fragment(input: &str) -> (&str, Option<&str>) {
    match input.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (input, None),
    }
}

fn fragment_name(fragment: Option<&str>) -> String {
    fragment.map(pct_decode).unwrap_or_default()
}

fn userinfo_secret(url: &Url) -> String {
    let user = pct_decode(url.username());
    match url.password() {
        Some(pass) => format!("{user}:{}", pct_decode(pass)),
        None => user,
    }
}

fn parse_url(line: &str) -> Result<Url> {
    Url::parse(line).with_context(|| "invalid proxy URI")
}

fn set_alpn(node: &mut Mapping, params: &Params) {
    if let Some(value) = pget(params, &["alpn"]) {
        let items: Vec<Value> = value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ystr)
            .collect();
        if !items.is_empty() {
            node.insert(ystr("alpn"), Value::Sequence(items));
        }
    }
}

fn set_client_fingerprint(node: &mut Mapping, params: &Params) {
    if let Some(fp) = pget(params, &["fp", "fingerprint"]) {
        insert_str(node, "client-fingerprint", fp.trim());
    }
}

fn set_skip_cert_verify(node: &mut Mapping, params: &Params) {
    if pget(
        params,
        &[
            "insecure",
            "allowinsecure",
            "allow_insecure",
            "skip-cert-verify",
        ],
    )
    .map(truthy)
    .unwrap_or(false)
    {
        insert_bool(node, "skip-cert-verify", true);
    }
}

fn first_host(host: &str) -> &str {
    host.split(',').next().unwrap_or(host).trim()
}

fn h2_opts(host: Option<&str>, path: Option<&str>) -> Mapping {
    let mut opts = Mapping::new();
    if let Some(host) = host.filter(|h| !h.trim().is_empty()) {
        let hosts: Vec<Value> = host
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(ystr)
            .collect();
        if !hosts.is_empty() {
            opts.insert(ystr("host"), Value::Sequence(hosts));
        }
    }
    let path = path.filter(|p| !p.is_empty()).unwrap_or("/");
    insert_str(&mut opts, "path", path);
    opts
}

fn ws_opts(host: Option<&str>, path: Option<&str>) -> Mapping {
    let mut opts = Mapping::new();
    let path = path.filter(|p| !p.is_empty()).unwrap_or("/");
    insert_str(&mut opts, "path", path);
    if let Some(host) = host.filter(|h| !h.trim().is_empty()) {
        let mut headers = Mapping::new();
        insert_str(&mut headers, "Host", first_host(host));
        opts.insert(ystr("headers"), Value::Mapping(headers));
    }
    opts
}

fn grpc_opts(service: Option<&str>) -> Option<Mapping> {
    let service = service.map(str::trim).filter(|s| !s.is_empty())?;
    let mut opts = Mapping::new();
    insert_str(&mut opts, "grpc-service-name", service);
    Some(opts)
}

/// Apply standard `ws` / `grpc` / `http` (h2) / `tcp` transport options.
fn apply_transport(
    node: &mut Mapping,
    network: &str,
    host: Option<&str>,
    path: Option<&str>,
    service_name: Option<&str>,
) -> Result<()> {
    let net = network.trim().to_ascii_lowercase();
    match net.as_str() {
        "" | "tcp" | "raw" => {}
        "ws" | "websocket" => {
            insert_str(node, "network", "ws");
            node.insert(ystr("ws-opts"), Value::Mapping(ws_opts(host, path)));
        }
        "grpc" => {
            insert_str(node, "network", "grpc");
            let svc = service_name
                .filter(|s| !s.trim().is_empty())
                .or(path.filter(|p| !p.trim().is_empty()));
            if let Some(opts) = grpc_opts(svc) {
                node.insert(ystr("grpc-opts"), Value::Mapping(opts));
            }
        }
        // In share URIs, `http` denotes HTTP/2 transport (Clash network `h2`).
        "http" | "h2" => {
            insert_str(node, "network", "h2");
            node.insert(ystr("h2-opts"), Value::Mapping(h2_opts(host, path)));
        }
        other => bail!("unsupported transport `{other}`"),
    }
    Ok(())
}

/// VMess/VLESS TCP transport with `headerType=http` uses Clash `network: http`.
fn apply_tcp_http_header(node: &mut Mapping, host: Option<&str>, path: Option<&str>) {
    insert_str(node, "network", "http");
    let mut opts = Mapping::new();
    insert_str(&mut opts, "method", "GET");
    let path = path.filter(|p| !p.is_empty()).unwrap_or("/");
    opts.insert(ystr("path"), Value::Sequence(vec![ystr(path)]));
    if let Some(host) = host.filter(|h| !h.trim().is_empty()) {
        let hosts: Vec<Value> = host
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(ystr)
            .collect();
        if !hosts.is_empty() {
            let mut headers = Mapping::new();
            headers.insert(ystr("Host"), Value::Sequence(hosts));
            opts.insert(ystr("headers"), Value::Mapping(headers));
        }
    }
    node.insert(ystr("http-opts"), Value::Mapping(opts));
}

// ---------------------------------------------------------------------------
// Node naming
// ---------------------------------------------------------------------------

fn ensure_unique_names(nodes: &mut [Mapping]) {
    const RESERVED: &[&str] = &[
        "DIRECT",
        "REJECT",
        "REJECT-DROP",
        "PASS",
        "PASS-RULE",
        "COMPATIBLE",
        "GLOBAL",
        "Proxy",
    ];
    let mut used: HashSet<String> = RESERVED.iter().map(|s| s.to_ascii_lowercase()).collect();
    // Resume at the next suffix for repeated names, including reserved ones.
    let mut next_suffix = HashMap::new();
    for (index, node) in nodes.iter_mut().enumerate() {
        let raw = node.get("name").and_then(Value::as_str).unwrap_or_default();
        let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
        let mut base: String = cleaned.trim().chars().take(80).collect();
        if base.is_empty() {
            base = format!("node-{}", index + 1);
        }
        let key = base.to_ascii_lowercase();
        let mut candidate = base.clone();
        if !used.insert(key.clone()) {
            let next = next_suffix.entry(key).or_insert(2usize);
            loop {
                let suffix = format!("-{next}");
                *next += 1;
                candidate = base.chars().take(80 - suffix.len()).collect();
                candidate.push_str(&suffix);
                if used.insert(candidate.to_ascii_lowercase()) {
                    break;
                }
            }
        }
        insert_str(node, "name", candidate);
    }
}

/// Build a minimal Clash/mihomo document from converted proxies.
fn build_clash_yaml(mut nodes: Vec<Mapping>) -> Result<(Vec<u8>, usize)> {
    if nodes.is_empty() {
        bail!("no supported proxy nodes were found");
    }
    ensure_unique_names(&mut nodes);
    let count = nodes.len();
    let mut members: Vec<Value> = nodes.iter().map(|node| node["name"].clone()).collect();
    let mut group = Mapping::new();
    insert_str(&mut group, "name", "Proxy");
    insert_str(&mut group, "type", "select");
    members.push(ystr("DIRECT"));
    group.insert(ystr("proxies"), Value::Sequence(members));

    let mut root = Mapping::new();
    root.insert(
        ystr("proxies"),
        Value::Sequence(nodes.into_iter().map(Value::Mapping).collect()),
    );
    root.insert(
        ystr("proxy-groups"),
        Value::Sequence(vec![Value::Mapping(group)]),
    );
    root.insert(ystr("rules"), Value::Sequence(vec![ystr("MATCH,Proxy")]));

    let yaml =
        serde_yaml::to_string(&Value::Mapping(root)).context("serializing converted YAML")?;
    let text = format!(
        "# Converted by clush from a proxy URI subscription (Clash/mihomo compatible).\n{yaml}"
    );
    let bytes = text.into_bytes();
    parse_snapshot_bytes(&bytes)
        .context("converted subscription failed Clash snapshot validation")?;
    Ok((bytes, count))
}

// ---------------------------------------------------------------------------
// Shadowsocks SIP008 JSON
// ---------------------------------------------------------------------------

/// Parse the Shadowsocks SIP008 JSON format. Returns `None` when the input is
/// not JSON with a `servers` field, and `Some(Err(_))` when it looks like
/// SIP008 but contains no usable server entries.
fn parse_sip008(text: &str) -> Option<Result<Vec<Mapping>>> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Ok(json) = serde_json::from_str::<Json>(trimmed) else {
        return None;
    };
    let object = json.as_object()?;
    let servers = match object.get("servers") {
        Some(Json::Array(items)) => items,
        Some(_) => return Some(Err(anyhow!("SIP008 `servers` must be an array"))),
        None => return None,
    };
    let mut nodes = Vec::new();
    let mut first_error: Option<String> = None;
    for (index, item) in servers.iter().enumerate() {
        let Some(server) = item.as_object() else {
            first_error.get_or_insert_with(|| format!("server #{} is not an object", index + 1));
            continue;
        };
        let parsed = (|| -> Result<Mapping> {
            let host = json_string(server, &["server", "address"])
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow!("missing server address"))?;
            let port_text = json_string(server, &["server_port", "port"])
                .ok_or_else(|| anyhow!("missing server_port"))?;
            let port: u16 = port_text
                .trim()
                .parse()
                .with_context(|| format!("invalid server_port `{port_text}`"))?;
            let method = json_string(server, &["method", "cipher"])
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow!("missing method"))?;
            let password = json_string(server, &["password"]).unwrap_or_default();
            let name = json_string(server, &["remarks", "name"]).unwrap_or_default();
            let mut node = base_node(&name, "ss", host.trim(), port)?;
            insert_str(&mut node, "cipher", method.trim().to_ascii_lowercase());
            insert_str(&mut node, "password", password);
            insert_bool(&mut node, "udp", true);
            let mut plugin = json_string(server, &["plugin"]).unwrap_or_default();
            if let Some(opts) = json_string(server, &["plugin_opts", "plugin-opts", "pluginOpts"])
                && !opts.trim().is_empty()
            {
                if !plugin.trim().is_empty() {
                    plugin.push(';');
                }
                plugin.push_str(&opts);
            }
            if !plugin.trim().is_empty() {
                apply_ss_plugin(&mut node, &plugin);
            }
            Ok(node)
        })();
        match parsed {
            Ok(node) => nodes.push(node),
            Err(e) => {
                first_error.get_or_insert_with(|| format!("server #{}: {e:#}", index + 1));
            }
        }
    }
    if nodes.is_empty() {
        let detail = first_error.unwrap_or_else(|| "no servers listed".to_string());
        return Some(Err(anyhow!(
            "SIP008 subscription has no usable servers ({detail})"
        )));
    }
    Some(Ok(nodes))
}

// ---------------------------------------------------------------------------
// URI list parsing
// ---------------------------------------------------------------------------

fn parse_uri_lines(text: &str) -> Result<(Vec<Mapping>, usize)> {
    let mut nodes = Vec::new();
    let mut skipped = 0usize;
    let mut first_error: Option<String> = None;

    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((scheme, _)) = line.split_once("://") else {
            skipped += 1;
            continue;
        };
        let scheme = scheme.trim().to_ascii_lowercase();
        let parsed = match scheme.as_str() {
            "ss" => parse_ss(line),
            "ssr" => parse_ssr(line),
            "vmess" => parse_vmess(line),
            "vless" => parse_vless(line),
            "trojan" => parse_trojan(line),
            "hysteria2" | "hy2" => parse_hysteria2(line),
            "hysteria" => parse_hysteria(line),
            "tuic" => parse_tuic(line),
            "socks" | "socks5" => parse_socks(line),
            "http" | "https" => parse_http_proxy(line),
            "anytls" => parse_anytls(line),
            _ => {
                skipped += 1;
                continue;
            }
        };
        match parsed {
            Ok(node) => nodes.push(node),
            Err(e) => {
                skipped += 1;
                if first_error.is_none() {
                    first_error = Some(format!("line {}: {e:#}", index + 1));
                }
            }
        }
    }

    if nodes.is_empty() {
        if let Some(err) = first_error {
            bail!("no valid proxy URIs found ({err})");
        }
        bail!("no supported proxy URIs found");
    }
    Ok((nodes, skipped))
}

// ---------------------------------------------------------------------------
// Shadowsocks / SSR
// ---------------------------------------------------------------------------

/// SS and SOCKS allow plain, percent-encoded or base64 credentials. Split
/// literal delimiters before decoding so an escaped colon stays in the user.
fn decode_credentials(userinfo: &str) -> Option<(String, String)> {
    if let Some((user, password)) = userinfo.split_once(':') {
        return Some((pct_decode(user), pct_decode(password)));
    }
    let decoded = pct_decode(userinfo);
    if let Some((user, password)) = decoded.split_once(':') {
        return Some((user.to_string(), password.to_string()));
    }
    let text = String::from_utf8(decode_base64_any(&decoded)?).ok()?;
    let (user, password) = text.split_once(':')?;
    Some((user.to_string(), password.to_string()))
}

fn apply_ss_plugin(node: &mut Mapping, plugin: &str) {
    let mut parts = plugin.split(';');
    let plugin_name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut opts: HashMap<String, String> = HashMap::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once('=') {
            Some((key, value)) => {
                opts.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
            }
            None => {
                opts.insert(part.to_ascii_lowercase(), "true".to_string());
            }
        }
    }
    match plugin_name.as_str() {
        "obfs-local" | "simple-obfs" | "obfs" => {
            let mode = opts
                .get("obfs")
                .or_else(|| opts.get("mode"))
                .cloned()
                .unwrap_or_else(|| "http".to_string());
            let mut plugin_opts = Mapping::new();
            insert_str(&mut plugin_opts, "mode", mode);
            if let Some(host) = opts.get("obfs-host").or_else(|| opts.get("host"))
                && !host.is_empty()
            {
                insert_str(&mut plugin_opts, "host", host.clone());
            }
            insert_str(node, "plugin", "obfs");
            node.insert(ystr("plugin-opts"), Value::Mapping(plugin_opts));
        }
        "v2ray-plugin" | "v2ray" => {
            let mode = opts
                .get("mode")
                .cloned()
                .unwrap_or_else(|| "websocket".to_string());
            let mut plugin_opts = Mapping::new();
            insert_str(&mut plugin_opts, "mode", mode);
            if opts.get("tls").map(|v| truthy(v)).unwrap_or(false) {
                insert_bool(&mut plugin_opts, "tls", true);
            }
            if let Some(host) = opts.get("host").filter(|h| !h.is_empty()) {
                insert_str(&mut plugin_opts, "host", host.clone());
            }
            if let Some(path) = opts.get("path").filter(|p| !p.is_empty()) {
                insert_str(&mut plugin_opts, "path", path.clone());
            }
            if opts.get("mux").map(|v| truthy(v)).unwrap_or(false) {
                insert_bool(&mut plugin_opts, "mux", true);
            }
            insert_str(node, "plugin", "v2ray-plugin");
            node.insert(ystr("plugin-opts"), Value::Mapping(plugin_opts));
        }
        // Unknown SIP003 plugins are dropped so the node still works directly.
        _ => {}
    }
}

fn parse_ss(line: &str) -> Result<Mapping> {
    let rest = strip_scheme(line);
    let (main, fragment) = split_fragment(rest);
    let (before_query, query) = match main.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (main, None),
    };

    let (method, password, hostport) =
        if let Some((userinfo, hostport)) = before_query.rsplit_once('@') {
            let (method, password) = decode_credentials(userinfo)
                .ok_or_else(|| anyhow!("invalid Shadowsocks credentials"))?;
            (method, password, hostport.to_string())
        } else {
            // Legacy form: ss://base64(method:password@host:port)#name
            let decoded = decode_base64_any(before_query.trim_end_matches('/'))
                .ok_or_else(|| anyhow!("invalid ss URI: expected userinfo@host:port or base64"))?;
            let text = String::from_utf8(decoded).context("legacy ss payload is not UTF-8")?;
            let (credentials, hostport) = text
                .trim()
                .rsplit_once('@')
                .ok_or_else(|| anyhow!("invalid legacy ss payload"))?;
            let (method, password) = credentials
                .split_once(':')
                .ok_or_else(|| anyhow!("invalid legacy ss credentials"))?;
            (
                method.to_string(),
                password.to_string(),
                hostport.to_string(),
            )
        };
    let method = method.trim();
    if method.is_empty() {
        bail!("empty Shadowsocks cipher");
    }
    let (server, port) = split_host_port(&hostport)?;
    let mut node = base_node(&fragment_name(fragment), "ss", &server, port)?;
    insert_str(&mut node, "cipher", method.to_ascii_lowercase());
    insert_str(&mut node, "password", password);
    insert_bool(&mut node, "udp", true);

    if let Some(query) = query
        && let Some((_, plugin)) = form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key.eq_ignore_ascii_case("plugin"))
    {
        apply_ss_plugin(&mut node, &plugin);
    }
    Ok(node)
}

fn parse_ssr(line: &str) -> Result<Mapping> {
    let rest = strip_scheme(line);
    let (main, fragment) = split_fragment(rest);
    let decoded = decode_base64_any(main.trim())
        .ok_or_else(|| anyhow!("invalid ssr URI: payload is not base64"))?;
    let text = String::from_utf8(decoded).context("ssr payload is not UTF-8")?;

    let (core, query) = if let Some((core, query)) = text.split_once("/?") {
        (core, Some(query))
    } else if let Some((core, query)) = text.split_once('?') {
        (core.trim_end_matches('/'), Some(query))
    } else {
        (text.trim_end_matches('/'), None)
    };
    let fields: Vec<&str> = core.rsplitn(6, ':').collect();
    if fields.len() != 6 {
        bail!("invalid ssr payload (expected host:port:protocol:method:obfs:password)");
    }
    // rsplitn yields reversed fields: password, obfs, method, protocol, port, host.
    let host = fields[5];
    let port: u16 = fields[4]
        .parse()
        .with_context(|| format!("invalid ssr port `{}`", fields[4]))?;
    let protocol = fields[3];
    let method = fields[2];
    let obfs = fields[1];
    let password = decode_base64_string(fields[0]);

    let mut obfs_param = String::new();
    let mut protocol_param = String::new();
    let mut remarks = String::new();
    if let Some(query) = query {
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match key.to_ascii_lowercase().as_str() {
                "obfsparam" => obfs_param = decode_base64_string(value),
                "protoparam" => protocol_param = decode_base64_string(value),
                "remarks" => remarks = decode_base64_string(value),
                _ => {}
            }
        }
    }
    let name = if !remarks.trim().is_empty() {
        remarks
    } else {
        fragment_name(fragment)
    };
    let mut node = base_node(&name, "ssr", host, port)?;
    insert_str(&mut node, "cipher", method.to_ascii_lowercase());
    insert_str(&mut node, "password", password);
    insert_str(&mut node, "protocol", protocol);
    insert_str(&mut node, "obfs", obfs);
    if !protocol_param.is_empty() {
        insert_str(&mut node, "protocol-param", protocol_param);
    }
    if !obfs_param.is_empty() {
        insert_str(&mut node, "obfs-param", obfs_param);
    }
    insert_bool(&mut node, "udp", true);
    Ok(node)
}

// ---------------------------------------------------------------------------
// VMess
// ---------------------------------------------------------------------------

fn json_string(object: &serde_json::Map<String, Json>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = object.get(*key) {
            return match value {
                Json::String(s) => Some(s.clone()),
                Json::Number(n) => Some(n.to_string()),
                Json::Bool(b) => Some(b.to_string()),
                _ => None,
            };
        }
    }
    None
}

fn json_bool(object: &serde_json::Map<String, Json>, keys: &[&str]) -> bool {
    for key in keys {
        match object.get(*key) {
            Some(Json::Bool(b)) => return *b,
            Some(Json::Number(n)) => return n.as_i64().unwrap_or(0) != 0,
            Some(Json::String(s)) => return truthy(s),
            _ => {}
        }
    }
    false
}

fn json_alpn(object: &serde_json::Map<String, Json>) -> Vec<Value> {
    match object.get("alpn") {
        Some(Json::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ystr)
            .collect(),
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ystr)
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_vmess(line: &str) -> Result<Mapping> {
    let rest = strip_scheme(line);
    let payload = rest.split('#').next().unwrap_or(rest).trim();
    let decoded = decode_base64_any(payload)
        .ok_or_else(|| anyhow!("invalid vmess URI: payload is not base64"))?;
    let text = String::from_utf8(decoded).context("vmess payload is not UTF-8")?;
    let json: Json = serde_json::from_str(text.trim()).context("vmess payload is not JSON")?;
    let object = json
        .as_object()
        .ok_or_else(|| anyhow!("vmess JSON must be an object"))?;

    let server = json_string(object, &["add", "address", "server"])
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("vmess JSON has no server address"))?;
    let port_text =
        json_string(object, &["port"]).ok_or_else(|| anyhow!("vmess JSON has no port"))?;
    let port: u16 = port_text
        .trim()
        .parse()
        .with_context(|| format!("invalid vmess port `{port_text}`"))?;
    let uuid = json_string(object, &["id", "uuid"])
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("vmess JSON has no id"))?;
    let alter_id: u64 = json_string(object, &["aid", "alterId", "alterid"])
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let cipher = json_string(object, &["scy", "security", "cipher"])
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "auto".to_string());
    let name = json_string(object, &["ps", "name", "remark"]).unwrap_or_default();
    let net = json_string(object, &["net", "network"]).unwrap_or_else(|| "tcp".to_string());
    let header_type = json_string(object, &["type", "headerType"]).unwrap_or_default();
    let host = json_string(object, &["host"]);
    let path = json_string(object, &["path"]);
    let tls_field = json_string(object, &["tls"]).unwrap_or_default();
    let tls = truthy(&tls_field) || tls_field.eq_ignore_ascii_case("tls");
    let sni = json_string(object, &["sni", "servername", "peer"]);
    let fingerprint = json_string(object, &["fp", "fingerprint"]);

    let mut node = base_node(&name, "vmess", server.trim(), port)?;
    insert_str(&mut node, "uuid", uuid.trim());
    insert_num(&mut node, "alterId", alter_id);
    insert_str(&mut node, "cipher", cipher.trim().to_ascii_lowercase());
    insert_bool(&mut node, "udp", true);

    let net_lower = net.trim().to_ascii_lowercase();
    if matches!(net_lower.as_str(), "" | "tcp" | "raw")
        && header_type.trim().eq_ignore_ascii_case("http")
    {
        apply_tcp_http_header(&mut node, host.as_deref(), path.as_deref());
    } else {
        apply_transport(
            &mut node,
            &net_lower,
            host.as_deref(),
            path.as_deref(),
            None,
        )?;
    }

    if tls {
        insert_bool(&mut node, "tls", true);
        if let Some(sni) = sni.filter(|s| !s.trim().is_empty()) {
            insert_str(&mut node, "servername", sni.trim());
        }
        if json_bool(
            object,
            &[
                "allowInsecure",
                "allow_insecure",
                "skip-cert-verify",
                "insecure",
            ],
        ) {
            insert_bool(&mut node, "skip-cert-verify", true);
        }
    }
    if let Some(fp) = fingerprint.filter(|s| !s.trim().is_empty()) {
        insert_str(&mut node, "client-fingerprint", fp.trim());
    }
    let alpn = json_alpn(object);
    if !alpn.is_empty() {
        node.insert(ystr("alpn"), Value::Sequence(alpn));
    }
    Ok(node)
}

// ---------------------------------------------------------------------------
// VLESS / Trojan
// ---------------------------------------------------------------------------

fn parse_vless(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let uuid = pct_decode(url.username());
    if uuid.trim().is_empty() {
        bail!("vless URI has no UUID");
    }
    let mut node = base_node(&fragment_name(url.fragment()), "vless", &server, port)?;
    insert_str(&mut node, "uuid", uuid.trim());
    insert_bool(&mut node, "udp", true);

    let params = query_params(&url);
    let security = pget(&params, &["security"])
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase();
    let is_tls = matches!(security.as_str(), "tls" | "reality");
    if is_tls {
        insert_bool(&mut node, "tls", true);
        if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
            insert_str(&mut node, "servername", sni.trim());
        }
        set_skip_cert_verify(&mut node, &params);
        set_client_fingerprint(&mut node, &params);
        set_alpn(&mut node, &params);
        if security == "reality" {
            let public_key = pget(&params, &["pbk", "public-key", "public_key"])
                .ok_or_else(|| anyhow!("reality URI has no public key (pbk)"))?;
            let mut reality = Mapping::new();
            insert_str(&mut reality, "public-key", public_key.trim());
            if let Some(short_id) = pget(&params, &["sid", "short-id", "short_id"]) {
                insert_str(&mut reality, "short-id", short_id.trim());
            }
            node.insert(ystr("reality-opts"), Value::Mapping(reality));
            // REALITY relies on uTLS; mihomo does not pick a fingerprint on its own.
            if !node.contains_key(ystr("client-fingerprint")) {
                insert_str(&mut node, "client-fingerprint", "chrome");
            }
        }
    }
    if let Some(flow) = pget(&params, &["flow"]).filter(|f| !f.trim().is_empty()) {
        insert_str(&mut node, "flow", flow.trim());
    }

    let network = pget(&params, &["type", "net"]).unwrap_or("tcp");
    let header_type = pget(&params, &["headertype", "header_type"]).unwrap_or("");
    let host = pget(&params, &["host"]);
    let path = pget(&params, &["path"]);
    let service = pget(&params, &["servicename", "service_name", "service-name"]);
    let network_lower = network.trim().to_ascii_lowercase();
    if matches!(network_lower.as_str(), "" | "tcp" | "raw")
        && matches!(
            header_type.trim().to_ascii_lowercase().as_str(),
            "http" | "http/1.1"
        )
    {
        apply_tcp_http_header(&mut node, host, path);
    } else {
        apply_transport(&mut node, &network_lower, host, path, service)?;
    }
    Ok(node)
}

fn parse_trojan(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let password = userinfo_secret(&url);
    if password.trim().is_empty() {
        bail!("trojan URI has no password");
    }
    let mut node = base_node(&fragment_name(url.fragment()), "trojan", &server, port)?;
    insert_str(&mut node, "password", password);
    insert_bool(&mut node, "udp", true);

    let params = query_params(&url);
    if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
        insert_str(&mut node, "sni", sni.trim());
    }
    set_skip_cert_verify(&mut node, &params);
    set_client_fingerprint(&mut node, &params);
    set_alpn(&mut node, &params);

    let network = pget(&params, &["type", "net"]).unwrap_or("tcp");
    let host = pget(&params, &["host"]);
    let path = pget(&params, &["path"]);
    let service = pget(&params, &["servicename", "service_name", "service-name"]);
    apply_transport(&mut node, network, host, path, service)?;
    Ok(node)
}

// ---------------------------------------------------------------------------
// Hysteria / Hysteria2 / TUIC / AnyTLS
// ---------------------------------------------------------------------------

fn bandwidth(value: &str) -> String {
    let value = value.trim();
    if !value.is_empty() && value.chars().all(|c| c.is_ascii_digit() || c == '.') {
        format!("{value} Mbps")
    } else {
        value.to_string()
    }
}

fn set_bandwidth(node: &mut Mapping, params: &Params, keys: &[&str], target: &str) {
    if let Some(value) = pget(params, keys) {
        insert_str(node, target, bandwidth(value));
    }
}

fn set_hop_ports(node: &mut Mapping, params: &Params) {
    if let Some(ports) = pget(params, &["mport", "ports"]) {
        insert_str(node, "ports", ports.trim());
    }
}

fn parse_hysteria2(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let password = userinfo_secret(&url);
    if password.trim().is_empty() {
        bail!("hysteria2 URI has no auth password");
    }
    let mut node = base_node(&fragment_name(url.fragment()), "hysteria2", &server, port)?;
    insert_str(&mut node, "password", password);

    let params = query_params(&url);
    if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
        insert_str(&mut node, "sni", sni.trim());
    }
    set_skip_cert_verify(&mut node, &params);
    set_alpn(&mut node, &params);
    if let Some(obfs) = pget(&params, &["obfs"]).filter(|o| !o.eq_ignore_ascii_case("none")) {
        insert_str(&mut node, "obfs", obfs.trim());
        if let Some(password) = pget(&params, &["obfs-password", "obfs_password", "obfspassword"]) {
            insert_str(&mut node, "obfs-password", password);
        }
    }
    set_bandwidth(&mut node, &params, &["up", "upmbps", "up_mbps"], "up");
    set_bandwidth(
        &mut node,
        &params,
        &["down", "downmbps", "down_mbps"],
        "down",
    );
    set_hop_ports(&mut node, &params);
    Ok(node)
}

fn parse_hysteria(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let mut node = base_node(&fragment_name(url.fragment()), "hysteria", &server, port)?;

    let params = query_params(&url);
    let auth = pget(&params, &["auth", "auth-str", "auth_str"])
        .map(str::to_string)
        .unwrap_or_else(|| userinfo_secret(&url));
    if !auth.trim().is_empty() {
        insert_str(&mut node, "auth-str", auth);
    }
    if let Some(protocol) = pget(&params, &["protocol"]) {
        insert_str(&mut node, "protocol", protocol.trim());
    }
    if let Some(sni) = pget(&params, &["peer", "sni", "servername"]) {
        insert_str(&mut node, "sni", sni.trim());
    }
    set_skip_cert_verify(&mut node, &params);
    set_alpn(&mut node, &params);
    set_bandwidth(&mut node, &params, &["upmbps", "up", "up_mbps"], "up");
    set_bandwidth(
        &mut node,
        &params,
        &["downmbps", "down", "down_mbps"],
        "down",
    );
    if let Some(obfs) = pget(&params, &["obfs"]) {
        insert_str(&mut node, "obfs", obfs.trim());
        if let Some(password) = pget(&params, &["obfsparam", "obfs-password", "obfs_password"]) {
            insert_str(&mut node, "obfs-password", password);
        }
    }
    set_hop_ports(&mut node, &params);
    Ok(node)
}

fn parse_tuic(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let uuid = pct_decode(url.username());
    let mut password = url.password().map(pct_decode).unwrap_or_default();
    let params = query_params(&url);
    if password.is_empty()
        && let Some(p) = pget(&params, &["password"])
    {
        password = p.to_string();
    }
    if uuid.trim().is_empty() || password.trim().is_empty() {
        bail!("tuic URI must contain uuid:password");
    }
    let mut node = base_node(&fragment_name(url.fragment()), "tuic", &server, port)?;
    insert_str(&mut node, "uuid", uuid.trim());
    insert_str(&mut node, "password", password);
    if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
        insert_str(&mut node, "sni", sni.trim());
    }
    set_skip_cert_verify(&mut node, &params);
    set_alpn(&mut node, &params);
    if let Some(cc) = pget(
        &params,
        &[
            "congestion_control",
            "congestion-controller",
            "congestion-control",
        ],
    ) {
        let normalized = match cc.trim().to_ascii_lowercase().as_str() {
            "newreno" | "new_reno" | "new-reno" => "new_reno".to_string(),
            other => other.to_string(),
        };
        insert_str(&mut node, "congestion-controller", normalized);
    }
    if let Some(mode) = pget(&params, &["udp_relay_mode", "udp-relay-mode"]) {
        insert_str(
            &mut node,
            "udp-relay-mode",
            mode.trim().to_ascii_lowercase(),
        );
    }
    if let Some(v) = pget(&params, &["disable_sni", "disable-sni"])
        && truthy(v)
    {
        insert_bool(&mut node, "disable-sni", true);
    }
    if let Some(v) = pget(&params, &["reduce_rtt", "reduce-rtt"])
        && truthy(v)
    {
        insert_bool(&mut node, "reduce-rtt", true);
    }
    Ok(node)
}

fn parse_anytls(line: &str) -> Result<Mapping> {
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let password = userinfo_secret(&url);
    if password.trim().is_empty() {
        bail!("anytls URI has no password");
    }
    let mut node = base_node(&fragment_name(url.fragment()), "anytls", &server, port)?;
    insert_str(&mut node, "password", password);
    let params = query_params(&url);
    if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
        insert_str(&mut node, "sni", sni.trim());
    }
    set_skip_cert_verify(&mut node, &params);
    set_client_fingerprint(&mut node, &params);
    set_alpn(&mut node, &params);
    Ok(node)
}

// ---------------------------------------------------------------------------
// SOCKS / HTTP proxies
// ---------------------------------------------------------------------------

fn parse_socks(line: &str) -> Result<Mapping> {
    let rest = strip_scheme(line);
    let (main, fragment) = split_fragment(rest);
    let main = main.split('?').next().unwrap_or(main);

    let (server, port, username, password) =
        if let Some((userinfo, hostport)) = main.rsplit_once('@') {
            let (server, port) = split_host_port(hostport)?;
            let (user, pass) = decode_credentials(userinfo)
                .unwrap_or_else(|| (pct_decode(userinfo), String::new()));
            (server, port, user, pass)
        } else if main.contains(':') {
            let (server, port) = split_host_port(main)?;
            (server, port, String::new(), String::new())
        } else {
            // Legacy form: socks://base64(user:pass@host:port)#name
            let decoded = decode_base64_any(main.trim_end_matches('/')).ok_or_else(|| {
                anyhow!("invalid socks URI: expected [user:pass@]host:port or base64")
            })?;
            let text = String::from_utf8(decoded).context("socks payload is not UTF-8")?;
            let (auth, hostport) = text
                .trim()
                .rsplit_once('@')
                .ok_or_else(|| anyhow!("invalid legacy socks payload"))?;
            let (server, port) = split_host_port(hostport)?;
            let (user, pass) = auth.split_once(':').unwrap_or((auth, ""));
            (server, port, user.to_string(), pass.to_string())
        };

    let mut node = base_node(&fragment_name(fragment), "socks5", &server, port)?;
    if !username.is_empty() {
        insert_str(&mut node, "username", username);
    }
    if !password.is_empty() {
        insert_str(&mut node, "password", password);
    }
    insert_bool(&mut node, "udp", true);
    Ok(node)
}

fn parse_http_proxy(line: &str) -> Result<Mapping> {
    // Url normalizes explicit :80/:443 away. Require a port in the original
    // authority so an ordinary web link cannot silently become a proxy.
    let authority = strip_scheme(line)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    if !host_port
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
    {
        bail!("missing server port");
    }
    let url = parse_url(line)?;
    let (server, port) = url_host_port(&url)?;
    let mut node = base_node(&fragment_name(url.fragment()), "http", &server, port)?;
    let username = pct_decode(url.username());
    if !username.is_empty() {
        insert_str(&mut node, "username", username);
    }
    if let Some(password) = url.password() {
        insert_str(&mut node, "password", pct_decode(password));
    }
    let params = query_params(&url);
    if url.scheme() == "https" {
        insert_bool(&mut node, "tls", true);
        if let Some(sni) = pget(&params, &["sni", "peer", "servername"]) {
            insert_str(&mut node, "sni", sni.trim());
        }
        set_skip_cert_verify(&mut node, &params);
    }
    Ok(node)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base64(input: &str) -> String {
        STANDARD.encode(input.as_bytes())
    }

    fn sample_uri_list() -> String {
        [
            "ss://YWVzLTEyOC1nY206cGFzcw@1.2.3.4:8388#SS%20Node",
            "ssr://MS4yLjMuNDo4Mzg4Om9yaWdpbjphZXMtMTI4LWNmYjpwbGFpbjpjR0Z6Y3c9PS8_b2Jmc3BhcmFtPSZwcm90b3BhcmFtPSZyZW1hcmtzPVUxTlNJRTV2WkdV",
            &format!("vmess://{}", base64(r#"{"v":"2","ps":"VMess WS","add":"vmess.example.com","port":"443","id":"11111111-1111-1111-1111-111111111111","aid":"0","scy":"auto","net":"ws","type":"none","host":"cdn.example.com","path":"/ws","tls":"tls","sni":"sni.example.com","fp":"chrome"}"#)),
            "vless://11111111-1111-1111-1111-111111111111@vless.example.com:443?encryption=none&security=reality&sni=www.example.com&fp=chrome&pbk=QyOj9R0MejgRVZ0SODu1JQ4d9tYnIJgq4V0GcnLmAmk&sid=1234&type=tcp&flow=xtls-rprx-vision#VLESS%20Reality",
            "trojan://secret@trojan.example.com:443?sni=trojan.example.com&type=ws&host=cdn.example.com&path=/tr#Trojan%20WS",
            "hysteria2://hy2pass@hy2.example.com:443?sni=hy2.example.com&insecure=1&obfs=salamander&obfs-password=obfspass&up=30&down=200#HY2",
            "hysteria://hy1.example.com:443?auth=hy1pass&peer=hy1.example.com&insecure=1&upmbps=20&downmbps=100&protocol=udp&obfs=xplus&obfsParam=obfspass#HY1",
            "tuic://11111111-1111-1111-1111-111111111111:tuicpass@tuic.example.com:443?congestion_control=bbr&udp_relay_mode=native&alpn=h3&sni=tuic.example.com&allow_insecure=1#TUIC",
            "socks5://user:pass@socks.example.com:1080#SOCKS",
            "https://user:pass@http.example.com:8443?sni=http.example.com#HTTP",
            "anytls://anypass@any.example.com:443?sni=any.example.com&insecure=1&fp=chrome#AnyTLS",
        ]
        .join("\n")
    }

    fn parse_nodes(text: &str) -> Vec<Mapping> {
        let (nodes, skipped) = parse_uri_lines(text).unwrap();
        assert_eq!(skipped, 0);
        nodes
    }

    #[test]
    fn converts_plain_uri_list() {
        let normalized = normalize_subscription(sample_uri_list().as_bytes()).unwrap();
        assert_eq!(normalized.format, SubscriptionFormat::UriList);
        assert_eq!(normalized.node_count, 11);
        let yaml = std::str::from_utf8(&normalized.yaml).unwrap();
        assert!(yaml.contains("Converted by clush"));
        let (value, info) = parse_snapshot_bytes(&normalized.yaml).unwrap();
        assert_eq!(info.proxies, 11);
        assert_eq!(info.groups, 1);
        assert_eq!(info.group_names, vec!["Proxy"]);
        assert_eq!(info.rules, 1);
        let map = value.as_mapping().unwrap();
        let names: Vec<&str> = map["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"SS Node"));
        assert!(names.contains(&"VMess WS"));
        assert!(names.contains(&"VLESS Reality"));
        assert!(names.contains(&"HY2"));
        assert_eq!(
            map["proxy-groups"][0]["proxies"]
                .as_sequence()
                .unwrap()
                .last()
                .unwrap()
                .as_str(),
            Some("DIRECT")
        );
        assert_eq!(map["rules"][0].as_str(), Some("MATCH,Proxy"));
    }

    #[test]
    fn converts_base64_uri_list() {
        let encoded = base64(&sample_uri_list());
        // Wrap it like many providers do.
        let wrapped = format!("{}\r\n{}\r\n", &encoded[..40], &encoded[40..]);
        let normalized = normalize_subscription(wrapped.as_bytes()).unwrap();
        assert_eq!(normalized.format, SubscriptionFormat::UriListBase64);
        assert_eq!(normalized.node_count, 11);
    }

    #[test]
    fn converts_base64_clash_yaml() {
        let yaml = r#"proxies:
  - {name: n1, type: ss, server: 1.2.3.4, port: 1, cipher: aes-128-gcm, password: x}
proxy-groups:
  - {name: Custom, type: select, proxies: [n1, DIRECT]}
rules:
  - MATCH,Custom
"#;
        let normalized = normalize_subscription(base64(yaml).as_bytes()).unwrap();
        assert_eq!(normalized.format, SubscriptionFormat::ClashBase64);
        assert_eq!(normalized.node_count, 1);
        assert!(
            std::str::from_utf8(&normalized.yaml)
                .unwrap()
                .contains("Custom")
        );
    }

    #[test]
    fn keeps_clash_yaml_untouched() {
        let yaml = b"proxies:\n  - {name: n1, type: ss, server: 1.2.3.4, port: 1, cipher: aes-128-gcm, password: x}\nproxy-groups:\n  - {name: G, type: select, proxies: [n1]}\nrules:\n  - MATCH,G\n";
        let normalized = normalize_subscription(yaml).unwrap();
        assert_eq!(normalized.format, SubscriptionFormat::Clash);
        assert_eq!(normalized.yaml, yaml);
    }

    #[test]
    fn rejects_unsupported_payloads() {
        assert!(normalize_subscription(b"<html>login required</html>").is_err());
        assert!(normalize_subscription(b"hello world, not a subscription").is_err());
        assert!(normalize_subscription(b"").is_err());
        assert!(normalize_subscription(b"foo: bar\n").is_err());
        let err = normalize_subscription(b"wireguard://key@host:51820#wg")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unsupported subscription format"), "{err}");
    }

    #[test]
    fn ss_variants_and_plugins() {
        let nodes = parse_nodes(
            "ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ=@example.com:8388#Modern\n\
             ss://YWVzLTEyOC1nY206cGFzc0AxLjIuMy40OjgzODg=#Legacy\n\
             ss://YWVzLTEyOC1nY206cGFzcw@example.com:443/?plugin=obfs-local%3Bobfs%3Dtls%3Bobfs-host%3Dbing.com#Obfs\n\
             ss://YWVzLTEyOC1nY206cGFzcw@example.com:443/?plugin=v2ray-plugin%3Bmode%3Dwebsocket%3Btls%3Bhost%3Dcdn.example.com%3Bpath%3D%2Fws#V2\n",
        );
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[0]["name"].as_str(), Some("Modern"));
        assert_eq!(nodes[0]["cipher"].as_str(), Some("aes-256-gcm"));
        assert_eq!(nodes[0]["password"].as_str(), Some("password"));
        assert_eq!(nodes[1]["server"].as_str(), Some("1.2.3.4"));
        assert_eq!(nodes[1]["port"].as_u64(), Some(8388));
        assert_eq!(nodes[2]["plugin"].as_str(), Some("obfs"));
        assert_eq!(nodes[2]["plugin-opts"]["mode"].as_str(), Some("tls"));
        assert_eq!(nodes[2]["plugin-opts"]["host"].as_str(), Some("bing.com"));
        assert_eq!(nodes[3]["plugin"].as_str(), Some("v2ray-plugin"));
        assert_eq!(nodes[3]["plugin-opts"]["tls"].as_bool(), Some(true));
        assert_eq!(nodes[3]["plugin-opts"]["path"].as_str(), Some("/ws"));
    }

    #[test]
    fn protocol_field_mapping() {
        let nodes = parse_nodes(&sample_uri_list());
        assert_eq!(nodes[0]["type"].as_str(), Some("ss"));
        assert_eq!(nodes[1]["type"].as_str(), Some("ssr"));
        assert_eq!(nodes[1]["protocol"].as_str(), Some("origin"));
        assert_eq!(nodes[1]["name"].as_str(), Some("SSR Node"));

        let vmess = &nodes[2];
        assert_eq!(vmess["type"].as_str(), Some("vmess"));
        assert_eq!(vmess["network"].as_str(), Some("ws"));
        assert_eq!(vmess["tls"].as_bool(), Some(true));
        assert_eq!(vmess["servername"].as_str(), Some("sni.example.com"));
        assert_eq!(
            vmess["ws-opts"]["headers"]["Host"].as_str(),
            Some("cdn.example.com")
        );
        assert_eq!(vmess["client-fingerprint"].as_str(), Some("chrome"));

        let vless = &nodes[3];
        assert_eq!(vless["type"].as_str(), Some("vless"));
        assert_eq!(vless["tls"].as_bool(), Some(true));
        assert_eq!(vless["flow"].as_str(), Some("xtls-rprx-vision"));
        assert_eq!(vless["client-fingerprint"].as_str(), Some("chrome"));
        assert_eq!(vless["reality-opts"]["short-id"].as_str(), Some("1234"));
        assert!(vless["reality-opts"]["public-key"].is_string());

        let trojan = &nodes[4];
        assert_eq!(trojan["type"].as_str(), Some("trojan"));
        assert_eq!(trojan["password"].as_str(), Some("secret"));
        assert_eq!(trojan["network"].as_str(), Some("ws"));
        assert_eq!(trojan["ws-opts"]["path"].as_str(), Some("/tr"));
        assert_eq!(trojan["sni"].as_str(), Some("trojan.example.com"));

        let hy2 = &nodes[5];
        assert_eq!(hy2["type"].as_str(), Some("hysteria2"));
        assert_eq!(hy2["password"].as_str(), Some("hy2pass"));
        assert_eq!(hy2["obfs"].as_str(), Some("salamander"));
        assert_eq!(hy2["obfs-password"].as_str(), Some("obfspass"));
        assert_eq!(hy2["up"].as_str(), Some("30 Mbps"));
        assert_eq!(hy2["down"].as_str(), Some("200 Mbps"));
        assert_eq!(hy2["skip-cert-verify"].as_bool(), Some(true));

        let hy1 = &nodes[6];
        assert_eq!(hy1["type"].as_str(), Some("hysteria"));
        assert_eq!(hy1["auth-str"].as_str(), Some("hy1pass"));
        assert_eq!(hy1["protocol"].as_str(), Some("udp"));
        assert_eq!(hy1["obfs"].as_str(), Some("xplus"));
        assert_eq!(hy1["obfs-password"].as_str(), Some("obfspass"));

        let tuic = &nodes[7];
        assert_eq!(tuic["type"].as_str(), Some("tuic"));
        assert_eq!(
            tuic["uuid"].as_str(),
            Some("11111111-1111-1111-1111-111111111111")
        );
        assert_eq!(tuic["password"].as_str(), Some("tuicpass"));
        assert_eq!(tuic["congestion-controller"].as_str(), Some("bbr"));
        assert_eq!(tuic["udp-relay-mode"].as_str(), Some("native"));
        assert_eq!(tuic["alpn"][0].as_str(), Some("h3"));

        let socks = &nodes[8];
        assert_eq!(socks["type"].as_str(), Some("socks5"));
        assert_eq!(socks["username"].as_str(), Some("user"));
        assert_eq!(socks["password"].as_str(), Some("pass"));

        let http = &nodes[9];
        assert_eq!(http["type"].as_str(), Some("http"));
        assert_eq!(http["tls"].as_bool(), Some(true));
        assert_eq!(http["port"].as_u64(), Some(8443));

        let anytls = &nodes[10];
        assert_eq!(anytls["type"].as_str(), Some("anytls"));
        assert_eq!(anytls["password"].as_str(), Some("anypass"));
    }

    #[test]
    fn proxy_ports_and_credentials() {
        let nodes = parse_nodes(
            "http://example.com:80#A\nhttps://u:p@[::1]:443#B\nsocks5://[::1]:1080#C\nss://YWVzLTEyOC1nY206cGFzcw%3D%3D@1.2.3.4:8388#D",
        );
        assert_eq!(nodes[0]["port"], 80);
        assert_eq!(nodes[1]["port"], 443);
        assert_eq!(nodes[1]["tls"], true);
        assert_eq!(nodes[2]["server"], "::1");
        assert!(!nodes[2].contains_key("username"));
        assert_eq!(nodes[3]["password"], "pass");
        for invalid in [
            "https://example.com/path:443",
            "https://[::1]/",
            "socks://host:0",
            "trojan://secret@host:0",
            r#"{"servers":[{"server":"example.com","server_port":0,"method":"aes-128-gcm","password":"s"}]}"#,
        ] {
            assert!(
                normalize_subscription(invalid.as_bytes()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn long_duplicate_names_stay_within_limit_and_match_selector() {
        let base = "长".repeat(80);
        let line = format!("ss://aes-128-gcm:x@host:443#{base}\n");
        let normalized = normalize_subscription(line.repeat(100).as_bytes()).unwrap();
        let (doc, _) = parse_snapshot_bytes(&normalized.yaml).unwrap();
        let mut seen = HashSet::new();
        for (i, proxy) in doc["proxies"].as_sequence().unwrap().iter().enumerate() {
            let name = proxy["name"].as_str().unwrap();
            assert!(name.chars().count() <= 80);
            assert!(seen.insert(name));
            assert_eq!(doc["proxy-groups"][0]["proxies"][i], name);
        }
        assert!(
            doc["proxies"][99]["name"]
                .as_str()
                .unwrap()
                .ends_with("-100")
        );
    }

    #[test]
    fn deduplicates_and_escapes_names() {
        let nodes = parse_nodes(
            "ss://YWVzLTEyOC1nY206cGFzcw@1.1.1.1:1#DIRECT\n\
             ss://YWVzLTEyOC1nY206cGFzcw@1.1.1.2:1#DIRECT\n\
             ss://YWVzLTEyOC1nY206cGFzcw@1.1.1.3:1#\n",
        );
        // Duplicate/reserved names only get fixed when building the document.
        let mut nodes = nodes;
        ensure_unique_names(&mut nodes);
        let names: Vec<&str> = nodes.iter().map(|n| n["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["DIRECT-2", "DIRECT-3", "node-3"]);
    }
    #[test]
    fn converts_sip008_json_and_base64() {
        let sip = r#"{
          "version": 1,
          "servers": [
            {"server":"1.2.3.4","server_port":8388,"password":"pass","method":"aes-256-gcm","remarks":"SIP A"},
            {"server":"5.6.7.8","server_port":"8389","password":"p2","method":"chacha20-ietf-poly1305","remarks":"SIP B","plugin":"obfs-local","plugin_opts":"obfs=http;obfs-host=example.com"}
          ]
        }"#;
        let raw = normalize_subscription(sip.as_bytes()).unwrap();
        assert_eq!(raw.format, SubscriptionFormat::Sip008);
        assert_eq!(raw.node_count, 2);
        let value: Value = serde_yaml::from_slice(&raw.yaml).unwrap();
        assert_eq!(value["proxies"][0]["name"].as_str(), Some("SIP A"));
        assert_eq!(value["proxies"][1]["plugin"].as_str(), Some("obfs"));
        assert_eq!(
            value["proxies"][1]["plugin-opts"]["mode"].as_str(),
            Some("http")
        );

        let encoded = normalize_subscription(base64(sip).as_bytes()).unwrap();
        assert_eq!(encoded.format, SubscriptionFormat::Sip008Base64);
        assert_eq!(encoded.node_count, 2);
        // Malformed SIP008 JSON produces an explicit error rather than a generic parse failure.
        let err = normalize_subscription(br#"{"servers":[]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("unsupported subscription format"), "{err}");
    }
}
