use crate::verdict::Probe;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{REPLAYS, Reply, Step};
use symbiote_engine::{Plan, RUNNER, Snapshot, process};

const RESULT: &str = "SYMBIOTE_RESULT=";
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
pub(crate) const RUN_SECS: u64 = TIMEOUT_SECS + STARTUP_SECS;
const OUTPUT_BYTES_MAX: usize = 256 * 1024;
const CHECK_DIAGNOSTIC_BYTES_MAX: usize = 16 * 1024;
const FAILED_TESTS_MAX: usize = 32;
const FAILED_TEST_FIELD_BYTES_MAX: usize = 256;

pub trait Sandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>>;
}

pub struct Boat;

impl Sandbox for Boat {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        crate::budget::check_start()?;
        process::run(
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
            TIMEOUT_SECS + STARTUP_SECS,
        )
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
    let raw = String::from_utf8(output)?;
    let mut lines = raw.lines().filter_map(|s| s.strip_prefix(RESULT));
    let line = lines.next().context("missing sandbox verdict")?;
    ensure!(lines.next().is_none(), "ambiguous sandbox result");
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
        verdict.timings.len() <= 48
            && verdict.timings.iter().all(|c| matches!(
                c.phase.as_str(),
                "setup" | "check" | "probe" | "guard"
            ) && c.index < 32),
        "invalid sandbox timing"
    );
    Ok(verdict)
}

fn run_once(
    sandbox: &mut impl Sandbox,
    snapshot: &Snapshot,
    config: &serde_json::Value,
) -> Result<ResultSet> {
    let quoted = serde_json::to_string(&config.to_string())?;
    let script = format!(
        "import json\nconfig = json.loads({quoted})\n{}",
        include_str!("runner.py")
    );
    let file = snapshot.path().join(RUNNER);
    fs::write(&file, script)?;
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
        let bytes = fs::read(snapshot.path().join(path))?;
        expected.insert(path.clone(), format!("{:x}", Sha256::digest(bytes)));
    }
    Ok(expected)
}

type Backup = Vec<(String, Option<String>)>;

fn apply_patches(
    snapshot: &Snapshot,
    changes: Vec<symbiote_engine::Patch>,
) -> Result<(Vec<String>, Backup)> {
    let mut paths = Vec::with_capacity(changes.len());
    let mut originals = Vec::with_capacity(changes.len());
    for patched in changes {
        let full = snapshot.path().join(&patched.path);
        let before = if full.try_exists()? {
            Some(fs::read_to_string(&full)?)
        } else {
            None
        };
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&full, patched.contents)?;
        paths.push(patched.path.clone());
        originals.push((patched.path, before));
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

fn neighbor_test_paths(snapshot: &Snapshot, paths: &[String]) -> Vec<String> {
    let mut neighbor_paths: Vec<String> = Vec::new();
    if let Some(np) = snapshot.neighbor_path.as_deref() {
        neighbor_paths.push(np.to_owned());
    }
    for p in paths {
        if neighbor_paths.len() >= 6 {
            break;
        }
        let is_test = p.contains(".test.")
            || p.contains(".spec.")
            || p.ends_with("_test.go")
            || p.ends_with("_test.py")
            || p.ends_with("_test.zig")
            || p.rsplit('/')
                .next()
                .is_some_and(|n| n.starts_with("test_") && n.ends_with(".py"));
        if is_test && !neighbor_paths.contains(p) {
            neighbor_paths.push(p.clone());
            continue;
        }
        for cand in symbiote_engine::neighbor_candidates(p) {
            if neighbor_paths.len() >= 6 {
                break;
            }
            if !neighbor_paths.contains(&cand) && snapshot.path().join(&cand).is_file() {
                neighbor_paths.push(cand);
                break;
            }
        }
    }
    neighbor_paths
}

pub fn quick_check(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    proof: &symbiote_core::Proof,
    edit: &symbiote_core::Edit,
    meter: &mut symbiote_engine::Meter,
) -> Result<Option<serde_json::Value>> {
    let changes = snapshot.patched(plan, edit).context("invalid edit")?;
    let mut quick_mutants: Vec<serde_json::Value> = Vec::new();
    for patch in &changes {
        if quick_mutants.len() >= 3 || !plan.editable.contains_key(&patch.path) {
            continue;
        }
        if let Ok(orig) = fs::read_to_string(snapshot.path().join(&patch.path)) {
            let need = 3 - quick_mutants.len();
            for mutated in symbiote_core::mutant::added_line_mutants(&orig, &patch.contents, need) {
                quick_mutants.push(json!({"path": patch.path, "contents": mutated}));
            }
        }
    }
    let (paths, originals) = apply_patches(snapshot, changes)?;
    let existing = proof
        .claim
        .existing
        .as_ref()
        .map(|file| (file, &proof.claim));
    let mut expected = hashes(snapshot, &paths)?;
    if let Some((file, claim)) = existing {
        expected.insert(file.clone(), format!("{:x}", Sha256::digest(&claim.probe)));
    }
    let neighbor_paths = if existing.is_none() {
        neighbor_test_paths(snapshot, &paths)
    } else {
        Vec::new()
    };
    let config = json!({
        "expected": expected,
        "existing": existing.map(|(file, claim)| (file, &claim.title)),
        "guards": [],
        "guards_only": false,
        "quick_check": true,
        "neighbor_path": neighbor_paths.first().cloned(),
        "neighbor_paths": neighbor_paths,
        "mutants": quick_mutants,
        "recipe": plan.recipe,
        "suite": false,
        "replays": REPLAYS,
        "expect_probe": "pass",
        "probe": &proof.claim.probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    let outcome = run_once(sandbox, snapshot, &config);
    restore_files(snapshot, originals)?;
    let verdict = outcome?;
    let probe_output = verdict
        .probes
        .first()
        .map(Probe::diagnostic)
        .filter(|s| !s.is_empty());
    let probes: [symbiote_core::Observation; REPLAYS] = verdict
        .probes
        .into_iter()
        .map(|p| match existing {
            Some((_, claim)) => p.existing(&claim.title),
            None => p.observe(plan.recipe.runtime),
        })
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("wrong replay count"))?;
    let passed = verdict.checks
        && probes
            .iter()
            .all(|p| *p == symbiote_core::Observation::Pass);
    if passed {
        if verdict.mutant_total > 0 && verdict.mutant_kills == 0 {
            meter.mutant_warning = Some(format!(
                "0 of {} added-line mutations were detected by the probe; verify the patch logic is exercised and not overfitted",
                verdict.mutant_total
            ));
        }
        return Ok(None);
    }
    Ok(Some(json!({
        "prior": {"replace_patch": edit},
        "quick_check": true,
        "checks": verdict.timings,
        "probe_output": probe_output,
        "check_diagnostic": verdict.check_diagnostic,
        "failed_tests": verdict.failed_tests,
    })))
}

fn hardening_commands(plan: &Plan, paths: &[&str]) -> Vec<Vec<String>> {
    let mut cmds = Vec::new();
    let mut needs_mutation = false;
    for &path in paths {
        let is_test = path.contains(".test.")
            || path.contains(".spec.")
            || path.ends_with("_test.go")
            || path.ends_with("_test.py")
            || path.ends_with("_test.zig")
            || path
                .rsplit('/')
                .next()
                .is_some_and(|n| n.starts_with("test_") && n.ends_with(".py"))
            || path.starts_with("tests/")
            || path.contains("/tests/");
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
    cmds
}

pub fn check(
    sandbox: &mut impl Sandbox,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut symbiote_engine::Meter,
) -> Result<Reply> {
    let mut paths = vec![plan.target.clone()];
    let mut originals = vec![];
    let probe = match step {
        Step::Baseline => None,
        Step::Prove(claim) => Some(&claim.probe),
        Step::Verify(candidate) => {
            let (applied, saved) = apply_candidate(snapshot, plan, candidate)?;
            paths = applied;
            originals = saved;
            Some(&candidate.proof.claim.probe)
        }
        _ => bail!("unsupported sandbox action"),
    };
    let existing = match step {
        Step::Prove(claim) => Some(claim),
        Step::Verify(c) => Some(&c.proof.claim),
        _ => None,
    }
    .and_then(|claim| claim.existing.as_ref().map(|file| (file, claim)));
    let mut expected = hashes(snapshot, &paths)?;
    if let Some((file, claim)) = existing {
        ensure!(
            !plan.retain_regression
                && plan.context.contains(file)
                && !paths.contains(file)
                && fs::read_to_string(snapshot.path().join(file))? == claim.probe,
            "changed original test"
        );
        expected.insert(file.clone(), format!("{:x}", Sha256::digest(&claim.probe)));
    }
    let guards_only = matches!(step, Step::Baseline) && !plan.guards.is_empty();
    let mut verify_recipe = plan.recipe.clone();
    if matches!(step, Step::Verify(_)) && meter.fast_rebase {
        if verify_recipe.checks.len() > 1 {
            verify_recipe.checks.truncate(1);
        }
        if existing.is_none() {
            let neighbors = neighbor_test_paths(snapshot, &paths);
            if !neighbors.is_empty() {
                let refs: Vec<&str> = neighbors.iter().map(String::as_str).collect();
                for cmd in hardening_commands(plan, &refs) {
                    if !verify_recipe.checks.contains(&cmd) {
                        verify_recipe.checks.push(cmd);
                    }
                }
            }
        }
    }
    let hardening_patches = match step {
        Step::Verify(candidate) => snapshot
            .patched(plan, &candidate.edit)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| plan.hardening.contains_key(&p.path))
            .collect::<Vec<_>>(),
        _ => vec![],
    };
    if !hardening_patches.is_empty()
        && let Some(cmd) = &plan.mutation_verify
        && !verify_recipe.checks.contains(cmd)
    {
        verify_recipe.checks.push(cmd.clone());
    }
    let expect_probe = match step {
        Step::Prove(_) => Some("fail"),
        Step::Verify(_) => Some("pass"),
        _ => None,
    };
    let config = json!({
        "expected": expected,
        "existing": existing.map(|(file, claim)| (file, &claim.title)),
        "guards": plan.guards.iter().map(|(_, c)| &c.probe).collect::<Vec<_>>(),
        "guards_only": guards_only,
        "recipe": verify_recipe,
        "suite": !matches!(step, Step::Prove(_)) && !guards_only,
        "replays": REPLAYS,
        "expect_probe": expect_probe,
        "probe": probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    let outcome = run_once(sandbox, snapshot, &config);
    if let Step::Verify(candidate) = step {
        restore_snapshot(snapshot, plan, originals, candidate)?;
    }
    let verdict = outcome?;
    meter.checks = verdict.timings;
    let run_guards = guards_only
        || (!matches!(step, Step::Prove(_)) && (verdict.checks || verdict.suite_only_fail));
    ensure!(
        verdict.guards.len() == if run_guards { plan.guards.len() } else { 0 },
        "incomplete guard replay"
    );
    let mut broken = None;
    let mut valid = true;
    for ((id, claim), probe) in plan.guards.iter().zip(verdict.guards) {
        use symbiote_core::Observation;
        let label = match probe.observe(plan.recipe.runtime) {
            Observation::Pass => "pass",
            Observation::Assertion(_) => {
                broken.get_or_insert(claim);
                "failed"
            }
            Observation::Other => {
                valid = false;
                "invalid"
            }
        };
        meter.guards.insert(*id, label.to_owned());
    }
    let mut checks = verdict.checks && valid && broken.is_none();
    if matches!(step, Step::Baseline) {
        ensure!(verdict.probes.is_empty(), "unexpected probe");
        if !guards_only {
            let observed = if verdict.checks {
                (vec![], false)
            } else if verdict.suite_only_fail {
                (verdict.failed_tests.clone(), false)
            } else {
                (vec![], true)
            };
            meter.baseline_observed = Some(observed);
        }
        if valid && let Some(claim) = broken {
            return Ok(Reply::Recurrence(claim.clone()));
        }
        if !checks && !guards_only {
            let candidates = verdict.failure.into_iter().chain(verdict.failed_tests);
            for [path, title] in candidates {
                if plan.context.contains(&path)
                    && !title.is_empty()
                    && title.len() <= 160
                    && !title.chars().any(char::is_control)
                    && let Ok(probe) = fs::read_to_string(snapshot.path().join(&path))
                    && probe.len() <= symbiote_engine::PROBE_BYTES_MAX
                    && probe.contains(&title)
                {
                    return Ok(Reply::Recurrence(symbiote_core::Claim {
                        title,
                        probe,
                        existing: Some(path),
                        kind: None,
                        severity: None,
                        claim: None,
                        evidence: None,
                    }));
                }
            }
        }
        return Ok(Reply::Baseline(checks));
    }
    let probe_output = verdict
        .probes
        .first()
        .map(Probe::diagnostic)
        .filter(|s| !s.is_empty());
    let probes: [symbiote_core::Observation; REPLAYS] = verdict
        .probes
        .into_iter()
        .map(|p| match existing {
            Some((_, claim)) => p.existing(&claim.title),
            None => p.observe(plan.recipe.runtime),
        })
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("wrong replay count"))?;
    if matches!(step, Step::Prove(_)) {
        if probe_output.is_some() || verdict.check_diagnostic.is_some() {
            meter.correction = Some(json!({
                "probe": probe_output,
                "check_diagnostic": verdict.check_diagnostic,
                "failed_tests": verdict.failed_tests,
                "failed_guard": serde_json::Value::Null,
            }));
        }
        ensure!(verdict.checks, "sandbox preparation failed");
        return Ok(Reply::Prove(probes));
    }
    let mut effective_failed = verdict.failed_tests.clone();
    let mut effective_diag = verdict.check_diagnostic.clone();
    if let Step::Verify(candidate) = step
        && !checks
        && verdict.suite_only_fail
        && valid
        && broken.is_none()
        && probes
            .iter()
            .all(|p| *p == symbiote_core::Observation::Pass)
    {
        let (before_failures, unparsed) = if let Some(cached) = &meter.baseline_before {
            (cached.clone(), false)
        } else {
            let base_expected = hashes(snapshot, std::slice::from_ref(&plan.target))?;
            let base_cfg = json!({
                "expected": base_expected,
                "existing": serde_json::Value::Null,
                "guards": [],
                "guards_only": false,
                "recipe": plan.recipe,
                "suite": true,
                "replays": 0,
                "probe": serde_json::Value::Null,
                "probe_path": snapshot.probe_path,
                "target": plan.target,
            });
            let unmod = run_once(sandbox, snapshot, &base_cfg)?;
            let observed = if unmod.checks {
                (vec![], false)
            } else if unmod.suite_only_fail {
                (unmod.failed_tests, false)
            } else {
                (vec![], true)
            };
            meter.baseline_observed = Some(observed.clone());
            observed
        };
        if !unparsed {
            let newly_broken: Vec<[String; 2]> = verdict
                .failed_tests
                .iter()
                .filter(|t| !before_failures.contains(t))
                .cloned()
                .collect();
            if newly_broken.is_empty() {
                checks = true;
                meter.differential_pass = true;
                effective_failed.clear();
                effective_diag = None;
            } else {
                let mut failing_files: Vec<String> = Vec::new();
                for [file, _] in &newly_broken {
                    if !failing_files.contains(file)
                        && snapshot.path().join(file).is_file()
                        && failing_files.len() < 6
                    {
                        failing_files.push(file.clone());
                    }
                }
                let targeted_cmds = if !failing_files.is_empty()
                    && failing_files.len()
                        == newly_broken
                            .iter()
                            .map(|[f, _]| f)
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                    && matches!(
                        plan.recipe.runtime,
                        symbiote_engine::Runtime::Bun
                            | symbiote_engine::Runtime::Node
                            | symbiote_engine::Runtime::Python
                            | symbiote_engine::Runtime::Go
                            | symbiote_engine::Runtime::Zig
                    ) {
                    let refs: Vec<&str> = failing_files.iter().map(String::as_str).collect();
                    let cmds = hardening_commands(plan, &refs);
                    if cmds != plan.recipe.checks {
                        Some(cmds)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let mut recheck_recipe = plan.recipe.clone();
                if let Some(cmds) = targeted_cmds {
                    recheck_recipe.checks = cmds;
                }
                let (recheck_paths, recheck_originals) =
                    apply_candidate(snapshot, plan, candidate)?;
                let recheck_expected = hashes(snapshot, &recheck_paths)?;
                let recheck_cfg = json!({
                    "expected": recheck_expected,
                    "existing": serde_json::Value::Null,
                    "guards": [],
                    "guards_only": false,
                    "recipe": recheck_recipe,
                    "suite": true,
                    "replays": 0,
                    "probe": serde_json::Value::Null,
                    "probe_path": snapshot.probe_path,
                    "target": plan.target,
                });
                let again = run_once(sandbox, snapshot, &recheck_cfg);
                restore_snapshot(snapshot, plan, recheck_originals, candidate)?;
                let again = again?;
                if again.checks {
                    checks = true;
                    meter.differential_pass = true;
                    effective_failed.clear();
                    effective_diag = None;
                } else if again.suite_only_fail {
                    let persistent: Vec<[String; 2]> = newly_broken
                        .into_iter()
                        .filter(|t| again.failed_tests.contains(t))
                        .collect();
                    if persistent.is_empty() {
                        checks = true;
                        meter.differential_pass = true;
                        effective_failed.clear();
                        effective_diag = None;
                    } else {
                        effective_failed = persistent;
                        if again.check_diagnostic.is_some() {
                            effective_diag = again.check_diagnostic;
                        }
                    }
                } else if again.check_diagnostic.is_some() {
                    effective_diag = again.check_diagnostic;
                }
            }
        }
    }
    if checks
        && probes
            .iter()
            .all(|p| *p == symbiote_core::Observation::Pass)
        && !hardening_patches.is_empty()
    {
        let h_refs: Vec<&str> = hardening_patches.iter().map(|p| p.path.as_str()).collect();
        let mut mutant_recipe = plan.recipe.clone();
        mutant_recipe.checks = hardening_commands(plan, &h_refs);
        let (h_paths, h_originals) = apply_patches(snapshot, hardening_patches)?;
        let h_expected = hashes(snapshot, &h_paths)?;
        let mutant_cfg = json!({
            "expected": h_expected,
            "existing": serde_json::Value::Null,
            "guards": [],
            "guards_only": false,
            "recipe": mutant_recipe,
            "suite": true,
            "replays": 0,
            "probe": serde_json::Value::Null,
            "probe_path": snapshot.probe_path,
            "target": plan.target,
        });
        let mutant = run_once(sandbox, snapshot, &mutant_cfg);
        restore_files(snapshot, h_originals)?;
        let mutant = mutant?;
        if mutant.checks {
            checks = false;
            effective_diag =
                Some("hardening edit did not fail when production edit was reverted".into());
        }
    }
    let failed_guard = broken.map(|claim| claim.title.as_str());
    if (!checks
        || probes
            .iter()
            .any(|p| *p != symbiote_core::Observation::Pass))
        && (probe_output.is_some()
            || effective_diag.is_some()
            || !effective_failed.is_empty()
            || failed_guard.is_some())
    {
        meter.correction = Some(json!({
            "probe": probe_output,
            "check_diagnostic": effective_diag,
            "failed_tests": effective_failed,
            "failed_guard": failed_guard,
        }));
    }
    Ok(Reply::Verify { checks, probes })
}
