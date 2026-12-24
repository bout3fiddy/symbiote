pub mod acceptance;
pub mod advisory;
mod bugs;
mod database;
mod git;
mod handover;
mod journal;
mod learning;
pub mod lockfiles;
mod report;
mod round;
mod sheet;
pub mod simulator;
pub use bugs::Bug;
pub use journal::{Also, Check, Meter, Trace};
pub use learning::{Guidance, bounded};
pub use round::Unfinished;
pub use sheet::Sheet;
mod remote;
pub use remote::{Access, Connection, attached, connect, storage_home};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Probe, Recipe, Runtime};
pub use project::{Inventory, SOURCE_BYTES_MAX};
pub const PROBE_BYTES_MAX: usize = 32 * 1024;
mod state;

pub use git::{Base, Repo, command as git_command};
pub use journal::now as now_ms;
pub use project::{Patch, Plan, RUNNER, Snapshot, normalized_text, probe_isolates_suite};
pub use state::{Proposal, Record, State, Ticket, Undo, atomic};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use symbiote_core::{Action, Candidate, Limit, Outcome, Reply, Step};

#[derive(Debug)]
pub struct StreamFailure;

impl std::fmt::Display for StreamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("inference stream failed")
    }
}

impl std::error::Error for StreamFailure {}

#[derive(Debug)]
pub struct BudgetStop(pub &'static str);

impl std::fmt::Display for BudgetStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider budget paused ({})", self.0)
    }
}

impl std::error::Error for BudgetStop {}

#[derive(Debug)]
struct UnknownCharge;

impl std::fmt::Display for UnknownCharge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("inference outcome unknown, reservation retained")
    }
}

impl BudgetStop {
    pub fn unknown() -> anyhow::Error {
        anyhow::Error::new(Self("unconfirmed inference")).context(UnknownCharge)
    }

    pub fn is_unknown(error: &anyhow::Error) -> bool {
        error.is::<UnknownCharge>()
    }
}

pub type Work<'a> = (&'a Step, &'a Snapshot, &'a mut Sheet);

pub trait Workers {
    fn hunters(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[], &[])
    }
    fn choose(&mut self, _: &[Choice], _: &mut Meter) -> Result<Runtime> {
        anyhow::bail!("pick a runtime with --runtime")
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply>;
    fn execute_both(
        &mut self,
        plan: &Plan,
        (step, snapshot, sheet): Work<'_>,
        _: Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        (self.execute(step, plan, snapshot, sheet), None)
    }
    fn ask_on(&mut self, _: &Plan, _: &Snapshot, _: &mut Sheet, _: Questions) {}
}

#[derive(Clone, Copy, Debug)]
pub struct Questions {
    pub more: bool,
    pub other: Option<symbiote_core::Lens>,
}

pub struct Options {
    pub delivery: Option<acceptance::Policy>,
    pub day: u64,
    pub rounds_per_day: u32,
    pub runtime: Option<Runtime>,
    pub trial: Option<symbiote_core::knobs::Trial>,
    pub stop: fn() -> bool,
}

#[derive(Serialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Reserved { id: u64, path: String },
    Dispatch { id: u64, action: Action },
    Finished { run: Record },
    Budget { day: u64, rounds: u32 },
}

pub struct Controller<'a> {
    pub repo: &'a Repo,
    pub options: Options,
    pub emit: &'a mut dyn FnMut(Event),
}
