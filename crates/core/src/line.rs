use crate::accept::Priority;
use crate::bug::{is_miss, is_real};
use crate::schedule::Demand;
use crate::{Action, Lens, Outcome, Severity};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

pub const OPEN_MAX: u32 = 65_536;
const OLDEST_EVERY: u64 = 8;
const FRESH_SHARE: u32 = 4;
pub const LOOKS_MAX: u32 = 3;
pub const IDLE_MAX: u32 = 12;
pub const STANDING: [(Lens, &str); 2] = [
    (
        Lens::Break,
        "What this program does keeps working for the people and programs that rely on it, \
            whatever the order of events.",
    ),
    (
        Lens::Guards,
        "Nobody gets at data or actions they have no right to, and nothing a stranger sends \
            can harm the program.",
    ),
];
const RETRY_MS: u64 = crate::dispatch::RETRY_STEP_SECS * 1000;
const RESTS_MS: [u64; 2] = [RETRY_MS, 2 * RETRY_MS];
const PLACES: [Kind; 8] = [
    Kind::Approval,
    Kind::Fix,
    Kind::Proof,
    Kind::Bug,
    Kind::Behaviour,
    Kind::Project,
    Kind::Files,
    Kind::Invariant,
];
const _: () = {
    assert!(OPEN_MAX > 10_000);
    assert!(OLDEST_EVERY > 1);
    assert!(PLACES.len() == Kind::Approval as usize + 1);
    assert!((Action::Hunt as u8) < Action::Prove as u8);
    assert!((Action::Prove as u8) < Action::Judge as u8);
    assert!((Action::Judge as u8) < Action::Repair as u8);
    assert!((Action::Repair as u8) < Action::Verify as u8);
    assert!((Action::Verify as u8) < Action::Review as u8);
    assert!((Action::Review as u8) < Action::Publish as u8);
    assert!(LOOKS_MAX as usize == RESTS_MS.len() + 1);
    assert!(RESTS_MS[0] < RESTS_MS[1]);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Project,
    Behaviour,
    Invariant,
    Files,
    Bug,
    Proof,
    Fix,
    Approval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rank {
    Urgent,
    Report,
    Asked,
    Proven,
    Own,
    Quiet,
}

impl Rank {
    pub fn with_urgent(self, is_urgent: bool) -> Self {
        let rank = if is_urgent { Self::Urgent } else { self };
        assert!(rank <= self);
        assert!(!is_urgent || rank == Self::Urgent);
        rank
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Waiting {
    pub id: u64,
    pub kind: Kind,
    pub run: Option<u64>,
    pub tries: u32,
    pub looks: u32,
    pub after: Option<u64>,
    pub is_spare: bool,
    pub added_ms: u64,
    pub misses: u32,
    pub step: Action,
    pub is_behind: bool,
    pub rank: Rank,
    pub is_idle: bool,
    pub is_wide: bool,
    pub security: bool,
    pub is_again: bool,
    pub is_urgent: bool,
    pub harm: Option<Severity>,
    pub rest_until_ms: Option<u64>,
    pub collecting_since_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Order((Reverse<Severity>, bool), u64, Reverse<Action>);

impl Severity {
    pub fn repair_order(self, rest_until_ms: Option<u64>) -> (Reverse<Self>, bool) {
        (Reverse(self), rest_until_ms.is_some())
    }
}

impl Order {
    pub fn new(
        step: Action,
        harm: Option<Severity>,
        rest_until_ms: Option<u64>,
        since: u64,
        turn: Option<u64>,
    ) -> Self {
        if step < Action::Prove {
            return Self(
                Severity::Medium.repair_order(None),
                u64::MAX,
                Reverse(Action::Prove),
            );
        }
        let harm = harm.unwrap_or_default().max(Severity::Medium);
        let band = Priority::on_turn(harm, since, turn).harm;
        let old = turn.is_some_and(|now| Priority::overdue(since, now));
        assert!(band.0 >= harm);
        assert!(!old || band.0 >= Severity::High);
        Self(
            band.0.repair_order(rest_until_ms),
            if old { since } else { u64::MAX },
            Reverse(step),
        )
    }
}

impl Waiting {
    pub fn demand(&self, now_ms: u64) -> Demand {
        let Some(since) = self.collecting_since_ms else {
            return Demand::Ready(self.step);
        };
        assert_eq!(self.step, Action::Repair);
        assert_eq!(self.kind, Kind::Proof);
        let due = since.saturating_add(self.harm.unwrap_or_default().wait_ms());
        if self.is_urgent() || self.rank <= Rank::Asked || now_ms >= due {
            Demand::Ready(self.step)
        } else {
            Demand::Collecting
        }
    }

    pub fn order(&self, turn: Option<u64>) -> Order {
        assert!(self.id > 0);
        assert!(self.kind != Kind::Bug || self.step == Action::Prove);
        let step = if self.is_report() {
            Action::Prove
        } else {
            self.step
        };
        Order::new(step, self.harm, self.rest_until_ms, self.added_ms, turn)
    }

    pub fn is_report(&self) -> bool {
        let report = self.rank == Rank::Report && self.harm.is_some() && self.kind < Kind::Bug;
        assert!(!report || matches!(self.kind, Kind::Invariant | Kind::Files));
        assert!(!report || matches!(self.step, Action::Find | Action::Hunt));
        report
    }

    pub fn automatic(&self) -> bool {
        self.kind == Kind::Files && self.takes_turn()
    }

    pub fn is_urgent(&self) -> bool {
        assert!(self.id > 0);
        let is_open = matches!(self.kind, Kind::Bug | Kind::Proof | Kind::Fix);
        (is_open || self.is_report()) && self.is_urgent
    }

    pub fn turn(&self) -> Rank {
        let is_found = self.kind >= Kind::Bug;
        let turn = [self.rank, self.rank.min(Rank::Asked)][usize::from(is_found)];
        let turn = turn.with_urgent(self.is_urgent());
        assert!(turn <= self.rank);
        assert!(is_found || self.is_report() || turn == self.rank);
        turn
    }

    pub fn takes_turn(&self) -> bool {
        self.rank == Rank::Own
            && !self.is_idle
            && matches!(self.kind, Kind::Files | Kind::Invariant)
    }

    pub fn retry_at(&self, now_ms: u64) -> Option<u64> {
        let tries = self.misses.saturating_add(1);
        let Some(harm) = self.harm.filter(|_| self.kind == Kind::Bug) else {
            return due_again(tries, now_ms);
        };
        let limit = u32::from(harm.rounds());
        assert_eq!(self.step, Action::Prove);
        let due = due_again(tries.min(LOOKS_MAX - 1), now_ms);
        assert!(due.is_some());
        due.filter(|_| tries < limit)
    }

    pub fn starts(&self, rank: Rank, can_ask: bool, can_hunt: bool) -> bool {
        assert!(self.id > 0);
        let is_own = self.rank == Rank::Own || self.is_idle && self.rank == Rank::Asked;
        let is_held = self.turn() > rank || is_own && !can_hunt && self.kind == Kind::Files;
        let is_held = is_held || !can_ask && !self.step.is_free();
        let starts = self.kind <= Kind::Bug && !is_held;
        assert!(!starts || self.turn() <= rank);
        starts
    }
}

pub fn due_again(tries: u32, now_ms: u64) -> Option<u64> {
    let rest = RESTS_MS.get(tries.saturating_sub(1) as usize);
    let due = rest.map(|rest| now_ms.saturating_add(*rest));
    assert!(due.is_none_or(|due| due >= now_ms));
    assert_eq!(due.is_none(), tries as usize > RESTS_MS.len());
    due
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Known {
    pub open: u32,
    pub sources: u32,
    pub sentences: u32,
    pub fresh: u32,
}

pub fn is_due(known: &Known) -> bool {
    assert!(known.sources <= known.sentences);
    assert!(known.fresh <= known.sentences);
    known.open == 0 && known.sources > 1 && enough_new(known.sentences, known.fresh)
}

pub fn enough_new(sentences: u32, fresh: u32) -> bool {
    assert!(fresh <= sentences);
    let needed = sentences.div_ceil(FRESH_SHARE).max(1);
    assert!(needed <= sentences.max(1));
    fresh >= needed
}

pub fn is_refused(end: Outcome, is_claimed: bool) -> bool {
    let is_refused = end == Outcome::Duplicate || is_claimed && is_miss(end);
    assert!(!is_refused || !is_real(end));
    is_refused
}

pub fn looked(end: Outcome, is_claimed: bool, is_told: bool, tries: u32) -> Option<Outcome> {
    assert!(tries > 0);
    assert_ne!(end, Outcome::Ready);
    assert!(is_claimed || !is_real(end) && end != Outcome::Interrupted);
    let is_missed = [is_refused(end, is_claimed), is_miss(end)][usize::from(is_told)];
    if (is_missed || end == Outcome::Stale) && tries < LOOKS_MAX {
        return None;
    }
    let answer = match end {
        Outcome::NoFinding if is_claimed => Outcome::Unproven,
        end if is_real(end) => Outcome::Written,
        end => end,
    };
    assert!(answer != Outcome::Written || end != Outcome::Interrupted);
    Some(answer)
}

#[derive(Clone, Debug)]
pub struct Seats {
    working: Vec<Action>,
    checks: usize,
}

impl Seats {
    pub fn new(working: Vec<Action>, checks: usize) -> Self {
        assert!((1..=crate::schedule::WORKERS_MAX).contains(&checks));
        assert!(!working.contains(&Action::Plan));
        assert!(working.len() <= OPEN_MAX as usize);
        Self { working, checks }
    }

    pub fn has(&self, step: Action) -> bool {
        use Action::*;
        match step {
            Simulate | Land => !self.working.contains(&step),
            Prove | Verify => {
                let checks = self
                    .working
                    .iter()
                    .filter(|work| matches!(work, Prove | Verify));
                checks.count() <= self.checks
            }
            _ => {
                step.is_free()
                    || self.working.iter().filter(|job| !job.is_free()).count()
                        < crate::schedule::WORKERS_MAX
            }
        }
    }

    fn order(&self, row: &Waiting, waits: bool) -> (usize, usize) {
        let place = PLACES.iter().position(|place| *place == row.kind);
        let place = place.expect("a kind without a place");
        if row.kind >= Kind::Bug {
            return (0, place);
        }
        let share = self.share(row.step);
        if !waits || !row.automatic() {
            return (share, place);
        }
        assert!(place < PLACES.len());
        let order = (share.max(self.share(Action::Find)), PLACES.len());
        assert!(order > (share, place));
        order
    }

    fn share(&self, step: Action) -> usize {
        use Action::*;
        assert!(step.is_front() || step == Hunt);
        let weight = match step {
            Hunt => 2,
            Read => 3,
            Derive | Find => 6,
            _ => unreachable!("only searches share turns"),
        };
        let busy = self.working.iter().filter(|work| **work == step).count();
        assert!(busy <= self.working.len());
        busy * weight
    }
}

pub fn is_quiet(waiting: &[Waiting]) -> bool {
    let is_quiet = waiting.iter().all(|row| row.kind >= Kind::Bug);
    assert!(!is_quiet || waiting.iter().all(|row| !row.is_again));
    is_quiet
}

fn check_marks(waiting: &[Waiting]) {
    assert!(waiting.iter().all(|row| row.id > 0));
    let looked = |row: &Waiting| row.looks == 0 || row.kind == Kind::Files;
    let again = |row: &Waiting| !row.is_again || row.kind <= Kind::Files;
    let own = |row: &Waiting| row.after.is_none() && !row.is_spare || row.kind == Kind::Files;
    let may_wait = [Kind::Bug, Kind::Proof];
    let behind = |row: &Waiting| !row.is_behind || may_wait.contains(&row.kind);
    assert!(waiting.iter().all(looked));
    assert!(waiting.iter().all(again));
    assert!(waiting.iter().all(own));
    assert!(waiting.iter().all(behind));
}

#[derive(Debug, Default)]
pub struct Last {
    pub ordinary_ms: Option<u64>,
    pub is_idle: bool,
    pub starts: u64,
    pub rates: BTreeMap<u64, (u64, f64)>,
}

pub fn line_up(mut waiting: Vec<Waiting>, seats: &Seats, last: Last) -> Vec<Waiting> {
    check_marks(&waiting);
    waiting.retain(|row| !row.is_behind && (row.is_urgent() || seats.has(row.step)));
    let is_search = |row: &Waiting| row.kind < Kind::Bug;
    let untried = |row: &Waiting| !row.is_again && row.looks == 0 && row.after.is_none();
    let fresh = waiting.iter().any(|row| row.automatic() && untried(row));
    let cycle = last.starts % OLDEST_EVERY + 1;
    let needs_files = |row: &Waiting| row.kind == Kind::Invariant && row.takes_turn();
    let waits = !fresh && waiting.iter().any(needs_files);
    let others = waiting
        .iter()
        .filter(|r| !r.is_idle && is_search(r) && r.rank > Rank::Report);
    let first = others.map(|row| row.rank).min().unwrap_or(Rank::Own);
    for row in &mut waiting {
        if row.is_idle && is_search(row) {
            row.rank = row.rank.min(first);
        }
    }
    let is_late = |row: &Waiting| row.rank > Rank::Report && row.is_idle == last.is_idle;
    let turn = |row: &Waiting| {
        let rank = (row.turn(), row.rank, is_search(row));
        let first = (!row.is_urgent(), row.order(last.ordinary_ms), rank);
        let again = if row.automatic() {
            !fresh
        } else {
            row.is_again
        };
        (first, is_late(row), again, seats.order(row, waits))
    };
    waiting.sort_by_cached_key(|row| {
        let harm = (row.harm.is_some(), Reverse(row.harm));
        let due = (!is_search(row)).then(|| {
            Priority::on_turn(row.harm.unwrap_or_default(), row.added_ms, last.ordinary_ms)
        });
        let fallback = || (row.id, row.harm.unwrap_or_default().worth());
        let search = row.automatic().then(|| {
            let (rule, rate) = last.rates.get(&row.id).copied().unwrap_or_else(fallback);
            assert!(rate.is_finite() && rate >= 0.0);
            let first = cycle == OLDEST_EVERY / 2 && untried(row);
            let rate = if cycle == OLDEST_EVERY { 0.0 } else { rate };
            assert!(row.after.is_none_or(|id| id >= row.id));
            let ticket = (row.after.unwrap_or(row.id), row.after.and(row.run), row.id);
            let rule = if first { rule } else { u64::MAX };
            (rule, Reverse(rate.to_bits()), ticket)
        });
        let order = (
            due,
            search,
            row.takes_turn() && row.harm != Some(Severity::Critical),
            (harm, row.takes_turn() && !row.security),
            row.tries > 0,
            !row.is_wide,
            row.id,
        );
        (turn(row), order)
    });
    assert!(waiting.iter().all(|row| row.id > 0));
    assert!(waiting.is_sorted_by_key(turn));
    waiting
}

pub fn draft_targets<'a>(
    rows: impl Iterator<Item = (u64, &'a str, bool)> + Clone,
) -> BTreeMap<u64, (&'a str, bool)> {
    let drafts = rows
        .clone()
        .filter_map(|(_, path, draft)| draft.then_some(path));
    let paths = BTreeSet::from_iter(drafts);
    if paths.is_empty() {
        return BTreeMap::new();
    }
    let same = rows.filter(|(_, path, _)| paths.contains(path));
    let targets = BTreeMap::from_iter(same.map(|(id, path, draft)| (id, (path, draft))));
    assert!(targets.len() >= paths.len());
    assert!(targets.keys().all(|id| *id > 0));
    targets
}

pub fn prefer_drafts(
    offered: &mut [Waiting],
    targets: &BTreeMap<u64, (&str, bool)>,
    ordinary_ms: Option<u64>,
) {
    if targets.is_empty() {
        return;
    }
    let mut groups = BTreeMap::new();
    for (at, row) in offered.iter().enumerate() {
        let Some((path, drafted)) = targets.get(&row.id) else {
            continue;
        };
        let harm = row.harm.unwrap_or_default();
        let rank = row.order(ordinary_ms);
        let turn = (row.turn(), row.rank, row.is_idle);
        let key = (path, row.step, turn, harm, rank);
        let group = groups.entry(key).or_insert_with(Vec::new);
        group.push((at, *drafted));
    }
    for group in groups.values() {
        if group.is_sorted_by_key(|(_, drafted)| !drafted) {
            continue;
        }
        let rows = group.iter().map(|&(at, drafted)| (offered[at], drafted));
        let mut rows = Vec::from_iter(rows);
        rows.sort_by_key(|(_, drafted)| !drafted);
        assert!(rows.len() <= offered.len());
        for (&(at, _), (row, _)) in group.iter().zip(rows) {
            assert_eq!(offered[at].step, row.step);
            assert_eq!(offered[at].turn(), row.turn());
            assert_eq!(
                offered[at].harm.unwrap_or_default(),
                row.harm.unwrap_or_default()
            );
            offered[at] = row;
        }
    }
}
