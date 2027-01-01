use crate::database::{Saving, rows};
use crate::line::{self, AGENT, Body, Bug, Draft, Progress, Row};
use crate::round::case::Case;
use crate::{Plan, Repo, Sheet, Trace};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::bug::{Tried, closes, exhausted, is_miss, is_refused_out, rests};
use symbiote_core::line::LOOKS_MAX;
use symbiote_core::{Action, Feedback, Outcome, Reply, Severity};

const REFUSALS_MAX: usize = 8;
const FINDER: &str = "SELECT above.record FROM line JOIN line AS above ON above.id = line.parent
    WHERE line.id = ?1 AND above.state = 'taken'
        AND (above.kind = 'bug' OR above.run = line.body ->> '$.hunt')";
const KNOWN: &str = "SELECT count(*) > 0, count(body ->> '$.rest_until_ms') > 0
    FROM line WHERE kind = 'bug' AND same = ?1
    AND (state <> 'done' OR body ->> '$.hunt' = ?2
        OR ?3 AND outcome IN ('no_repair', 'regression', 'rejected')
            AND body ->> '$.claim' IS NOT NULL
            AND id = (SELECT max(id) FROM line WHERE kind = 'bug' AND same = ?1))";
const HUNT_BATCH_MAX: usize = 64;
const HUNTS: &str = "WITH wanted AS (
        SELECT body ->> '$.hunt' AS hunt, json_group_array(id) AS bugs FROM line
        WHERE id IN (SELECT value FROM json_each(?1)) AND +kind = 'bug'
        GROUP BY hunt
    ) SELECT json_array(json(bugs), json(trace.record), (
        SELECT count(*) FROM line WHERE kind = 'bug' AND body ->> '$.hunt' = wanted.hunt))
    FROM wanted JOIN trace ON trace.id = hunt WHERE trace.record ->> '$.run.bug' IS NULL";
const SEARCHERS: &str = "SELECT json_quote(added_by) FROM line WHERE id = ?1 AND kind = 'invariant'
    UNION SELECT json_quote(model) FROM (
        SELECT stage.record ->> '$.meter.model' AS model FROM run JOIN stage ON stage.run = run.id
        WHERE run.record ->> '$.run.row' = ?1 AND stage.record ->> '$.action' = 'find'
            AND stage.record ->> '$.result' <> 'written' AND model IS NOT NULL
        ORDER BY run.id DESC, stage.rowid LIMIT ?2
    )";
const RELATED: &str = "SELECT record FROM trace WHERE id IN (
    SELECT id FROM run WHERE id = ?1 OR record ->> '$.fingerprint' = ?2
    UNION SELECT id FROM run WHERE record ->> '$.run.bug' IN (
        SELECT record ->> '$.run.bug' FROM run WHERE id = ?1 OR record ->> '$.fingerprint' = ?2
    )) ORDER BY id";

pub(crate) fn runs_on(db: &Connection, bug: u64) -> Result<Vec<Trace>> {
    assert!(bug > 0);
    let sql = "SELECT record FROM trace
        WHERE id IN (SELECT id FROM run WHERE record ->> '$.run.bug' = ?1) ORDER BY id";
    let runs = rows::<Trace>(db, sql, [bug])?;
    runs.iter().try_for_each(|run| run.validate(run.run.id))?;
    assert!(runs.iter().all(|run| run.run.bug == Some(bug)));
    Ok(runs)
}

pub(crate) fn related(
    db: &Connection,
    run: Option<u64>,
    fingerprint: Option<&str>,
) -> Result<(Vec<Trace>, Vec<String>)> {
    assert!(run.is_some() || fingerprint.is_some());
    assert!(fingerprint.is_none_or(|key| key.len() == 64));
    let runs = rows::<Trace>(db, RELATED, (run, fingerprint))?;
    runs.iter().try_for_each(|run| run.validate(run.run.id))?;
    let bugs: Vec<_> = runs.iter().filter_map(|run| run.run.bug).collect();
    let sql = "SELECT json_quote(body ->> '$.finder') FROM line
        WHERE body ->> '$.finder' IS NOT NULL AND id IN (SELECT value FROM json_each(?1))";
    let mut finders = rows::<String>(db, sql, [json!(bugs).to_string()])?;
    finders.extend(runs.iter().flat_map(Trace::finders).cloned());
    let finders = BTreeSet::from_iter(finders);
    assert!(runs.is_sorted_by_key(|run| run.run.id));
    assert!(finders.iter().all(|model| !model.is_empty()));
    Ok((runs, finders.into_iter().collect()))
}

fn hunt_shares(db: &Connection, bugs: &[u64]) -> Result<BTreeMap<u64, u64>> {
    let mut shares = BTreeMap::new();
    for batch in bugs.chunks(HUNT_BATCH_MAX) {
        let ids = json!(batch).to_string();
        for (requested, hunt, finds) in rows::<(Vec<u64>, Trace, u64)>(db, HUNTS, [ids])? {
            assert!(!requested.is_empty());
            assert!(requested.len() as u64 <= finds);
            assert!(hunt.run.bug.is_none());
            let share = hunt.nano_usd() / finds;
            shares.extend(requested.into_iter().map(|bug| (bug, share)));
        }
    }
    assert!(shares.len() <= bugs.len());
    Ok(shares)
}

pub(crate) fn tried(db: &Connection, row: &Row, runs: &[Trace]) -> Result<Vec<Tried>> {
    assert!(matches!(row.body, Body::Bug(_)));
    let bug = row.id;
    let start = runs.len().saturating_sub(row.tries.max(1) as usize);
    let runs = &runs[start..];
    assert!(runs.iter().all(|run| run.run.bug == Some(bug)));
    assert!(runs.is_sorted_by_key(|run| run.run.id));
    let tried = runs.iter().map(|run| Tried {
        outcome: run.verdict(),
        nano_usd: run.nano_usd(),
        refusals: run.refusals(),
        is_refused: run.refusal().is_some() || run.is_overtaken(),
        is_sent_back: run.delivery.as_ref().is_some_and(|end| end.is_sent_back),
        is_approved: run.approved(Action::Review).is_some(),
    });
    let mut tried = Vec::from_iter(tried);
    assert_eq!(tried.len(), runs.len());
    if start == 0
        && let Some(first) = tried.first_mut()
    {
        let share = hunt_shares(db, &[bug])?.remove(&bug).unwrap_or_default();
        first.nano_usd = first.nano_usd.saturating_add(share);
    }
    Ok(tried)
}

pub(crate) fn can_resume(db: &Connection, row: &Row) -> Result<bool> {
    let harm = Severity::Critical;
    assert_eq!(row.bug()?.severity(), Some(harm));
    assert!(row.tries > 0);
    assert!(row.tries < u32::from(harm.rounds()));
    let runs = runs_on(db, row.id)?;
    if runs.len() != row.tries as usize || runs.last().map(|run| run.run.id) != row.run {
        return Ok(false);
    }
    let complete = |run: &Trace| {
        let stages = run.stages.iter().chain(&run.prior_attempts);
        let mut calls = stages.flat_map(|stage| stage.meter.bills());
        !run.is_pending()
            && calls.all(|bill| bill.request.is_none() || bill.estimated_nano_usd.is_some())
    };
    if !runs.iter().all(|run| run.nano_usd() > 0 && complete(run)) {
        return Ok(false);
    }
    let hunt = row.bug()?.hunt.context("missing hunt")?;
    if !runs.iter().any(|run| run.run.id == hunt)
        && !crate::journal::trace(db, hunt)?
            .as_ref()
            .is_some_and(complete)
    {
        return Ok(false);
    }
    let history = tried(db, row, &runs)?;
    Ok(symbiote_core::bug::can_resume(&history, harm))
}

pub(crate) fn settle(db: &Saving<'_>, bug: u64, run: u64) -> Result<()> {
    assert!(bug > 0);
    assert!(run > 0);
    let mut row = line::row(db, bug)?;
    assert_eq!(row.id, bug);
    let is_taken = row.state == Progress::Taken;
    if row.state == Progress::Done || is_taken && row.run != Some(run) {
        return Ok(());
    }
    let known = row.bug()?;
    let severity = known.severity().unwrap_or_default();
    let is_update = known.update.is_some();
    let may_rest =
        !is_update && known.claim.is_some() && row.added_by != AGENT && severity >= Severity::High;
    let runs = runs_on(db, bug)?;
    let trace = runs.last().context("missing bug run")?;
    let last = trace.verdict().context("unfinished run")?;
    if !is_taken
        && last != Outcome::Refuted
        && (row.tries == 0 || is_update && last == Outcome::Stale)
    {
        return Ok(());
    }
    let tried = tried(db, &row, &runs)?;
    let retry = rests(last) || matches!(last, Outcome::Interrupted | Outcome::Stale);
    let end = if may_rest && retry {
        if exhausted(&tried, severity) || is_refused_out(&tried, severity) {
            line::rest_bug(db, &row, trace.finished_ms.context("unfinished run")?)?;
            return answer(db, bug);
        }
        None
    } else if is_update && !matches!(last, Outcome::Ready | Outcome::Interrupted) {
        Some(last)
    } else {
        closes(row.report().is_some(), &tried, severity)
    };
    let Some(end) = end else {
        return match &mut row.body {
            _ if !is_taken => Ok(()),
            Body::Bug(bug) if is_miss(last) => {
                bug.harm = bug.severity();
                bug.claim = None;
                line::write(db, &row, Some(0))
            }
            _ => line::put_back(db, &row, 0),
        };
    };
    Case::end(db, bug)?;
    if is_taken {
        line::done(db, &row, end)?;
    } else {
        line::withdraw(db, bug, end)?;
    }
    if end == Outcome::Landed {
        line::leave_behind(db, &row, run)?;
    }
    let wrong = trace.is_invariant_wrong();
    if (wrong || trace.feedback == Some(Feedback::FalsePositive))
        && let Some(files) = rows::<Row>(db, FINDER, [bug])?.pop()
    {
        if wrong {
            return line::decline(db, &files, trace.last_word());
        }
        let answer = line::answer(db, &files)?;
        return answer.map_or(Ok(()), |end| line::conclude(db, &files, end));
    }
    answer(db, bug)
}

pub(crate) fn withdraw(db: &Saving<'_>, bug: u64, end: Outcome) -> Result<()> {
    assert_ne!(end, Outcome::Written);
    line::withdraw(db, bug, end)?;
    answer(db, bug)
}

pub(crate) fn answer(db: &Saving<'_>, bug: u64) -> Result<()> {
    assert!(bug > 0);
    let Some(above) = rows::<Row>(db, FINDER, [bug])?.pop() else {
        return Ok(());
    };
    assert_eq!(above.state, Progress::Taken);
    assert!(above.id != bug);
    let end = line::answer(db, &above)?;
    end.map_or(Ok(()), |end| match above.body {
        Body::Bug(_) => line::done(db, &above, end),
        _ => line::looked(db, &above, end, true),
    })
}

pub(crate) fn list(
    db: &Saving<'_>,
    plan: &Plan,
    bug: Bug,
    parent: Option<u64>,
) -> Result<(Reply, Option<u64>)> {
    assert!(bug.claim.is_some());
    assert!(bug.target.is_some());
    assert!(bug.hunt.is_some() || parent.is_none());
    let hunt = bug.hunt;
    let mut draft = Draft {
        parent,
        ..bug.draft()
    };
    let basis = plan.basis.as_ref();
    let report = basis.and_then(|basis| basis.request["report"].as_str());
    assert!(report.is_none_or(|words| !words.is_empty()));
    let asked = (draft.same(), hunt, hunt.is_some() && report.is_none());
    let (is_known, at_rest): (bool, bool) =
        db.query_row(KNOWN, asked, |r| Ok((r.get(0)?, r.get(1)?)))?;
    if !is_known {
        let id = line::add(db, &draft)?;
        if let Some(run) = hunt.filter(|_| symbiote_core::bug::finder_turn(id)) {
            let sql = "INSERT INTO hunt_context SELECT ?1, record FROM talk
                WHERE run = ?2 AND who = 'hunt'";
            assert!(db.execute(sql, (id, run))? <= 1);
        }
        return Ok((Reply::Listed, Some(id)));
    }
    let Some(words) = report.filter(|_| !at_rest) else {
        return Ok((Reply::KnownFinding, None));
    };
    if parent.is_none() {
        return Ok((Reply::Hunt(None), None));
    }
    (draft.words, draft.added_by) = (words.to_owned(), AGENT.to_owned());
    line::add(db, &draft)?;
    Ok((Reply::KnownFinding, None))
}

impl Repo {
    pub(crate) fn row(&self, id: u64) -> Result<Row> {
        assert!(id > 0);
        assert!(self.state_dir.is_absolute());
        line::row(&self.store().open()?, id)
    }

    pub(crate) fn finders(&self, run: &Trace) -> Result<Vec<String>> {
        assert_ne!(run.run.bug, Some(0));
        let key = run.fingerprint.as_deref();
        let db = self.store().open()?;
        let (runs, mut finders) = related(&db, Some(run.run.id), key)?;
        finders.extend(rows::<String>(
            &db,
            SEARCHERS,
            (run.run.row, LOOKS_MAX - 1),
        )?);
        ensure!(
            runs.iter().any(|saved| saved.run.id == run.run.id),
            "missing trace"
        );
        assert!(finders.iter().all(|model| !model.is_empty()));
        Ok(finders)
    }

    pub(crate) fn writers(&self, run: &Trace) -> Result<Vec<String>> {
        let (id, key) = (run.run.id, run.fingerprint.as_deref());
        let (mut runs, _) = related(&self.store().open()?, Some(id), key)?;
        assert!(runs.iter().any(|known| known.run.id == id));
        runs.retain(|earlier| earlier.run.id < id && earlier.delivery.is_some());
        assert!(runs.iter().all(|earlier| earlier.outcome.is_some()));
        let handed_on = runs.last().filter(|last| last.refusal().is_none());
        let handed_on = handed_on.into_iter().flat_map(Trace::writers);
        let writers = BTreeSet::from_iter(run.writers().chain(handed_on).cloned());
        assert!(writers.iter().all(|model| !model.is_empty()));
        Ok(writers.into_iter().collect())
    }

    pub(crate) fn authors(
        &self,
        run: &Trace,
        rest: &[symbiote_core::pile::Listed],
    ) -> Result<Vec<String>> {
        assert!(rest.len() < symbiote_core::pile::LISTED_MAX);
        let mut writers = self.writers(run)?;
        for one in rest {
            assert_ne!(one.run, run.run.id);
            let member = self.trace(one.run)?.context("missing trace")?;
            writers.extend(self.writers(&member)?);
        }
        Ok(writers)
    }

    pub(crate) fn remind(&self, run: &Trace, sheet: &mut Sheet) -> Result<()> {
        let key = run.fingerprint.as_deref();
        let db = self.store().open()?;
        let (runs, _) = related(&db, Some(run.run.id), key)?;
        let mut refusals: Vec<_> = runs.iter().filter_map(Trace::refusal).cloned().collect();
        refusals.drain(..refusals.len().saturating_sub(REFUSALS_MAX));
        let landed = "SELECT json_array(report.words, source.proof -> '$.candidate.edit')
            FROM line bug JOIN line files ON files.id = bug.parent
            JOIN line report ON report.id = files.parent AND report.kind = 'bug'
            JOIN json_each(iif(json_valid(report.same), report.same, NULL), '$.runs') part
            JOIN run source ON source.id = part.value
            WHERE bug.id = ?1 AND source.proof ->> '$.candidate.edit' IS NOT NULL";
        let mut prior =
            rows::<(String, symbiote_core::Edit)>(&db, landed, [run.run.bug])?.into_iter();
        if let Some((why, mut edit)) = prior.next() {
            refusals.push(why);
            edit.edits.extend(prior.flat_map(|(_, next)| next.edits));
            let told = sheet.correction.get_or_insert_with(|| json!({}));
            told["prior"]["approved_patch"] = json!(crate::round::case::patch(&edit));
        }
        if refusals.is_empty() {
            return Ok(());
        }
        let correction = sheet.correction.get_or_insert_with(|| json!({}));
        assert!(correction.is_object());
        let told = correction["earlier_failures"].take();
        let mut told = serde_json::from_value::<Option<Vec<Value>>>(told)?.unwrap_or_default();
        told.retain(|failure| !refusals.iter().any(|known| failure == known));
        assert!(runs.iter().any(|saved| saved.run.id == run.run.id));
        correction["earlier_failures"] =
            json!([refusals.into_iter().map(Value::from).collect(), told].concat());
        Ok(())
    }

    pub fn hunt_share(&self, bug: u64) -> Result<u64> {
        assert!(bug > 0);
        Ok(self.hunt_shares(&[bug])?.remove(&bug).unwrap_or_default())
    }

    pub fn hunt_shares(&self, bugs: &[u64]) -> Result<BTreeMap<u64, u64>> {
        if bugs.is_empty() {
            return Ok(BTreeMap::new());
        }
        let Some(mut db) = self.store().saved()? else {
            return Ok(BTreeMap::new());
        };
        let snapshot = db.transaction()?;
        assert!(!snapshot.is_autocommit());
        hunt_shares(&snapshot, bugs)
    }

    pub(crate) fn is_open(&self, bug: u64) -> Result<bool> {
        assert!(bug > 0);
        let sql = "SELECT json_quote(id) FROM line WHERE id = ?1 AND state <> 'done'";
        let open = self.read::<u64>(sql, [bug])?;
        assert!(open.is_empty() || open == [bug]);
        Ok(!open.is_empty())
    }

    pub fn bug_counts(&self) -> Result<Value> {
        let sql = "SELECT json_object('open', count(*) - count(outcome), 'closed', count(outcome),
            'reported', count(*) FILTER (WHERE added_by = 'agent')) FROM line WHERE kind = 'bug'";
        Ok(self.read(sql, [])?.pop().unwrap_or_default())
    }
}
