pub mod acceptance;
pub mod advisory;
mod git;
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
use std::path::Path;
use std::process::Command;
use symbiote_core::{
    Action, Candidate, Decision, Disposition, Limit, Outcome, Reply, Step, decide,
};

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

    pub fn unconfirmed(error: anyhow::Error) -> anyhow::Error {
        error
            .context(Self("unconfirmed inference"))
            .context(UnknownCharge)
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
}

pub struct Options<'a> {
    pub github: Option<acceptance::Preflight>,
    pub day: u64,
    pub rounds_per_day: u32,
    pub auto_land: bool,
    pub runtime: Option<Runtime>,
    pub agent: Option<&'a Path>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: u64,
    decision: Decision,
}

fn consult(
    root: &Path,
    exe: &Path,
    ticket: &Ticket,
    candidate: &Candidate,
    plan: &Plan,
) -> Result<Decision> {
    assert!(ticket.proposal.is_some());
    assert_eq!(ticket.base, plan.base);
    assert_eq!(ticket.target, plan.target);
    let payload = serde_json::json!({
        "version":1,"event":"proposal","run":ticket,"candidate":candidate,
        "companions":plan.companions.iter().map(|f|&f.path).collect::<Vec<_>>(),
        "guidance":plan.advice
    });
    let bytes = process::run(
        process::untrusted(Command::new(exe).current_dir(root)),
        serde_json::to_vec(&payload)?,
        4096,
        120,
    )?;
    let answer: Answer = serde_json::from_slice(&bytes)
        .context("expected {\"id\":number,\"decision\":\"land|hold|decline\"}")?;
    ensure!(answer.id == ticket.id, "agent returned the wrong run id");
    Ok(answer.decision)
}

pub struct Controller<'a> {
    pub repo: &'a Repo,
    pub options: Options<'a>,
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
        if plan.proposals_only
            || !clean_suite
            || (self.options.stop)()
            || self.options.github.is_some()
        {
            return Ok(Outcome::Ready);
        }
        let answer = self.consult_agent(state, ticket, plan, candidate)?;
        let live = self.repo.base()? == plan.base && self.repo.upstream_current()?;
        let clean = self.options.auto_land && !(self.options.stop)() && self.repo.clean()?;
        Ok(match decide(self.options.auto_land, answer, live, clean) {
            Disposition::Branch => Outcome::Ready,
            Disposition::Decline => Outcome::Declined,
            Disposition::Stale => Outcome::Stale,
            Disposition::FastForward => {
                assert!(self.options.auto_land);
                assert!(clean_suite);
                assert!(!plan.proposals_only);
                assert!(live);
                assert!(clean);
                self.intent(state, ticket, Action::Land)?;
                let result = self.repo.land(&plan.base, &commit);
                self.repo
                    .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
                result?;
                let _ = self.repo.record_simulation_mutant(&commit);
                Outcome::Landed
            }
        })
    }

    fn consult_agent(
        &mut self,
        state: &mut State,
        ticket: &Ticket,
        plan: &Plan,
        candidate: &Candidate,
    ) -> Result<Option<Decision>> {
        assert!(self.options.github.is_none());
        assert!(ticket.proposal.is_some());
        if let Some(exe) = self.options.agent {
            self.intent(state, ticket, Action::Consult)?;
            let answer = consult(&self.repo.root, exe, ticket, candidate, plan);
            let meter = Meter {
                reason: answer
                    .as_ref()
                    .ok()
                    .map(|d| format!("{d:?}").to_lowercase()),
                ..Default::default()
            };
            self.repo
                .measured(ticket, meter, answer.as_ref().map(|_| None))?;
            answer.map(Some)
        } else {
            Ok(None)
        }
    }
}
