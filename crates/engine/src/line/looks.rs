use super::basis::{rest, taken};
use super::*;
use crate::{Plan, Ticket, Trace, journal};
use serde_json::Value;
use symbiote_core::line::{LOOKS_MAX, is_refused, looked as looked_enough};

const LOOKS: &str = "SELECT record FROM trace WHERE id IN (
        SELECT id FROM run WHERE record ->> '$.run.row' = ?1
            OR record ->> '$.run.bug' IN (SELECT id FROM line WHERE parent = ?1)
    ) ORDER BY id";
const PASSED_BY: &str = "SELECT count(*) FROM run JOIN line ON line.id = run.record ->> '$.run.bug'
    WHERE run.record ->> '$.run.row' = ?1 AND line.parent IS NOT ?1";
const SEEN: &str = "UPDATE OR IGNORE line SET body = ?2 ->> '$.body', same = ?3
    WHERE id = ?1 AND state = 'taken'";
const FIND_AGAIN: &str =
    "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
    WHERE id = ?1 AND kind = 'invariant' AND state = 'done' AND outcome = 'written'";

const DECLINE: &str = "UPDATE line SET state = 'done',
        outcome = iif(kind = 'invariant', 'declined', 'stale')
    WHERE id = ?1 AND state <> 'taken' AND outcome IS NOT 'stale'
        OR parent = ?1 AND kind = 'files' AND state = 'waiting'";

pub(super) fn refusals(looks: &[Trace]) -> Vec<Value> {
    let is_over = |run: &&Trace| {
        let end = run.verdict();
        end.is_some_and(|end| is_refused(end, run.run.bug.is_some()))
    };
    let told = looks.iter().filter(is_over).map(|run| {
        let last = run
            .stages
            .last()
            .map(|stage| (&stage.result, &stage.meter.reason));
        json!({"claim": run.title, "outcome": run.verdict(), "last": last, "why": run.last_word()})
    });
    let told: Vec<_> = told.collect();
    assert!(told.len() <= looks.len());
    assert!(told.iter().all(|one| one["outcome"].is_string()));
    told
}

pub(crate) fn look_at(db: &Saving<'_>, row: Row, plan: &Plan) -> Result<()> {
    let Body::Files(mut place) = row.body else {
        return Ok(());
    };
    assert_eq!(row.state, Progress::Taken);
    for file in &mut place.files {
        let oid = plan.oid(&file.path).context("unknown file")?;
        oid.clone_into(&mut file.oid);
    }
    let draft = Draft {
        parent: row.parent,
        words: row.words,
        body: Body::Files(place),
        added_by: row.added_by,
    };
    let record = database::record(&draft, ROW_BYTES_MAX)?;
    let seen = db.execute(SEEN, (row.id, record, draft.same()))?;
    assert!(seen <= 1);
    Ok(())
}

pub(crate) fn looked(db: &Saving<'_>, row: &Row, end: Outcome, is_claimed: bool) -> Result<()> {
    assert!(matches!(row.body, Body::Files(_)));
    assert_eq!(row.state, Progress::Taken);
    let end = looked_enough(end, is_claimed, row.tries);
    end.map_or_else(|| put_back(db, row, 0), |end| close(db, row, end))
}

fn close(db: &Saving<'_>, row: &Row, end: Outcome) -> Result<()> {
    let run = row.run.context("nobody has the row")?;
    let run = journal::trace(db, run)?.context("missing trace")?;
    let is_miss = run.run.bug.is_none() && run.outcome == Some(Outcome::NoFinding);
    assert!(end != Outcome::NoFinding || is_miss);
    assert!(end != Outcome::Written || run.run.bug.is_some());
    done(db, row, end)
}

pub(crate) fn decline(db: &Saving<'_>, row: &Row) -> Result<()> {
    assert!(matches!(row.body, Body::Files(_)));
    assert!(row.parent.is_some());
    close(db, row, Outcome::Declined)?;
    db.execute(DECLINE, [row.parent])?;
    Ok(())
}

pub(crate) fn passed_by(db: &Saving<'_>, ticket: &Ticket) -> Result<()> {
    assert!(ticket.bug.is_some());
    let row = taken(db, ticket)?.context("another run has the row")?;
    assert!(matches!(row.body, Body::Files(_)));
    let before: u32 = db.query_row(PASSED_BY, [row.id], |row| row.get(0))?;
    if before > 0 || row.tries >= LOOKS_MAX {
        close(db, &row, Outcome::Interrupted)
    } else {
        put_back(db, &row, 0)
    }
}

pub(crate) fn settle(db: &Saving<'_>, ticket: &Ticket, end: Outcome) -> Result<()> {
    assert!(ticket.row.is_some());
    assert!(ticket.bug.is_none());
    if end == Outcome::Interrupted {
        return rest(db, ticket);
    }
    let row = taken(db, ticket)?;
    row.map_or(Ok(()), |row| looked(db, &row, end, false))
}

pub(crate) fn find_again(db: &Saving<'_>, row: &Row) -> Result<()> {
    assert!(matches!(row.body, Body::Files(_)));
    withdraw(db, row.id, Outcome::Stale)?;
    let again = db.execute(FIND_AGAIN, [row.parent])?;
    assert!(again <= 1);
    Ok(())
}

impl Repo {
    pub(crate) fn looks(&self, row: u64) -> Result<Vec<Trace>> {
        assert!(row > 0);
        let looks = self.read::<Trace>(LOOKS, [row])?;
        looks.iter().try_for_each(|run| run.validate(run.run.id))?;
        assert!(looks.is_sorted_by_key(|run| run.run.id));
        Ok(looks)
    }
}
