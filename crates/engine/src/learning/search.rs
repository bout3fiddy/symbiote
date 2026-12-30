use crate::{Trace, database::Reader, journal::WINDOW_MAX};
use anyhow::Result;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Action, Severity, economy::Searches};

const BUGS: &str = "SELECT json_array(id, body ->> '$.hunt', harm)
    FROM line WHERE kind = 'bug' AND id IN (SELECT value FROM json_each(?1))";
const OLD: &str = "SELECT json_array(place.id, rule.id, rule.harm,
        json((SELECT json_group_array(value ->> '$.path') FROM json_each(place.body, '$.files'))))
    FROM line AS place JOIN line AS rule ON rule.id = place.parent
    WHERE place.kind = 'files' AND place.id IN (SELECT value FROM json_each(?1))";

type Place = (u64, u64, Option<Severity>, Vec<String>);

pub(crate) fn searches(db: &Reader, traces: &[Trace]) -> Result<Searches> {
    assert!(traces.len() as u64 <= WINDOW_MAX);
    let ids: Vec<_> = traces.iter().filter_map(|t| t.run.bug).collect();
    let bugs = db.read::<(u64, Option<u64>, Option<Severity>)>(BUGS, [json!(ids).to_string()])?;
    let bugs: BTreeMap<_, _> = bugs
        .into_iter()
        .map(|(id, hunt, harm)| (id, (hunt, harm)))
        .collect();
    let old = traces.iter().filter(|t| t.run.search.is_none());
    let rows: Vec<_> = old.filter_map(|t| t.run.row).collect();
    let places = db.read::<Place>(OLD, [json!(rows).to_string()])?;
    let places: BTreeMap<_, _> = places.into_iter().map(|p| (p.0, p)).collect();
    let mut totals = BTreeMap::<u64, (f64, f64)>::new();
    let mut credited = BTreeSet::new();
    for trace in traces {
        let bug = trace.run.bug.and_then(|id| bugs.get(&id));
        let hunt = trace.run.hunt.or_else(|| bug?.0).unwrap_or(trace.run.id);
        let stages = trace.stages.iter().chain(&trace.prior_attempts);
        let total = totals.entry(hunt).or_default();
        for stage in stages.filter(|s| s.duration_ms.is_some()) {
            if matches!(stage.action, Action::Hunt | Action::Prove | Action::Judge) {
                total.1 += stage.meter.nano_usd() as f64 / 1e9;
            }
        }
        if let Some((_, Some(harm))) = bug
            && *harm >= Severity::High
            && trace.is_reproduced()
            && trace.judge().is_some()
            && credited.insert(trace.run.bug)
        {
            total.0 += harm.worth() / Severity::High.worth();
        }
    }
    assert!(credited.len() <= bugs.len());
    let mut searches = Searches::default();
    for trace in traces {
        let Some(&(serious, usd)) = totals.get(&trace.run.id) else {
            continue;
        };
        if usd == 0.0 && serious == 0.0 {
            continue;
        }
        if let Some(search) = &trace.run.search {
            let paths: Vec<_> = search.files.keys().cloned().collect();
            if !paths.is_empty() {
                searches.record(
                    search.rule,
                    search.harm.unwrap_or_default(),
                    &paths,
                    serious,
                    usd,
                );
            }
        } else if let Some((_, rule, harm, paths)) = trace.run.row.and_then(|id| places.get(&id))
            && !paths.is_empty()
        {
            searches.record(*rule, harm.unwrap_or_default(), paths, serious, usd);
        }
    }
    Ok(searches)
}
