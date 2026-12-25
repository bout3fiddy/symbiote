use crate::Outcome;
use crate::pace::DAY_MS;
use serde::{Deserialize, Serialize};

pub const WORKERS_MAX: usize = 10;
pub const READY_QUEUE_MAX: usize = 12;
const INTERRUPTS_MAX: usize = 3;
const RETRY_SECS_MAX: u64 = 600;
const RETRY_GROWTH: u64 = 2;
const CUT_OFF_SECS: [u64; 2] = [60, RETRY_SECS_MAX];
const CUT_OFFS_MAX: u32 = 1 + CUT_OFF_SECS.len() as u32;

const _: () = {
    assert!(INTERRUPTS_MAX > 0);
    assert!(WORKERS_MAX <= READY_QUEUE_MAX);
    assert!(WORKERS_MAX <= u32::MAX as usize);
    assert!(RETRY_GROWTH > 1);
    assert!(RETRY_SECS_MAX <= u64::MAX / RETRY_GROWTH);
    assert!(CUT_OFF_SECS[0] > 0);
    assert!(CUT_OFF_SECS[0] < CUT_OFF_SECS[1]);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    Unpriced,
}

impl Unfinished {
    pub fn cut_off(self, by: CutOff) -> Self {
        let cut_offs = match by {
            CutOff::Unpriced => CUT_OFFS_MAX,
            CutOff::Paused(_) => self.cut_offs,
            _ => self.cut_offs.saturating_add(1).min(CUT_OFFS_MAX),
        };
        let wait = cut_offs.max(1) as usize - 1;
        let wait_ms = 1000 * CUT_OFF_SECS.get(wait).unwrap_or(&0);
        let after_ms = match by {
            CutOff::Failed(now) | CutOff::Paused(now) => now.saturating_add(wait_ms),
            CutOff::Killed | CutOff::Unpriced => 0,
        };
        let left = Self {
            cut_offs,
            after_ms,
            ..self
        };
        let is_try = !matches!(by, CutOff::Paused(_)) && !self.is_given_up();
        assert_eq!(cut_offs > self.cut_offs, is_try);
        assert!(by != CutOff::Killed || left.is_due(0));
        assert_eq!(left.is_given_up(), wait_ms == 0);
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
pub struct Batch {
    is_single: bool,
    active: usize,
    draining: bool,
    interrupts: usize,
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
        assert!(self.active <= WORKERS_MAX);
        self.active
    }

    pub fn draining(&self) -> bool {
        assert!(self.interrupts < INTERRUPTS_MAX || self.draining);
        self.draining
    }

    pub fn drain(&mut self) {
        self.draining = true;
    }

    pub fn has_room(&self, width: usize) -> bool {
        assert!(width <= WORKERS_MAX);
        let width = if self.is_single { width.min(1) } else { width };
        !self.draining && self.active < width
    }

    pub fn start(&mut self) {
        assert!(self.has_room(WORKERS_MAX));
        assert!(self.interrupts < INTERRUPTS_MAX);
        self.active += 1;
    }

    pub fn finish(&mut self, ended: Option<Outcome>) {
        assert!(self.active > 0);
        self.active -= 1;
        let Some(outcome) = ended else {
            self.interrupts = 0;
            return;
        };
        let observed = match outcome {
            Outcome::Interrupted => Completion::Interrupted,
            Outcome::Ready => Completion::Ready,
            _ => Completion::Complete,
        };
        self.completed = self.completed.max(Some(observed));
        if observed == Completion::Interrupted {
            self.interrupts += 1;
        } else {
            self.interrupts = 0;
        }
        if self.is_single || self.interrupts >= INTERRUPTS_MAX {
            self.drain();
        }
        assert!(self.completed >= Some(observed));
        assert!(self.interrupts < INTERRUPTS_MAX + WORKERS_MAX);
        assert!(self.active < WORKERS_MAX);
    }

    pub fn completion(self) -> Option<Completion> {
        assert_eq!(self.active, 0);
        self.completed
    }
}

pub fn after_batch(done: Option<Completion>, interval_secs: u64) -> (&'static str, Option<u64>) {
    assert!(interval_secs <= DAY_MS / 1000);
    match done {
        Some(Completion::Ready) => ("ready", Some(0)),
        Some(Completion::Complete) => ("complete", Some(interval_secs)),
        None | Some(Completion::Interrupted) => ("interrupted", None),
    }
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
pub const DELIVERY_STEPS_MAX: usize = 4;
pub const REMOTE_WAKE_SECS: u64 = 300;
pub const RESUME_SECS: u64 = 30;

const _: () = {
    assert!(DELIVERY_STEPS_MAX > 0);
    assert!(DELIVERY_STEPS_MAX <= READY_QUEUE_MAX);
    assert!(DELIVERY_WAIT_SECS > 0);
    assert!(DELIVERY_WAIT_SECS < RESUME_SECS);
    assert!(RESUME_SECS < REMOTE_WAKE_SECS);
    assert!(REMOTE_WAKE_SECS <= RETRY_SECS_MAX);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryCheck {
    Checked(u64),
    Failed(u64),
}

impl DeliveryCheck {
    pub fn record<T, E>(id: u64, result: &Result<T, E>) -> Self {
        assert!(id > 0);
        match result {
            Ok(_) => Self::Checked(id),
            Err(_) => Self::Failed(id),
        }
    }

    pub fn defer(self, id: u64, elapsed_secs: u64) -> bool {
        let (Self::Checked(previous) | Self::Failed(previous)) = self;
        assert!(previous > 0);
        assert!(id > 0);
        previous == id && elapsed_secs < DELIVERY_WAIT_SECS
    }
}

pub fn hold(delivering: bool, queued: usize, waiting: usize) -> Option<(&'static str, u64)> {
    if delivering && queued >= READY_QUEUE_MAX {
        Some(("delivery_waiting", DELIVERY_WAIT_SECS))
    } else if waiting >= READY_QUEUE_MAX {
        Some(("fixes_waiting", REMOTE_WAKE_SECS))
    } else {
        None
    }
}

pub fn sync_due(paused: bool, delivering: bool, elapsed_secs: Option<u64>) -> bool {
    let wait = if paused {
        RESUME_SECS
    } else {
        REMOTE_WAKE_SECS
    };
    (paused || !delivering) && elapsed_secs.is_none_or(|secs| secs >= wait)
}

pub fn delay(seconds: u64, delivery: bool, immediate: bool) -> u64 {
    let delay = match (delivery, immediate) {
        (false, _) => seconds,
        (true, true) => 0,
        (true, false) => seconds.min(DELIVERY_WAIT_SECS),
    };
    assert!(!delivery || delay <= DELIVERY_WAIT_SECS);
    assert!(delay <= seconds);
    delay
}

pub fn advance_delivery(
    previous_id: u64,
    next_id: u64,
    preparing: bool,
    base_changed: bool,
) -> bool {
    previous_id != next_id || (preparing && base_changed)
}
