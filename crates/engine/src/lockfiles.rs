use serde_json::Value;
use std::collections::BTreeSet;
use symbiote_core::advisory::{Declared, LOCKED_PACKAGES_MAX, LockedPackage};

const READ_MAX: usize = LOCKED_PACKAGES_MAX + 1;
const NAME_BYTES_MAX: usize = 256;
const VERSION_BYTES_MAX: usize = 128;
const SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

pub(crate) const OVERRIDES: &str = "overrides";

fn push_package(
    out: &mut Vec<LockedPackage>,
    seen: &mut BTreeSet<(String, String, String)>,
    eco: &str,
    name: &str,
    ver: &str,
) {
    assert_eq!(out.len(), seen.len());
    assert!(matches!(eco, "npm" | "crates.io" | "PyPI" | "Go"));
    if out.len() >= READ_MAX {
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
        assert!(out.len() <= READ_MAX);
        assert_eq!(seen.len(), out.len());
    }
}

pub fn parse_bun_lock(text: &str) -> Vec<LockedPackage> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        if out.len() == READ_MAX {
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

pub(crate) fn read_bun_lock(text: &str) -> Option<Value> {
    let mut json = String::with_capacity(text.len());
    let (mut is_quoted, mut is_escaped) = (false, false);
    for next in text.chars() {
        if !is_quoted && matches!(next, '}' | ']') && json.trim_end().ends_with(',') {
            json.truncate(json.trim_end().len() - 1);
        }
        is_quoted ^= next == '"' && !is_escaped;
        is_escaped = is_quoted && next == '\\' && !is_escaped;
        json.push(next);
    }
    assert!(json.len() <= text.len());
    assert!(is_quoted || !is_escaped);
    serde_json::from_str(&json).ok()
}

pub(crate) fn bun_direct(
    lock: &Value,
    folder: &str,
    manifest: &Value,
    (lockfile, path): (&str, &str),
) -> Vec<(LockedPackage, Declared)> {
    let workspace = &lock["workspaces"][folder];
    let owner = workspace["name"].as_str();
    let mut found = Vec::new();
    if !folder.is_empty() && owner.is_none() {
        return found;
    }
    let owner = owner.filter(|_| !folder.is_empty());
    let forced = folder.is_empty().then_some((OVERRIDES, lock));
    for (section, held) in SECTIONS
        .map(|one| (one, workspace))
        .into_iter()
        .chain(forced)
    {
        for (name, requirement) in manifest[section].as_object().into_iter().flatten() {
            let Some(requirement) = requirement.as_str() else {
                continue;
            };
            if held[section][name].as_str() != Some(requirement) {
                continue;
            }
            let own = owner.and_then(|owner| lock["packages"].get(format!("{owner}/{name}")));
            let is_peer = section == "peerDependencies";
            let is_optional = manifest["peerDependenciesMeta"][name]["optional"] == true;
            let is_hoisted = !is_peer || owner.is_none() && !is_optional;
            let hoisted = lock["packages"].get(name).filter(|_| is_hoisted);
            let spec = own.or(hoisted).and_then(|entry| entry[0].as_str());
            let Some((resolved, version)) = spec.and_then(|spec| spec.rsplit_once('@')) else {
                continue;
            };
            let is_number = version.starts_with(|first: char| first.is_ascii_digit());
            if resolved == aliased(name, requirement) && is_number {
                let package = LockedPackage {
                    ecosystem: "npm".into(),
                    name: resolved.into(),
                    version: version.into(),
                };
                let declared = Declared {
                    lockfile: lockfile.into(),
                    manifest: path.into(),
                    section: section.into(),
                    name: name.clone(),
                    requirement: requirement.into(),
                };
                found.push((package, declared));
            }
        }
    }
    assert!(found.iter().all(|(package, _)| !package.version.is_empty()));
    found
}

fn aliased<'a>(name: &'a str, requirement: &'a str) -> &'a str {
    let Some(target) = requirement.strip_prefix("npm:") else {
        return name;
    };
    let bare = target.rsplit_once('@').map(|(bare, _)| bare);
    let resolved = bare.filter(|bare| !bare.is_empty()).unwrap_or(target);
    assert!(target.starts_with(resolved));
    assert!(resolved.len() <= requirement.len());
    resolved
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
        if out.len() == READ_MAX {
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
        if out.len() == READ_MAX {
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
            if out.len() == READ_MAX {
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
    assert!(out.len() <= READ_MAX);
    Ok(out)
}
