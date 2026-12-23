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
mod settings;
mod verification;

pub use inference::extract_json;
pub use model::ModelProvider as Model;
pub use model::{ModelProvider, Request, Response};
pub use sandbox::{Capacity, Sandbox};
pub use symbiote_engine::Probe;
pub use verification::check as check_sandbox;

use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::cell::RefCell;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use symbiote_core::{Candidate, Claim, Edit, Reply, Step};
use symbiote_engine::{BudgetStop, Meter, Plan, Questions, Snapshot, Work, Workers};

type AtomicFlag = Arc<AtomicBool>;

const PATIENCE_MAX: Duration = Duration::from_secs(60);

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
    let place = (plan, snapshot);
    let sandbox = RefCell::new(sandbox);
    let bench = bench(&sandbox, place);
    let Step::Repair(proof) = step else {
        return inference::ask(model, step, place, meter, Some(&bench), untried);
    };
    let trial = |model: &mut M, edit: &Edit, meter: &mut Meter| {
        let candidate = Candidate {
            proof: proof.clone(),
            edit: edit.clone(),
        };
        reviewed_trial(model, *sandbox.borrow_mut(), place, candidate, meter)
    };
    inference::ask(model, step, place, meter, Some(&bench), trial)
}

fn bench<'a, S: Sandbox>(
    sandbox: &'a RefCell<&mut S>,
    place: (&'a Plan, &'a Snapshot),
) -> impl Fn(Claim) -> Result<Value> + 'a {
    assert!(!place.0.target.is_empty());
    assert_eq!(place.0.recipe.probe_path, place.1.probe_path);
    move |claim| verification::experiment(*sandbox.borrow_mut(), place, claim)
}

fn untried<M>(_: &mut M, _: &Edit, _: &mut Meter) -> Result<Option<Value>> {
    bail!("only a repair is tried")
}

fn reviewed_trial<M: ModelProvider, S: Sandbox>(
    model: &mut M,
    sandbox: &mut S,
    (plan, snapshot): (&Plan, &Snapshot),
    candidate: Candidate,
    meter: &mut Meter,
) -> Result<Option<Value>> {
    let spare = snapshot.twin(plan)?;
    assert_ne!(spare.path(), snapshot.path());
    let author = meter.model.clone();
    assert!(author.is_some());
    let mut review = Meter {
        exclude_models: meter.exclude_models.iter().cloned().chain(author).collect(),
        panel: std::mem::take(&mut meter.panel),
        ..Default::default()
    };
    let moot = AtomicFlag::default();
    let step = Step::Review(candidate.clone());
    let patience = sandbox.patience();
    let (running, trial) = mpsc::sync_channel(1);
    let mut problem = None;
    let (tried, reply) = model.run_parallel(
        |_| {
            let tried = verification::trial(sandbox, (plan, &spare), &candidate, meter);
            let settled = matches!(tried, Ok(None)) && meter.verified.is_some();
            moot.store(!settled, Ordering::Relaxed);
            drop(running);
            problem = tried?;
            Ok(None)
        },
        |model| {
            model.cancel_on(moot.clone());
            ensure!(outlived(trial, patience, &moot), BudgetStop("cancelled"));
            let ask =
                |m: &mut Meter| inference::ask(model, &step, (plan, snapshot), m, None, untried);
            timed(&mut review, ask).map(Some)
        },
    );
    if let Some(Ok(Some(reply))) = reply
        && !moot.load(Ordering::Relaxed)
    {
        meter.reviewed = Some(Box::new((reply, review)));
    } else {
        meter.discard(review);
    }
    tried?;
    assert!(problem.is_none() || meter.reviewed.is_none());
    Ok(problem)
}

fn outlived(trial: Receiver<Infallible>, patience: Duration, moot: &AtomicBool) -> bool {
    assert!(patience <= PATIENCE_MAX);
    let news = trial.recv_timeout(patience);
    assert!(news.is_err());
    !moot.load(Ordering::Relaxed)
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
        let moot = AtomicFlag::default();
        let sandbox = &mut self.sandbox;
        meter.moot = Some(moot.clone());
        let own = |(hunter, _): &(String, Value)| hunter == catalog::author(plan.knobs.writers[0]);
        spent.thread = meter.thread.take().filter(own);
        let verdict = |model: &mut M| {
            let ask =
                |m: &mut Meter| inference::ask(model, judge, (plan, source), m, None, untried);
            let reply = timed(meter, ask);
            let approved = matches!(reply, Ok(Reply::Judge(true)));
            moot.fetch_or(!approved, Ordering::Relaxed);
            reply
        };
        let (verdict, ahead) = self.model.run_parallel(verdict, |model| {
            model.cancel_on(moot.clone());
            timed(spent, |m| {
                execute_with(model, sandbox, repair, plan, spare, m)
            })
        });
        let stopped = moot.load(Ordering::Relaxed);
        (verdict, ahead.filter(|reply| reply.is_ok() || !stopped))
    }
    fn ask_on(&mut self, plan: &Plan, snapshot: &Snapshot, meter: &mut Meter, asked: Questions) {
        assert!(meter.model.is_some());
        assert!(meter.calls.is_empty());
        let sandbox = RefCell::new(&mut self.sandbox);
        let bench = bench(&sandbox, (plan, snapshot));
        let _ = inference::leads(
            &mut self.model,
            (plan, snapshot),
            meter,
            Some(&bench),
            asked,
        );
    }
}
