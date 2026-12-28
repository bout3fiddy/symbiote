use crate::Severity;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod version;
pub use version::{Affected, Event, compatible, first_fixed, order};

pub const LOCKED_PACKAGES_MAX: usize = 16 * 1024;
pub const ADVISORIES_MAX: usize = 1024;
const UNFIXED: &str = "none yet";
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Declared {
    pub lockfile: String,
    pub manifest: String,
    pub section: String,
    pub name: String,
    pub requirement: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvisoryInput {
    pub names: BTreeSet<String>,
    pub summary: String,
    pub severity: Severity,
    pub affected: Vec<Affected>,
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
    pub cure: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct: Vec<Declared>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_more: Option<usize>,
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

pub fn severity(id: &str, word: Option<&str>) -> Severity {
    assert!(!id.is_empty());
    let word = word.unwrap_or_default().to_ascii_lowercase();
    let severity = match word.as_str() {
        _ if id.starts_with("MAL-") => Severity::Critical,
        "critical" => Severity::Critical,
        "high" => Severity::High,
        "low" => Severity::Low,
        _ => Severity::Medium,
    };
    assert!(!id.starts_with("MAL-") || severity == Severity::Critical);
    severity
}

pub fn classify(pkg: &LockedPackage, entries: Vec<AdvisoryInput>) -> Vec<AdvisoryRecord> {
    let given = entries.len();
    let mut holes: Vec<AdvisoryInput> = Vec::new();
    for entry in entries {
        assert!(!entry.names.is_empty());
        let is_same = |hole: &AdvisoryInput| !hole.names.is_disjoint(&entry.names);
        let (same, rest): (Vec<_>, Vec<_>) = holes.into_iter().partition(is_same);
        holes = rest;
        holes.extend(same.into_iter().chain([entry]).reduce(joined));
    }
    assert!(holes.len() <= given);
    assert_eq!(holes.is_empty(), given == 0);
    let cure = cure(pkg, &holes);
    let records = holes.iter().map(|hole| record(pkg, hole, cure.clone()));
    records.collect()
}

fn cure(pkg: &LockedPackage, holes: &[AdvisoryInput]) -> Option<String> {
    let says = |affected: &Affected| match affected {
        Affected::Range(events) => !events.is_empty(),
        Affected::Versions(versions) => !versions.is_empty(),
    };
    if !holes.iter().all(|hole| hole.affected.iter().any(says)) {
        return None;
    }
    let affected = holes.iter().flat_map(|hole| hole.affected.iter().cloned());
    let affected: Vec<_> = affected.collect();
    assert!(affected.len() >= holes.len());
    assert!(!pkg.version.is_empty());
    first_fixed(&pkg.ecosystem, &affected, &pkg.version)
}

fn joined(mut hole: AdvisoryInput, other: AdvisoryInput) -> AdvisoryInput {
    if hole.summary.is_empty() || other.severity > hole.severity && !other.summary.is_empty() {
        hole.summary = other.summary;
    }
    hole.severity = hole.severity.max(other.severity);
    hole.names.extend(other.names);
    hole.affected.extend(other.affected);
    assert!(hole.severity >= other.severity);
    assert!(!hole.names.is_empty());
    hole
}

fn record(pkg: &LockedPackage, hole: &AdvisoryInput, cure: Option<String>) -> AdvisoryRecord {
    let ranks = ["MAL-", "GHSA-", "CVE-"];
    let rank = |name: &&String| ranks.iter().position(|kind| name.starts_with(kind));
    let id = hole
        .names
        .iter()
        .min_by_key(|name| rank(name).unwrap_or(ranks.len()));
    let id = id.map(|id| clip(id, ID_CHARS_MAX)).unwrap_or_default();
    let names = hole.names.iter().map(|name| clip(name, ID_CHARS_MAX));
    let aliases: Vec<_> = names.filter(|name| *name != id).take(ALIASES_MAX).collect();
    let fixed = first_fixed(&pkg.ecosystem, &hole.affected, &pkg.version);
    assert!(!id.is_empty());
    assert!(aliases.len() <= ALIASES_MAX);
    AdvisoryRecord {
        id,
        aliases,
        ecosystem: pkg.ecosystem.clone(),
        package: pkg.name.clone(),
        version: pkg.version.clone(),
        severity: hole.severity,
        summary: clip(&hole.summary, FIELD_CHARS_MAX),
        fixed: fixed.unwrap_or_else(|| UNFIXED.into()),
        cure,
        direct: Vec::new(),
        direct_more: None,
        reachable: None,
        reason: None,
    }
}
