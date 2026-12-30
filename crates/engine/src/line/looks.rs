use super::basis::{rest, taken};
use super::documents::{READ_AGAIN, lose};
use super::*;
use crate::{Plan, Ticket, Trace, journal, state::REASON_BYTES_MAX};
use serde_json::Value;
use symbiote_core::bug::is_real;
use symbiote_core::clipped;
use symbiote_core::line::{LOOKS_MAX, is_refused, looked as looked_enough};

const LOOKS: &str = "WITH RECURSIVE below (id) AS (
        SELECT id FROM line WHERE id = ?1 OR kind = 'files'
            AND parent = (SELECT parent FROM line WHERE id = ?1 AND kind = 'files')
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE +line.kind IN ('files', 'bug')
    ), own (run) AS MATERIALIZED (
        SELECT id FROM run WHERE record ->> '$.run.row' IN (SELECT id FROM below)
        UNION ALL SELECT id FROM run WHERE record ->> '$.run.bug' IN (SELECT id FROM below)
        UNION ALL SELECT run FROM line WHERE id = ?1 AND kind IN ('proof', 'fix', 'approval')
    )
    SELECT record FROM trace WHERE id IN (
        SELECT DISTINCT run FROM own ORDER BY run DESC LIMIT 32
    ) ORDER BY id";
const SEARCHERS: &str = "SELECT DISTINCT json_quote(model) FROM looked
    WHERE same = (SELECT same FROM line WHERE id = ?1)";
const PASSED_BY: &str = "SELECT count(*) FROM line JOIN run ON run.id = line.body ->> '$.hunt'
    WHERE line.kind = 'bug' AND line.parent IS NOT ?1
        AND run.record ->> '$.run.row' = ?1 AND run.id <> ?2";
const HUNTED: &str = "SELECT json_quote(parent) FROM line
    WHERE kind = 'bug' AND body ->> '$.hunt' = ?1";
const ENDS: &str = "SELECT json_quote(iif(body ->> '$.rest_until_ms' IS NOT NULL
        AND parent IN (SELECT f.id FROM line AS f JOIN line AS rule ON rule.id = f.parent
            WHERE f.id = ?1 AND rule.kind = 'invariant'), 'written', outcome)) FROM line
    WHERE (kind = 'bug' OR kind = 'files' AND coalesce(outcome, '') NOT IN ('stale', 'written'))
        AND (parent = ?1 OR parent IN (SELECT id FROM line
            WHERE parent = ?1 AND kind = 'files' AND outcome = 'written')) ORDER BY id";
const ANSWERS: &str = "SELECT count(*) FROM run
    WHERE record ->> '$.run.row' = ?1 AND record ->> '$.run.bug' IS NOT ?1
        AND (coalesce(record ->> '$.outcome', '') NOT IN ('interrupted', 'written')
            OR id IN (SELECT body ->> '$.hunt' FROM line WHERE kind = 'bug'))";
const SEEN: &str = "UPDATE OR IGNORE line SET body = ?2 ->> '$.body', same = ?3
    WHERE id = ?1 AND state = 'taken'";
const READ: &str = "UPDATE line SET body = json_set(body, '$.read', ?3)
    WHERE id = ?1 AND state = 'taken' AND run = ?2 AND kind = 'files'";
const MISREAD: &str = "SELECT record FROM line WHERE kind = 'invariant'
    AND body ->> '$.formula.file' = ?1 AND body ->> '$.wrong' IS NOT NULL ORDER BY id";
const ASKED_ONCE: &str = "SELECT json_quote(body ->> '$.formula.file') FROM line
    WHERE id = ?1 AND body ->> '$.formula' IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM line AS one WHERE one.id <= line.id AND one.body ->> '$.wrong' IS NOT NULL
            AND one.body ->> '$.formula' = line.body ->> '$.formula')";
const REFUSE: &str = "UPDATE line SET state = 'done', outcome = ?3,
        body = iif(kind = 'behaviour', json_set(body, '$.wrong', ?2),
            json_set(body, '$.wrong', ?2, '$.is_source_wrong', json(iif(?4, 'true', 'false'))))
    WHERE id = ?1 AND kind IN ('behaviour', 'invariant') AND state <> 'taken'";
const DISPUTE: &str = "UPDATE line SET state = 'done', outcome = 'disputed'
    WHERE id = ?1 AND (outcome = 'written' OR state = 'waiting')";
const REFUTE: &str = "UPDATE line SET outcome = 'refuted' WHERE outcome = 'disputed'
    AND (parent = ?1 OR parent IN (SELECT id FROM line WHERE parent = ?1))";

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

pub(super) fn fixes(looks: &[Trace]) -> Vec<Value> {
    let landed = looks
        .iter()
        .filter(|run| run.outcome == Some(Outcome::Landed));
    let told = landed.filter_map(|run| {
        let title = run.title.as_ref()?;
        Some(json!({"claim": title, "files": run.changed}))
    });
    let told: Vec<_> = told.collect();
    assert!(told.len() <= looks.len());
    assert!(told.iter().all(|one| one["claim"].is_string()));
    told
}

pub(crate) fn look_at(db: &Saving<'_>, row: Row, plan: &Plan) -> Result<()> {
    let Body::Files(mut place) = row.body else {
        return Ok(());
    };
    assert_eq!(row.state, Progress::Taken);
    assert!(row.tries > 0);
    place.read = None;
    for file in &mut place.files {
        let oid = plan.oid(&file.path).context("unknown file")?;
        oid.clone_into(&mut file.oid);
    }
    let draft = Draft {
        parent: row.parent,
        words: row.words,
        body: Body::Files(place),
        added_by: row.added_by,
        run: None,
    };
    let record = database::record(&draft, ROW_BYTES_MAX)?;
    let seen = db.execute(SEEN, (row.id, record, draft.same()))?;
    assert!(seen <= 1);
    Ok(())
}

pub(crate) fn note_read(db: &Saving<'_>, ticket: &Ticket, plan: &Plan) -> Result<()> {
    let files = 1 + plan.basis.as_ref().map_or(0, |_| plan.companions.len());
    assert!(ticket.row.is_some() && ticket.bug.is_none());
    assert!(files <= PLACES_MAX);
    db.execute(READ, (ticket.row, ticket.id, files))?;
    Ok(())
}

pub(crate) fn looked(db: &Saving<'_>, row: &Row, end: Outcome, is_claimed: bool) -> Result<()> {
    assert!(matches!(row.body, Body::Files(_)));
    assert_eq!(row.state, Progress::Taken);
    let is_told = report(db, row)?.is_some();
    let [answers, _] = tries(db, row)?;
    let Some(answer) = looked_enough(end, is_claimed, is_told, answers) else {
        return put_back(db, row, 0);
    };
    close(db, row, answer)?;
    match end {
        Outcome::Landed => drop(look_again(db, row.clone())?),
        Outcome::Disputed => drop(db.execute(DISPUTE, [row.parent])?),
        _ => {}
    }
    Ok(())
}

fn report(db: &Saving<'_>, row: &Row) -> Result<Option<Row>> {
    let above = row.parent.map(|above| super::row(db, above)).transpose()?;
    assert!(above.iter().all(|above| above.id < row.id));
    let is_searched = |above: &Row| above.bug().is_ok_and(|bug| bug.claim.is_none());
    let is_open = |above: &Row| above.state == Progress::Taken && is_searched(above);
    let report = above.filter(is_open);
    assert!(report.is_none() || matches!(row.body, Body::Files(_)));
    Ok(report)
}

pub(super) fn tries(db: &Saving<'_>, row: &Row) -> Result<[u32; 2]> {
    let told = report(db, row)?;
    if row.bug().is_err() && told.is_none() {
        return Ok([row.tries; 2]);
    }
    let answers = db.query_row(ANSWERS, [row.id], |row| row.get(0))?;
    assert_eq!(row.state, Progress::Taken);
    assert!(row.tries <= row.takes);
    let is_idle = told.as_ref().unwrap_or(row).added_by == IDLE;
    let enough = [answers, LOOKS_MAX][usize::from(is_idle)];
    Ok([enough, row.tries.saturating_sub(answers)])
}

pub(super) fn ending(
    db: &Saving<'_>,
    (row, is_bug): (u64, bool),
    end: Outcome,
) -> Result<Option<Outcome>> {
    assert!(row > 0);
    let mut ends = vec![Some(end)];
    if is_bug {
        ends.extend(rows::<Option<Outcome>>(db, ENDS, [row])?);
    }
    let (end, is_open) = best(is_bug, ends);
    assert!(end.is_some());
    Ok(end.filter(|_| !is_open))
}

pub(crate) fn conclude(db: &Saving<'_>, row: &Row, end: Outcome) -> Result<()> {
    let Some(end) = ending(db, (row.id, row.bug().is_ok()), end)? else {
        return Ok(());
    };
    done(db, row, end)?;
    let Some(report) = report(db, row)? else {
        return Ok(());
    };
    assert_eq!(row.parent, Some(report.id));
    let end = answer(db, &report)?;
    assert_ne!(end, Some(Outcome::Written));
    end.map_or(Ok(()), |end| done(db, &report, end))
}

fn close(db: &Saving<'_>, row: &Row, end: Outcome) -> Result<()> {
    let run = row.run.context("nobody has the row")?;
    let run = journal::trace(db, run)?.context("missing trace")?;
    let is_miss = run.run.bug.is_none() && run.outcome == Some(Outcome::NoFinding);
    assert!(end != Outcome::NoFinding || is_miss);
    let is_known = end == Outcome::Duplicate && report(db, row)?.is_some();
    assert!(!is_refused(end, true) || is_miss || is_known || tries(db, row)?[0] >= LOOKS_MAX);
    conclude(db, row, end)
}

pub(crate) fn decline(db: &Saving<'_>, row: &Row, why: Option<&String>) -> Result<()> {
    assert!(matches!(row.body, Body::Files(_)));
    assert!(row.tries > 0);
    let rule = super::row(db, row.parent.context("no invariant")?)?;
    if !matches!(rule.body, Body::Invariant(_)) {
        let end = answer(db, row)?;
        return end.map_or(Ok(()), |end| looked(db, row, end, true));
    }
    if matches!(
        rule.outcome,
        Some(Outcome::Stale | Outcome::Declined | Outcome::Duplicate)
    ) {
        return close(db, row, Outcome::Stale);
    }
    close(db, row, Outcome::Declined)?;
    if rule.state == Progress::Taken || rule.outcome == Some(Outcome::Disputed) {
        return Ok(());
    }
    let why = why.map_or("Two judges held it against the project.", String::as_str);
    let up = rule.parent.map(|up| super::row(db, up)).transpose()?;
    let is_guess =
        up.is_some_and(|up| matches!(up.body, Body::Behaviour(told) if !told.starts.is_empty()));
    let end = [Outcome::Disputed, Outcome::Declined][usize::from(is_guess)];
    refuse(db, rule.id, (end, why), false).map(drop)
}

pub(crate) fn refuse(
    db: &Saving<'_>,
    rule: u64,
    (last, why): (Outcome, &str),
    is_source_wrong: bool,
) -> Result<Row> {
    assert!(matches!(last, Outcome::Declined | Outcome::Disputed));
    assert!(!is_source_wrong || last == Outcome::Declined);
    let why = clipped(why.trim(), REASON_BYTES_MAX);
    ensure!(!why.is_empty(), "say what is wrong with it");
    let again = rows::<String>(db, ASKED_ONCE, [rule])?;
    let again = again.first().filter(|_| !is_source_wrong);
    let is_final = again.is_none() || last == Outcome::Declined;
    let end = [Outcome::Stale, last][usize::from(is_final)];
    let ended = db.execute(REFUSE, (rule, why, json!(end).as_str(), is_source_wrong))?;
    changed(ended, rule).context("a model works on it, try again soon")?;
    db.execute(REFUTE, [rule])?;
    if let Some(file) = again {
        db.execute(READ_AGAIN, [file])?;
    }
    if end != Outcome::Disputed {
        lose(db, &[rule])?;
    }
    let rule = super::row(db, rule)?;
    assert_eq!(rule.outcome, Some(end));
    Ok(rule)
}

pub(crate) fn answer(db: &Saving<'_>, row: &Row) -> Result<Option<Outcome>> {
    assert_eq!(row.state, Progress::Taken);
    let run = row.run.context("nobody has the row")?;
    let run = journal::trace(db, run)?.context("missing trace")?;
    let (end, is_open) = best(row.bug().is_ok(), rows(db, ENDS, [row.id])?);
    let is_open = is_open || run.outcome.is_none();
    assert!(is_open || end.is_some());
    Ok(end.filter(|end| !is_open || *end == Outcome::Disputed))
}

fn best(is_bug: bool, ends: Vec<Option<Outcome>>) -> (Option<Outcome>, bool) {
    let is_open = ends.contains(&None);
    let rank = |end: &Outcome| {
        use Outcome::{Disputed, Interrupted, Landed, Stale, Written};
        let is = |one| *end == one;
        let is_kept = (is(Written) || is_real(*end)) && !is(Stale);
        let is_unread = is(Interrupted) && is_bug;
        (is(Disputed), is(Landed), is_kept, is_unread, !is(Stale))
    };
    let end = ends.into_iter().flatten().max_by_key(rank);
    assert!(is_open || end.is_some());
    (end, is_open)
}

pub(crate) fn settle(db: &Saving<'_>, ticket: &Ticket, end: Outcome) -> Result<()> {
    assert!(ticket.row.is_some());
    assert!(ticket.bug.is_none());
    let files = taken(db, ticket)?.filter(|row| matches!(row.body, Body::Files(_)));
    let Some(row) = files else {
        return if end == Outcome::Interrupted {
            rest(db, ticket)
        } else {
            Ok(())
        };
    };
    let finds = rows::<Option<u64>>(db, HUNTED, [ticket.id])?;
    assert!(finds.len() <= journal::STAGES_MAX);
    if finds.contains(&ticket.row) {
        let end = answer(db, &row)?;
        return end.map_or(Ok(()), |end| looked(db, &row, end, true));
    }
    if !finds.is_empty() {
        assert!(matches!(row.body, Body::Files(_)));
        assert_eq!(row.run, Some(ticket.id));
        let before: u32 = db.query_row(PASSED_BY, (row.id, ticket.id), |row| row.get(0))?;
        let is_told = report(db, &row)?.is_some();
        if before > 0 && !is_told || tries(db, &row)?[0] >= LOOKS_MAX {
            return close(db, &row, Outcome::Interrupted);
        }
        return put_back(db, &row, 0);
    }
    if end == Outcome::Interrupted {
        return rest(db, ticket);
    }
    looked(db, &row, end, false)
}

impl Repo {
    pub(super) fn misread(&self, file: &str, text: &str, names: &[String]) -> Result<Vec<Value>> {
        assert!(!file.is_empty());
        assert!(names.iter().all(|name| !name.is_empty()));
        let misread = self.read::<Row>(MISREAD, [file])?.into_iter();
        let told = misread
            .filter(|row| row.is_said(text))
            .filter_map(|row| match row.body {
                Body::Invariant(Invariant {
                    formula: Some(formula),
                    wrong,
                    ..
                }) if names.contains(&formula.name) => {
                    Some(json!({"formula": formula.name, "words": row.words, "why": wrong}))
                }
                _ => None,
            });
        Ok(told.collect())
    }

    pub(crate) fn looks(&self, row: u64) -> Result<Vec<Trace>> {
        assert!(row > 0);
        let looks = self.read::<Trace>(LOOKS, [row])?;
        looks.iter().try_for_each(|run| run.validate(run.run.id))?;
        assert!(looks.is_sorted_by_key(|run| run.run.id));
        Ok(looks)
    }

    pub(crate) fn searchers(&self, row: u64) -> Result<BTreeSet<String>> {
        assert!(row > 0);
        let models = self.read::<String>(SEARCHERS, [row])?;
        assert!(models.iter().all(|model| !model.is_empty()));
        Ok(models.into_iter().collect())
    }
}
