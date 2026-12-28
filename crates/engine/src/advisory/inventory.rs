use crate::{
    Repo,
    lockfiles::{
        bun_direct, parse_bun_lock, parse_cargo_lock, parse_go_sum, parse_package_lock,
        parse_uv_lock, read_bun_lock,
    },
};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use symbiote_core::advisory::{Declared, LOCKED_PACKAGES_MAX, LockedPackage};

const LOCK_FILE_BYTES_MAX: usize = 4 * 1024 * 1024;
const TREE_BYTES_MAX: usize = 4 * 1024 * 1024;
const LOCK_FILES_MAX: usize = 256;
const WORKSPACES_MAX: usize = 256;

const _: () = {
    assert!(LOCK_FILES_MAX > 0);
    assert!(LOCK_FILES_MAX <= LOCKED_PACKAGES_MAX);
    assert!(LOCK_FILE_BYTES_MAX.checked_mul(LOCK_FILES_MAX).is_some());
    assert!(WORKSPACES_MAX > 0);
};

#[derive(Default)]
pub(super) struct Locked {
    pub hash: String,
    pub packages: Vec<LockedPackage>,
    pub direct: Vec<(LockedPackage, Declared)>,
}

pub(super) fn collect_locked(
    repo: &Repo,
    head: &str,
    check: &dyn Fn() -> Result<()>,
) -> Result<Locked> {
    check()?;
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
    let mut locked = Locked::default();
    let mut seen = BTreeSet::new();
    for path in lock_paths {
        check()?;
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
        if let Some(folder) = path.strip_suffix("bun.lock") {
            let into = (&mut hasher, &mut locked.direct);
            declared(repo, (head, folder), &text, into, check)?;
        }
        let parsed = match path.rsplit('/').next().unwrap_or(&path) {
            "bun.lock" => parse_bun_lock(&text),
            "package-lock.json" => parse_package_lock(&text)?,
            "Cargo.lock" => parse_cargo_lock(&text),
            "go.sum" => parse_go_sum(&text),
            "uv.lock" => parse_uv_lock(&text),
            _ => vec![],
        };
        for pkg in parsed {
            if seen.insert(pkg.clone()) {
                locked.packages.push(pkg);
            }
        }
        ensure!(
            locked.packages.len() <= LOCKED_PACKAGES_MAX,
            "too many locked packages to look at"
        );
    }
    assert_eq!(seen.len(), locked.packages.len());
    locked.hash = format!("{:x}", hasher.finalize());
    Ok(locked)
}

fn declared(
    repo: &Repo,
    (head, root): (&str, &str),
    text: &str,
    (hasher, direct): (&mut Sha256, &mut Vec<(LockedPackage, Declared)>),
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    assert!(root.is_empty() || root.ends_with('/'));
    let Some(lock) = read_bun_lock(text) else {
        return Ok(());
    };
    let workspaces = lock["workspaces"].as_object().into_iter().flatten();
    let folders: Vec<_> = workspaces.take(WORKSPACES_MAX + 1).collect();
    ensure!(
        folders.len() <= WORKSPACES_MAX,
        "more than {WORKSPACES_MAX} workspaces in {root}bun.lock"
    );
    for (folder, _) in folders {
        check()?;
        let slash = if folder.is_empty() { "" } else { "/" };
        let manifest = format!("{root}{folder}{slash}package.json");
        let blob = format!("{head}:{manifest}");
        let Ok(raw) = repo.bytes(&["cat-file", "blob", &blob], vec![], LOCK_FILE_BYTES_MAX) else {
            continue;
        };
        hasher.update(manifest.as_bytes());
        hasher.update(b"\0");
        hasher.update(&raw);
        hasher.update(b"\0");
        let Ok(read) = serde_json::from_slice(&raw) else {
            continue;
        };
        let lockfile = format!("{root}bun.lock");
        direct.extend(bun_direct(&lock, folder, &read, (&lockfile, &manifest)));
        ensure!(direct.len() <= LOCKED_PACKAGES_MAX, "too many declarations");
    }
    Ok(())
}
