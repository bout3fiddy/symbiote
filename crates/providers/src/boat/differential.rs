use super::{
    FAILED_TESTS_MAX, NEIGHBORS_MAX, ResultSet, Sandbox, apply_candidate, apply_patches,
    hardening_commands, hashes, restore_files, restore_snapshot, run_once,
};
use anyhow::Result;
use serde_json::json;
use symbiote_core::Candidate;
use symbiote_engine::{Meter, Patch, Recipe};
use symbiote_engine::{Plan, Snapshot};

pub(super) struct Differential {
    pub failed: Vec<[String; 2]>,
    pub diagnostic: Option<String>,
    pub suite_only: bool,
}

impl Differential {
    pub(super) fn from_verdict(verdict: ResultSet, passed: bool) -> Self {
        assert!(!passed || verdict.checks);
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
        meter: &mut Meter,
    ) -> Result<bool> {
        assert!(self.suite_only);
        let Some(before) = baseline(sandbox, plan, snapshot, meter)? else {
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

fn baseline(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut Meter,
) -> Result<Option<Vec<[String; 2]>>> {
    if let Some(cached) = &meter.baseline_before {
        return Ok(Some(cached.clone()));
    }
    let paths = std::slice::from_ref(&plan.target);
    let (failures, unknown) =
        run_suite(sandbox, plan, snapshot, paths, plan.recipe.clone())?.baseline();
    meter.baseline_observed = Some((failures.clone(), unknown));
    assert!(!unknown || failures.is_empty());
    assert!(failures.len() <= FAILED_TESTS_MAX);
    Ok((!unknown).then_some(failures))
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
        "guards_only": false,
        "recipe": recipe,
        "suite": true,
        "replays": 0,
        "probe": null,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    run_once(sandbox, snapshot, &config)
}

fn targeted(plan: &Plan, snapshot: &Snapshot, newly_broken: &[[String; 2]]) -> Recipe {
    let mut failing_files: Vec<String> = Vec::new();
    for [file, _] in newly_broken {
        if !failing_files.contains(file)
            && snapshot.path().join(file).is_file()
            && failing_files.len() < NEIGHBORS_MAX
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
        assert!(!failing_files.is_empty());
        assert!(
            failing_files
                .iter()
                .all(|file| newly_broken.iter().any(|test| test[0] == *file))
        );
        recheck_recipe.checks = cmds;
    }

    assert!(failing_files.len() <= NEIGHBORS_MAX);
    assert!(failing_files.len() <= newly_broken.len());
    recheck_recipe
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
