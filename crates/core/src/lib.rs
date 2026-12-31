pub mod accept;
pub mod advisory;
pub mod ballot;
pub mod bug;
pub mod device;
pub mod dispatch;
pub mod economy;
pub mod intent;
pub mod knobs;
mod learning;
pub mod line;
pub mod pace;
pub mod pile;
mod policy;
pub mod request;
pub mod schedule;
pub mod share;
pub mod standing;
pub use learning::*;
pub use policy::*;

use pile::{LISTED_MAX, Listed, Part};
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

pub fn clipped(text: &str, bytes_max: usize) -> &str {
    let mut end = text.len().min(bytes_max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    assert!(end <= bytes_max);
    assert!(end == text.len() || end + 4 > bytes_max);
    &text[..end]
}

pub fn is_strictly_additive(before: &str, after: &str) -> bool {
    let word = before.rfind(char::is_alphanumeric).unwrap_or(0);
    let line = before[word..].find('\n').unwrap_or(before.len() - word);
    let (code, closing) = before.split_at(word + line);
    assert!(!closing.contains(char::is_alphanumeric));
    let Some(rest) = after.strip_prefix(code) else {
        return false;
    };
    assert_eq!(code.len() + rest.len(), after.len());
    let is_line = |line: &&str| !line.trim().is_empty();
    let mut closing = closing.lines().filter(is_line).peekable();
    let added = rest.lines().filter(is_line);
    let added = added.filter(|line| closing.next_if_eq(line).is_none());
    let is_added = added.count() > 0;
    let is_apart = code.is_empty() || rest.starts_with(['\n', '\r']);
    is_added && is_apart && closing.next().is_none()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    Bug,
    Security,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    #[default]
    Medium,
    High,
    Critical,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    pub edits: Vec<FileEdit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileEdit {
    pub path: String,
    pub before: String,
    pub after: String,
}

pub const WAYS_MAX: usize = 6;
pub const WAY_BYTES_MAX: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proof {
    pub claim: Claim,
    pub failure: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub judge_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Box<Change>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rest: Vec<Listed>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub ids: Vec<String>,
    pub package: String,
    pub from: String,
    pub to: String,
    pub lockfile: String,
    pub manifest: String,
    pub section: String,
    pub lock: String,
}

impl Update {
    pub fn paths(&self) -> Vec<&String> {
        assert_ne!(self.manifest, self.lockfile);
        assert!(!self.manifest.is_empty());
        let manifest = (!self.section.is_empty()).then_some(&self.manifest);
        [&self.lockfile].into_iter().chain(manifest).collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub update: Update,
    pub integrity: String,
    pub published: String,
    pub resolved: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Candidate {
    pub proof: Proof,
    pub edit: Edit,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Slice {
    pub first: u64,
    pub count: u64,
    pub command: Option<Vec<String>>,
    pub undone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Passed,
    Failed { seed: u64, steps: u64 },
    Skipped,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Simulate(Slice),
    Read,
    Derive,
    Find,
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
    Written,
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
    Disputed,
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    Pass,
    Assertion(String),
    TimedOut,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Simulate(Verdict),
    Rows(Vec<(u64, Vec<intent::Entry>)>),
    Baseline,
    Recurrence(Claim),
    Hunt(Option<Claim>),
    Listed,
    KnownFinding,
    Prove([Observation; REPLAYS]),
    Judge(bool),
    WrongInvariant,
    SourcesDisagree,
    InvalidProbe,
    Repair(Option<Edit>),
    Verify {
        checks: bool,
        probes: [Observation; REPLAYS],
    },
    Review(bool),
    Parted {
        refused: Vec<usize>,
        fits: bool,
    },
    Updated(Box<Candidate>),
    Installed(bool),
    Publish {
        branch: String,
        commit: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Plan,
    Simulate,
    Read,
    Derive,
    #[serde(alias = "discover")]
    Find,
    Baseline,
    Hunt,
    Prove,
    Judge,
    Repair,
    Verify,
    Review,
    Publish,
    Land,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Find,
    Fix,
}

#[derive(Debug, PartialEq, Eq)]
pub struct WrongPhase;

impl Action {
    pub fn is_front(self) -> bool {
        matches!(
            self,
            Self::Simulate | Self::Read | Self::Derive | Self::Find
        )
    }

    pub const ALL: [Self; 14] = [
        Self::Plan,
        Self::Simulate,
        Self::Read,
        Self::Derive,
        Self::Find,
        Self::Baseline,
        Self::Hunt,
        Self::Prove,
        Self::Judge,
        Self::Repair,
        Self::Verify,
        Self::Review,
        Self::Publish,
        Self::Land,
    ];

    pub fn stage(self) -> Stage {
        use Action::{Baseline, Derive, Find, Hunt, Judge, Land, Plan, Prove, Publish, Read};
        use Action::{Repair, Review, Simulate, Verify};
        let stage = match self {
            Plan | Simulate | Read | Derive | Find | Baseline | Hunt | Prove | Judge => Stage::Find,
            Repair | Verify | Review | Publish | Land => Stage::Fix,
        };
        assert_eq!(stage == Stage::Fix, self > Judge);
        assert!(stage == Stage::Find || !self.is_front());
        stage
    }

    pub fn is_check(self) -> bool {
        let check = matches!(self, Self::Prove | Self::Verify);
        assert!(!check || self.is_free());
        assert!(!check || self > Self::Hunt);
        check
    }

    pub fn uses_finding_place(self) -> bool {
        self.stage() == Stage::Find && !self.is_free()
    }

    pub fn is_free(self) -> bool {
        use Action::{Baseline, Land, Plan, Prove, Publish, Simulate, Verify};
        matches!(
            self,
            Plan | Simulate | Baseline | Prove | Verify | Publish | Land
        )
    }
}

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
    probes.iter().all(|probe| *probe == Observation::Pass) && checks
}

impl Reply {
    pub fn repair_failed(&self) -> bool {
        match self {
            Self::Repair(None) | Self::Review(false) | Self::Installed(false) => true,
            Self::Verify { checks, probes } => !verified(*checks, probes),
            _ => false,
        }
    }

    pub fn has_rows(&self) -> bool {
        let Self::Rows(rows) = self else {
            return false;
        };
        assert!(rows.iter().all(|(row, _)| *row > 0));
        let is_row = |entry: &intent::Entry| !matches!(entry, intent::Entry::Filed(_));
        rows.iter().any(|(_, entries)| entries.iter().any(is_row))
    }
}

impl Step {
    pub fn start(has_guards: bool) -> Self {
        match has_guards {
            true => Self::Baseline,
            false => Self::Hunt,
        }
    }

    pub fn claim(&self) -> Option<&Claim> {
        match self {
            Self::Prove(claim) => Some(claim),
            Self::Judge(proof) | Self::Repair(proof) => Some(&proof.claim),
            Self::Verify(fix) | Self::Review(fix) | Self::Publish(fix) => Some(&fix.proof.claim),
            Self::Simulate(_) | Self::Read | Self::Derive | Self::Find => None,
            Self::Baseline | Self::Hunt | Self::Stop(_) => None,
        }
    }

    pub fn severity(&self) -> Severity {
        assert!(self.kind().is_some());
        let claim = self.claim().expect("a repair step has a claim");
        let rest = self.rest().iter().map(|one| &one.proof.claim);
        let all = rest.chain([claim]);
        let all = all.map(|claim| claim.severity.unwrap_or_default());
        all.max().unwrap_or_default()
    }

    pub fn rest(&self) -> &[Listed] {
        let proof = match self {
            Self::Judge(proof) | Self::Repair(proof) => proof,
            Self::Verify(fix) | Self::Review(fix) | Self::Publish(fix) => &fix.proof,
            _ => return &[],
        };
        assert!(proof.rest.len() < LISTED_MAX);
        assert!(proof.rest.is_empty() || proof.update.is_none());
        assert!(proof.rest.iter().all(|one| one.proof.update.is_none()));
        &proof.rest
    }

    pub fn asks_twice(&self, bug: Option<u64>) -> bool {
        const {
            assert!((Severity::Medium as u8) < Severity::High as u8);
            assert!((Severity::High as u8) < Severity::Critical as u8);
        }
        assert_ne!(bug, Some(0));
        matches!(self, Self::Review(_)) && self.severity() >= Severity::High
    }

    pub fn kind(&self) -> Option<line::Kind> {
        Some(match self {
            Self::Judge(_) | Self::Repair(_) => line::Kind::Proof,
            Self::Verify(_) | Self::Review(_) | Self::Publish(_) => line::Kind::Fix,
            _ => return None,
        })
    }

    pub fn action(&self) -> Option<Action> {
        Some(match self {
            Self::Simulate(_) => Action::Simulate,
            Self::Read => Action::Read,
            Self::Derive => Action::Derive,
            Self::Find => Action::Find,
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

    pub fn is_front(&self) -> bool {
        self.action().is_some_and(Action::is_front)
    }

    pub fn advance(self, reply: Reply) -> Result<Self, WrongPhase> {
        self.advance_reviewed(reply, false)
    }

    pub fn advance_reviewed(self, reply: Reply, approved: bool) -> Result<Self, WrongPhase> {
        use Outcome::*;
        use Step::*;
        let (previous, kind) = (self.action(), self.kind());
        let has_rows = reply.has_rows();
        let is_parted = matches!(reply, Reply::Parted { .. });
        assert!(!has_rows || self.is_front());
        let next = match (self, reply) {
            (Simulate(slice), Reply::Simulate(verdict)) => {
                let is_found = matches!(verdict, Verdict::Failed { .. }) && slice.undone.is_none();
                Stop([NoFinding, Written][usize::from(is_found)])
            }
            (Read | Derive | Find, Reply::Rows(_)) => {
                Stop([NoFinding, Written][usize::from(has_rows)])
            }
            (Baseline, Reply::Baseline) => Hunt,
            (Baseline, Reply::Recurrence(_)) | (Hunt, Reply::Listed) => Stop(Written),
            (Hunt, Reply::Hunt(Some(claim))) => Prove(claim),
            (Hunt, Reply::Hunt(None)) => Stop(NoFinding),
            (Baseline | Hunt, Reply::KnownFinding) => Stop(Duplicate),
            (Prove(claim), Reply::Prove(probes)) => match reproduced(&probes) {
                Some(failure) => Judge(Proof {
                    claim,
                    failure: failure.to_owned(),
                    judge_reasons: vec![],
                    ways: vec![],
                    update: None,
                    rest: vec![],
                }),
                None => Stop(Unproven),
            },
            (Judge(proof), Reply::Judge(true)) => Repair(proof),
            (Judge(_) | Review(_), Reply::Judge(false) | Reply::WrongInvariant) => Stop(Refuted),
            (Judge(_) | Review(_), Reply::SourcesDisagree) => Stop(Disputed),
            (Judge(_) | Review(_), Reply::InvalidProbe) => Stop(Unproven),
            (Repair(proof), Reply::Repair(Some(edit))) => Verify(Candidate { proof, edit }),
            (Repair(_), Reply::Repair(None)) => Stop(NoRepair),
            (Prove(_), Reply::Installed(false)) => Stop(NoRepair),
            (Prove(claim), Reply::Updated(fix))
                if fix.proof.claim == claim && fix.proof.update.is_some() =>
            {
                Verify(*fix)
            }
            (Verify(fix), Reply::Installed(true)) if fix.proof.update.is_some() => Review(fix),
            (Verify(_), Reply::Installed(false)) => Stop(Regression),
            (Verify(candidate), Reply::Verify { checks, probes })
                if candidate.proof.update.is_none() =>
            {
                match verified(checks, &probes) {
                    true if approved => Publish(candidate),
                    true => Review(candidate),
                    false => Stop(Regression),
                }
            }
            (Review(candidate), Reply::Review(true)) => Publish(candidate),
            (Verify(whole) | Review(whole), Reply::Parted { refused, fits }) => {
                whole.without(&refused, fits)
            }
            (Verify(_) | Review(_), Reply::Review(false)) => Stop(Rejected),
            (Publish(_), Reply::Publish { .. }) => Stop(Ready),
            _ => return Err(WrongPhase),
        };
        assert!(is_parted || previous != next.action());
        assert!(is_parted || matches!(next, Stop(_)) || next.kind() >= kind);
        assert!(previous.is_some() && !next.is_front() && next != Baseline);
        assert!(!approved || previous == Some(Action::Verify));
        assert!(!matches!(next, Publish(_)) || approved || previous == Some(Action::Review));
        assert!(!matches!(next, Review(_)) || previous == Some(Action::Verify));
        Ok(next)
    }

    pub fn untested(self) -> Self {
        assert!(!self.is_front());
        match self {
            Self::Verify(fix) | Self::Review(fix) | Self::Publish(fix) => Self::Repair(fix.proof),
            step => step,
        }
    }

    pub fn hunt_on(self, is_open: bool, is_listed: bool) -> Self {
        assert_ne!(self, Self::Baseline);
        assert!(!is_listed || self.claim().is_none());
        match self {
            Self::Stop(Outcome::Written | Outcome::Duplicate) if is_open => Self::Hunt,
            Self::Stop(_) if is_listed => Self::Stop(Outcome::Written),
            next => next,
        }
    }

    pub fn after_recheck(known: Candidate, done: Option<(Action, bool)>, is_touched: bool) -> Self {
        use Action::{Prove, Review, Verify};
        let is_update = known.proof.update.is_some();
        let is_due = is_touched || !(is_update || known.edit.is_tested());
        let next = match done {
            None if is_due && is_update => Self::Verify(known),
            None if is_due => Self::Prove(known.proof.claim),
            Some((Prove, true)) => Self::Verify(known),
            None | Some((Verify | Review, true)) => Self::Publish(known),
            Some((Review, false)) => Self::Stop(Outcome::Rejected),
            Some((last, is_good)) => {
                assert!(!is_good && matches!(last, Prove | Verify));
                Self::Stop(Outcome::Stale)
            }
        };
        let is_lost = done.is_some_and(|(_, is_good)| !is_good);
        assert_eq!(is_lost, matches!(next, Self::Stop(_)));
        next
    }
}

pub const KEPT_ONE_IN: u64 = 4;

pub fn may_change_hands(bug: Option<u64>, refusals: usize) -> bool {
    assert_ne!(bug, Some(0));
    const { assert!(KEPT_ONE_IN > 1) };
    refusals == 1 && bug.is_some_and(|id| !(id / 2).is_multiple_of(KEPT_ONE_IN))
}

pub const REPAIRS_MAX: u8 = Severity::Critical.rounds();

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retries {
    pub known: bool,
    pub repairs: u8,
    mended: bool,
}

impl Retries {
    pub fn correction(&mut self, step: &Step, reply: &Reply) -> Option<Step> {
        if self.repairs >= REPAIRS_MAX {
            return None;
        }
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
            (Step::Judge(proof), Reply::InvalidProbe)
                if proof.claim.existing.is_none() && !self.mended =>
            {
                self.mended = true;
                return Some(Step::Hunt);
            }
            (Step::Repair(p), Reply::Repair(None)) => p,
            (Step::Verify(c), Reply::Verify { checks, probes }) if !verified(*checks, probes) => {
                &c.proof
            }
            (Step::Verify(c) | Step::Review(c), Reply::Review(false))
                if c.proof.update.is_none() =>
            {
                &c.proof
            }
            _ => return None,
        };
        assert!(reply.repair_failed());
        assert!(matches!(
            step.action(),
            Some(Action::Repair | Action::Review | Action::Verify)
        ));
        self.repairs += 1;
        assert!(self.repairs <= REPAIRS_MAX);
        let next = Step::Repair(proof.clone());
        let limit = next.severity().rounds();
        assert!(limit > 0);
        (self.repairs < limit).then_some(next)
    }
}
