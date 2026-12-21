use crate::git::{Base, Repo};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, Read};
use std::path::{Component, Path};
use symbiote_core::Edit;
use tempfile::{TempDir, tempdir};

const TREE_BYTES_MAX: usize = 8 * 1024 * 1024;
const FILES_MAX: usize = 25_000;
const SNAPSHOT_BYTES_MAX: usize = 128 * 1024 * 1024;
const SOURCE_BYTES_MAX: usize = 48 * 1024;
const EDIT_BYTES_MAX: usize = 8192;
const MANIFEST_BYTES_MAX: usize = 1024 * 1024;
pub const RUNNER: &str = ".symbiote-run.py";

#[derive(Debug)]
struct File {
    path: String,
    oid: String,
    bytes: usize,
    mode: String,
}

pub struct Plan {
    pub base: Base,
    pub target: String,
    pub targets: usize,
    pub cursor: usize,
    pub frozen: bool,
    pub typecheck: bool,
    pub test_script: bool,
    pub bytes: usize,
    pub mode: String,
    files: Vec<File>,
}

pub struct Snapshot {
    dir: TempDir,
    pub source: String,
    pub neighbor: Option<String>,
    pub probe_path: String,
}

impl Snapshot {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn patched(&self, edit: &Edit) -> Option<String> {
        if edit.before.trim().is_empty()
            || edit.before == edit.after
            || edit.before.len().max(edit.after.len()) > EDIT_BYTES_MAX
            || edit.after.contains('\0')
        {
            return None;
        }
        let (start, _) = self.source.match_indices(&edit.before).next()?;
        if self.source.rfind(&edit.before)? != start {
            return None;
        }
        let patched = self.source.replacen(&edit.before, &edit.after, 1);
        (!patched.trim().is_empty()).then_some(patched)
    }
}

fn allowed(path: &str) -> bool {
    if path.chars().any(|c| c.is_control() || c == '\\') || path == RUNNER {
        return false;
    }
    Path::new(path).components().all(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        !matches!(
            name.as_str(),
            ".git"
                | ".ssh"
                | ".netrc"
                | ".npmrc"
                | "id_rsa"
                | "id_ed25519"
                | "credentials.json"
                | "node_modules"
        ) && !name.starts_with(".env")
            && ![".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|s| name.ends_with(s))
    })
}

fn entry(line: &[u8]) -> Result<File> {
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
        allowed(path),
        "snapshot refused a sensitive or reserved path {path:?}"
    );
    Ok(File {
        mode: mode.to_owned(),
        oid: fields.next().context("missing blob")?.to_owned(),
        bytes: fields.next().context("missing size")?.parse()?,
        path: path.to_owned(),
    })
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
        && path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mjs" | "mts"))
}

impl Repo {
    pub fn plan(&self, previous: &str, position: usize) -> Result<Plan> {
        let base = self.base()?;
        let tree = self.bytes(&["ls-tree", "-rlz", &base.head], vec![], TREE_BYTES_MAX)?;
        let files = tree
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(entry)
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
        ensure!(
            has("package.json"),
            "expected package.json at the project root"
        );
        let package: serde_json::Value = serde_json::from_slice(&self.bytes(
            &["show", &format!("{}:package.json", base.head)],
            vec![],
            MANIFEST_BYTES_MAX,
        )?)?;
        let frozen = has("bun.lock") || has("bun.lockb");
        let scripts = &package["scripts"];
        let test = scripts["test"].as_str();
        ensure!(
            frozen
                || has("bunfig.toml")
                || test.is_some_and(|t| t.starts_with("bun test"))
                || package["packageManager"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("bun@")),
            "expected a Bun project"
        );
        if !frozen {
            ensure!(
                ["dependencies", "devDependencies", "optionalDependencies"]
                    .iter()
                    .all(|key| package[key].as_object().is_none_or(|deps| deps.is_empty())),
                "commit a Bun lockfile for dependencies"
            );
        }
        let mut targets: Vec<_> = files.iter().filter(|f| source(f)).collect();
        ensure!(!targets.is_empty(), "no eligible JS or TS source at HEAD");
        let recent = self.git(&[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "--name-only",
            "-z",
            &base.head,
        ])?;
        let changed: BTreeSet<_> = recent.split('\0').collect();
        targets.sort_by_key(|file| {
            (
                !changed.contains(file.path.as_str()),
                !file.path.starts_with("src/"),
            )
        });
        let cursor = if base.head == previous {
            position % targets.len()
        } else {
            0
        };
        Ok(Plan {
            base,
            cursor,
            bytes,
            targets: targets.len(),
            frozen,
            target: targets[cursor].path.clone(),
            mode: targets[cursor].mode.clone(),
            test_script: test.is_some(),
            typecheck: scripts["typecheck"].is_string(),
            files,
        })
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
        let (stem, ext) = plan.target.rsplit_once('.').context("source extension")?;
        let probe_path = format!("{stem}.symbiote.test.ts");
        ensure!(
            !dir.path().join(&probe_path).exists(),
            "probe path already exists"
        );
        let neighbor = ["test", "spec"].into_iter().find_map(|kind| {
            let mut text = String::new();
            let file = fs::File::open(dir.path().join(format!("{stem}.{kind}.{ext}"))).ok()?;
            file.take(SOURCE_BYTES_MAX as u64)
                .read_to_string(&mut text)
                .ok()?;
            Some(text)
        });
        Ok(Snapshot {
            dir,
            source,
            neighbor,
            probe_path,
        })
    }
}
