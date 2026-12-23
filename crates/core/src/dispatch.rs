use crate::pace::Refusal;

pub const CONCURRENCY_RETRIES_MAX: u64 = 6;
pub const WAIT_SECS_MAX: u64 = 900;
const ALLOWANCE_RETRIES_MAX: u64 = 3;
const CAPACITY_RETRIES_MAX: u64 = 2;
const UNCHARGED_RETRIES_MAX: u64 = 2;
const RETRY_STEP_SECS: u64 = 2;
pub const PATIENCE_MS: u64 = 45_000;
const READ_BYTES_PER_MS: usize = 10;
const FLOW_BYTES: usize = 2_250;
pub const ATTEMPTS_MAX: u64 = 1
    + CONCURRENCY_RETRIES_MAX
    + ALLOWANCE_RETRIES_MAX
    + CAPACITY_RETRIES_MAX
    + UNCHARGED_RETRIES_MAX
    + 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Unknown,
    Uncharged,
    Capacity,
    RateLimited(Refusal, u64),
    UnsupportedHistory,
    Rejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Hold,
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
        let is_first = bytes > 0 && self.first_ms.is_none();
        if is_first || bytes - self.bytes >= FLOW_BYTES {
            self.first_ms = self.first_ms.or(Some(now_ms));
            self.until_ms = now_ms + PATIENCE_MS;
            self.bytes = bytes;
        }
        assert_eq!(self.first_ms.is_some(), self.bytes > 0);
        now_ms >= self.until_ms
    }
}

#[derive(Default)]
pub struct Attempts {
    concurrency: u64,
    allowance: u64,
    capacity: u64,
    uncharged: u64,
    stripped: bool,
    terminal: Option<Decision>,
}

impl Attempts {
    pub fn decide(&mut self, fault: Fault) -> Decision {
        if let Some(decision) = self.terminal {
            assert!(matches!(decision, Decision::Stop | Decision::Hold));
            return decision;
        }
        let decision = match fault {
            Fault::Unknown => Decision::Hold,
            Fault::Rejected => Decision::Stop,
            Fault::UnsupportedHistory if !self.stripped => {
                self.stripped = true;
                Decision::RemoveHistory
            }
            Fault::UnsupportedHistory => Decision::Stop,
            Fault::RateLimited(kind, seconds) => self.limited(kind, seconds),
            Fault::Capacity => delayed(&mut self.capacity, CAPACITY_RETRIES_MAX),
            Fault::Uncharged => delayed(&mut self.uncharged, UNCHARGED_RETRIES_MAX),
        };
        match decision {
            Decision::Hold | Decision::Stop => self.terminal = Some(decision),
            Decision::RetryAfter(seconds) => assert!((1..=WAIT_SECS_MAX).contains(&seconds)),
            Decision::RemoveHistory => assert!(self.stripped),
        }
        assert_eq!(decision == Decision::Hold, fault == Fault::Unknown);
        decision
    }

    fn limited(&mut self, kind: Refusal, seconds: u64) -> Decision {
        if seconds > WAIT_SECS_MAX {
            return Decision::Stop;
        }
        let (counter, limit) = match kind {
            Refusal::Concurrency => (&mut self.concurrency, CONCURRENCY_RETRIES_MAX),
            _ => (&mut self.allowance, ALLOWANCE_RETRIES_MAX),
        };
        assert!(*counter <= limit);
        if *counter == limit {
            return Decision::Stop;
        }
        let delay = (seconds.max(1) + *counter).min(WAIT_SECS_MAX);
        assert!(delay >= seconds);
        *counter += 1;
        Decision::RetryAfter(delay)
    }
}

fn delayed(counter: &mut u64, limit: u64) -> Decision {
    assert!(*counter <= limit);
    if *counter == limit {
        return Decision::Stop;
    }
    *counter += 1;
    let delay = RETRY_STEP_SECS * *counter;
    assert!(delay <= WAIT_SECS_MAX);
    Decision::RetryAfter(delay)
}
