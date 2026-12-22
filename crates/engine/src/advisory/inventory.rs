use crate::{
    Repo,
    lockfiles::{
        parse_bun_lock, parse_cargo_lock, parse_go_sum, parse_package_lock, parse_uv_lock,
    },
};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use symbiote_core::advisory::{LOCKED_PACKAGES_MAX, LockedPackage};

const LOCK_FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const TREE_BYTES_MAX: usize = 4 * 1024 * 1024;
const LOCK_FILES_MAX: usize = 256;

const _: () = {
    assert!(LOCK_FILES_MAX > 0);
    assert!(LOCK_FILES_MAX <= LOCKED_PACKAGES_MAX);
    assert!(LOCK_FILE_BYTES_MAX.checked_mul(LOCK_FILES_MAX).is_some());
};
pub(super) fn collect_locked(repo: &Repo, head: &str) -> Result<(String, Vec<LockedPackage>)> {
    let tree = repo.bytes(
        &["ls-tree", "-r", "--name-only", "-z", head],
        vec![],
        TREE_BYTES_MAX,
    )?;
    let mut lock_paths: Vec<String> = tree
        .split(|&b| b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
        .filter(|p| {
            matches!(
                p.rsplit('/').next().unwrap_or(p),
                "bun.lock" | "package-lock.json" | "Cargo.lock" | "go.sum" | "uv.lock"
            )
        })
        .take(LOCK_FILES_MAX + 1)
        .map(str::to_owned)
        .collect();
    ensure!(lock_paths.len() <= LOCK_FILES_MAX, "too many lockfiles");
    lock_paths.sort();
    let mut hasher = Sha256::new();
    let mut packages = Vec::new();
    let mut seen = BTreeSet::new();
    for path in lock_paths {
        let raw = repo.bytes(
            &["cat-file", "blob", &format!("{head}:{path}")],
            vec![],
            LOCK_FILE_BYTES_MAX,
        )?;
        assert!(raw.len() <= LOCK_FILE_BYTES_MAX);
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(&raw);
        hasher.update(b"\0");
        let text = String::from_utf8(raw)?;
        let parsed = match path.rsplit('/').next().unwrap_or(&path) {
            "bun.lock" => parse_bun_lock(&text),
            "package-lock.json" => parse_package_lock(&text)?,
            "Cargo.lock" => parse_cargo_lock(&text),
            "go.sum" => parse_go_sum(&text),
            "uv.lock" => parse_uv_lock(&text),
            _ => vec![],
        };
        for pkg in parsed {
            if packages.len() >= LOCKED_PACKAGES_MAX {
                break;
            }
            if seen.insert(pkg.clone()) {
                packages.push(pkg);
            }
        }
    }
    assert_eq!(seen.len(), packages.len());
    assert!(packages.len() <= LOCKED_PACKAGES_MAX);
    Ok((format!("{:x}", hasher.finalize()), packages))
}
