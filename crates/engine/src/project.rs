use crate::git::{Base, Repo};
use crate::learning::{Advice, Guidance};
use crate::profile::{Choice, Config, Recipe, Runtime};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, Read};
use std::path::{Component, Path};
use symbiote_core::Edit;
use tempfile::{TempDir, tempdir};

const TREE_BYTES_MAX: usize = 8 * 1024 * 1024;
pub(crate) const FILES_MAX: usize = 25_000;
const SNAPSHOT_BYTES_MAX: usize = 128 * 1024 * 1024;
pub(crate) const SOURCE_BYTES_MAX: usize = 512 * 1024;
const EDIT_BYTES_MAX: usize = SOURCE_BYTES_MAX;
const MANIFEST_BYTES_MAX: usize = 1024 * 1024;
const CHANGE_DIFF_BYTES_MAX: usize = 12 * 1024;
const REPO_DOCS_BYTES_MAX: usize = 4 * 1024;
const HARDENING_FILES_MAX: usize = 2;
const HARDENING_ADDED_LINES_MAX: usize = 80;
const HARDENING_ADDED_BYTES_MAX: usize = 6 * 1024;
const PROD_NET_DELETED_LINES_MAX: usize = 40;
pub const RUNNER: &str = ".symbiote-run.py";

#[derive(Debug)]
struct File {
    path: String,
    oid: String,
    bytes: usize,
    mode: String,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub path: String,
    pub mode: String,
}

pub struct Plan {
    pub(crate) blocked: std::collections::BTreeMap<String, u64>,
    pub advice: Advice,
    pub proposals_only: bool,
    pub guards: Vec<(u64, symbiote_core::Claim)>,
    pub companions: Vec<Source>,
    pub context: Vec<String>,
    pub editable: std::collections::BTreeMap<String, String>,
    pub hardening: std::collections::BTreeMap<String, String>,
    pub mutation_verify: Option<Vec<String>>,
    pub max_files: usize,
    pub retain_regression: bool,
    pub(crate) changes: Vec<String>,
    pub(crate) changes_break: Vec<String>,
    pub(crate) removed_checks: Option<Vec<String>>,
    pub change_diff: Option<String>,
    pub area_focus: Option<String>,
    pub base: Base,
    pub target: String,
    pub lens: symbiote_core::Lens,
    pub hunter_model: Option<String>,
    pub targets: usize,
    pub cursor: usize,
    pub(crate) visit: usize,
    pub(crate) reset_visits: bool,
    pub recipe: Recipe,
    pub bytes: usize,
    pub mode: String,
    files: Vec<File>,
}

#[derive(Serialize)]
pub struct Companion {
    pub slot: usize,
    pub path: String,
    pub source: String,
}
pub struct Patch {
    pub path: String,
    pub mode: String,
    pub contents: String,
}

pub struct Snapshot {
    pub companions: Vec<Companion>,
    dir: TempDir,
    pub source: String,
    pub neighbor: Option<String>,
    pub neighbor_path: Option<String>,
    pub repo_docs: Vec<(String, String)>,
    pub package: Option<String>,
    pub probe_path: String,
}

fn context_paths(
    files: &[File],
    guidance: &Guidance,
    config: &Config,
    runtime: Runtime,
) -> Vec<String> {
    let is_doc_or_manifest = |p: &str| {
        matches!(
            p,
            "AGENTS.md"
                | "TIGER_STYLE.md"
                | "README.md"
                | "CLAUDE.md"
                | "package.json"
                | "Cargo.toml"
                | "go.mod"
                | "pyproject.toml"
        )
    };
    let is_explicit_ref = |p: &str| {
        guidance.references.iter().any(|r| {
            let name = r.trim_end_matches('/');
            p == name
                || p.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    files
        .iter()
        .filter(|f| {
            f.bytes <= SOURCE_BYTES_MAX
                && !f.path.split('/').any(|p| p.starts_with('.'))
                && ((guidance.readable(&f.path)
                    && (config.accepts(runtime, &f.path)
                        || config.is_test(runtime, &f.path)
                        || guidance.is_hardening(&f.path)
                        || f.path.ends_with(".tla")
                        || f.path.ends_with(".cfg")))
                    || is_explicit_ref(&f.path)
                    || (guidance.permits(&f.path) && is_doc_or_manifest(&f.path)))
        })
        .map(|f| f.path.clone())
        .collect()
}

pub fn neighbor_candidates(path: &str) -> Vec<String> {
    let Some((stem, ext)) = path.rsplit_once('.') else {
        return vec![];
    };
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    let mut out = vec![
        format!("{stem}.test.{ext}"),
        format!("{stem}.spec.{ext}"),
        format!("{stem}_test.{ext}"),
        format!("{parent}test_{name}.{ext}"),
        format!("tests/test_{name}.{ext}"),
        format!("tests/{name}.{ext}"),
    ];
    let alt = match ext {
        "tsx" => Some("ts"),
        "ts" => Some("tsx"),
        "jsx" => Some("js"),
        "js" => Some("jsx"),
        _ => None,
    };
    if let Some(other) = alt {
        out.push(format!("{stem}.test.{other}"));
        out.push(format!("{stem}.spec.{other}"));
    }
    out
}

fn normalize_rel(base_dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn match_local_target(stem: &str, candidates: &BTreeSet<&str>) -> Option<String> {
    if candidates.contains(stem) {
        return Some(stem.to_owned());
    }
    let bare = stem
        .strip_suffix(".js")
        .or_else(|| stem.strip_suffix(".mjs"))
        .or_else(|| stem.strip_suffix(".cjs"))
        .unwrap_or(stem);
    for suffix in [
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        ".mts",
        ".mjs",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        ".py",
        "/__init__.py",
        ".rs",
        "/mod.rs",
        ".zig",
    ] {
        let probe = format!("{bare}{suffix}");
        if candidates.contains(probe.as_str()) {
            return Some(probe);
        }
    }
    None
}

fn local_imports(target: &str, text: &str, candidates: &BTreeSet<&str>) -> Vec<String> {
    let base_dir = target.rsplit_once('/').map_or("", |(d, _)| d);
    let mut out = Vec::new();
    let mut push_rel = |rel: &str| {
        if out.len() >= 8 {
            return;
        }
        if let Some(norm) = normalize_rel(base_dir, rel)
            && let Some(matched) = match_local_target(&norm, candidates)
            && matched != target
            && !out.contains(&matched)
        {
            out.push(matched);
        }
    };
    for line in text.lines().take(240) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        for quote in ['\'', '"'] {
            let mut rest = trimmed;
            while let Some(start) = rest.find(quote) {
                let after = &rest[start + 1..];
                let Some(end) = after.find(quote) else {
                    break;
                };
                let lit = &after[..end];
                if (lit.starts_with("./") || lit.starts_with("../"))
                    && lit.len() <= 200
                    && !lit.contains(char::is_whitespace)
                {
                    push_rel(lit);
                }
                rest = &after[end + 1..];
            }
        }
        if let Some(rest) = trimmed.strip_prefix("from .")
            && let Some(mod_part) = rest.split_whitespace().next()
        {
            let dots = 1 + mod_part.bytes().take_while(|&b| b == b'.').count();
            let tail = &mod_part[dots - 1..];
            let up = "../".repeat(dots.saturating_sub(1));
            let rel = if tail.is_empty() {
                up
            } else {
                format!("{up}{}", tail.replace('.', "/"))
            };
            if !rel.is_empty() {
                push_rel(&rel);
            }
        }
        let mod_tail = trimmed
            .strip_prefix("pub mod ")
            .or_else(|| trimmed.strip_prefix("pub(crate) mod "))
            .or_else(|| trimmed.strip_prefix("mod "));
        if let Some(rest) = mod_tail
            && let Some(name) = rest.strip_suffix(';')
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            push_rel(&format!("./{name}"));
        }
    }
    out
}

pub fn probe_isolates_suite(runtime: Runtime, probe: &str) -> bool {
    !(runtime == Runtime::Bun && probe.contains("mock.module("))
}

pub(crate) fn regression_name(
    runtime: Runtime,
    target: &str,
    probe: &str,
    package: Option<&str>,
) -> Option<String> {
    regression_path(
        runtime,
        target,
        &crate::journal::fingerprint(target, probe),
        package,
    )
}

pub(crate) fn regression_path(
    runtime: Runtime,
    target: &str,
    hash: &str,
    package: Option<&str>,
) -> Option<String> {
    if hash.len() < 12 || !hash.is_ascii() {
        return None;
    }
    let short = &hash[..12];
    let (stem, ext) = target.rsplit_once('.').unwrap_or((target, ""));
    let (parent, name) = stem
        .rsplit_once('/')
        .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
    Some(match runtime {
        Runtime::Bun => format!("{stem}_regression_{short}.test.ts"),
        Runtime::Node => {
            let suffix = if matches!(ext, "ts" | "mts" | "cts") {
                "mts"
            } else {
                "mjs"
            };
            format!("{stem}_regression_{short}.test.{suffix}")
        }
        Runtime::Python => format!("{parent}test_{name}_regression_{short}.py"),
        Runtime::Go => format!("{stem}_regression_{short}_test.go"),
        Runtime::Rust => {
            let crate_dir = package
                .and_then(|p| Path::new(p).parent())
                .and_then(|p| p.to_str())
                .unwrap_or("");
            if crate_dir.is_empty() {
                format!("tests/symbiote_regression_{short}.rs")
            } else {
                format!("{crate_dir}/tests/symbiote_regression_{short}.rs")
            }
        }
        Runtime::Zig => format!("{stem}_regression_{short}_test.zig"),
        Runtime::Custom => return None,
    })
}

pub(crate) fn regression_contents(runtime: Runtime, hash: &str, probe: &str) -> String {
    if runtime == Runtime::Go && hash.len() >= 12 {
        return probe.replace("TestSymbiote", &format!("TestSymbiote_{}", &hash[..12]));
    }
    probe.to_owned()
}

impl Snapshot {
    pub fn changes(&self, plan: &Plan, candidate: &symbiote_core::Candidate) -> Option<Vec<Patch>> {
        let mut files = self.patched(plan, &candidate.edit)?;
        if plan.retain_regression
            && probe_isolates_suite(plan.recipe.runtime, &candidate.proof.claim.probe)
            && let Some(path) = regression_name(
                plan.recipe.runtime,
                &plan.target,
                &candidate.proof.claim.probe,
                plan.recipe.package.as_deref(),
            )
        {
            let probe = &candidate.proof.claim.probe;
            if self.dir.path().join(&path).try_exists().ok()? {
                return None;
            }
            let hash = crate::journal::fingerprint(&plan.target, probe);
            files.push(Patch {
                path,
                mode: "100644".into(),
                contents: regression_contents(plan.recipe.runtime, &hash, probe),
            });
        }
        Some(files)
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn patched(&self, plan: &Plan, edit: &Edit) -> Option<Vec<Patch>> {
        self.try_patched(plan, edit).ok()
    }

    pub fn try_patched(&self, plan: &Plan, edit: &Edit) -> Result<Vec<Patch>, String> {
        fn replace(path: &str, source: &str, before: &str, after: &str) -> Result<String, String> {
            if before.trim().is_empty() {
                return Err(format!("empty before substring for {path}"));
            }
            if before == after {
                return Err(format!("before and after are identical for {path}"));
            }
            if before.len().max(after.len()) > EDIT_BYTES_MAX || after.contains('\0') {
                return Err(format!(
                    "edit exceeds size limit or contains NUL for {path}"
                ));
            }
            let out = if let Some(first) = source.find(before) {
                if source.rfind(before) != Some(first) {
                    return Err(format!("before substring matched multiple times in {path}"));
                }
                source.replacen(before, after, 1)
            } else {
                let src_lines: Vec<&str> = source.split_inclusive('\n').collect();
                let before_lines: Vec<&str> = before.lines().collect();
                if before_lines.is_empty() || before_lines.len() > src_lines.len() {
                    return Err(format!("before substring not found in {path}"));
                }
                let mut matched_idx: Option<usize> = None;
                for start in 0..=src_lines.len() - before_lines.len() {
                    let ok = before_lines
                        .iter()
                        .enumerate()
                        .all(|(k, b)| src_lines[start + k].trim() == b.trim());
                    if ok {
                        if matched_idx.is_some() {
                            return Err(format!(
                                "before substring matched multiple times in {path}"
                            ));
                        }
                        matched_idx = Some(start);
                    }
                }
                let Some(start) = matched_idx else {
                    return Err(format!("before substring not found in {path}"));
                };
                let byte_start: usize = src_lines[..start].iter().map(|s| s.len()).sum();
                let byte_len: usize = src_lines[start..start + before_lines.len()]
                    .iter()
                    .map(|s| s.len())
                    .sum();
                let matched_slice = &source[byte_start..byte_start + byte_len];
                let trailing_nl = matched_slice.ends_with('\n') && !after.ends_with('\n');
                let mut rebuilt =
                    String::with_capacity(source.len() + after.len() + usize::from(trailing_nl));
                rebuilt.push_str(&source[..byte_start]);
                rebuilt.push_str(after);
                if trailing_nl {
                    rebuilt.push('\n');
                }
                rebuilt.push_str(&source[byte_start + byte_len..]);
                rebuilt
            };
            if out.trim().is_empty() || out.len() > SOURCE_BYTES_MAX {
                return Err(format!("resulting source empty or oversized for {path}"));
            }
            Ok(out)
        }
        if edit.companions.len() > self.companions.len() {
            return Err("too many companion edits".into());
        }
        let mut originals: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        let mut files: Vec<Patch> = Vec::new();
        if !edit.before.is_empty() || !edit.after.is_empty() {
            originals.insert(plan.target.clone(), self.source.clone());
            files.push(Patch {
                path: plan.target.clone(),
                mode: plan.mode.clone(),
                contents: replace(&plan.target, &self.source, &edit.before, &edit.after)?,
            });
        }
        let mut seen = BTreeSet::new();
        for change in &edit.companions {
            if !seen.insert(change.slot) {
                return Err(format!("duplicate companion slot {}", change.slot));
            }
            let i = change
                .slot
                .checked_sub(1)
                .ok_or_else(|| "companion slot must be >= 1".to_owned())?;
            let companion = self
                .companions
                .get(i)
                .ok_or_else(|| format!("invalid companion slot {}", change.slot))?;
            let original = plan
                .companions
                .get(i)
                .ok_or_else(|| format!("invalid companion slot {}", change.slot))?;
            if companion.path != original.path {
                return Err(format!("mismatched companion slot {}", change.slot));
            }
            originals.insert(original.path.clone(), companion.source.clone());
            files.push(Patch {
                path: original.path.clone(),
                mode: original.mode.clone(),
                contents: replace(
                    &original.path,
                    &companion.source,
                    &change.before,
                    &change.after,
                )?,
            });
        }
        for change in &edit.files {
            let path = plan
                .context
                .get(change.catalog_slot)
                .ok_or_else(|| format!("catalog_slot {} out of range", change.catalog_slot))?;
            let (mode, additive_only) = if let Some(m) = plan.editable.get(path) {
                (m, false)
            } else if let Some(m) = plan.hardening.get(path) {
                (m, true)
            } else {
                return Err(format!(
                    "catalog_slot {} ({path}) is not editable or hardening",
                    change.catalog_slot
                ));
            };
            if additive_only && !symbiote_core::is_strictly_additive(&change.before, &change.after)
            {
                return Err(format!(
                    "hardening edit in {path} must be strictly additive"
                ));
            }
            if let Some(existing) = files.iter_mut().find(|f| f.path == *path) {
                let updated = replace(path, &existing.contents, &change.before, &change.after)?;
                if additive_only
                    && originals
                        .get(path)
                        .is_none_or(|orig| !symbiote_core::is_strictly_additive(orig, &updated))
                {
                    return Err(format!(
                        "hardening edit in {path} must be strictly additive"
                    ));
                }
                existing.contents = updated;
            } else {
                let raw = fs::read_to_string(self.dir.path().join(path))
                    .map_err(|_| format!("unreadable catalog file {path}"))?;
                if raw.contains('\0') || raw.len() > SOURCE_BYTES_MAX {
                    return Err(format!("catalog file {path} binary or oversized"));
                }
                let updated = replace(path, &raw, &change.before, &change.after)?;
                if additive_only && !symbiote_core::is_strictly_additive(&raw, &updated) {
                    return Err(format!(
                        "hardening edit in {path} must be strictly additive"
                    ));
                }
                originals.insert(path.clone(), raw);
                files.push(Patch {
                    path: path.clone(),
                    mode: mode.clone(),
                    contents: updated,
                });
            }
        }
        for change in &edit.additional {
            let path = if change.slot == 0 {
                &plan.target
            } else {
                &plan
                    .companions
                    .get(change.slot - 1)
                    .ok_or_else(|| format!("invalid additional slot {}", change.slot))?
                    .path
            };
            let file = files
                .iter_mut()
                .find(|f| f.path == *path)
                .ok_or_else(|| format!("additional edit targets untouched file {path}"))?;
            file.contents = replace(path, &file.contents, &change.before, &change.after)?;
        }
        if files.is_empty() {
            return Err("edit changed no files".into());
        }
        if files.len() > plan.max_files {
            return Err(format!(
                "edit touches {} files, exceeding max_files {}",
                files.len(),
                plan.max_files
            ));
        }
        if !files.iter().any(|f| plan.editable.contains_key(&f.path)) {
            return Err("edit must modify at least one eligible production file".into());
        }
        if files.iter().any(|f| {
            originals
                .get(&f.path)
                .is_none_or(|orig| orig == &f.contents)
        }) {
            return Err("edit produced no net change".into());
        }
        let mut hardening_touched = 0usize;
        for file in &files {
            let Some(orig) = originals.get(&file.path) else {
                continue;
            };
            let orig_nonempty = orig.lines().filter(|l| !l.trim().is_empty()).count();
            let new_nonempty = file
                .contents
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count();
            if plan.hardening.contains_key(&file.path) {
                hardening_touched += 1;
                if hardening_touched > HARDENING_FILES_MAX {
                    return Err(format!(
                        "edit touches more than {HARDENING_FILES_MAX} hardening files"
                    ));
                }
                let added_lines = new_nonempty.saturating_sub(orig_nonempty);
                let added_bytes = file.contents.len().saturating_sub(orig.len());
                if added_lines > HARDENING_ADDED_LINES_MAX
                    || added_bytes > HARDENING_ADDED_BYTES_MAX
                {
                    return Err(format!(
                        "hardening edit in {} exceeds scope limit (max {HARDENING_ADDED_LINES_MAX} added lines / {HARDENING_ADDED_BYTES_MAX} bytes)",
                        file.path
                    ));
                }
                let skip_tokens = [
                    "test.skip(",
                    "it.skip(",
                    "describe.skip(",
                    "test.only(",
                    "it.only(",
                    "describe.only(",
                    "#[ignore]",
                    "@pytest.mark.skip",
                    "t.Skip(",
                ];
                if skip_tokens
                    .iter()
                    .any(|tok| file.contents.matches(tok).count() > orig.matches(tok).count())
                {
                    return Err(format!(
                        "hardening edit in {} must not skip or filter tests",
                        file.path
                    ));
                }
            } else if orig_nonempty.saturating_sub(new_nonempty) > PROD_NET_DELETED_LINES_MAX {
                return Err(format!(
                    "edit deletes too many lines in {} (max {PROD_NET_DELETED_LINES_MAX} net deleted lines); fix the root cause without removing features",
                    file.path
                ));
            }
        }
        Ok(files)
    }
}

fn test_stem(runtime: Runtime, path: &str) -> Option<String> {
    let (base, _) = path.rsplit_once('.')?;
    match runtime {
        Runtime::Bun | Runtime::Node => base
            .strip_suffix(".test")
            .or_else(|| base.strip_suffix(".spec"))
            .map(str::to_owned),
        Runtime::Python => {
            if let Some(s) = base.strip_suffix("_test") {
                return Some(s.to_owned());
            }
            let (dir, name) = base.rsplit_once('/').map_or(("", base), |(d, n)| (d, n));
            let clean = name.strip_prefix("test_")?;
            if dir.is_empty() || dir == "tests" {
                Some(clean.to_owned())
            } else {
                Some(format!("{dir}/{clean}"))
            }
        }
        Runtime::Go | Runtime::Zig => base.strip_suffix("_test").map(str::to_owned),
        Runtime::Rust => Some(base.rsplit('/').next().unwrap_or(base).to_owned()),
        Runtime::Custom => None,
    }
}

fn matches_source_stem(source_path: &str, stem: &str) -> bool {
    let Some((src_stem, _)) = source_path.rsplit_once('.') else {
        return false;
    };
    src_stem == stem
        || (!stem.contains('/') && src_stem.rsplit('/').next().is_some_and(|name| name == stem))
}

fn safe_path(path: &str) -> bool {
    if path.eq_ignore_ascii_case(RUNNER) || path.chars().any(|c| c.is_control() || c == '\\') {
        return false;
    }
    Path::new(path).components().all(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        !matches!(name.as_str(), ".git" | "node_modules")
    })
}

fn secret_path(path: &str) -> bool {
    Path::new(path).components().any(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        matches!(
            name.as_str(),
            ".ssh" | ".netrc" | ".npmrc" | "id_rsa" | "id_ed25519" | "credentials.json"
        ) || name.starts_with(".env")
            || [".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|s| name.ends_with(s))
    })
}

fn entry(line: &[u8]) -> Result<Option<File>> {
    let (meta, path) = std::str::from_utf8(line)?
        .split_once('\t')
        .context("invalid tree")?;
    let mut fields = meta.split_whitespace();
    let mode = fields.next().context("missing mode")?;
    ensure!(
        matches!(mode, "100644" | "100755") && fields.next() == Some("blob"),
        "unsupported Git entry {path:?} (link or submodule)"
    );
    ensure!(
        safe_path(path),
        "snapshot refused a reserved or invalid path {path:?}"
    );
    if secret_path(path) {
        return Ok(None);
    }
    Ok(Some(File {
        mode: mode.to_owned(),
        oid: fields.next().context("missing blob")?.to_owned(),
        bytes: fields.next().context("missing size")?.parse()?,
        path: path.to_owned(),
    }))
}

fn source(file: &File) -> bool {
    let path = file.path.as_str();
    let ignored = [
        "test",
        "tests",
        "__tests__",
        "__fixtures__",
        "dist",
        "build",
        "vendor",
        "coverage",
        "fixtures",
        "generated",
        "target",
        "zig-out",
        "venv",
        "__pycache__",
    ];
    (1..=SOURCE_BYTES_MAX).contains(&file.bytes)
        && !path
            .split('/')
            .any(|p| p.starts_with('.') || ignored.contains(&p))
        && ![
            ".test.",
            ".spec.",
            ".config.",
            ".e2e.",
            ".min.",
            ".d.ts",
            ".generated.",
        ]
        .iter()
        .any(|s| path.contains(s))
        && path.contains('.')
}

pub struct Inventory {
    pub(crate) guidance: Guidance,
    pub(crate) is_harness: bool,
    pub base: Base,
    pub choices: Vec<Choice>,
    pub bytes: usize,
    package: serde_json::Value,
    config: Config,
    files: Vec<File>,
}

impl Plan {
    pub fn key(&self) -> String {
        format!("{}:{:?}", self.base.head, self.recipe.runtime)
    }
}

impl Repo {
    pub fn discover(&self, selected: Option<Runtime>) -> Result<Inventory> {
        let base = self.base()?;
        self.discover_base(base, selected)
    }

    pub fn discover_base(&self, base: Base, selected: Option<Runtime>) -> Result<Inventory> {
        let tree = self.bytes(&["ls-tree", "-rlz", &base.head], vec![], TREE_BYTES_MAX)?;
        let files = tree
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|line| entry(line).transpose())
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            files.len() <= FILES_MAX,
            "snapshot exceeds {FILES_MAX} files"
        );
        let bytes = files
            .iter()
            .try_fold(0usize, |n, f| n.checked_add(f.bytes))
            .context("snapshot overflow")?;
        ensure!(
            bytes <= SNAPSHOT_BYTES_MAX,
            "snapshot exceeds {SNAPSHOT_BYTES_MAX} bytes"
        );
        let has = |path| files.iter().any(|f| f.path == path);
        let manifest = |file: &str| {
            self.bytes(
                &["show", &format!("{}:{file}", base.head)],
                vec![],
                MANIFEST_BYTES_MAX,
            )
        };
        let is_harness = has("crates/engine/Cargo.toml")
            && has("crates/providers/Cargo.toml")
            && has("Cargo.toml")
            && String::from_utf8_lossy(&manifest("Cargo.toml")?).contains("symbiote-engine");
        let config: Config = if has(".symbiote.json") {
            serde_json::from_slice(&manifest(".symbiote.json")?)
                .context("invalid .symbiote.json")?
        } else {
            Config::default()
        };
        config.validate()?;
        ensure!(
            selected.is_none() || config.runtime.is_none() || selected == config.runtime,
            "--runtime conflicts with .symbiote.json"
        );
        let package: serde_json::Value = if has("package.json") {
            serde_json::from_slice(&manifest("package.json")?).context("invalid package.json")?
        } else {
            serde_json::Value::Null
        };
        let guidance = self.guidance(config.guidance.as_ref())?;
        let choices = choices(
            &files,
            &config,
            &package,
            selected.or(config.runtime),
            &guidance,
        )?;
        Ok(Inventory {
            is_harness,
            base,
            choices,
            bytes,
            files,
            config,
            guidance,
            package,
        })
    }

    pub fn plan(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        previous: &str,
        position: usize,
    ) -> Result<Plan> {
        let now = crate::now_ms()?;
        self.plan_with_hunters(inventory, runtime, previous, position, &[], &[], now)
    }

    pub fn plan_at(
        &self,
        commit: &str,
        target: &str,
        lens: symbiote_core::Lens,
        model: &str,
        runtime: Option<Runtime>,
    ) -> Result<Plan> {
        ensure!(
            !commit.is_empty()
                && commit.len() <= 64
                && commit.bytes().all(|b| b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'.' | b'/' | b'^' | b'~')),
            "invalid commit reference"
        );
        let head = self
            .git(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])
            .context("unknown replay commit")?;
        let mut inv = self.discover_base(
            Base {
                branch: "replay".into(),
                head,
            },
            runtime,
        )?;
        let selected = runtime
            .or_else(|| inv.choices.first().map(|c| c.runtime))
            .context("select a runtime with --runtime")?;
        inv.guidance.learning = false;
        self.plan_for_target(
            inv,
            selected,
            target,
            Some(lens),
            (!model.is_empty()).then_some(model),
        )
    }

    pub(crate) fn catalog_at(&self, base: Base, runtime: Runtime) -> Result<Vec<String>> {
        let inv = self.discover_base(base, Some(runtime))?;
        Ok(context_paths(
            &inv.files,
            &inv.guidance,
            &inv.config,
            runtime,
        ))
    }

    pub fn plan_for_target(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        target: &str,
        lens: Option<symbiote_core::Lens>,
        model: Option<&str>,
    ) -> Result<Plan> {
        let now = crate::now_ms()?;
        self.plan_inner(
            inventory,
            runtime,
            "",
            0,
            &[],
            &[],
            now,
            Some((target, lens, model)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn plan_with_hunters(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        previous: &str,
        position: usize,
        hunters_break: &[&str],
        hunters_guards: &[&str],
        now_ms: u64,
    ) -> Result<Plan> {
        self.plan_inner(
            inventory,
            runtime,
            previous,
            position,
            hunters_break,
            hunters_guards,
            now_ms,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_inner(
        &self,
        inventory: Inventory,
        runtime: Runtime,
        previous: &str,
        position: usize,
        hunters_break: &[&str],
        hunters_guards: &[&str],
        now_ms: u64,
        forced: Option<(&str, Option<symbiote_core::Lens>, Option<&str>)>,
    ) -> Result<Plan> {
        ensure!(
            inventory.choices.iter().any(|c| c.runtime == runtime),
            "runtime outside discovered choices"
        );
        let Inventory {
            base,
            bytes,
            files,
            config,
            guidance,
            package,
            ..
        } = inventory;
        let mut targets: Vec<_> = files
            .iter()
            .filter(|f| source(f) && config.accepts(runtime, &f.path) && guidance.selected(&f.path))
            .collect();
        ensure!(!targets.is_empty(), "no eligible sources at HEAD");
        let recent = self.git(&[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "--name-only",
            "-z",
            &base.head,
        ])?;
        let state = self.state()?;
        let history = self.history(&guidance)?;
        let current = format!("{}:{runtime:?}", base.head);
        let mut changed: BTreeSet<String> = state.changes.iter().cloned().collect();
        let mut changed_break: BTreeSet<String> = state.changes_break.iter().cloned().collect();
        let mut external_range: Option<String> = None;
        let mut removed_checks: Option<Vec<String>> = None;
        if current != previous {
            if let Some((head, _)) = previous
                .split_once(':')
                .filter(|(h, _)| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                if let Ok(revs) = self.git(&[
                    "rev-list",
                    "--max-count=64",
                    &format!("{head}..{}", base.head),
                ]) {
                    let external: Vec<&str> = revs
                        .lines()
                        .filter(|sha| !sha.is_empty() && !history.our_commits.contains(*sha))
                        .collect();
                    if !external.is_empty() {
                        external_range = Some(format!("{head}..{}", base.head));
                        let mut removed = Vec::new();
                        for sha in &external {
                            if let Ok(diff) = self.git(&[
                                "diff-tree",
                                "--root",
                                "--no-commit-id",
                                "-r",
                                "--no-renames",
                                "--name-only",
                                "-z",
                                sha,
                            ]) {
                                for p in diff.split_terminator('\0') {
                                    changed.insert(p.to_owned());
                                    changed_break.insert(p.to_owned());
                                }
                            }
                            if let Ok(numstat) = self.git(&[
                                "diff-tree",
                                "--root",
                                "--no-commit-id",
                                "-r",
                                "--no-renames",
                                "--numstat",
                                sha,
                            ]) {
                                for line in numstat.lines() {
                                    let mut parts = line.splitn(3, '\t');
                                    let _added = parts.next();
                                    let deleted = parts
                                        .next()
                                        .and_then(|s| s.parse::<usize>().ok())
                                        .unwrap_or(0);
                                    if let Some(p) = parts.next()
                                        && deleted > 0
                                        && (config.is_test(runtime, p)
                                            || guidance.is_hardening(p)
                                            || p.ends_with(".tla"))
                                        && !removed.iter().any(|r| r == p)
                                        && removed.len() < crate::state::REMOVED_CHECKS_MAX
                                    {
                                        removed.push(p.to_owned());
                                    }
                                }
                            }
                        }
                        removed_checks = Some(removed);
                    }
                } else if let Ok(range) = self.git(&["diff", "--name-only", "-z", head, &base.head])
                {
                    external_range = Some(format!("{head}..{}", base.head));
                    for p in range.split_terminator('\0') {
                        changed.insert(p.to_owned());
                        changed_break.insert(p.to_owned());
                    }
                }
            } else if !history.our_commits.contains(&base.head) {
                for p in recent.split_terminator('\0') {
                    changed.insert(p.to_owned());
                }
            }
        }
        let advice_for = |p: &str| {
            guidance.explain(
                p,
                history.signals.get(p).cloned().unwrap_or_default(),
                changed.contains(p) || changed_break.contains(p),
            )
        };
        let index: std::collections::BTreeMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (&f.path, i))
            .collect();

        let interrupted = state
            .recent
            .iter()
            .filter(|r| {
                r.outcome == symbiote_core::Outcome::Interrupted
                    && r.ticket.base == base
                    && (state.changes.contains(&r.ticket.target)
                        || state.changes_break.contains(&r.ticket.target))
            })
            .map(|r| r.ticket.target.as_str())
            .collect::<BTreeSet<_>>();
        let changes = targets
            .iter()
            .filter(|f| changed.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        let changes_break = targets
            .iter()
            .filter(|f| changed_break.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        let reset_visits = state.revision != current
            || targets
                .iter()
                .all(|f| state.visited.contains(&index[&f.path]));
        targets.sort_by_cached_key(|file| {
            let advice = advice_for(&file.path);
            (
                !interrupted.contains(file.path.as_str()),
                guidance.learning && !reset_visits && state.visited.contains(&index[&file.path]),
                !advice.changed,
                std::cmp::Reverse(advice.priority),
                advice.signal.visits,
                !file.path.starts_with("src/"),
            )
        });
        let (cursor, lens, hunter_model) = if let Some((target_path, flens, fmodel)) = forced {
            let pos = targets
                .iter()
                .position(|f| f.path == target_path)
                .context("target not eligible at revision")?;
            let chosen_lens = flens.unwrap_or(if changed.contains(target_path) {
                symbiote_core::Lens::Guards
            } else {
                symbiote_core::Lens::Break
            });
            (
                pos,
                chosen_lens,
                fmodel
                    .map(str::to_owned)
                    .or_else(|| hunters_break.first().map(|s| (*s).to_owned())),
            )
        } else if !guidance.learning {
            (
                if current == previous {
                    position % targets.len()
                } else {
                    0
                },
                symbiote_core::Lens::Break,
                hunters_break.first().map(|s| (*s).to_owned()),
            )
        } else {
            let mut recent_churn = std::collections::BTreeMap::<String, u32>::new();
            if let Ok(log) = self.git(&[
                "log",
                "--no-merges",
                "-n",
                "64",
                "--format=",
                "--name-only",
                &base.head,
            ]) {
                for line in log.lines() {
                    let p = line.trim();
                    if !p.is_empty() {
                        *recent_churn.entry(p.to_owned()).or_default() += 1;
                    }
                }
            }
            let mut cochange_buggy = std::collections::BTreeMap::<&str, u32>::new();
            for group in &history.groups {
                let buggy = group.iter().any(|p| {
                    history
                        .signals
                        .get(p)
                        .is_some_and(|s| s.prior_fixes > 0 || s.landed > 0 || s.regressions > 0)
                });
                if buggy {
                    for p in group {
                        *cochange_buggy.entry(p.as_str()).or_default() += 1;
                    }
                }
            }
            let sibling_match = |path: &str| -> bool {
                state.sibling_seeds.iter().any(|seed| {
                    seed.source_target != path
                        && (Path::new(path).parent() == Path::new(&seed.source_target).parent()
                            || guidance.related(path, &seed.source_target)
                            || history.groups.iter().any(|g| {
                                g.iter().any(|x| x == path)
                                    && g.iter().any(|x| x == &seed.source_target)
                            }))
                })
            };
            let mut bandit_runs = history.runs.clone();
            for job in &state.jobs {
                if !job.ticket.target.is_empty() {
                    bandit_runs.push(symbiote_core::BanditRun {
                        target: job.ticket.target.clone(),
                        lens: job.lens.unwrap_or(symbiote_core::Lens::Break),
                        model: job.model.clone().unwrap_or_default(),
                        confirmed: false,
                        usd: 0.0,
                        ended_ms: None,
                        in_flight: true,
                        epoch: symbiote_core::HARNESS_EPOCH,
                    });
                }
            }
            let mut active_targets: BTreeSet<String> =
                state.jobs.iter().map(|j| j.ticket.target.clone()).collect();
            for p in self.pending_delivery_paths(&state) {
                active_targets.insert(p);
            }
            let mut bandit_targets: Vec<symbiote_core::BanditTarget> = targets
                .iter()
                .filter(|f| !active_targets.contains(f.path.as_str()))
                .map(|f| {
                    let adv = advice_for(&f.path);
                    let churn_boost =
                        f64::from(recent_churn.get(&f.path).copied().unwrap_or(0).min(6)) * 0.15;
                    let cochange_boost = f64::from(
                        cochange_buggy
                            .get(f.path.as_str())
                            .copied()
                            .unwrap_or(0)
                            .min(4),
                    ) * 0.25;
                    let sibling_boost = if sibling_match(&f.path) { 1.5 } else { 0.0 };
                    let weight = (guidance.area_weight(&f.path)
                        + churn_boost
                        + cochange_boost
                        + sibling_boost
                        + f64::from(adv.signal.prior_fixes.min(8)) * 0.25
                        + f64::from(adv.signal.regressions.min(4)) * 6.0
                        + f64::from(adv.signal.useful.min(4)) * 0.5
                        - f64::from(adv.signal.false_positives.min(4)) * 0.5)
                        .max(0.25);
                    symbiote_core::BanditTarget {
                        target: f.path.clone(),
                        weight,
                        changed: changed.contains(f.path.as_str()),
                        changed_break: changed_break.contains(f.path.as_str()),
                        interrupted: interrupted.contains(f.path.as_str()),
                    }
                })
                .collect();
            if bandit_targets.is_empty() {
                bandit_targets = targets
                    .iter()
                    .map(|f| symbiote_core::BanditTarget {
                        target: f.path.clone(),
                        weight: guidance.area_weight(&f.path),
                        changed: changed.contains(f.path.as_str()),
                        changed_break: changed_break.contains(f.path.as_str()),
                        interrupted: interrupted.contains(f.path.as_str()),
                    })
                    .collect();
            }
            if let Some(choice) = symbiote_core::pick_ucb_epoch(
                &bandit_targets,
                &bandit_runs,
                hunters_break,
                hunters_guards,
                now_ms,
                symbiote_core::HARNESS_EPOCH,
            ) && let Some(pos) = targets.iter().position(|f| f.path == choice.target)
            {
                let model = (!choice.model.is_empty()).then_some(choice.model);
                (pos, choice.lens, model)
            } else {
                (
                    0,
                    symbiote_core::Lens::Break,
                    hunters_break.first().map(|s| (*s).to_owned()),
                )
            }
        };
        let primary = &targets[cursor].path;
        let mut advice = advice_for(primary);
        for trace in history.landed.iter().filter(|t| t.run.target == *primary) {
            if let Some(rule) = trace.rule_id()
                && !advice.prior_rules.contains(rule)
            {
                advice.prior_rules.push(rule.clone());
                if advice.prior_rules.len() == 8 {
                    break;
                }
            }
        }
        let mut related = std::collections::BTreeMap::<&str, usize>::new();
        for group in history.groups.iter().filter(|g| g.contains(primary)) {
            for p in group {
                *related.entry(p).or_default() += 1;
            }
        }
        let mut peers = Vec::new();
        let same_area = |file: &File| Path::new(&file.path).parent() == Path::new(primary).parent();

        let area_peers = guidance.area_peers(primary);
        let primary_text = self
            .bytes(
                &["cat-file", "blob", &format!("{}:{primary}", base.head)],
                vec![],
                SOURCE_BYTES_MAX,
            )
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
        if let Some(seed) = state.sibling_seeds.iter().rev().find(|seed| {
            seed.source_target != *primary
                && (Path::new(primary).parent() == Path::new(&seed.source_target).parent()
                    || guidance.related(primary, &seed.source_target)
                    || related.contains_key(seed.source_target.as_str())
                    || primary_text.as_deref().is_some_and(|txt| {
                        seed.symbols
                            .iter()
                            .filter(|sym| txt.contains(sym.as_str()))
                            .count()
                            >= 2
                    }))
        }) {
            advice.sibling_seed = Some(seed.clone());
        }
        let imported: BTreeSet<String> = if guidance.max_files > 1 {
            let candidates: BTreeSet<&str> = targets.iter().map(|f| f.path.as_str()).collect();
            primary_text
                .as_deref()
                .map(|text| {
                    local_imports(primary, text, &candidates)
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        if guidance.max_files > 1 {
            for file in &targets {
                if file.path == *primary {
                    continue;
                }
                let explicit = guidance.related(primary, &file.path)
                    || area_peers.contains(&file.path.as_str());
                let count = related.get(file.path.as_str()).copied().unwrap_or_default();
                let is_imported = imported.contains(&file.path);
                let rank = if explicit {
                    0u8
                } else if count > 0 {
                    1u8
                } else if is_imported {
                    2u8
                } else if same_area(file)
                    && advice.changed
                    && (changed.contains(file.path.as_str())
                        || changed_break.contains(file.path.as_str()))
                {
                    3u8
                } else {
                    continue;
                };
                peers.push((rank, std::cmp::Reverse(count), *file));
            }
        }
        peers.sort_by_key(|(rank, count, _)| (*rank, *count));
        let companions = peers
            .into_iter()
            .take(guidance.max_files - 1)
            .map(|(_, _, f)| Source {
                path: f.path.clone(),
                mode: f.mode.clone(),
            })
            .collect();
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        let recipe = config.recipe(runtime, &targets[cursor].path, &package, &paths)?;
        let guards = self.guards(&history, primary, runtime, &base)?;
        self.populate_episodic(&history, &state, &base, primary, lens, &guards, &mut advice);
        let change_diff = if advice.changed {
            let diff_text = if let Some(range) = &external_range {
                self.git(&["diff", "--no-color", "-U3", range, "--", primary])
                    .ok()
            } else {
                self.git(&[
                    "show",
                    "--no-color",
                    "--format=",
                    "-U3",
                    &base.head,
                    "--",
                    primary,
                ])
                .ok()
            };
            diff_text.and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let mut len = CHANGE_DIFF_BYTES_MAX.min(trimmed.len());
                while !trimmed.is_char_boundary(len) {
                    len -= 1;
                }
                Some(trimmed[..len].to_owned())
            })
        } else {
            None
        };
        let area_focus = guidance.area_focus(primary);
        let editable: std::collections::BTreeMap<String, String> = targets
            .iter()
            .map(|f| (f.path.clone(), f.mode.clone()))
            .collect();
        let hardening: std::collections::BTreeMap<String, String> = files
            .iter()
            .filter(|f| {
                f.bytes <= SOURCE_BYTES_MAX
                    && !f.path.split('/').any(|p| p.starts_with('.'))
                    && !editable.contains_key(&f.path)
                    && (guidance.is_hardening(&f.path)
                        || (!guidance.hardening_paths.is_empty()
                            && config.is_test(runtime, &f.path)
                            && guidance.readable(&f.path)))
            })
            .map(|f| (f.path.clone(), f.mode.clone()))
            .collect();
        let mutation_verify = guidance.mutation_verify.clone();
        let max_files = guidance.max_files;
        let context = context_paths(&files, &guidance, &config, runtime);
        Ok(Plan {
            visit: index[primary],
            reset_visits,
            changes,
            changes_break,
            removed_checks,
            change_diff,
            area_focus,
            retain_regression: guidance.retain_regression && runtime != Runtime::Custom,
            editable,
            hardening,
            mutation_verify,
            max_files,
            context,
            blocked: history.blocked,
            proposals_only: guidance.proposals_only,
            guards,
            advice,
            companions,
            base,
            cursor,
            bytes,
            targets: targets.len(),
            recipe,
            target: targets[cursor].path.clone(),
            lens,
            hunter_model,
            mode: targets[cursor].mode.clone(),

            files,
        })
    }

    pub(crate) fn pending_delivery_paths(&self, state: &crate::State) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for job in state.delivery.iter().chain(&state.queue) {
            if let Ok(Some(trace)) = self.trace(job.id) {
                if !trace.run.target.is_empty() {
                    out.insert(trace.run.target);
                }
                for path in trace.changed {
                    out.insert(path);
                }
            }
        }
        out
    }

    pub(crate) fn for_test(&self, plan: &Plan, path: &str) -> Result<Option<Plan>> {
        let runtime = plan.recipe.runtime;
        let inventory = self.discover(Some(runtime))?;
        ensure!(
            inventory.base == plan.base && plan.context.iter().any(|p| p == path),
            "changed test scope"
        );
        let stem = test_stem(runtime, path);
        let owners = inventory
            .path_scope(runtime)
            .into_iter()
            .filter(|(p, scope)| {
                *scope == "eligible"
                    && (inventory.guidance.related(path, p)
                        || stem.as_deref().is_some_and(|s| matches_source_stem(p, s)))
            })
            .map(|(p, _)| p.to_owned())
            .collect::<Vec<_>>();
        let [owner] = owners.as_slice() else {
            return Ok(None);
        };
        let mut focused = self.plan_for_target(inventory, runtime, owner, None, None)?;
        focused.retain_regression = false;
        Ok(Some(focused))
    }

    pub fn snapshot(&self, plan: &Plan) -> Result<Snapshot> {
        let dir = tempdir()?;
        let input: String = plan.files.iter().map(|f| format!("{}\n", f.oid)).collect();
        let data = self.bytes(
            &["cat-file", "--batch"],
            input.into_bytes(),
            SNAPSHOT_BYTES_MAX + TREE_BYTES_MAX,
        )?;
        let mut data = data.as_slice();
        for file in &plan.files {
            let mut line = String::new();
            data.read_line(&mut line)?;
            ensure!(
                line == format!("{} blob {}\n", file.oid, file.bytes),
                "unexpected blob"
            );
            let body = data.get(..file.bytes).context("incomplete blob")?;
            let path = dir.path().join(&file.path);
            fs::create_dir_all(path.parent().context("missing parent")?)?;
            let mut out = fs::File::create_new(&path).context("snapshot path collision")?;
            std::io::Write::write_all(&mut out, body)?;
            #[cfg(unix)]
            if file.mode == "100755" {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
            ensure!(
                data.get(file.bytes) == Some(&b'\n'),
                "missing blob delimiter"
            );
            data = &data[file.bytes + 1..];
        }
        let source = fs::read_to_string(dir.path().join(&plan.target))?;
        ensure!(!source.contains('\0'), "binary source");
        let probe_path = plan.recipe.probe_path.clone();
        ensure!(
            !dir.path().join(&probe_path).exists(),
            "probe path already exists"
        );
        let (neighbor_path, neighbor) = neighbor_candidates(&plan.target)
            .into_iter()
            .find_map(|name| {
                let mut text = String::new();
                let file = fs::File::open(dir.path().join(&name)).ok()?;
                file.take(SOURCE_BYTES_MAX as u64)
                    .read_to_string(&mut text)
                    .ok()?;
                Some((Some(name), Some(text)))
            })
            .unwrap_or((None, None));
        let mut repo_docs = Vec::new();
        let mut docs_used = 0usize;
        for doc_name in ["AGENTS.md", "TIGER_STYLE.md", "CLAUDE.md"] {
            if docs_used >= REPO_DOCS_BYTES_MAX || !plan.context.iter().any(|p| p == doc_name) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(dir.path().join(doc_name)) else {
                continue;
            };
            if raw.contains('\0') || raw.trim().is_empty() {
                continue;
            }
            let budget = REPO_DOCS_BYTES_MAX - docs_used;
            let mut take = raw.len().min(budget);
            while take > 0 && !raw.is_char_boundary(take) {
                take -= 1;
            }
            if take > 0 {
                docs_used += take;
                repo_docs.push((doc_name.to_owned(), raw[..take].to_owned()));
            }
        }
        let package = plan.recipe.package.as_ref().and_then(|path| {
            let mut input = String::new();
            fs::File::open(dir.path().join(path))
                .ok()?
                .take(8192)
                .read_to_string(&mut input)
                .ok()?;
            input.lines().map(str::trim).find_map(|line| {
                let (k, v) = line.split_once('=')?;
                (k.trim() == "name").then(|| v.trim().trim_matches('"').replace('-', "_"))
            })
        });
        let companions = plan
            .companions
            .iter()
            .enumerate()
            .map(|(i, f)| -> Result<Companion> {
                let source = fs::read_to_string(dir.path().join(&f.path))?;
                ensure!(!source.contains('\0'), "binary companion");
                Ok(Companion {
                    slot: i + 1,
                    path: f.path.clone(),
                    source,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Snapshot {
            companions,
            package,
            dir,
            source,
            neighbor,
            neighbor_path,
            repo_docs,
            probe_path,
        })
    }
}

fn choices(
    files: &[File],
    config: &Config,
    package: &serde_json::Value,
    selected: Option<Runtime>,
    guidance: &Guidance,
) -> Result<Vec<Choice>> {
    use Runtime::*;
    let has = |name: &str| files.iter().any(|f| f.path == name);
    let bun = has("bun.lock")
        || has("bun.lockb")
        || has("bunfig.toml")
        || package["packageManager"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun@"))
        || package["scripts"]["test"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun test"));
    let profiles: &[(Runtime, &[&str])] = &[
        (Rust, &["Cargo.toml"]),
        (Go, &["go.mod"]),
        (Zig, &["build.zig", "build.zig.zon"]),
        (
            Python,
            &[
                "pyproject.toml",
                "requirements.txt",
                "setup.py",
                "pytest.ini",
                "uv.lock",
                "setup.cfg",
            ],
        ),
        (
            Bun,
            &["bun.lock", "bun.lockb", "bunfig.toml", "package.json"],
        ),
        (
            Node,
            &[
                "package.json",
                "package-lock.json",
                "tsconfig.json",
                "pnpm-lock.yaml",
                "yarn.lock",
            ],
        ),
        (Custom, &[".symbiote.json"]),
    ];
    let mut found = Vec::new();
    for &(runtime, names) in profiles {
        if let Some(rt) = selected {
            if rt != runtime {
                continue;
            }
        } else if runtime == Custom || runtime == Bun && !bun || runtime == Node && bun {
            continue;
        }
        let manifest = names
            .iter()
            .copied()
            .find(|name| has(name))
            .unwrap_or_default();
        if matches!(runtime, Rust | Go) && manifest.is_empty() {
            continue;
        }
        let sources = files
            .iter()
            .filter(|f| source(f) && config.accepts(runtime, &f.path) && guidance.permits(&f.path))
            .count();
        if sources > 0 {
            found.push(Choice {
                runtime,
                manifest: manifest.to_string(),
                sources,
            });
        }
    }
    if found.iter().any(|c| !c.manifest.is_empty()) {
        found.retain(|c| !c.manifest.is_empty());
    }
    ensure!(
        !found.is_empty(),
        "no eligible source files for a detected runtime, check --runtime or commit .symbiote.json"
    );
    Ok(found)
}

impl Inventory {
    pub fn is_test_path(&self, runtime: Runtime, path: &str) -> bool {
        self.config.is_test(runtime, path)
    }

    pub fn package_for(&self, target: &str) -> Option<&str> {
        let has = |file: &str| self.files.iter().any(|f| f.path == file);
        Path::new(target)
            .ancestors()
            .skip(1)
            .map(|d| d.join("Cargo.toml"))
            .find_map(|p| {
                let s = p.to_str()?;
                has(s).then(|| {
                    self.files
                        .iter()
                        .find(|f| f.path == s)
                        .map(|f| f.path.as_str())
                })?
            })
    }

    pub fn path_scope(&self, runtime: Runtime) -> std::collections::BTreeMap<&str, &'static str> {
        self.files
            .iter()
            .map(|f| {
                let reason = if !self.guidance.selected(&f.path) {
                    "excluded"
                } else if !source(f) {
                    "not_source"
                } else if !self.config.accepts(runtime, &f.path) {
                    "runtime"
                } else {
                    "eligible"
                };
                (f.path.as_str(), reason)
            })
            .collect()
    }
    pub fn selection(&self, state: &crate::State) -> Option<Runtime> {
        self.choices
            .iter()
            .find(|choice| {
                self.choices.len() == 1
                    || state.revision == format!("{}:{:?}", self.base.head, choice.runtime)
            })
            .map(|choice| choice.runtime)
    }
}
