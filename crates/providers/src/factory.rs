use crate::advisory::{self, osv::Osv};
use crate::boundless::{Boundless, keys};
use crate::budget::{self, Pace};
use crate::machine::{self, Machine, Vm};
use crate::sandbox::{Capacity, Local, Sandbox};
use crate::{Team, Updating};
use anyhow::Result;
use serde_json::Value;
use symbiote_core::advisory::AdvisoryRecord;
use symbiote_engine::advisory::{AdvisoryLedger, AdvisorySource, Reachability, Verdict, scan};
use symbiote_engine::{Plan, Repo, Runtime, Snapshot, Workers};

const LOCAL: Local = Local(MACHINE);
pub const MACHINE: &dyn Machine = &Vm;

pub const ADVISORIES_HELP: &str =
    "Scan locked dependencies against OSV advisories (cached by lockfile hash)";
pub const REFRESH_HELP: &str = "Bypass lockfile hash cache and re-query OSV";
pub const LOGIN_HELP: &str =
    "Check that every model key is set and that this machine can make project copies";
pub const BUDGET_HELP: &str = "Show estimated model allowance and sandbox provider capacity";

pub fn workers(pace: &Pace, stop: fn() -> bool) -> Result<impl Workers + '_> {
    let team = Team {
        model: Boundless::from_env(pace, stop)?,
        sandbox: LOCAL,
    };
    Ok(Updating { team, source: Osv })
}

pub fn tidy(project: &str) -> Result<()> {
    machine::tidy(&Vm, project, None)
}

pub fn pace() -> Result<Pace> {
    Pace::acquire(LOCAL)
}

pub fn login() -> Result<()> {
    keys()?;
    LOCAL.available().map(drop)
}

pub fn budget() -> Result<Value> {
    budget::status(&LOCAL, "boundless")
}

pub fn advisory_source() -> impl AdvisorySource + Send + 'static {
    Osv
}

pub use symbiote_engine::advisory::REGISTRY;

pub fn preview(repo: &Repo, id: &str, registry: &str, force: bool) -> Result<Value> {
    assert!(!id.is_empty());
    assert!(repo.root.is_absolute());
    let ledger = scan(repo, &mut Osv, None, None, force)?;
    let mut sandbox = LOCAL;
    crate::update::preview(&mut sandbox, repo, (&ledger, id, registry), &mut Osv)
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
        let mut model = Boundless::from_env(&pace, self.0)?;
        let result = advisory::assess(&mut model, items, (plan, snapshot, LOCAL.machine()));
        pace.finish()?;
        result
    }
}
