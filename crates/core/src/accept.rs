use serde::{Deserialize, Serialize};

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

const BRANCH_ATTEMPTS_MAX: u64 = 2;
const MAIN_ATTEMPTS_MAX: u64 = 4;
const LOOK_MS: u64 = 5_000;
const LINE_LOOK_MS: u64 = 30_000;
pub const LEASE_MS: u64 = 2 * 3_600_000;
pub const TRIES_MAX: u32 = 5;
pub const UNSETTLED_MAX: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    InLine,
    InFlight,
    Merged(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    pub id: u64,
    pub place: Place,
    pub is_taken: bool,
    pub after_ms: u64,
}

pub fn turns(open: &[Open], now_ms: u64) -> impl Iterator<Item = &Open> {
    let merged_nr = |fix: &&Open| match fix.place {
        Place::Merged(nr) => Some(nr),
        _ => None,
    };
    let merged = open.iter().filter(move |fix| merged_nr(fix).is_some());
    assert!(merged.clone().count() <= UNSETTLED_MAX);
    assert!(open.is_sorted_by(|one, next| one.id < next.id));
    let ahead = open.iter().filter(move |fix| merged_nr(fix).is_none());
    let is_near = move |fix: &Open| fix.after_ms <= now_ms.saturating_add(LOOK_MS);
    let is_flying = move |fix: &Open| fix.place == Place::InFlight && is_near(fix);
    let flights = ahead.clone().filter(|fix| fix.is_taken || is_flying(fix));
    let flight = flights.max_by_key(|fix| fix.is_taken);
    let ahead = ahead.filter(move |fix| flight.is_none_or(|flight| flight.id == fix.id));
    merged.max_by_key(merged_nr).into_iter().chain(ahead)
}

pub fn due(open: &[Open], now_ms: u64) -> Option<u64> {
    let is_due = |fix: &&Open| !fix.is_taken && fix.after_ms <= now_ms;
    let due = turns(open, now_ms).find(is_due)?;
    assert!(due.id > 0);
    assert!(due.after_ms <= now_ms);
    Some(due.id)
}

pub fn is_held(is_red: bool, merged: usize) -> bool {
    assert!(merged <= UNSETTLED_MAX);
    is_red || merged == UNSETTLED_MAX
}

pub fn rest_ms(done: Option<Next>, place: Place) -> u64 {
    const { assert!(0 < LOOK_MS && LOOK_MS < LINE_LOOK_MS) };
    match (done, place) {
        (Some(Next::Rebase), Place::InLine) => 0,
        (None, _) | (Some(Next::Wait), Place::InLine) => LINE_LOOK_MS,
        _ => LOOK_MS,
    }
}

pub fn may_rerun(attempts: u64, is_main: bool) -> bool {
    const { assert!(BRANCH_ATTEMPTS_MAX < MAIN_ATTEMPTS_MAX) };
    assert!(attempts > 0);
    let limit = if is_main {
        MAIN_ATTEMPTS_MAX
    } else {
        BRANCH_ATTEMPTS_MAX
    };
    attempts < limit
}

pub fn may_rerun_main(gate: Gate, landing: usize, is_merged: bool) -> bool {
    assert!(landing <= UNSETTLED_MAX);
    assert!(!is_merged || landing > 0);
    gate == Gate::Failed && (is_merged || landing == 0)
}

pub fn is_refused(
    failed: &[String],
    earlier: &[String],
    flaky: &[String],
    tries: u32,
    held: bool,
) -> bool {
    assert!(tries < TRIES_MAX);
    assert!(tries > 0 || earlier.is_empty());
    if tries + 1 == TRIES_MAX {
        return true;
    }
    if failed.is_empty() {
        return tries > 1 && !held;
    }
    let repeated = |test| earlier.contains(test) && !flaky.contains(test);
    !held && failed.iter().any(repeated)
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
                assert_ne!(gate, Gate::Failed);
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
                assert_ne!(gate, Gate::Failed);
                assert!(matches!(self, Self::Preparing | Self::Checking(_)));
            }
            Monitor => {
                assert!(matches!(self, Self::Merging(_) | Self::Checking(_)));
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
        if let Self::Monitoring(_) = self {
            return match gate {
                Gate::Passed | Gate::Failed => Learn,
                _ => Wait,
            };
        }
        if let Self::Merging(sha) | Self::Checking(sha) = self
            && (current == sha || ancestor)
        {
            return Monitor;
        }
        if let Self::Publishing(sha) | Self::Merging(sha) = self {
            let arrived = matches!(self, Self::Publishing(_)) && Some(sha.as_str()) == branch;
            return if arrived { Check } else { Retry };
        }
        if current != base {
            return if gate == Gate::Failed { Wait } else { Rebase };
        }
        if let Self::Checking(sha) = self
            && Some(sha.as_str()) != branch
        {
            return Stale;
        }
        match gate {
            Gate::Failed if matches!(self, Self::Checking(_)) => Reject,
            Gate::Failed => Wait,
            _ if matches!(self, Self::Preparing) => Publish,
            Gate::Passed => Merge,
            _ => Wait,
        }
    }
}
