mod cache;
mod inventory;
mod pages;
mod report;
mod update;

use crate::{Base, Plan, Repo, Runtime, Snapshot, now_ms};
use anyhow::{Result, ensure};
use cache::Cached;
pub use cache::{Revision, revision};
use inventory::Locked;
pub use pages::{BATCH_MAX, Page, Query, named};
pub use report::Report;
use serde::{Deserialize, Serialize};
use symbiote_core::advisory::{
    ADVISORIES_MAX, AdvisoryRecord, Declared, LOCKED_PACKAGES_MAX, LockedPackage,
};
use symbiote_core::pace::DAY_MS;
pub use update::{RELEASE_AGE_SECS, Resolution, Resolved};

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
    let locked = inventory::collect_locked(repo, &base.head, &|| Ok(()))?;
    assert!(locked.packages.len() <= LOCKED_PACKAGES_MAX);
    let name = source.name();
    ensure!(!name.is_empty(), "missing advisory source");
    let now_ms = now_ms()?;
    let previous = if force { None } else { cache::load(repo)? };
    let mut entry = if let Some(saved) = previous
        && saved.is_current(name, &locked, now_ms)
    {
        if saved.ledger.head == base.head
            && (review.is_none() || saved.review == Some(Review { runtime }))
        {
            return Ok(saved.ledger);
        }
        saved.reset(&base.head)
    } else {
        let records = source.fetch(&locked.packages)?;
        Cached {
            source: name.to_owned(),
            ledger: ledger(base.head.clone(), locked, records, now_ms)?,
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
    if !cache::is_overtaken(repo, now_ms, crate::now_ms()?) {
        cache::save(repo, &entry)?;
    }
    Ok(entry.ledger)
}

pub enum Due {
    Now(Wanted),
    At(Schedule),
}

pub struct Schedule {
    pub at_ms: u64,
    pub has_work: bool,
}

pub struct Wanted {
    head: String,
    locked: Locked,
    began_ms: u64,
}

impl Wanted {
    pub fn packages(&self) -> &[LockedPackage] {
        &self.locked.packages
    }
}

pub fn due(
    repo: &Repo,
    (source, runtime): (&str, Option<Runtime>),
    now_ms: u64,
    check: &dyn Fn() -> Result<()>,
) -> Result<Due> {
    ensure!(!source.is_empty(), "missing advisory source");
    let head = repo.base()?.head;
    let locked = inventory::collect_locked(repo, &head, check)?;
    assert!(locked.packages.len() <= LOCKED_PACKAGES_MAX);
    if let Some(saved) = cache::load(repo)?
        && saved.is_current(source, &locked, now_ms)
    {
        let next = repo.line_up_updates(&saved.ledger, runtime, now_ms, check)?;
        assert!(next.at_ms > now_ms);
        return Ok(Due::At(next));
    }
    Ok(Due::Now(Wanted {
        head,
        locked,
        began_ms: now_ms,
    }))
}

pub fn record(
    repo: &Repo,
    (source, runtime): (&str, Option<Runtime>),
    (wanted, records): (Wanted, Vec<AdvisoryRecord>),
    now_ms: u64,
    check: &dyn Fn() -> Result<()>,
) -> Result<Option<Schedule>> {
    assert!(!source.is_empty());
    assert!(!wanted.head.is_empty());
    let head = repo.base()?.head;
    let is_moved = head != wanted.head
        && inventory::collect_locked(repo, &head, check)?.hash != wanted.locked.hash;
    if is_moved || cache::is_overtaken(repo, wanted.began_ms, now_ms) {
        return Ok(None);
    }
    let entry = Cached {
        source: source.to_owned(),
        ledger: ledger(wanted.head, wanted.locked, records, wanted.began_ms)?,
        review: None,
    };
    cache::save(repo, &entry)?;
    repo.line_up_updates(&entry.ledger, runtime, now_ms, check)
        .map(Some)
}

fn ledger(
    head: String,
    locked: Locked,
    mut records: Vec<AdvisoryRecord>,
    scanned_ms: u64,
) -> Result<AdvisoryLedger> {
    records.sort_by_key(|record| std::cmp::Reverse(record.severity));
    carry(&mut records, &locked.direct);
    ensure!(records.len() <= ADVISORIES_MAX, "too many advisories");
    ensure!(
        records
            .iter()
            .all(|r| r.reachable.is_none() && r.reason.is_none()),
        "unexpected review"
    );
    assert!(!head.is_empty());
    Ok(AdvisoryLedger {
        head,
        lock_hash: locked.hash,
        scanned_ms,
        packages_scanned: locked.packages.len(),
        items: records,
    })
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
        let mut held: Vec<_> = held.collect();
        let more = held.len().saturating_sub(DECLARED_MAX);
        held.truncate(DECLARED_MAX);
        record.direct = held;
        record.direct_more = (more > 0).then_some(more);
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
