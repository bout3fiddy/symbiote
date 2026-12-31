use crate::{Trace, database::Reader, journal::WINDOW_MAX, state::Search};
use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Action, Feedback, Outcome, Severity, economy::Searches};

const RESULTS: &str = "WITH recent AS (
        SELECT max(id) - ?1 AS oldest FROM run
    ), paid AS (
        SELECT run, record, 1 AS current FROM stage WHERE run > (SELECT oldest FROM recent)
        UNION ALL SELECT run, record, 0 FROM attempt WHERE run > (SELECT oldest FROM recent)
    ), totals AS (
        SELECT run, sum(CASE WHEN json_array_length(record, '$.meter.calls') > 0 THEN (
                SELECT sum(value ->> '$.estimated_nano_usd') FROM json_each(record, '$.meter.calls')
            ) ELSE record ->> '$.meter.estimated_nano_usd' END) AS cost,
            max(record ->> '$.action' = 'hunt') AS hunted,
            max(current AND record ->> '$.action' = 'prove'
                AND record ->> '$.result' = 'reproduced') AS proved,
            max(current AND record ->> '$.action' = 'judge'
                AND record ->> '$.result' = 'approved') AS approved,
            max(CASE WHEN current AND record ->> '$.action' = 'judge'
                AND record ->> '$.result' = 'approved'
                THEN record ->> '$.meter.severity' END) AS harm
        FROM paid WHERE record ->> '$.duration_ms' IS NOT NULL
            AND record ->> '$.action' IN ('hunt', 'prove', 'judge') GROUP BY run
    )
    SELECT json_array(r.id, r.record -> '$.run.search',
        iif(rule.id IS NULL OR place.body -> '$.files' IS NULL, NULL,
            json_array(rule.id, rule.harm, place.body -> '$.files')),
        coalesce(r.record ->> '$.run.hunt', bug.body ->> '$.hunt', r.id),
        r.record ->> '$.run.bug', r.record ->> '$.feedback',
        CASE WHEN proved AND approved THEN coalesce(t.harm, bug.harm) END, coalesce(cost, 0),
        coalesce(hunted, 0), r.record ->> '$.outcome', bug.same, r.record ->> '$.fingerprint',
        coalesce(r.record ->> '$.landed_under', r.id), r.record ->> '$.run.target')
    FROM run r LEFT JOIN totals t ON t.run = r.id
    LEFT JOIN line bug ON bug.id = r.record ->> '$.run.bug'
    LEFT JOIN line place ON place.id = r.record ->> '$.run.row' AND place.kind = 'files'
        AND r.record ->> '$.run.search' IS NULL
    LEFT JOIN line rule ON rule.id = place.parent
    WHERE r.id > (SELECT oldest FROM recent) AND r.record ->> '$.version' = 1
        AND (?2 IS NULL OR r.record ->> '$.run.base.branch' = ?2)
    ORDER BY r.id DESC";

#[derive(Deserialize)]
pub(crate) struct File {
    pub(crate) path: String,
}

#[derive(Deserialize)]
struct ResultRow {
    id: u64,
    search: Option<Search>,
    old: Option<(u64, Option<Severity>, Vec<File>)>,
    hunt: u64,
    bug: Option<u64>,
    feedback: Option<Feedback>,
    harm: Option<Severity>,
    cost: u64,
    hunted: u8,
    outcome: Option<Outcome>,
    same: Option<String>,
    fingerprint: Option<String>,
    landing: u64,
    target: String,
}

#[derive(Default)]
pub(super) struct Total {
    pub(super) serious: u32,
    pub(super) landed: u32,
    pub(super) judges: Vec<u64>,
    pub(super) cost: u64,
}

#[derive(Default)]
pub(crate) struct Results {
    pub(crate) searches: Searches,
    pub(super) totals: BTreeMap<u64, Total>,
    pub(super) cohort: Vec<(bool, u32, u64)>,
    pub(super) judged: BTreeSet<u64>,
}

impl Trace {
    pub(super) fn confirmed(&self) -> Option<(u64, Severity)> {
        self.run.bug?;
        let proved = self.stages.iter().any(|s| {
            s.action == Action::Prove && s.result == "reproduced" && s.duration_ms.is_some()
        });
        if !proved || self.feedback == Some(Feedback::FalsePositive) {
            return None;
        }
        let judge = self
            .stages
            .iter()
            .find(|s| s.action == Action::Judge && s.result == "approved")?;
        let when = judge.started_ms.saturating_add(judge.duration_ms?);
        assert!(when >= judge.started_ms);
        Some((when, judge.meter.severity?))
    }
}

fn credit_landed(
    rows: &[ResultRow],
    landed: &BTreeMap<u64, &ResultRow>,
    refused: &BTreeSet<u64>,
    totals: &mut BTreeMap<u64, Total>,
) {
    let mut eligible: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let bug = row.bug?;
            let harm = row.harm.filter(|grade| *grade >= Severity::High)?;
            let fix = *landed.get(&bug)?;
            (!refused.contains(&bug)).then_some((row, bug, harm, fix))
        })
        .collect();
    eligible.sort_by_key(|(row, ..)| (row.hunt, row.id));
    let (mut bugs, mut targets) = (BTreeSet::new(), BTreeSet::new());
    let (mut same, mut fingerprints) = (BTreeSet::new(), BTreeSet::new());
    for (row, bug, harm, fix) in eligible {
        let fp = fix.fingerprint.as_deref().or(row.fingerprint.as_deref());
        let is_new = !bugs.contains(&bug)
            && !targets.contains(&(fix.landing, fix.target.as_str()))
            && fix.same.as_deref().is_none_or(|key| !same.contains(key))
            && fp.is_none_or(|key| !fingerprints.contains(key));
        if is_new {
            bugs.insert(bug);
            targets.insert((fix.landing, fix.target.as_str()));
            same.extend(fix.same.as_deref());
            fingerprints.extend(fp);
            let total = totals.get_mut(&row.hunt).expect("accounted hunt");
            total.judges.push(row.id);
            total.landed += (harm.worth() / Severity::High.worth()) as u32;
        }
    }
    assert!(bugs.len() <= landed.len());
    assert!(targets.len() <= landed.len());
}

fn account(rows: &[ResultRow], returned: &BTreeSet<u64>) -> Results {
    let mut results = Results::default();
    let (mut landed, mut refused) = (BTreeMap::<u64, &ResultRow>::new(), BTreeSet::new());
    let false_alarms = rows
        .iter()
        .filter(|r| r.feedback == Some(Feedback::FalsePositive));
    results.judged.extend(false_alarms.filter_map(|r| r.bug));
    for row in rows {
        let total = results.totals.entry(row.hunt).or_default();
        total.cost = total.cost.saturating_add(row.cost);
        let Some(bug) = row.bug else { continue };
        if let Some(harm) = row.harm
            && results.judged.insert(bug)
            && harm >= Severity::High
        {
            total.serious += (harm.worth() / Severity::High.worth()) as u32;
        }
        let is_bad = matches!(
            row.feedback,
            Some(Feedback::FalsePositive | Feedback::Regressed)
        ) || row.outcome == Some(Outcome::Duplicate)
            || returned.contains(&row.id)
            || returned.contains(&row.landing);
        if is_bad {
            refused.insert(bug);
        } else if row.outcome == Some(Outcome::Landed) {
            landed
                .entry(bug)
                .and_modify(|prev| {
                    if row.id > prev.id {
                        *prev = row;
                    }
                })
                .or_insert(row);
        }
    }
    credit_landed(rows, &landed, &refused, &mut results.totals);
    assert!(results.judged.len() <= rows.len());
    assert!(landed.len() <= rows.len());
    results
}

pub(crate) fn searches(
    db: &Reader,
    branch: Option<&str>,
    returned: &BTreeSet<u64>,
) -> Result<Results> {
    let rows = db.read::<ResultRow>(RESULTS, (WINDOW_MAX, branch))?;
    assert!(rows.len() as u64 <= WINDOW_MAX);
    let mut results = account(&rows, returned);
    assert!(results.judged.len() <= rows.len());
    for row in rows {
        let Some(total) = results.totals.get(&row.id) else {
            continue;
        };
        if total.cost == 0 && total.serious == 0 && total.landed == 0 {
            continue;
        }
        if row.hunted != 0 && row.id == row.hunt && (total.cost > 0 || total.landed > 0) {
            let special = matches!(row.search, Some(Search::Map));
            results.cohort.push((special, total.landed, total.cost));
        }
        let (rule, harm, paths): (_, _, Vec<_>) = match (row.search, row.old) {
            (
                Some(Search::Files {
                    rule, harm, files, ..
                }),
                _,
            ) => (rule, harm, files.into_keys().collect()),
            (_, Some((rule, harm, files))) => {
                (rule, harm, files.into_iter().map(|f| f.path).collect())
            }
            _ => continue,
        };
        if !paths.is_empty() && (total.cost > 0 || total.serious > 0) {
            results.searches.record(
                rule,
                harm.unwrap_or_default(),
                &paths,
                f64::from(total.serious),
                total.cost as f64 / 1e9,
            );
        }
    }
    Ok(results)
}
