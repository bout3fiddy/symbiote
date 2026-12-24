mod basis;
mod documents;
mod looks;
mod whole;

use crate::acceptance::Approval;
use crate::database::{self, Saving, rows};
use crate::{Repo, Runtime, Undo, journal::PROOF_BYTES_MAX};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use basis::{untried, write_down};
pub(crate) use looks::{decline, find_again, look_at, looked, passed_by, settle};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use symbiote_core::intent::{PLACES_MAX, plain, settled};
use symbiote_core::line::{Kind, OPEN_MAX, Waiting, line_up};
use symbiote_core::{Claim, Outcome, Severity};

pub const AGENT: &str = "agent";
pub const SYMBIOTE: &str = "symbiote";
const WORDS_CHARS_MAX: usize = 2000;
const ROW_BYTES_MAX: usize = PROOF_BYTES_MAX;
const LISTED_MAX: usize = 100;
const ABOVE_MAX: usize = 16;
const ADD: &str = "INSERT INTO line (kind, parent, words, body, added_by, run, same)
    VALUES (?1 ->> '$.kind', ?1 ->> '$.parent', ?1 ->> '$.words',
        ?1 ->> '$.body', ?1 ->> '$.added_by', ?1 ->> '$.run', ?2)
    ON CONFLICT (kind, same) WHERE state <> 'done' OR kind <> 'bug' AND outcome <> 'stale'
    DO UPDATE SET
        after_ms = iif(excluded.added_by = 'agent' AND state = 'waiting', 0, after_ms),
        words = iif(excluded.added_by = 'agent' AND state <> 'done', excluded.words, words),
        added_by = iif(excluded.added_by = 'agent' AND state <> 'done', 'agent', added_by)
    RETURNING id";
const TAKE: &str = "UPDATE line SET state = 'taken', run = ?2, tries = tries + 1
    WHERE id = ?1 AND state = 'waiting' AND after_ms <= ?3 RETURNING record";
const DONE: &str = "UPDATE line SET state = 'done', outcome = ?5
    WHERE id = ?1 AND state = 'taken' AND run = ?2 AND tries = ?3 AND after_ms = ?4";
const PUT_BACK: &str = "UPDATE line SET state = 'waiting', after_ms = max(?5, after_ms)
    WHERE id = ?1 AND state = 'taken' AND run = ?2 AND tries = ?3 AND after_ms = ?4";
const WRITE: &str = "UPDATE line SET body = ?5 ->> '$.body',
        state = iif(?6 IS NULL, 'taken', 'waiting'), tries = iif(?6 IS NULL, tries, 0),
        after_ms = iif(?6 IS NULL, after_ms, max(?6, after_ms + 1))
    WHERE id = ?1 AND state = 'taken' AND run = ?2 AND tries = ?3 AND after_ms = ?4
        AND kind = ?5 ->> '$.kind'";
const REOPEN: &str = "WITH RECURSIVE below (id) AS (
        SELECT line.id FROM json_each(?1) JOIN line ON line.id = value
        WHERE outcome IS NOT 'stale'
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE outcome IS NOT 'stale'
    )
    UPDATE line SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
    WHERE id IN (SELECT id FROM below) AND kind <> 'bug' AND outcome = 'interrupted'";
const WITHDRAW: &str = "UPDATE line SET state = 'done', outcome = ?2
    WHERE id = ?1 AND state = 'waiting'";
const OFFERED: &str = "WITH RECURSIVE up (id, kind, tries, is_reported, is_wide, harm, parent) AS (
        SELECT id, kind, tries, added_by = 'agent', body ->> '$.spans' IS NOT NULL, harm, parent
        FROM line
        WHERE state = 'waiting' AND after_ms <= ?1
        UNION ALL
        SELECT up.id, up.kind, up.tries, is_reported OR added_by = 'agent',
            is_wide OR line.body ->> '$.spans' IS NOT NULL, coalesce(up.harm, line.harm),
            line.parent
        FROM up JOIN line ON line.id = up.parent
    )
    SELECT json_object('id', id, 'kind', kind, 'tries', tries,
        'is_reported', json(iif(is_reported, 'true', 'false')),
        'is_wide', json(iif(is_wide, 'true', 'false')), 'harm', harm)
    FROM up WHERE parent IS NULL";
const ABOVE: &str = "WITH RECURSIVE up (id, parent) AS (
        SELECT id, parent FROM line WHERE id = ?1
        UNION ALL
        SELECT line.id, line.parent FROM up JOIN line ON line.id = up.parent
        LIMIT ?2
    )
    SELECT record FROM line WHERE id IN (SELECT id FROM up) ORDER BY id DESC";
const _: () = assert!(WORDS_CHARS_MAX * 4 < ROW_BYTES_MAX);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub path: String,
    pub oid: String,
    pub part: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Behaviour {
    pub source: String,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Formula {
    pub file: String,
    pub name: String,
    pub definition: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub source: String,
    pub words: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invariant {
    pub formula: Option<Formula>,
    pub harm: Severity,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Said>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub path: String,
    pub oid: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    pub how: String,
    pub files: Vec<Place>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bug {
    pub target: Option<String>,
    pub runtime: Option<Runtime>,
    pub claim: Option<Claim>,
    pub finder: Option<String>,
    pub undo: Option<Undo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "body", rename_all = "snake_case")]
pub enum Body {
    Project(Document),
    Behaviour(Behaviour),
    Invariant(Invariant),
    Files(Files),
    Bug(Bug),
    Approval(Box<Approval>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    Waiting,
    Taken,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub parent: Option<u64>,
    pub words: String,
    #[serde(flatten)]
    pub body: Body,
    pub added_by: String,
    pub run: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: u64,
    pub parent: Option<u64>,
    pub words: String,
    #[serde(flatten)]
    pub body: Body,
    pub added_by: String,
    pub added_ms: u64,
    pub state: Progress,
    pub outcome: Option<Outcome>,
    pub run: Option<u64>,
    pub tries: u32,
    pub after_ms: u64,
}

impl Bug {
    pub fn draft(self) -> Draft {
        let title = self.claim.as_ref().map(|claim| claim.title.clone());
        assert!(self.undo.is_none());
        assert!(title.is_some());
        Draft {
            parent: None,
            words: title.unwrap_or_default(),
            added_by: self.finder.clone().unwrap_or(SYMBIOTE.into()),
            body: Body::Bug(self),
            run: None,
        }
    }
}

impl Row {
    pub fn bug(&self) -> Result<&Bug> {
        assert!(self.id > 0);
        match &self.body {
            Body::Bug(bug) => Ok(bug),
            _ => bail!("row {} is no bug", self.id),
        }
    }

    pub(crate) fn report(&self) -> Option<&String> {
        let is_new = self.bug().is_ok_and(|bug| bug.undo.is_none());
        assert!(!self.words.is_empty());
        (is_new && self.added_by == AGENT).then_some(&self.words)
    }
}

impl Draft {
    fn same(&self) -> String {
        let words = plain(&self.words);
        let same = match &self.body {
            Body::Project(document) => json!([document.path, document.oid, document.part]),
            Body::Behaviour(_) => json!([words]),
            Body::Invariant(rule) if !rule.spans.is_empty() => json!([words, whole::WHOLE]),
            Body::Invariant(invariant) => {
                let formula = invariant.formula.as_ref();
                json!([
                    words,
                    formula.map(|rule| (&rule.file, &rule.name, settled(&rule.definition)))
                ])
            }
            Body::Files(place) => {
                let files = place.files.iter().map(|file| (&file.path, &file.oid));
                json!([self.parent, files.collect::<BTreeSet<_>>()])
            }
            Body::Bug(bug) => {
                let claim = bug.claim.as_ref();
                let title = claim.filter(|claim| claim.existing.is_some());
                json!([
                    claim.is_none().then_some(&self.words),
                    bug.target,
                    bug.undo,
                    claim.map(|claim| &claim.probe),
                    title.map(|claim| &claim.title)
                ])
            }
            Body::Approval(_) => json!([self.run]),
        };
        assert!(same.is_array());
        assert!(!words.is_empty());
        same.to_string()
    }
}

pub fn add(db: &Saving<'_>, draft: &Draft) -> Result<u64> {
    let is_said = !draft.words.trim().is_empty();
    ensure!(
        is_said && draft.words.chars().count() <= WORDS_CHARS_MAX,
        "say it in 1 to {WORDS_CHARS_MAX} characters"
    );
    if let Body::Files(place) = &draft.body {
        let is_few = (1..=PLACES_MAX).contains(&place.files.len());
        ensure!(is_few, "name 1 to {PLACES_MAX} files");
    }
    let is_proven = draft.run.is_some() || !matches!(draft.body, Body::Approval(_));
    ensure!(is_proven, "an approval needs the run that proved its fix");
    let record = database::record(draft, ROW_BYTES_MAX)?;
    let id = db.query_row(ADD, (record, draft.same()), |row| row.get(0))?;
    if draft.added_by == AGENT {
        reopen(db, &[id])?;
    }
    let sql = "SELECT count(*) FROM line WHERE state <> 'done'";
    let open: u32 = db.query_row(sql, [], |row| row.get(0))?;
    ensure!(open <= OPEN_MAX, "{OPEN_MAX} rows are open already");
    assert!(id > 0);
    assert!(open <= OPEN_MAX);
    Ok(id)
}

fn reopen(db: &Saving<'_>, rows: &[u64]) -> Result<()> {
    assert!(rows.iter().all(|row| *row > 0));
    let opened = db.execute(REOPEN, [json!(rows).to_string()])?;
    assert!(opened == 0 || !rows.is_empty());
    Ok(())
}

pub(crate) fn row(db: &Connection, id: u64) -> Result<Row> {
    let found = rows::<Row>(db, "SELECT record FROM line WHERE id = ?1", [id])?.pop();
    let row = found.with_context(|| format!("unknown row {id}"))?;
    assert_eq!(row.id, id);
    assert_eq!(row.state == Progress::Done, row.outcome.is_some());
    Ok(row)
}

pub fn take(db: &Saving<'_>, id: u64, run: u64, now_ms: u64) -> Result<Row> {
    assert!(run > 0);
    let taken = db.query_row(TAKE, (id, run, now_ms), |row| row.get::<_, String>(0));
    let taken = taken.optional()?;
    let row: Row = serde_json::from_str(&taken.context("the row is not waiting")?)?;
    assert_eq!((row.id, row.run), (id, Some(run)));
    assert!(row.state == Progress::Taken && row.tries > 0);
    assert!(row.after_ms <= now_ms);
    Ok(row)
}

fn changed(count: usize, id: u64) -> Result<()> {
    assert!(id > 0);
    assert!(count <= 1);
    ensure!(count == 1, "row {id} is in other hands");
    Ok(())
}

pub fn done(db: &Saving<'_>, row: &Row, outcome: Outcome) -> Result<()> {
    assert_eq!(row.state, Progress::Taken);
    assert_ne!(outcome, Outcome::Ready);
    let outcome = json!(outcome);
    let claim = (row.id, row.run, row.tries, row.after_ms, outcome.as_str());
    changed(db.execute(DONE, claim)?, row.id)
}

pub fn put_back(db: &Saving<'_>, row: &Row, after_ms: u64) -> Result<()> {
    assert_eq!(row.state, Progress::Taken);
    assert!(row.tries > 0);
    let claim = (row.id, row.run, row.tries, row.after_ms, after_ms);
    changed(db.execute(PUT_BACK, claim)?, row.id)
}

pub fn write(db: &Saving<'_>, row: &Row, after_ms: Option<u64>) -> Result<()> {
    assert_eq!(row.state, Progress::Taken);
    assert!(row.tries > 0);
    let body = database::record(&row.body, ROW_BYTES_MAX)?;
    let claim = (row.id, row.run, row.tries, row.after_ms, body, after_ms);
    changed(db.execute(WRITE, claim)?, row.id)
}

pub fn withdraw(db: &Saving<'_>, id: u64, outcome: Outcome) -> Result<()> {
    assert_ne!(outcome, Outcome::Ready);
    let outcome = json!(outcome);
    assert!(outcome.is_string());
    let ended = db.execute(WITHDRAW, (id, outcome.as_str()))?;
    changed(ended, id)
}

impl Repo {
    pub fn add_row(&self, draft: &Draft) -> Result<u64> {
        if !self.state_dir.try_exists()? {
            drop(self.transaction(true)?);
        }
        assert!(self.state_dir.is_absolute());
        assert!(!draft.added_by.is_empty());
        self.change(|db| add(db, draft))
    }

    pub fn rows(&self, kind: Option<Kind>, before: Option<u64>) -> Result<Vec<Row>> {
        let sql = "SELECT record FROM line
            WHERE kind = coalesce(?1, kind) AND id < coalesce(?2, id + 1)
            ORDER BY id DESC LIMIT ?3";
        let kind = json!(kind);
        let listed: Vec<Row> = self.read(sql, (kind.as_str(), before, LISTED_MAX as u32))?;
        assert!(listed.len() <= LISTED_MAX);
        assert!(listed.is_sorted_by(|newer, older| newer.id > older.id));
        Ok(listed)
    }

    pub fn above(&self, id: u64) -> Result<Vec<Row>> {
        let found: Vec<Row> = self.read(ABOVE, (id, ABOVE_MAX as u32))?;
        ensure!(!found.is_empty(), "unknown row {id}");
        assert_eq!(found[0].id, id);
        assert!(found.len() <= ABOVE_MAX);
        Ok(found)
    }

    pub fn offered(&self, now_ms: u64) -> Result<Vec<Waiting>> {
        let Some(db) = self.store().saved()? else {
            return Ok(vec![]);
        };
        let taken = "SELECT json_quote(kind) FROM line WHERE state = 'taken' AND id NOT IN (
            SELECT parent FROM line WHERE state <> 'done' AND parent IS NOT NULL)";
        let taken = rows::<Kind>(&db, taken, [])?;
        let waiting = rows::<Waiting>(&db, OFFERED, [now_ms])?;
        assert!(waiting.len() <= OPEN_MAX as usize);
        assert!(taken.len() <= OPEN_MAX as usize);
        Ok(line_up(waiting, &taken))
    }
}
