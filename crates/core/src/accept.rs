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
const SUCCESSORS_MAX: usize = 1;
const CHECK_MS_MAX: u64 = 600_000;
pub const LEASE_MS: u64 = 2 * HOUR_MS;
pub const TRIES_MAX: u32 = 5;
pub const GROUP_MAX: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    InLine,
    Parked,
    InFlight,
    Checking,
    Successor,
    Following(u64),
    Merged(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    pub id: u64,
    pub place: Place,
    pub priority: Priority,
    pub is_taken: bool,
    pub is_apart: bool,
    pub sent_ms: Option<u64>,
    pub after_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority {
    pub harm: Reverse<Severity>,
    since_ms: u64,
}

impl Open {
    fn in_flight(&self, now_ms: u64) -> bool {
        assert!(self.id > 0);
        matches!(
            self.place,
            Place::InFlight | Place::Checking | Place::Successor | Place::Following(_)
        ) && self.sent_ms.is_none_or(|sent| !overdue(sent, now_ms))
    }
}

impl Priority {
    pub fn new(harm: Severity, since_ms: u64, starts: u64, now_ms: u64) -> Self {
        Self::on_turn(harm, since_ms, ordinary_turn(starts).map(|_| now_ms))
    }

    pub fn overdue(since_ms: u64, now_ms: u64) -> bool {
        now_ms.saturating_sub(since_ms) >= HOUR_MS
    }

    pub fn on_turn(harm: Severity, since_ms: u64, ordinary_ms: Option<u64>) -> Self {
        let oldest = ordinary_ms.is_some_and(|now| Self::overdue(since_ms, now));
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

pub fn position(open: &[Open], now_ms: u64, priority: Priority) -> (Option<u64>, Option<u64>) {
    const { assert!(SUCCESSORS_MAX > 0) };
    const { assert!(SUCCESSORS_MAX < PUSHED_MAX) };
    let active = |fix: &&Open| {
        fix.in_flight(now_ms) && !fix.is_apart && fix.after_ms <= now_ms.saturating_add(LOOK_MS)
    };
    let flying = open.iter().filter(active);
    let first = flying
        .clone()
        .find(|fix| matches!(fix.place, Place::Checking | Place::Successor));
    let Some(mut head) = first else {
        return (None, None);
    };
    let yields = |fix: &Open| {
        priority.harm.0 == Severity::Critical && fix.priority.harm.0 != Severity::Critical
    };
    if head.place == Place::Successor && yields(head) {
        return (None, Some(head.id));
    }
    for _ in 0..SUCCESSORS_MAX {
        let next = flying
            .clone()
            .find(|fix| fix.place == Place::Following(head.id));
        let Some(next) = next else { break };
        assert_ne!(head.id, next.id);
        if yields(next) {
            return (Some(head.id), Some(next.id));
        }
        head = next;
    }
    (Some(head.id), None)
}

pub fn turns(open: &[Open], now_ms: u64) -> impl Iterator<Item = &Open> {
    let merged_nr = |fix: &&Open| match fix.place {
        Place::Merged(nr) => Some(nr),
        _ => None,
    };
    const { assert!(PUSHED_MAX > 1) };
    assert!(open.is_sorted_by(|one, next| one.id < next.id));
    let pushed = open.iter().filter(|fix| fix.in_flight(now_ms)).count();
    let ours = open.iter().filter(|fix| !fix.is_apart);
    let merged = ours.clone().filter(move |fix| merged_nr(fix).is_some());
    let ahead = ours.filter(move |fix| merged_nr(fix).is_none());
    let is_near = |fix: &Open| fix.after_ms <= now_ms.saturating_add(LOOK_MS);
    let busy = ahead.clone().any(|fix| fix.is_taken);
    let near = ahead
        .clone()
        .filter(|fix| fix.in_flight(now_ms) && is_near(fix));
    let followers = ahead
        .clone()
        .filter(|fix| matches!(fix.place, Place::Following(_)) && fix.in_flight(now_ms));
    let room = followers.clone().count() < SUCCESSORS_MAX;
    let displace = followers
        .clone()
        .all(|fix| fix.priority.harm.0 != Severity::Critical);
    let blocked = near.clone().any(|fix| fix.place == Place::InFlight);
    let heads = near
        .filter(|fix| matches!(fix.place, Place::Checking | Place::Successor))
        .count();
    assert!(heads <= pushed);
    let has_room = !busy && !blocked && heads <= 1 && pushed < PUSHED_MAX;
    let ahead = ahead.filter(move |fix| match fix.place {
        Place::Following(id) => open
            .binary_search_by_key(&id, |one| one.id)
            .is_ok_and(|at| !open[at].in_flight(now_ms)),
        Place::InLine if !fix.is_taken => {
            has_room && (room || displace && fix.priority.harm.0 == Severity::Critical)
        }
        _ => true,
    });
    merged.max_by_key(merged_nr).into_iter().chain(ahead)
}

pub fn due(open: &[Open], now_ms: u64) -> Option<u64> {
    let is_due = |fix: &&Open| !fix.is_taken && fix.after_ms <= now_ms;
    let order = |fix: &&Open| {
        let Priority { harm, since_ms } = fix.priority;
        let pending = !matches!(fix.place, Place::Merged(_));
        let fresh = fix.place == Place::InLine;
        let critical = fresh && harm.0 == Severity::Critical;
        let checking =
            matches!(fix.place, Place::Checking | Place::Successor) && fix.in_flight(now_ms);
        (
            pending, !critical, !checking, harm, !fresh, since_ms, fix.id,
        )
    };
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

pub fn overdue(sent_ms: u64, now_ms: u64) -> bool {
    const { assert!(CHECK_MS_MAX > LINE_LOOK_MS) };
    now_ms.saturating_sub(sent_ms) > CHECK_MS_MAX
}

pub fn withdraw(since_ms: u64, now_ms: u64) -> bool {
    const { assert!(LEASE_MS > CHECK_MS_MAX) };
    assert!(now_ms > 0);
    now_ms.saturating_sub(since_ms) >= LEASE_MS
}

pub fn recheck(
    fix: Candidate,
    last: Option<(Action, Option<bool>)>,
    moved: bool,
    failed_guard: bool,
    repeated: bool,
) -> Option<Step> {
    if failed_guard {
        assert!(matches!(last, Some((Action::Verify, _))));
        return Some(Step::Stop(Outcome::Rejected));
    }
    let step = match last {
        Some((_, None)) if repeated => return None,
        Some((Action::Verify, None)) => Step::Verify(fix),
        Some((action, None)) => {
            assert_eq!(action, Action::Prove);
            Step::Prove(fix.proof.claim)
        }
        Some((action, Some(good))) => Step::after_recheck(fix, Some((action, good)), moved),
        None => Step::after_recheck(fix, None, moved),
    };
    Some(step)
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
                Gate::Running => Wait,
                _ if current != sha && !ancestor => Stale,
                Gate::Failed => Learn,
                Gate::Missing => Wait,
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
