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
mod seeds;
mod settings;
mod verification;

pub use inference::extract_json;
pub use model::ModelProvider as Model;
pub use model::{ModelProvider, Request, Response};
pub use sandbox::{Capacity, Sandbox};
pub use symbiote_engine::Probe;
pub use verification::{check as check_sandbox, known_failures};

use anyhow::Result;
use serde_json::Value;
use std::cell::RefCell;
use symbiote_core::{Claim, Reply, Step};
use symbiote_engine::{Plan, Sheet, Snapshot, Workers};

pub struct Team<M, S> {
    pub model: M,
    pub sandbox: S,
}

fn bench<'a, S: Sandbox>(
    sandbox: &'a RefCell<&mut S>,
    place: (&'a Plan, &'a Snapshot),
) -> impl Fn((Claim, &str)) -> Result<Value> + 'a {
    assert!(!place.0.target.is_empty());
    assert_eq!(place.0.recipe.probe_path, place.1.probe_path);
    move |test| verification::experiment(*sandbox.borrow_mut(), place, test)
}

impl<M: ModelProvider, S: Sandbox> Workers for Team<M, S> {
    fn models(&self) -> &'static [&'static str] {
        catalog::MODELS
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let place = (plan, snapshot);
        match step {
            Step::Baseline | Step::Prove(_) | Step::Verify(_) => {
                verification::check(&mut self.sandbox, step, plan, snapshot, sheet)
            }
            Step::Simulate(slice) => seeds::simulate(&mut self.sandbox, slice, place),
            _ => {
                let sandbox = RefCell::new(&mut self.sandbox);
                let bench = bench(&sandbox, place);
                inference::ask(&mut self.model, step, place, sheet, Some(&bench))
            }
        }
    }
}
