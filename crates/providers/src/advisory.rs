pub(crate) mod osv;

use crate::{ModelProvider, inference::check_reachability};
use anyhow::Result;
use symbiote_core::advisory::{ADVISORIES_MAX, AdvisoryRecord};
use symbiote_engine::{Meter, Plan, Snapshot, advisory::Verdict};

pub(crate) fn assess(
    model: &mut impl ModelProvider,
    items: &[AdvisoryRecord],
    plan: &Plan,
    snapshot: &Snapshot,
) -> Result<Vec<Verdict>> {
    assert!(!items.is_empty());
    assert!(items.len() <= ADVISORIES_MAX);
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        assert!(item.reachable.is_none());
        let mut meter = Meter::default();
        let (reachable, reason) = check_reachability(model, item, plan, snapshot, &mut meter)?;
        results.push(Verdict { reachable, reason });
    }
    assert_eq!(items.len(), results.len());
    Ok(results)
}
