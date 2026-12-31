use super::{
    FAILED_TESTS_MAX, NEIGHBORS_MAX, ResultSet, Sandbox, apply_candidate, apply_patches,
    hardening_commands, hashes, restore_files, restore_snapshot, run_once,
};
use crate::inference::shown;
use anyhow::{Result, ensure};
use serde_json::json;
use symbiote_core::Candidate;
use symbiote_engine::{Patch, Recipe, Sheet};
use symbiote_engine::{Plan, Snapshot};

const UNNAMED: &str = "command";
const LOOKS_MAX: usize = 3;

impl ResultSet {
    fn failures(&self) -> Vec<[String; 2]> {
        assert!(!self.checks);
        assert!(self.failed_tests.len() <= FAILED_TESTS_MAX);
        if !self.failed_tests.is_empty() {
            return self.failed_tests.clone();
        }
        let failed = self.timings.iter().rfind(|check| check.phase == "check");
        let code = failed.expect("failed check").code;
        let detail = crate::machine::digest(&json!([code, self.check_diagnostic]));
        vec![[UNNAMED.into(), detail]]
    }

    pub(super) fn confirm(
        &mut self,
        sandbox: &mut impl Sandbox,
        plan: &Plan,
        snapshot: &Snapshot,
        candidate: &Candidate,
        sheet: &mut Sheet,
    ) -> Result<bool> {
        assert!(self.suite_only_fail && !self.checks);
        assert!(self.ran.len() >= plan.recipe.checks.len());
        sheet.is_own = false;
        let Some(before) = known_failures(sandbox, plan, snapshot, sheet)? else {
            return Ok(false);
        };
        self.failed_tests.retain(|test| !before.contains(test));
        if !self.failed_tests.is_empty() {
            let (paths, originals) = apply_candidate(snapshot, plan, candidate)?;
            let mut run =
                |recipe: Recipe| run_suite(sandbox, plan, snapshot, &paths, recipe.patient());
            let result = (|| {
                if let Some(recipe) = targeted(plan, snapshot, &self.failed_tests)
                    && recipe.checks != self.ran
                {
                    let single = run(recipe)?;
                    if !single.checks {
                        return Ok(single);
                    }
                }
                let mut full = plan.recipe.clone();
                full.checks.clone_from(&self.ran);
                run(full)
            })();
            restore_snapshot(snapshot, plan, originals, candidate)?;
            let again = result?;
            if again.checks {
                let checks = &mut sheet.meter.checks;
                let clean = again.timings.iter().enumerate().all(|(i, check)| {
                    check.phase == "check" && check.index == i && check.code == 0
                });
                ensure!(
                    clean && again.timings.len() == self.ran.len(),
                    "incomplete rerun"
                );
                checks.retain(|check| check.phase != "check");
                ensure!(
                    checks.len() + again.timings.len() <= super::TIMINGS_MAX,
                    "too many checks"
                );
                checks.extend(again.timings);
                self.checks = true;
                self.suite_only_fail = false;
            } else {
                self.check_diagnostic = again.check_diagnostic.or(self.check_diagnostic.take());
                if !again.suite_only_fail || again.timings.iter().any(|check| check.code == 124) {
                    return Ok(false);
                }
                self.failed_tests = again.failed_tests;
                self.failed_tests.retain(|test| !before.contains(test));
                if !self.failed_tests.is_empty() {
                    sheet.is_own = plan.undo.is_none() && before.is_empty();
                    return Ok(false);
                }
            }
        }
        sheet.meter.differential_pass = !self.checks;
        self.failed_tests.clear();
        self.check_diagnostic = None;
        Ok(true)
    }
}

pub fn known_failures(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<Option<Vec<[String; 2]>>> {
    let known = sheet.baseline_before.as_ref();
    if let Some(cached) = known.or(sheet.baseline_observed.as_ref()) {
        return Ok(Some(cached.clone()));
    }
    if plan.undo.is_some() {
        return Ok(None);
    }
    assert!(sheet.baseline_observed.is_none());
    let before = on_base(sandbox, plan, snapshot, None)?.baseline();
    assert!(before.iter().flatten().count() <= FAILED_TESTS_MAX);
    sheet.baseline_observed.clone_from(&before);
    Ok(before)
}

pub(super) fn is_shared(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    (seen, ran): (&ResultSet, &[Vec<String>]),
    is_fast: bool,
    sheet: &mut Sheet,
) -> Result<bool> {
    assert!(seen.failed_at().is_some());
    assert!(!seen.checks);
    if seen.timings.iter().any(|check| check.code == 124) {
        sheet.is_own = false;
        return Ok(false);
    }
    let plain = plan.before_update();
    let is_there = |command: &&Vec<String>| {
        let is_path = |arg: &&String| arg.starts_with("./") || plan.recipe.is_test(arg);
        let mut paths = command
            .iter()
            .filter(is_path)
            .filter(|arg| !arg.contains("..."));
        let is_old = |(plain, _): &(Plan, _)| plain.recipe.checks.contains(*command);
        plain.as_ref().is_none_or(is_old) && paths.all(|path| snapshot.path().join(path).exists())
    };
    let last = ran.last().filter(is_there);
    let Some(last) = last.filter(|_| plan.undo.is_none()) else {
        sheet.is_own = plan.undo.is_none() && seen.suite_only_fail;
        return Ok(false);
    };
    let command = shown(last);
    let checks: Vec<_> = ran.iter().filter(is_there).cloned().collect();
    let is_red = |check: &Vec<String>| {
        let known = sheet.known.get(&shown(check));
        known.is_some_and(|known| !known.is_empty())
    };
    if !sheet.known.contains_key(&command)
        && !checks.iter().any(is_red)
        && let Some((cmd, twice)) = measured_twice(sandbox, (plan, snapshot), &checks)?
    {
        sheet.fresh.insert(cmd.clone());
        sheet.known.insert(cmd, twice);
    }
    let known = sheet.known.get(&command);
    let is_clean = plan.undo.is_none() && known.is_some_and(Vec::is_empty);
    let known = known.map_or(&[][..], Vec::as_slice);
    let is_shared = (is_fast || !seen.suite_only_fail)
        && seen.failures().iter().all(|test| known.contains(test));
    sheet.shared = is_shared.then_some(command);
    sheet.is_own = is_clean && !is_shared;
    Ok(is_shared)
}

fn measured_twice(
    sandbox: &mut impl Sandbox,
    (plan, snapshot): (&Plan, &Snapshot),
    checks: &[Vec<String>],
) -> Result<Option<(String, Vec<[String; 2]>)>> {
    assert!(!checks.is_empty());
    let mut seen = std::collections::BTreeMap::<usize, Vec<[String; 2]>>::new();
    for _ in 0..LOOKS_MAX {
        let before = on_base(sandbox, plan, snapshot, Some(checks.to_vec()))?;
        let Some(at) = before.failed_at() else {
            return Ok(before
                .checks
                .then(|| (shown(&checks[checks.len() - 1]), vec![])));
        };
        let failed = shown(&checks[at]);
        let failures = before.failures();
        let previous = seen.entry(at).or_default();
        let is_seen = |failure: &[String; 2]| previous.contains(failure);
        let (twice, once): (Vec<_>, Vec<_>) = failures.into_iter().partition(is_seen);
        if !twice.is_empty() {
            return Ok(Some((failed, twice)));
        }
        previous.extend(once);
    }
    assert!(seen.len() <= LOOKS_MAX);
    Ok(None)
}

pub(super) fn is_unnamed(known: &[[String; 2]]) -> bool {
    assert!(known.len() <= FAILED_TESTS_MAX);
    known.iter().any(|[kind, _]| kind == UNNAMED)
}

fn on_base(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    checks: Option<Vec<Vec<String>>>,
) -> Result<ResultSet> {
    assert!(plan.undo.is_none());
    match plan.before_update() {
        Some((plain, old)) => without_update(sandbox, (plan, &plain), snapshot, (old, checks)),
        None => {
            let target = std::slice::from_ref(&plan.target);
            measured(sandbox, plan, snapshot, (target, checks))
        }
    }
}

fn measured(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    (paths, checks): (&[String], Option<Vec<Vec<String>>>),
) -> Result<ResultSet> {
    assert!(!plan.target.is_empty());
    let mut recipe = plan.recipe.clone();
    recipe.checks = checks.unwrap_or(recipe.checks);
    assert!(!recipe.checks.is_empty());
    run_suite(sandbox, plan, snapshot, paths, recipe.patient())
}

fn without_update(
    sandbox: &mut impl Sandbox,
    (plan, plain): (&Plan, &Plan),
    snapshot: &Snapshot,
    (old, checks): (Vec<Patch>, Option<Vec<Vec<String>>>),
) -> Result<ResultSet> {
    assert!(plain.installed.is_none());
    assert!(!old.is_empty());
    assert_eq!(plain.key(), plan.key());
    let (paths, new) = apply_patches(snapshot, old)?;
    let ready = sandbox.prepare(plain, snapshot);
    let before = ready.and_then(|()| measured(sandbox, plain, snapshot, (&paths, checks)));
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
    let reach = super::reach(&plan.recipe, &recipe, true);
    let mut plan = plan.clone();
    plan.recipe = recipe;
    let config = json!({
        "expected": expected,
        "existing": null,
        "guards": [],
        "recipe": plan.recipe,
        "suite": true,
        "replays": 0,
        "probe": null,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    let mut seen = run_once(sandbox, (&plan, snapshot), &config, reach)?;
    seen.ran = plan.recipe.checks;
    assert!(!seen.ran.is_empty());
    Ok(seen)
}

fn targeted(plan: &Plan, snapshot: &Snapshot, newly_broken: &[[String; 2]]) -> Option<Recipe> {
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
            return None;
        }
        let cmd = plan.recipe.test_command(file, None)?;
        if !targeted.contains(&cmd) {
            targeted.push(cmd);
        }
    }
    assert!(files.len() <= NEIGHBORS_MAX);
    assert!(targeted.len() <= files.len());
    assert_eq!(targeted.is_empty(), newly_broken.is_empty());
    let mut recipe = plan.recipe.clone();
    recipe.checks = targeted;
    Some(recipe)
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
