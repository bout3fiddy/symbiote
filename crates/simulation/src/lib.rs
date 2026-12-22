mod checks;
mod delivery;
mod device;
mod fixture;
mod gateway;
mod model_provider;
mod pace;
mod samples;
mod schedule;
mod selection;
mod transitions;
mod verification;
use anyhow::{Result, bail};
pub use fixture::replay;
use serde::Serialize;
use symbiote_core::{
    Budget, Claim, Decision, Disposition, Edit, Limit, Observation, Outcome, REPLAYS, Reply, Step,
    decide,
};

pub const DEFAULT_FIXTURE: symbiote_engine::Runtime = symbiote_engine::Runtime::Python;

#[derive(Debug, Serialize)]
pub struct Report {
    pub seed: u64,
    pub runs: u32,
    pub verified: u32,
    pub rejected: u32,
    pub mutations_caught: usize,
    pub budget_blocks: u32,
    pub provider_month: pace::MonthReport,
    pub policy_cases: usize,
}

pub fn simulate(seed: u64, runs: u32) -> Result<Report> {
    gateway::replay()?;
    checks::replay()?;
    model_provider::replay()?;
    selection::replay()?;
    transitions::replay();
    schedule::replay();
    pace::replay()?;
    device::replay()?;
    delivery::sweep()?;
    let mut stream = Stream(seed);
    let mut budget = Budget::default();
    let mut verified = 0;
    let mut mutations_caught = 0;
    let mut budget_blocks = 0;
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
    let mut clock = 1;
    let mut used = 0;
    let limit = 6;
    for i in 0..runs {
        if stream.next().is_multiple_of(12) {
            clock += 1;
            used = 0;
        }
        let result = budget.reserve(clock, limit);
        if used == limit {
            assert!(result == Err(Limit::DailyRounds), "over budget");
            budget_blocks += 1;
        } else {
            assert!(result.is_ok(), "incorrectly blocked");
            used += 1;
        }
        let saved = serde_json::to_vec(&budget)?;
        budget = serde_json::from_slice(&saved)?;
        assert!(
            budget.reserve(clock - 1, limit) == Err(Limit::ClockMovedBack),
            "clock rollback"
        );
        assert!(budget.rounds == used, "restart lost count");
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
        budget_blocks,
        provider_month: pace::simulate_month(seed)?,
        policy_cases: policy_sweep()?,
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
    BrokenBase,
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
    Fault::BrokenBase,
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
            Self::BrokenBase => Outcome::BaselineFailed,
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
        before: "max".into(),
        after: "min".into(),
        companions: vec![],
        additional: vec![],
        files: vec![],
    };
    let assertion = || Observation::Assertion("limit".into());
    let mut before = std::array::from_fn(|_| assertion());
    let mut after = std::array::from_fn(|_| Observation::Pass);
    match fault {
        Fault::Flaky => before[index] = Observation::Pass,
        Fault::DifferentFailure => before[index] = Observation::Assertion("minimum".into()),
        Fault::Timeout => before[index] = Observation::Other,
        Fault::PartialFix => after[index] = assertion(),
        _ => {}
    }
    let mut step = Step::start(None, true);
    for reply in [
        Reply::Baseline(fault != Fault::BrokenBase),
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
        step = step
            .advance(reply)
            .map_err(|_| anyhow::anyhow!("valid stage rejected"))?;
    }
    match step {
        Step::Publish(_) => Ok(Outcome::Ready),
        Step::Stop(outcome) => Ok(outcome),
        _ => bail!("incomplete trace"),
    }
}

fn policy_sweep() -> Result<usize> {
    let mut count = 0;
    for bits in 0..8 {
        for agent in [
            None,
            Some(Decision::Hold),
            Some(Decision::Land),
            Some(Decision::Decline),
        ] {
            let actual = decide(bits & 1 != 0, agent, bits & 2 != 0, bits & 4 != 0);
            let expected = match (bits, agent) {
                (0 | 1 | 4 | 5, _) => Disposition::Stale,
                (_, Some(Decision::Decline)) => Disposition::Decline,
                (7, None | Some(Decision::Land)) => Disposition::FastForward,
                _ => Disposition::Branch,
            };
            assert!(
                actual == expected,
                "landing policy diverged at {bits} {agent:?}"
            );
            count += 1;
        }
    }
    Ok(count)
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
    }
}
