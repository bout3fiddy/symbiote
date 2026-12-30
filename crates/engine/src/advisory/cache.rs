use super::{ADVISORIES_MAX, AdvisoryLedger, LOCKED_PACKAGES_MAX, Locked, Review};
use crate::{Repo, atomic, bounded};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use symbiote_core::pace::DAY_MS;

const FILE: &str = "advisory-ledger.json";
const LEDGER_BYTES_MAX: usize = 4 * 1024 * 1024;
const HASH_CHARS: usize = 64;
const SOURCE_BYTES_MAX: usize = 64;

const _: () = {
    assert!(LEDGER_BYTES_MAX > ADVISORIES_MAX * HASH_CHARS);
    assert!(SOURCE_BYTES_MAX < LEDGER_BYTES_MAX);
};

#[derive(Serialize, Deserialize)]
pub(super) struct Cached {
    #[serde(default)]
    pub source: String,
    pub review: Option<Review>,
    #[serde(flatten)]
    pub ledger: AdvisoryLedger,
}

impl Cached {
    pub fn is_current(&self, source: &str, locked: &Locked, now_ms: u64) -> bool {
        assert!(!source.is_empty());
        assert_eq!(locked.hash.len(), HASH_CHARS);
        self.source == source
            && self.ledger.lock_hash == locked.hash
            && self.ledger.packages_scanned == locked.packages.len()
            && now_ms
                .checked_sub(self.ledger.scanned_ms)
                .is_some_and(|age_ms| age_ms < DAY_MS)
    }

    pub fn reset(mut self, head: &str) -> Self {
        self.ledger.head = head.to_owned();
        self.review = None;
        for item in &mut self.ledger.items {
            item.reachable = None;
            item.reason = None;
        }
        assert!(
            self.ledger
                .items
                .iter()
                .all(|item| item.reachable.is_none())
        );
        assert!(self.ledger.items.iter().all(|item| item.reason.is_none()));
        self
    }

    fn validate(&self) -> Result<()> {
        let ledger = &self.ledger;
        ensure!(
            !self.source.is_empty() && self.source.len() <= SOURCE_BYTES_MAX,
            "invalid advisory source"
        );
        ensure!(ledger.lock_hash.len() == HASH_CHARS, "invalid lock hash");
        ensure!(
            matches!(ledger.head.len(), 40 | 64),
            "invalid advisory revision"
        );
        for hash in [&ledger.head, &ledger.lock_hash] {
            ensure!(
                hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid advisory digest"
            );
        }
        ensure!(
            ledger.packages_scanned <= LOCKED_PACKAGES_MAX,
            "invalid package count"
        );
        ensure!(
            ledger.items.len() <= ADVISORIES_MAX,
            "invalid advisory count"
        );
        for item in &ledger.items {
            ensure!(
                !item.id.is_empty() && !item.package.is_empty(),
                "invalid advisory identity"
            );
            ensure!(
                item.reachable.is_some() == self.review.is_some(),
                "partial review"
            );
            ensure!(
                item.reason.is_none() || self.review.is_some(),
                "unexpected review reason"
            );
        }
        Ok(())
    }
}

pub(super) fn load(repo: &Repo) -> Result<Option<Cached>> {
    let path = repo.state_dir.join(FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let raw = bounded(&path, LEDGER_BYTES_MAX)?;
    assert!(raw.len() <= LEDGER_BYTES_MAX);
    let saved: Cached = serde_json::from_slice(&raw)?;
    if saved.source.is_empty() {
        return Ok(None);
    }
    saved.validate()?;
    assert!(saved.ledger.items.len() <= ADVISORIES_MAX);
    Ok(Some(saved))
}

pub(super) fn is_overtaken(repo: &Repo, began_ms: u64, now_ms: u64) -> bool {
    assert!(began_ms > 0);
    assert!(repo.state_dir.is_absolute());
    matches!(load(repo), Ok(Some(saved))
        if saved.ledger.scanned_ms > began_ms && saved.ledger.scanned_ms <= now_ms)
}

pub(super) fn save(repo: &Repo, entry: &Cached) -> Result<()> {
    entry.validate()?;
    assert!(entry.ledger.packages_scanned <= LOCKED_PACKAGES_MAX);
    assert!(entry.ledger.items.len() <= ADVISORIES_MAX);
    let bytes = serde_json::to_vec_pretty(entry)?;
    ensure!(bytes.len() <= LEDGER_BYTES_MAX, "oversized advisory ledger");
    atomic(&repo.state_dir, FILE, &bytes)
}

#[derive(PartialEq)]
pub struct Revision {
    head: String,
    ledger: Option<(u64, std::time::SystemTime)>,
    open: Vec<(u64, u64)>,
}

pub fn revision(repo: &Repo) -> Result<Revision> {
    use std::os::unix::fs::MetadataExt;
    let path = repo.state_dir.join(FILE);
    let ledger = match path.metadata() {
        Ok(info) => Some((info.ino(), info.modified()?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let sql = "SELECT json_array(id, after_ms) FROM line WHERE kind = 'bug'
        AND state <> 'done' AND body ->> '$.update' IS NOT NULL ORDER BY id";
    let open: Vec<(u64, u64)> = repo.read(sql, [])?;
    assert!(open.is_sorted());
    assert!(open.iter().all(|(id, _)| *id > 0));
    Ok(Revision {
        head: repo.base()?.head,
        ledger,
        open,
    })
}
