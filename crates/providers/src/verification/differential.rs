use super::{
    FAILED_TESTS_MAX, NEIGHBORS_MAX, ResultSet, Sandbox, apply_candidate, apply_patches,
    hardening_commands, hashes, restore_files, restore_snapshot, run_once,
};
use anyhow::Result;
use serde_json::json;
use symbiote_core::Candidate;
use symbiote_engine::{Patch, Recipe, Sheet};
use symbiote_engine::{Plan, Snapshot};

pub(super) struct Differential {
    pub failed: Vec<[String; 2]>,
    pub diagnostic: Option<String>,
    pub suite_only: bool,
}

impl Differential {
    pub(super) fn from_verdict(verdict: ResultSet, passed: bool) -> Self {
        assert!(!passed || verdict.checks);
        assert!(verdict.failed_tests.len() <= FAILED_TESTS_MAX);
        Self {
            failed: verdict.failed_tests,
            diagnostic: verdict.check_diagnostic,
            suite_only: verdict.suite_only_fail,
        }
    }

    pub(super) fn confirm(
        &mut self,
        sandbox: &mut impl Sandbox,
        plan: &Plan,
        snapshot: &Snapshot,
        candidate: &Candidate,
        sheet: &mut Sheet,
    ) -> Result<bool> {
        assert!(self.suite_only);
        let Some(before) = known_failures(sandbox, plan, snapshot, sheet)? else {
            return Ok(false);
        };
        let newly_broken: Vec<_> = self
            .failed
            .iter()
            .filter(|t| !before.contains(t))
            .cloned()
            .collect();
        assert!(newly_broken.len() <= self.failed.len());
        assert!(newly_broken.iter().all(|test| !before.contains(test)));
        if !newly_broken.is_empty() {
            let recipe = targeted(plan, snapshot, &newly_broken);
            let (paths, originals) = apply_candidate(snapshot, plan, candidate)?;
            let result = run_suite(sandbox, plan, snapshot, &paths, recipe);
            restore_snapshot(snapshot, plan, originals, candidate)?;
            let again = result?;
            if !again.checks {
                if again.check_diagnostic.is_some() {
                    self.diagnostic = again.check_diagnostic;
                }
                if !again.suite_only_fail {
                    return Ok(false);
                }
                self.failed = newly_broken
                    .into_iter()
                    .filter(|t| again.failed_tests.contains(t))
                    .collect();
                if !self.failed.is_empty() {
                    return Ok(false);
                }
            }
        }
        assert!(self.failed.len() <= FAILED_TESTS_MAX);
        self.failed.clear();
        self.diagnostic = None;
        Ok(true)
    }
}

pub fn known_failures(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<Option<Vec<[String; 2]>>> {
    if let Some(cached) = &sheet.baseline_before {
        return Ok(Some(cached.clone()));
    }
    if plan.undo.is_some() {
        return Ok(None);
    }
    assert!(sheet.baseline_observed.is_none());
    let before = match plan.before_update() {
        Some((plain, old)) => without_update(sandbox, (plan, &plain), snapshot, old)?,
        None => measured(sandbox, plan, snapshot, std::slice::from_ref(&plan.target))?,
    };
    assert!(before.iter().flatten().count() <= FAILED_TESTS_MAX);
    sheet.baseline_observed.clone_from(&before);
    Ok(before)
}

fn measured(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    paths: &[String],
) -> Result<Option<Vec<[String; 2]>>> {
    assert!(!plan.target.is_empty());
    Ok(run_suite(sandbox, plan, snapshot, paths, plan.recipe.clone())?.baseline())
}

fn without_update(
    sandbox: &mut impl Sandbox,
    (plan, plain): (&Plan, &Plan),
    snapshot: &Snapshot,
    old: Vec<Patch>,
) -> Result<Option<Vec<[String; 2]>>> {
    assert!(plain.installed.is_none());
    assert!(!old.is_empty());
    assert_eq!(plain.key(), plan.key());
    let (paths, new) = apply_patches(snapshot, old)?;
    let ready = sandbox.prepare(plain, snapshot);
    let before = ready.and_then(|()| measured(sandbox, plain, snapshot, &paths));
    restore_files(snapshot, new)?;
    sandbox.prepare(plan, snapshot)?;
    before
}

fn run_suite(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    paths: &[String],
    recipe: Recipe,
) -> Result<ResultSet> {
    let expected = hashes(snapshot, paths)?;
    assert_eq!(recipe.runtime, plan.recipe.runtime);
    assert!(!expected.is_empty());
    let config = json!({
        "expected": expected,
        "existing": null,
        "guards": [],
        "recipe": recipe,
        "suite": true,
        "replays": 0,
        "probe": null,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    run_once(sandbox, (plan, snapshot), &config)
}

fn targeted(plan: &Plan, snapshot: &Snapshot, newly_broken: &[[String; 2]]) -> Recipe {
    let mut files = std::collections::BTreeSet::new();
    let mut targeted = Vec::new();
    assert!(newly_broken.len() <= FAILED_TESTS_MAX);
    for [file, _] in newly_broken {
        if !files.insert(file) {
            continue;
        }
        if files.len() > NEIGHBORS_MAX
            || !plan.context.contains(file)
            || !snapshot.path().join(file).is_file()
        {
            return plan.recipe.clone();
        }
        let Some(cmd) = plan.recipe.test_command(file, None) else {
            return plan.recipe.clone();
        };
        if !targeted.contains(&cmd) {
            targeted.push(cmd);
        }
    }
    assert!(files.len() <= NEIGHBORS_MAX);
    assert!(targeted.len() <= files.len());
    assert_eq!(targeted.is_empty(), newly_broken.is_empty());
    let mut recipe = plan.recipe.clone();
    if !targeted.is_empty() {
        recipe.checks = targeted;
    }
    recipe
}

pub(super) fn check_hardening(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    hardening_patches: Vec<Patch>,
) -> Result<bool> {
    assert!(!hardening_patches.is_empty());
    assert!(
        hardening_patches
            .iter()
            .all(|p| plan.hardening.contains_key(&p.path))
    );
    let h_refs: Vec<&str> = hardening_patches.iter().map(|p| p.path.as_str()).collect();
    let mut mutant_recipe = plan.recipe.clone();
    mutant_recipe.checks = hardening_commands(plan, &h_refs);
    let (h_paths, h_originals) = apply_patches(snapshot, hardening_patches)?;

    assert!(h_paths.iter().all(|path| plan.hardening.contains_key(path)));
    assert_eq!(h_paths.len(), h_originals.len());
    let mutant = run_suite(sandbox, plan, snapshot, &h_paths, mutant_recipe);
    restore_files(snapshot, h_originals)?;
    Ok(!mutant?.checks)
}
