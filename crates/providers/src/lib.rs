mod advisory;
pub mod boundless;
pub mod budget;
pub mod catalog;
mod desk;
pub mod factory;
pub mod github;
pub mod idle;
mod inference;
pub mod machine;
pub mod model;
pub mod replay;
pub mod sandbox;
mod seeds;
mod settings;
pub mod shadow;
pub mod update;
mod verification;

pub use inference::extract_json;
pub use model::ModelProvider as Model;
pub use model::{ModelProvider, Request, Response};
pub use sandbox::{Capacity, Sandbox};
pub use symbiote_engine::Probe;
pub use verification::{check as check_sandbox, known_failures, reach};

use anyhow::Result;
use symbiote_core::{Reply, Step};
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::{Plan, Sheet, Snapshot, Workers};

pub struct Team<M, S> {
    pub model: M,
    pub sandbox: S,
}

pub struct Updating<M, S, A> {
    pub team: Team<M, S>,
    pub source: A,
}

impl<M: ModelProvider, S: Sandbox, A: AdvisorySource> Workers for Updating<M, S, A> {
    fn models(&self) -> &'static [&'static str] {
        self.team.models()
    }
    fn need(&self) -> f64 {
        let need = self.team.need();
        assert!(need >= -1.0);
        assert!(need <= 1.0);
        need
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        assert!(!plan.target.is_empty());
        assert_eq!(plan.recipe.probe_path, snapshot.probe_path);
        if let Step::Prove(claim) = step
            && plan.update.is_some()
        {
            let place = (plan, snapshot);
            return update::prove(&mut self.team.sandbox, &mut self.source, place, claim);
        }
        self.team.execute(step, plan, snapshot, sheet)
    }

    fn tidy(&self, project: &str, run: u64) -> Result<()> {
        assert!(!project.is_empty());
        assert!(run > 0);
        self.team.tidy(project, run)
    }
}

impl<M: ModelProvider, S: Sandbox> Workers for Team<M, S> {
    fn models(&self) -> &'static [&'static str] {
        catalog::MODELS
    }
    fn need(&self) -> f64 {
        let need = self.model.need();
        assert!(need >= -1.0);
        assert!(need <= 1.0);
        need
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let place = (plan, snapshot);
        assert!(!plan.target.is_empty());
        if !step.is_front() || matches!(step, Step::Simulate(_)) {
            self.sandbox.prepare(plan, snapshot)?;
        }
        match step {
            Step::Baseline | Step::Prove(_) | Step::Verify(_) => {
                verification::check(&mut self.sandbox, step, plan, snapshot, sheet)
            }
            Step::Simulate(slice) => seeds::simulate(&mut self.sandbox, slice, place),
            _ => {
                assert!(step.action().is_some_and(|action| !action.is_free()));
                let place = (plan, snapshot, self.sandbox.machine());
                inference::ask(&mut self.model, step, place, sheet)
            }
        }
    }

    fn tidy(&self, project: &str, run: u64) -> Result<()> {
        assert!(!project.is_empty());
        machine::tidy(self.sandbox.machine(), project, Some(run))
    }
}
