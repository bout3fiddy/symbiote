use super::{
    MUTANTS_MAX, NEIGHBORS_MAX, ResultSet, Sandbox, apply_patches, existing_test, hashes,
    restore_files, run_once,
};
use crate::Probe;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use symbiote_core::REPLAYS;
use symbiote_engine::Patch;
use symbiote_engine::{Plan, SOURCE_BYTES_MAX, Snapshot, bounded};

pub fn quick_check(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    proof: &symbiote_core::Proof,
    edit: &symbiote_core::Edit,
    meter: &mut symbiote_engine::Meter,
) -> Result<Option<serde_json::Value>> {
    let changes = snapshot.patched(plan, edit).context("invalid edit")?;

    let existing = existing_test(plan, snapshot, Some(&proof.claim))?;
    if let Some(test) = &existing {
        ensure!(
            !changes.iter().any(|change| change.path == test.path),
            "changed original test"
        );
    }
    let quick_mutants = mutants(plan, snapshot, &changes);
    let (paths, originals) = apply_patches(snapshot, changes)?;
    assert_eq!(paths.len(), originals.len());
    let mut expected = match hashes(snapshot, &paths) {
        Ok(expected) => expected,
        Err(error) => {
            restore_files(snapshot, originals)?;
            return Err(error);
        }
    };
    if let Some(test) = &existing {
        expected.insert(
            test.path.to_owned(),
            format!("{:x}", Sha256::digest(&proof.claim.probe)),
        );
    }

    let neighbor_paths = if existing.is_none() {
        neighbors(plan, snapshot, &paths)
    } else {
        Vec::new()
    };
    assert!(existing.is_none() || neighbor_paths.is_empty());
    assert!(quick_mutants.len() <= MUTANTS_MAX);
    let config = json!({
        "expected": expected,
        "existing":existing,
        "guards": [],
        "guards_only": false,
        "quick_check": true,
        "mutants": quick_mutants,
        "recipe": quick_recipe(plan,&neighbor_paths),
        "suite": false,
        "replays": REPLAYS,
        "probe": &proof.claim.probe,
        "probe_path": snapshot.probe_path,
        "target": plan.target,
    });
    let outcome = run_once(sandbox, snapshot, &config);
    restore_files(snapshot, originals)?;
    diagnose(outcome?, proof, plan, edit, meter)
}

fn diagnose(
    mut verdict: ResultSet,
    proof: &symbiote_core::Proof,
    plan: &Plan,
    edit: &symbiote_core::Edit,
    meter: &mut symbiote_engine::Meter,
) -> Result<Option<serde_json::Value>> {
    let probe_output = verdict
        .probes
        .first()
        .map(Probe::diagnostic)
        .filter(|s| !s.is_empty());

    ensure!(verdict.guards.is_empty(), "unexpected quick-check guard");
    let probes = verdict.observations(&proof.claim, plan)?;
    let passed = verdict.checks
        && probes
            .iter()
            .all(|p| *p == symbiote_core::Observation::Pass);
    if passed {
        if verdict.mutant_total > 0 && verdict.mutant_kills == 0 {
            meter.mutant_warning = Some(format!(
                "0 of {} added-line mutations were detected by the probe; verify the patch logic \
                    is exercised and not overfitted",
                verdict.mutant_total
            ));
        }
        assert!(!probes.contains(&symbiote_core::Observation::Other));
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

fn mutants(plan: &Plan, snapshot: &Snapshot, changes: &[Patch]) -> Vec<serde_json::Value> {
    let mut quick_mutants: Vec<serde_json::Value> = Vec::new();
    for patch in changes {
        if quick_mutants.len() >= MUTANTS_MAX || !plan.editable.contains_key(&patch.path) {
            continue;
        }
        if let Ok(bytes) = bounded(&snapshot.path().join(&patch.path), SOURCE_BYTES_MAX)
            && let Ok(orig) = String::from_utf8(bytes)
        {
            let need = MUTANTS_MAX - quick_mutants.len();
            for mutated in symbiote_engine::mutant::added_line_mutants(&orig, &patch.contents, need)
            {
                assert!(quick_mutants.len() < MUTANTS_MAX);
                assert!(mutated != patch.contents);
                quick_mutants.push(json!({"path": patch.path, "contents": mutated}));
            }
        }
    }

    assert!(quick_mutants.len() <= MUTANTS_MAX);
    assert!(quick_mutants.iter().all(|m| {
        m["path"]
            .as_str()
            .is_some_and(|p| plan.editable.contains_key(p))
    }));
    quick_mutants
}

fn quick_recipe(plan: &Plan, neighbors: &[String]) -> symbiote_engine::Recipe {
    let mut recipe = plan.recipe.clone();
    recipe.checks.truncate(usize::from(recipe.checks.len() > 1));
    for path in neighbors {
        if let Some(command) = recipe.test_command(path, None)
            && !recipe.checks.contains(&command)
        {
            recipe.checks.push(command);
        }
    }
    assert!(recipe.checks.len() <= 1 + NEIGHBORS_MAX);
    assert_eq!(recipe.probe_command, plan.recipe.probe_command);
    assert!(recipe.checks.iter().all(|args| !args.is_empty()));
    recipe
}

pub(super) fn neighbors(plan: &Plan, snapshot: &Snapshot, paths: &[String]) -> Vec<String> {
    let mut neighbor_paths: Vec<String> = Vec::new();
    if let Some(np) = snapshot.neighbor_path.as_deref() {
        neighbor_paths.push(np.to_owned());
    }
    for p in paths {
        if neighbor_paths.len() >= NEIGHBORS_MAX {
            break;
        }

        let is_test = plan.recipe.runtime.is_test(p);
        if is_test && !neighbor_paths.contains(p) {
            neighbor_paths.push(p.clone());
            continue;
        }
        for cand in plan.recipe.runtime.neighbor_candidates(p) {
            if neighbor_paths.len() >= NEIGHBORS_MAX {
                break;
            }
            if !neighbor_paths.contains(&cand)
                && plan.context.contains(&cand)
                && snapshot.path().join(&cand).is_file()
            {
                neighbor_paths.push(cand);
                break;
            }
        }
    }

    assert_eq!(
        neighbor_paths
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        neighbor_paths.len()
    );
    assert!(neighbor_paths.len() <= NEIGHBORS_MAX);
    assert!(
        neighbor_paths
            .iter()
            .all(|path| plan.recipe.runtime.is_test(path))
    );
    neighbor_paths
}
