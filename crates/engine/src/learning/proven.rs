use crate::{Repo, Trace};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Feedback, Outcome};

const ROWS: &str = "SELECT json_array(id, parent, added_by, added_ms / 1000,
        json(iif(kind <> 'files' AND outcome IS 'declined' AND (body ->> '$.formula' IS NOT NULL
            OR NOT EXISTS (SELECT 1 FROM line AS files
                WHERE files.parent = line.id AND files.outcome = 'declined')), 'true', 'false')))
    FROM line WHERE parent >= ?1 ORDER BY id DESC";

#[derive(Debug, Default)]
pub(crate) struct Proven {
    pub(crate) bugs: BTreeSet<u64>,
    pub(crate) steps: BTreeMap<u64, bool>,
}

impl Repo {
    pub(crate) fn proven(&self, traces: &[Trace]) -> Result<Proven> {
        let has_landed = |trace: &&Trace| trace.outcome == Some(Outcome::Landed);
        let is_real = |trace: &&Trace| trace.feedback != Some(Feedback::FalsePositive);
        let real = traces.iter().filter(has_landed).filter(is_real);
        let bugs: BTreeSet<_> = real.filter_map(|trace| trace.run.bug).collect();
        let oldest = traces.iter().filter_map(|trace| trace.run.row).min();
        let rows = oldest.map(|row| self.read(ROWS, [row])).transpose()?;
        let rows: Vec<(u64, u64, String, u64, bool)> = rows.unwrap_or_default();
        assert!(rows.is_sorted_by(|newer, older| newer.0 > older.0));
        let mut right = bugs.clone();
        for (id, parent, ..) in &rows {
            assert!(parent < id);
            if right.contains(id) {
                right.insert(*parent);
            }
        }
        let written = |trace: &&Trace| trace.outcome == Some(Outcome::Written);
        let steps = traces.iter().filter(written).filter_map(|trace| {
            let (row, model) = (trace.run.row?, trace.stages.first()?.meter.model.as_ref()?);
            let during = trace.started_ms / 1000..=trace.finished_ms? / 1000;
            let own = rows.iter().filter(|(_, parent, writer, added, _)| {
                (*parent, writer) == (row, model) && during.contains(added)
            });
            let ends = own.map(|(id, .., is_wrong)| (right.contains(id), *is_wrong));
            let (is_right, is_wrong) = ends.max()?;
            (is_right || is_wrong).then_some((trace.run.id, is_right))
        });
        let steps: BTreeMap<_, _> = steps.collect();
        let is_right = steps.values().any(|is_right| *is_right);
        assert!(!is_right || !bugs.is_empty());
        Ok(Proven { bugs, steps })
    }
}
