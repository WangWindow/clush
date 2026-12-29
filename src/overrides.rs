//! Rule override storage and validation.

use std::fmt;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::util::atomic_write_str;

/// Where custom rules are placed relative to the subscription rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverrideMode {
    /// Custom rules run before subscription rules.
    #[default]
    Prepend,
    /// Custom rules run after subscription rules.
    Append,
    /// Custom rules replace subscription rules entirely.
    Replace,
}

impl OverrideMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepend => "prepend",
            Self::Append => "append",
            Self::Replace => "replace",
        }
    }
}

impl fmt::Display for OverrideMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OverrideMode {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "prepend" => Ok(Self::Prepend),
            "append" => Ok(Self::Append),
            "replace" => Ok(Self::Replace),
            other => bail!("invalid override mode `{other}` (expected prepend, append or replace)"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Overrides {
    #[serde(default)]
    pub mode: OverrideMode,
    #[serde(default)]
    pub rules: Vec<String>,
}

impl Default for Overrides {
    fn default() -> Self {
        Self {
            mode: OverrideMode::Prepend,
            rules: Vec::new(),
        }
    }
}

impl Overrides {
    pub fn load(paths: &Paths) -> Result<Self> {
        let path = paths.overrides();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let ov: Self =
            serde_yaml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        for (i, rule) in ov.rules.iter().enumerate() {
            validate_rule(rule).with_context(|| format!("invalid rule at index {}", i + 1))?;
        }
        Ok(ov)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let body = serde_yaml::to_string(self).context("serializing overrides")?;
        atomic_write_str(&paths.overrides(), &body, 0o600)
    }

    /// Apply these overrides to a base rule list.
    pub fn apply_to(&self, base: &[String]) -> (Vec<String>, &'static str) {
        if self.rules.is_empty() {
            return (base.to_vec(), "none");
        }
        match self.mode {
            OverrideMode::Prepend => {
                let mut out = Vec::with_capacity(self.rules.len() + base.len());
                out.extend(self.rules.iter().cloned());
                out.extend(base.iter().cloned());
                (out, "prepend")
            }
            OverrideMode::Append => {
                let mut out = Vec::with_capacity(self.rules.len() + base.len());
                out.extend(base.iter().cloned());
                out.extend(self.rules.iter().cloned());
                (out, "append")
            }
            OverrideMode::Replace => (self.rules.clone(), "replace"),
        }
    }
}

/// Rule types supported by mihomo (used for early validation).
pub const KNOWN_RULE_TYPES: &[&str] = &[
    "AND",
    "DSCP",
    "DOMAIN",
    "DOMAIN-KEYWORD",
    "DOMAIN-REGEX",
    "DOMAIN-SUFFIX",
    "DOMAIN-WILDCARD",
    "DST-PORT",
    "GEOIP",
    "GEOSITE",
    "IN-NAME",
    "IN-PORT",
    "IN-TYPE",
    "IN-USER",
    "IP-ASN",
    "IP-CIDR",
    "IP-CIDR6",
    "MATCH",
    "NETWORK",
    "NOT",
    "OR",
    "PROCESS-NAME",
    "PROCESS-NAME-REGEX",
    "PROCESS-NAME-WILDCARD",
    "PROCESS-PATH",
    "PROCESS-PATH-REGEX",
    "PROCESS-PATH-WILDCARD",
    "RULE-SET",
    "SRC-GEOIP",
    "SRC-IP-ASN",
    "SRC-IP-CIDR",
    "SRC-IP-CIDR6",
    "SRC-PORT",
    "SUB-RULE",
    "UID",
];

/// Validate and normalize a rule string before storing it.
pub fn validate_rule(raw: &str) -> Result<String> {
    let rule = raw.trim();
    if rule.is_empty() {
        bail!("rule cannot be empty");
    }
    if rule.chars().count() > 2048 {
        bail!("rule is too long (max 2048 characters)");
    }
    if rule.chars().any(|c| c.is_control()) {
        bail!("rule cannot contain newlines or control characters");
    }
    let parts: Vec<&str> = rule.split(',').map(str::trim).collect();
    let kind = parts[0].to_ascii_uppercase();
    if !KNOWN_RULE_TYPES.contains(&kind.as_str()) {
        bail!("unknown rule type `{}`", parts[0]);
    }
    match kind.as_str() {
        "MATCH" => {
            if parts.len() < 2 || parts[1].is_empty() {
                bail!("MATCH rule must be `MATCH,<target>`");
            }
            if parts.len() > 2 {
                bail!("MATCH rule must be `MATCH,<target>` without extra fields");
            }
        }
        "AND" | "OR" | "NOT" => {
            if parts.len() < 3 || parts[1].is_empty() || parts[parts.len() - 1].is_empty() {
                bail!("{kind} rule must be `{kind},(<conditions>),<target>`");
            }
        }
        "SUB-RULE" => {
            if parts.len() < 3 || parts[1].is_empty() || parts[parts.len() - 1].is_empty() {
                bail!("SUB-RULE rule must be `SUB-RULE,(<condition>),<sub-rule>`");
            }
        }
        _ => {
            if parts.len() < 3 || parts[1].is_empty() || parts[2].is_empty() {
                bail!("{kind} rule must be `{kind},<payload>,<target>`");
            }
            // A trailing empty field (e.g. "DOMAIN,a,Proxy,") is almost always a typo.
            if parts.last().map(|p| p.is_empty()).unwrap_or(false) {
                bail!("rule has an empty trailing field");
            }
        }
    }
    Ok(rule.to_string())
}

/// Description of where custom rules currently apply, for `rules list`.
pub fn describe_rule_count(base_rules: usize, ov: &Overrides) -> (usize, usize) {
    let (effective, _) = ov.apply_to(&vec!["".to_string(); base_rules]);
    (base_rules, effective.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_rules() {
        for rule in [
            "DOMAIN-SUFFIX,example.com,Proxy",
            "DOMAIN,ads.example.com,REJECT",
            "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
            "GEOIP,CN,DIRECT",
            "MATCH,DIRECT",
            "AND,((DOMAIN,example.com),(NETWORK,TCP)),Proxy",
            "NOT,((DOMAIN,example.com)),DIRECT",
            "RULE-SET,ads,REJECT",
            "DOMAIN-KEYWORD,google,Proxy Group",
            "SUB-RULE,(NETWORK,tcp),sub",
        ] {
            assert!(validate_rule(rule).is_ok(), "should accept {rule}");
        }
    }

    #[test]
    fn rejects_bad_rules() {
        for rule in [
            "",
            "DOMAIN,example.com",
            "NOPE,foo,bar",
            "DOMAIN,,Proxy",
            "DOMAIN,example.com,",
            "MATCH",
            "MATCH,DIRECT,extra",
            "DOMAIN,line\nbreak,Proxy",
            "IP-CIDR,10.0.0.0/8,DIRECT,",
        ] {
            assert!(validate_rule(rule).is_err(), "should reject {rule:?}");
        }
    }

    #[test]
    fn apply_modes() {
        let base = vec!["MATCH,DIRECT".to_string()];
        let mut ov = Overrides {
            mode: OverrideMode::Prepend,
            rules: vec!["DOMAIN,a.test,REJECT".into()],
        };
        let (rules, applied) = ov.apply_to(&base);
        assert_eq!(applied, "prepend");
        assert_eq!(rules, vec!["DOMAIN,a.test,REJECT", "MATCH,DIRECT"]);
        ov.mode = OverrideMode::Append;
        let (rules, _) = ov.apply_to(&base);
        assert_eq!(rules, vec!["MATCH,DIRECT", "DOMAIN,a.test,REJECT"]);
        ov.mode = OverrideMode::Replace;
        let (rules, _) = ov.apply_to(&base);
        assert_eq!(rules, vec!["DOMAIN,a.test,REJECT"]);
        ov.rules.clear();
        let (rules, applied) = ov.apply_to(&base);
        assert_eq!(applied, "none");
        assert_eq!(rules, base);
    }

    #[test]
    fn roundtrip_yaml() {
        let ov = Overrides {
            mode: OverrideMode::Append,
            rules: vec!["DOMAIN-SUFFIX,example.com,DIRECT".into()],
        };
        let text = serde_yaml::to_string(&ov).unwrap();
        let back: Overrides = serde_yaml::from_str(&text).unwrap();
        assert_eq!(back.mode, OverrideMode::Append);
        assert_eq!(back.rules, ov.rules);
    }
}
