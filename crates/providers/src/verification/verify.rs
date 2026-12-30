use super::{
    NEIGHBORS_MAX, ResultSet, Sandbox, TIMINGS_MAX, apply_candidate, apply_patches,
    hardening_commands, hashes, proofs, quick, restore_files, restore_snapshot, run_once,
};
use crate::Probe;
use crate::inference::shown;
use crate::sandbox::Unavailable;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Instant;
use symbiote_core::{Candidate, Claim, Observation, Proof};
use symbiote_core::{REPLAYS, Reply, Step, reproduced};
use symbiote_engine::process::KILLED;
use symbiote_engine::{Check, Patch, STALE, Sheet};
use symbiote_engine::{Plan, Recipe, Snapshot};

use super::differential::{Differential, check_hardening, is_shared, is_unnamed, known_failures};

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
    let update = match step {
        Step::Verify(fix) if fix.proof.update.is_some() => Some(fix),
        _ => None,
    };
    let step = update.map_or(step, |_| &Step::Baseline);
    let is_fast = matches!(step, Step::Verify(_)) && sheet.fast;
    let (mut hardening, tests, is_split) = match step {
        Step::Verify(fix) => (
            snapshot.patched(plan, &fix.edit).context("invalid edit")?,
            snapshot.kept_tests(plan, &fix.edit),
            step.rest().is_empty() || fix.edit.is_split(step.rest().len() + 1),
        ),
        _ => (Vec::new(), Ok(Vec::new()), false),
    };
    let targets = step.rest().iter().map(|one| &*one.target);
    let paths = targets.chain(hardening.iter().map(|patch| &*patch.path));
    let plan = &snapshot.guarded(plan, &Vec::from_iter(paths))?;
    hardening.retain(|Patch { path, .. }| {
        plan.hardening.contains_key(path) && !plan.closed.contains(path)
    });
    assert!(hardening.is_empty() || matches!(step, Step::Verify(_)));
    assert!(hardening.len() <= plan.hardening.len());
    let rest = step.rest().iter().map(|one| &one.proof.claim);
    let extra: Vec<_> = rest.chain(tests.iter().flatten()).collect();
    let options = Checks {
        extra: if is_split { &extra } else { &[] },
        hardening: !hardening.is_empty(),
        is_fast,
    };
    let started = Instant::now();
    let ran = steady(sandbox, step, (plan, snapshot), options, sheet);
    let mut verdict = ran.inspect_err(|error| sheet.meter.checks.extend(died(error, started)))?;
    sheet.meter.checks = std::mem::take(&mut verdict.timings);
    assert!(sheet.meter.checks.len() <= TIMINGS_MAX);
    let is_held = |probe: &Probe| probe.observe(plan.recipe.runtime) == Observation::Pass;
    let is_fix = matches!(step, Step::Verify(_)) && plan.undo.is_none();
    let before = if is_fix && !verdict.guards.iter().all(is_held) {
        run(sandbox, &Step::Baseline, plan, snapshot, Checks::default())?.guards
    } else {
        Vec::new()
    };
    let guards = guard_results(plan, step, (&mut verdict, &before), sheet)?;
    if let Some(fix) = update {
        return installed(sandbox, verdict, (plan, snapshot), fix, sheet);
    }
    match step {
        Step::Baseline => baseline(&verdict, &guards),
        Step::Prove(claim) => prove(plan, claim, verdict, sheet),
        Step::Verify(candidate) => {
            let context = Verification {
                plan,
                snapshot,
                candidate,
                hardening,
                tests,
                is_split,
            };
            context.finish(sandbox, verdict, guards, is_fast, sheet)
        }
        _ => bail!("unsupported sandbox action"),
    }
}

fn installed(
    sandbox: &mut impl Sandbox,
    verdict: ResultSet,
    (plan, snapshot): (&Plan, &Snapshot),
    fix: &Candidate,
    sheet: &mut Sheet,
) -> Result<Reply> {
    assert!(plan.installed.is_some());
    assert!(plan.update.is_some());
    let checks = verdict.checks;
    let mut failures = Differential::from_verdict(verdict, checks);
    let is_compared = !checks && sheet.shared.is_none() && failures.suite_only;
    let is_compared = is_compared && failures.confirm(sandbox, plan, snapshot, fix, sheet)?;
    sheet.meter.differential_pass = is_compared;
    let is_held = checks || is_compared;
    let mut said: Vec<_> = failures.failed.iter().map(|at| at.join(": ")).collect();
    said.extend(failures.diagnostic);
    let said = said.join("\n");
    let fault = (!is_held).then(|| format!("a check fails: {said:.2000}"));
    if checks {
        sheet.passed = plan.recipe.checks.iter().map(|one| shown(one)).collect();
    }
    assert_eq!(sheet.passed.is_empty(), !checks);
    sheet.meter.summary = fault;
    Ok(Reply::Installed(is_held))
}

fn steady(
    sandbox: &mut impl Sandbox,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    options: Checks<'_>,
    sheet: &mut Sheet,
) -> Result<ResultSet> {
    let first = run(sandbox, step, plan, snapshot, options)?;
    let Some(at) = first.failed_at() else {
        return Ok(first);
    };
    assert!(at < first.ran.len());
    assert!(sheet.shared.is_none());
    let (is_fast, commands) = (options.is_fast, first.ran.clone());
    let command = shown(&commands[at]);
    if first.suite_only_fail && !is_fast {
        let known = sheet.known.get(&command);
        let is_broken = known.is_some_and(|known| is_unnamed(known));
        if plan.undo.is_some()
            || !is_broken && known_failures(sandbox, plan, snapshot, sheet)?.is_some()
        {
            return Ok(first);
        }
    }
    let place = (plan, snapshot);
    if is_shared(sandbox, place, (&first, &commands[..=at]), is_fast, sheet)? {
        return Ok(first);
    }
    let mut patient = plan.clone();
    patient.recipe = plan.recipe.patient();
    let again = run(sandbox, step, &patient, snapshot, options)?;
    assert_eq!(again.ran.len(), commands.len());
    match again.failed_at() {
        Some(at) => {
            is_shared(sandbox, place, (&again, &commands[..=at]), is_fast, sheet)?;
        }
        None if again.checks => {
            let told = format!("`{command}` failed once and passed when it ran again alone.");
            sheet.meter.summary = Some(told);
        }
        None => {}
    }
    Ok(again)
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
    options: Checks<'_>,
) -> Result<ResultSet> {
    let (paths, originals) = match step {
        Step::Verify(fix) => apply_candidate(snapshot, plan, fix)?,
        Step::Baseline | Step::Prove(_) => {
            let paths = match &plan.installed {
                Some(new) => new.files.iter().map(|file| file.path.clone()).collect(),
                None => vec![plan.target.clone()],
            };
            (paths, vec![])
        }
        _ => bail!("unsupported sandbox action"),
    };
    assert!(!paths.is_empty());
    assert_eq!(originals.is_empty(), !matches!(step, Step::Verify(_)));
    let ready = configuration(plan, snapshot, step, &paths, options);
    let outcome = ready.and_then(|mut config| {
        config["proving"] = json!(matches!(step, Step::Prove(_)));
        let mut seen = run_once(sandbox, (plan, snapshot), &config)?;
        if config["suite"] == json!(true) {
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
        extra: &[],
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

#[derive(Clone, Copy, Default)]
struct Checks<'a> {
    extra: &'a [&'a Claim],
    hardening: bool,
    is_fast: bool,
}

impl Checks<'_> {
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
    options: Checks<'_>,
) -> Result<serde_json::Value> {
    let probe = step.claim().map(|claim| &claim.probe);
    assert!(!options.hardening || matches!(step, Step::Verify(_)));
    assert!(!options.is_fast || matches!(step, Step::Verify(_)));
    let existing = super::existing_test(plan, snapshot, step.claim())?;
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
    let mut extra = Vec::with_capacity(options.extra.len());
    for claim in options.extra {
        let case = match super::existing_test(plan, snapshot, Some(claim))? {
            Some(test) => {
                let hash = format!("{:x}", Sha256::digest(&claim.probe));
                expected.insert(test.path.to_owned(), hash);
                json!(test)
            }
            None => json!(claim.probe),
        };
        extra.push(case);
    }
    assert_eq!(extra.len(), options.extra.len());
    let config = json!({
        "expected": expected,
        "existing": existing,
        "extra": extra,
        "guards": guards.map(|(_, claim)| &claim.probe).collect::<Vec<_>>(),
        "recipe": recipe,
        "suite": matches!(step, Step::Verify(_)) || plan.installed.is_some(),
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

fn told_of(proof: &Proof, nr: usize, told: String) -> String {
    assert!(nr <= proof.rest.len());
    assert!(!told.is_empty());
    match proof.rest.is_empty() {
        true => told,
        false => format!("bug {nr}: {told}"),
    }
}

fn observed(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    tests: &[&Claim],
    patches: Vec<Patch>,
) -> Result<Vec<[Observation; REPLAYS]>> {
    let (&first, rest) = tests.split_first().context("missing probe")?;
    let step = Step::Prove(first.clone());
    let target = std::slice::from_ref(&plan.target);
    let originals = match patches.is_empty() {
        true => vec![],
        false => apply_patches(snapshot, patches)?.1,
    };
    let options = Checks {
        extra: rest,
        ..Checks::default()
    };
    let config = configuration(plan, snapshot, &step, target, options);
    let ran = config.and_then(|config| run_once(sandbox, (plan, snapshot), &config));
    restore_files(snapshot, originals)?;
    let mut ran = ran?;
    ensure!(ran.checks, "sandbox preparation failed");
    let mut seen = vec![ran.observations(first, plan)?];
    assert_eq!(ran.extra.len(), rest.len());
    for (probes, test) in ran.extra.into_iter().zip(rest) {
        seen.push(super::observations(probes, test, plan));
    }
    assert_eq!(seen.len(), tests.len());
    Ok(seen)
}

fn lost_proof(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    proof: &Proof,
    sheet: &mut Sheet,
) -> Result<Option<String>> {
    assert!(sheet.proves_again && !sheet.is_gone);
    assert!(sheet.shared.is_none());
    let mut lost = vec![];
    let tests: Vec<_> = proofs(proof).map(|own| &own.claim).collect();
    let all = observed(sandbox, (plan, snapshot), &tests, vec![])?;
    for (nr, seen) in all.into_iter().enumerate() {
        let failure = reproduced(&seen);
        if failure == Some(&known_failure((plan, snapshot), proof, nr)?) {
            continue;
        }
        let has_passed = seen.iter().all(|one| *one == Observation::Pass);
        sheet.is_gone |= (failure.is_some() || has_passed) && proof.rest.is_empty();
        let how = match failure {
            Some(_) => "fails in another way",
            None if has_passed => "no longer fails",
            None => "gives no steady failed assertion",
        };
        let why = format!("on the newest version of the project the test {how} without the fix");
        if !proof.rest.is_empty() {
            sheet.refused.push((nr, String::new(), why.clone()));
        }
        lost.push(told_of(proof, nr, why));
    }
    sheet.proves_again = !lost.is_empty() && proof.rest.is_empty();
    Ok((!lost.is_empty()).then(|| lost.join("\n")))
}

fn with_lost(
    sandbox: &mut impl Sandbox,
    place: (&Plan, &Snapshot),
    (proof, seen): (&Proof, Option<String>),
    sheet: &mut Sheet,
) -> Result<Option<String>> {
    assert!(sheet.proves_again);
    let lost = lost_proof(sandbox, place, proof, sheet)?;
    let lost = lost.filter(|_| sheet.is_gone || !proof.rest.is_empty());
    let seen = seen.filter(|_| !sheet.is_gone);
    let told = Vec::from_iter(lost.into_iter().chain(seen));
    assert!(!sheet.is_gone || told.len() == 1);
    Ok((!told.is_empty()).then(|| told.join("\n")))
}

fn known_failure((plan, snapshot): (&Plan, &Snapshot), proof: &Proof, nr: usize) -> Result<String> {
    assert!(nr <= proof.rest.len());
    let Some(one) = nr.checked_sub(1).map(|at| &proof.rest[at]) else {
        return Ok(proof.failure.clone());
    };
    let earlier = plan.beside(Some(&one.target))?.probe_path;
    let paths = [&earlier, &snapshot.probe_path];
    let [earlier, now] = paths.map(|path| path.rsplit('/').next().unwrap_or(path));
    assert!(!earlier.is_empty() && !now.is_empty());
    Ok(one.proof.failure.replace(earlier, now))
}

fn fault_of(seen: &[Observation; REPLAYS], is_fixed: bool) -> Option<String> {
    if !is_fixed && reproduced(seen).is_some() {
        return None;
    }
    let due = ["fail on an assertion without", "pass with"][usize::from(is_fixed)];
    let failed = seen.iter().find_map(|one| match one {
        Observation::Pass if is_fixed => None,
        Observation::Assertion(_) if !is_fixed => None,
        Observation::Pass => Some("it passed"),
        Observation::Assertion(why) => Some(why.as_str()),
        Observation::Other => Some("it gave neither a pass nor a failed assertion"),
    });
    assert!(!due.is_empty());
    match failed {
        Some(why) => Some(format!("has to {due} the fix, but {why}")),
        None if !is_fixed => Some("fails differently across runs".into()),
        None => None,
    }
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
    tests: Result<Vec<Claim>, String>,
    is_split: bool,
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
        let (plan, snapshot, candidate) = (self.plan, self.snapshot, self.candidate);
        let extra = std::mem::take(&mut verdict.extra);
        let probe_output = verdict.probes.first().map(Probe::diagnostic);
        let probe_output = probe_output.filter(|output| !output.is_empty());
        let probe_output = probe_output.map(|output| told_of(&candidate.proof, 0, output));
        let probes = verdict.observations(&candidate.proof.claim, plan)?;
        let passed = probes.iter().all(|p| *p == Observation::Pass);
        let failed_guard = guards.failed(&plan.recipe);
        let mut checks = verdict.checks && failed_guard.is_none();
        let ran = std::mem::take(&mut verdict.ran);
        let mut failures = Differential::from_verdict(verdict, checks);
        let is_open = !checks && failed_guard.is_none() && passed;
        if is_open && failures.suite_only && !is_fast && sheet.shared.is_none() {
            checks = failures.confirm(sandbox, plan, snapshot, candidate, sheet)?;
            sheet.meter.differential_pass = checks;
        }
        if checks && passed {
            let fault = self.test_fault(sandbox, extra, sheet)?;
            let is_idle = plan.kept_test.is_err()
                && !self.hardening.is_empty()
                && !check_hardening(sandbox, plan, snapshot, self.hardening)?;
            let fault = fault.or(is_idle.then(|| IDLE.into()));
            checks = fault.is_none();
            failures.diagnostic = fault.or(failures.diagnostic);
            let why = plan.kept_test.as_ref().err().filter(|_| checks);
            let why = why.map(|why| format!("No test of its own: {why}."));
            sheet.meter.summary = sheet.meter.summary.take().or(why);
        } else if sheet.proves_again && sheet.shared.is_none() {
            let (proof, seen) = (&candidate.proof, failures.diagnostic.take());
            failures.diagnostic = with_lost(sandbox, (plan, snapshot), (proof, seen), sheet)?;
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

    fn test_fault(
        &self,
        sandbox: &mut impl Sandbox,
        mut extra: Vec<[Probe; REPLAYS]>,
        sheet: &mut Sheet,
    ) -> Result<Option<String>> {
        let proof = &self.candidate.proof;
        let is_list = !proof.rest.is_empty();
        if !self.is_split {
            return Ok(Some(
                "the patch does not say which piece mends which bug".into(),
            ));
        }
        let after = extra.drain(proof.rest.len()..);
        let fault = self.kept_test_fault(sandbox, after)?;
        let is_due =
            sheet.proves_again && (is_list || self.plan.kept_test.is_err() || fault.is_some());
        let lost = match is_due {
            true => lost_proof(sandbox, (self.plan, self.snapshot), proof, sheet)?,
            false => None,
        };
        if !is_list {
            return Ok(lost.or(fault));
        }
        let mut faults = Vec::from_iter(lost);
        assert_eq!(extra.len(), proof.rest.len());
        for (nr, (probes, own)) in extra.into_iter().zip(&proof.rest).enumerate() {
            let seen = super::observations(probes, &own.proof.claim, self.plan);
            let why = fault_of(&seen, true);
            faults.extend(why.map(|why| told_of(proof, nr + 1, format!("its failing test {why}"))));
        }
        faults.extend(fault);
        Ok((!faults.is_empty()).then(|| faults.join("\n")))
    }

    fn kept_test_fault(
        &self,
        sandbox: &mut impl Sandbox,
        after: impl ExactSizeIterator<Item = [Probe; REPLAYS]>,
    ) -> Result<Option<String>> {
        let tests = match &self.tests {
            Ok(tests) if tests.is_empty() => return Ok(None),
            Ok(tests) => tests,
            Err(why) => return Ok(Some(why.clone())),
        };
        let (plan, snapshot) = (self.plan, self.snapshot);
        let broken = snapshot
            .patched(plan, &self.candidate.edit)
            .context("invalid edit")?;
        let broken = broken
            .into_iter()
            .filter(|patch| plan.hardening.contains_key(&patch.path));
        let tests: Vec<_> = tests.iter().collect();
        assert_eq!(tests.len(), after.len());
        let before = observed(sandbox, (plan, snapshot), &tests, broken.collect())?;
        assert_eq!(before.len(), tests.len());
        for ((test, before), probes) in tests.into_iter().zip(before).zip(after) {
            let after = super::observations(probes, test, plan);
            let why = fault_of(&before, false).or_else(|| fault_of(&after, true));
            if let Some(why) = why {
                let title = &test.title;
                let told = format!("the test {title:?} {why}");
                let names = self.candidate.edit.tests();
                let nr = names.iter().position(|name| name == title);
                return Ok(Some(match nr {
                    Some(nr) => told_of(&self.candidate.proof, nr, told),
                    None => told,
                }));
            }
        }
        Ok(None)
    }
}
