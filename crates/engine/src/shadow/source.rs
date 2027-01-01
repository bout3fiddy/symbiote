use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Candidate, Severity};

pub const TEST_BYTES_MAX: usize = 8192;
const PRIOR_SCAN_MAX: usize = 512;

const _: () = {
    assert!(TEST_BYTES_MAX == 8192);
    assert!(PRIOR_SCAN_MAX > 0);
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceMatch {
    Missing(&'static str),
    Ambiguous(&'static str),
    LinkedSkipped {
        prior_run: u64,
        at_ms: u64,
        prior_seat: usize,
        replay_target: String,
        reason: String,
        severity: String,
        why: &'static str,
    },
    Ready {
        prior_run: u64,
        at_ms: u64,
        prior_seat: usize,
        replay_target: String,
        reason: String,
        severity: String,
        test_sha: String,
    },
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    assert!(!bytes.is_empty());
    let hash = format!("{:x}", Sha256::digest(bytes));
    assert_eq!(hash.len(), 64);
    hash
}

pub fn candidate_digest(candidate: &Candidate) -> Result<String> {
    let bytes = serde_json::to_vec(candidate)?;
    assert!(!bytes.is_empty());
    let hash = sha256_hex(&bytes);
    assert_eq!(hash.len(), 64);
    Ok(hash)
}

pub fn severity_label(grade: Option<Severity>) -> &'static str {
    let label = match grade {
        Some(Severity::Low) => "low",
        Some(Severity::Medium) => "medium",
        Some(Severity::High) => "high",
        Some(Severity::Critical) => "critical",
        None => "unknown",
    };
    assert!(!label.is_empty());
    assert!(label.is_ascii());
    label
}

pub fn bug_of_run(db: &Connection, run: u64) -> Result<Option<u64>> {
    assert!(run > 0);
    let sql = "SELECT CAST(record ->> '$.run.bug' AS INTEGER) FROM run WHERE id = ?1";
    let bug: Option<Option<u64>> = db.query_row(sql, [run], |row| row.get(0)).optional()?;
    let bug = bug.flatten();
    assert!(bug.is_none_or(|id| id > 0));
    Ok(bug)
}

fn origin_lead(run: u64, started_ms: u64, departed_json: &str, landed_under: Option<u64>) -> u64 {
    assert!(run > 0);
    assert!(started_ms > 0);
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(departed_json) {
        for item in items {
            let is_review = item.get("step").and_then(Value::as_str) == Some("review");
            let same_at = item.get("at").and_then(Value::as_u64) == Some(started_ms);
            if is_review
                && same_at
                && let Some(lead) = item.get("lead").and_then(Value::as_u64)
            {
                return lead;
            }
        }
    }
    landed_under.unwrap_or(run)
}

fn preceding_review(db: &Connection, bug: u64, verify_ms: u64) -> Result<PriorReview> {
    assert!(bug > 0);
    assert!(verify_ms > 0);
    let sql = "SELECT r.id,
                      CAST(s.record ->> '$.started_ms' AS INTEGER) AS started_ms,
                      s.record ->> '$.result' AS result,
                      coalesce(r.record -> '$.departed', '[]') AS departed,
                      CAST(r.record ->> '$.landed_under' AS INTEGER) AS landed_under
               FROM (
                   SELECT run, record FROM stage
                   UNION ALL
                   SELECT run, record FROM attempt
               ) s
               JOIN run r ON r.id = s.run
               WHERE CAST(r.record ->> '$.run.bug' AS INTEGER) = ?1
                 AND s.record ->> '$.action' = 'review'
                 AND s.record ->> '$.duration_ms' IS NOT NULL
                 AND s.record ->> '$.result' NOT IN ('pending', 'interrupted', 'error')
                 AND CAST(s.record ->> '$.started_ms' AS INTEGER) < ?2
               ORDER BY started_ms DESC
               LIMIT ?3";
    let mut query = db.prepare(sql)?;
    let mut rows = query.query((bug, verify_ms, PRIOR_SCAN_MAX as i64))?;
    let mut latest_ms: Option<u64> = None;
    let mut batches: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let run: u64 = row.get(0)?;
        let started_ms: u64 = row.get(1)?;
        let result: String = row.get(2)?;
        let departed: String = row.get(3)?;
        let landed_under: Option<u64> = row.get(4)?;
        if let Some(max_ms) = latest_ms
            && started_ms < max_ms
        {
            break;
        }
        latest_ms = Some(started_ms);
        let lead = origin_lead(run, started_ms, &departed, landed_under);
        batches.entry(lead).or_default().insert(result);
    }
    let Some(at_ms) = latest_ms else {
        return Ok(PriorReview::None);
    };
    if batches.len() != 1 {
        return Ok(PriorReview::Ambiguous);
    }
    let results = batches.values().next().expect("single batch");
    if results.len() != 1 {
        return Ok(PriorReview::Ambiguous);
    }
    let result = results.iter().next().expect("single result");
    if result == "rejected" {
        Ok(PriorReview::Rejected(at_ms))
    } else {
        Ok(PriorReview::NotRejected)
    }
}

enum PriorReview {
    None,
    NotRejected,
    Ambiguous,
    Rejected(u64),
}

fn prior_severity(
    db: &Connection,
    prior_run: u64,
    at_ms: u64,
    prior_seat: usize,
) -> Result<String> {
    assert!(prior_run > 0);
    assert!(at_ms > 0);
    let sql = "SELECT grade FROM shadow_review
               WHERE run = ?1 AND review_ms = ?2 AND seat = ?3
               LIMIT 1";
    let grade: Option<String> = db
        .query_row(sql, (prior_run, at_ms, prior_seat as i64), |row| row.get(0))
        .optional()?;
    Ok(grade.unwrap_or_else(|| "unknown".to_owned()))
}

pub fn lookup_source(db: &Connection, bug: u64, verify_ms: u64) -> Result<SourceMatch> {
    assert!(bug > 0);
    assert!(verify_ms > 0);
    let at_ms = match preceding_review(db, bug, verify_ms)? {
        PriorReview::None => return Ok(SourceMatch::Missing("no_prior_review")),
        PriorReview::NotRejected => return Ok(SourceMatch::Missing("prior_not_rejected")),
        PriorReview::Ambiguous => return Ok(SourceMatch::Ambiguous("ambiguous_prior_review")),
        PriorReview::Rejected(at_ms) => at_ms,
    };
    let sql = "SELECT run, nr, target, reason, test FROM replay
               WHERE bug = ?1 AND at_ms = ?2 LIMIT 2";
    let mut query = db.prepare(sql)?;
    let mut rows = query.query((bug, at_ms))?;
    let Some(first) = rows.next()? else {
        return Ok(SourceMatch::Missing("no_replay_row"));
    };
    let prior_run: u64 = first.get(0)?;
    let prior_seat: usize = first.get(1)?;
    let replay_target: String = first.get(2)?;
    let reason: String = first.get(3)?;
    let test: Option<String> = first.get(4)?;
    if rows.next()?.is_some() {
        return Ok(SourceMatch::Ambiguous("ambiguous_replay_row"));
    }
    let severity = prior_severity(db, prior_run, at_ms, prior_seat)?;
    let Some(test) = test else {
        return Ok(SourceMatch::LinkedSkipped {
            prior_run,
            at_ms,
            prior_seat,
            replay_target,
            reason,
            severity,
            why: "no_replay_test",
        });
    };
    if test.is_empty() || test.len() > TEST_BYTES_MAX {
        return Ok(SourceMatch::LinkedSkipped {
            prior_run,
            at_ms,
            prior_seat,
            replay_target,
            reason,
            severity,
            why: "invalid_replay_test",
        });
    }
    let test_sha = sha256_hex(test.as_bytes());
    Ok(SourceMatch::Ready {
        prior_run,
        at_ms,
        prior_seat,
        replay_target,
        reason,
        severity,
        test_sha,
    })
}
