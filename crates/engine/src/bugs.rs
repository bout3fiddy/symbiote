use crate::database::{Saving, rows};
use crate::line::{self, AGENT, Body, Bug, Draft, Progress, Row};
use crate::{Plan, Repo, Runtime, TITLE_BYTES_MAX, Trace};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::bug::{Tried, closes};
use symbiote_core::line::OPEN_MAX;
use symbiote_core::{Claim, Outcome, clipped};

const LISTED_MAX: u32 = 100;
const FITTING: &str = "SELECT json_quote(id) FROM line WHERE kind = 'bug' AND state = 'waiting'
    AND coalesce(body ->> '$.runtime', ?1) = ?1
    AND (body ->> '$.target' IS NULL
        OR body ->> '$.target' NOT IN (SELECT value FROM json_each(?2)))
    AND (body ->> '$.claim' IS NULL
        OR body ->> '$.target' IN (SELECT value FROM json_each(?3)))";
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
    let row = line::row(db, bug)?;
    let is_taken = row.state == Progress::Taken;
    if row.state == Progress::Done || is_taken && row.run != Some(run) {
        return Ok(());
    }
    let Some(end) = closes(row.report().is_some(), &tried(db, bug)?) else {
        return if is_taken {
            line::put_back(db, &row, 0)
        } else {
            Ok(())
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
    let above = row.parent.map(|above| line::row(db, above)).transpose()?;
    let runs = runs_on(db, bug)?;
    let is_finder = |row: &Row| runs.iter().any(|run| row.run == Some(run.run.id));
    let above = above.filter(|row| row.state == Progress::Taken && is_finder(row));
    let Some(above) = above else { return Ok(()) };
    if runs.last().is_some_and(Trace::is_invariant_wrong) {
        line::decline(db, &above)
    } else {
        line::looked(db, &above, end, true)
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
    let id = line::add(
        db,
        &Draft {
            parent,
            ..bug.draft()
        },
    )?;
    let row = line::row(db, id)?;
    let is_own = parent.is_none() || row.parent == parent;
    let is_free = row.state == Progress::Waiting && row.after_ms <= crate::now_ms()?;
    Ok((is_own && is_free).then_some(id))
}

fn told(db: &Connection, row: &Row) -> Result<Value> {
    let runs = runs_on(db, row.id)?;
    let last = runs.last();
    let state = match (row.outcome, last.map(|run| run.outcome)) {
        (Some(end), _) | (None, Some(Some(end @ Outcome::Ready))) => json!(end),
        (None, Some(None)) => json!("working"),
        _ => json!("waiting"),
    };
    assert!(!row.words.is_empty());
    assert!(state.is_string());
    Ok(json!({
        "id": row.id, "words": row.words, "target": row.bug()?.target, "added_ms": row.added_ms,
        "state": state, "runs": runs.iter().map(|run| run.run.id).collect::<Vec<_>>(),
        "title": last.and_then(|run| run.title.as_ref()),
        "answer": last.and_then(Trace::last_word),
        "fix": last.and_then(|run| run.run.proposal.as_ref()),
    }))
}

impl Repo {
    pub(crate) fn fitting_bugs(
        &self,
        runtime: Runtime,
        busy: &BTreeSet<String>,
        editable: &BTreeMap<String, String>,
    ) -> Result<BTreeSet<u64>> {
        assert!(busy.iter().all(|path| !path.is_empty()));
        let paths: Vec<_> = editable.keys().collect();
        let [runtime, busy, paths] = [json!(runtime), json!(busy), json!(paths)];
        let params = (runtime.as_str(), busy.to_string(), paths.to_string());
        let fitting = BTreeSet::from_iter(self.read::<u64>(FITTING, params)?);
        assert!(fitting.iter().all(|id| *id > 0));
        assert!(fitting.len() <= OPEN_MAX as usize);
        Ok(fitting)
    }

    pub(crate) fn row(&self, id: u64) -> Result<Row> {
        assert!(id > 0);
        assert!(self.state_dir.is_absolute());
        line::row(&self.store().open()?, id)
    }

    pub(crate) fn report_on(&self, bug: Option<u64>) -> Result<Option<String>> {
        assert_ne!(bug, Some(0));
        let row = bug.map(|bug| self.row(bug)).transpose()?;
        Ok(row.and_then(|row| row.report().cloned()))
    }

    pub(crate) fn finders(&self, run: &Trace) -> Result<Vec<String>> {
        assert_ne!(run.run.bug, Some(0));
        let key = run.fingerprint.as_deref();
        let (runs, finders) = related(&self.store().open()?, Some(run.run.id), key)?;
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
        told(&self.store().open()?, &row)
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
            listed.push(told(&db, &bug)?);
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
