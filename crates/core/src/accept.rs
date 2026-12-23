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
    Uncertain,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Merge {
    Confirmed,
    Refused,
}

const BRANCH_ATTEMPTS_MAX: u64 = 2;
const MAIN_ATTEMPTS_MAX: u64 = 4;
pub const TRIES_MAX: u32 = 5;
pub const TRAIN_MAX: usize = 4;
pub const UNSETTLED_MAX: usize = 2 * TRAIN_MAX;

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
        return tries > 0 && !held;
    }
    let repeated = |test| earlier.contains(test) && !flaky.contains(test);
    !held && failed.iter().any(repeated)
}

pub fn may_ride(lead_tries: u32, tries: u32, aboard: usize) -> bool {
    const { assert!(TRAIN_MAX > 1) };
    assert!((1..=TRAIN_MAX).contains(&aboard));
    assert!(lead_tries < TRIES_MAX && tries < TRIES_MAX);
    lead_tries == 0 && tries == 0 && aboard < TRAIN_MAX
}

pub fn may_merge(unsettled: usize, aboard: usize) -> bool {
    const { assert!(UNSETTLED_MAX > TRAIN_MAX) };
    assert!(unsettled <= UNSETTLED_MAX);
    assert!((1..=TRAIN_MAX).contains(&aboard));
    unsettled + aboard <= UNSETTLED_MAX
}

impl Phase {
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
                assert!(!matches!(self, Self::Merging(_) | Self::Monitoring(_)));
            }
            Monitor => {
                assert!(matches!(self, Self::Merging(_)));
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
            Uncertain => assert!(matches!(self, Self::Publishing(_) | Self::Merging(_))),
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
        if let Self::Merging(sha) = self {
            return if current == sha || ancestor {
                Monitor
            } else if current != base {
                Stale
            } else {
                Uncertain
            };
        }
        if current != base {
            return match self {
                Self::Preparing | Self::Checking(_) if gate == Gate::Failed => Wait,
                Self::Preparing | Self::Checking(_) => Rebase,
                _ => Stale,
            };
        }
        if let Self::Publishing(sha) = self {
            return if Some(sha.as_str()) == branch {
                Check
            } else {
                Uncertain
            };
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
