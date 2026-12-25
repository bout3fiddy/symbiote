use crate::{Repo, Trace};
use anyhow::Result;
use std::collections::BTreeSet;
use symbiote_core::standing::{Standings, Truth};
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Outcome};

const ROWS: &str = "SELECT json_array(line.id, line.parent, CASE
            WHEN line.added_by IN ('agent', 'symbiote') THEN NULL
            WHEN line.kind = 'behaviour' AND up.kind = 'project' THEN 'read'
            WHEN line.kind = 'invariant' THEN 'derive'
            WHEN line.kind = 'files' THEN 'find' END,
        line.added_by, line.added_ms, CASE
            WHEN line.body ->> '$.wrong' IS NOT NULL
                OR line.kind <> 'files' AND line.outcome = 'declined'
                AND (line.body ->> '$.formula' IS NOT NULL OR NOT EXISTS (
                    SELECT 1 FROM line AS files
                    WHERE files.parent = line.id AND files.outcome = 'declined')) THEN -1
            WHEN line.kind = 'invariant' AND line.outcome = 'written' THEN 0.25
            ELSE 0 END)
    FROM line JOIN line AS up ON up.id = line.parent
    WHERE line.added_ms / 1000 >= ?1 / 1000 ORDER BY line.id DESC";

type Written = (Action, String, u64, f64);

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
        let rows: Vec<(u64, u64, Option<Action>, String, u64, f64)> = rows.unwrap_or_default();
        assert!(rows.is_sorted_by(|newer, older| newer.0 > older.0));
        let mut right = bugs.clone();
        for (id, parent, ..) in &rows {
            assert!(parent < id);
            if right.contains(id) {
                right.insert(*parent);
            }
        }
        let has_fix = |trace: &&Trace| trace.run.bug.is_some_and(|bug| bugs.contains(&bug));
        let looks = traces.iter().filter(has_fix);
        right.extend(looks.filter_map(|trace| trace.run.row));
        let written = rows.into_iter().filter_map(|row| {
            let (id, _, step, writer, added_ms, share) = row;
            let share = if right.contains(&id) { 1.0 } else { share };
            Some((step?, writer, added_ms, share))
        });
        let written = written.collect();
        Ok(Proven { bugs, written })
    }
}

impl Proven {
    pub(crate) fn rate(&self, standings: &mut Standings, weight: impl Fn(u64) -> f64) {
        for (step, writer, added_ms, share) in &self.written {
            assert!(step.is_front());
            assert!((-1.0..=1.0).contains(share));
            let (is_right, share, weight) = (*share > 0.0, share.abs(), weight(*added_ms));
            let truth = Truth::Shown(is_right);
            standings.tried(*step, writer, truth, is_right, weight * share);
            standings.tried(*step, writer, Truth::Open, false, weight * (1.0 - share));
        }
    }
}
