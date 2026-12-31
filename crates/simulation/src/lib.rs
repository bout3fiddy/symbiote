mod abreast;
mod checks;
mod copies;
mod delivery;
mod device;
mod dst;
mod economy;
mod fixture;
mod fuse;
mod gateway;
mod pace;
mod samples;
mod schedule;
mod standing;
mod transitions;
mod verification;
use anyhow::{Result, bail};
pub use fixture::{Choice, PARTS_MAX, end_to_end, replay, restart};
use serde::Serialize;
use symbiote_core::{Claim, Edit, Observation, Outcome, REPLAYS, Reply, Step};

pub const DEFAULT_FIXTURE: symbiote_engine::Runtime = symbiote_engine::Runtime::Python;

#[derive(Debug, Serialize)]
pub struct Report {
    pub seed: u64,
    pub runs: u32,
    pub verified: u32,
    pub rejected: u32,
    pub mutations_caught: usize,
    pub provider_month: pace::MonthReport,
}

pub fn simulate(seed: u64, runs: u32) -> Result<Report> {
    let mut mutations_caught = dst::replay(seed)?;
    gateway::replay()?;
    checks::replay()?;
    standing::replay()?;
    economy::replay(seed);
    transitions::replay();
    schedule::replay();
    schedule::piles();
    pace::replay()?;
    device::replay()?;
    delivery::sweep()?;
    let mut stream = Stream(seed);
    let mut verified = 0;
    for &fault in &CASES {
        for i in 0..REPLAYS {
            let result = trace(fault, i)?;
            assert!(
                result == fault.expected(),
                "unexpected {result:?} for {fault:?} replay {i}"
            );
            if fault != Fault::Clean {
                mutations_caught += 1;
            }
        }
    }
    for i in 0..runs {
        let fault = CASES[(stream.next() as usize) % CASES.len()];
        let result = trace(fault, (stream.next() as usize) % REPLAYS)?;
        assert!(
            result == fault.expected(),
            "divergence at seed {seed} round {i}"
        );
        verified += u32::from(result == Outcome::Ready);
    }
    Ok(Report {
        seed,
        runs,
        verified,
        rejected: runs - verified,
        mutations_caught,
        provider_month: pace::simulate_month(seed)?,
    })
}
struct Stream(u64);
impl Stream {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
        bits ^ (bits >> 31)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Clean,
    KnownBug,
    NothingFound,
    Flaky,
    DifferentFailure,
    Timeout,
    Disputed,
    AmbiguousEdit,
    BrokenSuite,
    PartialFix,
    BadReview,
}

const CASES: [Fault; 11] = [
    Fault::Clean,
    Fault::KnownBug,
    Fault::NothingFound,
    Fault::Flaky,
    Fault::DifferentFailure,
    Fault::Timeout,
    Fault::Disputed,
    Fault::AmbiguousEdit,
    Fault::BrokenSuite,
    Fault::PartialFix,
    Fault::BadReview,
];

impl Fault {
    fn expected(self) -> Outcome {
        match self {
            Self::Clean => Outcome::Ready,
            Self::KnownBug => Outcome::Duplicate,
            Self::NothingFound => Outcome::NoFinding,
            Self::Flaky | Self::DifferentFailure | Self::Timeout => Outcome::Unproven,
            Self::Disputed => Outcome::Refuted,
            Self::AmbiguousEdit => Outcome::NoRepair,
            Self::BrokenSuite | Self::PartialFix => Outcome::Regression,
            Self::BadReview => Outcome::Rejected,
        }
    }
}

fn trace(fault: Fault, index: usize) -> Result<Outcome> {
    let claim = sample_claim();
    let edit = Edit {
        invariant: None,
        test: None,
        edits: vec![],
        parts: vec![],
    };
    let assertion = || Observation::Assertion("limit".into());
    let mut before = std::array::from_fn(|_| assertion());
    let mut after = std::array::from_fn(|_| Observation::Pass);
    match fault {
        Fault::Flaky => before[index] = Observation::Pass,
        Fault::DifferentFailure => before[index] = Observation::Assertion("minimum".into()),
        Fault::Timeout => before[index] = Observation::TimedOut,
        Fault::PartialFix => after[index] = assertion(),
        _ => {}
    }
    let replayed = match fault {
        Fault::KnownBug => Reply::KnownFinding,
        _ => Reply::Baseline,
    };
    let mut step = Step::start(true);
    for reply in [
        replayed,
        Reply::Hunt((fault != Fault::NothingFound).then_some(claim)),
        Reply::Prove(before),
        Reply::Judge(fault != Fault::Disputed),
        Reply::Repair((fault != Fault::AmbiguousEdit).then_some(edit)),
        Reply::Verify {
            checks: fault != Fault::BrokenSuite,
            probes: after,
        },
        Reply::Review(fault != Fault::BadReview),
    ] {
        if let Step::Stop(outcome) = step {
            return Ok(outcome);
        }
        if !matches!(step, Step::Review(_)) {
            assert!(
                step.clone().advance(Reply::Review(true)).is_err(),
                "accepted stale vote"
            );
        }
        let stored = serde_json::to_vec(&step)?;
        let restored: Step = serde_json::from_slice(&stored)?;
        assert_eq!(restored, step);
        let uninterrupted = step.advance(reply.clone());
        step = restored
            .advance(reply)
            .map_err(|_| anyhow::anyhow!("valid stage rejected"))?;
        assert_eq!(uninterrupted.ok().as_ref(), Some(&step));
    }
    match step {
        Step::Publish(_) => Ok(Outcome::Ready),
        Step::Stop(outcome) => Ok(outcome),
        _ => bail!("incomplete trace"),
    }
}

fn sample_claim() -> Claim {
    Claim {
        title: "range".into(),
        probe: "limit".into(),
        existing: None,
        kind: None,
        severity: None,
        claim: None,
        evidence: None,
        fix: None,
    }
}
