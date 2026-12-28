use anyhow::{Result, ensure};
use std::collections::{BTreeSet, VecDeque};
use symbiote_core::advisory::{ADVISORIES_MAX, LOCKED_PACKAGES_MAX, LockedPackage};

pub const BATCH_MAX: usize = 256;
const PAGES_MAX: usize = 64;

const _: () = {
    assert!(BATCH_MAX > 0);
    assert!(BATCH_MAX <= LOCKED_PACKAGES_MAX);
    assert!(PAGES_MAX > 0);
};

pub type Query<'a> = (&'a LockedPackage, Option<String>);

#[derive(Default)]
pub struct Page {
    pub ids: Vec<String>,
    pub next: Option<String>,
}

pub fn named(
    packages: &[LockedPackage],
    mut ask: impl FnMut(&[Query]) -> Result<Vec<Page>>,
) -> Result<BTreeSet<(&LockedPackage, String)>> {
    let mut open: VecDeque<Query> = packages.iter().map(|package| (package, None)).collect();
    let mut found = BTreeSet::new();
    let batches_max = packages.len().div_ceil(BATCH_MAX) + PAGES_MAX;
    assert_eq!(open.len(), packages.len());
    assert!(batches_max >= PAGES_MAX);
    for _ in 0..batches_max {
        let batch: Vec<Query> = open.drain(..open.len().min(BATCH_MAX)).collect();
        if batch.is_empty() {
            return Ok(found);
        }
        let pages = ask(&batch)?;
        ensure!(pages.len() == batch.len(), "incomplete advisory batch");
        for ((package, _), page) in batch.into_iter().zip(pages) {
            found.extend(page.ids.into_iter().map(|id| (package, id)));
            open.extend(page.next.map(|next| (package, Some(next))));
        }
        ensure!(
            found.len() <= ADVISORIES_MAX,
            "too many advisories to look at"
        );
    }
    ensure!(open.is_empty(), "the advisories never came to a last page");
    Ok(found)
}
