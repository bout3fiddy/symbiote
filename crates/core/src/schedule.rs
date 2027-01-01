use crate::pace::DAY_MS;
use crate::request::OPEN_MAX;
use crate::{Action, Outcome, Stage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Slot {
    Front = 0,
    Prove = 1,
    Judge = 2,
    Repair = 3,
    Verify = 4,
    Review = 5,
    Merge = 6,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Pool {
    Seats = 0,
    Checks = 1,
    Merge = 2,
}

pub const SLOTS: usize = Slot::Merge as usize + 1;
pub const POOLS: usize = Pool::Merge as usize + 1;

pub type Counts = [[usize; 2]; SLOTS];

impl Slot {
    pub const ALL: &'static [Self; SLOTS] = &[
        Self::Front,
        Self::Prove,
        Self::Judge,
        Self::Repair,
        Self::Verify,
        Self::Review,
        Self::Merge,
    ];

    fn path(self, pool: Pool) -> Option<(&'static [Self], Self)> {
        assert_eq!(self.pool(), Pool::Seats);
        assert_ne!(pool, Pool::Seats);
        let rest = &Self::ALL[self as usize..];
        let at = rest.iter().position(|next| next.pool() == pool)?;
        Some((&rest[..at], rest[at]))
    }

    pub fn of(action: Action) -> Option<Self> {
        use Action::*;
        let slot = match action {
            Plan | Simulate => return None,
            Read | Derive | Find | Baseline | Hunt => Self::Front,
            Prove => Self::Prove,
            Judge => Self::Judge,
            Repair => Self::Repair,
            Verify => Self::Verify,
            Review => Self::Review,
            Publish | Land => Self::Merge,
        };
        assert_eq!(action.is_check(), slot.pool() == Pool::Checks);
        assert_eq!(action >= Publish, slot == Self::Merge);
        Some(slot)
    }

    pub const fn pool(self) -> Pool {
        match self {
            Self::Front | Self::Judge | Self::Repair | Self::Review => Pool::Seats,
            Self::Prove | Self::Verify => Pool::Checks,
            Self::Merge => Pool::Merge,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Queues {
    pub counts: Counts,
    pub rechecks: usize,
    pub servers: [usize; POOLS],
}

impl Queues {
    pub fn is_full(&self, pool: Pool) -> bool {
        let servers = self.servers[pool as usize];
        assert!(servers > 0);
        assert_ne!(pool, Pool::Seats);
        let own = Slot::ALL.iter().filter(|slot| slot.pool() == pool);
        let [ready, active] = own.fold([0, 0], |sum, slot| {
            let [ready, active] = self.counts[*slot as usize];
            [sum[0] + ready, sum[1] + active]
        });
        let again = usize::from(pool == Pool::Checks) * self.rechecks;
        ready > 0 && active + again >= servers
    }
}

#[derive(Clone, Copy, Default)]
pub struct Load {
    busy_ms: [[u64; POOLS]; SLOTS],
    spells: [[u64; POOLS]; SLOTS],
}

impl Load {
    pub fn of(rows: &[(usize, usize, u64, u64)]) -> Self {
        let mut load = Self::default();
        for &(slot, pool, busy_ms, spells) in rows {
            assert!(slot < SLOTS && pool < POOLS);
            assert!(spells > 0);
            load.busy_ms[slot][pool] = busy_ms;
            load.spells[slot][pool] = spells;
        }
        load
    }

    fn each(&self, slot: Slot, pool: Pool) -> u64 {
        let busy_ms = self.busy_ms[slot as usize][pool as usize];
        let spells = self.spells[slot as usize][pool as usize];
        assert!(spells > 0 || busy_ms == 0);
        let each = busy_ms.checked_div(spells).unwrap_or(0);
        assert!(each <= busy_ms);
        each
    }

    pub fn visits(&self, from: Slot, to: Slot, ms: u64) -> u64 {
        let [from, to] = [from, to].map(|slot| self.spells[slot as usize][slot.pool() as usize]);
        let share = (ms as u128 * to.min(from) as u128)
            .checked_div(from as u128)
            .unwrap_or(0) as u64;
        assert!(share <= ms);
        assert!(from > 0 || share == 0);
        share
    }

    pub fn standing_ms(&self, line: &Queues, pool: Pool) -> u64 {
        assert_ne!(pool, Pool::Seats);
        assert!(line.servers.iter().all(|count| *count > 0));
        let own = Slot::ALL.iter().filter(|slot| slot.pool() == pool);
        let work = own.map(|slot| {
            let jobs: usize = line.counts[*slot as usize].iter().sum();
            jobs as u64 * self.each(*slot, pool)
        });
        let again = usize::from(pool == Pool::Checks) * line.rechecks;
        work.sum::<u64>() + again as u64 * self.each(Slot::Merge, Pool::Checks)
    }

    fn drain_ms(&self, line: &Queues, path: &[Slot], next: Slot) -> u64 {
        let pool = next.pool();
        let servers = line.servers[pool as usize];
        assert!(servers > 0);
        assert!(!path.is_empty());
        let coming = path.iter().map(|step| {
            let active = line.counts[*step as usize][1] as u64;
            self.visits(*step, next, active * self.each(next, pool))
        });
        (self.standing_ms(line, pool) + coming.sum::<u64>()) / servers as u64
    }

    fn is_late(&self, line: &Queues, slot: Slot) -> bool {
        assert_eq!(slot.pool(), Pool::Seats);
        let Some((path, next)) = slot.path(Pool::Checks) else {
            return false;
        };
        assert_eq!(next.pool(), Pool::Checks);
        let lead = path
            .iter()
            .map(|step| self.visits(slot, *step, self.each(*step, step.pool())));
        let is_known = self.spells[slot as usize][Pool::Seats as usize] > 0;
        is_known
            && line.is_full(Pool::Checks)
            && self.drain_ms(line, path, next) > lead.sum::<u64>()
    }

    pub fn late(&self, line: &Queues) -> [bool; SLOTS] {
        let mut late = [false; SLOTS];
        for slot in [Slot::Front, Slot::Repair] {
            late[slot as usize] = self.is_late(line, slot);
        }
        assert!(!late.contains(&true) || line.is_full(Pool::Checks));
        assert!(!late[Slot::Review as usize]);
        late
    }

    pub fn costs(&self) -> [u64; 2] {
        let prove = self.each(Slot::Prove, Pool::Checks);
        let verify = self.each(Slot::Verify, Pool::Checks);
        let costs = if prove > 0 && verify > 0 {
            [prove, verify]
        } else {
            [1, 1]
        };
        assert!(costs[0] > 0 && costs[1] > 0);
        assert!(prove == 0 || verify == 0 || costs == [prove, verify]);
        costs
    }
}

pub const WORKERS_MAX: usize = 32;
pub const TASKS_MAX: usize = 2 * WORKERS_MAX;
const INTERRUPTS_MAX: usize = 3;
const RETRY_SECS_MAX: u64 = 600;
const RETRY_GROWTH: u64 = 2;
const CUT_OFF_SECS: [u64; 2] = [60, RETRY_SECS_MAX];
const HUNT_EIGHTHS: usize = 3;
const FAST_STARTS: u64 = 3;
pub const CUT_OFFS_MAX: u32 = 1 + CUT_OFF_SECS.len() as u32;

const _: () = {
    assert!(INTERRUPTS_MAX > 0);
    assert!(HUNT_EIGHTHS > 0 && HUNT_EIGHTHS < 8);
    assert!(FAST_STARTS > 0);
    assert!(TASKS_MAX <= u32::MAX as usize);
    assert!(TASKS_MAX > WORKERS_MAX);
    assert!(RETRY_GROWTH > 1);
    assert!(RETRY_SECS_MAX <= u64::MAX / RETRY_GROWTH);
    assert!(CUT_OFF_SECS[0] > 0);
    assert!(CUT_OFF_SECS[0] < CUT_OFF_SECS[1]);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unfinished {
    pub id: u64,
    pub cut_offs: u32,
    pub after_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CutOff {
    Killed,
    Failed(u64),
    Paused(u64),
    Stopped,
    Unfit,
}

impl Unfinished {
    pub fn cut_off(self, by: CutOff) -> Self {
        let cut_offs = match by {
            CutOff::Unfit => CUT_OFFS_MAX,
            CutOff::Paused(_) | CutOff::Stopped => self.cut_offs,
            _ => self.cut_offs.saturating_add(1).min(CUT_OFFS_MAX),
        };
        let wait = cut_offs.max(1) as usize - 1;
        let wait_ms = 1000 * CUT_OFF_SECS.get(wait).unwrap_or(&0);
        let after_ms = match by {
            CutOff::Failed(now) | CutOff::Paused(now) => now.saturating_add(wait_ms),
            CutOff::Killed | CutOff::Stopped | CutOff::Unfit => 0,
        };
        let left = Self {
            cut_offs,
            after_ms,
            ..self
        };
        let is_pause = matches!(by, CutOff::Paused(_) | CutOff::Stopped);
        let is_try = !is_pause && !self.is_given_up();
        assert_eq!(cut_offs > self.cut_offs, is_try);
        assert!(!matches!(by, CutOff::Killed | CutOff::Stopped) || left.is_due(0));
        assert_eq!(left.is_given_up(), wait_ms == 0);
        left
    }

    pub fn retry(self, by: CutOff) -> Self {
        let mut left = self.cut_off(by);
        if let CutOff::Failed(now) = by {
            let due = crate::line::due_again(left.cut_offs, now);
            assert_eq!(due.is_none(), left.is_given_up());
            left.after_ms = due.unwrap_or(now);
        }
        assert_eq!(left.id, self.id);
        left
    }

    pub fn tried(self, lost: Option<CutOff>, is_idle: bool) -> Self {
        let left = match lost {
            None => Self {
                id: self.id,
                ..Self::default()
            },
            Some(_) if is_idle => self,
            Some(by) => self.cut_off(by),
        };
        assert_eq!(left.id, self.id);
        assert!(lost.is_none() || left.cut_offs >= self.cut_offs);
        left
    }

    pub fn is_due(self, now_ms: u64) -> bool {
        assert!(self.id > 0);
        self.after_ms <= now_ms
    }

    pub fn is_given_up(self) -> bool {
        self.cut_offs >= CUT_OFFS_MAX
    }
}

#[derive(Default)]
pub struct CheckTurns {
    starts: [u64; 2],
    owed_ms: i64,
    lent: usize,
    rechecks: BTreeSet<u64>,
    was_recheck: bool,
}

impl CheckTurns {
    pub fn share(slots: usize) -> usize {
        assert!(slots <= WORKERS_MAX);
        let share = (slots / 2).max(1);
        assert!(share <= slots.max(1));
        share
    }

    pub fn turn(&self) -> (Stage, u64) {
        let (stage, count) = if self.owed_ms > 0 {
            (Stage::Find, self.starts[0])
        } else {
            (Stage::Fix, self.starts[1])
        };
        assert_eq!(stage == Stage::Find, self.owed_ms > 0);
        assert_eq!(count, self.starts[usize::from(stage == Stage::Fix)]);
        (stage, count)
    }

    pub fn lends(&self, short: usize) -> bool {
        assert!(short <= WORKERS_MAX);
        let ok = self.lent < short;
        assert!(!ok || short > 0);
        ok
    }

    pub fn active(&self) -> &BTreeSet<u64> {
        assert!(!self.rechecks.contains(&0));
        assert!(self.rechecks.len() <= TASKS_MAX);
        &self.rechecks
    }

    pub fn allows(&self, slots: usize, in_turn: bool) -> bool {
        let share = Self::share(slots);
        assert!(share >= 1 && share <= slots.max(1));
        let is_open = self.active().len() < share;
        let allowed = is_open && !(in_turn && self.was_recheck);
        assert!(!allowed || self.may_fill(slots));
        assert!(!allowed || !in_turn || !self.was_recheck);
        allowed
    }

    pub fn may_fill(&self, slots: usize) -> bool {
        let most = slots.saturating_sub(1).max(1);
        assert!(most >= 1 && most <= slots.max(1));
        assert!(Self::share(slots) <= most);
        self.active().len() < most
    }

    pub fn start(&mut self, run: u64, slot: Slot, costs: [u64; 2], is_lent: bool) {
        assert!(run > 0 && !self.rechecks.contains(&run));
        assert!(costs.iter().all(|cost| *cost > 0));
        assert!(!is_lent || slot == Slot::Prove);
        let [prove, verify] = costs.map(|cost| i64::try_from(cost).unwrap_or(i64::MAX));
        let owed = self.owed_ms.clamp(-prove, verify);
        self.owed_ms = match slot {
            Slot::Merge => {
                self.rechecks.insert(run);
                owed
            }
            Slot::Prove => {
                self.starts[0] = self.starts[0].wrapping_add(1);
                owed.max(0) - prove
            }
            Slot::Verify => {
                self.starts[1] = self.starts[1].wrapping_add(1);
                owed.min(0) + verify
            }
            _ => unreachable!("not a check"),
        };
        self.was_recheck = if is_lent {
            self.was_recheck
        } else {
            slot == Slot::Merge
        };
        self.lent = if is_lent { self.lent + 1 } else { 0 };
        assert!((-prove..=verify).contains(&self.owed_ms));
        assert!(self.rechecks.len() <= TASKS_MAX);
    }

    pub fn finish(&mut self, run: u64) {
        assert!(run > 0);
        self.rechecks.remove(&run);
        assert!(!self.rechecks.contains(&run));
    }
}

pub fn ordinary_turn(starts: u64) -> Option<Stage> {
    let (round, turn) = (starts / (FAST_STARTS + 1), starts % (FAST_STARTS + 1));
    let stage = [Stage::Find, Stage::Fix][usize::from(!round.is_multiple_of(2))];
    let stage = (turn == FAST_STARTS).then_some(stage);
    assert!(turn <= FAST_STARTS);
    assert!(starts >= FAST_STARTS || stage.is_none());
    stage
}

pub fn kept_for_finding(share: usize) -> usize {
    let kept = share * HUNT_EIGHTHS / 8;
    assert!(share <= WORKERS_MAX);
    assert!(kept < share.max(1));
    kept
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hunts {
    Wait,
    Follow,
    Lead,
    Balance(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Demand {
    Collecting,
    Ready(Action),
}

impl Hunts {
    pub fn leads(self, demand: impl Iterator<Item = Demand>) -> bool {
        let Self::Balance(open) = self else {
            return self == Self::Lead;
        };
        assert!((1..=WORKERS_MAX).contains(&open));
        let mut needed = 0;
        let mut collecting = false;
        for job in demand {
            match job {
                Demand::Ready(Action::Judge | Action::Repair | Action::Review) => needed += 1,
                Demand::Collecting => collecting = true,
                Demand::Ready(_) => continue,
            }
            if needed + usize::from(collecting) >= open {
                return false;
            }
        }
        assert!(needed < open);
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Places {
    pub width: usize,
    pub share: usize,
    pub elsewhere: usize,
    pub hunting: usize,
    pub asking: usize,
    pub turn: Option<Stage>,
}

impl Places {
    pub fn is_over_share(self) -> bool {
        assert!(self.width <= WORKERS_MAX);
        assert!(self.share <= self.width);
        self.asking >= self.share.max(1)
    }
}

const MIB: u64 = 1024 * 1024;
const COLD_BYTES: u64 = 4096 * MIB;
const STEP_BYTES: u64 = 256 * MIB;
pub const CHECK_MARGIN_BYTES: u64 = 512 * MIB;
pub const CHECK_BYTES_END: u64 = 1_000_000_000_000_000;

const _: () = {
    assert!(MIB == 1024 * 1024);
    assert!(STEP_BYTES > 0);
    assert!(COLD_BYTES.is_multiple_of(STEP_BYTES));
    assert!(CHECK_MARGIN_BYTES > 0);
    assert!(CHECK_BYTES_END > COLD_BYTES);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Reach {
    Probe = 0,
    Named = 1,
    Whole = 2,
    Seeds = 3,
}

pub const REACHES: usize = Reach::Seeds as usize + 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckPlace {
    pub ticket: u64,
    pub bytes: u64,
    pub is_running: bool,
}

impl CheckPlace {
    pub fn save(self) -> [u8; 17] {
        assert!(self.bytes > 0);
        assert!(self.ticket > 0 || self.is_running);
        let mut saved = [0; 17];
        saved[..8].copy_from_slice(&self.ticket.to_le_bytes());
        saved[8..16].copy_from_slice(&self.bytes.to_le_bytes());
        saved[16] = u8::from(self.is_running);
        saved
    }

    pub fn load(raw: &[u8], usable: u64) -> Self {
        let place = match <[u8; 17]>::try_from(raw) {
            Ok(raw) if raw[16] <= 1 => {
                let ticket = u64::from_le_bytes(raw[..8].try_into().expect("ticket"));
                let bytes = u64::from_le_bytes(raw[8..16].try_into().expect("bytes"));
                if ticket > 0 && bytes > 0 {
                    Self {
                        ticket,
                        bytes: bytes.min(usable.max(1)),
                        is_running: raw[16] == 1,
                    }
                } else {
                    Self {
                        ticket: 0,
                        bytes: check_need(None, usable),
                        is_running: true,
                    }
                }
            }
            _ => Self {
                ticket: 0,
                bytes: check_need(None, usable),
                is_running: true,
            },
        };
        assert!(place.bytes > 0);
        assert!(place.bytes <= usable.max(1));
        place
    }
}

pub fn exhausted_verification<'a>(
    attempts: impl DoubleEndedIterator<Item = (Action, &'a str, Option<&'a str>)>,
) -> bool {
    let failures = attempts
        .rev()
        .filter(|(action, _, _)| *action == Action::Verify)
        .take_while(|(_, result, _)| *result != "passed")
        .filter(|(_, _, reason)| *reason == Some("machine_out_of_memory"))
        .take(CUT_OFFS_MAX as usize)
        .count();
    const { assert!(CUT_OFFS_MAX > 0) };
    assert!(failures <= CUT_OFFS_MAX as usize);
    failures == CUT_OFFS_MAX as usize
}

pub fn check_need(peak: Option<u64>, usable: u64) -> u64 {
    let raw = match peak {
        None => usable / (usable / COLD_BYTES).max(1),
        Some(peak) => peak.saturating_add(peak.div_ceil(8).max(STEP_BYTES)),
    };
    let need = raw.clamp(1, usable.max(1));
    assert!(need > 0);
    assert!(need <= usable.max(1));
    need
}

pub fn learned_peak(peak: Option<u64>, sample: u64) -> u64 {
    let learned = match peak {
        Some(prev) if sample < prev => prev - (prev - sample) / 8,
        _ => sample,
    };
    assert!(learned >= sample);
    assert!(peak.is_none_or(|prev| learned <= prev.max(sample)));
    learned
}

pub fn check_limit(need: u64, usable: u64) -> Option<u64> {
    assert!(need > 0);
    let limit = need.saturating_mul(2).min(usable);
    let bounded = (limit > 0 && limit < CHECK_BYTES_END).then_some(limit);
    assert!(bounded.is_none_or(|bytes| bytes <= usable && bytes < CHECK_BYTES_END));
    bounded
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CheckSlots {
    pub any: usize,
    pub steady: usize,
    pub short: usize,
}

pub struct CheckRoom<'a> {
    pub places: &'a [CheckPlace],
    pub usable: u64,
    pub free: u64,
    pub cap: usize,
}

impl CheckRoom<'_> {
    fn running(&self, after: Option<u64>) -> (usize, u128) {
        assert!((1..=WORKERS_MAX).contains(&self.cap));
        let after = |place: &&CheckPlace| after.is_none_or(|ticket| place.ticket > ticket);
        let running = self
            .places
            .iter()
            .filter(|place| place.is_running)
            .filter(after);
        let (count, bytes) = running.fold((0, 0), |(count, bytes), place| {
            (count + 1, bytes + u128::from(place.bytes))
        });
        assert!(count <= self.places.len());
        (count, bytes)
    }

    fn fits(&self, place: &CheckPlace, after: Option<u64>, extra: Option<u64>) -> bool {
        assert!(place.bytes > 0);
        assert!(place.bytes <= self.usable.max(1));
        let (count, bytes) = self.running(after);
        let bytes = bytes + u128::from(place.bytes) + u128::from(extra.unwrap_or(0));
        count + 1 + usize::from(extra.is_some()) <= self.cap
            && bytes <= u128::from(self.usable.max(1))
    }

    pub fn admits(&self, own: &CheckPlace) -> bool {
        assert!(!own.is_running);
        assert!(own.bytes > 0);
        assert!(own.bytes <= self.usable.max(1));
        let is_older = |place: &&CheckPlace| !place.is_running && place.ticket < own.ticket;
        let is_next = self.places.iter().filter(is_older).all(|older| {
            !self.fits(older, None, None) && self.fits(older, Some(older.ticket), Some(own.bytes))
        });
        let is_empty = self.running(None).0 == 0;
        is_next && (is_empty || self.fits(own, None, None) && self.free >= own.bytes)
    }

    fn drains(&self, older: &CheckPlace) -> bool {
        assert!(!older.is_running);
        assert!(older.bytes > 0);
        self.places
            .iter()
            .any(|p| p.is_running && p.ticket < older.ticket)
    }

    pub fn passes(&self, own: &CheckPlace) -> bool {
        assert!(!own.is_running);
        assert!(own.bytes > 0);
        let mut older = self
            .places
            .iter()
            .filter(|p| !p.is_running && p.ticket < own.ticket);
        let is_next = older.all(|older| self.drains(older) && !self.admits(older));
        let is_open = is_next && self.fits(own, None, None) && self.free >= own.bytes;
        assert!(!is_open || self.running(None).0 < self.cap);
        is_open
    }

    pub fn spares(&self, bytes: u64, typical: u64) -> bool {
        assert!(bytes > 0);
        assert!(typical > 0);
        let (count, held) = self.running(None);
        let is_quiet = count == self.places.len();
        let both = u128::from(bytes) + u128::from(typical);
        let has_memory = held + both <= u128::from(self.usable) && both <= u128::from(self.free);
        let is_open = is_quiet && count + 2 <= self.cap && has_memory;
        assert!(!is_open || self.cap >= 2);
        is_open
    }

    fn left(&self, drained: bool) -> u128 {
        let (_, bytes) = self.running(None);
        let usable = u128::from(self.usable);
        let waiting = self
            .places
            .iter()
            .filter(|place| !place.is_running && (!drained || !self.drains(place)));
        let left = waiting.map(|place| {
            usable.saturating_sub(u128::from(place.bytes) + self.running(Some(place.ticket)).1)
        });
        let room = left.fold(usable.saturating_sub(bytes), u128::min);
        let free = room.min(self.free.into());
        assert!(free <= usable);
        assert!(free <= u128::from(self.free));
        free
    }

    fn filled(&self, typical: u64, drained: bool) -> usize {
        assert!((1..=WORKERS_MAX).contains(&self.cap));
        let (count, bytes) = self.running(None);
        let mean = bytes.checked_div(count as u128).unwrap_or(u128::MAX);
        let unit = mean.min(typical.into()).max(1);
        let slots = count as u128 + self.left(drained) / unit;
        let slots = slots.clamp(1, self.cap as u128) as usize;
        assert!((1..=self.cap).contains(&slots));
        slots
    }

    pub fn slots(&self, typical: u64) -> usize {
        assert!((1..=WORKERS_MAX).contains(&self.cap));
        let slots = self.filled(typical, false);
        assert!((1..=self.cap).contains(&slots));
        slots
    }

    pub fn capacity(&self, named: u64, probe: u64) -> CheckSlots {
        assert!(named > 0 && probe > 0);
        let any = self.filled(named, false);
        let steady = self.filled(named, true);
        let short = self.places.len() as u128 + self.left(true) / u128::from(probe);
        let short = short.clamp(any as u128, self.cap as u128) as usize;
        assert!(any <= steady && steady <= self.cap);
        assert!(any <= short && short <= self.cap);
        CheckSlots { any, steady, short }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckWindow {
    cap: usize,
    clean: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum CheckResult {
    Completed,
    Crowded,
    Interrupted,
}

impl CheckWindow {
    const CLEAN_ROUNDS: usize = 4;

    pub fn cap(self) -> usize {
        assert!((1..=WORKERS_MAX).contains(&self.cap));
        assert!(self.clean < Self::CLEAN_ROUNDS * self.cap);
        self.cap
    }

    pub fn load([cap, clean]: [u8; 2], turns: usize) -> Self {
        assert!((1..=WORKERS_MAX).contains(&turns));
        let cap = match usize::from(cap) {
            0 => turns,
            cap => cap.min(turns),
        };
        let clean = usize::from(clean);
        let clean = if clean < Self::CLEAN_ROUNDS * cap {
            clean
        } else {
            0
        };
        assert!((1..=turns).contains(&cap));
        Self { cap, clean }
    }

    pub fn save(self) -> [u8; 2] {
        const { assert!(Self::CLEAN_ROUNDS * WORKERS_MAX <= u8::MAX as usize) };
        assert!((1..=WORKERS_MAX).contains(&self.cap));
        assert!(self.clean < Self::CLEAN_ROUNDS * self.cap);
        [self.cap as u8, self.clean as u8]
    }

    pub fn finish(
        &mut self,
        seen: usize,
        together: usize,
        result: CheckResult,
        turns: usize,
        has_headroom: bool,
    ) {
        assert!((1..=WORKERS_MAX).contains(&seen));
        assert!((1..=WORKERS_MAX).contains(&together));
        assert!((1..=turns).contains(&self.cap));
        match result {
            CheckResult::Crowded if seen != self.cap => {}
            CheckResult::Crowded => {
                let down = if together <= 2 {
                    1
                } else {
                    together.div_ceil(2)
                };
                if down < self.cap {
                    self.cap = down;
                }
                self.clean = 0;
            }
            CheckResult::Interrupted => self.clean = 0,
            CheckResult::Completed if seen != self.cap => {}
            CheckResult::Completed => {
                if self.cap == turns || !has_headroom {
                    self.clean = 0;
                } else {
                    self.clean += 1;
                    if self.clean == Self::CLEAN_ROUNDS * self.cap {
                        self.cap += 1;
                        self.clean = 0;
                    }
                }
            }
        }
        assert!((1..=turns).contains(&self.cap));
        assert!(self.clean < Self::CLEAN_ROUNDS * self.cap);
    }
}

#[derive(Default)]
pub struct Batch {
    is_single: bool,
    active: usize,
    draining: bool,
    interrupts: BTreeSet<u64>,
    completed: Option<Completion>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Debug)]
pub enum Completion {
    Interrupted,
    Complete,
    Ready,
}

impl Batch {
    pub fn new(is_single: bool) -> Self {
        Self {
            is_single,
            ..Self::default()
        }
    }

    pub fn active(&self) -> usize {
        assert!(self.active <= TASKS_MAX);
        self.active
    }

    pub fn draining(&self) -> bool {
        assert!(self.active <= TASKS_MAX);
        self.draining || self.interrupts.len() >= INTERRUPTS_MAX
    }

    pub fn drain(&mut self) {
        assert!(self.active <= TASKS_MAX);
        self.draining = true;
    }

    pub fn has_room(&self, width: usize) -> bool {
        assert!(width <= TASKS_MAX);
        assert!(self.active <= TASKS_MAX);
        let width = if self.is_single { width.min(1) } else { width };
        !self.draining() && self.active < width
    }

    pub fn dispatch(&self, places: Places) -> Hunts {
        assert!(places.share <= places.width);
        assert!(places.width <= WORKERS_MAX);
        let local = places.share.saturating_sub(places.asking);
        let global = places
            .width
            .saturating_sub(places.asking + places.elsewhere);
        let open = local.min(global);
        if self.is_single || places.turn.is_some() {
            return self.hunts(places);
        }
        if open == 0 {
            return Hunts::Wait;
        }
        Hunts::Balance(open)
    }

    pub fn hunts(&self, places: Places) -> Hunts {
        let Places {
            width, elsewhere, ..
        } = places;
        assert!(width <= WORKERS_MAX);
        assert!(places.share <= width);
        assert!(elsewhere <= OPEN_MAX);
        let kept = kept_for_finding(places.share);
        let busy = places.asking + elsewhere;
        let is_own_turn = places.turn == Some(Stage::Find) && places.hunting == 0;
        let is_short = places.hunting < kept || is_own_turn;
        if self.is_single || is_short && places.turn == Some(Stage::Fix) {
            Hunts::Follow
        } else if is_short {
            Hunts::Lead
        } else if busy == 0 || busy + 1 < width {
            Hunts::Follow
        } else {
            Hunts::Wait
        }
    }

    pub fn start(&mut self) {
        assert!(self.has_room(TASKS_MAX));
        assert!(self.interrupts.len() < INTERRUPTS_MAX);
        self.active += 1;
    }

    pub fn finish(&mut self, run: u64, ended: Option<Outcome>) {
        assert!(run > 0);
        assert!(self.active > 0);
        self.active -= 1;
        let Some(outcome) = ended else {
            self.interrupts.clear();
            return;
        };
        let observed = match outcome {
            Outcome::Interrupted => Completion::Interrupted,
            Outcome::Ready => Completion::Ready,
            _ => Completion::Complete,
        };
        self.completed = self.completed.max(Some(observed));
        if observed == Completion::Interrupted {
            self.interrupts.insert(run);
        } else {
            self.interrupts.clear();
        }
        if self.is_single {
            self.drain();
        }
        assert!(self.completed >= Some(observed));
        assert!(!self.is_single || self.active == 0);
        assert!(self.interrupts.len() < INTERRUPTS_MAX + TASKS_MAX);
        assert!(self.active < TASKS_MAX);
    }

    pub fn completion(self) -> Option<Completion> {
        assert_eq!(self.active, 0);
        assert!(self.interrupts.is_empty() || self.completed.is_some());
        self.completed
    }
}

pub fn after_batch(done: Option<Completion>, interval_secs: u64) -> (&'static str, Option<u64>) {
    assert!(interval_secs <= DAY_MS / 1000);
    let (name, wait) = match done {
        Some(Completion::Ready) => ("ready", Some(0)),
        Some(Completion::Complete) => ("complete", Some(interval_secs)),
        Some(Completion::Interrupted) => ("interrupted", None),
        None => ("idle", None),
    };
    assert!(wait.is_none_or(|wait| wait <= interval_secs));
    (name, wait)
}

#[derive(Default)]
pub struct Backoff {
    next_secs: u64,
}

impl Backoff {
    pub fn delay(&mut self, planned_secs: Option<u64>) -> u64 {
        if let Some(seconds) = planned_secs {
            self.next_secs = 0;
            return seconds;
        }
        let delay = self.next_secs.max(1);
        self.next_secs = (delay * RETRY_GROWTH).min(RETRY_SECS_MAX);
        assert!(self.next_secs >= delay);
        assert!(self.next_secs <= RETRY_SECS_MAX);
        delay
    }
}

pub const DELIVERY_WAIT_SECS: u64 = 5;
pub const REMOTE_WAKE_SECS: u64 = 300;

const _: () = {
    assert!(DELIVERY_WAIT_SECS > 0);
    assert!(DELIVERY_WAIT_SECS < REMOTE_WAKE_SECS);
    assert!(REMOTE_WAKE_SECS <= RETRY_SECS_MAX);
};

pub fn sync_due(delivering: bool, elapsed_secs: Option<u64>) -> bool {
    !delivering && elapsed_secs.is_none_or(|secs| secs >= REMOTE_WAKE_SECS)
}

pub fn delay(seconds: u64, delivery: bool) -> u64 {
    let most = if delivery {
        DELIVERY_WAIT_SECS
    } else {
        seconds
    };
    let delay = seconds.min(most);
    assert!(delay <= seconds);
    delay
}

pub const SHADOW_TEST_SECS: u64 = 10;
pub const SHADOW_KILL_GRACE_SECS: u64 = 5;
pub const SHADOW_RESERVE_MS: u64 = (SHADOW_TEST_SECS + SHADOW_KILL_GRACE_SECS) * 1000;
pub const SHADOW_PRESSURE_FRESH_MS: u64 = 30_000;
pub const SHADOW_BUDGET_DIVISOR: u64 = 100;
pub const SHADOW_WINDOW_MS: u64 = 60 * 60 * 1000;
pub const SHADOW_DRAIN_MS: u64 = 6 * SHADOW_WINDOW_MS;
pub const SHADOW_STALE_RUNNING_MS: u64 = 60_000;
pub const SHADOW_KEEP_MS: u64 = 60 * DAY_MS;
pub const SHADOW_POLL_MS: u64 = 100;

const _: () = {
    assert!(SHADOW_TEST_SECS == 10);
    assert!(SHADOW_KILL_GRACE_SECS == 5);
    assert!(SHADOW_RESERVE_MS == 15_000);
    assert!(SHADOW_PRESSURE_FRESH_MS == 30_000);
    assert!(SHADOW_BUDGET_DIVISOR == 100);
    assert!(SHADOW_WINDOW_MS == 3_600_000);
    assert!(SHADOW_DRAIN_MS == 21_600_000);
    assert!(SHADOW_DRAIN_MS > SHADOW_WINDOW_MS);
    assert!(SHADOW_STALE_RUNNING_MS > SHADOW_RESERVE_MS);
    assert!(SHADOW_STALE_RUNNING_MS < SHADOW_WINDOW_MS);
    assert!(SHADOW_KEEP_MS > DAY_MS);
    assert!(SHADOW_POLL_MS == 100);
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShadowPressure {
    pub queued_checks: usize,
    pub due_recheck: bool,
    pub observed_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShadowAdmission {
    pub pressure: ShadowPressure,
    pub now_ms: u64,
    pub waiting_tickets: usize,
    pub paused_or_stopped: bool,
    pub clock_regressed: bool,
    pub rolling_shadow_ms: u64,
    pub reserve_ms: u64,
    pub check_window_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShadowDeny {
    StalePressure,
    QueuedChecks,
    WaitingTicket,
    PausedOrStopped,
    BudgetExceeded,
    ClockRegression,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShadowWatch {
    pub queued_checks: usize,
    pub due_recheck: bool,
    pub pressure_latched: bool,
    pub waiting_tickets: usize,
    pub capacity_lost: bool,
    pub paused_or_stopped: bool,
    pub higher_priority: bool,
    pub elapsed_ms: u64,
    pub deadline_ms: u64,
    pub rolling_shadow_ms: u64,
    pub reserve_ms: u64,
    pub check_window_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShadowCancel {
    Pressure,
    WaitingTicket,
    CapacityLost,
    PausedOrStopped,
    HigherPriority,
    Deadline,
    BudgetExpired,
}

impl ShadowCancel {
    pub fn why(self) -> &'static str {
        let label = match self {
            Self::Pressure | Self::WaitingTicket | Self::CapacityLost | Self::HigherPriority => {
                "preempted"
            }
            Self::PausedOrStopped => "stopped",
            Self::Deadline => "timed_out",
            Self::BudgetExpired => "budget_expired",
        };
        assert!(!label.is_empty());
        assert!(label.is_ascii());
        label
    }
}

pub fn shadow_budget_allows(rolling_shadow_ms: u64, reserve_ms: u64, check_window_ms: u64) -> bool {
    assert!(reserve_ms > 0);
    let allowed = rolling_shadow_ms
        .checked_add(reserve_ms)
        .and_then(|total| total.checked_mul(SHADOW_BUDGET_DIVISOR))
        .is_some_and(|scaled| scaled <= check_window_ms);
    assert!(!allowed || check_window_ms >= SHADOW_BUDGET_DIVISOR * reserve_ms);
    allowed
}

pub fn shadow_pressure_fresh(pressure: ShadowPressure, now_ms: u64) -> bool {
    let Some(observed_ms) = pressure.observed_ms else {
        return false;
    };
    let fresh = observed_ms <= now_ms && now_ms - observed_ms <= SHADOW_PRESSURE_FRESH_MS;
    assert!(!fresh || now_ms >= observed_ms);
    assert!(!fresh || now_ms - observed_ms <= SHADOW_PRESSURE_FRESH_MS);
    fresh
}

pub fn shadow_admit(input: ShadowAdmission) -> Result<(), ShadowDeny> {
    assert!(input.reserve_ms > 0);
    let outcome = if input.paused_or_stopped {
        Err(ShadowDeny::PausedOrStopped)
    } else if input.clock_regressed {
        Err(ShadowDeny::ClockRegression)
    } else if !shadow_pressure_fresh(input.pressure, input.now_ms) {
        Err(ShadowDeny::StalePressure)
    } else if input.pressure.queued_checks > 0 || input.pressure.due_recheck {
        Err(ShadowDeny::QueuedChecks)
    } else if input.waiting_tickets > 0 {
        Err(ShadowDeny::WaitingTicket)
    } else if !shadow_budget_allows(
        input.rolling_shadow_ms,
        input.reserve_ms,
        input.check_window_ms,
    ) {
        Err(ShadowDeny::BudgetExceeded)
    } else {
        Ok(())
    };
    assert!(outcome.is_err() || input.pressure.queued_checks == 0);
    assert!(outcome.is_err() || !input.pressure.due_recheck);
    outcome
}

pub fn shadow_cancel(input: ShadowWatch) -> Option<ShadowCancel> {
    assert!(input.deadline_ms > 0);
    assert!(input.reserve_ms > 0);
    let reason = if input.paused_or_stopped {
        Some(ShadowCancel::PausedOrStopped)
    } else if input.elapsed_ms >= input.deadline_ms {
        Some(ShadowCancel::Deadline)
    } else if input.pressure_latched || input.queued_checks > 0 || input.due_recheck {
        Some(ShadowCancel::Pressure)
    } else if input.waiting_tickets > 0 {
        Some(ShadowCancel::WaitingTicket)
    } else if input.capacity_lost {
        Some(ShadowCancel::CapacityLost)
    } else if input.higher_priority {
        Some(ShadowCancel::HigherPriority)
    } else if !shadow_budget_allows(
        input.rolling_shadow_ms,
        input.reserve_ms,
        input.check_window_ms,
    ) {
        Some(ShadowCancel::BudgetExpired)
    } else {
        None
    };
    assert!(reason.is_some() || input.elapsed_ms < input.deadline_ms);
    reason
}

pub fn shadow_occupancy_ms(elapsed_nanos: u128) -> u64 {
    let rounded = elapsed_nanos.div_ceil(1_000_000);
    let clamped = u64::try_from(rounded).unwrap_or(u64::MAX);
    assert!(elapsed_nanos == 0 || clamped >= 1);
    assert!(u128::from(clamped) * 1_000_000 >= elapsed_nanos || clamped == u64::MAX);
    clamped
}
