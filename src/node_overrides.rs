//! Per-subscription node masks (non-destructive node override layer).
//!
//! Masked nodes stay in the subscription snapshot and in the generated runtime
//! `proxies` list, but are hidden from proxy groups and selection.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::util::atomic_write_str;

pub const NODE_OVERRIDES_VERSION: u32 = 1;
const MAX_NAME_LEN: usize = 512;

fn default_version() -> u32 {
    NODE_OVERRIDES_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeOverrides {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Subscription id -> masked node names in insertion order.
    #[serde(default)]
    pub masks: BTreeMap<String, Vec<String>>,
}

impl Default for NodeOverrides {
    fn default() -> Self {
        Self {
            version: NODE_OVERRIDES_VERSION,
            masks: BTreeMap::new(),
        }
    }
}

impl NodeOverrides {
    pub fn load(paths: &Paths) -> Result<Self> {
        let path = paths.node_overrides();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut data: Self =
            serde_yaml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if data.version != NODE_OVERRIDES_VERSION {
            bail!(
                "unsupported node overrides version {} in {}",
                data.version,
                path.display()
            );
        }
        let mut clean = BTreeMap::new();
        for (sub_id, names) in data.masks {
            if sub_id.trim().is_empty() || sub_id.chars().any(|c| c.is_control() || c == '/') {
                bail!("invalid subscription id in {}", path.display());
            }
            let normalized = normalize_mask_list(names)
                .with_context(|| format!("invalid mask list for subscription `{sub_id}`"))?;
            if !normalized.is_empty() {
                clean.insert(sub_id, normalized);
            }
        }
        data.masks = clean;
        Ok(data)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let body = serde_yaml::to_string(self).context("serializing node overrides")?;
        atomic_write_str(&paths.node_overrides(), &body, 0o600)
    }

    pub fn masks_for(&self, sub_id: &str) -> &[String] {
        self.masks.get(sub_id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn set_masks(&mut self, sub_id: &str, masks: Vec<String>) {
        if masks.is_empty() {
            self.masks.remove(sub_id);
        } else {
            self.masks.insert(sub_id.to_string(), masks);
        }
    }

    /// Remove masks owned by a deleted subscription. Returns true if anything changed.
    pub fn remove_subscription(&mut self, sub_id: &str) -> bool {
        self.masks.remove(sub_id).is_some()
    }
}

/// Trim, validate and deduplicate masked node names while preserving order.
pub fn normalize_mask_list<I>(names: I) -> Result<Vec<String>>
where
    I: IntoIterator<Item = String>,
{
    let mut out = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() {
            bail!("node name cannot be empty");
        }
        if name.chars().count() > MAX_NAME_LEN {
            bail!("node name is too long (max {MAX_NAME_LEN} characters)");
        }
        if name.chars().any(char::is_control) {
            bail!("node name cannot contain newlines or control characters");
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths() -> (std::path::PathBuf, Paths) {
        let dir =
            std::env::temp_dir().join(format!("clush-node-ov-{}", crate::util::random_hex(6)));
        (dir.clone(), Paths::new(dir))
    }

    #[test]
    fn roundtrip_and_cleanup() {
        let (dir, paths) = temp_paths();
        paths.ensure_dirs().unwrap();
        let mut ov = NodeOverrides::default();
        ov.set_masks("sub1", vec!["香港 01".into(), "US 02".into()]);
        ov.set_masks("sub2", vec!["x".into()]);
        ov.save(&paths).unwrap();
        let loaded = NodeOverrides::load(&paths).unwrap();
        assert_eq!(
            loaded.masks_for("sub1"),
            &["香港 01".to_string(), "US 02".into()]
        );
        let mut loaded = loaded;
        assert!(loaded.remove_subscription("sub2"));
        assert!(!loaded.remove_subscription("missing"));
        loaded.set_masks("sub1", Vec::new());
        loaded.save(&paths).unwrap();
        let empty = NodeOverrides::load(&paths).unwrap();
        assert!(empty.masks.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn normalizes_and_rejects_bad_names() {
        assert_eq!(
            normalize_mask_list(vec![" a ".into(), "b".into(), "a".into()]).unwrap(),
            vec!["a".to_string(), "b".into()]
        );
        assert!(normalize_mask_list(vec!["".into()]).is_err());
        assert!(normalize_mask_list(vec!["a\nb".into()]).is_err());
    }
}
