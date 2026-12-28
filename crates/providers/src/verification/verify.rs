use super::{
    NEIGHBORS_MAX, ResultSet, Sandbox, TIMINGS_MAX, apply_candidate, apply_patches,
    hardening_commands, hashes, quick, restore_files, restore_snapshot, run_once,
};
use crate::Probe;
use crate::inference::shown;
use crate::sandbox::Unavailable;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Instant;
use symbiote_core::{Candidate, Claim, Observation};
use symbiote_core::{REPLAYS, Reply, Step};
use symbiote_engine::process::KILLED;
use symbiote_engine::{Check, Patch, STALE, Sheet};
use symbiote_engine::{Plan, Recipe, Snapshot};

use super::differential::{Differential, check_hardening};

const IDLE: &str = "hardening edit did not fail when production edit was reverted";

#[derive(Default)]
struct Guards<'a> {
    broken: Option<(&'a Claim, String)>,
    silent: Option<(&'a Claim, String)>,
}

impl Guards<'_> {
    fn failed(&self, recipe: &Recipe) -> Option<Value> {
        let (claim, output) = self.broken.as_ref().or(self.silent.as_ref())?;
        assert!(!claim.probe.is_empty());
        assert!(!recipe.probe_path.is_empty());
        let command = shown(&recipe.probe_command);
        let (title, test, path) = (&claim.title, &claim.probe, &recipe.probe_path);
        Some(json!({"title":title,"test":test,"path":path,"command":command,"output":output}))
    }
}

pub fn check(
    sandbox: &mut impl Sandbox,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<Reply> {
    if let Step::Verify(fix) = step
        && fix.proof.update.is_some()
    {
        let fault = installed(sandbox, plan, snapshot, sheet)?;
        if fault.is_none() {
            sheet.passed = plan.recipe.checks.iter().map(|one| shown(one)).collect();
        }
        sheet.meter.summary.clone_from(&fault);
        assert_eq!(sheet.passed.is_empty(), fault.is_some());
        assert!(plan.installed.is_some());
        return Ok(Reply::Installed(fault.is_none()));
    }
    let is_fast = matches!(step, Step::Verify(_)) && sheet.fast;
    let mut hardening = match step {
        Step::Verify(candidate) => snapshot
            .patched(plan, &candidate.edit)
            .context("invalid edit")?,
        _ => Vec::new(),
    };
    hardening.retain(|Patch { path, .. }| {
        plan.hardening.contains_key(path) && !plan.closed.contains(path)
    });
    assert!(hardening.is_empty() || matches!(step, Step::Verify(_)));
    assert!(hardening.len() <= plan.hardening.len());
    let options = Checks {
        hardening: !hardening.is_empty(),
        is_fast,
    };
    let started = Instant::now();
    let ran = run(sandbox, step, plan, snapshot, options);
    let mut verdict = ran.inspect_err(|error| sheet.meter.checks.extend(died(error, started)))?;
    sheet.meter.checks = std::mem::take(&mut verdict.timings);
    assert!(sheet.meter.checks.len() <= TIMINGS_MAX);
    let is_held = |probe: &Probe| probe.observe(plan.recipe.runtime) == Observation::Pass;
    let is_fix = matches!(step, Step::Verify(_)) && plan.undo.is_none();
    let is_worse = is_fix && !verdict.guards.iter().all(is_held);
    let before = if is_worse {
        run(sandbox, &Step::Baseline, plan, snapshot, Checks::default())?.guards
    } else {
        Vec::new()
    };
    let guards = guard_results(plan, step, (&mut verdict, &before), sheet)?;
    match step {
        Step::Baseline => baseline(&verdict, &guards),
        Step::Prove(claim) => prove(plan, claim, verdict, sheet),
        Step::Verify(candidate) => {
            let context = Verification {
                plan,
                snapshot,
                candidate,
                hardening,
            };
            context.finish(sandbox, verdict, guards, is_fast, sheet)
        }
        _ => bail!("unsupported sandbox action"),
    }
}

pub(crate) fn installed(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<Option<String>> {
    let files = &plan.installed.as_ref().context("nothing installed")?.files;
    let paths: Vec<_> = files.iter().map(|file| file.path.clone()).collect();
    assert!(paths.contains(&plan.target) || plan.update.is_none());
    let step = Step::Baseline;
    let mut config = configuration(plan, snapshot, &step, &paths, None, Checks::default())?;
    config["suite"] = true.into();
    assert!(config["probe"].is_null());
    let started = Instant::now();
    let ran = run_once(sandbox, (plan, snapshot), &config);
    let mut verdict = ran.inspect_err(|error| sheet.meter.checks.extend(died(error, started)))?;
    sheet.meter.checks = std::mem::take(&mut verdict.timings);
    assert!(verdict.probes.is_empty());
    if !verdict.checks {
        let said = verdict.check_diagnostic.unwrap_or_default();
        return Ok(Some(format!("a check fails: {said:.2000}")));
    }
    let guards = guard_results(plan, &step, (&mut verdict, &[]), sheet)?;
    let failed = guards.failed(&plan.recipe);
    Ok(failed.map(|_| "a test of an earlier fix fails".into()))
}

fn died(error: &anyhow::Error, started: Instant) -> Option<Check> {
    let fault = error.downcast_ref::<Unavailable>()?;
    assert!(!fault.0.is_empty());
    (!fault.never_ran()).then(|| Check {
        phase: fault.0.into(),
        index: 0,
        code: KILLED,
        duration_ms: started.elapsed().as_millis() as u64,
        test: None,
    })
}

fn run(
    sandbox: &mut impl Sandbox,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    options: Checks,
) -> Result<ResultSet> {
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

    assert!(!paths.is_empty());
    assert_eq!(originals.is_empty(), !matches!(step, Step::Verify(_)));
    let ready = configuration(plan, snapshot, step, &paths, probe, options);
    let outcome = ready.and_then(|mut config| {
        config["proving"] = json!(matches!(step, Step::Prove(_)));
        let mut seen = run_once(sandbox, (plan, snapshot), &config)?;
        if matches!(step, Step::Verify(_)) {
            seen.ran = serde_json::from_value(config["recipe"]["checks"].take())?;
            seen.name_tests(plan);
        }
        Ok(seen)
    });
    if let Step::Verify(candidate) = step {
        assert_eq!(paths.len(), originals.len());
        restore_snapshot(snapshot, plan, originals, candidate)?;
    } else {
        assert!(originals.is_empty());
    }
    outcome
}

pub(crate) fn commands(
    plan: &Plan,
    snapshot: &Snapshot,
    claim: Option<&Claim>,
    is_fast: bool,
) -> Vec<Vec<String>> {
    let checks = Checks {
        hardening: false,
        is_fast,
    };
    let existing = claim.is_some_and(|claim| claim.existing.is_some());
    let paths = std::slice::from_ref(&plan.target);
    let commands = checks.recipe(plan, snapshot, paths, existing).checks;
    assert!(is_fast || commands == plan.recipe.checks);
    assert!(commands.iter().all(|command| !command.is_empty()));
    commands
}

#[derive(Default)]
struct Checks {
    hardening: bool,
    is_fast: bool,
}

impl Checks {
    fn recipe(
        &self,
        plan: &Plan,
        snapshot: &Snapshot,
        paths: &[String],
        existing: bool,
    ) -> symbiote_engine::Recipe {
        let mut recipe = plan.recipe.clone();
        if self.is_fast {
            let neighbors = if existing {
                Vec::new()
            } else {
                quick::neighbors(plan, snapshot, paths)
            };
            assert!(neighbors.len() <= NEIGHBORS_MAX);
            assert!(!existing || neighbors.is_empty());
            let is_only = recipe.checks.len() == 1;
            let count = usize::from(!is_only || neighbors.is_empty());
            recipe.checks.truncate(count);
            if !neighbors.is_empty() {
                let refs: Vec<_> = neighbors.iter().map(String::as_str).collect();
                for command in hardening_commands(plan, &refs) {
                    if !recipe.checks.contains(&command) {
                        recipe.checks.push(command);
                    }
                }
            }
        }
        if self.hardening
            && let Some(command) = &plan.mutation_verify
            && !recipe.checks.contains(command)
        {
            recipe.checks.push(command.clone());
        }
        if !self.is_fast {
            assert!(recipe.checks.starts_with(&plan.recipe.checks));
            assert!(recipe.checks.len() <= plan.recipe.checks.len() + 1);
        }
        assert!(plan.recipe.checks.is_empty() || !recipe.checks.is_empty());
        if self.hardening
            && let Some(command) = &plan.mutation_verify
        {
            assert!(recipe.checks.contains(command));
        }
        assert_eq!(recipe.runtime, plan.recipe.runtime);
        recipe
    }
}

fn configuration(
    plan: &Plan,
    snapshot: &Snapshot,
    step: &Step,
    paths: &[String],
    probe: Option<&String>,
    options: Checks,
) -> Result<serde_json::Value> {
    assert_eq!(probe.is_none(), matches!(step, Step::Baseline));
    assert!(!options.hardening || matches!(step, Step::Verify(_)));
    assert!(!options.is_fast || matches!(step, Step::Verify(_)));
    let claim = match step {
        Step::Prove(claim) => Some(claim),
        Step::Verify(c) => Some(&c.proof.claim),
        _ => None,
    };
    let existing = super::existing_test(plan, snapshot, claim)?;
    let mut expected = hashes(snapshot, paths)?;
    if let Some(test) = &existing {
        ensure!(!expected.contains_key(test.path), "changed original test");
        let probe = probe.context("missing existing probe")?;
        expected.insert(test.path.to_owned(), format!("{:x}", Sha256::digest(probe)));
    }
    let is_proving = matches!(step, Step::Prove(_));
    let guards = plan.guards.iter().filter(|_| !is_proving);
    let recipe = options.recipe(plan, snapshot, paths, existing.is_some());
    assert_eq!(
        expected.len(),
        paths.len() + usize::from(existing.is_some())
    );
    let config = json!({
        "expected": expected,
        "existing": existing,
        "guards": guards.map(|(_, claim)| &claim.probe).collect::<Vec<_>>(),
        "recipe": recipe,
        "suite": matches!(step, Step::Verify(_)),
        "replays": REPLAYS,
        "probe": probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
        "proving": false,
    });

    assert_eq!(config["probe"].is_null(), matches!(step, Step::Baseline));
    assert!(!is_proving || config["guards"] == json!([]));
    Ok(config)
}

fn kept_test_fault(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    candidate: &Candidate,
) -> Result<Option<String>> {
    let tests = match snapshot.kept_tests(plan, &candidate.edit) {
        Ok(tests) if tests.is_empty() => return Ok(None),
        Ok(tests) => tests,
        Err(why) => return Ok(Some(why)),
    };
    let fixed = snapshot
        .patched(plan, &candidate.edit)
        .context("invalid edit")?;
    let is_test = |patch: &&Patch| plan.hardening.contains_key(&patch.path);
    let broken: Vec<_> = fixed.iter().filter(is_test).cloned().collect();
    assert!(!broken.is_empty());
    assert!(broken.len() < fixed.len());
    let target = std::slice::from_ref(&plan.target);
    let ways = [(&broken, false), (&fixed, true)];
    for (test, (patches, is_fixed)) in tests.iter().flat_map(|test| ways.map(|way| (test, way))) {
        let step = Step::Prove(test.clone());
        let options = Checks {
            hardening: false,
            is_fast: false,
        };
        let (_, originals) = apply_patches(snapshot, patches.clone())?;
        let config = configuration(plan, snapshot, &step, target, Some(&test.probe), options);
        let ran = config.and_then(|config| run_once(sandbox, (plan, snapshot), &config));
        restore_files(snapshot, originals)?;
        let mut ran = ran?;
        ensure!(ran.checks, "sandbox preparation failed");
        let seen = ran.observations(test, plan)?;
        let is_due = |seen: &Observation| match seen {
            Observation::Pass => is_fixed,
            Observation::Assertion(_) => !is_fixed,
            Observation::Other => false,
        };
        if let Some(seen) = seen.iter().find(|seen| !is_due(seen)) {
            let due = ["fail on an assertion without", "pass with"][usize::from(is_fixed)];
            let seen = match seen {
                Observation::Pass => "it passed",
                Observation::Assertion(why) => why,
                Observation::Other => "it gave neither a pass nor a failed assertion",
            };
            let title = &test.title;
            return Ok(Some(format!(
                "the test {title:?} has to {due} the fix, but {seen}"
            )));
        }
    }
    Ok(None)
}

fn guard_results<'a>(
    plan: &'a Plan,
    step: &Step,
    (verdict, before): (&mut ResultSet, &[Probe]),
    sheet: &mut Sheet,
) -> Result<Guards<'a>> {
    let is_ready = verdict.checks || verdict.suite_only_fail;
    let is_due = is_ready && !matches!(step, Step::Prove(_));
    ensure!(
        verdict.guards.len() == if is_due { plan.guards.len() } else { 0 },
        "incomplete guard replay"
    );
    ensure!(
        before.is_empty() || before.len() == verdict.guards.len(),
        "incomplete guard replay before the fix"
    );
    let mut guards = Guards::default();
    let replays = plan.guards.iter().zip(std::mem::take(&mut verdict.guards));
    for (at, ((id, claim), probe)) in replays.enumerate() {
        let earlier = before.get(at).map(|old| old.observe(plan.recipe.runtime));
        let seen = probe.observe(plan.recipe.runtime);
        let is_known = matches!(seen, Observation::Assertion(_)) && earlier.as_ref() == Some(&seen);
        let label = match seen {
            Observation::Pass => "pass",
            _ if is_known => STALE,
            Observation::Assertion(_) => {
                guards.broken.get_or_insert((claim, probe.diagnostic()));
                "failed"
            }
            Observation::Other => {
                guards.silent.get_or_insert((claim, probe.diagnostic()));
                "invalid"
            }
        };
        sheet.meter.guards.insert(*id, label.to_owned());
    }
    assert!(verdict.guards.is_empty());
    let failed = guards.failed(&plan.recipe);
    assert!(is_due || failed.is_none());
    let labels = &sheet.meter.guards;
    assert!(!is_due || plan.guards.iter().all(|(id, _)| labels.contains_key(id)));
    assert_eq!(failed.is_none(), sheet.meter.has_held());
    Ok(guards)
}

fn baseline(verdict: &ResultSet, guards: &Guards<'_>) -> Result<Reply> {
    assert!(verdict.guards.is_empty());
    assert!(verdict.timings.is_empty());
    ensure!(verdict.checks, "sandbox preparation failed");
    ensure!(verdict.probes.is_empty(), "unexpected probe");
    let broken = guards.broken.as_ref();
    let reply = broken.map(|(claim, _)| Reply::Recurrence((*claim).clone()));
    Ok(reply.unwrap_or(Reply::Baseline))
}

fn prove(plan: &Plan, claim: &Claim, mut verdict: ResultSet, sheet: &mut Sheet) -> Result<Reply> {
    let is_new = claim.existing.is_none();
    let told = |probe: &Probe| match probe.diagnostic() {
        output if is_new => format!("{}\n{output}", probe.told(plan.recipe.runtime)),
        output => output,
    };
    let unsteady = || Probe::unsteady(&verdict.probes, plan.recipe.runtime);
    let unsteady = is_new.then(unsteady).flatten();
    let first = || verdict.probes.first().map(told).filter(|s| !s.is_empty());
    let mut probe_output = unsteady.or_else(first);

    assert!(verdict.guards.is_empty());
    assert!(verdict.timings.is_empty());
    let mut probes = verdict.observations(claim, plan)?;
    if let Some(why) = verdict.check_diagnostic.take() {
        assert!(is_new && !plan.recipe.probe_checks.is_empty());
        probe_output = Some(format!(
            "This does not count as a proof: a check of the project fails over this file.\n{why}"
        ));
        probes = probes.map(|_| Observation::Other);
    }
    if probe_output.is_some() {
        sheet.correction = Some(json!({
            "probe": probe_output,
            "check_diagnostic": Value::Null,
            "failed_tests": verdict.failed_tests,
            "failed_guard": Value::Null,
        }));
    }
    ensure!(verdict.checks, "sandbox preparation failed");
    Ok(Reply::Prove(probes))
}

struct Verification<'a> {
    plan: &'a Plan,
    snapshot: &'a Snapshot,
    candidate: &'a Candidate,
    hardening: Vec<Patch>,
}

impl Verification<'_> {
    fn finish(
        self,
        sandbox: &mut impl Sandbox,
        mut verdict: ResultSet,
        guards: Guards<'_>,
        is_fast: bool,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let Self {
            plan,
            snapshot,
            candidate,
            hardening,
        } = self;
        let probe_output = verdict
            .probes
            .first()
            .map(Probe::diagnostic)
            .filter(|s| !s.is_empty());

        let probes = verdict.observations(&candidate.proof.claim, plan)?;
        let passed = probes.iter().all(|p| *p == Observation::Pass);
        let failed_guard = guards.failed(&plan.recipe);
        let mut checks = verdict.checks && failed_guard.is_none();
        let ran = std::mem::take(&mut verdict.ran);
        let mut failures = Differential::from_verdict(verdict, checks);
        let is_open = !checks && failed_guard.is_none() && passed;
        if is_open && failures.suite_only && !is_fast {
            checks = failures.confirm(sandbox, plan, snapshot, candidate, sheet)?;
            if checks {
                sheet.meter.differential_pass = true;
            }
        }
        if checks && passed {
            let fault = kept_test_fault(sandbox, (plan, snapshot), candidate)?;
            let is_idle = plan.kept_test.is_err()
                && !hardening.is_empty()
                && !check_hardening(sandbox, plan, snapshot, hardening)?;
            let fault = fault.or(is_idle.then(|| IDLE.into()));
            checks = fault.is_none();
            failures.diagnostic = fault.or(failures.diagnostic);
            let why = plan.kept_test.as_ref().err().filter(|_| checks);
            sheet.meter.summary = why.map(|why| format!("No test of its own: {why}."));
        }
        assert!(!checks || failed_guard.is_none());
        assert!(!sheet.meter.differential_pass || passed && failures.suite_only);
        let Differential {
            failed: effective_failed,
            diagnostic: effective_diag,
            ..
        } = failures;
        assert!(!sheet.meter.differential_pass || failed_guard.is_none());
        if (!checks || !passed)
            && (probe_output.is_some()
                || effective_diag.is_some()
                || !effective_failed.is_empty()
                || failed_guard.is_some())
        {
            sheet.correction = Some(json!({
                "probe": probe_output,
                "check_diagnostic": effective_diag,
                "failed_tests": effective_failed,
                "failed_guard": failed_guard,
            }));
        }
        if checks && passed && !sheet.meter.differential_pass {
            sheet.passed = ran.iter().map(|command| shown(command)).collect();
        }
        Ok(Reply::Verify { checks, probes })
    }
}
