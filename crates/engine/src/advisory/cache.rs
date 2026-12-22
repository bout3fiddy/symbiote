use super::{ADVISORIES_MAX, AdvisoryLedger, LOCKED_PACKAGES_MAX, Review};
use crate::{Repo, atomic, bounded};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

const FILE: &str = "advisories.json";
const LEDGER_BYTES_MAX: usize = 512 * 1024;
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

pub(super) fn lock(repo: &Repo) -> Result<std::fs::File> {
    let _state = repo.lock()?;
    let path = repo.state_dir.join("advisories.lock");
    assert_eq!(path.parent(), Some(repo.state_dir.as_path()));
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.try_lock()
        .context("another advisory scan is running")?;
    Ok(file)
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

pub(super) fn save(repo: &Repo, entry: &Cached) -> Result<()> {
    entry.validate()?;
    assert!(entry.ledger.packages_scanned <= LOCKED_PACKAGES_MAX);
    assert!(entry.ledger.items.len() <= ADVISORIES_MAX);
    let bytes = serde_json::to_vec_pretty(entry)?;
    ensure!(bytes.len() <= LEDGER_BYTES_MAX, "oversized advisory ledger");
    atomic(&repo.state_dir, FILE, &bytes)
}
