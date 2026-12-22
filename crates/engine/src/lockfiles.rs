use std::collections::BTreeSet;
use symbiote_core::advisory::{LOCKED_PACKAGES_MAX, LockedPackage};

const NAME_BYTES_MAX: usize = 256;
const VERSION_BYTES_MAX: usize = 128;

fn push_package(
    out: &mut Vec<LockedPackage>,
    seen: &mut BTreeSet<(String, String, String)>,
    eco: &str,
    name: &str,
    ver: &str,
) {
    assert_eq!(out.len(), seen.len());
    assert!(matches!(eco, "npm" | "crates.io" | "PyPI" | "Go"));
    if out.len() >= LOCKED_PACKAGES_MAX {
        return;
    }
    let name = name.trim();
    let ver = ver.trim();
    if name.is_empty()
        || ver.is_empty()
        || name.len() > NAME_BYTES_MAX
        || ver.len() > VERSION_BYTES_MAX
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
        assert!(out.len() <= LOCKED_PACKAGES_MAX);
        assert_eq!(seen.len(), out.len());
    }
}

pub fn parse_bun_lock(text: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        if out.len() == LOCKED_PACKAGES_MAX {
            break;
        }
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
            push_package(&mut out, &mut seen, "npm", name, version);
        }
    }
    assert_eq!(seen.len(), out.len());
    assert!(out.iter().all(|package| package.ecosystem == "npm"));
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
    let mut in_package = false;
    let mut name: Option<&str> = None;
    let mut version: Option<&str> = None;
    for raw in text.lines() {
        if out.len() == LOCKED_PACKAGES_MAX {
            break;
        }
        assert!(in_package || name.is_none());
        assert!(in_package || version.is_none());
        let line = raw.trim();
        if line == "[[package]]" {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                push_package(&mut out, &mut seen, ecosystem, n, v);
            }
            in_package = true;
            continue;
        }
        if line.starts_with('[') {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                push_package(&mut out, &mut seen, ecosystem, n, v);
            }
            in_package = false;
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = \"")
            && let Some(val) = rest.strip_suffix('"')
        {
            name = Some(val);
        } else if let Some(rest) = line.strip_prefix("version = \"")
            && let Some(val) = rest.strip_suffix('"')
        {
            version = Some(val);
        }
    }
    if let (Some(n), Some(v)) = (name, version) {
        push_package(&mut out, &mut seen, ecosystem, n, v);
    }
    assert!(out.iter().all(|package| package.ecosystem == ecosystem));
    out
}

pub fn parse_go_sum(text: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        if out.len() == LOCKED_PACKAGES_MAX {
            break;
        }
        let mut parts = line.split_whitespace();
        let (Some(module), Some(raw_ver)) = (parts.next(), parts.next()) else {
            continue;
        };
        let ver = raw_ver.strip_suffix("/go.mod").unwrap_or(raw_ver);
        let ver = ver.strip_prefix('v').unwrap_or(ver);
        if ver.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            push_package(&mut out, &mut seen, "Go", module, ver);
        }
    }
    assert_eq!(seen.len(), out.len());
    assert!(out.iter().all(|package| package.ecosystem == "Go"));
    out
}

pub(crate) fn parse_package_lock(text: &str) -> anyhow::Result<Vec<LockedPackage>> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(packages) = value["packages"].as_object() {
        for (path, meta) in packages {
            if out.len() == LOCKED_PACKAGES_MAX {
                break;
            }
            if let Some((_, name)) = path.rsplit_once("node_modules/")
                && let Some(version) = meta["version"].as_str()
            {
                push_package(&mut out, &mut seen, "npm", name, version);
            }
        }
    }
    assert_eq!(out.len(), seen.len());
    assert!(out.len() <= LOCKED_PACKAGES_MAX);
    Ok(out)
}
