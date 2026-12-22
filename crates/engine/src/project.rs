mod changes;
mod patch;
mod paths;
mod planning;
mod snapshot;

use paths::{context_paths, local_imports, matches_source_stem, safe_path, secret_path, test_stem};
pub use paths::{neighbor_candidates, probe_isolates_suite};
pub(crate) use paths::{regression_contents, regression_path};
pub use snapshot::Snapshot;
use snapshot::snapshot_source;

use crate::git::{Base, Repo};
use crate::learning::{Advice, Guidance};
use crate::profile::{Choice, Config, Recipe, Runtime};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;
use symbiote_core::Edit;

const TREE_BYTES_MAX: usize = 8 * 1024 * 1024;
pub(crate) const FILES_MAX: usize = 25_000;
const SNAPSHOT_BYTES_MAX: usize = 128 * 1024 * 1024;
pub const SOURCE_BYTES_MAX: usize = 512 * 1024;
const EDIT_BYTES_MAX: usize = SOURCE_BYTES_MAX;
const MANIFEST_BYTES_MAX: usize = 1024 * 1024;
const CHANGE_DIFF_BYTES_MAX: usize = 12 * 1024;
const REPO_DOCS_BYTES_MAX: usize = 4 * 1024;
const HARDENING_FILES_MAX: usize = 2;
const HARDENING_ADDED_LINES_MAX: usize = 80;
const HARDENING_ADDED_BYTES_MAX: usize = 6 * 1024;
const PROD_NET_DELETED_LINES_MAX: usize = 40;
pub const RUNNER: &str = ".symbiote-run.py";
const IMPORTS_MAX: usize = 8;
const _: () = {
    assert!(FILES_MAX * 65 <= TREE_BYTES_MAX);
    assert!(SNAPSHOT_BYTES_MAX.checked_add(TREE_BYTES_MAX).is_some());
    assert!(MANIFEST_BYTES_MAX <= SNAPSHOT_BYTES_MAX);
    assert!(REPO_DOCS_BYTES_MAX <= SOURCE_BYTES_MAX);
    assert!(EDIT_BYTES_MAX <= SOURCE_BYTES_MAX);
    assert!(HARDENING_ADDED_BYTES_MAX <= EDIT_BYTES_MAX);
};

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
    let oid = fields.next().context("missing blob")?;
    ensure!(
        matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid object id"
    );
    Ok(Some(File {
        mode: mode.to_owned(),
        oid: oid.to_owned(),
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
            .take(FILES_MAX + 1)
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
        self.plan_with_hunters(inventory, runtime, previous, position, (&[], &[]), now)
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
        let jobs = state.queue.len() + usize::from(state.delivery.is_some());
        assert!(out.len() <= jobs * (crate::learning::FILES_PER_REPAIR + 2));
        assert!(jobs != 0 || out.is_empty());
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
        assert_eq!(&focused.target, owner);
        assert_eq!(focused.base, plan.base);
        Ok(Some(focused))
    }
}

fn profiles() -> &'static [(Runtime, &'static [&'static str])] {
    use Runtime::*;
    &[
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
    ]
}

fn uses_bun(has: impl Fn(&str) -> bool, package: &serde_json::Value) -> bool {
    has("bun.lock")
        || has("bun.lockb")
        || has("bunfig.toml")
        || package["packageManager"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun@"))
        || package["scripts"]["test"]
            .as_str()
            .is_some_and(|s| s.starts_with("bun test"))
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
    let bun = uses_bun(has, package);
    let profiles = profiles();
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
    assert!(found.len() <= profiles.len());
    assert!(
        found
            .iter()
            .all(|c| c.sources > 0 && c.sources <= files.len())
    );
    if let Some(selected) = selected {
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].runtime, selected);
    } else {
        assert!(found.iter().all(|c| c.runtime != Custom));
        assert!(
            !found.iter().any(|c| c.runtime == Node) || !found.iter().any(|c| c.runtime == Bun)
        );
    }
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
