mod git;
mod journal;
mod learning;
mod report;
pub use journal::{Check, Meter, Trace};
pub use learning::Guidance;
mod remote;
pub use remote::{Access, Connection, connect};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Recipe, Runtime};
pub use project::Inventory;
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
}

pub struct Options<'a> {
    pub day: u64,
    pub rounds_per_day: u32,
    pub auto_land: bool,
    pub runtime: Option<Runtime>,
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

fn consult(
    root: &Path,
    exe: &Path,
    ticket: &Ticket,
    candidate: &Candidate,
    plan: &Plan,
) -> Result<Decision> {
    let payload = serde_json::json!({"version":1,"event":"proposal","run":ticket,"candidate":candidate,"companions":plan.companions.iter().map(|f|&f.path).collect::<Vec<_>>(),"guidance":plan.advice});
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
        self.repo.refresh()?;
        let inventory = self.repo.discover(self.options.runtime)?;
        ensure!(
            !inventory.is_harness,
            "self-repair of the harness is disabled"
        );
        ensure!(
            !(self.options.auto_land && inventory.guidance.proposals_only),
            "policy requires proposals only"
        );
        state.sequence = state.sequence.checked_add(1).context("run id exhausted")?;
        let id = state.sequence;
        let mut ticket = Ticket {
            id,
            base: inventory.base.clone(),
            target: String::new(),
            proposal: None,
        };
        let runtime = if let Some(rt) = inventory.selection(&state) {
            rt
        } else {
            self.intent(&mut state, &ticket, Action::Discover)?;
            let mut meter = Meter::default();
            let result = workers.choose(&inventory.choices, &mut meter);
            self.repo
                .measured(&ticket, meter, result.as_ref().map(|_| None))?;
            result?
        };
        let plan = self
            .repo
            .plan(inventory, runtime, &state.revision, state.cursor)?;
        let snapshot = self.repo.snapshot(&plan)?;
        if plan.reset_visits {
            state.visited.clear();
        }
        state.visited.insert(plan.visit);
        state.revision = plan.key();
        state.cursor = (plan.cursor + 1) % plan.targets;
        ticket.target.clone_from(&plan.target);
        state.active = Some(state::Intent {
            ticket: ticket.clone(),
            action: Action::Plan,
        });
        self.repo.save(&state)?;
        self.repo.update_trace(&ticket, |trace| {
            trace.planned(
                &ticket,
                &plan,
                state.baseline == plan.key() && plan.guards.is_empty(),
            );
            Ok(())
        })?;
        let mut step = if state.baseline == plan.key() && plan.guards.is_empty() {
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
            let mut meter = Meter::default();
            let mut result = workers.execute(&step, &plan, &snapshot, &mut meter);
            if let Ok(Reply::Hunt(Some(claim))) = &result
                && let Some(other) = plan
                    .blocked
                    .get(&journal::fingerprint(&plan.target, &claim.probe))
            {
                meter.reason = Some(format!("same_as_{other}"));
                result = Ok(Reply::KnownFinding);
            }
            self.repo
                .measured(&ticket, meter, result.as_ref().map(Some))?;
            let reply = result.with_context(|| {
                format!("run {id} interrupted during {action:?}. Inspect symbiote status before restarting")
            })?;
            if matches!(reply, Reply::Baseline(true)) {
                state.baseline = plan.key();
            }
            step = step
                .advance(reply)
                .map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
            let evidence = match &step {
                Step::Prove(claim) => Some(serde_json::json!({"run":ticket,"claim":claim})),
                Step::Judge(proof) => Some(serde_json::json!({"run":ticket,"proof":proof})),
                Step::Verify(candidate) => {
                    Some(serde_json::json!({"run":ticket,"candidate":candidate}))
                }
                _ => None,
            };
            if let Some(value) = evidence {
                state::atomic(
                    &self.repo.state_dir,
                    &format!("proof-{id}.json"),
                    &serde_json::to_vec_pretty(&value)?,
                )?;
            }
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
        let changes = snapshot
            .patched(plan, &candidate.edit)
            .context("edit no longer matches")?;
        let result = self.repo.publish(&plan.base, changes, ticket.id);
        self.repo
            .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
        let (branch, commit) = result?;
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
            Some(answer?)
        } else {
            None
        };
        let live = self.repo.base()? == plan.base && self.repo.upstream_current()?;
        let clean = self.options.auto_land && !(self.options.stop)() && self.repo.clean()?;
        Ok(match decide(self.options.auto_land, answer, live, clean) {
            Disposition::Branch => Outcome::Ready,
            Disposition::Decline => Outcome::Declined,
            Disposition::Stale => Outcome::Stale,
            Disposition::FastForward => {
                self.intent(state, ticket, Action::Land)?;
                let result = self.repo.land(&plan.base, &commit);
                self.repo
                    .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
                result?;
                Outcome::Landed
            }
        })
    }
}
