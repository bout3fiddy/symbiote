use crate::acceptance::{Receipt, approval, bugs, close, sha, update_scope, validate};
use crate::database::{Saving, rows};
use crate::line::{self, Progress, Row};
use crate::state::finish;
use crate::{Inventory, Record, Repo, Ticket, journal};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use symbiote_core::accept::{Gate, LEASE_MS};
use symbiote_core::{Outcome, clipped};

const NOTE_BYTES_MAX: usize = 1200;
const ATTACHED: &str = "pass the path or URL it is attached to, often the origin URL";
const FREE: &str = "SELECT record FROM line WHERE kind = 'approval' AND state = 'waiting'
    AND run IS NOT NULL AND after_ms <= ?1 AND body ->> '$.policy' IS NULL ORDER BY id LIMIT 1";

fn hand_out(db: &Saving<'_>, now_ms: u64) -> Result<Option<Row>> {
    let Some(free) = rows::<Row>(db, FREE, [now_ms])?.pop() else {
        return Ok(None);
    };
    let run = free.run.context("missing run")?;
    let row = line::take(db, free.id, run, now_ms)?;
    line::put_back(db, &row, now_ms + LEASE_MS)?;
    assert_eq!((row.id, row.run), (free.id, free.run));
    assert_eq!(row.takes, free.takes + 1);
    assert!(row.after_ms <= now_ms, "handed out to two at once");
    Ok(Some(row))
}

fn waiting(db: &Connection, id: u64) -> Result<Row> {
    let is_free = |row: &Row| row.state == Progress::Waiting && !row.is_delivered();
    let row = approval(db, id)?.filter(is_free);
    let row = row.with_context(|| format!("fix {id} is not waiting"))?;
    assert_eq!(row.run, Some(id));
    assert!(row.outcome.is_none());
    Ok(row)
}

fn answers(db: &Connection, id: u64, claim: Option<u32>) -> Result<Row> {
    let row = waiting(db, id)?;
    ensure!(
        claim.map_or(row.after_ms == 0, |claim| claim == row.takes),
        "only the claim that symbiote next gave last can answer for fix {id}"
    );
    assert!(claim.is_none() || row.takes > 0);
    assert_eq!(row.state, Progress::Waiting);
    Ok(row)
}

impl Repo {
    pub fn next(&self, now_ms: u64) -> Result<Option<Value>> {
        ensure!(
            self.last_run()? > 0,
            "Symbiote never hunted here, {ATTACHED}"
        );
        let Some(row) = self.change(|db| hand_out(db, now_ms))? else {
            return Ok(None);
        };
        let id = row.run.context("missing run")?;
        let run = self.inspect(id, true)?;
        let candidate = &run["evidence"]["candidate"];
        let trace = self.trace(id)?.context("missing trace")?;
        validate(self, &trace, candidate, &self.finders(&trace)?)?;
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        assert!(trace.run.proposal.is_some());
        assert!(row.takes > 0);
        Ok(Some(json!({
            "id": id, "row": row.id, "claim": row.takes, "title": trace.title,
            "target": trace.run.target, "changed": trace.changed, "base": trace.run.base,
            "proposal": trace.run.proposal,
            "checkout": self.root, "clean_suite": trace.clean_suite(), "proof": candidate["proof"],
        })))
    }

    pub fn land_run(&self, id: u64) -> Result<Record> {
        ensure!(
            !self.automatic()?,
            "automatic GitHub delivery requires the configured checks"
        );
        self.idle()?;
        let inventory = self.discover(None)?;
        ensure!(
            !inventory.guidance.proposals_only,
            "policy requires proposals only"
        );
        let ticket = self.land_ticket(id, &inventory)?;
        assert_eq!(ticket.id, id);
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        let is_ahead = self.base()?.head != *commit;
        if is_ahead {
            self.can_land(&ticket.base, commit)?;
        }
        let now_ms = crate::now_ms()?;
        let row = self.change(|db| line::take(db, waiting(db, id)?.id, id, now_ms))?;
        assert!(row.takes > 0 && !row.is_delivered());
        let _still = self.check_local(&row, commit)?;
        if is_ahead && let Err(error) = self.land(commit) {
            self.change(|db| line::put_back(db, &row, 0))?;
            return Err(error);
        }
        let record = self.change(|db| self.landed(db, &row))?;
        assert_eq!((record.ticket.id, record.outcome), (id, Outcome::Landed));
        Ok(record)
    }

    pub(crate) fn landed(&self, db: &Saving<'_>, fix: &Row) -> Result<Record> {
        assert!(!fix.is_delivered());
        assert_eq!(fix.state, Progress::Taken);
        let id = fix.run.context("missing run")?;
        let run = journal::trace(db, id)?.context("missing trace")?.run;
        line::done(db, fix, Outcome::Landed)?;
        assert_eq!(run.id, id);
        finish(db, run, Outcome::Landed)
    }

    fn land_ticket(&self, id: u64, inventory: &Inventory) -> Result<Ticket> {
        let run = self.trace(id)?.context("missing trace")?;
        assert_eq!(run.run.id, id);
        let info = self.inspect(id, true)?;
        validate(
            self,
            &run,
            &info["evidence"]["candidate"],
            &self.finders(&run)?,
        )?;
        assert!(run.run.proposal.is_some());
        ensure!(run.clean_suite(), "clean project checks required to land");
        let guidance = &inventory.guidance;
        let runtime = run.runtime.context("missing runtime")?;
        let tests = self.overruled_for(&run.run)?;
        let is_allowed = |path: &String| {
            let is_named = tests.iter().any(|test| test.path == *path);
            is_named || guidance.selected(path) || inventory.takes_checks(runtime, path)
        };
        let is_few = (1..=guidance.fix_files_max(bugs(&info))).contains(&run.changed.len());
        let is_in = update_scope(&info, guidance, &run.changed)?
            .unwrap_or_else(|| is_few && run.changed.iter().all(is_allowed));
        ensure!(is_in, "repair outside current policy");
        Ok(run.run)
    }

    pub fn latest_approval(&self) -> Result<Option<u64>> {
        let now = crate::now_ms()?;
        let latest = self.approvals()?.into_iter().max_by_key(|row| row.run);
        let due = latest.filter(|row| !row.is_delivered() && row.after_ms <= now);
        assert!(due.as_ref().is_none_or(|row| row.run.is_some()));
        Ok(due.and_then(|row| row.run))
    }

    pub fn land_latest(&self) -> Result<Option<Record>> {
        let latest = self.latest_approval()?;
        assert_ne!(latest, Some(0));
        let landed = latest.map(|id| self.land_run(id)).transpose()?;
        assert_eq!(landed.as_ref().map(|run| run.ticket.id), latest);
        Ok(landed)
    }

    pub fn done(
        &self,
        id: u64,
        claim: Option<u32>,
        merged: Option<&str>,
        why: Option<&str>,
    ) -> Result<Record> {
        let row = self.change(|db| answers(db, id, claim))?;
        if let Some(commit) = merged {
            ensure!(sha(commit), "expected a full commit id");
            self.refresh()?;
            self.git(&["merge-base", "--is-ancestor", commit, "HEAD"])
                .context("that commit is not on the branch yet")?;
            self.check_local(&row, commit)?;
        }
        let note = why.map(|why| clipped(why.trim(), NOTE_BYTES_MAX).to_owned());
        assert!(
            note.as_ref()
                .is_none_or(|note| note.len() <= NOTE_BYTES_MAX)
        );
        let told = note.as_ref().is_some_and(|note| !note.is_empty());
        ensure!(merged.is_some() || told, "say why it was turned down");
        let outcome = if merged.is_some() {
            Outcome::Landed
        } else if self
            .read::<Value>(crate::round::list::CHUNK, [id])?
            .is_empty()
        {
            Outcome::Declined
        } else {
            Outcome::Rejected
        };
        let receipt = self.local_receipt(outcome, merged, note);
        let record = self.change(|db| {
            let row = answers(db, id, claim)?;
            line::withdraw(db, row.id, outcome)?;
            close(db, &row, &receipt)
        })?;
        assert!(record.ticket.proposal.is_some());
        assert_eq!(record.outcome, outcome);
        Ok(record)
    }

    pub(crate) fn local_receipt(
        &self,
        outcome: Outcome,
        merged: Option<&str>,
        note: Option<String>,
    ) -> Receipt {
        assert_eq!(merged.is_some(), outcome == Outcome::Landed);
        assert!(merged.is_none_or(sha));
        Receipt {
            repository: self.root.display().to_string(),
            merged: merged.map(str::to_owned),
            gate: Gate::Missing,
            own: None,
            before: None,
            outcome,
            shared: false,
            is_sent_back: false,
            note,
        }
    }
}
