pub mod budget;
pub mod source;
pub mod store;

use crate::{Base, Plan, Recipe, Repo, Runtime, Snapshot, now_ms};
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant};
use symbiote_core::Candidate;
use symbiote_core::schedule::ShadowPressure;

pub const SHADOW_QUEUE_MAX: usize = 64;
pub const SHADOW_EVENT_BYTES_MAX: usize = 256 * 1024;
pub const SHADOW_BILLS_MAX: usize = 2048;
const OBSERVER_POLL: Duration = Duration::from_millis(50);
const QUEUED_SCAN_MAX: usize = 16;
const SIGNAL_QUEUED_MASK: u64 = 0x7FFF;
const SIGNAL_TIME_SHIFT: u32 = 16;

const _: () = {
    assert!(SHADOW_QUEUE_MAX == 64);
    assert!(SHADOW_EVENT_BYTES_MAX == 256 * 1024);
    assert!(SHADOW_BILLS_MAX == 2048);
    assert!(OBSERVER_POLL.as_millis() > 0 && OBSERVER_POLL.as_millis() <= 100);
    assert!(QUEUED_SCAN_MAX > 0);
    assert!(SIGNAL_TIME_SHIFT == 16);
};

#[derive(Default)]
pub struct DropCounters {
    overflow: AtomicU64,
    oversize: AtomicU64,
    disconnected: AtomicU64,
    lost: AtomicU64,
}

impl DropCounters {
    pub fn record_overflow(&self) {
        let prev = self.overflow.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u64::MAX);
    }

    pub fn record_oversize(&self) {
        let prev = self.oversize.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u64::MAX);
    }

    pub fn record_disconnected(&self) {
        let prev = self.disconnected.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u64::MAX);
    }

    pub fn record_lost(&self) {
        let prev = self.lost.fetch_add(1, Ordering::Relaxed);
        assert!(prev < u64::MAX);
    }

    pub fn take(&self) -> [u64; 4] {
        let values = [
            self.overflow.swap(0, Ordering::Relaxed),
            self.oversize.swap(0, Ordering::Relaxed),
            self.disconnected.swap(0, Ordering::Relaxed),
            self.lost.swap(0, Ordering::Relaxed),
        ];
        assert_eq!(values.len(), 4);
        assert!(values.iter().all(|&n| n < u64::MAX));
        values
    }

    pub fn restore(&self, values: [u64; 4]) {
        assert_eq!(values.len(), 4);
        let prev_overflow = self.overflow.fetch_add(values[0], Ordering::Relaxed);
        let prev_oversize = self.oversize.fetch_add(values[1], Ordering::Relaxed);
        let prev_disconnected = self.disconnected.fetch_add(values[2], Ordering::Relaxed);
        let prev_lost = self.lost.fetch_add(values[3], Ordering::Relaxed);
        assert!(prev_overflow <= u64::MAX - values[0]);
        assert!(
            prev_oversize <= u64::MAX - values[1]
                && prev_disconnected <= u64::MAX - values[2]
                && prev_lost <= u64::MAX - values[3]
        );
    }

    pub fn total(&self) -> u64 {
        let overflow = self.overflow.load(Ordering::Relaxed);
        let oversize = self.oversize.load(Ordering::Relaxed);
        let disconnected = self.disconnected.load(Ordering::Relaxed);
        let lost = self.lost.load(Ordering::Relaxed);
        let sum = overflow
            .saturating_add(oversize)
            .saturating_add(disconnected)
            .saturating_add(lost);
        assert!(sum >= overflow);
        assert!(sum >= lost);
        sum
    }
}

pub struct ShadowSignal {
    origin: Instant,
    packed: AtomicU64,
    latched: AtomicBool,
    ready: AtomicBool,
}

impl Default for ShadowSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl ShadowSignal {
    pub fn new() -> Self {
        let signal = Self {
            origin: Instant::now(),
            packed: AtomicU64::new(0),
            latched: AtomicBool::new(false),
            ready: AtomicBool::new(false),
        };
        assert_eq!(signal.packed.load(Ordering::Relaxed), 0);
        assert!(!signal.latched.load(Ordering::Relaxed));
        assert!(!signal.ready.load(Ordering::Relaxed));
        signal
    }

    pub fn mark_ready(&self) {
        self.ready.store(true, Ordering::Release);
        assert!(self.ready.load(Ordering::Acquire));
        assert!(self.now_ms() > 0);
    }

    pub fn is_ready(&self) -> bool {
        let ready = self.ready.load(Ordering::Acquire);
        assert!(self.now_ms() > 0);
        assert!(!ready || self.ready.load(Ordering::Acquire));
        ready
    }

    pub fn now_ms(&self) -> u64 {
        let elapsed = u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX - 1);
        let now = elapsed.saturating_add(1);
        assert!(now >= 1);
        assert!(now >= elapsed);
        now
    }

    pub fn publish(&self, queued_checks: usize, due_recheck: bool) {
        let now = self.now_ms();
        assert!(now > 0);
        self.publish_at(now, queued_checks, due_recheck);
    }

    pub fn publish_at(&self, now_ms: u64, queued_checks: usize, due_recheck: bool) {
        assert!(now_ms > 0);
        let clipped_time = now_ms & ((1u64 << 48) - 1);
        let clipped_time = clipped_time.max(1);
        let clipped_queued = (queued_checks as u64).min(SIGNAL_QUEUED_MASK);
        let word =
            (clipped_time << SIGNAL_TIME_SHIFT) | (clipped_queued << 1) | u64::from(due_recheck);
        self.packed.store(word, Ordering::Release);
        if queued_checks > 0 || due_recheck {
            self.latched.store(true, Ordering::Release);
        }
        assert_ne!(word >> SIGNAL_TIME_SHIFT, 0);
    }

    pub fn latch_pressure(&self) {
        let _ = self.latched.swap(true, Ordering::SeqCst);
        assert!(self.now_ms() > 0);
        assert!(self.snapshot().queued_checks <= SIGNAL_QUEUED_MASK as usize);
    }

    pub fn clear_latch(&self) {
        self.latched.store(false, Ordering::Release);
        assert!(self.now_ms() > 0);
        assert!(self.snapshot().queued_checks <= SIGNAL_QUEUED_MASK as usize);
    }

    pub fn take_latched(&self) -> bool {
        let was = self.latched.swap(false, Ordering::AcqRel);
        assert!(self.now_ms() > 0);
        assert!(self.snapshot().queued_checks <= SIGNAL_QUEUED_MASK as usize);
        was
    }

    pub fn snapshot(&self) -> ShadowPressure {
        let word = self.packed.load(Ordering::Acquire);
        let time = word >> SIGNAL_TIME_SHIFT;
        let queued_checks = ((word >> 1) & SIGNAL_QUEUED_MASK) as usize;
        let due_recheck = (word & 1) == 1;
        let pressure = ShadowPressure {
            queued_checks,
            due_recheck,
            observed_ms: (time > 0).then_some(time),
        };
        assert_eq!(pressure.observed_ms.is_some(), time > 0);
        assert!(pressure.queued_checks <= SIGNAL_QUEUED_MASK as usize);
        pressure
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewBill {
    pub request: Option<u64>,
    pub exact_nano_usd: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BilledItem {
    pub id: u64,
    pub attempt: u64,
    pub exact_nano_usd: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ReviewedSeat {
    pub member: u64,
    pub verdict: Option<&'static str>,
    pub reason: Option<String>,
    pub ambiguity: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct VerifiedEvent {
    pub run: u64,
    pub verify_ms: u64,
    pub base: Base,
    pub target: String,
    pub runtime: Runtime,
    pub recipe: Recipe,
    pub candidate: Candidate,
}

#[derive(Clone, Debug)]
pub struct ReviewedEvent {
    pub run: u64,
    pub verify_ms: u64,
    pub review_ms: u64,
    pub base: Base,
    pub target: String,
    pub runtime: Runtime,
    pub recipe: Recipe,
    pub candidate: Candidate,
    pub seats: Vec<ReviewedSeat>,
    pub review_duration_ms: u64,
    pub review_nano_usd: Option<u64>,
    pub bills: Vec<ReviewBill>,
}

#[derive(Clone, Debug)]
pub struct BilledEvent {
    pub run: u64,
    pub items: Vec<BilledItem>,
}

#[derive(Clone, Debug)]
pub enum ShadowEvent {
    Verified(Box<VerifiedEvent>),
    Reviewed(Box<ReviewedEvent>),
    Billed(BilledEvent),
}

impl ShadowEvent {
    pub fn estimated_bytes(&self) -> usize {
        let bytes = match self {
            Self::Verified(event) => 128usize
                .saturating_add(event.base.head.len())
                .saturating_add(event.base.branch.len())
                .saturating_add(event.target.len())
                .saturating_add(recipe_bytes(&event.recipe))
                .saturating_add(candidate_bytes(&event.candidate)),
            Self::Reviewed(event) => 160usize
                .saturating_add(event.base.head.len())
                .saturating_add(event.base.branch.len())
                .saturating_add(event.target.len())
                .saturating_add(recipe_bytes(&event.recipe))
                .saturating_add(candidate_bytes(&event.candidate))
                .saturating_add(event.seats.iter().fold(0usize, |acc, seat| {
                    acc.saturating_add(32)
                        .saturating_add(seat.reason.as_ref().map_or(0, String::len))
                }))
                .saturating_add(event.bills.len().saturating_mul(24)),
            Self::Billed(event) => 32usize.saturating_add(event.items.len().saturating_mul(32)),
        };
        assert!(bytes >= 32);
        bytes
    }
}

fn recipe_bytes(recipe: &Recipe) -> usize {
    let args = |cmds: &[Vec<String>]| -> usize {
        cmds.iter()
            .flat_map(|cmd| cmd.iter())
            .fold(0usize, |acc, arg| acc.saturating_add(arg.len() + 4))
    };
    let pytest = recipe.pytest_bytes();
    let bytes = 64usize
        .saturating_add(args(&recipe.setup))
        .saturating_add(args(&recipe.build))
        .saturating_add(args(&recipe.checks))
        .saturating_add(args(&recipe.probe_checks))
        .saturating_add(recipe.probe_path.len())
        .saturating_add(
            recipe
                .probe_command
                .iter()
                .fold(0usize, |acc, arg| acc.saturating_add(arg.len() + 4)),
        )
        .saturating_add(recipe.probe_format.as_ref().map_or(0, String::len))
        .saturating_add(recipe.package.as_ref().map_or(0, String::len))
        .saturating_add(pytest);
    assert!(bytes >= 64);
    assert!(bytes >= pytest);
    bytes
}

fn change_bytes(change: &symbiote_core::Change) -> usize {
    let ids: usize = change
        .update
        .ids
        .iter()
        .fold(0usize, |acc, id| acc.saturating_add(16 + id.len()));
    let bytes = 64usize
        .saturating_add(ids)
        .saturating_add(change.update.package.len())
        .saturating_add(change.update.from.len())
        .saturating_add(change.update.to.len())
        .saturating_add(change.update.lockfile.len())
        .saturating_add(change.update.manifest.len())
        .saturating_add(change.update.section.len())
        .saturating_add(change.update.lock.len())
        .saturating_add(change.integrity.len())
        .saturating_add(change.published.len())
        .saturating_add(change.resolved.len());
    assert!(bytes >= 64);
    bytes
}

fn part_bytes(part: &symbiote_core::pile::Part) -> usize {
    let pieces = part
        .pieces
        .len()
        .saturating_mul(std::mem::size_of::<usize>());
    let bytes = 32usize
        .saturating_add(pieces)
        .saturating_add(part.test.as_ref().map_or(0, String::len))
        .saturating_add(part.invariant.as_ref().map_or(0, String::len));
    assert!(bytes >= 32);
    bytes
}

fn candidate_bytes(candidate: &Candidate) -> usize {
    let claim_len = |claim: &symbiote_core::Claim| -> usize {
        claim
            .title
            .len()
            .saturating_add(claim.probe.len())
            .saturating_add(claim.existing.as_ref().map_or(0, String::len))
            .saturating_add(claim.claim.as_ref().map_or(0, String::len))
            .saturating_add(claim.evidence.as_ref().map_or(0, String::len))
            .saturating_add(claim.fix.as_ref().map_or(0, String::len))
    };
    let proof_len = |proof: &symbiote_core::Proof| -> usize {
        claim_len(&proof.claim)
            .saturating_add(proof.failure.len())
            .saturating_add(
                proof
                    .judge_reasons
                    .iter()
                    .fold(0usize, |acc, s| acc.saturating_add(16 + s.len())),
            )
            .saturating_add(
                proof
                    .ways
                    .iter()
                    .fold(0usize, |acc, s| acc.saturating_add(16 + s.len())),
            )
            .saturating_add(proof.update.as_deref().map_or(0, change_bytes))
    };
    let rest_len = candidate.proof.rest.iter().fold(0usize, |acc, one| {
        acc.saturating_add(32)
            .saturating_add(one.target.len())
            .saturating_add(proof_len(&one.proof))
    });
    let edit_len = candidate.edit.edits.iter().fold(0usize, |acc, one| {
        acc.saturating_add(24)
            .saturating_add(one.path.len())
            .saturating_add(one.before.len())
            .saturating_add(one.after.len())
    });
    let parts_len = candidate
        .edit
        .parts
        .iter()
        .fold(0usize, |acc, part| acc.saturating_add(part_bytes(part)));
    let bytes = 64usize
        .saturating_add(proof_len(&candidate.proof))
        .saturating_add(rest_len)
        .saturating_add(edit_len)
        .saturating_add(candidate.edit.invariant.as_ref().map_or(0, String::len))
        .saturating_add(candidate.edit.test.as_ref().map_or(0, String::len))
        .saturating_add(parts_len);
    assert!(bytes >= 64);
    bytes
}

#[derive(Clone)]
pub struct Sender {
    tx: SyncSender<ShadowEvent>,
    counters: Arc<DropCounters>,
}

impl Sender {
    pub fn send(&self, event: ShadowEvent) {
        let size = event.estimated_bytes();
        assert!(size > 0);
        if size > SHADOW_EVENT_BYTES_MAX {
            self.counters.record_oversize();
            return;
        }
        match self.tx.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.counters.record_overflow(),
            Err(TrySendError::Disconnected(_)) => self.counters.record_disconnected(),
        }
    }

    pub fn counters(&self) -> &Arc<DropCounters> {
        assert!(Arc::strong_count(&self.counters) >= 1);
        &self.counters
    }
}

pub struct Observer {
    rx: Receiver<ShadowEvent>,
    counters: Arc<DropCounters>,
    store: store::Store,
    signal: Option<Arc<ShadowSignal>>,
}

pub fn channel(state_dir: PathBuf) -> (Sender, Observer) {
    assert!(state_dir.is_absolute());
    let (tx, rx) = mpsc::sync_channel(SHADOW_QUEUE_MAX);
    let counters = Arc::new(DropCounters::default());
    let sender = Sender {
        tx,
        counters: counters.clone(),
    };
    let observer = Observer {
        rx,
        counters,
        store: store::Store::new(state_dir),
        signal: None,
    };
    assert!(!observer.store.is_disabled());
    (sender, observer)
}

impl Observer {
    pub fn with_signal(mut self, signal: Arc<ShadowSignal>) -> Self {
        assert!(!signal.is_ready());
        self.signal = Some(signal);
        assert!(self.signal.is_some());
        self
    }

    fn sync_ready(&self) {
        if self.store.is_initialized()
            && let Some(signal) = &self.signal
        {
            signal.mark_ready();
        }
        assert!(
            !self.store.is_initialized()
                || self.signal.as_ref().is_none_or(|signal| signal.is_ready())
        );
    }

    pub fn step(&mut self, now_ms: u64) -> bool {
        assert!(now_ms > 0);
        let mut processed = 0usize;
        while processed < SHADOW_QUEUE_MAX {
            match self.rx.try_recv() {
                Ok(event) => {
                    self.apply(event, now_ms);
                    processed += 1;
                }
                Err(_) => break,
            }
        }
        self.store.tick(now_ms, &self.counters);
        self.sync_ready();
        assert!(processed <= SHADOW_QUEUE_MAX);
        !self.store.is_disabled()
    }

    pub fn run(&mut self, is_over: &impl Fn() -> bool) {
        if !is_over()
            && let Ok(now) = now_ms()
        {
            self.step(now);
        }
        while !is_over() {
            match self.rx.recv_timeout(OBSERVER_POLL) {
                Ok(event) => {
                    if let Ok(now) = now_ms() {
                        self.apply(event, now);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if let Ok(now) = now_ms() {
                self.step(now);
            }
        }
        if let Ok(now) = now_ms() {
            self.step(now);
            self.store.flush_unresolved(&self.counters);
            self.store.tick(now, &self.counters);
        }
        assert!(is_over() || self.rx.try_recv().is_err());
    }

    fn apply(&mut self, event: ShadowEvent, now_ms: u64) {
        assert!(now_ms > 0);
        match event {
            ShadowEvent::Verified(verified) => {
                self.store
                    .handle_verified(*verified, now_ms, &self.counters);
            }
            ShadowEvent::Reviewed(reviewed) => {
                self.store
                    .handle_reviewed(*reviewed, now_ms, &self.counters);
            }
            ShadowEvent::Billed(billed) => {
                self.store.handle_billed(billed, now_ms, &self.counters);
            }
        }
        self.sync_ready();
    }
}

#[derive(Clone, Debug)]
pub struct QueuedShadow {
    pub run: u64,
    pub verify_ms: u64,
    pub seat: usize,
    pub head: String,
    pub branch: String,
    pub runtime: Runtime,
    pub candidate_sha: String,
    pub prior_run: u64,
    pub at_ms: u64,
    pub prior_seat: usize,
    pub replay_target: String,
    pub test_sha: String,
}

pub struct PreparedShadow {
    pub row: QueuedShadow,
    pub test: String,
    pub replay_recipe_sha: String,
    pub plan: Plan,
    pub snapshot: Snapshot,
    pub patches: Vec<crate::Patch>,
}

pub enum PrepareShadow {
    Ready(Box<PreparedShadow>),
    Skipped(&'static str),
}

impl Repo {
    pub fn with_shadow(&self, sender: Sender) -> Self {
        assert!(self.state_dir.is_absolute());
        let mut cloned = self.clone();
        cloned.shadow = Some(sender);
        assert!(cloned.shadow.is_some());
        cloned
    }

    pub fn with_shadow_signal(&self, signal: Arc<ShadowSignal>) -> Self {
        assert!(self.state_dir.is_absolute());
        let mut cloned = self.clone();
        cloned.shadow_signal = Some(signal);
        assert!(cloned.shadow_signal.is_some());
        cloned
    }

    pub fn shadow_check_window_ms(&self, now_ms: u64) -> Result<Option<u64>> {
        assert!(self.state_dir.is_absolute());
        assert!(now_ms > 0);
        let Some(db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(None);
        };
        budget::check_window_ms(&db, now_ms).map(Some)
    }

    pub fn shadow_has_pending(&self) -> Result<bool> {
        assert!(self.state_dir.is_absolute());
        let Some(db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(false);
        };
        let has_table: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'shadow_review'",
            [],
            |row| row.get(0),
        )?;
        if has_table == 0 {
            return Ok(false);
        }
        let found: Option<i64> = db
            .query_row(
                "SELECT 1 FROM shadow_review WHERE state IN ('queued', 'running') LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        assert!(found.is_none_or(|v| v == 1));
        Ok(found.is_some())
    }

    pub fn shadow_next_queued(&self) -> Result<Option<QueuedShadow>> {
        assert!(self.state_dir.is_absolute());
        if self
            .shadow_signal
            .as_ref()
            .is_some_and(|signal| !signal.is_ready())
        {
            return Ok(None);
        }
        let Some(db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(None);
        };
        let has_table: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'shadow_review'",
            [],
            |row| row.get(0),
        )?;
        if has_table == 0 {
            return Ok(None);
        }
        let sql = "SELECT run, verify_ms, seat, head, branch, runtime, candidate_sha,
                          prior_run, at_ms, prior_seat, replay_target, test_sha
                   FROM shadow_review
                   WHERE state = 'queued'
                   ORDER BY verify_ms ASC, run ASC, seat ASC
                   LIMIT 1";
        let found = db.query_row(sql, [], parse_queued_row).optional()?;
        assert!(found.as_ref().is_none_or(|row| row.run > 0));
        found.map(decode_queued_row).transpose()
    }

    pub fn shadow_prepare(&self, row: QueuedShadow) -> Result<PrepareShadow> {
        assert!(row.run > 0 && row.verify_ms > 0);
        let Some(db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(PrepareShadow::Skipped("missing_db"));
        };
        let test: Option<String> = db
            .query_row(
                "SELECT test FROM replay WHERE run = ?1 AND at_ms = ?2 AND nr = ?3",
                (row.prior_run, row.at_ms, row.prior_seat as i64),
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(test) = test.filter(|t| !t.is_empty() && t.len() <= source::TEST_BYTES_MAX) else {
            return Ok(PrepareShadow::Skipped("missing_test"));
        };
        if source::sha256_hex(test.as_bytes()) != row.test_sha {
            return Ok(PrepareShadow::Skipped("test_mismatch"));
        }
        let Some(candidate) = self.shadow_candidate(&db, row.run, row.verify_ms)? else {
            return Ok(PrepareShadow::Skipped("missing_candidate"));
        };
        if source::candidate_digest(&candidate)? != row.candidate_sha {
            return Ok(PrepareShadow::Skipped("candidate_mismatch"));
        }
        let base = Base {
            head: row.head.clone(),
            branch: row.branch.clone(),
        };
        let built = (|| -> Result<(Plan, Snapshot)> {
            let found = self.discover_base(base.clone(), Some(row.runtime))?;
            let plan = self.plan_for_target(found, row.runtime, &row.replay_target, None, None)?;
            let snapshot = self.snapshot(&plan)?;
            Ok((plan, snapshot))
        })();
        let (plan, snapshot) = match built {
            Ok(built) => built,
            Err(error) if crate::replay::is_transient(&error) => return Err(error),
            Err(_) => return Ok(PrepareShadow::Skipped("plan_failed")),
        };
        ensure!(plan.base == base, "rebuilt shadow base mismatch");
        ensure!(
            plan.target == row.replay_target,
            "rebuilt shadow target mismatch"
        );
        ensure!(
            plan.recipe.runtime == row.runtime,
            "rebuilt shadow runtime mismatch"
        );
        let replay_recipe_sha = plan.recipe.shadow_digest()?;
        let Ok(patches) = snapshot.laid(&plan, &candidate.edit) else {
            return Ok(PrepareShadow::Skipped("invalid_edit"));
        };
        Ok(PrepareShadow::Ready(Box::new(PreparedShadow {
            row,
            test,
            replay_recipe_sha,
            plan,
            snapshot,
            patches,
        })))
    }

    fn shadow_candidate(
        &self,
        db: &rusqlite::Connection,
        run: u64,
        verify_ms: u64,
    ) -> Result<Option<Candidate>> {
        assert!(run > 0 && verify_ms > 0);
        if let Ok(Some(cached)) = store::load_cached_candidate(&self.state_dir, run, verify_ms) {
            return Ok(Some(cached));
        }
        let raw: Option<String> = db
            .query_row(
                "SELECT proof -> '$.candidate' FROM run
                 WHERE id = ?1 AND proof -> '$.candidate' IS NOT NULL",
                [run],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        Ok(serde_json::from_str(&raw).ok())
    }

    pub fn shadow_mark_running(
        &self,
        (run, verify_ms, seat): (u64, u64, usize),
        started_ms: u64,
        replay_recipe_sha: &str,
    ) -> Result<bool> {
        assert!(run > 0 && verify_ms > 0 && started_ms > 0);
        assert_eq!(replay_recipe_sha.len(), 64);
        let Some(mut db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(false);
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE shadow_review
             SET state = 'running', started_ms = ?4, replay_recipe_sha = ?5
             WHERE run = ?1 AND verify_ms = ?2 AND seat = ?3 AND state = 'queued'",
            (run, verify_ms, seat as i64, started_ms, replay_recipe_sha),
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn shadow_finish(
        &self,
        (run, verify_ms, seat): (u64, u64, usize),
        (state, outcome, why): (&str, &str, Option<&str>),
        (done_ms, duration_ms): (u64, Option<u64>),
    ) -> Result<()> {
        assert!(run > 0 && verify_ms > 0 && done_ms > 0);
        assert!(matches!(state, "done" | "skipped"));
        let Some(mut db) = store::open_observer_db(&self.state_dir)? else {
            return Ok(());
        };
        let left = store::retry_busy(|| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE shadow_review
                 SET state = ?4, outcome = ?5, why = ?6, done_ms = ?7, duration_ms = ?8
                 WHERE run = ?1 AND verify_ms = ?2 AND seat = ?3
                   AND state IN ('queued', 'running')",
                rusqlite::params![
                    run,
                    verify_ms,
                    seat as i64,
                    state,
                    outcome,
                    why,
                    done_ms,
                    duration_ms
                ],
            )?;
            let left: i64 = tx.query_row(
                "SELECT count(*) FROM shadow_review
                 WHERE run = ?1 AND verify_ms = ?2 AND state IN ('queued', 'running')",
                (run, verify_ms),
                |row| row.get(0),
            )?;
            tx.commit()?;
            Ok(left)
        });
        let left = match left {
            Ok(left) => left,
            Err(store::StoreError::Busy) => anyhow::bail!("shadow db busy"),
            Err(store::StoreError::Permanent(err)) => return Err(err),
        };
        if left == 0 {
            store::remove_cached_candidate(&self.state_dir, run, verify_ms);
        }
        Ok(())
    }
}

pub(crate) fn sum_meter_bills(meter: &crate::Meter) -> Option<(Option<u64>, Vec<ReviewBill>)> {
    let bills = meter.bills();
    assert!(!bills.is_empty());
    if bills.len() > SHADOW_BILLS_MAX {
        return None;
    }
    let list: Vec<ReviewBill> = bills
        .iter()
        .map(|bill| ReviewBill {
            request: bill.request,
            exact_nano_usd: bill.charged(),
        })
        .collect();
    let total = store::sum_exact_bills(&list);
    assert_eq!(list.len(), bills.len());
    Some((total, list))
}

struct RawQueued {
    run: u64,
    verify_ms: u64,
    seat: usize,
    head: String,
    branch: String,
    runtime: String,
    candidate_sha: String,
    prior_run: u64,
    at_ms: u64,
    prior_seat: usize,
    replay_target: String,
    test_sha: String,
}

fn parse_queued_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawQueued> {
    let raw = RawQueued {
        run: row.get(0)?,
        verify_ms: row.get(1)?,
        seat: row.get(2)?,
        head: row.get(3)?,
        branch: row.get(4)?,
        runtime: row.get(5)?,
        candidate_sha: row.get(6)?,
        prior_run: row.get(7)?,
        at_ms: row.get(8)?,
        prior_seat: row.get(9)?,
        replay_target: row.get(10)?,
        test_sha: row.get(11)?,
    };
    assert!(raw.run > 0 && raw.verify_ms > 0);
    Ok(raw)
}

fn decode_queued_row(raw: RawQueued) -> Result<QueuedShadow> {
    assert!(raw.prior_run > 0 && raw.at_ms > 0);
    let runtime = raw
        .runtime
        .parse::<Runtime>()
        .map_err(|err| anyhow::anyhow!(err))?;
    assert!(!raw.replay_target.is_empty());
    Ok(QueuedShadow {
        run: raw.run,
        verify_ms: raw.verify_ms,
        seat: raw.seat,
        head: raw.head,
        branch: raw.branch,
        runtime,
        candidate_sha: raw.candidate_sha,
        prior_run: raw.prior_run,
        at_ms: raw.at_ms,
        prior_seat: raw.prior_seat,
        replay_target: raw.replay_target,
        test_sha: raw.test_sha,
    })
}
