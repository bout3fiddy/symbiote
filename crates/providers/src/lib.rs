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

use anyhow::{Result, bail};
use serde_json::Value;
use std::cell::RefCell;
use symbiote_core::{Candidate, Claim, Edit, Reply, Step};
use symbiote_engine::{Plan, Sheet, Snapshot, Workers, now_ms};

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
    sheet: &mut Sheet,
) -> Result<Reply> {
    if matches!(step, Step::Baseline | Step::Prove(_) | Step::Verify(_)) {
        return verification::check(sandbox, step, plan, snapshot, sheet);
    }
    let place = (plan, snapshot);
    if let Step::Simulate(slice) = step {
        return seeds::simulate(sandbox, slice, place);
    }
    let sandbox = RefCell::new(sandbox);
    let bench = bench(&sandbox, place);
    let Step::Repair(proof) = step else {
        return inference::ask(model, step, place, sheet, Some(&bench), untried);
    };
    let trial = |edit: &Edit, sheet: &mut Sheet| {
        let candidate = Candidate {
            proof: proof.clone(),
            edit: edit.clone(),
        };
        verification::trial(*sandbox.borrow_mut(), place, &candidate, sheet)
    };
    inference::ask(model, step, place, sheet, Some(&bench), trial)
}

fn bench<'a, S: Sandbox>(
    sandbox: &'a RefCell<&mut S>,
    place: (&'a Plan, &'a Snapshot),
) -> impl Fn(Claim) -> Result<Value> + 'a {
    assert!(!place.0.target.is_empty());
    assert_eq!(place.0.recipe.probe_path, place.1.probe_path);
    move |claim| verification::experiment(*sandbox.borrow_mut(), place, claim)
}

fn untried(_: &Edit, _: &mut Sheet) -> Result<Option<Value>> {
    bail!("only a repair is tried")
}

fn timed(sheet: &mut Sheet, work: impl FnOnce(&mut Sheet) -> Result<Reply>) -> Result<Reply> {
    assert!(sheet.meter.duration_ms.is_none());
    let began = now_ms()?;
    assert!(began > 0);
    let reply = work(sheet);
    let next = sheet.ahead.iter().find_map(|next| next.1.meter.started_ms);
    let ended = next.map_or_else(now_ms, Ok)?;
    sheet.meter.started_ms = Some(began);
    sheet.meter.duration_ms = Some(ended.saturating_sub(began));
    reply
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
        let (model, sandbox) = (&mut self.model, &mut self.sandbox);
        timed(sheet, |sheet| {
            execute_with(model, sandbox, step, plan, snapshot, sheet)
        })
    }
}
