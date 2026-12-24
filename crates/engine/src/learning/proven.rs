use crate::{Repo, Trace};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Feedback, Outcome};

const ROWS: &str = "SELECT json_array(id, parent, added_by,
        json(iif(kind = 'files' AND outcome IS 'no_finding', 'true', 'false')))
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
        let rows: Vec<(u64, u64, String, bool)> = rows.unwrap_or_default();
        let mut below = BTreeMap::<(u64, String), bool>::new();
        for (id, parent, writer, is_empty) in rows {
            assert!(parent < id);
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
            let is_right = below.remove(&(trace.run.row?, model))?;
            Some((trace.run.id, is_right))
        });
        let steps = steps.collect();
        assert!(bugs.len() <= traces.len());
        Ok(Proven { bugs, steps })
    }
}
