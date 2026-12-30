use crate::{Action, Candidate, Outcome, Severity, Step, pace::HOUR_MS, schedule::ordinary_turn};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    Missing,
    Running,
    Failed,
    Passed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Publishing(String),
    Checking(String),
    Merging(String),
    Monitoring(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Publish,
    Check,
    Merge,
    Monitor,
    Learn,
    Wait,
    Reject,
    Rebase,
    Stale,
    Retry,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Merge {
    Confirmed,
    Refused,
}

const ATTEMPTS_MAX: u64 = 4;
const LOOK_MS: u64 = 5_000;
const LINE_LOOK_MS: u64 = 30_000;
const PUSHED_MAX: usize = 3;
const START_MS_MAX: u64 = 600_000;
const CHECK_MS_MAX: u64 = START_MS_MAX;
pub const LEASE_MS: u64 = 2 * HOUR_MS;
pub const TRIES_MAX: u32 = 5;
pub const GROUP_MAX: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    InLine,
    Parked,
    InFlight,
    Merged(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    pub id: u64,
    pub place: Place,
    pub priority: Priority,
    pub is_taken: bool,
    pub is_apart: bool,
    pub sent_ms: u64,
    pub after_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority {
    pub harm: Reverse<Severity>,
    since_ms: u64,
}

impl Priority {
    pub fn new(harm: Severity, since_ms: u64, starts: u64, now_ms: u64) -> Self {
        let overdue = now_ms.saturating_sub(since_ms) >= HOUR_MS;
        let oldest = overdue && ordinary_turn(starts).is_some();
        let rank = if oldest {
            harm.max(Severity::High)
        } else {
            harm
        };
        assert!(rank >= harm);
        assert_eq!(rank == Severity::Critical, harm == Severity::Critical);
        Self {
            harm: Reverse(rank),
            since_ms,
        }
    }
}

pub fn turns(open: &[Open], now_ms: u64) -> impl Iterator<Item = &Open> {
    let merged_nr = |fix: &&Open| match fix.place {
        Place::Merged(nr) => Some(nr),
        _ => None,
    };
    const { assert!(PUSHED_MAX > 1) };
    assert!(open.is_sorted_by(|one, next| one.id < next.id));
    let is_away = |fix: &Open| fix.is_taken || fix.place == Place::InFlight;
    let is_checked = |fix: &Open| now_ms.saturating_sub(fix.sent_ms) > CHECK_MS_MAX;
    let is_pushed = |fix: &&Open| merged_nr(fix).is_none() && is_away(fix);
    let is_over = |fix: &&Open| fix.is_apart && is_checked(fix);
    let pushed = open.iter().filter(is_pushed).filter(|fix| !is_over(fix));
    let pushed = pushed.count();
    let ours = open.iter().filter(|fix| !fix.is_apart);
    let merged = ours.clone().filter(move |fix| merged_nr(fix).is_some());
    let ahead = ours.filter(move |fix| merged_nr(fix).is_none());
    let is_near = move |fix: &Open| fix.after_ms <= now_ms.saturating_add(LOOK_MS);
    let is_flying =
        move |fix: &Open| fix.place == Place::InFlight && is_near(fix) && !is_checked(fix);
    let has_room = !ahead.clone().any(|fix| fix.is_taken || is_flying(fix));
    let has_room = has_room && pushed < PUSHED_MAX;
    let ahead = ahead.filter(move |fix| has_room || is_away(fix) || fix.place == Place::Parked);
    merged.max_by_key(merged_nr).into_iter().chain(ahead)
}

pub fn due(open: &[Open], now_ms: u64) -> Option<u64> {
    let is_due = |fix: &&Open| !fix.is_taken && fix.after_ms <= now_ms;
    let far = |fix: &Open| match fix.place {
        Place::Merged(_) => 0,
        Place::InFlight | Place::Parked => 1,
        Place::InLine => 2,
    };
    let order = |fix: &&Open| (far(fix), fix.priority, fix.id);
    let due = turns(open, now_ms).filter(is_due).min_by_key(order)?;
    assert!(due.id > 0);
    assert!(due.after_ms <= now_ms);
    Some(due.id)
}

pub fn rest_ms(done: Option<(Next, Gate)>) -> u64 {
    const { assert!(0 < LOOK_MS && LOOK_MS < LINE_LOOK_MS) };
    match done {
        Some((Next::Rebase, _)) => 0,
        None | Some((Next::Wait, Gate::Failed | Gate::Passed)) => LINE_LOOK_MS,
        _ => LOOK_MS,
    }
}

pub fn is_lost(gate: Gate, sent_ms: u64, now_ms: u64) -> bool {
    const { assert!(START_MS_MAX > LINE_LOOK_MS) };
    assert!(now_ms > 0);
    gate == Gate::Missing && now_ms.saturating_sub(sent_ms) > START_MS_MAX
}

pub fn waiting_on_main(since_ms: u64, now_ms: u64) -> Next {
    const { assert!(LEASE_MS > START_MS_MAX) };
    assert!(now_ms > 0);
    if now_ms.saturating_sub(since_ms) >= LEASE_MS {
        Next::Stale
    } else {
        Next::Wait
    }
}

pub fn recheck(
    fix: Candidate,
    last: Option<(Action, Option<bool>)>,
    moved: (bool, bool),
    failed_guard: bool,
    repeated: bool,
) -> Step {
    if failed_guard {
        assert!(matches!(last, Some((Action::Verify, _))));
        return Step::Stop(Outcome::Rejected);
    }
    match last {
        Some((_, None)) if repeated => Step::Stop(Outcome::Stale),
        Some((Action::Verify, None)) => Step::Verify(fix),
        Some((action, None)) => {
            assert_eq!(action, Action::Prove);
            Step::Prove(fix.proof.claim)
        }
        Some((action, Some(good))) => Step::after_recheck(fix, Some((action, good)), moved),
        None => Step::after_recheck(fix, None, moved),
    }
}

pub fn may_rerun(attempts: u64) -> bool {
    const { assert!(ATTEMPTS_MAX > 1) };
    assert!(attempts > 0);
    attempts < ATTEMPTS_MAX
}

pub fn is_refused(failed: &[String], earlier: &[String], flaky: &[String], tries: u32) -> bool {
    assert!(tries < TRIES_MAX);
    assert!(tries > 0 || earlier.is_empty());
    if tries + 1 == TRIES_MAX {
        return true;
    }
    if failed.is_empty() {
        return tries > 1;
    }
    let repeated = |test| earlier.contains(test) && !flaky.contains(test);
    failed.iter().any(repeated)
}

impl Phase {
    pub fn place(&self, merged_nr: Option<u32>) -> Place {
        assert_eq!(matches!(self, Self::Monitoring(_)), merged_nr.is_some());
        match self {
            Self::Preparing => Place::InLine,
            _ => merged_nr.map_or(Place::InFlight, Place::Merged),
        }
    }

    pub fn sha(&self) -> Option<&str> {
        match self {
            Self::Preparing => None,
            Self::Publishing(s) | Self::Checking(s) | Self::Merging(s) | Self::Monitoring(s) => {
                Some(s)
            }
        }
    }

    pub fn decide(
        &self,
        base: &str,
        current: &str,
        branch: Option<&str>,
        gate: Gate,
        ancestor: bool,
    ) -> Next {
        let next = self.transition(base, current, branch, gate, ancestor);
        use Next::*;
        match next {
            Publish | Merge => {
                assert_eq!(current, base);
                if next == Merge {
                    assert_eq!(gate, Gate::Passed);
                    assert!(matches!(self, Self::Checking(_)));
                    assert_eq!(self.sha(), branch);
                } else {
                    assert!(self.sha().is_none());
                }
            }
            Check => {
                assert_eq!(self.sha(), branch);
                assert!(matches!(self, Self::Publishing(_)));
            }
            Rebase => {
                assert_ne!(base, current);
                assert!(!matches!(self, Self::Merging(_) | Self::Monitoring(_)));
            }
            Monitor => {
                assert!(!matches!(self, Self::Preparing | Self::Monitoring(_)));
                assert!(ancestor || self.sha() == Some(current));
            }
            Learn => {
                assert!(matches!(self, Self::Monitoring(_)));
                assert!(!matches!(gate, Gate::Missing | Gate::Running));
            }
            Reject => {
                assert_eq!(gate, Gate::Failed);
                assert!(matches!(self, Self::Checking(_)));
            }
            Retry => assert!(matches!(self, Self::Publishing(_) | Self::Merging(_))),
            Wait | Stale => {}
        }
        next
    }

    fn transition(
        &self,
        base: &str,
        current: &str,
        branch: Option<&str>,
        gate: Gate,
        ancestor: bool,
    ) -> Next {
        use Next::*;
        if let Self::Monitoring(sha) = self {
            return match gate {
                Gate::Passed => Learn,
                _ if current != sha && !ancestor => Stale,
                Gate::Failed => Learn,
                _ => Wait,
            };
        }
        if let Self::Publishing(sha) | Self::Merging(sha) | Self::Checking(sha) = self
            && (current == sha || ancestor)
        {
            return Monitor;
        }
        if let Self::Publishing(sha) | Self::Merging(sha) = self {
            return match self {
                Self::Merging(_) => Retry,
                _ if Some(sha.as_str()) == branch => Check,
                _ if current != base => Rebase,
                _ => Retry,
            };
        }
        if current != base {
            return Rebase;
        }
        if let Self::Checking(sha) = self
            && Some(sha.as_str()) != branch
        {
            return Stale;
        }
        match gate {
            _ if matches!(self, Self::Preparing) => Publish,
            Gate::Failed => Reject,
            Gate::Passed => Merge,
            _ => Wait,
        }
    }
}
