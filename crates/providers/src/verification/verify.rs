use super::{
    NEIGHBORS_MAX, ResultSet, Sandbox, TIMINGS_MAX, apply_candidate, hardening_commands, hashes,
    quick, restore_snapshot, run_once,
};
use crate::Probe;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use symbiote_core::{Candidate, Claim, Observation};
use symbiote_core::{REPLAYS, Reply, Step};
use symbiote_engine::{PROBE_BYTES_MAX, Plan, Snapshot, bounded};
use symbiote_engine::{Patch, Sheet};

use super::differential::{Differential, check_hardening};

struct Guards<'a> {
    valid: bool,
    broken: Option<&'a Claim>,
}

impl Guards<'_> {
    fn passed(&self) -> bool {
        self.valid && self.broken.is_none()
    }
}

pub fn check(
    sandbox: &mut impl Sandbox,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<Reply> {
    let scope = if matches!(step, Step::Verify(_)) && sheet.fast {
        Scope::Fast
    } else {
        Scope::Full
    };
    examine(sandbox, step, (plan, snapshot), scope, sheet)
}

pub(super) fn examine(
    sandbox: &mut impl Sandbox,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    scope: Scope,
    sheet: &mut Sheet,
) -> Result<Reply> {
    let mut hardening = match step {
        Step::Verify(candidate) => snapshot
            .patched(plan, &candidate.edit)
            .context("invalid edit")?,
        _ => Vec::new(),
    };
    hardening.retain(|patch| plan.hardening.contains_key(&patch.path));
    assert!(hardening.is_empty() || matches!(step, Step::Verify(_)));
    assert!(hardening.len() <= plan.hardening.len());
    let options = Checks {
        hardening: !hardening.is_empty(),
        scope,
    };
    let mut verdict = run(sandbox, step, plan, snapshot, options)?;
    sheet.meter.checks = std::mem::take(&mut verdict.timings);
    assert!(sheet.meter.checks.len() <= TIMINGS_MAX);
    let guards = guard_results(plan, step, &mut verdict, sheet)?;
    match step {
        Step::Baseline => baseline(plan, snapshot, verdict, guards, sheet),
        Step::Prove(claim) => prove(plan, claim, verdict, sheet),
        Step::Verify(candidate) => {
            let context = Verification {
                plan,
                snapshot,
                candidate,
                hardening,
            };
            context.finish(sandbox, verdict, guards, scope, sheet)
        }
        _ => bail!("unsupported sandbox action"),
    }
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
    let outcome = configuration(plan, snapshot, step, &paths, probe, options)
        .and_then(|config| run_once(sandbox, snapshot, &config));
    if let Step::Verify(candidate) = step {
        assert_eq!(paths.len(), originals.len());
        restore_snapshot(snapshot, plan, originals, candidate)?;
    } else {
        assert!(originals.is_empty());
    }
    outcome
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Full,
    Fast,
    Trial,
}

struct Checks {
    hardening: bool,
    scope: Scope,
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
        let trial = self.scope == Scope::Trial;
        if self.scope != Scope::Full {
            recipe
                .checks
                .truncate(usize::from(!trial || recipe.checks.len() > 1));
            let neighbors = if existing {
                Vec::new()
            } else {
                quick::neighbors(plan, snapshot, paths)
            };
            assert!(neighbors.len() <= NEIGHBORS_MAX);
            assert!(!existing || neighbors.is_empty());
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
        if self.scope == Scope::Full {
            assert!(recipe.checks.starts_with(&plan.recipe.checks));
            assert!(recipe.checks.len() <= plan.recipe.checks.len() + 1);
        }
        if let Some(first) = plan.recipe.checks.first()
            && !trial
        {
            assert_eq!(recipe.checks.first(), Some(first));
        }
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
    assert!(options.scope == Scope::Full || matches!(step, Step::Verify(_)));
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
    let guards_only = matches!(step, Step::Baseline) && !plan.guards.is_empty();
    let verify_recipe = options.recipe(plan, snapshot, paths, existing.is_some());
    assert_eq!(
        expected.len(),
        paths.len() + usize::from(existing.is_some())
    );
    let is_recorded = plan.knobs.recording && matches!(step, Step::Prove(_)) && existing.is_none();
    let config = json!({
        "recorder": is_recorded.then(|| plan.recipe.recorder()).flatten(),
        "expected": expected,
        "existing": existing,
        "guards": plan.guards.iter().map(|(_, c)| &c.probe).collect::<Vec<_>>(),
        "guards_only": guards_only,
        "named_failure_checks": verify_recipe.named_failure_checks(),
        "recipe": verify_recipe,
        "suite": !matches!(step, Step::Prove(_)) && !guards_only,
        "replays": REPLAYS,
        "probe": probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });

    assert_eq!(config["probe"].is_null(), matches!(step, Step::Baseline));
    assert!(!guards_only || config["suite"] == false);
    assert!(!matches!(step, Step::Verify(_)) || config["suite"] == true);
    assert!(!matches!(step, Step::Prove(_)) || config["suite"] == false);
    Ok(config)
}

pub fn experiment(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    claim: Claim,
) -> Result<serde_json::Value> {
    assert!(claim.existing.is_none());
    assert!(!claim.probe.is_empty());
    let options = Checks {
        hardening: false,
        scope: Scope::Full,
    };
    let (paths, probe) = ([plan.target.clone()], claim.probe.clone());
    let step = Step::Prove(claim);
    let mut config = configuration(plan, snapshot, &step, &paths, Some(&probe), options)?;
    config["replays"] = json!(1);
    config["recorder"] = serde_json::Value::Null;
    let mut verdict = run_once(sandbox, snapshot, &config)?;
    ensure!(verdict.checks, "sandbox preparation failed");
    let ran = verdict.probes.pop().context("missing test run")?;
    ensure!(verdict.probes.is_empty(), "wrong replay count");
    assert_eq!(config["suite"], false);
    Ok(json!(ran))
}

fn guard_results<'a>(
    plan: &'a Plan,
    step: &Step,
    verdict: &mut ResultSet,
    sheet: &mut Sheet,
) -> Result<Guards<'a>> {
    let guards_only = matches!(step, Step::Baseline) && !plan.guards.is_empty();
    let run_guards = guards_only
        || (!matches!(step, Step::Prove(_)) && (verdict.checks || verdict.suite_only_fail));
    ensure!(
        verdict.guards.len() == if run_guards { plan.guards.len() } else { 0 },
        "incomplete guard replay"
    );
    assert!(!run_guards || !matches!(step, Step::Prove(_)));
    assert!(!guards_only || run_guards);
    let mut broken = None;
    let mut valid = true;
    for ((id, claim), probe) in plan.guards.iter().zip(std::mem::take(&mut verdict.guards)) {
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
        sheet.meter.guards.insert(*id, label.to_owned());
    }

    assert!(verdict.guards.is_empty());
    assert!(run_guards || broken.is_none());
    assert!(run_guards || valid);
    Ok(Guards { valid, broken })
}

fn baseline(
    plan: &Plan,
    snapshot: &Snapshot,
    verdict: ResultSet,
    guards: Guards<'_>,
    sheet: &mut Sheet,
) -> Result<Reply> {
    let checks = verdict.checks && guards.passed();
    let guards_only = !plan.guards.is_empty();
    let Guards { valid, broken } = guards;
    ensure!(verdict.probes.is_empty(), "unexpected probe");
    if !guards_only {
        sheet.baseline_observed = Some(verdict.baseline());
    }
    assert!(!checks || valid);
    assert!(!checks || broken.is_none());
    if valid && let Some(claim) = broken {
        assert!(guards_only);
        return Ok(Reply::Recurrence(claim.clone()));
    }
    if !checks && !guards_only {
        let candidates = verdict.failure.into_iter().chain(verdict.failed_tests);
        for [path, title] in candidates {
            if plan.context.contains(&path)
                && plan.recipe.test_command(&path, Some(&title)).is_some()
                && let Ok(bytes) = bounded(&snapshot.path().join(&path), PROBE_BYTES_MAX)
                && let Ok(probe) = String::from_utf8(bytes)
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
    Ok(Reply::Baseline(checks))
}

fn prove(plan: &Plan, claim: &Claim, mut verdict: ResultSet, sheet: &mut Sheet) -> Result<Reply> {
    let probe_output = verdict
        .probes
        .first()
        .map(Probe::diagnostic)
        .filter(|s| !s.is_empty());

    assert!(verdict.guards.is_empty());
    assert!(verdict.timings.is_empty());
    sheet.meter.recording = verdict.recording.take();
    let probes = verdict.observations(claim, plan)?;
    if probe_output.is_some() || verdict.check_diagnostic.is_some() {
        sheet.correction = Some(json!({
            "probe": probe_output,
            "check_diagnostic": verdict.check_diagnostic,
            "failed_tests": verdict.failed_tests,
            "failed_guard": serde_json::Value::Null,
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
        scope: Scope,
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
        let mut checks = verdict.checks && guards.passed();
        let mut failures = Differential::from_verdict(verdict, checks);
        if !checks && failures.suite_only && guards.passed() && passed && scope == Scope::Full {
            checks = failures.confirm(sandbox, plan, snapshot, candidate, sheet)?;
            if checks {
                sheet.meter.differential_pass = true;
            }
        }
        if checks
            && passed
            && !hardening.is_empty()
            && !check_hardening(sandbox, plan, snapshot, hardening)?
        {
            checks = false;
            failures.diagnostic =
                Some("hardening edit did not fail when production edit was reverted".into());
        }
        assert!(!checks || guards.passed());
        assert!(!sheet.meter.differential_pass || passed);
        let failed_guard = guards.broken.map(|claim| claim.title.as_str());
        let Differential {
            failed: effective_failed,
            diagnostic: effective_diag,
            ..
        } = failures;
        assert!(!sheet.meter.differential_pass || guards.passed());
        assert!(!checks || failed_guard.is_none());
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
        Ok(Reply::Verify { checks, probes })
    }
}
