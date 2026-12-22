use crate::advisory::{self, osv::Osv};
use crate::boat::Boat;
use crate::boundless::{Boundless, check_key};
use crate::budget::{self, Pace};
use crate::{ModelProvider, Sandbox, Team};
use anyhow::Result;
use serde_json::Value;
use symbiote_core::advisory::AdvisoryRecord;
use symbiote_engine::advisory::{AdvisoryLedger, Reachability, Verdict, scan};
use symbiote_engine::{Plan, Repo, Runtime, Snapshot, Workers};

pub const ADVISORIES_HELP: &str =
    "Scan locked dependencies against OSV advisories (cached by lockfile hash)";
pub const REFRESH_HELP: &str = "Bypass lockfile hash cache and re-query OSV";
pub const LOGIN_HELP: &str = "Check that BOUNDLESS_API_KEY is set and run boat login";
pub const BUDGET_HELP: &str = "Show estimated model allowance and included Boat capacity";

pub enum Purpose {
    Round,
    FollowUp,
}

pub fn workers(pace: &Pace, purpose: Purpose, stop: fn() -> bool) -> Result<impl Workers + '_> {
    Ok(Team {
        model: model(pace, purpose, stop)?,
        sandbox: sandbox(),
    })
}

fn model(pace: &Pace, purpose: Purpose, stop: fn() -> bool) -> Result<impl ModelProvider + '_> {
    match purpose {
        Purpose::Round => Boundless::from_env(pace, stop),
        Purpose::FollowUp => Boundless::for_follow_up(pace, stop),
    }
}

pub fn sandbox() -> impl Sandbox {
    Boat
}

pub fn pace() -> Result<Pace> {
    Pace::acquire(Boat)
}

pub fn login() -> Result<()> {
    check_key()?;
    Boat::login()
}

pub fn budget() -> Result<Value> {
    budget::status(&Boat, "boundless")
}

pub fn advisories(
    repo: &Repo,
    runtime: Option<Runtime>,
    check: bool,
    force: bool,
    stop: fn() -> bool,
) -> Result<AdvisoryLedger> {
    let mut review = Review(stop);
    let assessor = if check {
        Some(&mut review as &mut dyn Reachability)
    } else {
        None
    };
    scan(repo, &mut Osv, assessor, runtime, force)
}

struct Review(fn() -> bool);

impl Reachability for Review {
    fn assess(
        &mut self,
        items: &[AdvisoryRecord],
        plan: &Plan,
        snapshot: &Snapshot,
    ) -> Result<Vec<Verdict>> {
        let pace = Pace::inference()?;
        let mut model = model(&pace, Purpose::FollowUp, self.0)?;
        let result = advisory::assess(&mut model, items, plan, snapshot);
        pace.finish()?;
        result
    }
}
