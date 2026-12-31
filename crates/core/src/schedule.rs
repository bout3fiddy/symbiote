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

impl Slot {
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

pub const WORKERS_MAX: usize = 32;
pub const TASKS_MAX: usize = 2 * WORKERS_MAX;
const INTERRUPTS_MAX: usize = 3;
const RETRY_SECS_MAX: u64 = 600;
const RETRY_GROWTH: u64 = 2;
const CUT_OFF_SECS: [u64; 2] = [60, RETRY_SECS_MAX];
const HUNT_EIGHTHS: usize = 3;
const FAST_STARTS: u64 = 3;
const CUT_OFFS_MAX: u32 = 1 + CUT_OFF_SECS.len() as u32;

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
    const EXTRA_SLOT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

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

    pub fn slots(self, bytes: u64) -> usize {
        let extra = bytes / Self::EXTRA_SLOT_BYTES;
        let slots = self.cap.min(1 + extra.min(WORKERS_MAX as u64) as usize);
        assert!(slots > 0);
        assert!(slots <= self.cap);
        slots
    }

    pub fn finish(&mut self, slots: usize, result: CheckResult, turns: usize, bytes: u64) {
        assert!((1..=WORKERS_MAX).contains(&slots));
        assert!((1..=turns).contains(&self.cap));
        match result {
            CheckResult::Crowded => {
                let down = if slots <= 2 { 1 } else { slots.div_ceil(2) };
                if down < self.cap {
                    self.cap = down;
                }
                self.clean = 0;
            }
            CheckResult::Interrupted => self.clean = 0,
            CheckResult::Completed if slots != self.cap => {}
            CheckResult::Completed => {
                let next = Self {
                    cap: self.cap + 1,
                    clean: 0,
                };
                if self.cap == turns || next.slots(bytes) < next.cap {
                    self.clean = 0;
                } else {
                    self.clean += 1;
                    if self.clean == Self::CLEAN_ROUNDS * self.cap {
                        *self = next;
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
