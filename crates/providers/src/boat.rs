mod differential;
mod quick;
mod verify;

use crate::verdict::Probe;
use anyhow::{Context, Result, ensure};
pub use quick::quick_check;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::REPLAYS;
use symbiote_engine::{Plan, RUNNER, SOURCE_BYTES_MAX, Snapshot, bounded, process};

pub use verify::check;

const RESULT: &str = "SYMBIOTE_RESULT=";
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
pub(crate) const RUN_SECS: u64 = TIMEOUT_SECS + STARTUP_SECS;
const OUTPUT_BYTES_MAX: usize = 256 * 1024;
const CHECK_DIAGNOSTIC_BYTES_MAX: usize = 16 * 1024;
const FAILED_TESTS_MAX: usize = 32;
const FAILED_TEST_FIELD_BYTES_MAX: usize = 256;
const TIMINGS_MAX: usize = 48;
const TIMING_SLOTS_MAX: usize = 32;
const RUNNER_BYTES_MAX: usize = 16 * 1024 * 1024;
const HASH_HEX_BYTES: usize = 64;

pub trait Sandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>>;
}

pub struct Boat;

impl Sandbox for Boat {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        crate::budget::check_start()?;
        assert!(Path::new(RUNNER).is_relative());
        assert_eq!(Path::new(RUNNER).components().count(), 1);
        let output = process::run(
            Command::new("boat")
                .args([
                    "run",
                    "--no-env",
                    "--no-update",
                    "--type",
                    "default",
                    "--push",
                ])
                .arg(root)
                .args([
                    "--timeout",
                    &TIMEOUT_SECS.to_string(),
                    "--",
                    "python3",
                    "-I",
                    RUNNER,
                ]),
            vec![],
            OUTPUT_BYTES_MAX,
            RUN_SECS,
        )?;
        assert!(output.len() <= OUTPUT_BYTES_MAX);
        Ok(output)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultSet {
    #[serde(default)]
    failure: Option<[String; 2]>,
    #[serde(default)]
    check_diagnostic: Option<String>,
    #[serde(default)]
    failed_tests: Vec<[String; 2]>,
    #[serde(default)]
    suite_only_fail: bool,
    #[serde(default)]
    mutant_total: u32,
    #[serde(default)]
    mutant_kills: u32,
    checks: bool,
    probes: Vec<Probe>,
    timings: Vec<symbiote_engine::Check>,
    guards: Vec<Probe>,
}

fn results(output: Vec<u8>) -> Result<ResultSet> {
    ensure!(output.len() <= OUTPUT_BYTES_MAX, "oversized sandbox output");
    let raw = String::from_utf8(output)?;
    let mut lines = raw.lines().filter_map(|s| s.strip_prefix(RESULT));
    let line = lines.next().context("missing sandbox verdict")?;
    ensure!(lines.next().is_none(), "ambiguous sandbox result");
    assert!(line.len() <= OUTPUT_BYTES_MAX - RESULT.len());
    let verdict: ResultSet =
        serde_json::from_str(line).map_err(|_| anyhow::anyhow!("invalid sandbox result"))?;
    ensure!(
        verdict
            .check_diagnostic
            .as_ref()
            .is_none_or(|s| s.len() <= CHECK_DIAGNOSTIC_BYTES_MAX),
        "oversized check diagnostic"
    );
    ensure!(
        verdict.failed_tests.len() <= FAILED_TESTS_MAX
            && verdict.failed_tests.iter().all(|[a, b]| {
                !a.is_empty()
                    && !b.is_empty()
                    && a.len() <= FAILED_TEST_FIELD_BYTES_MAX
                    && b.len() <= FAILED_TEST_FIELD_BYTES_MAX
                    && !a.chars().any(char::is_control)
                    && !b.chars().any(char::is_control)
            }),
        "invalid failed test list"
    );
    ensure!(
        verdict.timings.len() <= TIMINGS_MAX
            && verdict.timings.iter().all(|c| matches!(
                c.phase.as_str(),
                "setup" | "check" | "probe" | "guard"
            ) && c.index < TIMING_SLOTS_MAX),
        "invalid sandbox timing"
    );
    ensure!(
        verdict.mutant_total as usize <= MUTANTS_MAX,
        "unexpected mutant count"
    );
    ensure!(
        verdict.mutant_kills <= verdict.mutant_total,
        "inconsistent mutant count"
    );
    ensure!(verdict.probes.len() <= REPLAYS, "too many probe runs");
    Ok(verdict)
}

fn run_once(
    sandbox: &mut impl Sandbox,
    snapshot: &Snapshot,
    config: &serde_json::Value,
) -> Result<ResultSet> {
    assert!(config.is_object());
    assert!(config["expected"].is_object());
    assert!(config["recipe"].is_object());
    let quoted = serde_json::to_string(&config.to_string())?;
    ensure!(
        quoted.len() <= RUNNER_BYTES_MAX - include_str!("runner.py").len() - 64,
        "oversized runner configuration"
    );
    let script = format!(
        "import json\nconfig = json.loads({quoted})\n{}",
        include_str!("runner.py")
    );
    let file = snapshot.path().join(RUNNER);
    assert!(script.len() <= RUNNER_BYTES_MAX);
    assert_eq!(file.parent(), Some(snapshot.path()));
    let mut runner = fs::File::create_new(&file)?;
    let write = std::io::Write::write_all(&mut runner, script.as_bytes());
    drop(runner);
    if let Err(error) = write {
        fs::remove_file(file)?;
        return Err(error.into());
    }
    let output = sandbox.run(snapshot.path());
    fs::remove_file(file)?;
    results(output?)
}

fn hashes(
    snapshot: &Snapshot,
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, String>> {
    let mut expected = std::collections::BTreeMap::new();
    for path in paths {
        let bytes = bounded(&snapshot.path().join(path), SOURCE_BYTES_MAX * 2)?;
        let hash = format!("{:x}", Sha256::digest(bytes));
        assert_eq!(hash.len(), HASH_HEX_BYTES);
        ensure!(
            expected.insert(path.clone(), hash).is_none(),
            "duplicate verification path"
        );
    }
    assert_eq!(expected.len(), paths.len());
    assert!(paths.iter().all(|path| expected.contains_key(path)));
    Ok(expected)
}

type Backup = Vec<(String, Option<String>)>;

fn apply_patches(
    snapshot: &Snapshot,
    changes: Vec<symbiote_engine::Patch>,
) -> Result<(Vec<String>, Backup)> {
    ensure!(!changes.is_empty(), "no changes");
    let count = changes.len();
    let mut paths = Vec::with_capacity(count);
    let mut originals = Vec::with_capacity(changes.len());
    for patched in &changes {
        let full = snapshot.path().join(&patched.path);
        let before = if full.try_exists()? {
            Some(String::from_utf8(bounded(&full, SOURCE_BYTES_MAX)?)?)
        } else {
            None
        };
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        paths.push(patched.path.clone());
        originals.push((patched.path.clone(), before));
    }
    assert_eq!(originals.len(), count);
    assert_eq!(paths.len(), count);
    for (index, patched) in changes.into_iter().enumerate() {
        assert_eq!(originals[index].0, patched.path);
        assert_eq!(paths[index], patched.path);
        if let Err(error) = fs::write(snapshot.path().join(patched.path), patched.contents) {
            originals.truncate(index + 1);
            restore_files(snapshot, originals)?;
            return Err(error.into());
        }
    }
    Ok((paths, originals))
}

fn apply_candidate(
    snapshot: &Snapshot,
    plan: &Plan,
    candidate: &symbiote_core::Candidate,
) -> Result<(Vec<String>, Backup)> {
    let changes = snapshot.changes(plan, candidate).context("invalid edit")?;
    apply_patches(snapshot, changes)
}

fn restore_files(snapshot: &Snapshot, originals: Backup) -> Result<()> {
    for (path, before) in originals.into_iter().rev() {
        let full = snapshot.path().join(&path);
        match before {
            Some(text) => fs::write(full, text)?,
            None => {
                if full.try_exists()? {
                    fs::remove_file(full)?;
                }
            }
        }
    }
    Ok(())
}

fn restore_snapshot(
    snapshot: &Snapshot,
    plan: &Plan,
    originals: Backup,
    candidate: &symbiote_core::Candidate,
) -> Result<()> {
    restore_files(snapshot, originals)?;
    ensure!(
        snapshot.patched(plan, &candidate.edit).is_some(),
        "invalid edit"
    );
    Ok(())
}

const NEIGHBORS_MAX: usize = 6;
const MUTANTS_MAX: usize = 3;
const _: () = {
    assert!(RUN_SECS > TIMEOUT_SECS);
    assert!(STARTUP_SECS < TIMEOUT_SECS);
    assert!(REPLAYS <= TIMING_SLOTS_MAX);
    assert!(TIMING_SLOTS_MAX <= TIMINGS_MAX);
    assert!(MUTANTS_MAX <= TIMING_SLOTS_MAX);
    assert!(NEIGHBORS_MAX <= TIMING_SLOTS_MAX);
    assert!(include_str!("runner.py").len() + 64 < RUNNER_BYTES_MAX);
    assert!(RESULT.len() < OUTPUT_BYTES_MAX);
    assert!(CHECK_DIAGNOSTIC_BYTES_MAX < OUTPUT_BYTES_MAX);
    assert!(REPLAYS > 1);
    assert!(FAILED_TESTS_MAX * 2 * FAILED_TEST_FIELD_BYTES_MAX < OUTPUT_BYTES_MAX);
};

fn test_filename(path: &str) -> bool {
    path.contains(".test.")
        || path.contains(".spec.")
        || path.ends_with("_test.go")
        || path.ends_with("_test.py")
        || path.ends_with("_test.zig")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|n| n.starts_with("test_") && n.ends_with(".py"))
}

fn hardening_commands(plan: &Plan, paths: &[&str]) -> Vec<Vec<String>> {
    let mut cmds = Vec::new();
    let mut needs_mutation = false;
    for &path in paths {
        let is_test = test_filename(path) || path.starts_with("tests/") || path.contains("/tests/");
        if is_test {
            let cmd = match plan.recipe.runtime {
                symbiote_engine::Runtime::Bun => {
                    vec!["bun".into(), "test".into(), format!("./{path}")]
                }
                symbiote_engine::Runtime::Node => {
                    vec!["node".into(), "--test".into(), format!("./{path}")]
                }
                symbiote_engine::Runtime::Python => vec![
                    "python3".into(),
                    "-m".into(),
                    "pytest".into(),
                    "-q".into(),
                    format!("./{path}"),
                ],
                symbiote_engine::Runtime::Go => {
                    let pkg = path
                        .rsplit_once('/')
                        .map_or_else(|| ".".into(), |(d, _)| format!("./{d}"));
                    vec!["go".into(), "test".into(), "-count=1".into(), pkg]
                }
                symbiote_engine::Runtime::Zig => {
                    vec!["zig".into(), "test".into(), format!("./{path}")]
                }
                symbiote_engine::Runtime::Rust => plan
                    .recipe
                    .checks
                    .first()
                    .cloned()
                    .unwrap_or_else(|| vec!["cargo".into(), "test".into(), "--quiet".into()]),
                symbiote_engine::Runtime::Custom => {
                    needs_mutation = true;
                    continue;
                }
            };
            if !cmds.contains(&cmd) {
                cmds.push(cmd);
            }
        } else {
            needs_mutation = true;
        }
    }
    if needs_mutation
        && let Some(cmd) = &plan.mutation_verify
        && !cmds.contains(cmd)
    {
        cmds.push(cmd.clone());
    }
    if cmds.is_empty() {
        if let Some(cmd) = &plan.mutation_verify {
            cmds.push(cmd.clone());
        } else {
            cmds.extend(plan.recipe.checks.clone());
        }
    }
    assert!(cmds.len() <= (paths.len() + 1).max(plan.recipe.checks.len()));
    assert!(
        !needs_mutation
            || plan
                .mutation_verify
                .as_ref()
                .is_none_or(|cmd| cmds.contains(cmd))
    );
    cmds
}

impl ResultSet {
    fn observations(
        &mut self,
        claim: &symbiote_core::Claim,
        plan: &Plan,
    ) -> Result<[symbiote_core::Observation; REPLAYS]> {
        let count = self.probes.len();
        let values = std::mem::take(&mut self.probes)
            .into_iter()
            .map(|probe| {
                if claim.existing.is_some() {
                    probe.existing(&claim.title)
                } else {
                    probe.observe(plan.recipe.runtime)
                }
            })
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| anyhow::anyhow!("wrong replay count"))?;
        assert!(self.probes.is_empty());
        assert_eq!(count, REPLAYS);
        Ok(values)
    }

    fn baseline(&self) -> (Vec<[String; 2]>, bool) {
        let result = if self.checks {
            (vec![], false)
        } else if self.suite_only_fail {
            (self.failed_tests.clone(), false)
        } else {
            (vec![], true)
        };
        let (failed, unknown) = &result;
        assert!(!*unknown || failed.is_empty());
        assert!(!self.checks || failed.is_empty());
        assert!(failed.is_empty() || self.suite_only_fail);
        result
    }
}
