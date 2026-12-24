use super::paths::regression_name;
use super::*;
use crate::acceptance::sha;
use crate::git::private_dir;
use crate::simulator::revert;
use std::fs;
use std::io::{BufRead, Read};
use tempfile::TempDir;

const PACKAGE_PREFIX_BYTES_MAX: u64 = 8192;

pub struct Snapshot {
    pub companions: Vec<Companion>,
    dir: TempDir,
    pub(super) undone: Vec<Patch>,
    pub source: String,
    pub neighbor: Option<String>,
    pub neighbor_path: Option<String>,
    pub repo_docs: Vec<(String, String)>,
    pub package: Option<String>,
    pub probe_path: String,
}

impl Snapshot {
    pub fn changes(&self, plan: &Plan, candidate: &symbiote_core::Candidate) -> Option<Vec<Patch>> {
        let mut files = self.patched(plan, &candidate.edit)?;
        let production_files = files.len();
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
            if !safe_path(&path)
                || files.iter().any(|p| p.path == path)
                || self.dir.path().join(&path).try_exists().ok()?
            {
                return None;
            }
            let hash = crate::journal::fingerprint(&plan.target, probe);
            files.push(Patch {
                path,
                mode: "100644".into(),
                contents: regression_contents(plan.recipe.runtime, &hash, probe),
            });
        }
        assert!(files.len() >= production_files);
        assert!(files.len() <= production_files + usize::from(plan.retain_regression));
        Some(files)
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn twin(&self, plan: &Plan) -> Result<Self> {
        let dir = private_dir(&std::env::temp_dir())?;
        for file in &plan.files {
            let path = dir.path().join(&file.path);
            assert!(path.starts_with(dir.path()));
            fs::create_dir_all(path.parent().context("missing parent")?)?;
            fs::copy(self.path().join(&file.path), path)?;
        }
        assert_ne!(dir.path(), self.path());
        Ok(Self {
            companions: self.companions.clone(),
            dir,
            undone: self.undone.clone(),
            source: self.source.clone(),
            neighbor: self.neighbor.clone(),
            neighbor_path: self.neighbor_path.clone(),
            repo_docs: self.repo_docs.clone(),
            package: self.package.clone(),
            probe_path: self.probe_path.clone(),
        })
    }

    pub fn patched(&self, plan: &Plan, edit: &Edit) -> Option<Vec<Patch>> {
        self.try_patched(plan, edit).ok()
    }
}

impl Repo {
    pub fn snapshot(&self, plan: &Plan) -> Result<Snapshot> {
        let dir = self.checkout(plan)?;
        let undone = self.take_out(plan, dir.path())?;
        let source = target_source(plan, dir.path())?;
        let probe_path = plan.recipe.probe_path.clone();
        ensure!(
            !dir.path().join(&probe_path).exists(),
            "probe path already exists"
        );
        let (neighbor_path, neighbor) = plan
            .recipe
            .runtime
            .neighbor_candidates(&plan.target)
            .into_iter()
            .filter(|name| plan.context.contains(name))
            .find_map(|name| {
                let mut text = String::new();
                let file = fs::File::open(dir.path().join(&name)).ok()?;
                file.take(SOURCE_BYTES_MAX as u64)
                    .read_to_string(&mut text)
                    .ok()?;
                Some((Some(name), Some(text)))
            })
            .unwrap_or((None, None));
        let repo_docs = snapshot_docs(plan, &dir);
        let package = plan.recipe.package.as_ref().and_then(|path| {
            let mut input = String::new();
            fs::File::open(dir.path().join(path))
                .ok()?
                .take(PACKAGE_PREFIX_BYTES_MAX)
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
            .map(|f| -> Result<Companion> {
                let source = snapshot_source(dir.path(), &f.path)?;
                ensure!(!source.contains('\0'), "binary companion");
                Ok(Companion {
                    path: f.path.clone(),
                    source,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(companions.len(), plan.companions.len());
        assert_eq!(neighbor.is_some(), neighbor_path.is_some());
        assert!(
            neighbor
                .as_ref()
                .is_none_or(|s| s.len() <= SOURCE_BYTES_MAX)
        );
        Ok(Snapshot {
            companions,
            package,
            dir,
            undone,
            source,
            neighbor,
            neighbor_path,
            repo_docs,
            probe_path,
        })
    }

    fn take_out(&self, plan: &Plan, root: &Path) -> Result<Vec<Patch>> {
        let Some(undo) = &plan.undo else {
            return Ok(vec![]);
        };
        assert!(!plan.retain_regression);
        assert!(plan.change_diff.is_none());
        ensure!(sha(&undo.commit), "invalid commit to take back");
        let (from, to) = (format!("{}^", undo.commit), &undo.commit);
        let names = self.git(&["diff", "--name-only", "--no-renames", "-z", &from, to])?;
        let names = names.split_terminator('\0');
        let paths: Vec<&str> = names.filter(|p| plan.editable.contains_key(*p)).collect();
        ensure!(
            (1..=plan.max_files).contains(&paths.len()) && revert(self, root, to, &paths),
            "later changes build on this fix, so it cannot be taken back"
        );
        let undone = paths.into_iter().map(|path| {
            Ok(Patch {
                path: path.to_owned(),
                mode: plan.editable[path].clone(),
                contents: snapshot_source(root, path)?,
            })
        });
        undone.collect()
    }

    fn checkout(&self, plan: &Plan) -> Result<TempDir> {
        let dir = private_dir(&std::env::temp_dir())?;
        let input: String = plan.files.iter().map(|f| format!("{}\n", f.oid)).collect();
        assert!(input.len() <= TREE_BYTES_MAX);
        assert_eq!(input.lines().count(), plan.files.len());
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
            assert!(path.starts_with(dir.path()));
            assert!(!secret_path(&file.path));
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
            let remaining = data.len();
            data = &data[file.bytes + 1..];
            assert!(data.len() < remaining);
        }
        ensure!(data.is_empty(), "unexpected snapshot tail");
        Ok(dir)
    }
}

fn target_source(plan: &Plan, dir: &Path) -> Result<String> {
    assert!(!plan.target.is_empty());
    if !plan.editable.contains_key(&plan.target) {
        assert!(plan.basis.is_some());
        return Ok(String::new());
    }
    let source = snapshot_source(dir, &plan.target)?;
    ensure!(!source.contains('\0'), "binary source");
    Ok(source)
}

pub(super) fn snapshot_source(dir: &Path, path: &str) -> Result<String> {
    ensure!(
        safe_path(path) && !secret_path(path),
        "invalid snapshot source path"
    );
    let file = dir.join(path);
    assert!(file.starts_with(dir));
    let bytes = crate::bounded(&file, SOURCE_BYTES_MAX)?;
    Ok(String::from_utf8(bytes)?)
}

fn snapshot_docs(plan: &Plan, dir: &TempDir) -> Vec<(String, String)> {
    let mut repo_docs = Vec::new();
    let mut docs_used = 0usize;
    for doc_name in ["AGENTS.md", "TIGER_STYLE.md", "CLAUDE.md"] {
        if docs_used >= REPO_DOCS_BYTES_MAX || !plan.context.iter().any(|p| p == doc_name) {
            continue;
        }
        let Ok(raw) = snapshot_source(dir.path(), doc_name) else {
            continue;
        };
        if raw.contains('\0') || raw.trim().is_empty() {
            continue;
        }
        let text = clipped(&raw, REPO_DOCS_BYTES_MAX - docs_used);
        if !text.is_empty() {
            docs_used += text.len();
            repo_docs.push((doc_name.to_owned(), text.to_owned()));
        }
    }
    assert!(docs_used <= REPO_DOCS_BYTES_MAX);
    assert_eq!(
        docs_used,
        repo_docs.iter().map(|(_, text)| text.len()).sum::<usize>()
    );
    repo_docs
}
