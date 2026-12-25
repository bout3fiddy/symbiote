use crate::database::{Saving, rows};
use crate::line::{self, AGENT, Body, Bug, Draft, Progress, Row};
use crate::{Plan, Repo, TITLE_BYTES_MAX, Trace};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::bug::{Tried, closes, is_miss};
use symbiote_core::{Claim, Outcome, clipped};

const LISTED_MAX: u32 = 100;
const FINDER: &str = "SELECT above.record FROM line JOIN line AS above ON above.id = line.parent
    WHERE line.id = ?1 AND above.state = 'taken' AND (above.kind = 'bug'
        OR above.run IN (SELECT id FROM run WHERE record ->> '$.run.bug' = ?1))";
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
    match last.filter(Trace::is_invariant_wrong) {
        Some(run) => line::decline(db, &files, run.last_word()),
        None => line::looked(db, &files, end, true),
    }
}

pub(crate) fn withdraw(db: &Saving<'_>, bug: u64, end: Outcome) -> Result<()> {
    assert!(matches!(end, Outcome::Stale | Outcome::Interrupted));
    line::withdraw(db, bug, end)?;
    let above = rows::<Row>(db, FINDER, [bug])?.pop();
    assert!(above.iter().all(|row| row.state == Progress::Taken));
    match above {
        None => Ok(()),
        Some(report) if report.bug().is_ok() => line::done(db, &report, end),
        Some(files) if end == Outcome::Stale => line::put_back(db, &files, 0),
        Some(files) => line::looked(db, &files, end, true),
    }
}

pub(crate) fn adopt(
    db: &Saving<'_>,
    plan: &Plan,
    claim: &Claim,
    finder: Option<String>,
    parent: Option<u64>,
) -> Result<Option<u64>> {
    assert!(plan.editable.contains_key(&plan.target));
    assert!(claim.probe.len() <= crate::PROBE_BYTES_MAX);
    let bug = Bug {
        target: Some(plan.target.clone()),
        runtime: Some(plan.recipe.runtime),
        claim: Some(claim.clone()),
        finder,
        undo: None,
    };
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
        let sql = "SELECT json_quote(added_by) FROM line WHERE id = ?1 AND kind = 'invariant'";
        finders.extend(self.read::<String>(sql, [run.run.row])?);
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

    pub fn report_bug(
        &self,
        words: &str,
        target: Option<&str>,
        test: Option<String>,
    ) -> Result<Value> {
        let words = words.trim();
        let mut runtime = None;
        if let Some(path) = target {
            let found = self.discover(None)?;
            let chosen = found.selection();
            let is_source = found.path_scope(chosen).get(path) == Some(&"eligible");
            ensure!(is_source, "{path} is no file that Symbiote may change here");
            runtime = Some(chosen);
        }
        ensure!(test.is_none() || target.is_some(), "a test needs its file");
        let title = clipped(words.lines().next().unwrap_or(words), TITLE_BYTES_MAX).to_owned();
        assert!(title.len() <= TITLE_BYTES_MAX);
        let bug = Bug {
            target: target.map(str::to_owned),
            runtime,
            claim: test.map(|probe| Claim {
                title,
                probe,
                ..Claim::default()
            }),
            ..Bug::default()
        };
        let id = self.add_row(&Draft {
            parent: None,
            words: words.to_owned(),
            body: Body::Bug(bug),
            added_by: AGENT.into(),
            run: None,
        })?;
        let row = self.row(id)?;
        assert_eq!(row.added_by, AGENT);
        self.told(&row)
    }

    fn told(&self, row: &Row) -> Result<Value> {
        let runs = self.looks(row.id)?;
        let last = runs.last();
        let state = match (row.outcome, last.map(|run| run.outcome)) {
            (Some(end), _) | (None, Some(Some(end @ Outcome::Ready))) => json!(end),
            (None, Some(None)) => json!("working"),
            _ => json!("waiting"),
        };
        assert!(!row.words.is_empty());
        assert!(state.is_string());
        Ok(json!({
            "id": row.id, "words": row.words, "target": row.bug()?.target,
            "added_ms": row.added_ms, "state": state,
            "runs": runs.iter().map(|run| run.run.id).collect::<Vec<_>>(),
            "title": last.and_then(|run| run.title.as_ref()),
            "answer": last.and_then(Trace::last_word),
            "fix": last.and_then(|run| run.run.proposal.as_ref()),
        }))
    }

    pub fn bugs(&self, before: Option<u64>) -> Result<Vec<Value>> {
        let sql = "SELECT record FROM line
            WHERE kind = 'bug' AND added_by = 'agent' AND id < coalesce(?1, id + 1)
            ORDER BY id DESC LIMIT ?2";
        let mut listed = Vec::new();
        let Some(db) = self.store().saved()? else {
            return Ok(listed);
        };
        for bug in rows::<Row>(&db, sql, (before, LISTED_MAX))? {
            assert!(before.is_none_or(|before| bug.id < before));
            listed.push(self.told(&bug)?);
        }
        assert!(listed.len() <= LISTED_MAX as usize);
        Ok(listed)
    }

    pub fn bug_counts(&self) -> Result<Value> {
        let sql = "SELECT json_object('open', count(*) - count(outcome), 'closed', count(outcome),
            'reported', count(*) FILTER (WHERE added_by = 'agent')) FROM line WHERE kind = 'bug'";
        Ok(self.read(sql, [])?.pop().unwrap_or_default())
    }
}
