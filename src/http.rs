//! HTTP(S) downloads with rustls + ring (no OpenSSL dependency).

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Once;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::config::validate_http_url;
use crate::subscriptions::file_url_to_path;

static CRYPTO_INIT: Once = Once::new();

/// Install the process-wide rustls crypto provider. Safe to call repeatedly.
#[allow(deprecated)] // ring is chosen for simple, reliable musl static builds
pub fn install_crypto_provider() {
    CRYPTO_INIT.call_once(|| {
        // If another component already installed a provider this returns Err,
        // which is fine: rustls can still use the installed default.
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Download a URL (http, https or file) into memory, enforcing a byte limit.
pub fn fetch_bytes(
    url: &str,
    user_agent: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>> {
    if url.starts_with("file://") {
        let path = file_url_to_path(url)?;
        return read_local_limited(&path, max_bytes);
    }
    validate_http_url("URL", url)?;
    install_crypto_provider();

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let mut response = agent
        .get(url)
        .header("User-Agent", user_agent)
        .header("Accept", "*/*")
        .call()
        .map_err(|e| anyhow!("request to {} failed: {e}", redact_url(url)))?;

    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let detail = response
            .body_mut()
            .with_config()
            .limit(2048)
            .read_to_string()
            .unwrap_or_default();
        let detail: String = detail
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet: String = detail.chars().take(200).collect();
        if snippet.is_empty() {
            bail!("HTTP {status} from {}", redact_url(url));
        }
        bail!("HTTP {status} from {}: {snippet}", redact_url(url));
    }

    let bytes = response
        .body_mut()
        .with_config()
        .limit(max_bytes as u64)
        .read_to_vec()
        .map_err(|e| anyhow!("reading response from {} failed: {e}", redact_url(url)))?;
    Ok(bytes)
}

fn read_local_limited(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    // Avoid blocking on a FIFO. Enforce the limit on the open descriptor as
    // well as its metadata: files can grow and some report a size of zero.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    let limit = max_bytes as u64;
    let mut bytes = Vec::new();
    if meta.len() <= limit {
        file.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .with_context(|| format!("reading {}", path.display()))?;
    }
    if meta.len() > limit || bytes.len() > max_bytes {
        bail!(
            "{} is too large (limit {} bytes)",
            path.display(),
            max_bytes
        );
    }
    Ok(bytes)
}

/// Omit user information, query and fragment from diagnostic URLs.
pub fn redact_url(url: &str) -> String {
    let (base, suffix) = match url.split_once(['?', '#']) {
        Some((base, _)) => (base, "/…"),
        None => (url, ""),
    };
    let Some((scheme, rest)) = base.split_once("://") else {
        return format!("{base}{suffix}");
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next().unwrap_or_default();
    format!("{scheme}://{host}{}{suffix}", &rest[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_local_limit_even_when_size_is_unknown() {
        let path = Path::new("/proc/self/status");
        assert_eq!(path.metadata().unwrap().len(), 0);
        assert!(
            read_local_limited(path, 8)
                .unwrap_err()
                .to_string()
                .contains("too large")
        );
        assert!(read_local_limited(Path::new("/dev/null"), 8).is_err());
    }

    #[test]
    fn redacts_query_strings() {
        assert_eq!(
            redact_url("https://user:pass@[::1]:443/path?token=123"),
            "https://[::1]:443/path/…"
        );
        assert_eq!(
            redact_url("https://example.com/sub?token=secret#frag"),
            "https://example.com/sub/…"
        );
        assert_eq!(
            redact_url("https://example.com/sub"),
            "https://example.com/sub"
        );
        assert_eq!(redact_url("file:///tmp/sub.yaml"), "file:///tmp/sub.yaml");
    }
}
