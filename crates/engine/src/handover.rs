use crate::acceptance::{Receipt, sha, validate};
use crate::{Inventory, Record, Repo, Ticket, round::clipped};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use symbiote_core::{Action, Outcome, accept::Gate};

const NOTE_BYTES_MAX: usize = 1200;
const ATTACHED: &str = "pass the path or URL it is attached to, often the origin URL";

impl Repo {
    pub fn next(&self, now_ms: u64) -> Result<Option<Value>> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        ensure!(state.sequence > 0, "Symbiote never hunted here, {ATTACHED}");
        let Some((id, claim)) = state.waiting.take(now_ms) else {
            return Ok(None);
        };
        assert!(state.waiting.is_held(id, Some(claim)));
        assert!(state.open_fixes().all(|job| job.id != id));
        self.save(&state)?;
        let run = self.inspect(id, true)?;
        let candidate = &run["evidence"]["candidate"];
        let trace = self.trace(id)?.context("missing trace")?;
        validate(&trace, candidate)?;
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        assert!(trace.run.proposal.is_some());
        Ok(Some(json!({
            "id": id, "claim": claim, "title": trace.title, "target": trace.run.target,
            "changed": trace.changed, "base": trace.run.base, "proposal": trace.run.proposal,
            "checkout": self.root, "clean_suite": trace.clean_suite(), "proof": candidate["proof"],
        })))
    }

    pub fn land_run(&self, id: u64) -> Result<Record> {
        let _lock = self.lock()?;
        ensure!(
            !self.automatic()?,
            "automatic GitHub delivery requires the configured checks"
        );
        let mut state = self.state()?;
        state.idle()?;
        let inventory = self.discover(None)?;
        ensure!(
            !inventory.guidance.proposals_only,
            "policy requires proposals only"
        );
        let ticket = self.land_ticket(id, &inventory)?;
        assert_eq!(ticket.id, id);
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        ensure!(
            self.base()? == ticket.base,
            "base changed, leaving the proposal on its branch"
        );
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(self.upstream_current()?, "remote branch changed");
        ensure!(ticket.id <= state.sequence, "run outside history");
        state.begin(self, &ticket, Action::Land)?;
        assert_eq!(state.active.as_ref().map(|j| j.action), Some(Action::Land));
        assert!(state.delivery.is_none());
        let result = self.land(&ticket.base, commit);
        self.measured(&ticket, Default::default(), result.as_ref().map(|_| None))?;
        result?;
        let _ = self.record_simulation_mutant(commit);
        state.finish(self, ticket, Outcome::Landed)
    }

    fn land_ticket(&self, id: u64, inventory: &Inventory) -> Result<Ticket> {
        let run = self.trace(id)?.context("missing trace")?;
        assert_eq!(run.run.id, id);
        let info = self.inspect(id, true)?;
        validate(&run, &info["evidence"]["candidate"])?;
        ensure!(run.clean_suite(), "clean project checks required to land");
        let regression = inventory.guidance.retain_regression
            && run
                .runtime
                .zip(run.fingerprint.as_deref())
                .is_some_and(|(rt, hash)| {
                    inventory
                        .regression_path(rt, &run.run.target, hash)
                        .is_some_and(|expected| run.changed.last() == Some(&expected))
                });
        ensure!(
            !run.changed.is_empty()
                && run.changed.len() <= inventory.guidance.max_files + usize::from(regression)
                && run
                    .changed
                    .iter()
                    .enumerate()
                    .all(|(index, p)| inventory.guidance.selected(p)
                        || inventory.guidance.is_hardening(p)
                        || (!inventory.guidance.hardening_paths.is_empty()
                            && run.runtime.is_some_and(|rt| inventory.is_test_path(rt, p))
                            && inventory.guidance.readable(p))
                        || (regression
                            && index + 1 == run.changed.len()
                            && inventory.guidance.permits(p))),
            "repair outside current policy"
        );
        Ok(run.run)
    }

    pub fn land_latest(&self) -> Result<Option<Record>> {
        let latest = self.state()?.waiting.ids().next_back();
        let landed = latest.map(|id| self.land_run(id)).transpose()?;
        assert_eq!(landed.as_ref().map(|run| run.ticket.id), latest);
        Ok(landed)
    }

    pub fn done(
        &self,
        id: u64,
        claim: Option<u64>,
        merged: Option<&str>,
        why: Option<&str>,
    ) -> Result<Record> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        ensure!(state.waiting.contains(id), "fix {id} is not waiting");
        ensure!(
            state.waiting.is_held(id, claim),
            "only the claim that symbiote next gave last can answer for fix {id}"
        );
        assert!(state.open_fixes().all(|job| job.id != id));
        if let Some(commit) = merged {
            ensure!(sha(commit), "expected a full commit id");
            self.refresh()?;
            self.git(&["merge-base", "--is-ancestor", commit, "HEAD"])
                .context("that commit is not on the branch yet")?;
        }
        let note = why.map(|why| clipped(why.trim(), NOTE_BYTES_MAX));
        let told = note.as_ref().is_some_and(|note| !note.is_empty());
        ensure!(merged.is_some() || told, "say why it was turned down");
        let outcome = if merged.is_some() {
            Outcome::Landed
        } else {
            Outcome::Declined
        };
        let receipt = Receipt {
            repository: self.root.display().to_string(),
            merged: merged.map(str::to_owned),
            gate: Gate::Missing,
            own: None,
            outcome,
            note,
        };
        let record = self.close(&mut state, id, &receipt)?;
        assert!(record.ticket.proposal.is_some());
        assert_eq!(record.outcome, outcome);
        Ok(record)
    }
}
