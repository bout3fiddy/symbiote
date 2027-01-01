use super::source::{SourceMatch, bug_of_run, candidate_digest, lookup_source, severity_label};
use super::{
    BilledEvent, BilledItem, DropCounters, ReviewBill, ReviewedEvent, SHADOW_BILLS_MAX,
    SHADOW_EVENT_BYTES_MAX, VerifiedEvent,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use symbiote_core::Candidate;
use symbiote_core::pile::LISTED_MAX;
use symbiote_core::schedule::{
    SHADOW_DRAIN_MS, SHADOW_KEEP_MS, SHADOW_STALE_RUNNING_MS, SHADOW_WINDOW_MS,
};

const SCHEMA_VERSION: u32 = 16;
const BUSY_BACKOFF_MS: [u64; 5] = [5, 10, 20, 40, 80];
const PRUNE_BATCH_MAX: i64 = 256;
const PENDING_REVIEWS_MAX: usize = 64;
const PENDING_BILLS_MAX: usize = 64;
const EDITS_DIR: &str = "shadow-edits";
const EDITS_FILES_MAX: usize = 64;

const _: () = {
    assert!(SCHEMA_VERSION == 16);
    assert!(PRUNE_BATCH_MAX == 256);
    assert!(PENDING_REVIEWS_MAX == 64);
    assert!(LISTED_MAX == 8);
};

const DDL: &str = "CREATE TABLE IF NOT EXISTS shadow_window(
 id INTEGER PRIMARY KEY, opened_ms INTEGER NOT NULL, closed_ms INTEGER,
 invalid TEXT, overflow INTEGER NOT NULL DEFAULT 0, oversize INTEGER NOT NULL DEFAULT 0,
 disconnected INTEGER NOT NULL DEFAULT 0, lost INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS shadow_review(
 epoch INTEGER NOT NULL REFERENCES shadow_window(id),
 run INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE, verify_ms INTEGER NOT NULL,
 seat INTEGER NOT NULL CHECK(seat>=0 AND seat<width),
 width INTEGER NOT NULL CHECK(width BETWEEN 1 AND 8),
 member INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE,
 bug INTEGER REFERENCES line(id) ON DELETE CASCADE,
 head TEXT NOT NULL, branch TEXT NOT NULL, target TEXT NOT NULL, runtime TEXT NOT NULL,
 candidate_sha TEXT NOT NULL, recipe_sha TEXT NOT NULL, grade TEXT NOT NULL,
 prior_run INTEGER, at_ms INTEGER, prior_seat INTEGER,
 replay_target TEXT, replay_recipe_sha TEXT,
 test_sha TEXT, reason TEXT, severity TEXT NOT NULL DEFAULT 'unknown',
 review_ms INTEGER, verdict TEXT CHECK(verdict IN ('approved','rejected')), next_reason TEXT,
 review_duration_ms INTEGER, review_nano_usd INTEGER,
 price_unknown INTEGER NOT NULL DEFAULT 0 CHECK(price_unknown IN (0, 1)),
 review_bills TEXT,
 state TEXT NOT NULL CHECK(state IN ('queued','running','done','skipped')),
 outcome TEXT NOT NULL DEFAULT 'unknown' CHECK(outcome IN ('pass','fail','unknown')),
 started_ms INTEGER, done_ms INTEGER, duration_ms INTEGER CHECK(duration_ms>=0),
 why TEXT, ambiguity TEXT,
 PRIMARY KEY(run,verify_ms,seat),
 FOREIGN KEY(prior_run,at_ms,prior_seat) REFERENCES replay(run,at_ms,nr) ON DELETE CASCADE,
 CHECK((prior_run IS NULL)=(at_ms IS NULL) AND (at_ms IS NULL)=(prior_seat IS NULL)),
 CHECK(state<>'skipped' OR why IS NOT NULL),
 CHECK(outcome='unknown' OR (state='done' AND bug IS NOT NULL AND test_sha IS NOT NULL
       AND prior_run IS NOT NULL AND duration_ms IS NOT NULL AND done_ms IS NOT NULL))
) STRICT;
CREATE INDEX IF NOT EXISTS shadow_bug ON shadow_review(bug,review_ms);
CREATE INDEX IF NOT EXISTS shadow_source ON shadow_review(prior_run,at_ms,prior_seat);";

pub enum StoreError {
    Busy,
    Permanent(anyhow::Error),
}

pub fn is_busy(error: &anyhow::Error) -> bool {
    let found = error.chain().find_map(|cause| {
        let rusqlite::Error::SqliteFailure(code, _) = cause.downcast_ref::<rusqlite::Error>()?
        else {
            return None;
        };
        Some(matches!(
            code.code,
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
        ))
    });
    assert!(error.chain().next().is_some());
    assert!(!error.to_string().is_empty());
    found.unwrap_or(false)
}

pub fn open_observer_db(state_dir: &Path) -> Result<Option<Connection>> {
    assert!(state_dir.is_absolute());
    let path = state_dir.join(crate::database::FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open(&path)?;
    db.busy_timeout(Duration::ZERO)?;
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(version == SCHEMA_VERSION, "unsupported schema version");
    assert!(db.is_autocommit());
    Ok(Some(db))
}

pub fn retry_busy<T>(mut action: impl FnMut() -> Result<T>) -> std::result::Result<T, StoreError> {
    assert!(!BUSY_BACKOFF_MS.is_empty());
    let mut attempt = 0usize;
    loop {
        match action() {
            Ok(value) => return Ok(value),
            Err(error) if is_busy(&error) && attempt < BUSY_BACKOFF_MS.len() => {
                std::thread::sleep(Duration::from_millis(BUSY_BACKOFF_MS[attempt]));
                attempt += 1;
            }
            Err(error) if is_busy(&error) => return Err(StoreError::Busy),
            Err(error) => return Err(StoreError::Permanent(error)),
        }
    }
}

pub fn edit_cache_path(state_dir: &Path, run: u64, verify_ms: u64) -> PathBuf {
    assert!(state_dir.is_absolute());
    assert!(run > 0 && verify_ms > 0);
    state_dir
        .join(EDITS_DIR)
        .join(format!("{run}-{verify_ms}.json"))
}

pub fn save_cached_candidate(
    state_dir: &Path,
    run: u64,
    verify_ms: u64,
    candidate: &Candidate,
) -> Result<()> {
    assert!(state_dir.is_absolute());
    assert!(run > 0 && verify_ms > 0);
    let dir = state_dir.join(EDITS_DIR);
    std::fs::create_dir_all(&dir)?;
    let mut entries: Vec<_> = std::fs::read_dir(&dir)?
        .take(EDITS_FILES_MAX * 2)
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    if entries.len() >= EDITS_FILES_MAX {
        entries.sort_by_key(|(modified, _)| *modified);
        for (_, old) in entries.iter().take(entries.len() + 1 - EDITS_FILES_MAX) {
            let _ = std::fs::remove_file(old);
        }
    }
    let bytes = serde_json::to_vec(candidate)?;
    if bytes.len() <= SHADOW_EVENT_BYTES_MAX {
        crate::atomic(&dir, &format!("{run}-{verify_ms}.json"), &bytes)?;
    }
    Ok(())
}

pub fn load_cached_candidate(
    state_dir: &Path,
    run: u64,
    verify_ms: u64,
) -> Result<Option<Candidate>> {
    assert!(state_dir.is_absolute());
    assert!(run > 0 && verify_ms > 0);
    let path = edit_cache_path(state_dir, run, verify_ms);
    if !path.try_exists()? {
        return Ok(None);
    }
    let bytes = crate::bounded(&path, SHADOW_EVENT_BYTES_MAX)?;
    let candidate: Candidate = serde_json::from_slice(&bytes)?;
    Ok(Some(candidate))
}

pub fn remove_cached_candidate(state_dir: &Path, run: u64, verify_ms: u64) {
    assert!(state_dir.is_absolute());
    assert!(run > 0 && verify_ms > 0);
    let path = edit_cache_path(state_dir, run, verify_ms);
    let _ = std::fs::remove_file(path);
}

pub(super) struct Store {
    state_dir: PathBuf,
    db: Option<Connection>,
    initialized: bool,
    disabled: bool,
    window: Option<(i64, u64)>,
    pending_reviews: BTreeMap<(u64, u64), ReviewedEvent>,
    pending_bills: BTreeMap<(u64, u64), Vec<BilledItem>>,
}

impl Store {
    pub(super) fn new(state_dir: PathBuf) -> Self {
        assert!(state_dir.is_absolute());
        let store = Self {
            state_dir,
            db: None,
            initialized: false,
            disabled: false,
            window: None,
            pending_reviews: BTreeMap::new(),
            pending_bills: BTreeMap::new(),
        };
        assert!(!store.initialized && !store.disabled);
        store
    }

    pub(super) fn is_disabled(&self) -> bool {
        assert!(!self.disabled || !self.initialized || self.db.is_none());
        self.disabled
    }

    pub(super) fn is_initialized(&self) -> bool {
        let ready = self.initialized && !self.disabled;
        assert!(!ready || self.db.is_some());
        assert!(!ready || self.window.is_some());
        ready
    }

    pub(super) fn ensure_ready(&mut self, now_ms: u64, counters: &DropCounters) -> bool {
        assert!(now_ms > 0);
        if self.disabled {
            return false;
        }
        if self.initialized && self.db.is_some() {
            return true;
        }
        match retry_busy(|| self.init_once(now_ms)) {
            Ok(true) => true,
            Ok(false) => false,
            Err(StoreError::Busy) => {
                counters.record_lost();
                false
            }
            Err(StoreError::Permanent(_)) => {
                self.disable();
                false
            }
        }
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.db = None;
        self.window = None;
        assert!(self.disabled && self.db.is_none());
    }

    fn init_once(&mut self, now_ms: u64) -> Result<bool> {
        assert!(now_ms > 0);
        let Some(mut db) = open_observer_db(&self.state_dir)? else {
            return Ok(false);
        };
        db.execute_batch(DDL)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE shadow_window SET closed_ms = ?1, invalid = coalesce(invalid, 'abandoned')
             WHERE closed_ms IS NULL",
            [now_ms],
        )?;
        tx.execute(
            "UPDATE shadow_review SET state = 'skipped', outcome = 'unknown',
                    why = coalesce(why, 'interrupted'), done_ms = coalesce(done_ms, ?1)
             WHERE state = 'running'",
            [now_ms],
        )?;
        tx.execute("INSERT INTO shadow_window(opened_ms) VALUES (?1)", [now_ms])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        assert!(id > 0);
        self.window = Some((id, now_ms));
        self.db = Some(db);
        self.initialized = true;
        Ok(true)
    }

    pub(super) fn tick(&mut self, now_ms: u64, counters: &DropCounters) {
        assert!(now_ms > 0);
        if !self.ensure_ready(now_ms, counters) {
            return;
        }
        let drops = counters.take();
        if let Err(err) = self.maintain(now_ms, drops) {
            self.handle_error(err, counters, drops);
        }
    }

    fn maintain(&mut self, now_ms: u64, drops: [u64; 4]) -> std::result::Result<(), StoreError> {
        let Some((id, opened_ms)) = self.window else {
            return Ok(());
        };
        assert!(id > 0 && now_ms > 0);
        let db = self.db.as_mut().expect("observer db");
        let rotated = retry_busy(|| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if drops.iter().any(|&n| n > 0) {
                tx.execute(
                    "UPDATE shadow_window
                     SET overflow = overflow + ?2, oversize = oversize + ?3,
                         disconnected = disconnected + ?4, lost = lost + ?5,
                         invalid = coalesce(invalid, 'dropped')
                     WHERE id = ?1",
                    (id, drops[0], drops[1], drops[2], drops[3]),
                )?;
            }
            let next_window = if now_ms >= opened_ms.saturating_add(SHADOW_WINDOW_MS) {
                tx.execute("INSERT INTO shadow_window(opened_ms) VALUES (?1)", [now_ms])?;
                Some((tx.last_insert_rowid(), now_ms))
            } else {
                None
            };
            let current_id = next_window.map_or(id, |(new_id, _)| new_id);
            drain_closing_windows(&tx, current_id, now_ms)?;
            tx.commit()?;
            Ok(next_window)
        })?;
        if let Some(next_window) = rotated {
            self.window = Some(next_window);
        }
        let cutoff = now_ms.saturating_sub(SHADOW_KEEP_MS);
        let db = self.db.as_mut().expect("observer db");
        retry_busy(|| prune_expired(db, cutoff))
    }

    pub(super) fn handle_verified(
        &mut self,
        event: VerifiedEvent,
        now_ms: u64,
        counters: &DropCounters,
    ) {
        assert!(event.run > 0 && event.verify_ms > 0);
        if !self.ensure_ready(now_ms, counters) {
            counters.record_lost();
            return;
        }
        let res = self.write_verified(&event);
        match res {
            Ok(()) => {
                if let Some(review) = self.pending_reviews.remove(&(event.run, event.verify_ms)) {
                    self.handle_reviewed(review, now_ms, counters);
                }
            }
            Err(err) => self.handle_error(err, counters, [0, 0, 0, 1]),
        }
    }

    fn write_verified(&mut self, event: &VerifiedEvent) -> std::result::Result<(), StoreError> {
        let Some((epoch, _)) = self.window else {
            return Err(StoreError::Busy);
        };
        let width = event.candidate.proof.rest.len() + 1;
        assert!((1..=LISTED_MAX).contains(&width));
        let candidate_sha = match candidate_digest(&event.candidate) {
            Ok(sha) => sha,
            Err(err) => return Err(StoreError::Permanent(err)),
        };
        let recipe_sha = match event.recipe.shadow_digest() {
            Ok(sha) => sha,
            Err(err) => return Err(StoreError::Permanent(err)),
        };
        let db = self.db.as_mut().expect("observer db");
        let any_queued = retry_busy(|| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut queued = false;
            for seat in 0..width {
                let (member, grade) = seat_member(event, seat);
                let bug = bug_of_run(&tx, member)?;
                let inserted = insert_verified_seat(
                    &tx,
                    (epoch, event, seat, width, member, bug),
                    (&candidate_sha, &recipe_sha, grade),
                )?;
                queued |= inserted;
            }
            tx.commit()?;
            Ok(queued)
        })?;
        if any_queued {
            let _ = save_cached_candidate(
                &self.state_dir,
                event.run,
                event.verify_ms,
                &event.candidate,
            );
        }
        Ok(())
    }

    pub(super) fn handle_reviewed(
        &mut self,
        event: ReviewedEvent,
        now_ms: u64,
        counters: &DropCounters,
    ) {
        assert!(event.run > 0 && event.review_ms > 0);
        if !self.ensure_ready(now_ms, counters) {
            counters.record_lost();
            return;
        }
        match self.bind_reviewed(&event) {
            Ok(BindOutcome::Bound) => {
                if let Some(items) = self.pending_bills.remove(&(event.run, event.review_ms)) {
                    let billed = BilledEvent {
                        run: event.run,
                        items,
                    };
                    self.handle_billed(billed, now_ms, counters);
                }
            }
            Ok(BindOutcome::NotFound) => self.defer_review(event, counters),
            Err(err) => self.handle_error(err, counters, [0, 0, 0, 1]),
        }
    }

    fn bind_reviewed(
        &mut self,
        event: &ReviewedEvent,
    ) -> std::result::Result<BindOutcome, StoreError> {
        let candidate_sha = match candidate_digest(&event.candidate) {
            Ok(sha) => sha,
            Err(err) => return Err(StoreError::Permanent(err)),
        };
        let recipe_sha = match event.recipe.shadow_digest() {
            Ok(sha) => sha,
            Err(err) => return Err(StoreError::Permanent(err)),
        };
        assert_eq!(candidate_sha.len(), 64);
        assert_eq!(recipe_sha.len(), 64);
        let db = self.db.as_mut().expect("observer db");
        retry_busy(|| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let outcome = apply_reviewed(&tx, event, &candidate_sha, &recipe_sha)?;
            tx.commit()?;
            Ok(outcome)
        })
    }

    fn defer_review(&mut self, event: ReviewedEvent, counters: &DropCounters) {
        assert!(event.run > 0 && event.verify_ms > 0);
        if self.pending_reviews.len() >= PENDING_REVIEWS_MAX {
            if let Some(oldest) = self.pending_reviews.keys().next().copied() {
                self.pending_reviews.remove(&oldest);
            }
            self.invalidate_current("unresolved_binding", counters);
        }
        self.pending_reviews
            .insert((event.run, event.verify_ms), event);
        assert!(self.pending_reviews.len() <= PENDING_REVIEWS_MAX);
    }

    pub(super) fn handle_billed(
        &mut self,
        event: BilledEvent,
        now_ms: u64,
        counters: &DropCounters,
    ) {
        assert!(event.run > 0);
        if !self.ensure_ready(now_ms, counters) {
            return;
        }
        let mut by_attempt: BTreeMap<u64, Vec<BilledItem>> = BTreeMap::new();
        for item in event.items {
            by_attempt.entry(item.attempt).or_default().push(item);
        }
        for (attempt, items) in by_attempt {
            if let Err(err) = self.reconcile_attempt(event.run, attempt, items) {
                self.handle_error(err, counters, [0, 0, 0, 1]);
            }
        }
    }

    fn reconcile_attempt(
        &mut self,
        run: u64,
        review_ms: u64,
        items: Vec<BilledItem>,
    ) -> std::result::Result<(), StoreError> {
        assert!(run > 0 && review_ms > 0);
        assert!(!items.is_empty());
        let db = self.db.as_mut().expect("observer db");
        let found = retry_busy(|| load_review_pricing(db, run, review_ms))?;
        let Some((price_unknown, bills_json)) = found else {
            if self.pending_bills.len() >= PENDING_BILLS_MAX
                && let Some(oldest) = self.pending_bills.keys().next().copied()
            {
                self.pending_bills.remove(&oldest);
            }
            self.pending_bills
                .entry((run, review_ms))
                .or_default()
                .extend(items);
            return Ok(());
        };
        if price_unknown {
            return Ok(());
        }
        let next = compute_reconciled_pricing(bills_json.as_deref(), &items);
        let db = self.db.as_mut().expect("observer db");
        retry_busy(|| save_reconciled_pricing(db, run, review_ms, &next))
    }

    pub(super) fn flush_unresolved(&mut self, counters: &DropCounters) {
        assert!(!self.disabled || self.db.is_none());
        if !self.pending_reviews.is_empty() {
            self.pending_reviews.clear();
            self.invalidate_current("unresolved_binding", counters);
        }
        assert!(self.pending_reviews.is_empty());
    }

    fn invalidate_current(&mut self, reason: &'static str, counters: &DropCounters) {
        assert!(!reason.is_empty());
        let Some((id, _)) = self.window else {
            return;
        };
        let Some(db) = self.db.as_mut() else {
            return;
        };
        if let Err(err) = retry_busy(|| {
            db.execute(
                "UPDATE shadow_window SET invalid = coalesce(invalid, ?2) WHERE id = ?1",
                (id, reason),
            )?;
            Ok(())
        }) {
            self.handle_error(err, counters, [0, 0, 0, 0]);
        }
    }

    fn handle_error(&mut self, error: StoreError, counters: &DropCounters, drops: [u64; 4]) {
        match error {
            StoreError::Busy => {
                counters.restore(drops);
                if drops == [0, 0, 0, 0] {
                    counters.record_lost();
                }
            }
            StoreError::Permanent(_) => self.disable(),
        }
        assert!(self.disabled || counters.total() > 0 || drops == [0, 0, 0, 0]);
    }
}

enum BindOutcome {
    Bound,
    NotFound,
}

fn seat_member(event: &VerifiedEvent, seat: usize) -> (u64, &'static str) {
    assert!(seat <= event.candidate.proof.rest.len());
    let (member, grade) = if seat == 0 {
        (event.run, event.candidate.proof.claim.severity)
    } else {
        let one = &event.candidate.proof.rest[seat - 1];
        (one.run, one.proof.claim.severity)
    };
    assert!(member > 0);
    (member, severity_label(grade))
}

struct SourceCols {
    prior_run: Option<u64>,
    at_ms: Option<u64>,
    prior_seat: Option<i64>,
    replay_target: Option<String>,
    test_sha: Option<String>,
    reason: Option<String>,
    severity: String,
    state: &'static str,
    why: Option<&'static str>,
}

fn unpack_source(source: SourceMatch) -> SourceCols {
    let cols = match source {
        SourceMatch::Missing(why) | SourceMatch::Ambiguous(why) => SourceCols {
            prior_run: None,
            at_ms: None,
            prior_seat: None,
            replay_target: None,
            test_sha: None,
            reason: None,
            severity: "unknown".into(),
            state: "skipped",
            why: Some(why),
        },
        SourceMatch::LinkedSkipped {
            prior_run,
            at_ms,
            prior_seat,
            replay_target,
            reason,
            severity,
            why,
        } => SourceCols {
            prior_run: Some(prior_run),
            at_ms: Some(at_ms),
            prior_seat: Some(prior_seat as i64),
            replay_target: Some(replay_target),
            test_sha: None,
            reason: Some(reason),
            severity,
            state: "skipped",
            why: Some(why),
        },
        SourceMatch::Ready {
            prior_run,
            at_ms,
            prior_seat,
            replay_target,
            reason,
            severity,
            test_sha,
        } => SourceCols {
            prior_run: Some(prior_run),
            at_ms: Some(at_ms),
            prior_seat: Some(prior_seat as i64),
            replay_target: Some(replay_target),
            test_sha: Some(test_sha),
            reason: Some(reason),
            severity,
            state: "queued",
            why: None,
        },
    };
    assert_eq!(cols.state == "skipped", cols.why.is_some());
    assert_eq!(cols.prior_run.is_some(), cols.at_ms.is_some());
    cols
}

fn insert_verified_seat(
    tx: &rusqlite::Transaction<'_>,
    (epoch, event, seat, width, member, bug): (i64, &VerifiedEvent, usize, usize, u64, Option<u64>),
    (candidate_sha, recipe_sha, grade): (&str, &str, &str),
) -> Result<bool> {
    assert!(seat < width && width <= LISTED_MAX);
    assert_eq!(candidate_sha.len(), 64);
    let source = match bug {
        Some(bug_id) => lookup_source(tx, bug_id, event.verify_ms)?,
        None => SourceMatch::Missing("no_bug"),
    };
    let cols = unpack_source(source);
    let sql = "INSERT OR IGNORE INTO shadow_review(
        epoch, run, verify_ms, seat, width, member, bug,
        head, branch, target, runtime, candidate_sha, recipe_sha, grade,
        prior_run, at_ms, prior_seat, replay_target, test_sha, reason, severity,
        state, outcome, why
    ) VALUES (
        ?1, ?2, ?3, ?4, ?5, ?6, ?7,
        ?8, ?9, ?10, ?11, ?12, ?13, ?14,
        ?15, ?16, ?17, ?18, ?19, ?20, ?21,
        ?22, 'unknown', ?23
    )";
    tx.execute(
        sql,
        rusqlite::params![
            epoch,
            event.run,
            event.verify_ms,
            seat as i64,
            width as i64,
            member,
            bug,
            event.base.head,
            event.base.branch,
            event.target,
            event.runtime.name(),
            candidate_sha,
            recipe_sha,
            grade,
            cols.prior_run,
            cols.at_ms,
            cols.prior_seat,
            cols.replay_target,
            cols.test_sha,
            cols.reason,
            cols.severity,
            cols.state,
            cols.why,
        ],
    )?;
    Ok(cols.state == "queued")
}

struct StoredIdentity {
    seat: usize,
    width: usize,
    member: u64,
    head: String,
    branch: String,
    target: String,
    runtime: String,
    candidate_sha: String,
    recipe_sha: String,
    review_ms: Option<u64>,
}

fn load_identities(
    tx: &rusqlite::Transaction<'_>,
    run: u64,
    verify_ms: u64,
) -> Result<Vec<StoredIdentity>> {
    assert!(run > 0 && verify_ms > 0);
    let sql = "SELECT seat, width, member, head, branch, target, runtime,
                      candidate_sha, recipe_sha, review_ms
               FROM shadow_review
               WHERE run = ?1 AND verify_ms = ?2
               ORDER BY seat ASC";
    let mut query = tx.prepare(sql)?;
    let mut rows = query.query((run, verify_ms))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(StoredIdentity {
            seat: row.get(0)?,
            width: row.get(1)?,
            member: row.get(2)?,
            head: row.get(3)?,
            branch: row.get(4)?,
            target: row.get(5)?,
            runtime: row.get(6)?,
            candidate_sha: row.get(7)?,
            recipe_sha: row.get(8)?,
            review_ms: row.get(9)?,
        });
    }
    assert!(found.len() <= LISTED_MAX);
    Ok(found)
}

fn review_pricing_payload(event: &ReviewedEvent) -> (bool, Option<u64>, Option<String>) {
    let price_unknown = event
        .bills
        .iter()
        .any(|bill| bill.request.is_none() && bill.exact_nano_usd.is_none())
        || event.bills.len() > SHADOW_BILLS_MAX;
    let review_nano_usd = if price_unknown {
        None
    } else {
        event.review_nano_usd
    };
    let bills_json = if event.bills.is_empty() || price_unknown {
        None
    } else {
        serde_json::to_string(&event.bills).ok()
    };
    assert!(!price_unknown || review_nano_usd.is_none());
    assert!(!price_unknown || bills_json.is_none());
    (price_unknown, review_nano_usd, bills_json)
}

fn apply_reviewed(
    tx: &rusqlite::Transaction<'_>,
    event: &ReviewedEvent,
    candidate_sha: &str,
    recipe_sha: &str,
) -> Result<BindOutcome> {
    assert!(event.run > 0 && event.verify_ms > 0);
    let existing = load_identities(tx, event.run, event.verify_ms)?;
    if existing.is_empty() {
        return Ok(BindOutcome::NotFound);
    }
    if existing.iter().any(|row| row.review_ms.is_some()) {
        return Ok(BindOutcome::Bound);
    }
    let width = event.seats.len();
    let matches = existing.len() == width
        && existing.iter().enumerate().all(|(nr, row)| {
            row.seat == nr
                && row.width == width
                && row.member == event.seats[nr].member
                && row.head == event.base.head
                && row.branch == event.base.branch
                && row.target == event.target
                && row.runtime == event.runtime.name()
                && row.candidate_sha == candidate_sha
                && row.recipe_sha == recipe_sha
        });
    if !matches {
        tx.execute(
            "UPDATE shadow_review
             SET review_ms = ?3, verdict = NULL,
                 ambiguity = coalesce(ambiguity, 'identity_mismatch')
             WHERE run = ?1 AND verify_ms = ?2 AND review_ms IS NULL",
            (event.run, event.verify_ms, event.review_ms),
        )?;
        return Ok(BindOutcome::Bound);
    }
    let (price_unknown, review_nano_usd, bills_json) = review_pricing_payload(event);
    let sql = "UPDATE shadow_review
               SET review_ms = ?4, verdict = ?5, next_reason = ?6,
                   review_duration_ms = ?7, review_nano_usd = ?8,
                   price_unknown = ?9, review_bills = ?10,
                   ambiguity = coalesce(ambiguity, ?11)
               WHERE run = ?1 AND verify_ms = ?2 AND seat = ?3 AND review_ms IS NULL";
    for (seat, info) in event.seats.iter().enumerate() {
        let seat_bills = (seat == 0).then_some(bills_json.as_deref()).flatten();
        tx.execute(
            sql,
            rusqlite::params![
                event.run,
                event.verify_ms,
                seat as i64,
                event.review_ms,
                info.verdict,
                info.reason.as_deref(),
                event.review_duration_ms,
                review_nano_usd,
                i64::from(price_unknown),
                seat_bills,
                info.ambiguity,
            ],
        )?;
    }
    Ok(BindOutcome::Bound)
}

fn drain_closing_windows(
    tx: &rusqlite::Transaction<'_>,
    current_id: i64,
    now_ms: u64,
) -> Result<()> {
    assert!(current_id > 0 && now_ms > 0);
    let expired_before = now_ms.saturating_sub(SHADOW_DRAIN_MS);
    let stale_running_before = now_ms.saturating_sub(SHADOW_STALE_RUNNING_MS);
    tx.execute(
        "UPDATE shadow_review
         SET state = 'skipped', outcome = 'unknown',
             why = 'window_expired', done_ms = coalesce(done_ms, ?1)
         WHERE epoch IN (SELECT id FROM shadow_window WHERE id < ?2 AND closed_ms IS NULL)
           AND verify_ms <= ?3
           AND (
               state = 'queued'
               OR (state = 'running' AND coalesce(started_ms, verify_ms) <= ?4)
               OR (state = 'done' AND review_ms IS NULL)
           )",
        (now_ms, current_id, expired_before, stale_running_before),
    )?;
    tx.execute(
        "UPDATE shadow_window
         SET closed_ms = ?1
         WHERE id < ?2 AND closed_ms IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM shadow_review s
               WHERE s.epoch = shadow_window.id
                 AND (
                     s.state IN ('queued', 'running')
                     OR (s.review_ms IS NULL AND s.verify_ms > ?3)
                 )
           )",
        (now_ms, current_id, expired_before),
    )?;
    Ok(())
}

fn prune_expired(db: &mut Connection, cutoff_ms: u64) -> Result<()> {
    assert!(db.is_autocommit());
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM shadow_review
         WHERE rowid IN (
             SELECT rowid FROM shadow_review
             WHERE state IN ('done', 'skipped')
               AND coalesce(done_ms, review_ms, verify_ms) < ?1
             LIMIT ?2
         )",
        (cutoff_ms, PRUNE_BATCH_MAX),
    )?;
    tx.execute(
        "DELETE FROM shadow_window
         WHERE id IN (
             SELECT id FROM shadow_window
             WHERE closed_ms IS NOT NULL AND closed_ms < ?1
               AND NOT EXISTS (SELECT 1 FROM shadow_review WHERE epoch = shadow_window.id)
             LIMIT ?2
         )",
        (cutoff_ms, PRUNE_BATCH_MAX),
    )?;
    tx.commit()?;
    assert!(db.is_autocommit());
    Ok(())
}

struct ReconciledPricing {
    price_unknown: bool,
    nano_usd: Option<u64>,
    bills_json: Option<String>,
}

fn load_review_pricing(
    db: &Connection,
    run: u64,
    review_ms: u64,
) -> Result<Option<(bool, Option<String>)>> {
    assert!(run > 0 && review_ms > 0);
    let found: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT price_unknown, review_bills FROM shadow_review
             WHERE run = ?1 AND review_ms = ?2 AND seat = 0
             LIMIT 1",
            (run, review_ms),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(found.map(|(unknown, bills)| (unknown != 0, bills)))
}

fn compute_reconciled_pricing(bills_json: Option<&str>, items: &[BilledItem]) -> ReconciledPricing {
    assert!(!items.is_empty());
    if items.iter().any(|item| item.exact_nano_usd.is_none()) {
        return ReconciledPricing {
            price_unknown: true,
            nano_usd: None,
            bills_json: None,
        };
    }
    let Some(raw) = bills_json else {
        return ReconciledPricing {
            price_unknown: true,
            nano_usd: None,
            bills_json: None,
        };
    };
    let Ok(mut bills) = serde_json::from_str::<Vec<ReviewBill>>(raw) else {
        return ReconciledPricing {
            price_unknown: true,
            nano_usd: None,
            bills_json: None,
        };
    };
    if !merge_bills(&mut bills, items) {
        return ReconciledPricing {
            price_unknown: true,
            nano_usd: None,
            bills_json: None,
        };
    }
    let nano_usd = sum_exact_bills(&bills);
    let next_json = serde_json::to_string(&bills).ok();
    assert!(bills.len() <= SHADOW_BILLS_MAX);
    ReconciledPricing {
        price_unknown: next_json.is_none(),
        nano_usd: next_json.as_ref().and(nano_usd),
        bills_json: next_json,
    }
}

fn save_reconciled_pricing(
    db: &mut Connection,
    run: u64,
    review_ms: u64,
    next: &ReconciledPricing,
) -> Result<()> {
    assert!(run > 0 && review_ms > 0);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE shadow_review
         SET review_nano_usd = ?3, price_unknown = ?4
         WHERE run = ?1 AND review_ms = ?2",
        (run, review_ms, next.nano_usd, i64::from(next.price_unknown)),
    )?;
    if let Some(json) = &next.bills_json {
        tx.execute(
            "UPDATE shadow_review
             SET review_bills = ?3
             WHERE run = ?1 AND review_ms = ?2 AND seat = 0",
            (run, review_ms, json),
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn merge_bills(known: &mut Vec<ReviewBill>, items: &[BilledItem]) -> bool {
    assert!(!items.is_empty());
    for item in items {
        if let Some(existing) = known.iter_mut().find(|b| b.request == Some(item.id)) {
            existing.exact_nano_usd = item.exact_nano_usd;
        } else if known.len() < SHADOW_BILLS_MAX {
            known.push(ReviewBill {
                request: Some(item.id),
                exact_nano_usd: item.exact_nano_usd,
            });
        } else {
            return false;
        }
    }
    assert!(known.len() <= SHADOW_BILLS_MAX);
    true
}

pub(super) fn sum_exact_bills(bills: &[ReviewBill]) -> Option<u64> {
    if bills.len() > SHADOW_BILLS_MAX {
        return None;
    }
    let mut total = 0u64;
    for bill in bills {
        total = total.checked_add(bill.exact_nano_usd?)?;
    }
    assert!(bills.len() <= SHADOW_BILLS_MAX);
    assert!(bills.iter().all(|bill| bill.exact_nano_usd.is_some()));
    Some(total)
}
