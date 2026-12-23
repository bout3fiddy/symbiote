pub mod acceptance;
pub mod advisory;
mod git;
mod handover;
mod journal;
mod learning;
pub mod lockfiles;
pub mod mutant;
mod report;
mod round;
pub use journal::{Check, Meter, Trace};
pub use learning::{Guidance, bounded};
mod remote;
pub use remote::{Access, Connection, attached, connect, storage_home};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Probe, Recipe, Runtime};
pub use project::{Inventory, SOURCE_BYTES_MAX};
pub const PROBE_BYTES_MAX: usize = 32 * 1024;
mod state;

pub use git::{Base, Repo};
pub use journal::now as now_ms;
pub use project::{Patch, Plan, RUNNER, Snapshot, probe_isolates_suite};
pub use state::{Proposal, ProvenBug, Record, SiblingSeed, SimClaim, State, Ticket, atomic};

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

pub type Work<'a> = (&'a Step, &'a Snapshot, &'a mut Meter);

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
        meter: &mut Meter,
    ) -> Result<Reply>;
    fn execute_both(
        &mut self,
        plan: &Plan,
        (step, snapshot, meter): Work<'_>,
        _: Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        (self.execute(step, plan, snapshot, meter), None)
    }
    fn ask_on(&mut self, _: &Plan, _: &Snapshot, _: &mut Meter) {}
}

pub struct Options {
    pub github: Option<acceptance::Preflight>,
    pub day: u64,
    pub rounds_per_day: u32,
    pub auto_land: bool,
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

impl Controller<'_> {
    fn intent(&mut self, state: &mut State, ticket: &Ticket, action: Action) -> Result<()> {
        let (lens, model) = state
            .active
            .as_ref()
            .map(|a| (a.lens, a.model.clone()))
            .unwrap_or((None, None));
        assert!(
            state
                .active
                .as_ref()
                .is_none_or(|a| a.ticket.id == ticket.id)
        );
        assert!(ticket.id <= state.sequence);
        state.begin_with(self.repo, ticket, action, lens, model)?;
        assert_eq!(state.active.as_ref().map(|a| a.action), Some(action));
        (self.emit)(Event::Dispatch {
            id: ticket.id,
            action,
        });
        Ok(())
    }

    fn publish(
        &mut self,
        state: &mut State,
        ticket: &mut Ticket,
        plan: &Plan,
        snapshot: &Snapshot,
        candidate: &Candidate,
    ) -> Result<Outcome> {
        assert!(ticket.proposal.is_none());
        assert_eq!(ticket.target, plan.target);
        assert_eq!(ticket.base, plan.base);
        assert_eq!(
            state.active.as_ref().map(|a| a.action),
            Some(Action::Publish)
        );
        let changes = snapshot
            .changes(plan, candidate)
            .context("edit no longer matches")?;
        assert!(!changes.is_empty());
        assert!(changes.len() <= plan.max_files + usize::from(plan.retain_regression));
        let paths = changes.iter().map(|p| p.path.clone()).collect();
        let result = self.repo.publish(&plan.base, changes, ticket.id);
        self.repo
            .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
        let (branch, commit) = result?;
        ticket.proposal = Some(Proposal {
            title: candidate.proof.claim.title.clone(),
            branch,
            commit: commit.clone(),
        });
        let mut clean_suite = false;
        self.repo.update_trace(ticket, |trace| {
            clean_suite = trace.clean_suite();
            trace.changed = paths;
            trace.seal = Some(acceptance::seal(ticket, candidate, trace)?);
            Ok(())
        })?;
        if plan.proposals_only || !clean_suite || (self.options.stop)() || !self.options.auto_land {
            return Ok(Outcome::Ready);
        }
        if self.repo.base()? != plan.base || !self.repo.upstream_current()? {
            return Ok(Outcome::Stale);
        }
        if !self.repo.clean()? {
            return Ok(Outcome::Ready);
        }
        assert!(self.options.auto_land && self.options.github.is_none());
        assert!(clean_suite);
        assert!(!plan.proposals_only);
        self.intent(state, ticket, Action::Land)?;
        let result = self.repo.land(&plan.base, &commit);
        self.repo
            .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
        result?;
        let _ = self.repo.record_simulation_mutant(&commit);
        Ok(Outcome::Landed)
    }
}
