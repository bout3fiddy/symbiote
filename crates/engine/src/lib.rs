mod git;
pub mod process;
mod project;
mod state;

pub use git::{Base, Repo};
pub use project::{Plan, RUNNER, Snapshot};
pub use state::{Proposal, Record, State, Ticket};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use symbiote_core::{
    Action, Candidate, Decision, Disposition, Limit, Outcome, Reply, Step, decide,
};

pub trait Workers {
    fn execute(&mut self, step: &Step, plan: &Plan, snapshot: &Snapshot) -> Result<Reply>;
}

pub struct Options<'a> {
    pub day: u64,
    pub rounds_per_day: u32,
    pub auto_land: bool,
    pub agent: Option<&'a Path>,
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

fn consult(root: &Path, exe: &Path, ticket: &Ticket, candidate: &Candidate) -> Result<Decision> {
    let payload =
        serde_json::json!({"version":1,"event":"proposal","run":ticket,"candidate":candidate});
    let bytes = process::run(
        Command::new(exe)
            .current_dir(root)
            .env_remove("BOAT_API_KEY")
            .env_remove("BOAT_PRIVATE_KEY"),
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
    pub fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>> {
        let _lock = self.repo.lock()?;
        let mut state = self.repo.state()?;
        state.idle()?;
        let day = self.options.day;
        match state.budget.reserve(day, self.options.rounds_per_day) {
            Ok(()) => {}
            Err(Limit::DailyRounds) => {
                (self.emit)(Event::Budget {
                    day,
                    rounds: state.budget.rounds,
                });
                return Ok(None);
            }
            Err(Limit::ClockMovedBack) => anyhow::bail!("system day precedes the last reservation"),
        }
        let plan = self.repo.plan(&state.revision, state.cursor)?;
        let snapshot = self.repo.snapshot(&plan)?;
        state.sequence = state.sequence.checked_add(1).context("run id exhausted")?;
        state.revision.clone_from(&plan.base.head);
        state.cursor = (plan.cursor + 1) % plan.targets;
        let id = state.sequence;
        let mut ticket = Ticket {
            id,
            base: plan.base.clone(),
            target: plan.target.clone(),
            proposal: None,
        };
        let mut step = if state.baseline == plan.base.head {
            Step::Hunt
        } else {
            Step::Baseline
        };
        (self.emit)(Event::Reserved {
            id,
            path: plan.target.clone(),
        });
        let outcome = loop {
            if let Step::Stop(outcome) = step {
                break outcome;
            }
            if (self.options.stop)() {
                break Outcome::Interrupted;
            }
            if self.repo.base()? != plan.base {
                break Outcome::Stale;
            }
            let action = step.action().context("terminal step")?;
            self.intent(&mut state, &ticket, action)?;
            if let Step::Publish(candidate) = step {
                break self.publish(&mut state, &mut ticket, &plan, &snapshot, &candidate)?;
            }
            let reply = workers.execute(&step, &plan, &snapshot).with_context(|| {
                format!("run {id} interrupted during {action:?}. Inspect symbiote status before restarting")
            })?;
            if matches!(reply, Reply::Baseline(true)) {
                state.baseline.clone_from(&plan.base.head);
            }
            step = step
                .advance(reply)
                .map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
        };
        let record = state.finish(self.repo, ticket, outcome)?;
        (self.emit)(Event::Finished {
            run: record.clone(),
        });
        Ok(Some(record))
    }

    fn intent(&mut self, state: &mut State, ticket: &Ticket, action: Action) -> Result<()> {
        state.begin(self.repo, ticket, action)?;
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
        let source = snapshot
            .patched(&candidate.edit)
            .context("edit no longer matches")?;
        let evidence = serde_json::json!({"run":ticket,"candidate":candidate});
        state::atomic(
            &self.repo.state_dir,
            &format!("proof-{}.json", ticket.id),
            &serde_json::to_vec_pretty(&evidence)?,
        )?;
        let (branch, commit) = self.repo.publish(
            &plan.base,
            &plan.target,
            &plan.mode,
            source.into_bytes(),
            ticket.id,
        )?;
        ticket.proposal = Some(Proposal {
            title: candidate.proof.claim.title.clone(),
            branch,
            commit: commit.clone(),
        });
        if (self.options.stop)() {
            return Ok(Outcome::Ready);
        }
        let answer = if let Some(exe) = self.options.agent {
            self.intent(state, ticket, Action::Consult)?;
            Some(consult(&self.repo.root, exe, ticket, candidate)?)
        } else {
            None
        };
        let live = self.repo.base()? == plan.base;
        let clean = self.options.auto_land && !(self.options.stop)() && self.repo.clean()?;
        Ok(match decide(self.options.auto_land, answer, live, clean) {
            Disposition::Branch => Outcome::Ready,
            Disposition::Decline => Outcome::Declined,
            Disposition::Stale => Outcome::Stale,
            Disposition::FastForward => {
                self.intent(state, ticket, Action::Land)?;
                self.repo.land(&plan.base, &commit)?;
                Outcome::Landed
            }
        })
    }
}
