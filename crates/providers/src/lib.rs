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
pub mod triage;
mod verification;

pub use inference::extract_json;
pub use model::ModelProvider as Model;
pub use model::{ModelProvider, Request, Response};
pub use sandbox::{Capacity, Sandbox};
pub use symbiote_engine::Probe;
pub use triage::{NoTriage, Triage};
pub use verification::check as check_sandbox;

use anyhow::{Result, bail};
use serde_json::json;
use symbiote_core::triage::{RepairTier, route_repair, veto_patch};
use symbiote_core::{Edit, Reply, Step};
use symbiote_engine::{Plan, Snapshot, Workers};

pub struct Team<M, S> {
    pub model: M,
    pub sandbox: S,
}

pub struct TriagedTeam<M, S, T> {
    pub model: M,
    pub sandbox: S,
    pub triage: T,
}

fn diff_summary(edit: &Edit) -> String {
    let mut out = String::new();
    if !edit.before.is_empty() || !edit.after.is_empty() {
        out.push_str(&format!("-{}\n+{}\n", edit.before, edit.after));
    }
    for c in edit.companions.iter().chain(&edit.additional) {
        out.push_str(&format!("slot {}:\n-{}\n+{}\n", c.slot, c.before, c.after));
    }
    for f in &edit.files {
        out.push_str(&format!(
            "catalog {}:\n-{}\n+{}\n",
            f.catalog_slot, f.before, f.after
        ));
    }
    out
}

fn execute_with<M: ModelProvider, S: Sandbox, T: Triage>(
    model: &mut M,
    sandbox: &mut S,
    triage: &mut T,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut symbiote_engine::Meter,
) -> Result<Reply> {
    match step {
        Step::Baseline | Step::Prove(_) | Step::Verify(_) => {
            verification::check(sandbox, step, plan, snapshot, meter)
        }
        Step::Repair(proof) => {
            let first = inference::ask_with_triage(model, triage, step, plan, snapshot, meter)?;
            let Reply::Repair(Some(mut edit)) = first else {
                return Ok(first);
            };
            let diff = diff_summary(&edit);
            if let Some(scores) = triage.screen_patch(&plan.target, &diff)
                && let Some(veto) = veto_patch(scores)
            {
                meter.correction = Some(json!({"triage_veto": veto, "prior_edit": edit}));
                let retried =
                    inference::ask_with_triage(model, triage, step, plan, snapshot, meter)?;
                let Reply::Repair(Some(mended)) = retried else {
                    return Ok(retried);
                };
                edit = mended;
            } else if meter.model.as_deref() == Some(catalog::FIXER)
                && let Some((c, s)) =
                    triage.score_repair(&plan.target, &proof.claim.title, Some(&diff))
                && route_repair(c, s) == RepairTier::Heavy
            {
                meter.model = Some(catalog::SECOND.into());
                meter.correction = Some(json!({"triage_escalate": true, "prior_edit": edit}));
                let escalated =
                    inference::ask_with_triage(model, triage, step, plan, snapshot, meter)?;
                let Reply::Repair(Some(upgraded)) = escalated else {
                    return Ok(escalated);
                };
                edit = upgraded;
            }
            if let Some(diag) =
                verification::quick_check(sandbox, plan, snapshot, proof, &edit, meter)?
            {
                meter.correction = Some(diag);
                return inference::ask_with_triage(model, triage, step, plan, snapshot, meter);
            }
            Ok(Reply::Repair(Some(edit)))
        }
        Step::Hunt | Step::Judge(_) | Step::Review(_) => {
            inference::ask_with_triage(model, triage, step, plan, snapshot, meter)
        }
        _ => bail!("no worker for terminal step"),
    }
}

impl<M: ModelProvider, S: Sandbox> Workers for Team<M, S> {
    fn hunters(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (catalog::HUNTERS_BREAK, catalog::HUNTERS_GUARDS)
    }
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
        execute_with(
            &mut self.model,
            &mut self.sandbox,
            &mut NoTriage,
            step,
            plan,
            snapshot,
            meter,
        )
    }
}

impl<M: ModelProvider, S: Sandbox, T: Triage> Workers for TriagedTeam<M, S, T> {
    fn hunters(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (catalog::HUNTERS_BREAK, catalog::HUNTERS_GUARDS)
    }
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
        execute_with(
            &mut self.model,
            &mut self.sandbox,
            &mut self.triage,
            step,
            plan,
            snapshot,
            meter,
        )
    }
}
