use crate::database::{self, Saving, rows};
use crate::{Plan, Repo, Runtime, TITLE_BYTES_MAX, Trace, Undo};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::bug::{LINE_MAX, Tried, Waiting, closes, line_up};
use symbiote_core::{Claim, Outcome, clipped};

const WORDS_CHARS_MAX: usize = 2000;
const BUG_BYTES_MAX: usize = 4 * crate::PROBE_BYTES_MAX;
const LISTED_MAX: u32 = 100;
const ADD: &str = "INSERT INTO bug (words, target, runtime, claim, finder, undo)
    VALUES (?1 ->> '$.words', ?1 ->> '$.target', ?1 ->> '$.runtime',
        ?1 ->> '$.claim', ?1 ->> '$.finder', ?1 ->> '$.undo')
    ON CONFLICT (same) WHERE closed IS NULL DO UPDATE SET closed = closed
    RETURNING id";
const WAITING: &str = "SELECT json_array(id, kind, tries, claim ->> '$.severity') FROM bugs
    WHERE closed IS NULL AND NOT is_held AND coalesce(runtime, ?1) = ?1
        AND (target IS NULL OR target NOT IN (SELECT value FROM json_each(?2)))
        AND (claim IS NULL OR target IN (SELECT value FROM json_each(?3)))";
const RELATED: &str = "SELECT record FROM trace WHERE id IN (
    SELECT id FROM run WHERE id = ?1 OR record ->> '$.fingerprint' = ?2
    UNION SELECT id FROM run WHERE record ->> '$.run.bug' IN (
        SELECT record ->> '$.run.bug' FROM run WHERE id = ?1 OR record ->> '$.fingerprint' = ?2
    )) ORDER BY id";
const _: () = {
    assert!(WORDS_CHARS_MAX * 4 < BUG_BYTES_MAX);
    assert!(TITLE_BYTES_MAX < WORDS_CHARS_MAX);
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bug {
    pub id: u64,
    pub words: Option<String>,
    pub target: Option<String>,
    pub runtime: Option<Runtime>,
    pub claim: Option<Claim>,
    pub finder: Option<String>,
    pub undo: Option<Undo>,
    pub added_ms: u64,
    pub closed: Option<Outcome>,
}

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
    let sql = "SELECT json_quote(finder) FROM bug
        WHERE finder IS NOT NULL AND id IN (SELECT value FROM json_each(?1))";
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

pub(crate) fn settle(db: &Saving<'_>, bug: u64) -> Result<()> {
    assert!(bug > 0);
    let sql = "SELECT words IS NOT NULL FROM bug WHERE id = ?1 AND closed IS NULL";
    let is_reported = db.query_row(sql, [bug], |row| row.get(0)).optional()?;
    let Some(is_reported) = is_reported else {
        return Ok(());
    };
    if let Some(end) = closes(is_reported, &tried(db, bug)?) {
        let sql = "UPDATE bug SET closed = ?2 WHERE id = ?1";
        let closed = db.execute(sql, (bug, json!(end).as_str()))?;
        assert_eq!(closed, 1);
    }
    Ok(())
}

pub(crate) fn add(db: &Saving<'_>, bug: &Bug) -> Result<u64> {
    assert_eq!(bug.id, 0);
    assert!(bug.closed.is_none());
    let record = database::record(bug, BUG_BYTES_MAX)?;
    let id = db.query_row(ADD, [record], |row| row.get(0))?;
    assert_ne!(id, 0);
    let sql = "SELECT count(*) FROM bug WHERE closed IS NULL";
    let open: u32 = db.query_row(sql, [], |row| row.get(0))?;
    assert!(open > 0);
    ensure!(open <= LINE_MAX, "{LINE_MAX} bugs are open already");
    Ok(id)
}

pub(crate) fn adopt(
    db: &Saving<'_>,
    plan: &Plan,
    claim: &Claim,
    finder: Option<String>,
) -> Result<Option<u64>> {
    assert!(plan.editable.contains_key(&plan.target));
    assert!(claim.probe.len() <= crate::PROBE_BYTES_MAX);
    let bug = Bug {
        target: Some(plan.target.clone()),
        runtime: Some(plan.recipe.runtime),
        claim: Some(claim.clone()),
        finder,
        ..Bug::default()
    };
    let sql = "SELECT json_quote(id) FROM bugs WHERE id = ?1 AND NOT is_held";
    Ok(rows(db, sql, [add(db, &bug)?])?.pop())
}

impl Repo {
    pub fn add_bug(&self, bug: &Bug) -> Result<u64> {
        if !self.state_dir.try_exists()? {
            drop(self.transaction(true)?);
        }
        self.change(|db| add(db, bug))
    }

    pub(crate) fn waiting_bugs(
        &self,
        runtime: Runtime,
        busy: &BTreeSet<String>,
        editable: &BTreeMap<String, String>,
    ) -> Result<Vec<Waiting>> {
        assert!(busy.iter().all(|path| !path.is_empty()));
        let paths: Vec<_> = editable.keys().collect();
        let [runtime, busy, paths] = [json!(runtime), json!(busy), json!(paths)];
        let params = (runtime.as_str(), busy.to_string(), paths.to_string());
        self.read(WAITING, params).map(line_up)
    }

    pub(crate) fn bug(&self, id: u64) -> Result<Bug> {
        assert!(id > 0);
        let sql = "SELECT record FROM bugs WHERE id = ?1";
        let bug = self.read::<Bug>(sql, [id])?.pop().context("unknown bug")?;
        assert_eq!(bug.id, id);
        Ok(bug)
    }

    pub(crate) fn words(&self, bug: Option<u64>) -> Result<Option<String>> {
        assert_ne!(bug, Some(0));
        let sql = "SELECT json_quote(words) FROM bug WHERE id = ?1 AND words IS NOT NULL";
        Ok(self.read(sql, [bug])?.pop())
    }

    pub(crate) fn finders(&self, run: &Trace) -> Result<Vec<String>> {
        assert_ne!(run.run.bug, Some(0));
        let key = run.fingerprint.as_deref();
        let (runs, finders) = related(&self.store().open()?, Some(run.run.id), key)?;
        ensure!(
            runs.iter().any(|saved| saved.run.id == run.run.id),
            "missing trace"
        );
        Ok(finders)
    }

    pub(crate) fn is_open(&self, bug: u64) -> Result<bool> {
        assert!(bug > 0);
        let sql = "SELECT json_quote(id) FROM bug WHERE id = ?1 AND closed IS NULL";
        Ok(!self.read::<u64>(sql, [bug])?.is_empty())
    }

    pub fn report_bug(
        &self,
        words: &str,
        target: Option<&str>,
        test: Option<String>,
    ) -> Result<Value> {
        let words = words.trim();
        ensure!(
            (1..=WORDS_CHARS_MAX).contains(&words.chars().count()),
            "say what goes wrong, in up to {WORDS_CHARS_MAX} characters"
        );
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
        assert!(!title.is_empty());
        let id = self.add_bug(&Bug {
            words: Some(words.to_owned()),
            target: target.map(str::to_owned),
            runtime,
            claim: test.map(|probe| Claim {
                title,
                probe,
                ..Claim::default()
            }),
            ..Bug::default()
        })?;
        let mut listed = self.bugs(Some(id + 1))?;
        ensure!(!listed.is_empty(), "lost the bug");
        assert_eq!(listed[0]["id"], id);
        Ok(listed.swap_remove(0))
    }

    pub fn bugs(&self, before: Option<u64>) -> Result<Vec<Value>> {
        let sql = "SELECT record FROM bugs WHERE words IS NOT NULL AND id < coalesce(?1, id + 1)
            ORDER BY id DESC LIMIT ?2";
        let mut listed = Vec::new();
        let Some(db) = self.store().saved()? else {
            return Ok(listed);
        };
        for bug in rows::<Bug>(&db, sql, (before, LISTED_MAX))? {
            assert!(before.is_none_or(|before| bug.id < before));
            let runs = runs_on(&db, bug.id)?;
            let last = runs.last();
            let state = match (bug.closed, last.map(|run| run.outcome)) {
                (Some(end), _) | (None, Some(Some(end @ Outcome::Ready))) => json!(end),
                (None, Some(None)) => json!("working"),
                _ => json!("waiting"),
            };
            listed.push(json!({
                "id": bug.id, "words": bug.words, "target": bug.target, "added_ms": bug.added_ms,
                "state": state, "runs": runs.iter().map(|run| run.run.id).collect::<Vec<_>>(),
                "title": last.and_then(|run| run.title.as_ref()),
                "answer": last.and_then(Trace::last_word),
                "fix": last.and_then(|run| run.run.proposal.as_ref()),
            }));
        }
        assert!(listed.len() <= LISTED_MAX as usize);
        Ok(listed)
    }

    pub fn bug_counts(&self) -> Result<Value> {
        let sql = "SELECT json_object('open', count(*) - count(closed), 'closed', count(closed),
            'reported', count(words)) FROM bug";
        Ok(self.read(sql, [])?.pop().unwrap_or_default())
    }
}
