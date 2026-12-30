mod documents;
mod patch;
mod paths;
pub(crate) mod planning;
mod snapshot;

pub(crate) use documents::{CONFIGURATION, SPEC};
pub(crate) use patch::{lines_changed, places, replace, skips};
use paths::{
    context_paths, is_program, local_imports, matches_source_stem, safe_path, secret_path,
    secret_paths,
};
pub use snapshot::Snapshot;
pub(crate) use snapshot::snapshot_source;

use crate::git::{Base, Repo, command as git_command, text};
use crate::learning::{Advice, Guidance};
use crate::profile::{Choice, Config, Recipe, Runtime, choices, test_stem};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use symbiote_core::pile::{LISTED_MAX, room};
use symbiote_core::{Action, Edit, FileEdit, clipped};

const TREE_BYTES_MAX: usize = 8 * 1024 * 1024;
pub(crate) const FILES_MAX: usize = 25_000;
const SNAPSHOT_BYTES_MAX: usize = 128 * 1024 * 1024;
const VIDEO_BYTES_MAX: usize = 256 * 1024;
pub const SOURCE_BYTES_MAX: usize = 512 * 1024;
const EDIT_BYTES_MAX: usize = SOURCE_BYTES_MAX;
pub(crate) const MANIFEST_BYTES_MAX: usize = 1024 * 1024;
pub(crate) const CHANGE_DIFF_BYTES_MAX: usize = 12 * 1024;
const REPO_DOCS_BYTES_MAX: usize = 12 * 1024;
pub const TEST_NAME_CHARS_MAX: usize = 80;
pub const HARDENING_FILES_MAX: usize = 2;
pub const HARDENING_ADDED_LINES_MAX: usize = 80;
pub const HARDENING_ADDED_BYTES_MAX: usize = 6 * 1024;
pub const PROD_NET_DELETED_LINES_MAX: usize = 40;
pub const PROD_NET_ADDED_LINES_MAX: usize = 100;
pub const RUNNER: &str = ".symbiote-run.py";
const LINKS_MAX: usize = 64;
const _: () = {
    assert!(FILES_MAX * 65 <= TREE_BYTES_MAX);
    assert!(SNAPSHOT_BYTES_MAX.checked_add(TREE_BYTES_MAX).is_some());
    assert!(MANIFEST_BYTES_MAX <= SNAPSHOT_BYTES_MAX);
    assert!(REPO_DOCS_BYTES_MAX <= SOURCE_BYTES_MAX);
    assert!(EDIT_BYTES_MAX <= SOURCE_BYTES_MAX);
    assert!(HARDENING_ADDED_BYTES_MAX <= EDIT_BYTES_MAX);
};

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug, Default)]
pub struct Basis {
    pub rows: Vec<crate::line::Row>,
    pub action_paths: Vec<String>,
    pub source: Option<String>,
    pub text: String,
    pub checks: Vec<String>,
    pub sentences: std::collections::BTreeMap<u64, crate::line::Said>,
    pub request: serde_json::Value,
}

const SHOWN: &str = "a test the project already had shows the bug";

#[derive(Clone)]
pub struct Plan {
    pub(crate) file_rules: String,
    pub project: String,
    pub(crate) blocked: std::collections::BTreeMap<String, u64>,
    pub advice: Advice,
    pub proposals_only: bool,
    pub guards: Vec<(u64, symbiote_core::Claim)>,
    pub(crate) replays: std::collections::BTreeMap<u64, Recipe>,
    pub companions: Vec<Source>,
    pub context: Vec<String>,
    pub missed_tests: Vec<String>,
    pub editable: std::collections::BTreeMap<String, String>,
    pub repairable: BTreeMap<String, String>,
    pub hardening: std::collections::BTreeMap<String, String>,
    pub mutation_verify: Option<Vec<String>>,
    pub after: std::collections::BTreeMap<Action, Vec<String>>,
    pub(crate) max_files: usize,
    retain_regression: bool,
    pub kept_test: Result<String, &'static str>,
    pub change_diff: Option<String>,
    pub area_focus: Option<String>,
    pub base: Base,
    pub target: String,
    pub lens: symbiote_core::Lens,
    pub hunter_model: Option<String>,
    pub standings: symbiote_core::standing::Standings,
    pub economy: symbiote_core::economy::Economy,
    pub targets: usize,
    pub recipe: Recipe,
    pub bytes: usize,
    pub mode: String,
    pub undo: Option<crate::Undo>,
    pub basis: Option<Basis>,
    pub others: Vec<Basis>,
    pub overruled: Vec<crate::Overruled>,
    pub closed: BTreeSet<String>,
    pub installed: Option<Installed>,
    pub update: Option<symbiote_core::Update>,
    pub(crate) documents: std::collections::BTreeMap<String, String>,
    config: (Config, serde_json::Value),
    files: Vec<File>,
}

#[derive(Clone, Serialize)]
pub struct Companion {
    pub path: String,
    pub source: String,
}
#[derive(Clone, Debug)]
pub struct Installed {
    pub edit: Edit,
    pub files: Vec<Patch>,
    pub(crate) recipe: Recipe,
    pub before: Vec<Patch>,
}

#[derive(Clone, Debug, Serialize)]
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
    let is_installed = path.split('/').any(|part| part == "node_modules");
    if is_installed || matches!(mode, "120000" | "160000") {
        return Ok(None);
    }
    ensure!(
        matches!(mode, "100644" | "100755") && fields.next() == Some("blob"),
        "unsupported Git entry {path:?}"
    );
    ensure!(
        safe_path(path),
        "snapshot refused a reserved or invalid path {path:?}"
    );
    if secret_path(path) {
        return Ok(None);
    }
    let oid = fields.next().context("missing blob")?;
    ensure!(crate::git::object_id(oid), "invalid object id");
    let file = File {
        mode: mode.to_owned(),
        oid: oid.to_owned(),
        bytes: fields.next().context("missing size")?.parse()?,
        path: path.to_owned(),
    };
    let videos = [".mp4", ".mov", ".webm", ".mkv"];
    let is_video = videos.iter().any(|end| path.ends_with(end));
    Ok(Some(file).filter(|f| !is_video || f.bytes <= VIDEO_BYTES_MAX))
}

fn source(file: &File) -> bool {
    let path = file.path.as_str();
    assert!(!path.is_empty());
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
    let name = path.rsplit('/').next().unwrap_or(path);
    (1..=SOURCE_BYTES_MAX).contains(&file.bytes)
        && !["test.", "tests."].iter().any(|s| name.starts_with(s))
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
}

fn modes<'a>(files: impl Iterator<Item = &'a File>) -> BTreeMap<String, String> {
    let modes = files.map(|file| (file.path.clone(), file.mode.clone()));
    let modes: BTreeMap<_, _> = modes.collect();
    assert!(modes.len() <= FILES_MAX);
    assert!(modes.values().all(|mode| !mode.is_empty()));
    modes
}

pub struct Inventory {
    pub(crate) guidance: Guidance,
    pub base: Base,
    pub choices: Vec<Choice>,
    pub bytes: usize,
    pub kept: Vec<String>,
    new_test: Option<String>,
    package: serde_json::Value,
    config: Config,
    files: Vec<File>,
}

impl Config {
    fn for_source(
        &self,
        runtime: Runtime,
        target: &str,
        package: &serde_json::Value,
        files: &[File],
    ) -> Result<Recipe> {
        assert!(files.len() <= FILES_MAX);
        let paths: Vec<_> = files.iter().map(|file| file.path.as_str()).collect();
        let recipe = self.recipe(runtime, target, package, &paths)?;
        assert_eq!(recipe.runtime, runtime);
        Ok(recipe)
    }
}

impl Plan {
    pub(crate) fn install(
        &mut self,
        install: Vec<String>,
        installed: Vec<String>,
        new: Installed,
    ) -> Result<()> {
        let is_bounded = [&install, &installed]
            .iter()
            .all(|args| crate::profile::valid_arglist(args));
        ensure!(is_bounded, "an install command is too long");
        self.recipe.setup.push(install);
        self.recipe.checks.insert(0, installed);
        self.recipe.probe_checks.clear();
        assert!(self.installed.is_none());
        assert!(!new.files.is_empty());
        assert_eq!(new.files.len(), new.before.len());
        self.installed = Some(new);
        Ok(())
    }

    pub fn before_update(&self) -> Option<(Self, Vec<Patch>)> {
        let installed = self.installed.as_ref()?;
        let mut plain = self.clone();
        plain.installed = None;
        plain.recipe = installed.recipe.clone();
        assert!(!installed.before.is_empty());
        assert_ne!(plain.recipe.setup, self.recipe.setup);
        Some((plain, installed.before.clone()))
    }

    pub(crate) fn for_update(&mut self, update: &symbiote_core::Update) {
        assert!(self.update.is_none());
        assert!(self.installed.is_none());
        self.target.clone_from(&update.manifest);
        self.companions.clear();
        self.guards.clear();
        self.change_diff = None;
        self.max_files = self.max_files.max(2);
        self.spare_test(true, "an update changes no code");
        self.update = Some(update.clone());
    }

    pub(crate) fn edit_mode(&self, path: &str) -> Option<&String> {
        let is_test = |path: &String| self.hardening.contains_key(path);
        assert!(!self.repairable.is_empty());
        assert!(self.closed.iter().all(is_test));
        let mode = self.repairable.get(path);
        mode.or_else(|| self.hardening.get(path))
    }

    pub(crate) fn mode(&self, path: &str) -> Result<String> {
        let file = self.files.iter().find(|file| file.path == path);
        let mode = file.with_context(|| format!("the project holds no {path}"))?;
        assert!(matches!(&*mode.mode, "100644" | "100755"));
        assert_eq!(mode.path, path);
        Ok(mode.mode.clone())
    }

    pub fn key(&self) -> String {
        format!("{}:{:?}", self.base.head, self.recipe.runtime)
    }

    pub fn files_max(&self, bugs: usize) -> usize {
        assert!(self.max_files > 0);
        let files_max = self.max_files + usize::from(self.kept_test.is_ok());
        room(files_max, bugs).min(crate::learning::FILES_PER_REPAIR)
    }

    pub fn replay_recipe(&self, run: u64) -> &Recipe {
        assert!(run > 0);
        let recipe = self.replays.get(&run).unwrap_or(&self.recipe);
        assert_eq!(recipe.runtime, self.recipe.runtime);
        recipe
    }

    fn occupied(&self, probe: &str) -> bool {
        assert!(!probe.is_empty());
        assert!(!self.files.is_empty());
        self.files
            .iter()
            .any(|file| Path::new(&file.path).starts_with(probe))
    }

    pub(crate) fn seated(&self, own: Recipe, patches: &[crate::Patch]) -> Option<Recipe> {
        assert_eq!(own.runtime, self.recipe.runtime);
        let added = |patch: &crate::Patch| Path::new(&patch.path).starts_with(&own.probe_path);
        if !self.occupied(&own.probe_path) && !patches.iter().any(added) {
            return Some(own);
        }
        let [there, here] = [&own, &self.recipe].map(|one| Path::new(&one.probe_path).parent());
        assert!(there.is_some() && here.is_some());
        (there == here).then(|| self.recipe.clone())
    }

    pub fn beside(&self, target: Option<&str>) -> Result<Recipe> {
        assert!(self.editable.contains_key(&self.target));
        let is_other = |path: &&str| *path != self.target && self.editable.contains_key(*path);
        let Some(target) = target.filter(is_other) else {
            return Ok(self.recipe.clone());
        };
        let (config, package) = &self.config;
        config.for_source(self.recipe.runtime, target, package, &self.files)
    }

    pub fn spare_test(&mut self, is_so: bool, why: &'static str) {
        assert!(!why.is_empty());
        if is_so && self.kept_test.is_ok() {
            self.kept_test = Err(why);
        }
        assert!(!is_so || self.kept_test.is_err());
    }

    pub(crate) fn keep_to(&mut self, claim: &symbiote_core::Claim) {
        self.spare_test(claim.existing.is_some(), SHOWN);
        self.advice.fixed_here.retain(|fixed| *fixed != claim.title);
        self.advice.open_findings.clear();
        assert!(!self.advice.fixed_here.contains(&claim.title));
        assert!(!claim.title.is_empty());
    }

    pub(crate) fn take_back(&mut self, undo: Option<crate::Undo>) {
        assert!(self.undo.is_none());
        self.change_diff.take_if(|_| undo.is_some());
        self.undo = undo;
        assert!(self.undo.is_none() || self.change_diff.is_none());
    }
}

impl Repo {
    pub fn discover(&self, selected: Option<Runtime>) -> Result<Inventory> {
        let base = self.base()?;
        self.discover_base(base, selected)
    }

    pub(crate) fn proposal_inventory(&self, trace: &crate::Trace) -> Result<Inventory> {
        ensure!(trace.run.proposal.is_some(), "missing proposal");
        let mut inventory = self.discover(trace.runtime)?;
        let exists = |path: &str| inventory.files.iter().any(|file| file.path == path);
        inventory.config.saved_test(trace, exists);
        assert!(trace.run.id > 0);
        assert!(inventory.files.len() <= FILES_MAX);
        Ok(inventory)
    }

    fn settings(&self, file: Option<&File>) -> Result<(Config, Guidance)> {
        let config: Config = if let Some(file) = file {
            assert_eq!(file.path, ".symbiote.json");
            assert!(crate::git::object_id(&file.oid));
            let data = self.bytes(&["cat-file", "blob", &file.oid], vec![], MANIFEST_BYTES_MAX)?;
            serde_json::from_slice(&data).context("invalid .symbiote.json")?
        } else {
            Config::default()
        };
        config.validate()?;
        let guidance = self.guidance(config.guidance.as_ref())?;
        Ok((config, guidance))
    }

    pub(crate) fn file_rules(&self) -> Result<String> {
        let line = self.git(&["ls-tree", "-l", "HEAD", "--", ".symbiote.json"])?;
        assert!(line.lines().count() <= 1);
        let file = if line.is_empty() {
            None
        } else {
            entry(line.as_bytes())?
        };
        let (config, guidance) = self.settings(file.as_ref())?;
        config.file_rules(&guidance)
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
        let get = |path: &str| files.iter().find(|f| f.path == path);
        let has = |path: &str| get(path).is_some();
        let manifest = |file: &str| {
            let oid = &get(file).context("missing manifest")?.oid;
            self.bytes(&["cat-file", "blob", oid], vec![], MANIFEST_BYTES_MAX)
        };
        let is_harness = has("crates/engine/Cargo.toml")
            && has("crates/providers/Cargo.toml")
            && has("Cargo.toml")
            && String::from_utf8_lossy(&manifest("Cargo.toml")?).contains("symbiote-engine");
        let (mut config, mut guidance) = self.settings(get(".symbiote.json"))?;
        ensure!(
            selected.is_none() || config.runtime.is_none() || selected == config.runtime,
            "--runtime conflicts with .symbiote.json"
        );
        let selected = selected.or(config.runtime);
        config.discover_tests(selected, files.iter().map(|f| f.path.as_str()), manifest)?;
        let package: serde_json::Value = if has("package.json") {
            serde_json::from_slice(&manifest("package.json")?).context("invalid package.json")?
        } else {
            serde_json::Value::Null
        };
        guidance.proposals_only |= is_harness;
        let count = |rt| {
            files
                .iter()
                .filter(|f| source(f) && config.accepts(rt, &f.path) && guidance.permits(&f.path))
                .count()
        };
        let choices = choices(has, count, &package, selected)?;
        assert!(choices.iter().all(|c| c.sources <= files.len()));
        Ok(Inventory {
            base,
            choices,
            bytes,
            kept: secret_paths(&tree),
            new_test: None,
            files,
            config,
            guidance,
            package,
        })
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
        let selected = inv.selection();
        inv.guidance.learning = false;
        let model = (!model.is_empty()).then_some(model);
        let plan = self.plan_for_target(inv, selected, target, Some(lens), model)?;
        assert_eq!(plan.target, target);
        assert_eq!(plan.hunter_model.as_deref(), model);
        Ok(plan)
    }

    pub(crate) fn held_files(
        &self,
        (step, is_asked): (Action, bool),
        head: &str,
    ) -> Result<BTreeSet<String>> {
        let is_held = |action: Action| match action {
            Action::Hunt => step == Action::Hunt,
            action => !action.is_front(),
        };
        let db = self.moment(head)?;
        let working = self.working()?.into_iter();
        let working = working.filter(|run| is_held(run.action)).map(|run| run.id);
        let mut paused = Self::paused(&db, i64::MAX as u64, (false, true))?;
        paused.retain(|(_, step, ..)| {
            step.is_some_and(|step| step == Action::Hunt || !is_held(step))
        });
        let is_free = |id: &u64| paused.iter().any(|(run, ..)| run == id);
        let sql = "SELECT json_quote(id) FROM unfinished UNION SELECT json_quote(run) FROM line
            WHERE state = 'waiting' AND kind IN ('proof', 'fix') AND run IS NOT NULL
                AND NOT COLLECTED AND (?1 OR body ->> '$.attempts.held' IS NULL)";
        let cut_off = db
            .read::<u64>(&db.merged.holding(sql), [step == Action::Hunt && !is_asked])?
            .into_iter();
        let cut_off = cut_off.filter(|id| !is_free(id));
        let open: Vec<_> = cut_off.chain(working).collect();
        let listed = "WITH OPENED, busy (lead) AS (
                SELECT value FROM json_each(?1)
                UNION SELECT lead FROM open WHERE kind = 'approval' AND NOT is_free),
            RESERVED SELECT json_quote(path) FROM reserved";
        let out: BTreeSet<_> = db
            .read::<String>(&db.merged.holding(listed), [serde_json::to_string(&open)?])?
            .into_iter()
            .collect();
        assert!(open.iter().all(|id| *id > 0));
        assert!(out.iter().all(|path| !path.is_empty()));
        Ok(out)
    }

    pub(crate) fn for_test(&self, plan: &Plan, path: &str) -> Result<Option<Plan>> {
        let runtime = plan.recipe.runtime;
        let inventory = self.discover_base(plan.base.clone(), Some(runtime))?;
        ensure!(plan.context.iter().any(|p| p == path), "changed test scope");
        let stem = test_stem(runtime, path);
        let owners = inventory
            .path_scope(runtime)
            .into_iter()
            .filter(|(p, scope)| {
                *scope == "eligible" && stem.as_deref().is_some_and(|s| matches_source_stem(p, s))
            })
            .map(|(p, _)| p.to_owned())
            .collect::<Vec<_>>();
        let [owner] = owners.as_slice() else {
            return Ok(None);
        };
        let mut focused = self.plan_for_target(inventory, runtime, owner, None, None)?;
        focused.spare_test(true, SHOWN);
        assert_eq!(&focused.target, owner);
        assert_eq!(focused.base, plan.base);
        Ok(Some(focused))
    }
}

impl Basis {
    pub fn sources(&self) -> impl Iterator<Item = &str> {
        assert!(self.request.is_object());
        let spans = self.request["spans"].as_array().into_iter().flatten();
        let paths = spans.map(|said| &said["source"]);
        paths
            .chain([&self.request["source"]])
            .filter_map(serde_json::Value::as_str)
    }
}

impl Plan {
    pub fn rule_of(&self, nr: usize) -> Option<&Basis> {
        assert!(nr <= LISTED_MAX);
        assert!(self.others.len() < LISTED_MAX);
        let own = nr.checked_sub(1).map(|at| self.others.get(at));
        let own = own.map_or(self.basis.as_ref(), |other| other);
        own.filter(|basis| nr == 0 || basis.request.is_object())
    }

    pub fn can_disagree(&self, basis: &Basis, path: &str) -> bool {
        assert!(!self.documents.contains_key(""));
        let own = basis.sources();
        let is_known = self.context.iter().any(|known| known == path);
        let is_test = is_known && self.recipe.is_test(path);
        (self.documents.contains_key(path) || is_test) && !own.into_iter().any(|own| own == path)
    }
}

impl Inventory {
    pub fn is_test_path(&self, runtime: Runtime, path: &str) -> bool {
        self.config.is_test(runtime, path)
    }

    fn takes_checks(&self, runtime: Runtime, path: &str) -> bool {
        let policy = &self.guidance;
        let open = policy.retain_regression || !policy.hardening_paths.is_empty();
        policy.is_hardening(path)
            || open && self.is_test_path(runtime, path) && policy.readable(path)
    }

    pub(crate) fn own_test(&self, recipe: &Recipe, target: &str) -> Option<String> {
        if !self.guidance.retain_regression {
            return None;
        }
        let proposed = || recipe.proposed_test(target);
        let path = self.new_test.clone().or_else(proposed);
        path.filter(|path| {
            safe_path(path)
                && !secret_path(path)
                && recipe.test_command(path, Some("name")).is_some()
        })
    }

    pub fn path_scope(&self, runtime: Runtime) -> BTreeMap<&str, &'static str> {
        assert!(self.files.len() <= FILES_MAX);
        let (config, guidance) = (&self.config, &self.guidance);
        let checks = self.check_words();
        let scope = |f: &File| {
            let path = &*f.path;
            let is_source = source(f);
            if is_source && guidance.selected(path) && config.accepts(runtime, path) {
                "eligible"
            } else if is_source
                && guidance.repairs(path)
                && is_program(path, config)
                && !checks.contains(path)
            {
                "repairable"
            } else if f.bytes <= SOURCE_BYTES_MAX
                && !path.split('/').any(|p| p.starts_with('.'))
                && self.takes_checks(runtime, path)
            {
                "hardening"
            } else if !guidance.selected(path) {
                "excluded"
            } else {
                ["not_source", "runtime"][usize::from(is_source)]
            }
        };
        let scope: BTreeMap<_, _> = self.files.iter().map(|f| (&*f.path, scope(f))).collect();
        assert_eq!(scope.len(), self.files.len());
        scope
    }

    pub(crate) fn access(&self, runtime: Runtime) -> impl Fn(&str) -> &'static str {
        let scope = self.path_scope(runtime);
        assert!(!scope.contains_key(""));
        move |path| {
            assert!(!path.is_empty());
            match scope.get(path) {
                Some(&"repairable") => "eligible",
                Some(scope) => scope,
                None if self.takes_checks(runtime, path) => "hardening",
                None => "missing",
            }
        }
    }

    fn check_words(&self) -> BTreeSet<String> {
        let is_break = |c: char| c.is_whitespace() || "\"'`;&|()<>=".contains(c);
        let checks = self.config.checks.as_ref();
        let checks = checks.map_or("typecheck test".into(), |all| all.concat().join(" "));
        let scripts = &self.package["scripts"];
        let own = checks.split(is_break);
        let texts = own.filter_map(|word| scripts[word].as_str());
        let texts = texts.chain([&*checks]);
        let words = texts.flat_map(|text| text.split(is_break));
        let words = words.map(|word| word.trim_start_matches("./").to_owned());
        assert!(!checks.is_empty());
        assert!(!is_break('/'));
        words.collect()
    }

    pub(crate) fn versions(&self) -> std::collections::BTreeMap<&str, &str> {
        let scope = self.path_scope(self.selection());
        let sources = self.files.iter();
        let sources = sources.filter(|file| scope[file.path.as_str()] == "eligible");
        let sources = sources.map(|file| (file.path.as_str(), file.oid.as_str()));
        let sources: std::collections::BTreeMap<_, _> = sources.collect();
        assert!(sources.len() <= self.files.len());
        assert!(sources.values().all(|oid| oid.len() >= 40));
        sources
    }
    pub fn imports(path: &str, text: &str, among: &BTreeSet<&str>) -> Vec<String> {
        assert!(!path.is_empty());
        assert!(text.len() <= SOURCE_BYTES_MAX);
        local_imports(path, text, among, LINKS_MAX)
    }
    pub fn selection(&self) -> Runtime {
        let by_size = self.choices.iter().rev();
        let most = by_size.max_by_key(|choice| choice.sources);
        let most = most.expect("a project without a runtime");
        assert!(most.sources > 0);
        assert!(most.sources <= self.files.len());
        most.runtime
    }
}
