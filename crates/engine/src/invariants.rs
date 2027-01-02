use crate::Repo;
use crate::line::shelves;
use anyhow::Result;
use serde_json::{Value, json};
use symbiote_core::intent::PLACES_MAX;

const INVARIANTS: &str = include_str!("invariants.sql");
const MARK: &str =
    "SELECT json_array(kind, state, count(*), max(id), sum(tries), max(run), outcome)
    FROM line WHERE tries >= 0 AND kind <> 'approval' GROUP BY kind, state, outcome
    UNION ALL SELECT json_array('rest', NULL, count(*), max(id), sum(after_ms),
        sum(after_ms % 1000003 * (id % 1000003))) FROM line INDEXED BY line_state
    WHERE kind IN ('files', 'bug', 'proof', 'fix', 'approval') AND state = 'waiting'
        HAVING count(*) > 0
    UNION ALL SELECT json_array('invariant', NULL, count(*), max(id), NULL,
        json_group_array(json_array(id, harm, body ->> '$.security', body ->> '$.action')
            ORDER BY id), NULL) FROM line WHERE kind = 'invariant' HAVING count(*) > 0
    UNION ALL SELECT json_array(kind, NULL, count(*), max(id), NULL, json_group_array(
        json_array(id, run) ORDER BY id) FILTER (WHERE outcome IS NULL), outcome)
    FROM line WHERE tries >= 0 AND kind = 'approval' GROUP BY outcome";
const MARK_ROWS_MAX: usize = 128;

impl Repo {
    pub fn invariants(&self, most: u32) -> Result<Value> {
        assert!(most > 0);
        let sql = format!("WITH {},\n{INVARIANTS}", shelves("MATERIALIZED"));
        let found: Option<Value> = self.read(&sql, (most, PLACES_MAX as u32))?.pop();
        let none = json!({"behaviours": [], "invariants": [],
            "behaviours_total": 0, "invariants_total": 0,
            "books": [], "unfiled": 0});
        let found = found.unwrap_or(none);
        let count = |name: &str| found[name].as_array().map_or(0, Vec::len) as u64;
        assert!(count("invariants") <= u64::from(most));
        assert!(found["invariants_total"].as_u64() >= Some(count("invariants")));
        assert!(found["unfiled"].as_u64() <= found["invariants_total"].as_u64());
        assert!(found["behaviours_total"].as_u64() >= Some(count("behaviours")));
        Ok(found)
    }

    pub fn line_mark(&self) -> Result<Vec<Value>> {
        let mark: Vec<Value> = self.read(MARK, [])?;
        assert!(mark.len() <= MARK_ROWS_MAX);
        assert!(mark.iter().all(|group| group[2].as_u64() > Some(0)));
        Ok(mark)
    }
}
