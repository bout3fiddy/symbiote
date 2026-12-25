pub(crate) mod osv;

use crate::{ModelProvider, inference::check_reachability, machine::Machine};
use anyhow::Result;
use symbiote_core::advisory::{ADVISORIES_MAX, AdvisoryRecord};
use symbiote_engine::{Plan, Sheet, Snapshot, advisory::Verdict};

pub(crate) fn assess(
    model: &mut impl ModelProvider,
    items: &[AdvisoryRecord],
    place: (&Plan, &Snapshot, &dyn Machine),
) -> Result<Vec<Verdict>> {
    assert!(!items.is_empty());
    assert!(items.len() <= ADVISORIES_MAX);
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        assert!(item.reachable.is_none());
        let mut sheet = Sheet::default();
        let (reachable, reason) = check_reachability(model, item, place, &mut sheet)?;
        results.push(Verdict { reachable, reason });
    }
    assert_eq!(items.len(), results.len());
    Ok(results)
}
