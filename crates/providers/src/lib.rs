mod boat;
pub mod budget;
pub mod github;
mod inference;
mod pricing;
pub mod seeds;
mod verdict;

pub use boat::{Boat, Sandbox};
pub use inference::{Boundless, Model, check_key};

use anyhow::{Result, bail};
use symbiote_core::{Reply, Step};
use symbiote_engine::{Plan, Snapshot, Workers};

pub struct Team<M, S> {
    pub model: M,
    pub sandbox: S,
}

impl<M: Model, S: Sandbox> Workers for Team<M, S> {
    fn choose(
        &mut self,
        options: &[symbiote_engine::Choice],
        meter: &mut symbiote_engine::Meter,
    ) -> Result<symbiote_engine::Runtime> {
        inference::choose(&mut self.model, options, meter)
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        meter: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
        match step {
            Step::Baseline | Step::Prove(_) | Step::Verify(_) => {
                boat::check(&mut self.sandbox, step, plan, snapshot, meter)
            }
            Step::Hunt | Step::Judge(_) | Step::Repair(_) | Step::Review(_) => {
                inference::ask(&mut self.model, step, plan, snapshot, meter)
            }
            _ => bail!("no worker for terminal step"),
        }
    }
}
