//! Shared helpers for integration tests: a tiny HTTP mock server and isolated
//! test homes with free ports.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use clush::config::{
    CONFIG_VERSION, DEFAULT_ASN_URL, DEFAULT_GEOIP_URL, DEFAULT_GEOSITE_URL, DEFAULT_MMDB_URL,
};
use clush::engine::Engine;

#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub target: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl MockRequest {
    pub fn path_only(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MockResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            body: body.into(),
        }
    }

    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, body)
    }

    pub fn text(body: impl Into<String>) -> Self {
        let mut r = Self::new(200, body.into().into_bytes());
        r.headers
            .push(("Content-Type".into(), "text/yaml; charset=utf-8".into()));
        r
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

/// Minimal single-request-at-a-time HTTP server on an ephemeral loopback port.
pub struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    requests: Arc<Mutex<Vec<MockRequest>>>,
}

impl MockServer {
    pub fn start<F>(handler: F) -> Self
    where
        F: Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = stop.clone();
        let requests_thread = requests.clone();
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_connection(stream, &*handler, &requests_thread);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(3));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn requests(&self) -> Vec<MockRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn request_count(&self, path: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path_only() == path)
            .count()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop if it is sleeping between polls.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(50));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection<F>(
    mut stream: TcpStream,
    handler: &F,
    requests: &Arc<Mutex<Vec<MockRequest>>>,
) -> std::io::Result<()>
where
    F: Fn(&MockRequest) -> MockResponse,
{
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > 128 * 1024 {
            return Ok(());
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    let req = MockRequest {
        method,
        target,
        headers,
        body,
    };
    requests.lock().unwrap().push(req.clone());
    let resp = handler(&req);
    let reason = match resp.status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    };
    let mut out = format!("HTTP/1.1 {} {}\r\n", resp.status, reason);
    let mut has_type = false;
    let mut has_length = false;
    for (name, value) in &resp.headers {
        if name.eq_ignore_ascii_case("content-type") {
            has_type = true;
        }
        if name.eq_ignore_ascii_case("content-length") {
            has_length = true;
        }
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has_type {
        out.push_str("Content-Type: application/octet-stream\r\n");
    }
    if !has_length {
        out.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
    }
    out.push_str("Connection: close\r\n\r\n");
    stream.write_all(out.as_bytes())?;
    if !resp.body.is_empty() {
        stream.write_all(&resp.body)?;
    }
    stream.flush()?;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A YAML subscription with sample nodes/groups/rules.
pub fn sample_subscription(extra: bool) -> String {
    let extra_proxy = if extra {
        "  - name: \"extra-node\"\n    type: ss\n    server: 127.0.0.1\n    port: 2\n    cipher: aes-128-gcm\n    password: x\n"
    } else {
        ""
    };
    let extra_group = if extra { ", \"extra-node\"" } else { "" };
    let extra_rule = if extra {
        "  - DOMAIN,extra.example,DIRECT\n"
    } else {
        ""
    };
    format!(
        r#"mixed-port: 12345
port: 12346
socks-port: 12347
allow-lan: true
mode: global
external-controller: 0.0.0.0:19999
secret: should-be-overridden
profile:
  store-selected: false
proxies:
  - name: "local-ss"
    type: ss
    server: 127.0.0.1
    port: 1
    cipher: aes-128-gcm
    password: x
{extra_proxy}proxy-groups:
  - name: "Proxy"
    type: select
    proxies: ["local-ss", "DIRECT"{extra_group}]
rules:
  - DOMAIN,base.example,DIRECT
{extra_rule}  - MATCH,Proxy
"#
    )
}

pub fn core_available() -> bool {
    Command::new("mihomo")
        .arg("-v")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

/// A valid-looking GeoIP protobuf payload (starts with field 1 and is >1 KiB).
pub fn fake_geoip_dat(size: usize) -> Vec<u8> {
    let mut v = vec![0x0a, 0x02, b'Z', b'Z'];
    // Unknown top-level field 2 (length-delimited) filled to `size` bytes.
    v.extend_from_slice(&[0x12, 0x80, 0x08]);
    let pad = size.saturating_sub(6 + 3);
    v.extend(std::iter::repeat_n(0u8, pad.max(1024)));
    v
}

pub fn fake_mmdb(size: usize) -> Vec<u8> {
    let mut v = vec![0u8; size.max(2048)];
    v.extend_from_slice(b"MaxMind\x00\x00\x00\x00MaxMind.com");
    v
}

pub struct TestEnv {
    pub home: PathBuf,
    pub engine: Engine,
    pub mixed_port: u16,
    pub controller_port: u16,
}

impl TestEnv {
    pub fn new() -> Self {
        let home = std::env::temp_dir().join(format!(
            "clush-it-{}-{}",
            std::process::id(),
            clush::util::random_hex(6)
        ));
        std::fs::create_dir_all(&home).unwrap();
        let mixed_port = free_port();
        let mut controller_port = free_port();
        while controller_port == mixed_port {
            controller_port = free_port();
        }
        let config = format!(
            r#"version = {CONFIG_VERSION}

[core]
log_level = "info"
startup_timeout_secs = 15
stop_timeout_secs = 6
user_agent = "clash.meta"

[proxy]
mixed_port = {mixed_port}
allow_lan = false
bind_address = "127.0.0.1"
mode = "rule"
controller = "127.0.0.1:{controller_port}"
secret = "test-secret-0123456789"

[system_proxy]
enable = false
backend = "env"
no_proxy = ["localhost", "127.0.0.1", "::1"]

[tun]
enable = false
stack = "mixed"

[test]
url = "http://127.0.0.1:9/unused"
timeout_ms = 4000
concurrency = 4
"#
        );
        std::fs::write(home.join("config.toml"), config).unwrap();
        let engine = Engine::new(&home, None).expect("create engine");
        Self {
            home,
            engine,
            mixed_port,
            controller_port,
        }
    }

    /// Point every geo URL at the mock server so no external network is needed.
    pub fn point_geo_to(&self, server: &MockServer) {
        let mut cfg = self.engine.config().unwrap();
        cfg.geo.geoip_url = server.url("/geoip.dat");
        cfg.geo.geosite_url = server.url("/geosite.dat");
        cfg.geo.mmdb_url = server.url("/country.mmdb");
        cfg.geo.asn_url = server.url("/asn.mmdb");
        cfg.save(&self.engine.paths).unwrap();
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = self.engine.stop_core();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Keep unused default imports referenced so future URL assertions can use them.
pub fn _default_urls() -> (&'static str, &'static str, &'static str, &'static str) {
    (
        DEFAULT_GEOIP_URL,
        DEFAULT_GEOSITE_URL,
        DEFAULT_MMDB_URL,
        DEFAULT_ASN_URL,
    )
}
