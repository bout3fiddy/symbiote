use crate::{Repo, Trace};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Feedback, Outcome};

const ROWS: &str = "SELECT json_array(id, parent, added_by,
        json(iif(kind = 'files' AND outcome IS 'no_finding', 'true', 'false')),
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
        let rows: Vec<(u64, u64, String, bool, bool)> = rows.unwrap_or_default();
        let mut below = BTreeMap::<(u64, String), bool>::new();
        let mut wrong = BTreeSet::new();
        for (id, parent, writer, is_empty, is_wrong) in rows {
            assert!(parent < id);
            if is_wrong {
                wrong.insert((parent, writer.clone()));
            }
            let under = below.range((id, String::new())..(id + 1, String::new()));
            let own = [
                bugs.contains(&id).then_some(true),
                is_empty.then_some(false),
            ];
            let under = under.map(|(_, is_right)| *is_right);
            if let Some(is_right) = under.chain(own.into_iter().flatten()).max() {
                *below.entry((parent, writer)).or_default() |= is_right;
            }
        }
        let written = |trace: &&Trace| trace.outcome == Some(Outcome::Written);
        let steps = traces.iter().filter(written).filter_map(|trace| {
            let model = trace.stages.first()?.meter.model.clone()?;
            let step = (trace.run.row?, model);
            let is_wrong = wrong.remove(&step);
            let is_right = below.remove(&step).or(is_wrong.then_some(false))?;
            Some((trace.run.id, is_right))
        });
        let steps: BTreeMap<_, _> = steps.collect();
        let is_right = steps.values().any(|is_right| *is_right);
        assert!(!is_right || !bugs.is_empty());
        Ok(Proven { bugs, steps })
    }
}
