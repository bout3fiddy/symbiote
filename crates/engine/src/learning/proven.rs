use crate::{Repo, Trace, journal::Window};
use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::standing::{Standings, Truth};
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Outcome, Severity, model_family};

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

#[derive(Debug, Default)]
pub(crate) struct Proven {
    pub(crate) bugs: BTreeSet<u64>,
    pub(crate) flawed: BTreeSet<u64>,
    grades: BTreeMap<u64, Severity>,
    written: Vec<Written>,
    pub(super) finds: BTreeMap<u64, Vec<(u64, bool)>>,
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
        assert!(rows.is_sorted_by(|newer, older| newer.0 > older.0));
        let (mut right, mut flawed) = (bugs.clone(), BTreeSet::new());
        for (id, parent, .., fix) in &rows {
            assert!(*parent < Some(*id));
            match fix {
                _ if !right.contains(id) => {}
                Some(run) => drop(flawed.insert(*run)),
                None => right.extend(parent),
            }
        }
        assert!(flawed.len() <= right.len());
        flawed.extend(self.returned(traces));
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
        Ok(Proven {
            grades,
            bugs,
            flawed,
            written,
            finds,
        })
    }

    fn returned(&self, traces: &[Trace]) -> BTreeSet<u64> {
        assert!(traces.is_sorted_by(|newer, older| newer.run.id > older.run.id));
        let is_repair = |run: &&Trace| {
            let has_landed = run.outcome == Some(Outcome::Landed);
            let is_false = run.feedback == Some(Feedback::FalsePositive);
            has_landed && !is_false && run.run.undo.is_none() && run.fingerprint.is_some()
        };
        let has_begun_after = |later: &Trace, fix: &Trace| {
            let merged = fix.delivery.as_ref().and_then(|end| end.merged.as_ref());
            let is_over = fix.finished_ms < Some(later.started_ms);
            merged.map_or(is_over, |commit| self.has(commit, &later.run.base.head))
        };
        let (mut landed, mut returned) = (BTreeMap::<_, Vec<&Trace>>::new(), BTreeSet::new());
        for trace in traces.iter().rev().filter(is_repair) {
            let bug = (&trace.run.base.branch, &trace.fingerprint);
            let fixes = landed.entry(bug).or_default();
            let undone = fixes.iter().filter(|fix| has_begun_after(trace, fix));
            returned.extend(undone.map(|fix| fix.run.id));
            fixes.push(trace);
        }
        assert!(returned.len() <= traces.len());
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
