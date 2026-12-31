mod basis;
mod changes;
mod documents;
mod looks;
mod rule;
mod told;
mod whole;

use crate::acceptance::Approved;
use crate::database::{self, Reader, Saving, rows};
use crate::{Overruled, Repo, Runtime, Undo, journal::PROOF_BYTES_MAX};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use basis::{missed, put_off, standing, untried, write_down};
use changes::look_again;
pub(crate) use changes::{refuse_files, restore_bugs};
pub(crate) use looks::{answer, conclude, decline, look_at, looked, note_read, refuse, settle};
pub(crate) use rule::leave_behind;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::accept::Priority;
use symbiote_core::economy::Searches;
pub use symbiote_core::intent::Said;
use symbiote_core::intent::{self, ACTION_CHARS_MAX, Hint, PLACES_MAX, plain, settled};
use symbiote_core::line::{Kind, Last, OPEN_MAX, Rank, Seats, Waiting, is_quiet, line_up};
use symbiote_core::pace::DAY_MS;
use symbiote_core::{Action, Claim, Outcome, Severity};
pub use told::Told;
pub(crate) use told::{drop_bug, hand_over, unused};

pub const AGENT: &str = "agent";
pub const IDLE: &str = "idle";
pub const SYMBIOTE: &str = "symbiote";
pub(crate) const NO_MODELS: [&str; 3] = [AGENT, IDLE, SYMBIOTE];
pub(crate) const WORDS_CHARS_MAX: usize = 2000;
const ROW_BYTES_MAX: usize = PROOF_BYTES_MAX;
const LISTED_MAX: usize = 100;
pub(crate) const ABOVE_MAX: usize = 16;
const MARK_ROWS_MAX: usize = 256;
pub(crate) const BOOKS: &str =
    "SELECT id, words, harm, outcome, body ->> '$.name' AS name, body ->> '$.action' AS action
    FROM line
    WHERE kind = 'invariant' AND body ->> '$.spans' IS NOT NULL AND body ->> '$.book' IS NULL
        AND coalesce(outcome, '') NOT IN ('stale', 'declined', 'disputed')";
pub(crate) const RULED: &str = "SELECT id, words, body ->> '$.book' AS book,
        body -> '$.spans' AS spans FROM line
    WHERE kind = 'invariant' AND body ->> '$.spans' IS NOT NULL
        AND added_by <> 'symbiote' AND body ->> '$.book' IN (SELECT id FROM book)
        AND coalesce(outcome, '') NOT IN ('stale', 'declined', 'disputed')";
const ADD: &str = "INSERT INTO line (kind, parent, words, body, added_by, run, same)
    VALUES (?1 ->> '$.kind', ?1 ->> '$.parent', ?1 ->> '$.words',
        ?1 ->> '$.body', ?1 ->> '$.added_by', ?1 ->> '$.run', ?2)
    ON CONFLICT (kind, same)
        WHERE state <> 'done' OR kind NOT IN ('bug', 'files') AND outcome <> 'stale'
    DO UPDATE SET
        after_ms = iif(excluded.added_by = 'agent' AND state = 'waiting', 0, after_ms),
        words = iif(excluded.added_by = 'agent' AND state <> 'done', excluded.words, words),
        added_by = iif(excluded.added_by = 'agent' AND
            (state <> 'done' OR outcome = 'interrupted'), 'agent', added_by)
    RETURNING id";
const TAKE: &str =
    "UPDATE line SET state = 'taken', run = ?2, tries = tries + 1, takes = takes + 1,
        misses = 0
    WHERE id = ?1 AND state = 'waiting' AND after_ms <= ?3 AND (kind <> 'files' OR parent NOT IN (
        SELECT id FROM line WHERE kind = 'invariant'
            AND outcome IN ('disputed', 'stale', 'duplicate', 'declined'))) RETURNING record";
const DONE: &str = "UPDATE line SET state = 'done', outcome = ?3,
        body = json_remove(body, '$.attempts.passed', '$.attempts.failures',
            '$.group', '$.on', '$.reading', '$.rest_until_ms')
    WHERE id = ?1 AND state = 'taken' AND takes = ?2";
const PUT_BACK: &str = "UPDATE line SET state = 'waiting', after_ms = ?3, tries = ?4
    WHERE id = ?1 AND state = 'taken' AND takes = ?2";
const WRITE: &str = "UPDATE line SET
        added_ms = iif(kind = 'proof' AND body ->> '$.step.judge' IS NOT NULL
            AND ?3 ->> '$.body.step.repair' IS NOT NULL, ?5, added_ms),
        body = ?3 ->> '$.body', after_ms = coalesce(?4, after_ms),
        state = iif(?4 IS NULL, 'taken', 'waiting'), tries = iif(?4 IS NULL, tries, 0)
    WHERE id = ?1 AND state = 'taken' AND takes = ?2 AND kind = ?3 ->> '$.kind'";
const REOPEN: &str = "WITH RECURSIVE below (id) AS (
        SELECT line.id FROM json_each(?1) JOIN line ON line.id = value
        WHERE outcome IS NOT 'stale'
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE outcome IS NOT 'stale'
    )
    UPDATE OR IGNORE line SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
    WHERE id IN (SELECT id FROM below) AND outcome = 'interrupted'
        AND kind IN ('project', 'behaviour', 'invariant', 'files')";
const OPEN: &str = "SELECT record FROM line WHERE run = ?1 AND kind IN ('proof', 'fix')
        AND state IN ('waiting', 'taken') ORDER BY kind, same LIMIT 1";
const CLOSE: &str = "UPDATE line SET state = 'done', outcome = ?2,
        body = json_remove(body, '$.attempts.passed')
    WHERE run = ?1 AND kind IN ('proof', 'fix') AND state IN ('waiting', 'taken')";
const WITHDRAW: &str = "UPDATE line SET state = 'done', outcome = ?2,
        body = json_remove(body, '$.attempts.passed', '$.group', '$.on', '$.reading',
            '$.rest_until_ms')
    WHERE id = ?1 AND state = 'waiting'";
const DUE: &str = "kind = 'approval' AND state IN ('waiting', 'taken')
        AND run IS NOT NULL AND body ->> '$.merged_nr' IS NULL
    OR kind IN ('project', 'behaviour', 'invariant', 'bug', 'proof', 'fix')
        AND state = 'waiting' AND after_ms <= ?1 AND (kind <> 'fix' OR run IS NOT NULL)
    OR id IN (SELECT value FROM json_each(?3))";
const UP: &str = "up (id, asked, is_idle, is_wide, is_guess, security, is_urgent,
        harm, unproved, bug_ms, rest_until_ms, target, parent) AS (
        SELECT id, CASE added_by WHEN 'agent' THEN 1 + (kind = 'bug')
                WHEN 'symbiote' THEN iif(kind = 'files', NULL, 0) ELSE 0 END, added_by = 'idle',
            iif(kind = 'invariant', body ->> '$.spans' IS NOT NULL, 0),
            iif(kind = 'behaviour', body ->> '$.starts' IS NOT NULL, 0),
            iif(kind = 'invariant', body ->> '$.security' IS 1, 0),
            CASE WHEN kind = 'bug' THEN body ->> '$.update' IS NOT NULL OR harm IS 'critical'
                WHEN kind NOT IN ('proof', 'fix', 'approval') THEN 0 END,
            iif(kind IN ('bug', 'invariant'), harm, NULL),
            kind = 'bug' AND body ->> '$.harm' IS NULL
                OR kind = 'proof' AND json_type(body, '$.step.repair') IS NULL,
            iif(kind = 'bug', added_ms, NULL), iif(kind = 'bug', body ->> '$.rest_until_ms', NULL),
            iif(kind = 'bug', body ->> '$.target', NULL), parent
        FROM line
        WHERE STARTS_HERE
        UNION ALL
        SELECT up.id, iif(line.outcome = 'landed', nullif(asked, 0),
                max(asked, iif(added_by = 'agent', 1 + (line.kind = 'bug'), 0))),
            is_idle OR added_by = 'idle' AND line.outcome IS NOT 'landed',
            iif(kind = 'invariant', is_wide OR body ->> '$.spans' IS NOT NULL, is_wide),
            iif(kind = 'behaviour', is_guess OR body ->> '$.starts' IS NOT NULL, is_guess),
            iif(kind = 'invariant', security OR body ->> '$.security' IS 1, security),
            coalesce(is_urgent, iif(line.kind = 'bug',
                line.body ->> '$.update' IS NOT NULL OR line.harm IS 'critical', NULL)),
            CASE WHEN unproved AND line.kind = 'invariant' AND (line.harm IS 'critical'
                    OR line.harm IS 'high' AND up.harm IS NOT 'critical')
                THEN line.harm ELSE coalesce(up.harm, line.harm) END,
            unproved AND (line.kind != 'bug' OR body ->> '$.harm' IS NULL),
            coalesce(bug_ms, iif(line.kind = 'bug', added_ms, NULL)),
            coalesce(rest_until_ms, iif(line.kind = 'bug', body ->> '$.rest_until_ms', NULL)),
            coalesce(target, iif(line.kind = 'bug', body ->> '$.target', NULL)), line.parent
        FROM up JOIN line ON line.id = up.parent
    )";
const TODAY: &str = "SELECT record ->> '$.run.row' FROM run WHERE record ->> '$.started_ms' >= ?1";
const LAST: &str = "SELECT coalesce(record ->> '$.run.bug', record ->> '$.run.row')
    FROM (SELECT record FROM run ORDER BY id DESC LIMIT 64)";
const WAS_IDLE: &str = "SELECT json_quote(is_idle) FROM up JOIN (
        SELECT max(id) AS last, coalesce(record ->> '$.run.bug', record ->> '$.run.row') AS id
        FROM (SELECT id, record FROM run ORDER BY id DESC LIMIT 64) GROUP BY 2) USING (id)
    WHERE up.parent IS NULL AND asked IS NOT 2
    ORDER BY last DESC LIMIT 1";
const STARTS: &str = "SELECT json_quote(count(*)) FROM run
    WHERE record ->> '$.run.search.after' IS NOT NULL";
const HUNTS: &str = "SELECT json_quote(count(*) + (SELECT count(*) FROM run
        WHERE record ->> '$.started_ms' >= ?1 AND record ->> '$.run.search' = 'map'))
    FROM due JOIN up USING (id) JOIN line USING (id)
    WHERE up.parent IS NULL AND kind = 'files' AND asked IS NOT TRUE";
const COLLECTED: &str = "(kind = 'proof' AND state = 'waiting'
    AND json_type(body, '$.step.repair') IS NOT NULL
    AND coalesce(json_array_length(body, '$.step.repair.rest'), 0) = 0)";
const DRAFTED: &str = "(EXISTS (SELECT 1 FROM stage
        WHERE stage.run = line.run AND stage.record ->> '$.action' = 'repair')
    OR EXISTS (SELECT 1 FROM attempt
        WHERE attempt.run = line.run AND attempt.record ->> '$.action' = 'repair'))";
const BEHIND: &str = "kind = 'proof' AND json_type(body, '$.step.repair') IS NOT NULL
    AND (run IN (SELECT own FROM carried)
        OR EXISTS (SELECT 1 FROM unseen) AND (
            (SELECT record ->> '$.run.target' FROM run WHERE id = line.run)
                IN (SELECT path FROM unseen)
            OR EXISTS (SELECT 1 FROM json_each(body, '$.step.repair.rest')
                WHERE value ->> '$.target' IN (SELECT path FROM unseen)))
        OR body ->> '$.step.repair.update' IS NULL AND run NOT IN (SELECT lead FROM open)
            AND (SELECT record ->> '$.run.target' FROM run WHERE id = line.run)
                IN (SELECT path FROM blocked WHERE is_active OR NOT DRAFTED))";
const OPENED: &str = "open (lead, kind, is_free) AS MATERIALIZED (
        SELECT run, kind, run IN (SELECT value FROM json_each('VISIBLE'))
            OR run IN (SELECT run FROM line
                WHERE kind = 'fix' AND state = 'waiting' AND run IS NOT NULL
                    AND body ->> '$.attempts.held' IS NOT NULL)
        FROM line WHERE kind IN ('approval', 'proof', 'fix') AND state IN ('waiting', 'taken')
            AND run IS NOT NULL AND (kind <> 'proof'
                OR json_type(body, '$.step.repair') IS NOT NULL AND NOT COLLECTED)
    ), carried (own, path, lead, is_free) AS MATERIALIZED (
        SELECT value ->> '$.run', value ->> '$.target', lead, is_free
        FROM open JOIN run ON run.id = lead, json_each(
            coalesce(proof -> '$.candidate.proof.rest', proof -> '$.proof.rest'))
    )";
const RESERVED: &str = "changed (lead, path) AS MATERIALIZED (
        SELECT lead, value FROM busy JOIN run ON run.id = lead, json_each(record, '$.changed')
    ), reserved (path) AS (
        SELECT record ->> '$.run.target' FROM busy JOIN run ON run.id = lead
        UNION SELECT path FROM changed
        UNION SELECT path FROM carried JOIN busy USING (lead)
    )";
const HELD: &str = "OPENED, busy (lead) AS (
        SELECT lead FROM open WHERE NOT is_free
    ), RESERVED, unseen (path) AS MATERIALIZED (
        SELECT path FROM changed WHERE lead IN (SELECT value FROM json_each('MISSING'))
    ), updating (lead, manifest, lockfile) AS MATERIALIZED (
        SELECT run, body ->> '$.update.manifest', body ->> '$.update.lockfile' FROM line
        WHERE kind = 'bug' AND state = 'taken' AND body ->> '$.update' IS NOT NULL
            AND (run IN (SELECT run FROM next) OR run IN (SELECT lead FROM busy))
    ), held (path) AS MATERIALIZED (
        SELECT path FROM reserved
        UNION SELECT manifest FROM updating
        UNION SELECT lockfile FROM updating
    ), blocked (path, is_active) AS MATERIALIZED (
        SELECT manifest, 1 FROM updating UNION SELECT lockfile, 1 FROM updating
        UNION
        SELECT value, 0 FROM line, json_each(body, '$.update')
        WHERE kind = 'bug' AND state = 'waiting' AND after_ms <= 1000 * unixepoch()
            AND body ->> '$.update' IS NOT NULL AND key IN ('manifest', 'lockfile')
    )";
const PLACES: &str = "SELECT json_array(id, parent,
        CASE added_by WHEN 'agent' THEN 1 WHEN 'symbiote' THEN 2 WHEN 'idle' THEN 3 ELSE 0 END,
        run, tries, CASE WHEN run IS NOT NULL THEN (
            SELECT record ->> '$.run.search.after' FROM run
            WHERE run.id = line.run AND record ->> '$.run.row' = line.id) END,
        state = 'done', added_ms, misses, iif(?2, body -> '$.files', NULL))
    FROM line WHERE kind = 'files' AND state = 'waiting' AND after_ms <= ?1 AND parent NOT IN (
        SELECT id FROM line WHERE kind = 'invariant'
            AND outcome IN ('disputed', 'stale', 'duplicate', 'declined'))";
const OFFERED: &str = "SELECT json_array(json_array(
        id, iif(kind = 'bug' AND body ->> '$.claim' IS NULL, 'invariant', kind),
        run, tries, coalesce(looks, 0),
        NULL, json('false'),
        coalesce(bug_ms, iif(kind = 'files', 0, added_ms)), misses, CASE kind
            WHEN 'project' THEN iif(body ->> '$.path' = '.' OR body ->> '$.path' GLOB '*.tla',
                'derive', 'read')
            WHEN 'behaviour' THEN 'derive'
            WHEN 'invariant' THEN 'find'
            WHEN 'files' THEN 'hunt'
            WHEN 'bug' THEN iif(body ->> '$.claim' IS NULL, 'find', 'prove')
            WHEN 'proof' THEN iif(json_type(body, '$.step.repair') IS NULL, 'judge', 'repair')
            WHEN 'fix' THEN iif(body ->> '$.step.review' IS NULL, 'verify', 'review')
            ELSE 'land' END,
        iif(CASE kind
            WHEN 'bug' THEN EXISTS (SELECT 1 FROM held WHERE path IN (
                body ->> '$.update.manifest', body ->> '$.update.lockfile'))
            WHEN 'proof' THEN BEHIND END, json('true'), json('false')),
        CASE asked WHEN 2 THEN 'report' WHEN 1 THEN 'asked' ELSE 'own' END,
        iif(is_idle, json('true'), json('false')), iif(is_wide, json('true'), json('false')),
        iif(security, json('true'), json('false')),
        iif(is_guess AND kind IN ('behaviour', 'invariant', 'files')
            OR kind = 'files' AND added_by = 'symbiote', json('true'), json('false')),
        iif(is_urgent, json('true'), json('false')), up.harm, up.rest_until_ms,
        CASE WHEN COLLECTED THEN added_ms END), up.target,
        CASE WHEN kind = 'proof' AND DRAFTED THEN 1
            WHEN kind = 'bug' AND run IS NOT NULL THEN EXISTS (
                SELECT 1 FROM run WHERE id = line.run AND record ->> '$.run.proposal' IS NOT NULL)
            WHEN kind = 'proof' AND body ->> '$.attempts.retries.known' THEN EXISTS (
                SELECT 1 FROM run WHERE record ->> '$.run.bug' = +line.parent
                    AND record ->> '$.run.proposal' IS NOT NULL)
            ELSE 0 END,
        CASE WHEN kind IN ('proof', 'fix') AND run IN (SELECT lead FROM carried) THEN json((
            SELECT json_group_array(DISTINCT json_array(b.harm, b.added_ms))
            FROM carried JOIN run r ON r.id = own JOIN line b ON b.id = r.record ->> '$.run.bug'
            WHERE lead = line.run)) END)
    FROM up JOIN line USING (id) LEFT JOIN (
        SELECT parent AS looked, sum(iif(state = 'done', tries, (state = 'taken') + (
            SELECT count(*) FROM run WHERE record ->> '$.run.row' = +line.id
                AND record ->> '$.outcome' NOT IN ('stale', 'interrupted')))) AS looks FROM line
        WHERE kind = 'files' AND (state = 'taken' OR state = 'waiting' AND tries > 0
            OR state = 'done' AND outcome NOT IN ('stale', 'interrupted'))
        GROUP BY parent
    ) ON kind = 'files' AND looked = line.parent
    WHERE up.parent IS NULL AND (NOT ?2 OR asked IN (1, 2))";
pub(crate) const ABOVE: &str = "WITH RECURSIVE up (id, kind, parent) AS (
        SELECT id, kind, parent FROM line WHERE id = ?1
        UNION ALL
        SELECT line.id, line.kind, line.parent FROM up JOIN line ON line.id = up.parent
        WHERE NOT (up.kind = 'bug' AND line.kind = 'fix')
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Behaviour {
    pub source: String,
    pub quote: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starts: Vec<Said>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrong: Option<String>,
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
pub struct Invariant {
    pub formula: Option<Formula>,
    pub harm: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Hint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<(u64, Hint)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Said>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub security: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrong: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_source_wrong: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overruled: Vec<Overruled>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Find {
    pub key: String,
    pub words: String,
    pub replay: String,
    pub commit: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bug {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest_until_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading: Option<Box<Value>>,
    pub target: Option<String>,
    pub runtime: Option<Runtime>,
    pub claim: Option<Claim>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harm: Option<Severity>,
    pub finder: Option<String>,
    pub hunt: Option<u64>,
    pub undo: Option<Undo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overruled: Vec<Overruled>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<Box<symbiote_core::Update>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "body", rename_all = "snake_case")]
pub enum Body {
    Project(Document),
    Behaviour(Behaviour),
    Invariant(Invariant),
    Files(Files),
    Bug(Bug),
    Proof(Value),
    Fix(Value),
    Approval(Approved),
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
    pub takes: u32,
    pub after_ms: u64,
}

pub(crate) struct Queue {
    pub(crate) waiting: Vec<Waiting>,
    pub(crate) offered: Vec<Waiting>,
    pub(crate) piles: crate::round::list::Collection,
    pub(crate) seats: Seats,
}

impl Queue {
    pub(crate) fn is_quiet(&self, tried: &BTreeSet<u64>, can_hunt: bool) -> bool {
        let mut waiting = self.waiting.clone();
        waiting.retain(|row| row.kind >= Kind::Bug || !tried.contains(&row.id));
        assert!(waiting.len() + tried.len() >= self.waiting.len());
        waiting.retain(|row| can_hunt || row.kind != Kind::Files);
        assert!(waiting.len() <= self.waiting.len());
        is_quiet(&waiting)
    }
}

impl Bug {
    pub(crate) fn severity(&self) -> Option<Severity> {
        self.harm.or_else(|| self.claim.as_ref()?.severity)
    }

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

impl Body {
    pub const fn promise(source: String, quote: String) -> Self {
        Self::Behaviour(Behaviour {
            source,
            quote,
            starts: Vec::new(),
            wrong: None,
        })
    }

    fn behaviour(source: &str, told: &intent::Behaviour) -> Self {
        assert!(!told.words.is_empty());
        assert_ne!(told.quote.is_empty(), told.starts.is_empty());
        Self::Behaviour(Behaviour {
            source: source.to_owned(),
            quote: told.quote.clone(),
            starts: told.starts.clone(),
            wrong: None,
        })
    }

    pub const fn rule(formula: Option<Formula>, harm: Severity, spans: Vec<Said>) -> Self {
        assert!(formula.is_none() || spans.is_empty());
        Self::Invariant(Invariant {
            formula,
            harm,
            hint: None,
            hints: Vec::new(),
            spans,
            book: None,
            covered_by: None,
            name: None,
            action: None,
            security: false,
            wrong: None,
            is_source_wrong: false,
            overruled: Vec::new(),
        })
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Project(_) => Kind::Project,
            Self::Behaviour(_) => Kind::Behaviour,
            Self::Invariant(_) => Kind::Invariant,
            Self::Files(_) => Kind::Files,
            Self::Bug(_) => Kind::Bug,
            Self::Proof(_) => Kind::Proof,
            Self::Fix(_) => Kind::Fix,
            Self::Approval(_) => Kind::Approval,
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
        let is_own = |bug: &Bug| bug.claim.is_none() || self.parent.is_none() || bug.hunt.is_none();
        let is_new = self
            .bug()
            .is_ok_and(|bug| bug.undo.is_none() && is_own(bug));
        assert!(!self.words.is_empty());
        (is_new && self.added_by == AGENT).then_some(&self.words)
    }
}

impl Draft {
    pub(crate) fn same(&self) -> String {
        let words = plain(&self.words);
        let same = match &self.body {
            Body::Project(document) if document.action.is_some() => {
                json!([document.path, document.action])
            }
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
            Body::Bug(Bug {
                update: Some(update),
                ..
            }) => json!([update.package]),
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
            Body::Fix(edit) if self.run.is_none() => json!([self.parent, edit]),
            Body::Proof(next) | Body::Fix(next) => json!([self.run, next["attempts"]["retries"]]),
            Body::Approval(Approved::Given {}) => json!([self.run, self.parent]),
            Body::Approval(_) => json!([self.run]),
        };
        assert!(same.is_array());
        assert!(!words.is_empty());
        same.to_string()
    }
}

pub fn add(db: &Saving<'_>, draft: &Draft) -> Result<u64> {
    add_as(db, draft, None)
}

pub(crate) fn add_as(db: &Saving<'_>, draft: &Draft, same: Option<&str>) -> Result<u64> {
    let is_said = !draft.words.trim().is_empty();
    ensure!(
        is_said && draft.words.chars().count() <= WORDS_CHARS_MAX,
        "say it in 1 to {WORDS_CHARS_MAX} characters"
    );
    if let Body::Files(place) = &draft.body {
        let is_few = (1..=PLACES_MAX).contains(&place.files.len());
        ensure!(is_few, "name 1 to {PLACES_MAX} files");
    }
    let is_given = draft.added_by == AGENT && draft.body.kind() >= Kind::Fix;
    ensure!(
        draft.run.is_some() || is_given || draft.body.kind() < Kind::Proof,
        "it needs the run that proved it"
    );
    let record = database::record(draft, ROW_BYTES_MAX)?;
    let id = db.query_row(
        ADD,
        (record, same.map_or_else(|| draft.same(), str::to_owned)),
        |row| row.get(0),
    )?;
    if draft.added_by == AGENT {
        reopen(db, &[id])?;
    }
    if draft.run.is_none() {
        db.added.borrow_mut().insert(draft.body.kind());
    }
    assert!(id > 0);
    assert!(draft.run.is_some() || db.added.borrow().contains(&draft.body.kind()));
    Ok(id)
}

pub(crate) fn check_limit(db: &Connection, kind: Kind) -> Result<()> {
    assert!(!db.is_autocommit());
    let sql = "SELECT count(*) FROM line WHERE kind = ?1 AND state IN ('waiting', 'taken')";
    let kind = json!(kind);
    assert!(kind.is_string());
    let open: u32 = db.query_row(sql, [kind.as_str()], |row| row.get(0))?;
    ensure!(
        open <= OPEN_MAX,
        "{OPEN_MAX} rows of this kind are open already"
    );
    assert!(open <= OPEN_MAX);
    Ok(())
}

fn reopen(db: &Saving<'_>, rows: &[u64]) -> Result<()> {
    assert!(rows.iter().all(|row| *row > 0));
    let opened = db.execute(REOPEN, [json!(rows).to_string()])?;
    assert!(opened == 0 || !rows.is_empty());
    Ok(())
}

type Member = (Option<Severity>, u64);
type Offer = (Waiting, Option<String>, u8, Option<Vec<Member>>);

#[derive(Deserialize)]
struct Candidate {
    id: u64,
    parent: Option<u64>,
    source: u8,
    run: Option<u64>,
    tries: u32,
    after: Option<u64>,
    spare: u8,
    added_ms: u64,
    misses: u32,
    files: Option<Vec<crate::learning::File>>,
}

impl Candidate {
    fn waiting(&self, mut row: Waiting) -> Waiting {
        assert_eq!(row.kind, Kind::Files);
        assert!(self.spare <= 1);
        row.id = self.id;
        row.run = self.run;
        row.tries = self.tries;
        row.after = self.after;
        if row.added_ms == 0 {
            row.added_ms = self.added_ms;
        }
        row.misses = self.misses;
        row.is_spare = self.spare > 0;
        if row.is_spare {
            row.rank = Rank::Own;
            row.is_idle = false;
            row.is_again = true;
        }
        row
    }
}

fn offers(
    db: &Reader,
    now: u64,
    requested: bool,
    prices: Option<&Searches>,
    hunters: &[&str],
    last: &mut Last,
) -> Result<Vec<Offer>> {
    assert!(!requested || hunters.is_empty());
    let priced = prices.is_some_and(Searches::priced);
    let places = if hunters.is_empty() {
        db.read::<Candidate>(PLACES, (now, priced))?
    } else {
        let sql = format!("{PLACES} OR id IN ({})", changes::SPARES);
        let args = (
            now,
            priced,
            json!(hunters).to_string(),
            crate::learning::SECOND_READER,
        );
        db.read(&sql, args)?
    };
    let mut groups = BTreeMap::new();
    for place in places {
        let key = (place.parent, place.source);
        groups.entry(key).or_insert_with(Vec::new).push(place);
    }
    let mut places: BTreeMap<_, _> = groups.into_values().map(|p| (p[0].id, p)).collect();
    let ids = places.keys().collect::<Vec<_>>();
    let up = UP.replace("STARTS_HERE", DUE);
    let sql = db
        .merged
        .holding(&format!("WITH RECURSIVE {up}, HELD {OFFERED}"));
    let rows = db.read::<Offer>(&sql, (now, requested, json!(ids).to_string()))?;
    let mut offers = Vec::new();
    for (row, target, drafted, rest) in rows {
        if row.kind != Kind::Files {
            offers.push((row, target, drafted, rest));
            continue;
        }
        assert!(rest.is_none() && drafted == 0);
        for place in places.remove(&row.id).context("missing file group")? {
            let row = place.waiting(row);
            if row.automatic()
                && let (Some(prices), Some(rule)) = (prices, place.parent)
            {
                let paths: Vec<_> = place
                    .files
                    .unwrap_or_default()
                    .into_iter()
                    .map(|f| f.path)
                    .collect();
                let rate = prices.rate(rule, row.harm.unwrap_or_default(), &paths);
                last.rates.insert(row.id, (rule, rate));
            }
            offers.push((row, target.clone(), drafted, None));
        }
    }
    Ok(offers)
}

pub(crate) fn climbing(due: &str, told: &str) -> String {
    assert!(due.starts_with("SELECT "));
    assert!(told.starts_with("SELECT "));
    let up = UP.replace("STARTS_HERE", "id IN (SELECT id FROM due)");
    format!("WITH RECURSIVE due (id) AS ({due}), {up} {told}")
}

#[derive(Default)]
pub(crate) struct Merged {
    pub(crate) seen: Vec<u64>,
    unseen: Vec<u64>,
}

impl Repo {
    pub(crate) fn merged_runs(&self, db: &Connection, head: &str) -> Result<Merged> {
        let sql = "WITH leads AS (SELECT run, body ->> '$.phase.monitoring' AS tip, body
                FROM line WHERE kind = 'approval' AND state IN ('waiting', 'taken')
                AND body ->> '$.phase.monitoring' IS NOT NULL)
            SELECT json_array(tip, json_group_array(run)) FROM (
                SELECT run, tip FROM leads UNION SELECT member.run, tip FROM leads,
                    json_each(leads.body, '$.group') JOIN line AS member
                    ON member.id = value ->> '$.row') GROUP BY tip";
        let mut merged = Merged::default();
        for (tip, runs) in rows::<(String, Vec<u64>)>(db, sql, [])? {
            assert!(!runs.is_empty());
            assert!(runs.iter().all(|id| *id > 0));
            if self.has(&tip, head) {
                merged.seen.extend(runs);
            } else {
                merged.unseen.extend(runs);
            }
        }
        assert!(merged.seen.len() + merged.unseen.len() <= OPEN_MAX as usize);
        Ok(merged)
    }
}

impl Merged {
    pub(crate) fn holding(&self, sql: &str) -> String {
        let told = sql.replace("BEHIND", BEHIND).replace("HELD", HELD);
        let told = told.replace("OPENED", OPENED).replace("RESERVED", RESERVED);
        let told = told.replace("COLLECTED", COLLECTED);
        assert!(!DRAFTED.contains("DRAFTED"));
        assert!(!COLLECTED.contains("DRAFTED"));
        told.replace("DRAFTED", DRAFTED)
            .replace("VISIBLE", &json!(self.seen).to_string())
            .replace("MISSING", &json!(self.unseen).to_string())
    }
}

pub(crate) fn shelves(how: &str) -> String {
    assert!(BOOKS.starts_with("SELECT ") && RULED.starts_with("SELECT "));
    assert!(how == "MATERIALIZED" || how == "NOT MATERIALIZED");
    format!("book AS {how} ({BOOKS}), ruled AS {how} ({RULED})")
}

pub(crate) fn row(db: &Connection, id: u64) -> Result<Row> {
    let found = rows::<Row>(db, "SELECT record FROM line WHERE id = ?1", [id])?.pop();
    let row = found.with_context(|| format!("unknown row {id}"))?;
    assert_eq!(row.id, id);
    assert_eq!(row.state == Progress::Done, row.outcome.is_some());
    Ok(row)
}

pub(crate) fn open(db: &Connection, run: u64) -> Result<Option<Row>> {
    let row = rows::<Row>(db, OPEN, [run])?.pop();
    assert!(row.iter().all(|row| row.run == Some(run)));
    assert!(row.iter().all(|row| row.outcome.is_none()));
    Ok(row)
}

pub(crate) fn close(db: &Saving<'_>, run: u64, outcome: Outcome) -> Result<()> {
    assert!(run > 0);
    let last = open(db, run)?;
    let closed = db.execute(CLOSE, (run, json!(outcome).as_str()))?;
    assert!(closed <= 2);
    last.map_or(Ok(()), |row| unused(db, row.id))
}

pub fn take(db: &Saving<'_>, id: u64, run: u64, now_ms: u64) -> Result<Row> {
    assert!(run > 0);
    let taken = db.query_row(TAKE, (id, run, now_ms), |row| row.get::<_, String>(0));
    let taken = taken.optional()?;
    let row: Row = serde_json::from_str(&taken.context("the row is not waiting")?)?;
    assert_eq!((row.id, row.run), (id, Some(run)));
    assert!(row.state == Progress::Taken && row.takes >= row.tries);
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
    let ended = db.execute(DONE, (row.id, row.takes, outcome.as_str()))?;
    unused(db, row.id)?;
    changed(ended, row.id)
}

pub(crate) fn rest_bug(db: &Saving<'_>, row: &Row, finished_ms: u64) -> Result<()> {
    assert!(matches!(row.body, Body::Bug(_)));
    assert!(row.tries > 0 && row.tries <= row.takes);
    assert!(finished_ms > 0);
    let rests = row.takes - row.tries + 1;
    let until = finished_ms + DAY_MS * u64::from(rests);
    let rest = "UPDATE line SET state = 'waiting', tries = 0, takes = ?2, after_ms = ?3,
        body = json_set(body, '$.rest_until_ms', ?3) WHERE id = ?1";
    let waiting = db.execute(rest, (row.id, rests, until))?;
    unused(db, row.id)?;
    changed(waiting, row.id)
}

pub fn put_back(db: &Saving<'_>, row: &Row, after_ms: u64) -> Result<()> {
    assert_eq!(row.state, Progress::Taken);
    assert!(row.takes > 0);
    let waiting = db.execute(PUT_BACK, (row.id, row.takes, after_ms, row.tries))?;
    changed(waiting, row.id)
}

pub fn write(db: &Saving<'_>, row: &Row, after_ms: Option<u64>) -> Result<()> {
    assert_eq!(row.state, Progress::Taken);
    assert!(row.takes > 0);
    let body = database::record(&row.body, ROW_BYTES_MAX)?;
    let written = db.execute(WRITE, (row.id, row.takes, body, after_ms, crate::now_ms()?))?;
    changed(written, row.id)
}

pub(crate) fn hold(db: &Saving<'_>, id: u64, after_ms: u64) -> Result<()> {
    assert!(id > 0);
    let sql = "UPDATE line SET after_ms = ?2 WHERE id = ?1 AND state = 'waiting'";
    assert!(db.execute(sql, (id, after_ms))? <= 1);
    Ok(())
}

pub fn withdraw(db: &Saving<'_>, id: u64, outcome: Outcome) -> Result<()> {
    assert!(id > 0);
    assert_ne!(outcome, Outcome::Ready);
    let outcome = json!(outcome);
    assert!(outcome.is_string());
    let ended = db.execute(WITHDRAW, (id, outcome.as_str()))?;
    unused(db, id)?;
    changed(ended, id)
}

impl Repo {
    pub fn mark(
        &self,
        ids: &[u64],
        harm: Option<Severity>,
        security: Option<bool>,
        action: Option<&str>,
    ) -> Result<Value> {
        ensure!(
            (1..=MARK_ROWS_MAX).contains(&ids.len()),
            "Give 1 to 256 rows."
        );
        let mut patch = json!({});
        if let Some(harm) = harm {
            patch["harm"] = json!(harm);
        }
        if let Some(yes) = security {
            patch["security"] = json!(yes.then_some(true));
        }
        if let Some(text) = action {
            ensure!(
                text.chars().count() <= ACTION_CHARS_MAX,
                "An action can have at most 60 characters."
            );
            patch["action"] = json!((!text.is_empty()).then_some(text));
        }
        ensure!(patch != json!({}), "Give --harm, --security or --action.");
        let wanted = json!(ids).to_string();
        self.change(|db| {
            let sql = basis::shelved(
                "SELECT json_array(line.id, book.id IS NOT NULL)
                FROM line LEFT JOIN book USING (id) LEFT JOIN ruled USING (id)
                WHERE line.id IN (SELECT value FROM json_each(?1)) AND (book.id IS NOT NULL
                    OR ruled.id IS NOT NULL OR line.kind = 'invariant'
                    AND line.body ->> '$.spans' IS NULL AND line.body ->> '$.book' IS NULL
                    AND coalesce(line.outcome, '') NOT IN
                        ('stale', 'declined', 'disputed', 'duplicate'))",
            );
            let active = rows::<(u64, u8)>(db, &sql, [&wanted])?;
            assert!(active.len() <= ids.len());
            for (index, id) in ids.iter().enumerate() {
                ensure!(!ids[..index].contains(id), "Row {id} is given twice.");
                let found = active.iter().find(|(row, _)| row == id);
                let inactive = || format!("Row {id} is not a rule or book in force.");
                let (_, book) = found.with_context(inactive)?;
                if *book == 1 {
                    ensure!(security.is_none(), "Book {id} cannot take --security.");
                } else {
                    ensure!(action.is_none(), "Rule {id} cannot take --action.");
                }
            }
            let sql = "UPDATE line SET body = json_patch(body, ?2)
                WHERE id IN (SELECT value FROM json_each(?1))";
            assert_eq!(db.execute(sql, (wanted, patch.to_string()))?, ids.len());
            if action.is_some() {
                whole::retire_actions(db)?;
            }
            Ok(json!({"rows":ids,"changes":patch}))
        })
    }

    pub fn add_row(&self, draft: &Draft) -> Result<u64> {
        assert!(self.state_dir.is_absolute());
        assert!(!draft.added_by.is_empty());
        self.change(|db| add(db, draft))
    }

    pub fn above(&self, id: u64) -> Result<Vec<Row>> {
        let found: Vec<Row> = self.read(ABOVE, (id, ABOVE_MAX as u32))?;
        ensure!(!found.is_empty(), "unknown row {id}");
        assert_eq!(found[0].id, id);
        assert!(found.len() <= ABOVE_MAX);
        Ok(found)
    }

    pub(crate) fn seats(db: &Reader) -> Result<Seats> {
        let mut working = db.read::<Action>("SELECT json_quote(action) FROM working", [])?;
        assert!(working.len() <= symbiote_core::schedule::TASKS_MAX);
        assert!(!working.contains(&Action::Plan));
        let sql = "SELECT json_quote(coalesce(a.record ->> '$.action', 'prove'))
            FROM line LEFT JOIN attempt AS a
                ON a.run = line.run AND a.record ->> '$.duration_ms' IS NULL
            WHERE kind = 'approval' AND state = 'taken'
                AND body ->> '$.policy' IS NOT NULL AND (body ->> '$.phase' = 'preparing'
                OR body ->> '$.phase.checking' IS NOT NULL AND body ->> '$.proven_on' IS NOT NULL)";
        let rechecks = db.read::<Action>(sql, [])?;
        assert!(rechecks.len() <= OPEN_MAX as usize);
        working.extend(rechecks);
        Ok(Seats::new(working, crate::check_turns()?))
    }

    pub(crate) fn queue(
        db: &Reader,
        (now_ms, pile_ms): (u64, u64),
        (only_requested, is_fast): (bool, bool),
        searches: Option<&Searches>,
        hunters: &[&str],
        excluded: &BTreeSet<u64>,
    ) -> Result<Queue> {
        let ordinary_ms = (!is_fast).then_some(now_ms);
        let mut before = Last {
            ordinary_ms,
            ..Last::default()
        };
        if searches.is_some() {
            before.starts = db.read::<u64>(STARTS, [])?.pop().unwrap_or_default();
        }
        let rows = offers(db, now_ms, only_requested, searches, hunters, &mut before)?;
        let collecting = if rows.iter().any(|(row, ..)| row.step == Action::Repair) {
            db.collecting(now_ms, only_requested, excluded)?
        } else {
            Default::default()
        };
        let paths = rows
            .iter()
            .filter_map(|(row, target, draft, ..)| Some((row.id, target.as_deref()?, *draft > 0)));
        let targets = symbiote_core::line::draft_targets(paths);
        let mut waiting = Vec::with_capacity(rows.len());
        for (row, _, _, rest) in &rows {
            let mut row = *row;
            if row.step == Action::Repair
                && let Some((_, at)) = row.run.and_then(|id| collecting.by_run.get(&id))
            {
                row.is_behind |= *at == u64::MAX || pile_ms < *at;
            }
            if let Some(rest) = rest {
                let key = |&(harm, since): &Member| {
                    Priority::on_turn(harm.unwrap_or_default(), since, ordinary_ms)
                };
                let own = (row.harm, row.added_ms);
                let best = rest.iter().copied().chain([own]).min_by_key(key);
                (row.harm, row.added_ms) = best.unwrap_or(own);
            }
            waiting.push(row);
        }
        assert!(waiting.len() / (Kind::Approval as usize + 1) <= OPEN_MAX as usize);
        assert!(waiting.iter().all(|row| row.id > 0));
        if waiting.iter().any(|row| row.is_idle) {
            let last = db.read::<u8>(&climbing(LAST, WAS_IDLE), [])?;
            before.is_idle = last.iter().any(|is_idle| *is_idle > 0);
        }
        let seats = Self::seats(db)?;
        let mut offered = line_up(waiting.clone(), &seats, before);
        symbiote_core::line::prefer_drafts(&mut offered, &targets, ordinary_ms);
        assert!(offered.is_sorted_by_key(|row| !row.is_urgent()));
        assert!(offered.len() <= waiting.len());
        Ok(Queue {
            waiting,
            offered,
            piles: collecting,
            seats,
        })
    }

    pub fn offered(&self, now_ms: u64) -> Result<Vec<Waiting>> {
        let db = self.moment("HEAD")?;
        let returned = self.returned_in(&db)?;
        let searches = crate::learning::searches(&db, None, &returned)?.searches;
        Ok(Self::queue(
            &db,
            (now_ms, now_ms),
            (false, true),
            Some(&searches),
            &[],
            &BTreeSet::new(),
        )?
        .offered)
    }

    pub fn hunts_today(&self) -> Result<u32> {
        Self::hunts(&self.store().reader()?, crate::now_ms()?)
    }

    pub(crate) fn hunts(db: &Reader, now_ms: u64) -> Result<u32> {
        let hunts = db.read::<u32>(&climbing(TODAY, HUNTS), [now_ms - now_ms % DAY_MS])?;
        assert!(now_ms >= DAY_MS);
        assert!(hunts.len() <= 1);
        Ok(hunts.into_iter().sum())
    }
}
