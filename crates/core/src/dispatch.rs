use crate::pace::Refusal;

pub const CONCURRENCY_RETRIES_MAX: u64 = 6;
pub const WAIT_SECS_MAX: u64 = 900;
const ALLOWANCE_RETRIES_MAX: u64 = 3;
const CAPACITY_RETRIES_MAX: u64 = 2;
const UNCHARGED_RETRIES_MAX: u64 = 2;
const RETRY_STEP_SECS: u64 = 2;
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
