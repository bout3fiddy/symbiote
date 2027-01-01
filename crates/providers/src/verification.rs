mod differential;
mod quick;
mod verify;

use crate::Probe;
use crate::machine::script_with_secs;
use crate::sandbox::{OUTPUT_BYTES_MAX, Sandbox};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use symbiote_core::schedule::Reach;
use symbiote_core::{Proof, REPLAYS};
use symbiote_engine::{Check, Plan, RUNNER, Recipe, SOURCE_BYTES_MAX, Snapshot, bounded};

pub use differential::known_failures;
pub use verify::check;
pub(crate) use verify::{commands, observed, observed_with_secs};

const RESULT: &str = "SYMBIOTE_RESULT=";
const CHECK_DIAGNOSTIC_BYTES_MAX: usize = 16 * 1024;
const FAILED_TESTS_MAX: usize = 128;
const FAILED_TEST_FIELD_BYTES_MAX: usize = 256;
const TIMINGS_MAX: usize = symbiote_engine::CHECKS_MAX;
const TIMING_SLOTS_MAX: usize = TIMINGS_MAX;
const RUNNER_BYTES_MAX: usize = 16 * 1024 * 1024;
const HASH_HEX_BYTES: usize = 64;
const EXPECTED_BYTES_MAX: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultSet {
    #[serde(default)]
    check_diagnostic: Option<String>,
    #[serde(default)]
    failed_tests: Vec<[String; 2]>,
    #[serde(default)]
    suite_only_fail: bool,
    stopped: Option<usize>,
    checks: bool,
    probes: Vec<Probe>,
    #[serde(default)]
    extra: Vec<[Probe; REPLAYS]>,
    timings: Vec<Check>,
    guards: Vec<Probe>,
    #[serde(skip)]
    ran: Vec<Vec<String>>,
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
    ensure!(verdict.probes.len() <= REPLAYS, "too many probe runs");
    Ok(verdict)
}

pub fn reach(project: &Recipe, ran: &Recipe, is_suite: bool) -> Reach {
    assert_eq!(project.runtime, ran.runtime);
    let (project, ran) = (project.patient().checks, ran.patient().checks);
    let kind = match project.last() {
        _ if !is_suite => Reach::Probe,
        Some(suite) if ran.contains(suite) => Reach::Whole,
        _ => Reach::Named,
    };
    assert_eq!(kind == Reach::Probe, !is_suite);
    kind
}

fn run_once(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    config: &serde_json::Value,
    reach: Reach,
) -> Result<ResultSet> {
    assert!(config.is_object());
    assert!(config["expected"].is_object());
    run_once_with_secs(sandbox, (plan, snapshot), config, reach, None)
}

fn run_once_with_secs(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    config: &serde_json::Value,
    reach: Reach,
    deadline_secs: Option<u64>,
) -> Result<ResultSet> {
    assert!(config.is_object());
    assert!(config["expected"].is_object());
    assert!(config["recipe"].is_object());
    let script = script_with_secs(config, deadline_secs)?;
    ensure!(
        script.len() <= RUNNER_BYTES_MAX,
        "oversized runner configuration"
    );
    let file = snapshot.path().join(RUNNER);
    assert_eq!(file.parent(), Some(snapshot.path()));
    let mut runner = fs::File::create_new(&file)?;
    let write = std::io::Write::write_all(&mut runner, script.as_bytes());
    drop(runner);
    if let Err(error) = write {
        fs::remove_file(file)?;
        return Err(error.into());
    }
    let output = sandbox.run_for(plan, snapshot.path(), reach);
    fs::remove_file(file)?;
    let seen = results(output?)?;
    let due = seen.checks || seen.suite_only_fail;
    let extra = config["extra"].as_array();
    if let Some(nr) = seen.stopped {
        ensure!(
            !due && nr > 0
                && nr <= extra.map_or(0, Vec::len)
                && seen.probes.last().is_some_and(|p| p.timed_out),
            "invalid stopped test"
        );
    }
    ensure!(
        seen.extra.len() == extra.filter(|_| seen.stopped.is_none()).map_or(0, Vec::len),
        "incomplete probe batch"
    );
    Ok(seen)
}

fn hashes(
    snapshot: &Snapshot,
    paths: &[String],
) -> Result<std::collections::BTreeMap<String, String>> {
    let mut expected = std::collections::BTreeMap::new();
    for path in paths {
        let bytes = bounded(&snapshot.path().join(path), EXPECTED_BYTES_MAX)?;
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
            Some(String::from_utf8(bounded(&full, EXPECTED_BYTES_MAX)?)?)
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
    let changes = snapshot
        .patched(plan, &candidate.edit)
        .context("invalid edit")?;
    assert!(changes.len() <= plan.files_max(candidate.edit.bugs()));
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

const NEIGHBORS_MAX: usize = symbiote_engine::NEIGHBORS_MAX;
const _: () = {
    assert!(REPLAYS <= TIMING_SLOTS_MAX);
    assert!(TIMING_SLOTS_MAX <= TIMINGS_MAX);
    assert!(NEIGHBORS_MAX <= TIMING_SLOTS_MAX);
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

pub(crate) fn proofs(proof: &Proof) -> impl Iterator<Item = &Proof> {
    assert!(!proof.failure.is_empty());
    assert!(proof.rest.iter().all(|one| one.proof.rest.is_empty()));
    std::iter::once(proof).chain(proof.rest.iter().map(|one| &one.proof))
}

pub(crate) fn probe_of<'a>(
    plan: &'a Plan,
    claim: Option<&'a symbiote_core::Claim>,
) -> Result<(&'a String, Vec<String>)> {
    let recipe = &plan.recipe;
    let own = claim.and_then(|claim| Some((claim.existing.as_ref()?, &claim.title)));
    let Some((path, title)) = own else {
        return Ok((&recipe.probe_path, recipe.probe_command.clone()));
    };
    let command = recipe.test_command(path, Some(title));
    let command = command.context("invalid test selection")?;
    assert!(recipe.is_test(path));
    assert!(!command.is_empty());
    Ok((path, command))
}

fn existing_test<'a>(
    plan: &'a Plan,
    snapshot: &Snapshot,
    claim: Option<&'a symbiote_core::Claim>,
) -> Result<Option<Existing<'a>>> {
    let Some(claim) = claim.filter(|claim| claim.existing.is_some()) else {
        return Ok(None);
    };
    let (path, command) = probe_of(plan, Some(claim))?;
    let title = &claim.title;
    ensure!(
        (plan.context.contains(path) || plan.hardening.contains_key(path))
            && bounded(&snapshot.path().join(path), SOURCE_BYTES_MAX)? == claim.probe.as_bytes(),
        "changed original test"
    );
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

fn observations(
    probes: &[Probe],
    claim: &symbiote_core::Claim,
    plan: &Plan,
) -> [symbiote_core::Observation; REPLAYS] {
    assert!(!claim.probe.is_empty());
    assert!(claim.existing.is_none() || !claim.title.is_empty());
    assert!(probes.len() <= REPLAYS);
    std::array::from_fn(|at| match probes.get(at) {
        None => symbiote_core::Observation::TimedOut,
        Some(probe) if claim.existing.is_some() => probe.existing(&claim.title),
        Some(probe) => probe.observe(plan.recipe.runtime),
    })
}

impl ResultSet {
    fn observations(
        &mut self,
        claim: &symbiote_core::Claim,
        plan: &Plan,
    ) -> Result<[symbiote_core::Observation; REPLAYS]> {
        let probes = std::mem::take(&mut self.probes);
        ensure!(
            probes.len() == REPLAYS || probes.last().is_some_and(|p| p.timed_out),
            "wrong replay count"
        );
        assert!(self.probes.is_empty());
        assert!(!probes.is_empty());
        Ok(observations(&probes, claim, plan))
    }

    fn name_tests(&mut self, plan: &Plan) {
        assert!(self.timings.len() <= TIMINGS_MAX);
        for path in &plan.missed_tests {
            let command = plan.recipe.test_command(path, None);
            let at = self
                .ran
                .iter()
                .position(|ran| Some(ran) == command.as_ref());
            let is_it = |check: &&mut Check| check.phase == "check" && Some(check.index) == at;
            for check in self.timings.iter_mut().filter(is_it) {
                let named = check.test.get_or_insert_with(|| path.clone());
                assert!(!named.is_empty());
            }
        }
    }

    fn failed_at(&self) -> Option<usize> {
        let failed = |check: &&Check| check.phase == "check" && check.code != 0;
        let last = self.timings.iter().rfind(failed);
        let at = last.map(|check| check.index).filter(|_| !self.checks);
        assert!(self.timings.len() <= TIMINGS_MAX);
        at.filter(|at| *at < self.ran.len())
    }

    fn baseline(&self) -> Option<Vec<[String; 2]>> {
        assert!(self.failed_tests.len() <= FAILED_TESTS_MAX);
        assert!(
            self.failed_tests
                .iter()
                .flatten()
                .all(|part| !part.is_empty())
        );
        match (self.checks, self.suite_only_fail) {
            (true, _) => Some(vec![]),
            (_, true) => Some(self.failed_tests.clone()),
            _ => None,
        }
    }
}
