mod advisory;
mod boat;
pub mod boundless;
pub mod budget;
pub mod catalog;
mod e2b;
pub mod factory;
pub mod github;
mod inference;
pub mod model;
pub mod sandbox;
pub mod seeds;
mod verification;

pub use inference::extract_json;
pub use model::ModelProvider as Model;
pub use model::{ModelProvider, Request, Response};
pub use sandbox::{Capacity, Sandbox};
pub use symbiote_engine::Probe;
pub use verification::check as check_sandbox;

use anyhow::{Result, bail};
use symbiote_core::{Reply, Step};
use symbiote_engine::{Meter, Plan, Snapshot, Workers};

pub struct Team<M, S> {
    pub model: M,
    pub sandbox: S,
}

fn execute_with<M: ModelProvider, S: Sandbox>(
    model: &mut M,
    sandbox: &mut S,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut Meter,
) -> Result<Reply> {
    if matches!(step, Step::Baseline | Step::Prove(_) | Step::Verify(_)) {
        return verification::check(sandbox, step, plan, snapshot, meter);
    }
    inference::ask(model, step, plan, snapshot, meter, |edit, meter| {
        let Step::Repair(proof) = step else {
            bail!("only a repair is tried");
        };
        verification::trial(sandbox, plan, snapshot, (proof, edit), meter)
    })
}

impl<M: ModelProvider, S: Sandbox> Workers for Team<M, S> {
    fn hunters(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (catalog::HUNTERS_BREAK, catalog::HUNTERS_GUARDS)
    }
    fn choose(
        &mut self,
        options: &[symbiote_engine::Choice],
        meter: &mut Meter,
    ) -> Result<symbiote_engine::Runtime> {
        inference::choose(&mut self.model, options, meter)
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        meter: &mut Meter,
    ) -> Result<Reply> {
        execute_with(
            &mut self.model,
            &mut self.sandbox,
            step,
            plan,
            snapshot,
            meter,
        )
    }
}
