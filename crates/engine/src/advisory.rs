mod cache;
mod inventory;
mod pages;
mod report;

use crate::{Base, Plan, Repo, Runtime, Snapshot, now_ms};
use anyhow::{Result, ensure};
use cache::Cached;
pub use pages::{BATCH_MAX, Page, Query, named};
pub use report::Report;
use serde::{Deserialize, Serialize};
use symbiote_core::advisory::{
    ADVISORIES_MAX, AdvisoryRecord, Declared, LOCKED_PACKAGES_MAX, LockedPackage,
};
use symbiote_core::pace::DAY_MS;

const DECLARED_MAX: usize = 32;

pub trait AdvisorySource {
    fn name(&self) -> &'static str;
    fn fetch(&mut self, packages: &[LockedPackage]) -> Result<Vec<AdvisoryRecord>>;
}

pub trait Reachability {
    fn assess(
        &mut self,
        items: &[AdvisoryRecord],
        plan: &Plan,
        snapshot: &Snapshot,
    ) -> Result<Vec<Verdict>>;
}

pub struct Verdict {
    pub reachable: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvisoryLedger {
    pub head: String,
    pub lock_hash: String,
    pub scanned_ms: u64,
    pub packages_scanned: usize,
    pub items: Vec<AdvisoryRecord>,
}

pub fn scan(
    repo: &Repo,
    source: &mut impl AdvisorySource,
    review: Option<&mut dyn Reachability>,
    runtime: Option<Runtime>,
    force: bool,
) -> Result<AdvisoryLedger> {
    let base = repo.base()?;
    let locked = inventory::collect_locked(repo, &base.head)?;
    let (lock_hash, packages) = (locked.hash, locked.packages);
    assert!(packages.len() <= LOCKED_PACKAGES_MAX);
    let name = source.name();
    ensure!(!name.is_empty(), "missing advisory source");
    let now_ms = now_ms()?;
    let previous = if force { None } else { cache::load(repo)? };
    let mut entry = if let Some(saved) = previous
        && saved.source == name
        && saved.ledger.lock_hash == lock_hash
        && saved.ledger.packages_scanned == packages.len()
        && now_ms.saturating_sub(saved.ledger.scanned_ms) < DAY_MS
    {
        if saved.ledger.head == base.head
            && (review.is_none() || saved.review == Some(Review { runtime }))
        {
            return Ok(saved.ledger);
        }
        saved.reset(&base.head)
    } else {
        let mut records = source.fetch(&packages)?;
        records.sort_by_key(|record| std::cmp::Reverse(record.severity));
        carry(&mut records, &locked.direct);
        ensure!(records.len() <= ADVISORIES_MAX, "too many advisories");
        ensure!(
            records
                .iter()
                .all(|r| r.reachable.is_none() && r.reason.is_none()),
            "unexpected review"
        );
        let ledger = AdvisoryLedger {
            head: base.head.clone(),
            lock_hash,
            scanned_ms: now_ms,
            packages_scanned: packages.len(),
            items: records,
        };
        Cached {
            source: name.to_owned(),
            ledger,
            review: None,
        }
    };
    assert_eq!(entry.ledger.head, base.head);
    assert_eq!(entry.source, name);
    assert!(entry.review.is_none());
    if let Some(reviewer) = review {
        if !entry.ledger.items.is_empty() {
            assess(repo, &base, runtime, reviewer, &mut entry.ledger.items)?;
        }
        entry.review = Some(Review { runtime });
    }
    ensure!(repo.base()? == base, "base changed during advisory scan");
    cache::save(repo, &entry)?;
    Ok(entry.ledger)
}

fn carry(records: &mut [AdvisoryRecord], direct: &[(LockedPackage, Declared)]) {
    for record in records {
        let is_held = |package: &LockedPackage| {
            package.ecosystem == record.ecosystem
                && package.name == record.package
                && package.version == record.version
        };
        let held = direct.iter().filter(|(package, _)| is_held(package));
        let held = held.map(|(_, declared)| declared.clone());
        record.direct = held.take(DECLARED_MAX).collect();
        assert!(record.direct.len() <= DECLARED_MAX);
        assert!(record.direct.len() <= direct.len());
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Review {
    runtime: Option<Runtime>,
}

fn assess(
    repo: &Repo,
    base: &Base,
    runtime: Option<Runtime>,
    reviewer: &mut dyn Reachability,
    items: &mut [AdvisoryRecord],
) -> Result<()> {
    assert!(!items.is_empty());
    assert!(items.len() <= ADVISORIES_MAX);
    assert!(items.iter().all(|item| item.reachable.is_none()));
    let inventory = repo.discover_base(base.clone(), runtime)?;
    let selected = inventory.selection();
    let plan = repo.plan(inventory, selected)?;
    assert_eq!(&plan.base, base);
    assert_eq!(plan.recipe.runtime, selected);
    let snapshot = repo.snapshot(&plan)?;
    let results = reviewer.assess(items, &plan, &snapshot)?;
    ensure!(results.len() == items.len(), "incomplete advisory review");
    for (item, result) in items.iter_mut().zip(results) {
        item.reachable = Some(result.reachable);
        item.reason = result.reason;
    }
    assert!(items.iter().all(|item| item.reachable.is_some()));
    Ok(())
}
