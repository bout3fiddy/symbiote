pub mod acceptance;
pub mod advisory;
mod bill;
mod bugs;
pub mod database;
mod git;
mod handover;
mod invariants;
mod journal;
mod learning;
pub mod line;
pub mod lockfiles;
mod report;
mod round;
mod sheet;
pub mod simulator;
pub use bill::Bill;
pub use journal::{Also, Check, Meter, Trace};
pub use learning::{Guidance, bounded};
pub use line::Bug;
pub use round::{Held, Round, Task, Unfinished, Working};
pub use sheet::{Origin, Sheet};
mod remote;
pub use remote::{Access, Connection, attached, connect, storage_home};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Probe, Recipe, Runtime};
pub use project::{Inventory, SOURCE_BYTES_MAX};
pub const PROBE_BYTES_MAX: usize = 32 * 1024;
pub const TITLE_BYTES_MAX: usize = 160;
mod state;

pub use git::{Base, Repo, command as git_command};
pub use journal::now as now_ms;
pub use project::{Basis, Patch, Plan, RUNNER, Snapshot, normalized_text, probe_isolates_suite};
pub use state::{Proposal, Record, State, Ticket, Undo, atomic};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use symbiote_core::schedule::CutOff;
use symbiote_core::{Action, Candidate, Claim, Limit, Outcome, Reply, Step};

#[derive(Debug)]
pub struct StreamFailure;

impl std::fmt::Display for StreamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("inference stream failed")
    }
}

impl std::error::Error for StreamFailure {}

#[derive(Debug, Eq, PartialEq)]
pub struct BudgetStop(pub &'static str);

impl BudgetStop {
    pub const LOST: Self = Self("a lost reply without a known charge");
    pub const UNPRICED: Self = Self("an earlier request has no known price");

    pub(crate) fn is_pause(error: &anyhow::Error) -> bool {
        let stop = error.downcast_ref::<Self>();
        stop.is_some_and(|stop| ![Self::LOST, Self::UNPRICED].contains(stop))
    }

    pub(crate) fn cut_off(error: &anyhow::Error, meter: &Meter) -> Result<CutOff> {
        if error.downcast_ref() == Some(&Self::UNPRICED) {
            return Ok(CutOff::Unpriced);
        }
        let is_paid = meter
            .bills()
            .iter()
            .any(|bill| bill.output_tokens.is_some());
        let is_pause = !is_paid && Self::is_pause(error);
        now_ms().map([CutOff::Failed, CutOff::Paused][usize::from(is_pause)])
    }
}

impl std::fmt::Display for BudgetStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider budget paused ({})", self.0)
    }
}

impl std::error::Error for BudgetStop {}

pub type Work<'a> = (&'a Step, &'a Snapshot, &'a mut Sheet);

pub trait Workers {
    fn models(&self) -> &'static [&'static str] {
        &[]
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
    fn ask_on(&mut self, _: &Plan, _: &Snapshot, _: &mut Sheet, _: &mut Questions) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub struct Questions {
    pub more: Option<Claim>,
    pub other: Option<symbiote_core::Lens>,
}

pub struct Options {
    pub day: u64,
    pub rounds_per_day: u32,
    pub runtime: Option<Runtime>,
    pub stop: fn() -> bool,
}

#[derive(Serialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Reserved { id: u64, path: String },
    Dispatch { id: u64, action: Action },
    Finished { run: Box<Record> },
    Budget { day: u64, rounds: u32 },
}

pub struct Controller<'a> {
    pub repo: &'a Repo,
    pub options: Options,
    pub emit: &'a mut dyn FnMut(Event),
}
