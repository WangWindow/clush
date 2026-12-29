//! GeoIP / GeoSite / MMDB database definitions and metadata.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::config::{AppConfig, Paths};
use crate::util::atomic_write_str;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GeoTarget {
    Geoip,
    Geosite,
    Mmdb,
    Asn,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeoFile {
    pub key: &'static str,
    pub filename: &'static str,
}

impl GeoFile {
    pub fn url<'a>(&self, cfg: &'a AppConfig) -> &'a str {
        match self.key {
            "geoip" => &cfg.geo.geoip_url,
            "geosite" => &cfg.geo.geosite_url,
            "mmdb" => &cfg.geo.mmdb_url,
            "asn" => &cfg.geo.asn_url,
            _ => "",
        }
    }
}

pub fn files_for(target: GeoTarget) -> Vec<GeoFile> {
    match target {
        GeoTarget::Geoip => vec![GeoFile {
            key: "geoip",
            filename: "GeoIP.dat",
        }],
        GeoTarget::Geosite => vec![GeoFile {
            key: "geosite",
            filename: "GeoSite.dat",
        }],
        GeoTarget::Mmdb => vec![GeoFile {
            key: "mmdb",
            filename: "Country.mmdb",
        }],
        GeoTarget::Asn => vec![GeoFile {
            key: "asn",
            filename: "ASN.mmdb",
        }],
        GeoTarget::All => vec![
            GeoFile {
                key: "geoip",
                filename: "GeoIP.dat",
            },
            GeoFile {
                key: "geosite",
                filename: "GeoSite.dat",
            },
            GeoFile {
                key: "mmdb",
                filename: "Country.mmdb",
            },
            GeoFile {
                key: "asn",
                filename: "ASN.mmdb",
            },
        ],
    }
}

pub fn all_geo_files() -> Vec<GeoFile> {
    files_for(GeoTarget::All)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoEntry {
    pub filename: String,
    pub url: String,
    pub size: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeoMeta {
    #[serde(default)]
    pub files: BTreeMap<String, GeoEntry>,
}

impl GeoMeta {
    pub fn load(paths: &Paths) -> Result<Self> {
        let path = paths.geo_meta();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let body = toml::to_string_pretty(self).context("serializing geo metadata")?;
        atomic_write_str(&paths.geo_meta(), &body, 0o600)
    }
}

/// Check that downloaded bytes look like the claimed geo database.
///
/// This is intentionally lightweight: it catches HTML error pages, JSON error
/// bodies and truncated downloads without needing a full protobuf/MMDB parser.
pub fn validate_geo_payload(filename: &str, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        bail!("{filename}: downloaded file is empty");
    }
    if bytes.len() < 1024 {
        bail!(
            "{filename}: downloaded file is suspiciously small ({} bytes)",
            bytes.len()
        );
    }
    let head = &bytes[..bytes.len().min(64)];
    let trimmed = head
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &head[i..])
        .unwrap_or(head);
    if matches!(trimmed.first(), Some(b'<') | Some(b'{') | Some(b'[')) {
        let preview_raw = String::from_utf8_lossy(&trimmed[..trimmed.len().min(80)]);
        let preview: String = preview_raw
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        bail!("{filename}: server returned text/HTML/JSON instead of a database: {preview}");
    }
    if filename.ends_with(".dat") {
        if bytes[0] != 0x0a {
            bail!(
                "{filename}: not a mihomo .dat database (unexpected header byte 0x{:02x})",
                bytes[0]
            );
        }
    } else if filename.ends_with(".mmdb") {
        let tail_start = bytes.len().saturating_sub(256 * 1024);
        let tail = &bytes[tail_start..];
        if !contains_subslice(tail, b"MaxMind.com") {
            bail!("{filename}: not a MaxMind DB file (metadata marker missing)");
        }
    }
    Ok(())
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn geo_path(paths: &Paths, filename: &str) -> std::path::PathBuf {
    paths.home.join(filename)
}

/// Describe missing or present geo files for diagnostics.
pub fn geo_file_present(paths: &Paths, filename: &str) -> Option<u64> {
    let path = geo_path(paths, filename);
    std::fs::metadata(Path::new(&path))
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

pub fn unknown_geo_target(target: GeoTarget) -> Result<Vec<GeoFile>> {
    let files = files_for(target);
    if files.is_empty() {
        return Err(anyhow!("unsupported geo target"));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_expansion() {
        assert_eq!(files_for(GeoTarget::Geoip).len(), 1);
        assert_eq!(files_for(GeoTarget::All).len(), 4);
        assert_eq!(files_for(GeoTarget::All)[0].filename, "GeoIP.dat");
        assert_eq!(files_for(GeoTarget::Mmdb)[0].filename, "Country.mmdb");
    }

    #[test]
    fn validation_rejects_html_and_accepts_plausible_files() {
        let html = b"<!DOCTYPE html><html>error</html>".repeat(200);
        assert!(validate_geo_payload("GeoIP.dat", &html).is_err());
        let mut dat = vec![0u8; 4096];
        dat[0] = 0x0a;
        assert!(validate_geo_payload("GeoIP.dat", &dat).is_ok());
        let mut mmdb = vec![0u8; 4096];
        mmdb.extend_from_slice(b"MaxMind.com");
        assert!(validate_geo_payload("Country.mmdb", &mmdb).is_ok());
        let missing = vec![0u8; 4096];
        assert!(validate_geo_payload("Country.mmdb", &missing).is_err());
        assert!(validate_geo_payload("GeoIP.dat", b"short").is_err());
    }
}
