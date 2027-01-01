use super::{
    NEIGHBORS_MAX, ResultSet, Sandbox, TIMING_SLOTS_MAX, TIMINGS_MAX, apply_candidate,
    apply_patches, hardening_commands, hashes, quick, restore_files, restore_snapshot, run_once,
    run_once_with_secs,
};
use crate::Probe;
use crate::inference::shown;
use crate::sandbox::Unavailable;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::time::Instant;
use symbiote_core::schedule::Reach;
use symbiote_core::{Candidate, Claim, Observation, Proof};
use symbiote_core::{REPLAYS, Reply, Step, reproduced};
use symbiote_engine::process::KILLED;
use symbiote_engine::{Check, Patch, STALE, Sheet};
use symbiote_engine::{Plan, Recipe, Snapshot};

use super::differential::{check_hardening, is_shared, is_unnamed, known_failures};

const IDLE: &str = "hardening edit did not fail when production edit was reverted";

#[derive(Default)]
struct Guards<'a> {
    broken: Option<(&'a Claim, &'a Recipe, String)>,
    silent: Option<(&'a Claim, &'a Recipe, String)>,
}

impl Guards<'_> {
    fn failed(&self) -> Option<Value> {
        let (claim, recipe, output) = self.broken.as_ref().or(self.silent.as_ref())?;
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
    let started = Instant::now();
    let reply = checked(sandbox, step, (plan, snapshot), sheet);
    let end = reply.as_ref().err().and_then(|error| died(error, started));
    assert!(end.is_none() || reply.is_err());
    let has_room = sheet.meter.checks.len() < TIMINGS_MAX;
    sheet.meter.checks.extend(end.filter(|_| has_room));
    reply
}

fn checked(
    sandbox: &mut impl Sandbox,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
) -> Result<Reply> {
    let update = match step {
        Step::Verify(fix) if fix.proof.update.is_some() => Some(fix),
        _ => None,
    };
    let step = update.map_or(step, |_| &Step::Baseline);
    let (mut hardening, tests, is_split) = match step {
        Step::Verify(fix) => (
            snapshot.patched(plan, &fix.edit).context("invalid edit")?,
            snapshot.kept_tests(plan, &fix.edit),
            step.rest().is_empty() || fix.edit.is_split(step.rest().len() + 1),
        ),
        _ => (Vec::new(), Ok(Vec::new()), false),
    };
    let guarded = snapshot.guarded(plan, step.rest(), &hardening)?;
    let combined = guarded.recipe.checks != plan.recipe.checks;
    let is_fast = matches!(step, Step::Verify(_)) && sheet.fast;
    let plan = &guarded;
    hardening.retain(|Patch { path, .. }| {
        plan.hardening.contains_key(path) && !plan.closed.contains(path)
    });
    assert!(hardening.is_empty() || matches!(step, Step::Verify(_)));
    assert!(hardening.len() <= plan.hardening.len());
    let listed = step.rest().iter();
    let rest = listed.map(|one| (&one.proof.claim, plan.replay_recipe(one.run)));
    let kept = tests.iter().flatten().map(|test| (test, &plan.recipe));
    let extra: Vec<_> = rest.chain(kept).collect();
    let options = Checks {
        extra: if is_split { &extra } else { &[] },
        hardening: !hardening.is_empty(),
        combined,
        is_fast,
    };
    let mut verdict = steady(sandbox, step, (plan, snapshot), options, sheet)?;
    sheet.meter.checks = std::mem::take(&mut verdict.timings);
    assert!(sheet.meter.checks.len() <= TIMINGS_MAX);
    let guards = guard_results(sandbox, (plan, snapshot), step, &mut verdict, sheet)?;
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
                tests: &tests,
                is_split,
            };
            if let Some(nr) = verdict.stopped {
                let probes = verdict.observations(extra[nr - 1].0, plan)?;
                let why = fault_of(&probes, true).context("missing timeout")?;
                let told = context.extra_fault(nr, why, sheet);
                sheet.correction = Some(json!({"check_diagnostic": told}));
                let checks = verdict.checks;
                return Ok(Reply::Verify { checks, probes });
            }
            context.finish(sandbox, verdict, guards, !(is_fast || combined), sheet)
        }
        _ => bail!("unsupported sandbox action"),
    }
}

fn installed(
    sandbox: &mut impl Sandbox,
    mut verdict: ResultSet,
    (plan, snapshot): (&Plan, &Snapshot),
    fix: &Candidate,
    sheet: &mut Sheet,
) -> Result<Reply> {
    assert!(plan.installed.is_some());
    assert!(plan.update.is_some());
    let is_held = verdict.checks
        || sheet.shared.is_none()
            && verdict.suite_only_fail
            && verdict.confirm(sandbox, plan, snapshot, fix, sheet)?;
    let mut said: Vec<_> = verdict
        .failed_tests
        .iter()
        .map(|at| at.join(": "))
        .collect();
    said.extend(verdict.check_diagnostic);
    let said = said.join("\n");
    let fault = (!is_held).then(|| format!("a check fails: {said:.2000}"));
    if verdict.checks {
        sheet.passed = plan.recipe.checks.iter().map(|one| shown(one)).collect();
    }
    assert_eq!(sheet.passed.is_empty(), !verdict.checks);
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
    let (is_fast, commands) = (options.is_fast || options.combined, first.ran.clone());
    let command = shown(&commands[at]);
    if !first.failed_tests.is_empty() {
        sheet.known.retain(|name, failures| {
            name != &command || !failures.is_empty() && !is_unnamed(failures)
        });
    }
    if first.suite_only_fail
        && !is_fast
        && (plan.undo.is_some() || known_failures(sandbox, plan, snapshot, sheet)?.is_some())
    {
        return Ok(first);
    }
    let place = (plan, snapshot);
    let is_red = sheet
        .known
        .get(&command)
        .is_some_and(|known| !known.is_empty());
    if is_red && is_shared(sandbox, place, (&first, &commands[..=at]), is_fast, sheet)? {
        return Ok(first);
    }
    let mut patient = plan.clone();
    patient.recipe = plan.recipe.patient();
    let again = run(sandbox, step, &patient, snapshot, options)?;
    sheet.is_own = false;
    assert_eq!(again.ran.len(), commands.len());
    match again.failed_at() {
        Some(at) => {
            is_shared(sandbox, place, (&again, &commands[..=at]), is_fast, sheet)?;
        }
        None if again.checks => {
            let told = format!("`{command}` failed once and passed when it ran again.");
            sheet.meter.summary = Some(told);
        }
        None => {}
    }
    Ok(again)
}

fn died(error: &anyhow::Error, started: Instant) -> Option<Check> {
    let fault = error.downcast_ref::<Unavailable>()?;
    assert!(!fault.0.is_empty());
    let phase = match error.chain().len() {
        1 => fault.0.into(),
        _ => format!("{}: {error}", fault.0),
    };
    (!fault.never_ran()).then_some(Check {
        phase,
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
    let outcome = ready.and_then(|(mut config, reach)| {
        config["proving"] = json!(matches!(step, Step::Prove(_)));
        let mut seen = run_once(sandbox, (plan, snapshot), &config, reach)?;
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
        is_fast,
        ..Checks::default()
    };
    let existing = claim.is_some_and(|claim| claim.existing.is_some());
    let paths = std::slice::from_ref(&plan.target);
    let commands = checks.recipe(plan, snapshot, paths, &[], existing).checks;
    assert!(is_fast || commands == plan.recipe.checks);
    assert!(commands.iter().all(|command| !command.is_empty()));
    commands
}

#[derive(Clone, Copy, Default)]
struct Checks<'a> {
    extra: &'a [(&'a Claim, &'a Recipe)],
    combined: bool,
    hardening: bool,
    is_fast: bool,
}

impl Checks<'_> {
    fn recipe(
        &self,
        plan: &Plan,
        snapshot: &Snapshot,
        paths: &[String],
        listed: &[symbiote_core::pile::Listed],
        existing: bool,
    ) -> symbiote_engine::Recipe {
        let mut recipe = plan.recipe.clone();
        if self.is_fast {
            let neighbors = if existing {
                Vec::new()
            } else {
                let targets = listed.iter().map(|one| &one.target);
                quick::neighbors(plan, snapshot, targets.chain(paths))
            };
            assert!(neighbors.len() <= NEIGHBORS_MAX);
            assert!(!existing || neighbors.is_empty());
            let is_only = recipe.checks.len() == 1;
            let count = usize::from(!is_only || neighbors.is_empty());
            let bare = |argument: &String| argument.trim_start_matches("./").to_owned();
            let is_other = |path: String| path != plan.target && paths.contains(&path);
            let mut nr = 0;
            recipe.checks.retain(|command| {
                nr += 1;
                let names_other = command.iter().map(bare).any(is_other);
                nr <= count || self.combined || names_other
            });
            let named: Vec<_> = recipe.checks.iter().flatten().map(bare).collect();
            let left = neighbors.iter().filter(|path| !named.contains(path));
            let left: Vec<_> = left.map(String::as_str).collect();
            if !left.is_empty() {
                for command in hardening_commands(plan, &left) {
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
        if self.is_fast {
            let mut seen = BTreeSet::new();
            let mut patient = recipe.patient().checks.into_iter();
            recipe.checks.retain(|_| seen.insert(patient.next()));
        }
        assert_eq!(recipe.runtime, plan.recipe.runtime);
        recipe
    }
}

fn probe_case(claim: &Claim, recipe: &Recipe) -> Value {
    assert!(claim.existing.is_none());
    assert!(!recipe.probe_command.is_empty());
    json!({"probe":claim.probe, "path":recipe.probe_path, "command":recipe.probe_command})
}

fn configuration(
    plan: &Plan,
    snapshot: &Snapshot,
    step: &Step,
    paths: &[String],
    options: Checks<'_>,
) -> Result<(serde_json::Value, Reach)> {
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
    let guards = guards.map(|(run, claim)| probe_case(claim, plan.replay_recipe(*run)));
    let recipe = options.recipe(plan, snapshot, paths, step.rest(), existing.is_some());
    ensure!(
        recipe.checks.len() <= TIMING_SLOTS_MAX
            && recipe.checks.len() + plan.guards.len() + REPLAYS <= TIMINGS_MAX,
        "too many project checks"
    );
    assert_eq!(
        expected.len(),
        paths.len() + usize::from(existing.is_some())
    );
    let mut extra = Vec::with_capacity(options.extra.len());
    for &(claim, own) in options.extra {
        let case = match super::existing_test(plan, snapshot, Some(claim))? {
            Some(test) => {
                let hash = format!("{:x}", Sha256::digest(&claim.probe));
                expected.insert(test.path.to_owned(), hash);
                json!(test)
            }
            None => probe_case(claim, own),
        };
        extra.push(case);
    }
    assert_eq!(extra.len(), options.extra.len());
    let is_suite = matches!(step, Step::Verify(_)) || plan.installed.is_some();
    let reach = super::reach(&plan.recipe, &recipe, is_suite);
    let config = json!({
        "expected": expected,
        "existing": existing,
        "extra": extra,
        "guards": guards.collect::<Vec<_>>(),
        "recipe": recipe,
        "suite": is_suite,
        "replays": REPLAYS,
        "probe": probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
        "proving": false,
    });

    assert_eq!(config["probe"].is_null(), matches!(step, Step::Baseline));
    assert!(!is_proving || config["guards"] == json!([]));
    Ok((config, reach))
}

fn told_of(proof: &Proof, nr: usize, told: String) -> String {
    assert!(nr <= proof.rest.len());
    assert!(!told.is_empty());
    match proof.rest.is_empty() {
        true => told,
        false => format!("bug {nr}: {told}"),
    }
}

pub(crate) fn observed(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    tests: &[(&Claim, &Recipe)],
    patches: Vec<Patch>,
) -> Result<Vec<(usize, [Observation; REPLAYS])>> {
    assert!(!tests.is_empty());
    assert!(!plan.base.head.is_empty());
    observed_with_secs(sandbox, (plan, snapshot), tests, patches, None)
}

pub(crate) fn observed_with_secs(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    tests: &[(&Claim, &Recipe)],
    patches: Vec<Patch>,
    deadline_secs: Option<u64>,
) -> Result<Vec<(usize, [Observation; REPLAYS])>> {
    let (&(first, recipe), rest) = tests.split_first().context("missing probe")?;
    assert_eq!(recipe.probe_path, plan.recipe.probe_path);
    assert_eq!(recipe.probe_command, plan.recipe.probe_command);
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
    let ran = config.and_then(|(config, reach)| {
        run_once_with_secs(sandbox, (plan, snapshot), &config, reach, deadline_secs)
    });
    restore_files(snapshot, originals)?;
    let mut ran = ran?;
    if let Some(nr) = ran.stopped {
        return Ok(vec![(nr, ran.observations(tests[nr].0, plan)?)]);
    }
    ensure!(ran.checks, "sandbox preparation failed");
    let mut seen = vec![(0, ran.observations(first, plan)?)];
    assert_eq!(ran.extra.len(), rest.len());
    for (probes, (test, _)) in ran.extra.into_iter().zip(rest) {
        seen.push((seen.len(), super::observations(&probes, test, plan)));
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
    let rest = proof
        .rest
        .iter()
        .map(|one| (&one.proof.claim, plan.replay_recipe(one.run)));
    let tests: Vec<_> = std::iter::once((&proof.claim, &plan.recipe))
        .chain(rest)
        .collect();
    let all = observed(sandbox, (plan, snapshot), &tests, vec![])?;
    for (nr, seen) in all {
        if seen.contains(&Observation::TimedOut) {
            let why = format!("test {nr} did not end on main");
            ensure!(!proof.rest.is_empty(), "{why}");
            sheet.refused.push((nr, String::new(), why.clone()));
            return Ok(Some(why));
        }
        let failure = reproduced(&seen);
        if failure == Some(&known_failure(plan, proof, nr)?)
            || nr == 0 && sheet.separated && failure.is_some()
        {
            if nr == 0 {
                sheet.reproved = Some(seen);
            }
            continue;
        }
        if nr > 0
            && let (Some(why), Some(changed)) = (failure, &mut sheet.changed_proofs)
        {
            changed.push((nr - 1, why.to_owned()));
            continue;
        }
        let has_passed = seen.iter().all(|one| *one == Observation::Pass);
        sheet.is_gone |= failure.is_some() || has_passed;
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

fn known_failure(plan: &Plan, proof: &Proof, nr: usize) -> Result<String> {
    assert!(nr <= proof.rest.len());
    let Some(one) = nr.checked_sub(1).map(|at| &proof.rest[at]) else {
        return Ok(proof.failure.clone());
    };
    let earlier = plan.beside(Some(&one.target))?.probe_path;
    let paths = [&earlier, &plan.replay_recipe(one.run).probe_path];
    let [earlier, now] = paths.map(|path| path.rsplit('/').next().unwrap_or(path));
    assert!(!earlier.is_empty() && !now.is_empty());
    Ok(one.proof.failure.replace(earlier, now))
}

fn fault_of(seen: &[Observation; REPLAYS], is_fixed: bool) -> Option<String> {
    if !is_fixed && reproduced(seen).is_some() {
        return None;
    }
    let due = ["fail on an assertion without", "pass with"][usize::from(is_fixed)];
    let stopped = seen.contains(&Observation::TimedOut);
    let failed = seen.iter().find_map(|one| match one {
        Observation::TimedOut => Some("it did not end within the time limit"),
        _ if stopped => None,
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
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&'a Plan, &Snapshot),
    step: &Step,
    verdict: &mut ResultSet,
    sheet: &mut Sheet,
) -> Result<Guards<'a>> {
    let is_held = |probe: &Probe| probe.observe(plan.recipe.runtime) == Observation::Pass;
    let is_fix = matches!(step, Step::Verify(_)) && plan.undo.is_none();
    let before = if is_fix && !verdict.guards.iter().all(is_held) {
        run(sandbox, &Step::Baseline, plan, snapshot, Checks::default())?.guards
    } else {
        Vec::new()
    };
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
        let recipe = plan.replay_recipe(*id);
        let earlier = before.get(at).map(|old| old.observe(recipe.runtime));
        let seen = probe.observe(recipe.runtime);
        let is_known = earlier.as_ref() == Some(&seen) && seen != Observation::Other;
        let label = match seen {
            Observation::Pass => "pass",
            _ if is_known => {
                let checks = &mut sheet.meter.checks;
                checks.retain(|c| c.phase != "guard" || c.index != at);
                STALE
            }
            failure => {
                let (slot, label) = match failure {
                    Observation::Assertion(_) => (&mut guards.broken, "failed"),
                    Observation::TimedOut => (&mut guards.silent, "timed_out"),
                    _ => (&mut guards.silent, "invalid"),
                };
                slot.get_or_insert_with(|| (claim, recipe, probe.diagnostic()));
                label
            }
        };
        sheet.meter.guards.insert(*id, label.to_owned());
    }
    assert!(verdict.guards.is_empty());
    let failed = guards.failed();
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
    let reply = broken.map(|(claim, ..)| Reply::Recurrence((*claim).clone()));
    Ok(reply.unwrap_or(Reply::Baseline))
}

fn prove(plan: &Plan, claim: &Claim, mut verdict: ResultSet, sheet: &mut Sheet) -> Result<Reply> {
    let is_new = claim.existing.is_none();
    let told = |probe: &Probe| match probe.diagnostic() {
        output if is_new => format!("{}\n{output}", probe.told(plan.recipe.runtime)),
        output => output,
    };
    let unsteady = || Probe::unsteady(&verdict.probes, plan.recipe.runtime);
    let first = || verdict.probes.first().map(told).filter(|s| !s.is_empty());
    let mut probe_output = match verdict.probes.last() {
        Some(p) if p.timed_out => Some(p.told(plan.recipe.runtime)),
        _ => is_new.then(unsteady).flatten().or_else(first),
    };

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
    tests: &'a Result<Vec<Claim>, String>,
    is_split: bool,
}

impl Verification<'_> {
    fn probe_output(&self, verdict: &ResultSet) -> Option<String> {
        let candidate = self.candidate;
        let claim = &candidate.proof.claim;
        let probe_output = match verdict.probes.last() {
            Some(p) if p.timed_out => Some(format!("{:?}: {}", claim.title, p.diagnostic())),
            _ => verdict.probes.first().map(Probe::diagnostic),
        };
        let output = probe_output.filter(|s| !s.is_empty());
        output.map(|s| told_of(&candidate.proof, 0, s))
    }

    fn finish(
        self,
        sandbox: &mut impl Sandbox,
        mut verdict: ResultSet,
        guards: Guards<'_>,
        can_compare: bool,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let (plan, snapshot, candidate) = (self.plan, self.snapshot, self.candidate);
        let claim = &candidate.proof.claim;
        let probe_output = self.probe_output(&verdict);
        let probes = verdict.observations(claim, plan)?;
        let stopped = probes.contains(&Observation::TimedOut);
        let passed = probes.iter().all(|p| *p == Observation::Pass);
        let listed = !candidate.proof.rest.is_empty();
        let failed_guard = guards.failed();
        let mut checks = verdict.checks && failed_guard.is_none();
        let is_open = !checks && failed_guard.is_none() && passed;
        if is_open && verdict.suite_only_fail && can_compare && sheet.shared.is_none() {
            checks = verdict.confirm(sandbox, plan, snapshot, candidate, sheet)?;
        }
        if checks && passed {
            let fault = self.test_fault(sandbox, verdict.extra, sheet)?;
            let is_idle = fault.is_none()
                && plan.kept_test.is_err()
                && !self.hardening.is_empty()
                && !check_hardening(sandbox, plan, snapshot, self.hardening)?;
            let fault = fault.or(is_idle.then(|| IDLE.into()));
            checks = fault.is_none();
            verdict.check_diagnostic = fault.or(verdict.check_diagnostic);
            let why = plan.kept_test.as_ref().err().filter(|_| checks);
            let why = why.map(|why| format!("No test of its own: {why}."));
            sheet.meter.summary = sheet.meter.summary.take().or(why);
        } else {
            if listed && passed && !verdict.extra.is_empty() {
                self.check_extra(&verdict.extra, sheet);
            }
            if sheet.proves_again && sheet.shared.is_none() && !stopped && sheet.refused.is_empty()
            {
                let seen = verdict.check_diagnostic.take();
                let prior = (&candidate.proof, seen);
                verdict.check_diagnostic = with_lost(sandbox, (plan, snapshot), prior, sheet)?;
            }
        }
        let failed = listed && sheet.refused.is_empty();
        if failed && let Some(why) = fault_of(&probes, true) {
            sheet.refused.push((0, String::new(), why));
        }
        assert!(!checks || failed_guard.is_none());
        assert!(!sheet.meter.differential_pass || passed && verdict.suite_only_fail);
        assert!(!sheet.meter.differential_pass || failed_guard.is_none());
        if sheet.shared.is_none()
            && (!checks || !passed)
            && (probe_output.is_some()
                || verdict.check_diagnostic.is_some()
                || !verdict.failed_tests.is_empty()
                || failed_guard.is_some())
        {
            sheet.correction = Some(json!({
                "probe": probe_output,
                "check_diagnostic": verdict.check_diagnostic,
                "failed_tests": verdict.failed_tests,
                "failed_guard": failed_guard,
            }));
        }
        if checks && passed && !sheet.meter.differential_pass {
            sheet.passed = verdict.ran.iter().map(|command| shown(command)).collect();
        }
        Ok(Reply::Verify { checks, probes })
    }

    fn test_fault(
        &self,
        sandbox: &mut impl Sandbox,
        extra: Vec<[Probe; REPLAYS]>,
        sheet: &mut Sheet,
    ) -> Result<Option<String>> {
        let proof = &self.candidate.proof;
        if !self.is_split {
            return Ok(Some(
                "the patch does not say which piece mends which bug".into(),
            ));
        }
        if let Ok(tests) = self.tests
            && !tests.is_empty()
        {
            let mut faults = vec![];
            for (nr, before) in self.kept_before(sandbox, tests)? {
                if let Some(why) = fault_of(&before, false) {
                    faults.push(self.extra_fault(proof.rest.len() + 1 + nr, why, sheet));
                }
            }
            if !faults.is_empty() {
                return Ok(Some(faults.join("\n")));
            }
        }
        if sheet.proves_again
            && let Some(lost) = lost_proof(sandbox, (self.plan, self.snapshot), proof, sheet)?
        {
            return Ok(Some(lost));
        }
        let fault = self.check_extra(&extra, sheet);
        Ok(fault.or_else(|| self.tests.as_ref().err().cloned()))
    }

    fn check_extra(&self, extra: &[[Probe; REPLAYS]], sheet: &mut Sheet) -> Option<String> {
        let rest = &self.candidate.proof.rest;
        let probes = rest.iter().map(|one| &one.proof.claim);
        let tests = self.tests.iter().flatten();
        let claims = probes.chain(tests);
        assert!(self.is_split);
        assert_eq!(extra.len(), claims.clone().count());
        let mut faults = vec![];
        for (at, (probes, claim)) in extra.iter().zip(claims).enumerate() {
            let seen = super::observations(probes, claim, self.plan);
            if let Some(why) = fault_of(&seen, true) {
                faults.push(self.extra_fault(at + 1, why, sheet));
            }
        }
        (!faults.is_empty()).then(|| faults.join("\n"))
    }

    fn kept_before(
        &self,
        sandbox: &mut impl Sandbox,
        tests: &[Claim],
    ) -> Result<Vec<(usize, [Observation; REPLAYS])>> {
        assert!(self.is_split);
        assert!(!tests.is_empty());
        let (plan, snapshot) = (self.plan, self.snapshot);
        let edit = &self.candidate.edit;
        let mut broken = snapshot.patched(plan, edit).context("invalid edit")?;
        broken.retain(|patch| plan.hardening.contains_key(&patch.path));
        let tests: Vec<_> = tests.iter().map(|test| (test, &plan.recipe)).collect();
        observed(sandbox, (plan, snapshot), &tests, broken)
    }

    fn extra_fault(&self, nr: usize, why: String, sheet: &mut Sheet) -> String {
        let proof = &self.candidate.proof;
        assert!(nr > 0);
        assert!(self.is_split);
        let count = proof.rest.len() + 1;
        let (bug, told) = if nr < count {
            let title = &proof.rest[nr - 1].proof.claim.title;
            (nr, format!("its failing test {title:?} {why}"))
        } else {
            let tests = self.tests.as_ref().expect("checked tests");
            let title = &tests[nr - count].title;
            let bug = if self.plan.kept_test.is_ok() {
                nr.saturating_sub(tests.len())
            } else {
                0
            };
            (bug, format!("the test {title:?} {why}"))
        };
        if count > 1 {
            sheet.refused.push((bug, String::new(), told.clone()));
        }
        told_of(proof, bug, told)
    }
}
