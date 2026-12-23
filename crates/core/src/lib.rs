pub mod accept;
pub mod advisory;
pub mod device;
pub mod dispatch;
mod learning;
pub mod pace;
mod policy;
pub mod schedule;
pub use learning::*;
pub use policy::*;

use serde::{Deserialize, Serialize};

pub const REPLAYS: usize = 3;
const _: () = assert!(REPLAYS >= 2);

pub fn model_family(model: &str) -> &str {
    let tail = model.rsplit('/').next().unwrap_or(model);
    let base = tail.split(['-', '_']).next().unwrap_or(tail);
    let trimmed = base.trim_end_matches(|c: char| c.is_ascii_digit());
    let family = if trimmed.is_empty() { base } else { trimmed };
    assert!(tail.starts_with(family));
    assert_eq!(family.is_empty(), base.is_empty());
    family
}

pub fn is_strictly_additive(before: &str, after: &str) -> bool {
    let before_lines: Vec<&str> = before.lines().filter(|l| !l.trim().is_empty()).collect();
    let after_lines: Vec<&str> = after.lines().filter(|l| !l.trim().is_empty()).collect();
    if after_lines.len() <= before_lines.len() {
        return false;
    }
    let mut cursor = 0usize;
    for line in &before_lines {
        let Some(pos) = after_lines[cursor..].iter().position(|l| l == line) else {
            return false;
        };
        let matched = cursor + pos;
        assert_eq!(after_lines[matched], *line);
        assert!(cursor <= matched);
        cursor = matched + 1;
    }
    true
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    Bug,
    Security,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub title: String,
    pub probe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FindingKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariant: Option<String>,
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companions: Vec<CompanionEdit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<CompanionEdit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileEdit>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompanionEdit {
    pub slot: usize,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileEdit {
    pub catalog_slot: usize,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proof {
    pub claim: Claim,
    pub failure: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub judge_reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Candidate {
    pub proof: Proof,
    pub edit: Edit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Baseline,
    Hunt,
    Prove(Claim),
    Judge(Proof),
    Repair(Proof),
    Verify(Candidate),
    Review(Candidate),
    Publish(Candidate),
    Stop(Outcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    BaselineFailed,
    NoFinding,
    Duplicate,
    Unproven,
    Refuted,
    NoRepair,
    Regression,
    Rejected,
    Stale,
    Ready,
    Landed,
    Declined,
    Interrupted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Observation {
    Pass,
    Assertion(String),
    Other,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Baseline(bool),
    Recurrence(Claim),
    Hunt(Option<Claim>),
    KnownFinding,
    Prove([Observation; REPLAYS]),
    Judge(bool),
    JudgeDuplicate,
    InvalidProbe,
    Repair(Option<Edit>),
    Verify {
        checks: bool,
        probes: [Observation; REPLAYS],
    },
    Review(bool),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Plan,
    Discover,
    Baseline,
    Hunt,
    Prove,
    Judge,
    Repair,
    Verify,
    Review,
    Publish,
    Consult,
    Land,
}

#[derive(Debug, PartialEq, Eq)]
pub struct WrongPhase;

pub fn reproduced(probes: &[Observation; REPLAYS]) -> Option<&str> {
    let Observation::Assertion(failure) = &probes[0] else {
        return None;
    };
    if failure.is_empty() || probes.iter().any(|probe| probe != &probes[0]) {
        return None;
    }
    Some(failure)
}

fn verified(checks: bool, probes: &[Observation; REPLAYS]) -> bool {
    checks && probes.iter().all(|probe| *probe == Observation::Pass)
}

impl Reply {
    pub fn repair_failed(&self) -> bool {
        match self {
            Self::Repair(None) | Self::Review(false) => true,
            Self::Verify { checks, probes } => !verified(*checks, probes),
            _ => false,
        }
    }
}

impl Step {
    pub fn start(claim: Option<Claim>, has_guards: bool) -> Self {
        match claim {
            Some(claim) => Self::Prove(claim),
            None if has_guards => Self::Baseline,
            None => Self::Hunt,
        }
    }

    pub fn action(&self) -> Option<Action> {
        Some(match self {
            Self::Baseline => Action::Baseline,
            Self::Hunt => Action::Hunt,
            Self::Prove(_) => Action::Prove,
            Self::Judge(_) => Action::Judge,
            Self::Repair(_) => Action::Repair,
            Self::Verify(_) => Action::Verify,
            Self::Review(_) => Action::Review,
            Self::Publish(_) => Action::Publish,
            Self::Stop(_) => return None,
        })
    }

    pub fn advance(self, reply: Reply) -> Result<Self, WrongPhase> {
        use Outcome::*;
        use Step::*;
        let previous = self.action();
        let next = match (self, reply) {
            (Baseline, Reply::Baseline(true)) => Hunt,
            (Baseline, Reply::Recurrence(claim)) => Prove(claim),
            (Baseline, Reply::Baseline(false)) => Stop(BaselineFailed),
            (Hunt, Reply::Hunt(Some(claim))) => Prove(claim),
            (Hunt, Reply::Hunt(None)) => Stop(NoFinding),
            (Hunt, Reply::KnownFinding) => Stop(Duplicate),
            (Prove(claim), Reply::Prove(probes)) => match reproduced(&probes) {
                Some(failure) => Judge(Proof {
                    claim,
                    failure: failure.to_owned(),
                    judge_reasons: vec![],
                }),
                None => Stop(Unproven),
            },
            (Judge(proof), Reply::Judge(true)) => Repair(proof),
            (Judge(_) | Review(_), Reply::Judge(false)) => Stop(Refuted),
            (Judge(_), Reply::JudgeDuplicate) => Stop(Duplicate),
            (Judge(_) | Review(_), Reply::InvalidProbe) => Stop(Unproven),
            (Repair(proof), Reply::Repair(Some(edit))) => Verify(Candidate { proof, edit }),
            (Repair(_), Reply::Repair(None)) => Stop(NoRepair),
            (Verify(candidate), Reply::Verify { checks, probes }) => {
                if verified(checks, &probes) {
                    Review(candidate)
                } else {
                    Stop(Regression)
                }
            }
            (Review(candidate), Reply::Review(true)) => Publish(candidate),
            (Review(_), Reply::Review(false)) => Stop(Rejected),
            _ => return Err(WrongPhase),
        };
        assert_ne!(previous, next.action());
        assert!(!matches!(next, Baseline));
        assert!(previous.is_some());
        if matches!(next, Publish(_)) {
            assert_eq!(previous, Some(Action::Review));
        }
        if matches!(next, Review(_)) {
            assert_eq!(previous, Some(Action::Verify));
        }
        Ok(next)
    }
}

pub const REPAIRS_MAX: u8 = 3;

#[derive(Default)]
pub struct Retries {
    pub known: bool,
    pub repairs: u8,
    mended: bool,
}

impl Retries {
    pub fn correction(&mut self, step: &Step, reply: &Reply) -> Option<Step> {
        let proof = match (step, reply) {
            (Step::Prove(claim), Reply::Prove(values))
                if claim.existing.is_none()
                    && !self.mended
                    && reproduced(values).is_none()
                    && !(self.known && values.iter().all(|v| *v == Observation::Pass)) =>
            {
                self.mended = true;
                return Some(Step::Hunt);
            }
            (Step::Repair(p), Reply::Repair(None)) => p,
            (Step::Verify(c), Reply::Verify { checks, probes }) if !verified(*checks, probes) => {
                &c.proof
            }
            (Step::Review(c), Reply::Review(false)) => &c.proof,
            _ => return None,
        };
        assert!(reply.repair_failed());
        assert!(matches!(
            step.action(),
            Some(Action::Repair | Action::Review | Action::Verify)
        ));
        self.repairs += 1;
        assert!(self.repairs <= REPAIRS_MAX);
        (self.repairs < REPAIRS_MAX).then(|| Step::Repair(proof.clone()))
    }
}
