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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use symbiote_core::{Reply, Step};
use symbiote_engine::{Meter, Plan, Snapshot, Work, Workers};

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

fn timed(meter: &mut Meter, work: impl FnOnce(&mut Meter) -> Result<Reply>) -> Result<Reply> {
    assert!(meter.duration_ms.is_none());
    let started = std::time::Instant::now();
    let reply = work(meter);
    meter.duration_ms = u64::try_from(started.elapsed().as_millis()).ok();
    assert!(meter.duration_ms.is_some());
    reply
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
    fn execute_both(
        &mut self,
        plan: &Plan,
        (judge, source, meter): Work<'_>,
        (repair, spare, spent): Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        assert!(matches!(judge, Step::Judge(_)));
        assert!(matches!(repair, Step::Repair(_)));
        assert_ne!(source.path(), spare.path());
        let moot = Arc::new(AtomicBool::new(false));
        let sandbox = &mut self.sandbox;
        self.model.run_parallel(
            |model| {
                let untried = |_: &_, _: &mut _| bail!("only a repair is tried");
                let ask = |m: &mut Meter| inference::ask(model, judge, plan, source, m, untried);
                let reply = timed(meter, ask);
                let approved = matches!(reply, Ok(Reply::Judge(true)));
                moot.store(!approved, Ordering::Relaxed);
                reply
            },
            |model| {
                model.cancel_on(moot.clone());
                timed(spent, |m| {
                    execute_with(model, sandbox, repair, plan, spare, m)
                })
            },
        )
    }
}
