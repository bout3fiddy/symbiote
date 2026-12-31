use crate::{Action, Candidate, Outcome, Severity, Step, pace::HOUR_MS, schedule::ordinary_turn};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, PartialEq, Eq)]
pub struct Refusal {
    pub tests: Vec<String>,
    pub text: String,
}

#[derive(Default)]
pub struct Checks {
    pub previous_failures: BTreeMap<String, String>,
    pub passed: BTreeSet<String>,
    pub failed: BTreeMap<String, Refusal>,
    pub unsettled: BTreeSet<String>,
}

impl Checks {
    pub fn regressions<'a>(&'a self, before: &Self) -> Vec<(&'a String, &'a Refusal)> {
        let new = |&(name, failure): &(&String, &Refusal)| before.regressed(name, failure);
        let found = self.failed.iter().filter(new).collect::<Vec<_>>();
        assert!(found.len() <= self.failed.len());
        assert!(found.iter().all(|(name, _)| !name.is_empty()));
        found
    }

    pub fn regressed(&self, name: &str, failure: &Refusal) -> bool {
        assert!(!name.trim().is_empty());
        if let Some(old) = self.failed.get(name) {
            assert!(!self.passed.contains(name));
            return !old.tests.is_empty() && failure.tests.iter().any(|t| !old.tests.contains(t));
        }
        let scoped = workflow(name).is_some();
        self.passed.contains(name) && (scoped || *failure != Refusal::default())
    }

    pub fn lacks(&self, name: &str) -> bool {
        let Some(scope) = workflow(name) else {
            return false;
        };
        if self.passed.contains(name)
            || self.failed.contains_key(name)
            || self.unsettled.contains(name)
        {
            return false;
        }
        let mut verdicts = self.passed.iter().chain(self.failed.keys());
        let Some(other) = verdicts.find(|key| workflow(key) == Some(scope)) else {
            return false;
        };
        assert_ne!(other, name);
        assert_ne!(self.passed.contains(other), self.failed.contains_key(other));
        true
    }
}

fn workflow(name: &str) -> Option<&str> {
    let (workflow, job) = name.split_once(" / ")?;
    if workflow.parse::<u64>().is_ok_and(|id| id > 0) && !job.trim().is_empty() {
        assert!(workflow.len() < name.len());
        assert!(!workflow.contains('/'));
        return Some(workflow);
    }
    None
}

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
const POLL_MS: u64 = 5_000;
const BACKOFF_MS: u64 = 30_000;
pub const CHECK_MS_MAX: u64 = 600_000;
pub const LEASE_MS: u64 = 2 * HOUR_MS;
pub const TRIES_MAX: u32 = 5;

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
    pub retry: bool,
    pub isolated_since_ms: Option<u64>,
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

pub fn position(open: &[Open], now_ms: u64) -> Option<u64> {
    assert!(open.len() <= crate::line::OPEN_MAX as usize);
    let active = |fix: &&Open| {
        fix.in_flight(now_ms) && !fix.is_apart && fix.after_ms <= now_ms.saturating_add(POLL_MS)
    };
    let flying = open.iter().filter(active);
    let mut head = flying
        .clone()
        .find(|fix| matches!(fix.place, Place::Checking | Place::Successor))?;
    for _ in 0..open.len() {
        let next = flying
            .clone()
            .find(|fix| fix.place == Place::Following(head.id));
        let Some(next) = next else { break };
        assert_ne!(head.id, next.id);
        head = next;
    }
    Some(head.id)
}

pub fn turns(open: &[Open], now_ms: u64) -> impl Iterator<Item = &Open> {
    let merged_nr = |fix: &&Open| match fix.place {
        Place::Merged(nr) => Some(nr),
        _ => None,
    };
    assert!(open.is_sorted_by(|one, next| one.id < next.id));
    let ours = open.iter().filter(|fix| !fix.is_apart);
    let merged = ours.clone().filter(move |fix| merged_nr(fix).is_some());
    let ahead = ours.filter(move |fix| merged_nr(fix).is_none());
    let is_near = |fix: &Open| fix.after_ms <= now_ms.saturating_add(POLL_MS);
    let busy = ahead.clone().any(|fix| fix.is_taken);
    let near = ahead
        .clone()
        .filter(|fix| fix.in_flight(now_ms) && is_near(fix));
    let blocked = near.clone().any(|fix| fix.place == Place::InFlight);
    let heads = near
        .filter(|fix| matches!(fix.place, Place::Checking | Place::Successor))
        .count();
    assert!(heads <= open.len());
    let ahead = ahead.filter(move |fix| match fix.place {
        Place::Following(id) => open
            .binary_search_by_key(&id, |one| one.id)
            .is_ok_and(|at| !open[at].in_flight(now_ms)),
        Place::InLine if !fix.is_taken => {
            !busy && (fix.priority.harm.0 == Severity::Critical || !blocked && heads <= 1)
        }
        _ => true,
    });
    merged.max_by_key(merged_nr).into_iter().chain(ahead)
}

pub fn due(open: &[Open], now_ms: u64) -> Option<u64> {
    due_in_order(open, now_ms).first().map(|fix| fix.id)
}

pub fn due_in_order(open: &[Open], now_ms: u64) -> Vec<&Open> {
    let is_due = |fix: &&Open| !fix.is_taken && fix.after_ms <= now_ms;
    let mut due: Vec<_> = turns(open, now_ms).filter(is_due).collect();
    let reconciling = due.iter().any(|fix| fix.in_flight(now_ms));
    let order = |fix: &&Open| {
        let isolated = fix.isolated_since_ms.filter(|&since| {
            !reconciling && fix.place == Place::InLine && Priority::overdue(since, now_ms)
        });
        let priority = isolated.map_or(fix.priority, |since| {
            Priority::on_turn(fix.priority.harm.0, since, Some(now_ms))
        });
        let Priority { harm, since_ms } = priority;
        let retry = fix.retry && isolated.is_none();
        let pending = !matches!(fix.place, Place::Merged(_));
        let fresh = fix.place == Place::InLine;
        let critical = harm.0 == Severity::Critical;
        let checking =
            matches!(fix.place, Place::Checking | Place::Successor) && fix.in_flight(now_ms);
        let leading = checking && fix.place == Place::Checking;
        (
            pending, retry, !leading, !critical, !checking, harm, !fresh, since_ms, fix.id,
        )
    };
    due.sort_unstable_by_key(order);
    assert!(due.iter().all(|fix| fix.id > 0));
    assert!(due.iter().all(|fix| !fix.is_taken));
    assert!(due.iter().all(|fix| fix.after_ms <= now_ms));
    due
}

pub fn rest_ms(done: Option<(Next, Gate)>) -> u64 {
    const { assert!(0 < POLL_MS && POLL_MS < BACKOFF_MS) };
    match done {
        Some((Next::Rebase, _)) => 0,
        None | Some((Next::Wait, Gate::Failed | Gate::Passed)) => BACKOFF_MS,
        _ => POLL_MS,
    }
}

pub fn overdue(sent_ms: u64, now_ms: u64) -> bool {
    const { assert!(CHECK_MS_MAX > BACKOFF_MS) };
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
    needs_review: bool,
    failed_guard: bool,
    repeated: bool,
) -> Option<Step> {
    if failed_guard {
        assert!(matches!(last, Some((Action::Verify, _))));
        return Some(Step::Stop(Outcome::Rejected));
    }
    let step = match last {
        Some((Action::Verify, Some(true))) if needs_review => Step::Review(fix),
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

pub fn partition(count: usize, tests: &[usize], files: &[usize]) -> Vec<usize> {
    let named = if tests.is_empty() { files } else { tests };
    assert!((2..=crate::line::OPEN_MAX as usize).contains(&count));
    assert!(named.iter().all(|nr| *nr < count));
    let apart = match named {
        [0] => (1..count).collect(),
        [one] => vec![*one],
        _ => (1..=count / 2).collect(),
    };
    assert!((1..count).contains(&apart.len()));
    assert!(!apart.contains(&0));
    apart
}

pub fn may_rerun(attempts: u64) -> bool {
    const { assert!(ATTEMPTS_MAX > 1) };
    assert!(attempts > 0);
    attempts < ATTEMPTS_MAX
}

pub fn is_refused(
    failed: &[String],
    earlier: &[String],
    flaky: &[String],
    tries: u32,
    regression: bool,
) -> bool {
    assert!(tries < TRIES_MAX);
    assert!(tries > 0 || earlier.is_empty());
    if tries + 1 == TRIES_MAX {
        return true;
    }
    if failed.is_empty() {
        return regression || tries > 1;
    }
    failed
        .iter()
        .any(|test| (regression || earlier.contains(test)) && !flaky.contains(test))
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
        use Next::*;
        let sha = self.sha();
        let reached = sha.is_some() && (sha == Some(current) || ancestor);
        let next = match self {
            Self::Monitoring(_) => match gate {
                Gate::Passed => Learn,
                Gate::Running => Wait,
                _ if !reached => Stale,
                Gate::Failed => Learn,
                Gate::Missing => Wait,
            },
            _ if reached => Monitor,
            Self::Merging(_) => Retry,
            Self::Publishing(_) if sha == branch => Check,
            _ if current != base => Rebase,
            Self::Publishing(_) => Retry,
            Self::Preparing => Publish,
            Self::Checking(_) if sha != branch => Stale,
            Self::Checking(_) => match gate {
                Gate::Failed => Reject,
                Gate::Passed => Merge,
                _ => Wait,
            },
        };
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
}

impl Refusal {
    pub fn mentions(&self, name: &str) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let has = |line: &str| {
            line.match_indices(name).any(|(at, _)| {
                let left = line[..at].chars().next_back();
                let right = line[at + name.len()..].chars().next();
                !left.is_some_and(word) && !right.is_some_and(word)
            })
        };
        !name.is_empty() && (has(&self.text) || self.tests.iter().any(|test| has(test)))
    }
}
impl Refusal {
    pub fn partition(&self, whole: &Candidate, mut named: Vec<usize>) -> Vec<(usize, String)> {
        let edit = &whole.edit;
        let count = whole.proof.rest.len() + 1;
        assert!(count > 1);
        assert!(named.iter().all(|nr| *nr < count));
        let mut paths = vec![];
        for (nr, part) in edit.parts.iter().enumerate() {
            if part.test.as_deref().is_some_and(|test| self.mentions(test)) {
                named.push(nr);
            } else if part
                .pieces
                .iter()
                .filter_map(|&at| edit.edits.get(at))
                .any(|e| self.mentions(&e.path))
            {
                paths.push(nr);
            }
        }
        let apart = partition(count, &named, &paths);
        apart.into_iter().map(|nr| (nr, String::new())).collect()
    }
}
