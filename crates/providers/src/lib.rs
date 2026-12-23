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

use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use symbiote_core::{Candidate, Edit, Reply, Step};
use symbiote_engine::{BudgetStop, Meter, Plan, Snapshot, Work, Workers};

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
    let Step::Repair(proof) = step else {
        return inference::ask(model, step, plan, snapshot, meter, untried);
    };
    inference::ask(model, step, plan, snapshot, meter, |model, edit, meter| {
        let candidate = Candidate {
            proof: proof.clone(),
            edit: edit.clone(),
        };
        if meter.fast {
            return reviewed_trial(model, sandbox, (plan, snapshot), candidate, meter);
        }
        verification::trial(sandbox, (plan, snapshot), &candidate, meter)
    })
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
        fast: true,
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
            let ask = |m: &mut Meter| inference::ask(model, &step, plan, snapshot, m, untried);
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
        let mut more = Meter {
            thread: meter.thread.take(),
            ..Default::default()
        };
        let own = |(hunter, _): &(String, Value)| hunter == catalog::author(plan.knobs.writers[0]);
        spent.thread = more.thread.clone().filter(own);
        let mut verdict = |model: &mut M| {
            let ask = |m: &mut Meter| inference::ask(model, judge, plan, source, m, untried);
            let reply = timed(meter, ask);
            let approved = matches!(reply, Ok(Reply::Judge(true)));
            moot.fetch_or(!approved, Ordering::Relaxed);
            reply
        };
        let (verdict, ahead) = self.model.run_parallel(
            |model| {
                let leads = |model: &mut M| inference::leads(model, plan, source, &mut more);
                model.run_parallel(&mut verdict, leads).0
            },
            |model| {
                model.cancel_on(moot.clone());
                timed(spent, |m| {
                    execute_with(model, sandbox, repair, plan, spare, m)
                })
            },
        );
        meter.calls.append(&mut more.calls);
        meter.leads = more.leads;
        let stopped = moot.load(Ordering::Relaxed);
        (verdict, ahead.filter(|reply| reply.is_ok() || !stopped))
    }
}
