use crate::Severity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const LOCKED_PACKAGES_MAX: usize = 2048;
pub const ADVISORIES_MAX: usize = 256;
const FIELD_CHARS_MAX: usize = 512;
const ALIASES_MAX: usize = 8;
const ID_CHARS_MAX: usize = 64;

const _: () = {
    assert!(ADVISORIES_MAX <= LOCKED_PACKAGES_MAX);
    assert!(ID_CHARS_MAX <= FIELD_CHARS_MAX);
    assert!(ALIASES_MAX < usize::MAX / ADVISORIES_MAX);
};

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

fn clip(text: &str, max: usize) -> String {
    let clipped: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max)
        .collect();
    assert!(clipped.len() <= max * char::MAX.len_utf8());
    assert!(!clipped.chars().any(char::is_control));
    clipped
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
    let record = AdvisoryRecord {
        id: clip(&entry.id, ID_CHARS_MAX),
        aliases: entry
            .aliases
            .iter()
            .take(ALIASES_MAX)
            .map(|a| clip(a, ID_CHARS_MAX))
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
            .map(|f| clip(f, ID_CHARS_MAX))
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| "none yet".into()),
        reachable: None,
        reason: None,
    };
    assert!(!record.fixed.is_empty());
    assert!(record.aliases.len() <= ALIASES_MAX);
    assert!(record.aliases.iter().all(|alias| !alias.is_empty()));
    if entry.id.starts_with("MAL-") {
        assert_eq!(record.severity, Severity::Critical);
    }
    Some(record)
}

pub fn dedup_advisories(records: Vec<AdvisoryRecord>) -> Vec<AdvisoryRecord> {
    let capacity = records.len().min(ADVISORIES_MAX);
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
        assert!(seen.contains(&(rec.package.clone(), rec.id.clone())));
        out.push(rec);
        assert!(out.len() <= capacity);
        assert!(out.len() <= seen.len());
    }
    out
}
