use crate::acceptance::{Receipt, sha, validate};
use crate::{Record, Repo, round::clipped};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use symbiote_core::{Outcome, accept::Gate};

const NOTE_BYTES_MAX: usize = 1200;
const ATTACHED: &str = "pass the path or URL it is attached to, often the origin URL";

impl Repo {
    pub fn next(&self, now_ms: u64) -> Result<Option<Value>> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        ensure!(state.sequence > 0, "Symbiote never hunted here, {ATTACHED}");
        let Some(id) = state.waiting.take(now_ms) else {
            return Ok(None);
        };
        assert!(state.waiting.contains(id));
        assert!(state.open_fixes().all(|job| job.id != id));
        self.save(&state)?;
        let run = self.inspect(id, true)?;
        let candidate = &run["evidence"]["candidate"];
        let trace = self.trace(id)?.context("missing trace")?;
        validate(&trace, candidate)?;
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        assert!(trace.run.proposal.is_some());
        Ok(Some(json!({
            "id": id, "title": trace.title, "target": trace.run.target,
            "changed": trace.changed, "base": trace.run.base, "proposal": trace.run.proposal,
            "checkout": self.root, "clean_suite": trace.clean_suite(), "proof": candidate["proof"],
        })))
    }

    pub fn land_latest(&self) -> Result<Option<Record>> {
        let latest = self.state()?.waiting.ids().next_back();
        let landed = latest.map(|id| self.land_run(id)).transpose()?;
        assert_eq!(landed.as_ref().map(|run| run.ticket.id), latest);
        Ok(landed)
    }

    pub fn done(&self, id: u64, merged: Option<&str>, why: Option<&str>) -> Result<Record> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        ensure!(state.waiting.contains(id), "fix {id} is not waiting");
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
        let ticket = self.trace(id)?.context("missing trace")?.run;
        assert_eq!(ticket.id, id);
        assert!(ticket.proposal.is_some());
        self.update_trace(&ticket, |trace| {
            trace.delivery = Some(Receipt {
                repository: self.root.display().to_string(),
                merged: merged.map(str::to_owned),
                gate: Gate::Missing,
                outcome,
                note,
            });
            Ok(())
        })?;
        let record = state.finish(self, ticket, outcome)?;
        assert!(!state.waiting.contains(id));
        assert_eq!(record.outcome, outcome);
        Ok(record)
    }
}
