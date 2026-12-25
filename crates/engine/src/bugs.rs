use crate::database::{Saving, rows};
use crate::line::{self, AGENT, Body, Bug, Draft, Progress, Row};
use crate::{Plan, Repo, Trace};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::Outcome;
use symbiote_core::bug::{Tried, closes, is_miss};
use symbiote_core::line::LOOKS_MAX;

const FINDER: &str = "SELECT above.record FROM line JOIN line AS above ON above.id = line.parent
    WHERE line.id = ?1 AND above.state = 'taken'
        AND (above.kind = 'bug' OR above.run = line.body ->> '$.hunt')";
const KNOWN: &str = "SELECT count(*) > 0 FROM line WHERE kind = 'bug' AND same = ?1
    AND (state <> 'done' OR body ->> '$.hunt' = ?2)";
const SEARCHERS: &str = "SELECT json_quote(added_by) FROM line WHERE id = ?1 AND kind = 'invariant'
    UNION SELECT json_quote(model) FROM (
        SELECT stage.record ->> '$.meter.model' AS model FROM run JOIN stage ON stage.run = run.id
        WHERE run.record ->> '$.run.row' = ?1 AND stage.record ->> '$.action' = 'find'
            AND stage.record ->> '$.result' <> 'written' AND model IS NOT NULL
        ORDER BY run.id DESC LIMIT ?2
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

pub(crate) fn tried(db: &Connection, bug: u64) -> Result<Vec<Tried>> {
    let runs = runs_on(db, bug)?;
    assert!(runs.is_sorted_by_key(|run| run.run.id));
    let tried = runs.iter().map(|run| Tried {
        outcome: run.verdict(),
        nano_usd: run.nano_usd(),
    });
    Ok(tried.collect())
}

pub(crate) fn settle(db: &Saving<'_>, bug: u64, run: u64) -> Result<()> {
    assert!(bug > 0);
    assert!(run > 0);
    let mut row = line::row(db, bug)?;
    let is_taken = row.state == Progress::Taken;
    if row.state == Progress::Done || is_taken && row.run != Some(run) {
        return Ok(());
    }
    let tried = tried(db, bug)?;
    let Some(end) = closes(row.report().is_some(), &tried) else {
        let is_missed = tried
            .last()
            .and_then(|run| run.outcome)
            .is_some_and(is_miss);
        return match &mut row.body {
            _ if !is_taken => Ok(()),
            Body::Bug(bug) if is_missed => {
                bug.claim = None;
                line::write(db, &row, Some(0))
            }
            _ => line::put_back(db, &row, 0),
        };
    };
    if is_taken {
        line::done(db, &row, end)?;
    } else {
        line::withdraw(db, bug, end)?;
    }
    if end == Outcome::Landed {
        line::leave_behind(db, &row, run)?;
    }
    let Some(files) = rows::<Row>(db, FINDER, [bug])?.pop() else {
        return Ok(());
    };
    assert_eq!(files.state, Progress::Taken);
    let last = runs_on(db, bug)?.pop();
    if let Some(run) = last.filter(Trace::is_invariant_wrong) {
        return line::decline(db, &files, run.last_word());
    }
    let end = line::answer(db, &files)?;
    end.map_or(Ok(()), |end| line::looked(db, &files, end, true))
}

pub(crate) fn withdraw(db: &Saving<'_>, bug: u64, end: Outcome) -> Result<()> {
    assert!(matches!(end, Outcome::Stale | Outcome::Interrupted));
    line::withdraw(db, bug, end)?;
    let Some(above) = rows::<Row>(db, FINDER, [bug])?.pop() else {
        return Ok(());
    };
    assert_eq!(above.state, Progress::Taken);
    if above.bug().is_ok() {
        return line::done(db, &above, end);
    }
    match line::answer(db, &above)? {
        None => Ok(()),
        Some(Outcome::Stale) => line::put_back(db, &above, 0),
        Some(end) => line::looked(db, &above, end, true),
    }
}

pub(crate) fn list(db: &Saving<'_>, bug: Bug, parent: Option<u64>) -> Result<Option<u64>> {
    assert!(bug.claim.is_some());
    assert!(bug.hunt.is_some());
    let hunt = bug.hunt;
    let draft = Draft {
        parent,
        ..bug.draft()
    };
    let is_known: bool = db.query_row(KNOWN, (draft.same(), hunt), |row| row.get(0))?;
    (!is_known).then(|| line::add(db, &draft)).transpose()
}

pub(crate) fn adopt(
    db: &Saving<'_>,
    plan: &Plan,
    bug: Bug,
    parent: Option<u64>,
) -> Result<Option<u64>> {
    assert!(plan.editable.contains_key(&plan.target));
    assert_eq!(bug.target.as_ref(), Some(&plan.target));
    let draft = Draft {
        parent,
        ..bug.draft()
    };
    let id = line::add(db, &draft)?;
    let row = line::row(db, id)?;
    let is_own = parent.is_none() || row.parent == parent;
    let report = plan
        .basis
        .as_ref()
        .and_then(|basis| basis.request["report"].as_str());
    if let Some(words) = report.filter(|_| !is_own) {
        let (words, added_by) = (words.to_owned(), AGENT.to_owned());
        line::add(
            db,
            &Draft {
                words,
                added_by,
                ..draft
            },
        )?;
    }
    let is_free = row.state == Progress::Waiting && row.after_ms <= crate::now_ms()?;
    Ok((is_own && is_free).then_some(id))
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
        let (runs, mut finders) = related(&self.store().open()?, Some(run.run.id), key)?;
        finders.extend(self.read::<String>(SEARCHERS, (run.run.row, LOOKS_MAX - 1))?);
        ensure!(
            runs.iter().any(|saved| saved.run.id == run.run.id),
            "missing trace"
        );
        assert!(finders.iter().all(|model| !model.is_empty()));
        Ok(finders)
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
