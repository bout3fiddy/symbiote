use crate::database::Reader;
use crate::journal::{WINDOW_MAX, Window};
use crate::{Repo, Trace};
use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::standing::{Standings, Truth};
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Outcome, Severity, model_family};

const LANDED: &str = "SELECT json_array(id, record ->> '$.run.base.branch',
        record ->> '$.run.base.head', record ->> '$.fingerprint',
        record ->> '$.started_ms', record ->> '$.finished_ms',
        record ->> '$.delivery.merged', record ->> '$.feedback')
    FROM run WHERE id > (SELECT max(id) - ?1 FROM run)
        AND record ->> '$.version' = 1 AND record ->> '$.outcome' = 'landed'
        AND record ->> '$.run.undo' IS NULL
        AND coalesce(record ->> '$.feedback', '') <> 'false-positive'
    ORDER BY id DESC";

const ROWS: &str = "SELECT json_array(line.id, line.parent, CASE
            WHEN line.added_by IN ('agent', 'symbiote') THEN NULL
            WHEN line.kind = 'behaviour' AND up.kind = 'project' THEN 'read'
            WHEN line.kind = 'invariant' THEN 'derive'
            WHEN line.kind = 'files' THEN 'find'
            WHEN coalesce(line.outcome, '') NOT IN ('interrupted', 'stale')
                AND hunt.id IS NOT NULL THEN 'hunt' END,
        line.added_by, line.added_ms, CASE
            WHEN line.kind = 'invariant' AND line.outcome = 'disputed' THEN 'disputed'
            WHEN line.body ->> '$.is_source_wrong' THEN 'right'
            WHEN line.kind = 'bug' AND line.state = 'done' THEN iif(
                line.outcome IN ('unproven', 'no_finding')
                AND proof.record -> '$.run.base' = hunt.record -> '$.run.base', 'wrong', 'open')
            WHEN line.body ->> '$.wrong' IS NOT NULL
                THEN iif(line.outcome = 'declined', 'wrong', 'refused')
            WHEN line.kind <> 'files' AND line.outcome = 'declined' THEN 'refused' END,
        CASE WHEN line.outcome IN ('written', 'stale')
            AND line.run IN (SELECT value FROM json_each(?2)) THEN (
                SELECT CASE WHEN record ->> '$.action' = 'find' THEN record ->> '$.meter.model' END
                FROM stage WHERE stage.run = line.run ORDER BY nr LIMIT 1
            ) END,
        hunt.id, iif(up.kind = 'fix', up.run, NULL))
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    LEFT JOIN run AS hunt ON hunt.id = line.body ->> '$.hunt'
        AND hunt.record ->> '$.run.bug' IS NOT line.id
    LEFT JOIN run AS proof ON proof.id = line.run
    WHERE line.added_ms / 1000 >= ?1 / 1000 ORDER BY line.id DESC";

pub(super) const UNTESTED: f64 = 0.25;
pub(crate) const SECOND_READER: u64 = 4;
pub const DRAFT_MIN_SQL: &str = "SELECT json_quote(min(ms)) FROM (
        SELECT CAST(record ->> '$.started_ms' AS INTEGER) AS ms
        FROM stage
        WHERE run IN (SELECT value FROM json_each(?1))
            AND record ->> '$.action' = 'repair'
            AND CAST(record ->> '$.started_ms' AS INTEGER) > 0
        UNION ALL
        SELECT CAST(record ->> '$.started_ms' AS INTEGER) AS ms
        FROM attempt
        WHERE run IN (SELECT value FROM json_each(?1))
            AND record ->> '$.action' = 'repair'
            AND CAST(record ->> '$.started_ms' AS INTEGER) > 0
    )";
pub const DRAFT_LEADS_SQL: &str = "SELECT json_array(
        d.run,
        d.at_ms,
        json(
            CASE
                WHEN json_type(d.told, '$.members') = 'array'
                    AND length(CAST(json_extract(d.told, '$.members') AS BLOB)) <= 65536
                THEN json_extract(d.told, '$.members')
                ELSE '[]'
            END
        )
    )
    FROM draft d
    WHERE d.at_ms >= ?1
    ORDER BY d.at_ms, d.run";

type Told = (
    u64,
    Option<u64>,
    Option<Action>,
    String,
    u64,
    Option<String>,
    Option<String>,
    Option<u64>,
    Option<u64>,
);
type Written = (Action, String, u64, Truth, f64);

#[derive(Deserialize)]
struct Landed {
    id: u64,
    branch: String,
    head: String,
    fingerprint: Option<String>,
    started_ms: u64,
    finished_ms: Option<u64>,
    merged: Option<String>,
    feedback: Option<Feedback>,
}

#[derive(Debug, Default)]
pub(crate) struct Proven {
    pub(crate) bugs: BTreeSet<u64>,
    pub(crate) flawed: BTreeSet<u64>,
    pub(super) blamed: BTreeMap<u64, Vec<u64>>,
    pub(super) gate_failed: BTreeSet<u64>,
    pub(super) draft_leads: BTreeMap<(u64, u64), u64>,
    pub(super) returned: BTreeSet<u64>,
    grades: BTreeMap<u64, Severity>,
    written: Vec<Written>,
    pub(super) finds: BTreeMap<u64, Vec<(u64, bool)>>,
}

fn lineage(bugs: &BTreeSet<u64>, rows: &[Told]) -> (BTreeSet<u64>, BTreeSet<u64>) {
    assert!(rows.is_sorted_by(|newer, older| newer.0 > older.0));
    let (mut right, mut flawed) = (bugs.clone(), BTreeSet::new());
    for (id, parent, .., fix) in rows {
        assert!(*parent < Some(*id));
        match fix {
            _ if !right.contains(id) => {}
            Some(run) => drop(flawed.insert(*run)),
            None => right.extend(parent),
        }
    }
    assert!(flawed.len() <= right.len());
    (right, flawed)
}

fn blamed_fixes(db: &Reader, bugs: &BTreeSet<u64>) -> Result<BTreeMap<u64, Vec<u64>>> {
    if bugs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let sql = "SELECT json_array(fix, bug) FROM blame
        WHERE seen = 'pass' AND bug IN (SELECT value FROM json_each(?1))
        ORDER BY fix, bug";
    let ids: Vec<u64> = bugs.iter().copied().collect();
    let rows: Vec<(u64, u64)> = db.read(sql, [serde_json::to_string(&ids)?])?;
    assert!(rows.len() <= bugs.len());
    let mut blamed = BTreeMap::<u64, Vec<u64>>::new();
    for (fix, bug) in rows {
        assert!(fix > 0 && bugs.contains(&bug));
        blamed.entry(fix).or_default().push(bug);
    }
    Ok(blamed)
}

fn gate_failed(db: &Reader, heads: &[Trace]) -> Result<BTreeSet<u64>> {
    let ids: Vec<u64> = heads
        .iter()
        .filter(|trace| trace.outcome == Some(Outcome::Ready))
        .map(|trace| trace.run.id)
        .collect();
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let sql = "SELECT json_quote(g.run) FROM gate_failure g
        WHERE g.run IN (SELECT value FROM json_each(?1))
            AND EXISTS (
                SELECT 1 FROM line l
                WHERE l.run = g.run AND l.kind = 'approval'
                    AND l.state IN ('waiting', 'taken')
                    AND g.parent = coalesce(l.body ->> '$.on.sha', l.body ->> '$.base')
                    AND g.head = coalesce(
                        l.body ->> '$.phase.checking',
                        l.body ->> '$.phase.publishing',
                        l.body ->> '$.phase.merging',
                        l.body ->> '$.phase.monitoring',
                        l.body ->> '$.refused'
                    )
            )
        ORDER BY g.run";
    let rows: Vec<u64> = db.read(sql, [serde_json::to_string(&ids)?])?;
    assert!(rows.len() <= ids.len());
    assert!(rows.iter().all(|&run| run > 0));
    Ok(rows.into_iter().collect())
}

fn draft_leads(db: &Reader, heads: &[Trace]) -> Result<BTreeMap<(u64, u64), u64>> {
    let ids: BTreeSet<u64> = heads.iter().map(|trace| trace.run.id).collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let id_list: Vec<u64> = ids.iter().copied().collect();
    let db_min: Vec<Option<u64>> = db.read(DRAFT_MIN_SQL, [serde_json::to_string(&id_list)?])?;
    assert!(db_min.len() <= 1);
    let since_ms = heads
        .iter()
        .map(|trace| trace.started_ms)
        .chain(db_min.into_iter().flatten())
        .filter(|&ms| ms > 0)
        .min()
        .unwrap_or(1);
    assert!(since_ms > 0);
    let rows: Vec<(u64, u64, Vec<Value>)> = db.read(DRAFT_LEADS_SQL, [since_ms])?;
    let mut leads = BTreeMap::new();
    let mut seen = 0_usize;
    for (lead, at_ms, members) in rows {
        assert!(lead > 0 && at_ms >= since_ms);
        for item in members {
            let Some(member) = item
                .as_object()
                .and_then(|obj| obj.get("run"))
                .and_then(Value::as_u64)
                .filter(|&run| run > 0 && ids.contains(&run))
            else {
                continue;
            };
            seen += 1;
            leads.insert((member, at_ms), lead);
        }
    }
    assert!(leads.len() <= seen);
    Ok(leads)
}

impl Repo {
    pub(crate) fn proven(&self, window: &Window) -> Result<Proven> {
        let traces = &window.heads;
        let has_landed = |trace: &&Trace| trace.outcome == Some(Outcome::Landed);
        let is_real = |trace: &&Trace| trace.feedback != Some(Feedback::FalsePositive);
        let real = traces.iter().filter(has_landed).filter(is_real);
        let bugs: BTreeSet<_> = real.filter_map(|trace| trace.run.bug).collect();
        let own = traces
            .iter()
            .filter(|run| run.harness_epoch >= HARNESS_EPOCH);
        let since = own.map(|run| run.started_ms).min();
        let is_reading = |trace: &&Trace| {
            let version = trace.knobs.as_ref().map(|knobs| &knobs["find_version"]);
            let is_new = version.and_then(Value::as_u64) >= Some(SECOND_READER);
            is_new && trace.outcome == Some(Outcome::Written)
        };
        let readers: Vec<_> = traces.iter().filter(is_reading).map(|t| t.run.id).collect();
        let read = |since| {
            window
                .db
                .read(ROWS, (since, serde_json::to_string(&readers)?))
        };
        let rows = since.map(read).transpose()?;
        let rows: Vec<Told> = rows.unwrap_or_default();
        let (right, mut flawed) = lineage(&bugs, &rows);
        let returned = self.returned(traces);
        flawed.extend(&returned);
        let blamed = blamed_fixes(&window.db, &bugs)?;
        flawed.extend(blamed.keys().copied());
        let is_false = |trace: &&Trace| !is_real(trace);
        let refuted = traces.iter().filter(is_false);
        let refuted: BTreeSet<_> = refuted.filter_map(|trace| trace.run.bug).collect();
        let mut finds = BTreeMap::<_, Vec<_>>::new();
        let written = rows.into_iter().filter_map(|row| {
            let (id, _, step, writer, added_ms, verdict, reader, hunt, _) = row;
            if let Some(hunt) = hunt {
                finds.entry(hunt).or_default().push((id, verdict.is_some()));
            }
            let has_held =
                reader.is_some_and(|model| model_family(&model) != model_family(&writer));
            let (truth, share) = match verdict.as_deref() {
                Some("disputed") => (Truth::Open, UNTESTED),
                None | Some("open") if right.contains(&id) => (Truth::Shown(true), 1.0),
                Some("open") if !refuted.contains(&id) => (Truth::Open, 1.0),
                Some("right") => (Truth::Shown(true), 1.0),
                Some("refused") => (Truth::Shown(false), UNTESTED),
                Some(_) => (Truth::Shown(false), 1.0),
                None if has_held => (Truth::Shown(true), UNTESTED),
                None => (Truth::Open, UNTESTED),
            };
            Some((step?, writer, added_ms, truth, share))
        });
        let written = written.collect();
        let grades = window.grades()?;
        let gate_failed = gate_failed(&window.db, traces)?;
        let draft_leads = draft_leads(&window.db, traces)?;
        Ok(Proven {
            returned,
            blamed,
            gate_failed,
            draft_leads,
            grades,
            bugs,
            flawed,
            written,
            finds,
        })
    }

    pub(crate) fn returned_in(&self, db: &Reader) -> Result<BTreeSet<u64>> {
        let rows: Vec<Landed> = db.read(LANDED, [WINDOW_MAX])?;
        assert!(rows.len() as u64 <= WINDOW_MAX);
        let returned = self.returned_fixes(&rows);
        assert!(returned.len() <= rows.len());
        Ok(returned)
    }

    pub(crate) fn returned(&self, traces: &[Trace]) -> BTreeSet<u64> {
        assert!(traces.is_sorted_by(|newer, older| newer.run.id > older.run.id));
        let is_repair = |run: &&Trace| {
            run.outcome == Some(Outcome::Landed)
                && run.feedback != Some(Feedback::FalsePositive)
                && run.run.undo.is_none()
        };
        let rows: Vec<Landed> = traces
            .iter()
            .filter(is_repair)
            .map(|run| Landed {
                id: run.run.id,
                branch: run.run.base.branch.clone(),
                head: run.run.base.head.clone(),
                fingerprint: run.fingerprint.clone(),
                started_ms: run.started_ms,
                finished_ms: run.finished_ms,
                merged: run.delivery.as_ref().and_then(|end| end.merged.clone()),
                feedback: run.feedback,
            })
            .collect();
        let returned = self.returned_fixes(&rows);
        assert!(returned.len() <= traces.len());
        returned
    }

    fn returned_fixes(&self, rows: &[Landed]) -> BTreeSet<u64> {
        assert!(rows.is_sorted_by(|newer, older| newer.id > older.id));
        let has_begun_after = |later: &Landed, fix: &Landed| {
            let is_over = fix.finished_ms < Some(later.started_ms);
            fix.merged
                .as_deref()
                .map_or(is_over, |commit| self.has(commit, &later.head))
        };
        let (mut landed, mut returned) = (BTreeMap::<_, Vec<&Landed>>::new(), BTreeSet::new());
        for row in rows.iter().rev() {
            if row.feedback == Some(Feedback::Regressed) {
                returned.insert(row.id);
            }
            if row.fingerprint.is_some() {
                let bug = (&row.branch, &row.fingerprint);
                let fixes = landed.entry(bug).or_default();
                let undone = fixes.iter().filter(|fix| has_begun_after(row, fix));
                returned.extend(undone.map(|fix| fix.id));
                fixes.push(row);
            }
        }
        assert!(returned.len() <= rows.len());
        returned
    }
}

impl Window {
    fn grades(&self) -> Result<BTreeMap<u64, Severity>> {
        let ids: Vec<_> = self.heads.iter().filter_map(|t| t.run.bug).collect();
        let sql = "SELECT json_array(id, harm) FROM line
            WHERE id IN (SELECT value FROM json_each(?1)) AND harm IS NOT NULL";
        let grades: Vec<(u64, Severity)> = self.db.read(sql, [serde_json::to_string(&ids)?])?;
        assert!(grades.len() <= ids.len());
        assert!(ids.len() <= self.heads.len());
        Ok(grades.into_iter().collect())
    }
}

impl Proven {
    pub(super) fn draft_lead(&self, run: u64, at_ms: u64) -> u64 {
        assert!(run > 0 && at_ms > 0);
        let lead = self.draft_leads.get(&(run, at_ms)).copied().unwrap_or(run);
        assert!(lead > 0);
        lead
    }

    pub(crate) fn grade(&self, trace: &Trace) -> Severity {
        let judged = trace
            .approved(Action::Judge)
            .and_then(|meter| meter.severity);
        let saved = trace.run.bug.and_then(|id| self.grades.get(&id));
        judged.or(saved.copied()).unwrap_or_default()
    }

    pub(crate) fn rate(&self, standings: &mut Standings, weight: impl Fn(u64) -> f64) {
        for (step, writer, added_ms, truth, share) in &self.written {
            assert!(step.is_front() || *step == Action::Hunt);
            assert!((UNTESTED..=1.0).contains(share));
            let is_right = *truth == Truth::Shown(true);
            standings.tried(*step, writer, *truth, is_right, weight(*added_ms) * share);
        }
    }
}
