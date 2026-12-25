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
pub use verification::{check as check_sandbox, known_failures};

use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::cell::RefCell;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use symbiote_core::{Candidate, Claim, Edit, Reply, Step};
use symbiote_engine::{BudgetStop, Plan, Sheet, Snapshot, Work, Workers, now_ms};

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
    sheet: &mut Sheet,
) -> Result<Reply> {
    if matches!(step, Step::Baseline | Step::Prove(_) | Step::Verify(_)) {
        return verification::check(sandbox, step, plan, snapshot, sheet);
    }
    let place = (plan, snapshot);
    let sandbox = RefCell::new(sandbox);
    let bench = bench(&sandbox, place);
    let Step::Repair(proof) = step else {
        return inference::ask(model, step, place, sheet, Some(&bench), untried);
    };
    let trial = |model: &mut M, (edit, is_first): (&Edit, bool), sheet: &mut Sheet| {
        let candidate = Candidate {
            proof: proof.clone(),
            edit: edit.clone(),
        };
        let draft = (candidate, is_first);
        reviewed_trial(model, *sandbox.borrow_mut(), place, draft, sheet)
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

fn untried<M>(_: &mut M, _: (&Edit, bool), _: &mut Sheet) -> Result<Option<Value>> {
    bail!("only a repair is tried")
}

fn reviewed_trial<M: ModelProvider, S: Sandbox>(
    model: &mut M,
    sandbox: &mut S,
    (plan, snapshot): (&Plan, &Snapshot),
    (candidate, is_first): (Candidate, bool),
    sheet: &mut Sheet,
) -> Result<Option<Value>> {
    let spare = snapshot.twin(plan)?;
    assert_ne!(spare.path(), snapshot.path());
    let author = sheet.meter.model.clone();
    assert!(author.is_some());
    let mut review = Sheet {
        exclude_models: sheet.exclude_models.iter().cloned().chain(author).collect(),
        panel: std::mem::take(&mut sheet.panel),
        origin: sheet.origin.clone(),
        ..Default::default()
    };
    let moot = AtomicFlag::default();
    let step = Step::Review(candidate.clone());
    let patience = if is_first {
        sandbox.patience()
    } else {
        PATIENCE_MAX
    };
    let (running, trial) = mpsc::sync_channel(1);
    let mut problem = None;
    let (tried, reply) = model.run_parallel(
        |_| {
            let tried = verification::trial(sandbox, (plan, &spare), &candidate, sheet);
            let settled = matches!(tried, Ok(None)) && sheet.ahead.is_some();
            moot.store(!settled, Ordering::Relaxed);
            drop(running);
            problem = tried?;
            Ok(None)
        },
        |model| {
            model.cancel_on(moot.clone());
            ensure!(outlived(trial, patience, &moot), BudgetStop("cancelled"));
            let ask =
                |m: &mut Sheet| inference::ask(model, &step, (plan, snapshot), m, None, untried);
            timed(&mut review, ask).map(Some)
        },
    );
    if let Some(Ok(Some(reply))) = reply
        && !moot.load(Ordering::Relaxed)
        && let Some(verified) = &mut sheet.ahead
    {
        verified.1.ahead = Some(Box::new((reply, review)));
    } else {
        sheet.discard(review);
    }
    tried?;
    assert!(problem.is_none() || sheet.ahead.is_none());
    Ok(problem)
}

fn outlived(trial: Receiver<Infallible>, patience: Duration, moot: &AtomicBool) -> bool {
    assert!(patience <= PATIENCE_MAX);
    let news = trial.recv_timeout(patience);
    assert!(news.is_err());
    !moot.load(Ordering::Relaxed)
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
    fn execute_both(
        &mut self,
        plan: &Plan,
        (judge, source, sheet): Work<'_>,
        (repair, spare, spent): Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        assert!(matches!(judge, Step::Judge(_)));
        assert!(matches!(repair, Step::Repair(_)));
        assert_ne!(source.path(), spare.path());
        let moot = AtomicFlag::default();
        let sandbox = &mut self.sandbox;
        sheet.moot = Some(moot.clone());
        let own = |(hunter, _): &(String, Value)| hunter == inference::writers(plan)[0];
        spent.thread = sheet.thread.take().filter(own);
        let verdict = |model: &mut M| {
            let ask =
                |m: &mut Sheet| inference::ask(model, judge, (plan, source), m, None, untried);
            let reply = timed(sheet, ask);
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
        assert!(stopped || matches!(verdict, Ok(Reply::Judge(true))));
        (verdict, ahead.filter(|reply| reply.is_ok() || !stopped))
    }
    fn ask_on(
        &mut self,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
        claim: &Claim,
    ) -> Result<()> {
        assert!(sheet.meter.model.is_some());
        assert!(sheet.meter.calls.is_empty());
        let sandbox = RefCell::new(&mut self.sandbox);
        let bench = bench(&sandbox, (plan, snapshot));
        inference::leads(
            &mut self.model,
            (plan, snapshot),
            sheet,
            Some(&bench),
            claim,
        )
    }
}
