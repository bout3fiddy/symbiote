use super::NEIGHBORS_MAX;
use symbiote_engine::{Plan, Snapshot};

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
