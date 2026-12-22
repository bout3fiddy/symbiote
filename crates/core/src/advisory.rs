use crate::Severity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const LOCKED_PACKAGES_MAX: usize = 2048;
pub const ADVISORIES_MAX: usize = 256;
const FIELD_CHARS_MAX: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct LockedPackage {
    pub ecosystem: String,
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsvVulnInput {
    pub id: String,
    pub aliases: Vec<String>,
    pub summary: String,
    pub details: String,
    pub withdrawn: bool,
    pub informational: Option<String>,
    pub severity: Option<String>,
    pub fixed: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdvisoryRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub ecosystem: String,
    pub package: String,
    pub version: String,
    pub severity: Severity,
    pub summary: String,
    pub fixed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn push_pkg(
    out: &mut Vec<LockedPackage>,
    seen: &mut BTreeSet<(String, String, String)>,
    eco: &str,
    name: &str,
    ver: &str,
) {
    if out.len() >= LOCKED_PACKAGES_MAX {
        return;
    }
    let name = name.trim();
    let ver = ver.trim();
    if name.is_empty()
        || ver.is_empty()
        || name.len() > 256
        || ver.len() > 128
        || name.chars().any(char::is_control)
        || ver.chars().any(char::is_control)
    {
        return;
    }
    let key = (eco.to_owned(), name.to_owned(), ver.to_owned());
    if seen.insert(key.clone()) {
        out.push(LockedPackage {
            ecosystem: key.0,
            name: key.1,
            version: key.2,
        });
    }
}

pub fn parse_bun_lock(text: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(bracket) = trimmed.find(": [\"") else {
            continue;
        };
        let rest = &trimmed[bracket + 4..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        let spec = &rest[..end];
        let Some((name, version)) = spec.rsplit_once('@') else {
            continue;
        };
        if !name.is_empty() && version.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            push_pkg(&mut out, &mut seen, "npm", name, version);
        }
    }
    out
}

pub fn parse_cargo_lock(text: &str) -> Vec<LockedPackage> {
    parse_toml_lock(text, "crates.io")
}

pub fn parse_uv_lock(text: &str) -> Vec<LockedPackage> {
    parse_toml_lock(text, "PyPI")
}

fn parse_toml_lock(text: &str, ecosystem: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut in_pkg = false;
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                push_pkg(&mut out, &mut seen, ecosystem, &n, &v);
            }
            in_pkg = true;
            continue;
        }
        if line.starts_with('[') {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                push_pkg(&mut out, &mut seen, ecosystem, &n, &v);
            }
            in_pkg = false;
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = \"")
            && let Some(val) = rest.strip_suffix('"')
        {
            name = Some(val.to_owned());
        } else if let Some(rest) = line.strip_prefix("version = \"")
            && let Some(val) = rest.strip_suffix('"')
        {
            version = Some(val.to_owned());
        }
    }
    if let (Some(n), Some(v)) = (name, version) {
        push_pkg(&mut out, &mut seen, ecosystem, &n, &v);
    }
    out
}

pub fn parse_go_sum(text: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(module), Some(raw_ver)) = (parts.next(), parts.next()) else {
            continue;
        };
        let ver = raw_ver.strip_suffix("/go.mod").unwrap_or(raw_ver);
        let ver = ver.strip_prefix('v').unwrap_or(ver);
        if ver.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            push_pkg(&mut out, &mut seen, "Go", module, ver);
        }
    }
    out
}

fn clip(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max)
        .collect()
}

pub fn classify_osv(pkg: &LockedPackage, entry: &OsvVulnInput) -> Option<AdvisoryRecord> {
    if entry.withdrawn {
        return None;
    }
    if let Some(info) = entry.informational.as_deref()
        && !info.is_empty()
        && !info.eq_ignore_ascii_case("unsound")
    {
        return None;
    }
    let severity = if entry.id.starts_with("MAL-") {
        Severity::Critical
    } else {
        match entry
            .severity
            .as_deref()
            .unwrap_or("medium")
            .to_ascii_lowercase()
            .as_str()
        {
            "critical" => Severity::Critical,
            "high" => Severity::High,
            "low" => Severity::Low,
            _ => Severity::Medium,
        }
    };
    let summary = if entry.summary.trim().is_empty() {
        clip(&entry.details, FIELD_CHARS_MAX)
    } else {
        clip(&entry.summary, FIELD_CHARS_MAX)
    };
    Some(AdvisoryRecord {
        id: clip(&entry.id, 64),
        aliases: entry
            .aliases
            .iter()
            .take(8)
            .map(|a| clip(a, 64))
            .filter(|a| !a.is_empty())
            .collect(),
        ecosystem: pkg.ecosystem.clone(),
        package: pkg.name.clone(),
        version: pkg.version.clone(),
        severity,
        summary,
        fixed: entry
            .fixed
            .as_deref()
            .map(|f| clip(f, 64))
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| "none yet".into()),
        reachable: None,
        reason: None,
    })
}

pub fn dedup_advisories(records: Vec<AdvisoryRecord>) -> Vec<AdvisoryRecord> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for rec in records {
        if out.len() >= ADVISORIES_MAX {
            break;
        }
        let ids: Vec<&str> = std::iter::once(rec.id.as_str())
            .chain(rec.aliases.iter().map(String::as_str))
            .collect();
        if ids
            .iter()
            .any(|id| seen.contains(&(rec.package.clone(), (*id).to_owned())))
        {
            continue;
        }
        for id in ids {
            seen.insert((rec.package.clone(), id.to_owned()));
        }
        out.push(rec);
    }
    out
}
