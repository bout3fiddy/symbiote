use crate::{Repo, Ticket, Trace, journal::Stage};
use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::standing::{Standings, Truth};
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Outcome, model_family};

const ROWS: &str = "SELECT json_array(line.id, line.parent, CASE
            WHEN line.added_by IN ('agent', 'symbiote') THEN NULL
            WHEN line.kind = 'behaviour' AND up.kind = 'project' THEN 'read'
            WHEN line.kind = 'invariant' THEN 'derive'
            WHEN line.kind = 'files' THEN 'find'
            WHEN coalesce(line.outcome, '') NOT IN ('interrupted', 'stale')
                AND hunt.id IS NOT NULL THEN 'hunt' END,
        line.added_by, line.added_ms, CASE
            WHEN line.kind = 'invariant' AND line.outcome = 'disputed' THEN 'disputed'
            WHEN line.kind = 'bug' AND line.state = 'done' THEN iif(line.outcome = 'duplicate'
                OR line.outcome IN ('unproven', 'no_finding')
                AND proof.record -> '$.run.base' = hunt.record -> '$.run.base', 'wrong', 'open')
            WHEN line.kind <> 'files' AND line.outcome = 'declined' THEN 'wrong'
            WHEN line.body ->> '$.wrong' IS NOT NULL THEN 'refused' END,
        iif(line.outcome IS 'no_finding', NULL, line.run))
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    LEFT JOIN run AS hunt ON hunt.id = line.body ->> '$.hunt'
        AND hunt.record ->> '$.run.bug' IS NOT line.id
    LEFT JOIN run AS proof ON proof.id = line.run
    WHERE line.added_ms / 1000 >= ?1 / 1000 ORDER BY line.id DESC";

const UNTESTED: f64 = 0.25;
const SECOND_READER: u64 = 4;

type Told = (
    u64,
    Option<u64>,
    Option<Action>,
    String,
    u64,
    Option<String>,
    Option<u64>,
);
type Written = (Action, String, u64, Truth, f64);

#[derive(Debug, Default)]
pub(crate) struct Proven {
    pub(crate) bugs: BTreeSet<u64>,
    written: Vec<Written>,
}

impl Repo {
    pub(crate) fn proven(&self, traces: &[Trace]) -> Result<Proven> {
        let has_landed = |trace: &&Trace| trace.outcome == Some(Outcome::Landed);
        let is_real = |trace: &&Trace| trace.feedback != Some(Feedback::FalsePositive);
        let real = traces.iter().filter(has_landed).filter(is_real);
        let bugs: BTreeSet<_> = real.filter_map(|trace| trace.run.bug).collect();
        let own = traces
            .iter()
            .filter(|run| run.harness_epoch >= HARNESS_EPOCH);
        let since = own.map(|run| run.started_ms).min();
        let rows = since.map(|since| self.read(ROWS, [since])).transpose()?;
        let rows: Vec<Told> = rows.unwrap_or_default();
        assert!(rows.is_sorted_by(|newer, older| newer.0 > older.0));
        let mut right = bugs.clone();
        for (id, parent, ..) in &rows {
            assert!(*parent < Some(*id));
            if right.contains(id) {
                right.extend(parent);
            }
        }
        let above: BTreeMap<_, _> = rows
            .iter()
            .filter_map(|row| Some((row.0, row.1?)))
            .collect();
        let is_disputed = |trace: &&Trace| trace.outcome == Some(Outcome::Disputed);
        let disputes = traces.iter().filter(is_disputed);
        let rules = disputes.filter_map(|trace| above.get(above.get(&trace.run.bug?)?));
        let disputed: BTreeSet<_> = rules.copied().collect();
        let is_false = |trace: &&Trace| !is_real(trace);
        let refuted = traces.iter().filter(is_false);
        let refuted: BTreeSet<_> = refuted.filter_map(|trace| trace.run.bug).collect();
        let is_reading = |trace: &&Trace| {
            let version = trace.knobs.as_ref().map(|knobs| &knobs["find_version"]);
            let is_new = version.and_then(Value::as_u64) >= Some(SECOND_READER);
            is_new && trace.outcome == Some(Outcome::Written)
        };
        let readings: Vec<_> = traces.iter().filter(is_reading).collect();
        let written = rows.into_iter().filter_map(|row| {
            let (id, _, step, writer, added_ms, verdict, run) = row;
            let is_other = |stage: &Stage| {
                let reader = stage.meter.model.as_deref().map(model_family);
                let is_known = reader.is_some_and(|reader| reader != model_family(&writer));
                is_known && stage.action == Action::Find
            };
            let is_read = |own: &Ticket| own.row == Some(id) || run == Some(own.id);
            let mut readings = readings.iter().filter(|trace| is_read(&trace.run));
            let has_held =
                run.is_some() && readings.any(|trace| trace.stages.first().is_some_and(is_other));
            let (truth, share) = match verdict.as_deref() {
                Some("disputed") => (Truth::Open, UNTESTED),
                None | Some("open") if right.contains(&id) => (Truth::Shown(true), 1.0),
                Some("open") if !refuted.contains(&id) => (Truth::Open, 1.0),
                Some(_) if disputed.contains(&id) => (Truth::Shown(true), 1.0),
                Some("refused") => (Truth::Shown(false), UNTESTED),
                Some(_) => (Truth::Shown(false), 1.0),
                None if has_held => (Truth::Shown(true), UNTESTED),
                None => (Truth::Open, UNTESTED),
            };
            Some((step?, writer, added_ms, truth, share))
        });
        let written = written.collect();
        Ok(Proven { bugs, written })
    }
}

impl Proven {
    pub(crate) fn rate(&self, standings: &mut Standings, weight: impl Fn(u64) -> f64) {
        for (step, writer, added_ms, truth, share) in &self.written {
            assert!(step.is_front() || *step == Action::Hunt);
            assert!((UNTESTED..=1.0).contains(share));
            let is_right = *truth == Truth::Shown(true);
            standings.tried(*step, writer, *truth, is_right, weight(*added_ms) * share);
        }
    }
}
