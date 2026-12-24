mod differential;
mod quick;
mod verify;

use crate::Probe;
use crate::sandbox::{OUTPUT_BYTES_MAX, Sandbox};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use symbiote_core::REPLAYS;
use symbiote_engine::{Plan, RUNNER, SOURCE_BYTES_MAX, Snapshot, bounded};

pub use differential::known_failures;
pub use quick::trial;
pub use verify::{check, experiment};

const RESULT: &str = "SYMBIOTE_RESULT=";
const CHECK_DIAGNOSTIC_BYTES_MAX: usize = 16 * 1024;
const RECORDING_BYTES_MAX: usize = 8 * 1024;
const FAILED_TESTS_MAX: usize = 32;
const FAILED_TEST_FIELD_BYTES_MAX: usize = 256;
const TIMINGS_MAX: usize = 48;
const TIMING_SLOTS_MAX: usize = 32;
const RUNNER_BYTES_MAX: usize = 16 * 1024 * 1024;
const HASH_HEX_BYTES: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultSet {
    #[serde(default)]
    check_diagnostic: Option<String>,
    #[serde(default)]
    failed_tests: Vec<[String; 2]>,
    #[serde(default)]
    suite_only_fail: bool,
    #[serde(default)]
    recording: Option<String>,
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
        verdict
            .recording
            .as_ref()
            .is_none_or(|s| s.len() <= RECORDING_BYTES_MAX),
        "oversized recording"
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
    assert!(changes.len() <= plan.max_files + usize::from(plan.retain_regression));
    apply_patches(snapshot, changes)
}

fn restore_files(snapshot: &Snapshot, originals: Backup) -> Result<()> {
    for (path, before) in originals.into_iter().rev() {
        let full = snapshot.path().join(&path);
        assert!(full.starts_with(snapshot.path()));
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
    assert!(!originals.is_empty());
    restore_files(snapshot, originals)?;
    ensure!(
        snapshot.patched(plan, &candidate.edit).is_some(),
        "invalid edit"
    );
    Ok(())
}

const NEIGHBORS_MAX: usize = 8;
const _: () = {
    assert!(REPLAYS <= TIMING_SLOTS_MAX);
    assert!(TIMING_SLOTS_MAX <= TIMINGS_MAX);
    assert!(NEIGHBORS_MAX <= TIMING_SLOTS_MAX);
    assert!(include_str!("runner.py").len() + 64 < RUNNER_BYTES_MAX);
    assert!(RESULT.len() < OUTPUT_BYTES_MAX);
    assert!(CHECK_DIAGNOSTIC_BYTES_MAX < OUTPUT_BYTES_MAX);
    assert!(REPLAYS > 1);
    assert!(FAILED_TESTS_MAX * 2 * FAILED_TEST_FIELD_BYTES_MAX < OUTPUT_BYTES_MAX);
};

#[derive(serde::Serialize)]
struct Existing<'a> {
    path: &'a str,
    title: &'a str,
    command: Vec<String>,
}

fn existing_test<'a>(
    plan: &Plan,
    snapshot: &Snapshot,
    claim: Option<&'a symbiote_core::Claim>,
) -> Result<Option<Existing<'a>>> {
    let Some(claim) = claim else {
        return Ok(None);
    };
    let Some(path) = claim.existing.as_ref() else {
        return Ok(None);
    };
    let title = &claim.title;
    let command = plan
        .recipe
        .test_command(path, Some(title))
        .context("invalid test selection")?;
    ensure!(
        !plan.retain_regression
            && plan.context.contains(path)
            && bounded(
                &snapshot.path().join(path),
                symbiote_engine::PROBE_BYTES_MAX
            )? == claim.probe.as_bytes(),
        "changed original test"
    );
    assert!(plan.recipe.runtime.is_test(path));
    assert!(!command.is_empty());
    assert!(!title.is_empty());
    Ok(Some(Existing {
        path,
        title,
        command,
    }))
}

fn hardening_commands(plan: &Plan, paths: &[&str]) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut needs_mutation = false;
    for &path in paths {
        let Some(command) = plan.recipe.test_command(path, None) else {
            needs_mutation = true;
            continue;
        };
        if !commands.contains(&command) {
            commands.push(command);
        }
    }
    if (needs_mutation || commands.is_empty())
        && let Some(command) = &plan.mutation_verify
        && !commands.contains(command)
    {
        commands.push(command.clone());
    }
    if commands.is_empty() {
        commands.clone_from(&plan.recipe.checks);
    }
    assert!(commands.len() <= (paths.len() + 1).max(plan.recipe.checks.len()));
    assert!(commands.iter().all(|args| !args.is_empty()));
    assert!(
        !needs_mutation
            || plan
                .mutation_verify
                .as_ref()
                .is_none_or(|cmd| commands.contains(cmd))
    );
    commands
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
