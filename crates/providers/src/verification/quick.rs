use super::verify::{Scope, examine};
use super::{MUTANTS_MAX, NEIGHBORS_MAX, ResultSet, Sandbox};
use anyhow::Result;
use serde_json::{Value, json};
use symbiote_core::{Candidate, Edit, Proof, Step};
use symbiote_engine::Patch;
use symbiote_engine::{Meter, Plan, SOURCE_BYTES_MAX, Snapshot, bounded};

pub fn trial(
    sandbox: &mut impl Sandbox,
    plan: &Plan,
    snapshot: &Snapshot,
    (proof, edit): (&Proof, &Edit),
    meter: &mut Meter,
) -> Result<Option<Value>> {
    let step = Step::Verify(Candidate {
        proof: proof.clone(),
        edit: edit.clone(),
    });
    let mut verified = Meter {
        fast: true,
        ..Default::default()
    };
    let place = (plan, snapshot);
    let reply = examine(sandbox, &step, place, Scope::Trial, &mut verified)?;
    if reply.repair_failed() {
        let evidence = verified.correction.take();
        let evidence = evidence.unwrap_or_else(|| json!({"probe": "the probe still fails"}));
        assert!(evidence.is_object());
        return Ok(Some(evidence));
    }
    assert!(verified.correction.is_none());
    meter.mutant_warning = verified.mutant_warning.take();
    if verified.checks.iter().any(|check| check.phase == "check") {
        meter.verified = Some(Box::new((reply, verified)));
    }
    Ok(None)
}

pub(super) fn unexercised(verdict: &ResultSet) -> Option<String> {
    assert!(verdict.checks);
    assert!(verdict.mutant_kills <= verdict.mutant_total);
    (verdict.mutant_total > 0 && verdict.mutant_kills == 0).then(|| {
        format!(
            "0 of {} added-line mutations were detected by the probe; verify the patch logic is \
                exercised and not overfitted",
            verdict.mutant_total
        )
    })
}

pub(super) fn mutants(
    plan: &Plan,
    snapshot: &Snapshot,
    changes: &[Patch],
) -> Vec<serde_json::Value> {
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

pub(super) fn neighbors(plan: &Plan, snapshot: &Snapshot, paths: &[String]) -> Vec<String> {
    let mut neighbor_paths = plan.missed_tests.clone();
    assert!(neighbor_paths.len() < NEIGHBORS_MAX);
    let nearest = snapshot.neighbor_path.iter().cloned();
    neighbor_paths.extend(nearest.filter(|path| !plan.missed_tests.contains(path)));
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
