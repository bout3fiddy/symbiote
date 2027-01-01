use crate::request::CALL_MS_MAX;
use serde::{Deserialize, Serialize};

pub const WAIT_SECS_MAX: u64 = 900;
const REFUSALS_MAX: u64 = 41;
const CAPACITY_RETRIES_MAX: u64 = 2;
const LOST_RETRIES_MAX: u64 = 2;
pub(crate) const RETRY_STEP_SECS: u64 = 2;
pub const PATIENCE_MS: u64 = 45_000;
const READ_BYTES_PER_MS: usize = 10;
pub const ATTEMPTS_MAX: u64 = 1 + REFUSALS_MAX + CAPACITY_RETRIES_MAX + LOST_RETRIES_MAX + 1;
pub const SPARES_MAX: usize = 3;
pub const CORRECTIONS_MAX: usize = 6;
const SILENCES_MAX: usize = 2;
const MISREADS_MAX: usize = 3;
const _: () = {
    assert!(SPARES_MAX > 0);
    assert!(PATIENCE_MS < CALL_MS_MAX);
    assert!(SILENCES_MAX < CORRECTIONS_MAX);
    assert!(MISREADS_MAX > 1);
    assert!(REFUSALS_MAX * (REFUSALS_MAX + 1) / 2 <= WAIT_SECS_MAX);
    assert!((REFUSALS_MAX + 1) * (REFUSALS_MAX + 2) / 2 > WAIT_SECS_MAX);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Lost,
    Capacity,
    RateLimited(u64),
    UnsupportedHistory,
    ContextOverflow,
    CheckpointTooLarge,
    Rejected,
}

impl Fault {
    pub fn is_terminal(&self) -> bool {
        let terminal = matches!(self, Self::ContextOverflow | Self::CheckpointTooLarge);
        assert!(!terminal || !matches!(self, Self::Lost | Self::Capacity | Self::RateLimited(_)));
        assert!(!terminal || *self != Self::UnsupportedHistory);
        terminal
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ContextOverflow => f.write_str("context limit exceeded"),
            Self::CheckpointTooLarge => f.write_str("checkpoint size limit exceeded"),
            _ => f.write_str("the model gave no answer"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    HandOver,
    Stop,
    RetryAfter(u64),
    RemoveHistory,
}

#[derive(Clone, Copy)]
pub struct Flow {
    pub first_ms: Option<u64>,
    pub until_ms: u64,
    bytes: usize,
}

impl Flow {
    pub fn new(sent_bytes: usize) -> Self {
        let until_ms = PATIENCE_MS + (sent_bytes / READ_BYTES_PER_MS) as u64;
        assert!(until_ms >= PATIENCE_MS);
        Self {
            first_ms: None,
            until_ms,
            bytes: 0,
        }
    }

    pub fn stalled(&mut self, bytes: usize, now_ms: u64) -> bool {
        assert!(bytes >= self.bytes);
        let stalled = now_ms >= self.until_ms.min(CALL_MS_MAX);
        if bytes > self.bytes {
            self.first_ms = self.first_ms.or(Some(now_ms));
            if !stalled {
                self.until_ms = now_ms + PATIENCE_MS;
            }
            self.bytes = bytes;
        }
        assert_eq!(self.first_ms.is_some(), self.bytes > 0);
        stalled
    }
}

#[derive(Default)]
pub struct Attempts {
    refused: u64,
    waited_secs: u64,
    capacity: u64,
    lost: u64,
    stripped: bool,
    is_over: bool,
    is_stopped: bool,
}

impl Attempts {
    pub fn decide(&mut self, fault: Fault) -> Decision {
        if self.is_over {
            return if self.is_stopped {
                Decision::Stop
            } else {
                Decision::HandOver
            };
        }
        let decision = match fault {
            Fault::ContextOverflow | Fault::CheckpointTooLarge => Decision::Stop,
            Fault::Rejected => Decision::HandOver,
            Fault::UnsupportedHistory if !self.stripped => {
                self.stripped = true;
                Decision::RemoveHistory
            }
            Fault::UnsupportedHistory => Decision::HandOver,
            Fault::RateLimited(seconds) => self.limited(seconds),
            Fault::Capacity => delayed(&mut self.capacity, CAPACITY_RETRIES_MAX),
            Fault::Lost => delayed(&mut self.lost, LOST_RETRIES_MAX),
        };
        match decision {
            Decision::HandOver => self.is_over = true,
            Decision::Stop => {
                self.is_over = true;
                self.is_stopped = true;
            }
            Decision::RetryAfter(seconds) => assert!((1..=WAIT_SECS_MAX).contains(&seconds)),
            Decision::RemoveHistory => assert!(self.stripped),
        }
        assert_eq!(
            self.is_over,
            matches!(decision, Decision::HandOver | Decision::Stop)
        );
        assert_eq!(self.is_stopped, decision == Decision::Stop);
        decision
    }

    fn limited(&mut self, seconds: u64) -> Decision {
        let delay = seconds.max(1).saturating_add(self.refused);
        if delay > WAIT_SECS_MAX - self.waited_secs {
            return Decision::HandOver;
        }
        self.refused += 1;
        self.waited_secs += delay;
        assert!(self.refused <= REFUSALS_MAX);
        assert!(self.waited_secs <= WAIT_SECS_MAX);
        Decision::RetryAfter(delay)
    }
}

fn delayed(counter: &mut u64, limit: u64) -> Decision {
    assert!(*counter <= limit);
    if *counter == limit {
        return Decision::HandOver;
    }
    *counter += 1;
    let delay = RETRY_STEP_SECS * *counter;
    assert!(delay <= WAIT_SECS_MAX);
    Decision::RetryAfter(delay)
}

#[derive(Default, Serialize, Deserialize)]
pub struct Corrections {
    asked: usize,
    silent: usize,
    misread: usize,
}

impl Corrections {
    pub fn is_any(&self) -> bool {
        self.asked > 0
    }

    pub fn ask_again(&mut self, is_silent: bool) -> bool {
        let silent = self.silent + usize::from(is_silent);
        if self.asked == CORRECTIONS_MAX || silent > SILENCES_MAX {
            return false;
        }
        self.asked += 1;
        self.silent = silent;
        self.misread = 0;
        assert!(self.asked <= CORRECTIONS_MAX);
        assert!(self.silent <= self.asked);
        true
    }

    pub fn read_on(&mut self, is_useful: bool) -> bool {
        assert!(self.misread < MISREADS_MAX);
        self.misread = if is_useful { 0 } else { self.misread + 1 };
        self.misread < MISREADS_MAX
    }
}
