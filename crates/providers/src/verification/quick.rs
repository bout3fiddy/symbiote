use super::verify::{Scope, examine};
use super::{NEIGHBORS_MAX, Sandbox};
use anyhow::Result;
use serde_json::{Value, json};
use symbiote_core::{Candidate, Step};
use symbiote_engine::{Plan, Sheet, Snapshot};

pub fn trial(
    sandbox: &mut impl Sandbox,
    place: (&Plan, &Snapshot),
    candidate: &Candidate,
    sheet: &mut Sheet,
) -> Result<Option<Value>> {
    let step = Step::Verify(candidate.clone());
    let mut verified = Sheet {
        fast: sheet.fast,
        baseline_before: sheet.baseline_before.clone(),
        ..Default::default()
    };
    let scope = [Scope::Full, Scope::Trial][usize::from(sheet.fast)];
    let reply = crate::timed(&mut verified, |sheet| {
        examine(sandbox, &step, place, scope, sheet)
    })?;
    if let Some((failures, unknown)) = verified.baseline_observed.take() {
        sheet.baseline_before = (!unknown).then(|| failures.clone());
        sheet.baseline_observed = Some((failures, unknown));
    }
    if reply.repair_failed() {
        let evidence = verified.correction.take();
        let evidence = evidence.unwrap_or_else(|| json!({"probe": "the probe still fails"}));
        assert!(evidence.is_object());
        return Ok(Some(evidence));
    }
    assert!(verified.correction.is_none());
    if verified
        .meter
        .checks
        .iter()
        .any(|check| check.phase == "check")
    {
        sheet.ahead = Some(Box::new((reply, verified)));
    }
    Ok(None)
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
