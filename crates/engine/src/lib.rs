pub mod acceptance;
pub mod advisory;
mod bill;
pub mod blame;
mod bugs;
pub mod callback;
pub mod database;
mod git;
mod handover;
mod invariants;
mod journal;
mod learning;
pub mod line;
pub mod lockfiles;
pub mod replay;
mod report;
mod round;
pub mod shadow;
mod sheet;
pub mod simulator;
pub use bill::Bill;
pub use journal::{Check, Meter, STALE, Trace};
pub use learning::Grant;
pub use learning::{
    CHECKS_MAX, DRAFT_LEADS_SQL, DRAFT_MIN_SQL, GUARDS_ALL_MAX, Guidance, NEIGHBORS_MAX, bounded,
};
pub use line::Bug;
pub use round::case::omit_known;
pub use round::list::Piles;
pub use round::{Flow, Held, Round, Task, Unfinished, Working};
pub use sheet::{Origin, Sheet, Shown};
pub use state::Search;
mod remote;
pub use remote::{Access, Connection, attached, connect, storage_home};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Overruled, Probe, Recipe, Runtime, keeps_tests, test_text};
pub use project::{HARDENING_ADDED_BYTES_MAX, HARDENING_ADDED_LINES_MAX, HARDENING_FILES_MAX};
pub use project::{Inventory, SOURCE_BYTES_MAX, TEST_NAME_CHARS_MAX, planning::line_range};
pub use project::{PROD_NET_ADDED_LINES_MAX, PROD_NET_DELETED_LINES_MAX};
pub const CONTEXT_BYTES_MAX: usize = 1024 * 1024;
pub const PAGE_BYTES: usize = 32 * 1024;
pub const PLACES_BYTES_MAX: usize = 24 * 1024;
pub const PROBE_BYTES_MAX: usize = 32 * 1024;
pub const TITLE_BYTES_MAX: usize = 160;
mod state;
mod talk;

pub use git::{Base, Repo, command as git_command, sweep};
pub use journal::now as now_ms;
pub use project::{Basis, Patch, Plan, RUNNER, Snapshot};
pub use state::{LEASE_WAIT, Lease, Proposal, Record, Ticket, Undo, atomic};
pub use talk::{
    TALK_BYTES_MAX, finished_runs, forget_closed, open_copies, open_runs, save_copy,
    sleeping_copies,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use symbiote_core::schedule::{CutOff, Hunts};
use symbiote_core::{Action, Candidate, Outcome, Reply, Step};

#[derive(Debug)]
pub struct StreamFailure;

impl std::fmt::Display for StreamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("inference stream failed")
    }
}

impl std::error::Error for StreamFailure {}

#[derive(Debug)]
pub struct Young(pub u64);

impl std::fmt::Display for Young {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        to.write_str("the release is not old enough yet")
    }
}

impl std::error::Error for Young {}

#[derive(Debug, Eq, PartialEq)]
pub struct BudgetStop(pub &'static str);

impl BudgetStop {
    pub const CANCELLED: Self = Self("cancelled");
    pub const LOST: Self = Self("a lost reply without a known charge");

    pub(crate) fn is_pause(error: &anyhow::Error) -> bool {
        let stop = error.downcast_ref::<Self>();
        stop.is_some_and(|stop| *stop != Self::LOST)
    }

    pub(crate) fn cut_off(error: &anyhow::Error) -> Result<CutOff> {
        if error.downcast_ref() == Some(&Self::CANCELLED) {
            return Ok(CutOff::Stopped);
        }
        let never_ran = error.downcast_ref().is_some_and(Unavailable::never_ran);
        assert!(!never_ran || !Self::is_pause(error));
        let is_pause = Self::is_pause(error) || never_ran;
        now_ms().map([CutOff::Failed, CutOff::Paused][usize::from(is_pause)])
    }
}

impl std::fmt::Display for BudgetStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider budget paused ({})", self.0)
    }
}

impl std::error::Error for BudgetStop {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Unavailable(pub &'static str);

impl Unavailable {
    pub const MACHINE: Self = Self("machine_unavailable");
    pub const BUSY: Self = Self("check_not_started");
    pub const FULL: Self = Self("machine_out_of_disk");

    pub fn never_ran(&self) -> bool {
        assert!(!self.0.is_empty());
        assert!(self.0.is_ascii());
        [Self::MACHINE, Self::BUSY, Self::FULL].contains(self)
    }
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Unavailable {}

pub fn check_turns() -> std::io::Result<usize> {
    use symbiote_core::schedule::WORKERS_MAX;
    let cores = std::thread::available_parallelism()?.get();
    let checks = cores.min(WORKERS_MAX);
    assert!(checks > 0);
    assert!(checks <= cores);
    Ok(checks)
}

pub fn places() -> std::io::Result<usize> {
    use symbiote_core::schedule::WORKERS_MAX;
    const PER_CORE: usize = 4;
    const { assert!(PER_CORE > 0, "a core without a step") };
    let count = check_turns()?;
    let places = (count * PER_CORE).min(WORKERS_MAX);
    assert!(places > 0);
    assert!(places <= WORKERS_MAX);
    Ok(places)
}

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
    fn need(&self) -> f64 {
        0.0
    }
    fn tidy(&self, project: &str, run: u64) -> Result<()> {
        assert!(!project.is_empty() && run > 0);
        Ok(())
    }
}

type Spending<'a> = dyn Fn(u64, &[u64]) -> Result<[symbiote_core::share::Spent; 2]> + Sync + 'a;

pub struct Options<'a> {
    pub servers: [usize; symbiote_core::schedule::POOLS],
    pub flow: Option<std::cell::OnceCell<Flow>>,
    pub can_ask: bool,
    pub checks: Option<bool>,
    pub only_proofs: bool,
    pub rechecks: bool,
    pub urgent_only: bool,
    pub only_requested: bool,
    pub pile_clock: fn() -> Result<u64>,
    pub turn: Option<symbiote_core::Stage>,
    pub grants: &'a [Grant],
    pub spent: &'a Spending<'a>,
    pub hunts: Hunts,
    pub hunts_per_day: u32,
    pub runtime: Option<Runtime>,
    pub stop: &'a (dyn Fn() -> bool + Sync),
}

#[derive(Serialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Reserved { id: u64, path: String },
    Dispatch { id: u64, action: Action },
    Finished { run: Box<Record> },
}

pub struct Controller<'a> {
    pub repo: &'a Repo,
    pub options: Options<'a>,
    pub emit: &'a mut dyn FnMut(Event),
}
