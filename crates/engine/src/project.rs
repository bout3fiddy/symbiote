use crate::git::{Base, Repo};
use crate::profile::{Choice, Config, Recipe, Runtime};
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
    pub recipe: Recipe,
    pub bytes: usize,
    pub mode: String,
    files: Vec<File>,
}

pub struct Snapshot {
    dir: TempDir,
    pub source: String,
    pub neighbor: Option<String>,
    pub package: Option<String>,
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
    if path.eq_ignore_ascii_case(RUNNER) || path.chars().any(|c| c.is_control() || c == '\\') {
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
        let manifest = |file: &str| {
            self.bytes(
                &["show", &format!("{}:{file}", base.head)],
                vec![],
                MANIFEST_BYTES_MAX,
            )
        };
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
        let choices = choices(&files, &config, &package, selected.or(config.runtime))?;
        Ok(Inventory {
            base,
            choices,
            bytes,
            files,
            config,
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
        ensure!(
            inventory.choices.iter().any(|c| c.runtime == runtime),
            "runtime outside discovered choices"
        );
        let Inventory {
            base,
            bytes,
            files,
            config,
            package,
            ..
        } = inventory;
        let mut targets: Vec<_> = files
            .iter()
            .filter(|f| source(f) && config.accepts(runtime, &f.path))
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
        let changed: BTreeSet<_> = recent.split('\0').collect();
        targets.sort_by_key(|file| {
            (
                !changed.contains(file.path.as_str()),
                !file.path.starts_with("src/"),
            )
        });
        let cursor = if format!("{}:{runtime:?}", base.head) == previous {
            position % targets.len()
        } else {
            0
        };
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        let recipe = config.recipe(runtime, &targets[cursor].path, &package, &paths)?;
        Ok(Plan {
            base,
            cursor,
            bytes,
            targets: targets.len(),
            recipe,
            target: targets[cursor].path.clone(),
            mode: targets[cursor].mode.clone(),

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
        let probe_path = plan.recipe.probe_path.clone();
        ensure!(
            !dir.path().join(&probe_path).exists(),
            "probe path already exists"
        );
        let (parent, name) = stem
            .rsplit_once('/')
            .map_or((String::new(), stem), |(p, n)| (format!("{p}/"), n));
        let neighbor = [
            format!("{stem}.test.{ext}"),
            format!("{stem}.spec.{ext}"),
            format!("{stem}_test.{ext}"),
            format!("{parent}test_{name}.{ext}"),
            format!("tests/test_{name}.{ext}"),
            format!("tests/{name}.{ext}"),
        ]
        .into_iter()
        .find_map(|name| {
            let mut text = String::new();
            let file = fs::File::open(dir.path().join(name)).ok()?;
            file.take(SOURCE_BYTES_MAX as u64)
                .read_to_string(&mut text)
                .ok()?;
            Some(text)
        });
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
        Ok(Snapshot {
            package,
            dir,
            source,
            neighbor,
            probe_path,
        })
    }
}

fn choices(
    files: &[File],
    config: &Config,
    package: &serde_json::Value,
    selected: Option<Runtime>,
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
            .filter(|f| source(f) && config.accepts(runtime, &f.path))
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
