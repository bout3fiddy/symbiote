use super::*;
use std::collections::BTreeSet;
use symbiote_core::Severity;
use symbiote_core::economy::routing_draw;
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, KIMI, MODELS, QWEN};

const DAY_MS: u64 = 86_400_000;
const TOL: f64 = 1e-9;

pub(super) fn replay() -> Result<()> {
    provisional_and_waiting()?;
    ready_invalidation()?;
    recency_monotonic()?;
    draft_identity_isolation()?;
    malformed_draft_ignored()?;
    bounded_draft_lookup()?;
    clock_skewed_draft_recovered()?;
    same_bug_isolation_and_draft()?;
    partial_pile_disposition()?;
    holdout_and_load_routing()?;
    timestamp_collision_sql()
}

fn repair_stage(model: &str, result: &str, usd: u64, started_ms: u64, ways: usize) -> Value {
    assert!(!model.is_empty() && started_ms > 0);
    let mut stage = standings::stage("repair", result, &[(model, None, usd)]);
    stage["started_ms"] = json!(started_ms);
    stage["duration_ms"] = json!(1000);
    stage["meter"]["way_reports"] = Value::Array(
        (1..=ways)
            .map(|bug| json!({"bug": bug, "shown": false, "open": []}))
            .collect(),
    );
    stage
}

fn review_stage(result: &str, reason: Option<&str>, started_ms: u64) -> Value {
    assert!(started_ms > 0);
    let mut stage = standings::stage("review", result, &[(QWEN, Some(result), 1)]);
    stage["started_ms"] = json!(started_ms);
    stage["duration_ms"] = json!(1000);
    if let Some(reason) = reason {
        stage["meter"]["reason"] = json!(reason);
    }
    stage
}

fn verify_stage(result: &str, reason: Option<&str>, started_ms: u64) -> Value {
    verify_with(result, reason, None, started_ms)
}

fn verify_with(
    result: &str,
    reason: Option<&str>,
    verified: Option<&str>,
    started_ms: u64,
) -> Value {
    assert!(started_ms > 0 && !result.is_empty());
    let mut stage = standings::stage("verify", result, &[]);
    stage["started_ms"] = json!(started_ms);
    stage["duration_ms"] = if result == "pending" {
        Value::Null
    } else {
        json!(1000)
    };
    if let Some(reason) = reason {
        stage["meter"]["reason"] = json!(reason);
    }
    if let Some(verified) = verified {
        stage["meter"]["verified"] = json!(verified);
    }
    stage
}

fn prove_stage(result: &str, started_ms: u64) -> Value {
    assert!(started_ms > 0 && !result.is_empty());
    let mut stage = standings::stage("prove", result, &[(QWEN, None, 0)]);
    stage["started_ms"] = json!(started_ms);
    stage["duration_ms"] = json!(0);
    stage
}

fn put_run(
    repo: &Repo,
    id: u64,
    bug: Option<u64>,
    outcome: Option<Outcome>,
    started_ms: u64,
    stages: Value,
) -> Result<()> {
    assert!(id > 0 && started_ms > 0);
    repo.write("DELETE FROM stage WHERE run = ?1", [id])?;
    repo.write("DELETE FROM attempt WHERE run = ?1", [id])?;
    repo.write("DELETE FROM run WHERE id = ?1", [id])?;
    standings::record(repo, id, 0, outcome, stages)?;
    let end = outcome.map(|_| started_ms + 5000);
    repo.write(
        "UPDATE run SET record = json_set(record,
            '$.started_ms', ?2, '$.finished_ms', ?3, '$.run.bug', ?4) WHERE id = ?1",
        (id, started_ms, end, bug),
    )?;
    repo.write("DELETE FROM attempt WHERE run = ?1", [id])?;
    Ok(())
}

fn arms_set(repo: &Repo) -> Result<(f64, symbiote_core::economy::Economy)> {
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    assert!(plan.economy.books.lambda > 0.0);
    assert!(plan.economy.books.lambda.is_finite());
    Ok((plan.economy.books.lambda, plan.economy))
}

fn has_model(economy: &symbiote_core::economy::Economy, model: &str) -> bool {
    assert!(!model.is_empty());
    let seen: BTreeSet<_> = economy.arms().map(|((m, _), ..)| m).collect();
    seen.contains(model)
}

fn seed_kept_cohort(repo: &Repo, t: u64) -> Result<()> {
    assert!(t > 0);
    put_run(
        repo,
        1,
        Some(10),
        Some(Outcome::Landed),
        t,
        json!([
            repair_stage(ERGO, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2)
        ]),
    )?;
    put_run(
        repo,
        2,
        Some(11),
        Some(Outcome::Rejected),
        t,
        json!([
            repair_stage(ERGO, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_stage("checks_failed", None, t + 3),
            repair_stage(ERGO, "proposed", 10, t + 4, 1),
            review_stage("rejected", Some("incomplete"), t + 5),
        ]),
    )?;
    put_run(
        repo,
        3,
        Some(12),
        Some(Outcome::Rejected),
        t,
        json!([
            repair_stage(DEEPSEEK, "proposed", 10, t + 1, 1),
            review_stage("rejected", Some("incomplete"), t + 2),
        ]),
    )?;
    assert_eq!(
        repo.read::<u64>("SELECT json_quote(count(*)) FROM run", [])?,
        [3]
    );
    Ok(())
}

fn provisional_and_waiting() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = symbiote_engine::now_ms()?;
    let t = now - 60_000;
    seed_kept_cohort(&repo, t)?;
    let (base_lam, base_econ) = arms_set(&repo)?;
    assert!((base_econ.books.kept() - 0.5).abs() < TOL);
    put_run(
        &repo,
        4,
        Some(13),
        None,
        t,
        json!([
            repair_stage(GLM, "proposed", 50, t + 1, 1),
            verify_stage("checks_failed", None, t + 2),
        ]),
    )?;
    let (lam, econ) = arms_set(&repo)?;
    assert!(!has_model(&econ, GLM), "verify failure emitted a turn");
    assert!((lam - base_lam).abs() < TOL);
    put_run(
        &repo,
        4,
        Some(13),
        None,
        t,
        json!([
            repair_stage(GLM, "proposed", 50, t + 1, 1),
            review_stage("rejected", Some("regression"), t + 2),
        ]),
    )?;
    let (lam, econ) = arms_set(&repo)?;
    assert!(has_model(&econ, GLM), "unfinished refusal missing");
    assert!(
        (lam - base_lam).abs() < TOL,
        "unfinished spend moved lambda"
    );
    waiting_transitions(&repo, t, base_lam)
}

fn waiting_transitions(repo: &Repo, t: u64, base_lam: f64) -> Result<()> {
    assert!(t > 0 && base_lam > 0.0);
    let base = || {
        vec![
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
        ]
    };
    put_run(repo, 5, Some(14), None, t, Value::Array(base()))?;
    let (lam, econ) = arms_set(repo)?;
    assert!((lam - base_lam).abs() < TOL);
    assert!(has_model(&econ, KIMI), "waiting approval missing");
    assert!(econ.gain(KIMI, 0, None, None) > econ.gain(GLM, 0, None, None));
    for (inconclusive, verified) in [
        ("pending", None),
        ("error", Some("Broken")),
        ("interrupted", Some("Broken")),
    ] {
        let mut stages = base();
        stages.push(verify_with(inconclusive, None, verified, t + 3));
        put_run(repo, 5, Some(14), None, t, Value::Array(stages))?;
        assert!(
            has_model(&arms_set(repo)?.1, KIMI),
            "lost on {inconclusive}"
        );
    }
    let mut retried = base();
    retried.push(verify_with("error", None, Some("Broken"), t + 3));
    retried.push(verify_stage("passed", None, t + 4));
    put_run(repo, 5, Some(14), None, t, Value::Array(retried))?;
    assert!(has_model(&arms_set(repo)?.1, KIMI));
    waiting_invalidations(repo, t)
}

fn waiting_invalidations(repo: &Repo, t: u64) -> Result<()> {
    assert!(t > 0);
    for invalidated in [
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_stage("checks_failed", None, t + 3),
        ]),
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_with("rejected", None, Some("Refused"), t + 3),
        ]),
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", Some("shared_piece"), t + 2),
        ]),
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_stage("parted", Some("shared_piece"), t + 3),
        ]),
    ] {
        put_run(repo, 5, Some(14), None, t, invalidated)?;
        let (_, econ) = arms_set(repo)?;
        assert!(!has_model(&econ, KIMI), "stale approval survived");
    }
    Ok(())
}

fn put_approval(repo: &Repo, run: u64, body: Value) -> Result<()> {
    assert!(run > 0 && body.is_object());
    repo.write(
        "DELETE FROM line WHERE kind = 'approval' AND run = ?1",
        [run],
    )?;
    let sql = "INSERT INTO line (kind, words, body, same, added_by, state, run)
        VALUES ('approval', 'approved repair', ?1, ?2, 'symbiote', 'waiting', ?3)";
    let inserted = repo.write(sql, (body.to_string(), format!("[{run}]"), run))?;
    assert_eq!(inserted, 1);
    Ok(())
}

fn ready_invalidation() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let t = symbiote_engine::now_ms()? - 60_000;
    let base = repo.base()?;
    put_run(
        &repo,
        1,
        Some(20),
        Some(Outcome::Landed),
        t,
        json!([
            repair_stage(ERGO, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2)
        ]),
    )?;
    let (lam_before, _) = arms_set(&repo)?;
    put_run(
        &repo,
        2,
        Some(21),
        Some(Outcome::Ready),
        t,
        json!([
            repair_stage(KIMI, "proposed", 20, t + 1, 1),
            review_stage("approved", None, t + 2)
        ]),
    )?;
    let local_commit = "1111111111111111111111111111111111111111";
    let remote_head = "2222222222222222222222222222222222222222";
    repo.write(
        "UPDATE run SET record = json_set(record, '$.run.proposal',
            json_object('title', 'fix', 'branch', 'b', 'commit', ?2)) WHERE id = ?1",
        (2, local_commit),
    )?;
    put_approval(
        &repo,
        2,
        json!({"base": base.head, "commit": local_commit, "phase": {"checking": remote_head}}),
    )?;
    let (lam_ready, econ_ready) = arms_set(&repo)?;
    assert!(lam_ready < lam_before, "ready spend omitted from lambda");
    assert!(has_model(&econ_ready, KIMI), "clean ready lost approval");
    ready_gate_matching(&repo, t, &base.head, local_commit, remote_head)
}

fn ready_gate_matching(
    repo: &Repo,
    t: u64,
    base_head: &str,
    local_commit: &str,
    remote_head: &str,
) -> Result<()> {
    assert!(t > 0 && local_commit != remote_head);
    let stale_head = "3333333333333333333333333333333333333333";
    let stacked_parent = "4444444444444444444444444444444444444444";
    repo.write(
        "INSERT INTO gate_failure (run, head, parent, jobs) VALUES (2, ?1, ?2, '{}')",
        (remote_head, base_head),
    )?;
    assert!(!has_model(&arms_set(repo)?.1, KIMI), "failed gate kept");
    repo.write(
        "UPDATE gate_failure SET head = ?1 WHERE run = 2",
        [stale_head],
    )?;
    assert!(has_model(&arms_set(repo)?.1, KIMI), "stale head cleared");
    repo.write(
        "UPDATE gate_failure SET head = ?1, parent = ?2 WHERE run = 2",
        (remote_head, stacked_parent),
    )?;
    assert!(has_model(&arms_set(repo)?.1, KIMI), "stale parent cleared");
    put_approval(
        repo,
        2,
        json!({
            "base": base_head,
            "commit": local_commit,
            "on": {"row": 99, "sha": stacked_parent, "tree": stacked_parent},
            "phase": {"checking": remote_head},
        }),
    )?;
    assert!(!has_model(&arms_set(repo)?.1, KIMI), "stacked gate kept");
    repo.write("DELETE FROM gate_failure WHERE run = 2", [])?;
    let reproof = prove_stage("did_not_fail", t + 9000);
    repo.write(
        "INSERT INTO attempt (run, nr, record) VALUES (2, 0, ?1)",
        [reproof.to_string()],
    )?;
    assert!(!has_model(&arms_set(repo)?.1, KIMI), "reproof kept");
    Ok(())
}

fn recency_monotonic() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = symbiote_engine::now_ms()?;
    let old = now - 21 * DAY_MS;
    put_run(
        &repo,
        1,
        Some(30),
        Some(Outcome::Landed),
        now - 10_000,
        json!([
            repair_stage(ERGO, "proposed", 10, now - 9000, 1),
            review_stage("approved", None, now - 8000),
        ]),
    )?;
    put_run(&repo, 2, Some(31), None, now - 5000, json!([]))?;
    put_run(
        &repo,
        3,
        Some(32),
        None,
        now + 60_000,
        json!([
            repair_stage(DEEPSEEK, "proposed", 10, now + 60_001, 1),
            review_stage("rejected", Some("incomplete"), now + 60_002),
        ]),
    )?;
    put_run(
        &repo,
        4,
        Some(33),
        None,
        now - 1000,
        json!([
            repair_stage(KIMI, "proposed", 10, old, 1),
            review_stage("rejected", Some("incomplete"), old + 500),
        ]),
    )?;
    let worth = |repo: &Repo| -> Result<f64> {
        let report = repo.report(50)?;
        report["standings"]["repair"][KIMI]["worth"]
            .as_f64()
            .context("missing repair worth")
    };
    let gain_before = worth(&repo)?;
    let mut pending = repair_stage(KIMI, "pending", 0, now, 1);
    pending["duration_ms"] = Value::Null;
    pending["meter"] = json!({"checks": [], "replays": [], "guards": {}, "calls": []});
    put_run(
        &repo,
        4,
        Some(33),
        None,
        now - 1000,
        json!([
            repair_stage(KIMI, "proposed", 10, old, 1),
            review_stage("rejected", Some("incomplete"), old + 500),
            pending,
        ]),
    )?;
    let gain_after = worth(&repo)?;
    assert!(
        (gain_before - gain_after).abs() < 1e-4,
        "pending retry refreshed old refusal: {gain_before} vs {gain_after}"
    );
    let (_, after) = arms_set(&repo)?;
    assert!(has_model(&after, DEEPSEEK));
    ready_recency_monotonic(now)
}

fn ready_recency_monotonic(now: u64) -> Result<()> {
    assert!(now > 21 * DAY_MS);
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let old = now - 21 * DAY_MS;
    put_run(
        &repo,
        1,
        Some(40),
        Some(Outcome::Landed),
        now - 10_000,
        json!([
            repair_stage(ERGO, "proposed", 10, now - 9000, 1),
            review_stage("approved", None, now - 8000),
        ]),
    )?;
    put_run(
        &repo,
        2,
        Some(41),
        Some(Outcome::Ready),
        old - 5000,
        json!([
            prove_stage("reproduced", old - 4000),
            repair_stage(KIMI, "proposed", 10, old - 3000, 1),
            review_stage("approved", None, old - 2000),
        ]),
    )?;
    let gain = |repo: &Repo| -> Result<f64> { Ok(arms_set(repo)?.1.gain(KIMI, 0, None, None)) };
    let gain_old = gain(&repo)?;
    for inconclusive in ["invalid_probe", "inconsistent"] {
        repo.write("DELETE FROM attempt WHERE run = 2", [])?;
        repo.write(
            "INSERT INTO attempt (run, nr, record) VALUES (2, 0, ?1)",
            [prove_stage(inconclusive, now - 2000).to_string()],
        )?;
        let gain_inc = gain(&repo)?;
        assert!(
            (gain_inc - gain_old).abs() < 1e-6,
            "inconclusive {inconclusive} moved recency: {gain_old} vs {gain_inc}"
        );
    }
    let fresh = prove_stage("reproduced", now - 2000);
    repo.write("DELETE FROM attempt WHERE run = 2", [])?;
    repo.write(
        "INSERT INTO attempt (run, nr, record) VALUES (2, 0, ?1)",
        [fresh.to_string()],
    )?;
    let gain_fresh = gain(&repo)?;
    assert!(
        (gain_fresh - gain_old).abs() > 1e-3,
        "decisive reproof failed to refresh recency: {gain_old} vs {gain_fresh}"
    );
    repo.write("DELETE FROM attempt WHERE run = 2", [])?;
    repo.write(
        "INSERT INTO attempt (run, nr, record) VALUES (2, 0, ?1)",
        [prove_stage("reproduced", old - 4000).to_string()],
    )?;
    repo.write(
        "UPDATE stage SET record = ?1 WHERE run = 2 AND nr = 0",
        [fresh.to_string()],
    )?;
    let gain_promoted = gain(&repo)?;
    assert!(
        (gain_promoted - gain_fresh).abs() < 1e-6,
        "promoted reproof moved recency backwards: {gain_fresh} vs {gain_promoted}"
    );
    Ok(())
}

fn seed_draft_cohort(
    repo: &Repo,
    ids: [u64; 3],
    started_ms: u64,
    first_at: u64,
    t: u64,
) -> Result<()> {
    assert!(ids[0] > 0 && ids[1] > ids[0] && ids[2] > ids[1]);
    assert!(started_ms > 0 && first_at > 0 && t > 0);
    put_run(
        repo,
        ids[0],
        Some(51),
        Some(Outcome::Landed),
        started_ms,
        json!([
            repair_stage(ERGO, "proposed", 10, first_at, 1),
            review_stage("rejected", Some("regression"), first_at + 1000),
            repair_stage(KIMI, "proposed", 10, t + 2000, 1),
            review_stage("approved", None, t + 3000),
        ]),
    )?;
    put_run(
        repo,
        ids[1],
        Some(52),
        Some(Outcome::Landed),
        started_ms,
        json!([
            repair_stage(GLM, "proposed", 10, first_at, 1),
            review_stage("rejected", Some("regression"), first_at + 1000),
            repair_stage(KIMI, "proposed", 10, t + 2000, 1),
            review_stage("approved", None, t + 3000),
        ]),
    )?;
    put_run(
        repo,
        ids[2],
        Some(53),
        Some(Outcome::Rejected),
        started_ms,
        json!([
            repair_stage(DEEPSEEK, "proposed", 10, t + 5000, 1),
            review_stage("rejected", Some("regression"), t + 6000),
            repair_stage(KIMI, "proposed", 10, t + 7000, 1),
            review_stage("rejected", Some("incomplete"), t + 8000),
        ]),
    )
}

fn write_draft(repo: &Repo, lead: u64, at_ms: u64, members: Value) -> Result<()> {
    assert!(lead > 0 && at_ms > 0);
    assert!(members.is_array());
    let told = json!({
        "round": 0, "load": 0, "width": 1, "held": 0,
        "routed": ERGO, "plain": ERGO, "actual": ERGO,
        "members": members, "end": "proposed",
    });
    let saved = repo.write(
        "INSERT OR REPLACE INTO draft (run, at_ms, told) VALUES (?1, ?2, ?3)",
        (lead, at_ms, told.to_string()),
    )?;
    assert_eq!(saved, 1);
    Ok(())
}

fn draft_identity_isolation() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let t = symbiote_engine::now_ms()? - 60_000;
    seed_draft_cohort(&repo, [1, 2, 3], t - 10, t, t)?;
    write_draft(&repo, 1, t, json!([{"run": 1, "bug": 51}]))?;
    write_draft(&repo, 2, t, json!([{"run": 2, "bug": 52}]))?;
    write_draft(&repo, 3, t + 5000, json!([{"run": 3, "bug": 53}]))?;
    let unrelated = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    repo.write("DELETE FROM draft WHERE run IN (1, 2)", [])?;
    write_draft(
        &repo,
        1,
        t,
        json!([{"run": 1, "bug": 51}, {"run": 2, "bug": 52}]),
    )?;
    let shared = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    assert!(
        unrelated - shared > 0.05,
        "draft identity conflation: {unrelated} vs {shared}"
    );
    Ok(())
}

fn malformed_draft_ignored() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let t = symbiote_engine::now_ms()? - 60_000;
    seed_draft_cohort(&repo, [1, 2, 3], t - 10, t, t)?;
    write_draft(&repo, 1, t, json!([{"run": 1, "bug": 51}]))?;
    write_draft(&repo, 2, t, json!([{"run": 2, "bug": 52}]))?;
    write_draft(&repo, 3, t + 5000, json!([{"run": 3, "bug": 53}]))?;
    let unrelated = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    repo.write("DELETE FROM draft WHERE run IN (1, 2)", [])?;
    let padded = json!({
        "pad": "x".repeat(120_000),
        "members": [{"run": 1, "bug": 51}, {"run": 2, "bug": 52}],
    });
    let saved = repo.write(
        "INSERT INTO draft (run, at_ms, told) VALUES (1, ?1, ?2)",
        (t, padded.to_string()),
    )?;
    assert_eq!(saved, 1);
    let oversized_members = json!({"members": ["y".repeat(80_000)]}).to_string();
    for (offset, raw) in [
        (1_u64, r#"{"members":["bad"]}"#),
        (2, r#"{"members":123}"#),
        (3, r#"{"members":[{"run":"oops"}]}"#),
        (4, r#"{"members":[{"run":0},null]}"#),
        (5, "{}"),
        (6, oversized_members.as_str()),
    ] {
        let saved = repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (1, ?1, ?2)",
            (t + offset, raw),
        )?;
        assert_eq!(saved, 1);
    }
    let raw_rows: Vec<String> = repo.store().change(|db| {
        let mut stmt = db.prepare(symbiote_engine::DRAFT_LEADS_SQL)?;
        let rows = stmt.query_map([t], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    })?;
    assert!(raw_rows.iter().all(|row| row.len() < 1024));
    let shared = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    assert!(
        unrelated - shared > 0.05,
        "malformed draft broke lead resolution: {unrelated} vs {shared}"
    );
    Ok(())
}

fn draft_query_plans(repo: &Repo, t: u64) -> Result<()> {
    assert!(t > 10);
    let (leads_plan, min_plan) = repo.store().change(|db| {
        let mut leads = db.prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            symbiote_engine::DRAFT_LEADS_SQL
        ))?;
        assert_eq!(leads.parameter_count(), 1);
        let leads_plan = leads
            .query_map([t - 10], |row| row.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut min = db.prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            symbiote_engine::DRAFT_MIN_SQL
        ))?;
        assert_eq!(min.parameter_count(), 1);
        let min_plan = min
            .query_map(["[5001,5002]"], |row| row.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((leads_plan, min_plan))
    })?;
    assert!(
        leads_plan
            .iter()
            .any(|line| line.contains("SEARCH") && line.contains("USING INDEX draft_at")),
        "draft_leads plan did not use draft_at index: {leads_plan:?}"
    );
    assert!(
        !leads_plan
            .iter()
            .any(|line| line.contains("SCAN") || line.contains("TEMP B-TREE")),
        "draft_leads plan scanned or sorted draft table: {leads_plan:?}"
    );
    assert!(
        min_plan
            .iter()
            .any(|line| line.contains("SEARCH stage USING INDEX")),
        "draft_min plan did not search stage by primary key: {min_plan:?}"
    );
    assert!(
        min_plan
            .iter()
            .any(|line| line.contains("SEARCH attempt USING INDEX")),
        "draft_min plan did not search attempt by primary key: {min_plan:?}"
    );
    assert!(
        !min_plan.iter().any(|line| {
            line.contains("SCAN stage")
                || line.contains("SCAN attempt")
                || line.contains("TEMP B-TREE")
        }),
        "draft_min plan scanned stage/attempt or used temp sort: {min_plan:?}"
    );
    Ok(())
}

fn bounded_draft_lookup() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let t = symbiote_engine::now_ms()? - 60_000;
    let old = t - 50_000;
    draft_query_plans(&repo, t)?;
    put_run(&repo, 1, Some(50), Some(Outcome::Rejected), old, json!([]))?;
    write_draft(&repo, 1, old, json!([{"run": 1, "bug": 50}]))?;
    seed_draft_cohort(&repo, [5001, 5002, 5003], t - 10, t, t)?;
    write_draft(
        &repo,
        5001,
        t,
        json!([{"run": 5001, "bug": 51}, {"run": 5002, "bug": 52}]),
    )?;
    let min_ms = repo.read::<Option<u64>>(symbiote_engine::DRAFT_MIN_SQL, ["[5001,5002,5003]"])?;
    assert_eq!(min_ms, [Some(t)]);
    let since_ms = (t - 10).min(min_ms[0].unwrap_or(t));
    let bounded =
        repo.read::<(u64, u64, Vec<Value>)>(symbiote_engine::DRAFT_LEADS_SQL, [since_ms])?;
    assert_eq!(
        bounded.len(),
        1,
        "out-of-window draft returned: {bounded:?}"
    );
    assert_eq!((bounded[0].0, bounded[0].1), (5001, t));
    let unbounded =
        repo.read::<(u64, u64, Vec<Value>)>(symbiote_engine::DRAFT_LEADS_SQL, [1_u64])?;
    assert_eq!(unbounded.len(), 2, "unbounded lookup missed old draft");
    assert_eq!((unbounded[0].0, unbounded[0].1), (1, old));
    Ok(())
}

fn clock_skewed_draft_recovered() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let t = symbiote_engine::now_ms()? - 60_000;
    let skewed = t - 49_999;
    seed_draft_cohort(&repo, [5001, 5002, 5003], t - 10, skewed, t)?;
    write_draft(&repo, 5001, skewed, json!([{"run": 5001, "bug": 51}]))?;
    write_draft(&repo, 5002, skewed, json!([{"run": 5002, "bug": 52}]))?;
    write_draft(&repo, 5003, t + 5000, json!([{"run": 5003, "bug": 53}]))?;
    let unrelated = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    repo.write("DELETE FROM draft WHERE run IN (5001, 5002)", [])?;
    write_draft(
        &repo,
        5001,
        skewed,
        json!([{"run": 5001, "bug": 51}, {"run": 5002, "bug": 52}]),
    )?;
    let shared = arms_set(&repo)?.1.gain(ERGO, 0, None, None);
    assert!(
        unrelated - shared > 0.03,
        "clock-skewed shared repair missed: {unrelated} vs {shared}"
    );
    let earlier = skewed - 1000;
    let prior = repair_stage(ERGO, "proposed", 10, earlier, 1);
    let inserted = repo.write(
        "INSERT INTO attempt (run, nr, record) VALUES (5001, 0, ?1)",
        [prior.to_string()],
    )?;
    assert_eq!(inserted, 1);
    let min_ms = repo.read::<Option<u64>>(symbiote_engine::DRAFT_MIN_SQL, ["[5001,5002,5003]"])?;
    assert_eq!(min_ms, [Some(earlier)]);
    Ok(())
}

fn seed_winner(repo: &Repo, winner: &str, runner_up: &str) -> Result<()> {
    assert_ne!(winner, runner_up);
    let now = symbiote_engine::now_ms()? - 120_000;
    let mut id = 100_u64;
    for &model in MODELS {
        let (total, wins) = if model == winner {
            (16, 16)
        } else if model == runner_up {
            (16, 12)
        } else {
            (8, 0)
        };
        for nr in 0..total {
            let ok = nr < wins;
            let vote = ["rejected", "approved"][usize::from(ok)];
            let end = [Outcome::Rejected, Outcome::Landed][usize::from(ok)];
            put_run(
                repo,
                id,
                Some(500 + id),
                Some(end),
                now + id,
                json!([
                    repair_stage(model, "proposed", 1, now + id + 1, 1),
                    review_stage(vote, None, now + id + 2),
                ]),
            )?;
            id += 1;
        }
    }
    assert!(id > 100);
    Ok(())
}

fn held_map(ids: &[u64]) -> Held {
    let held: Held = ids.iter().map(|&id| (id, None)).collect();
    assert_eq!(held.len(), ids.len());
    held
}

fn add_critical_bug(repo: &Repo, tag: &str) -> Result<u64> {
    let mut found = resume::found(sample(Runtime::Bun), None)?;
    found.harm = Some(Severity::Critical);
    if let Some(claim) = &mut found.claim {
        claim.title = format!("limit {tag}");
    }
    let bug = repo.add_row(&found.draft())?;
    assert!(bug > 0);
    Ok(bug)
}

fn work_with_held(
    repo: &Repo,
    ids: &[u64],
    label: &str,
) -> Result<(u64, Outcome, hunt::Crew<'static>)> {
    let mut model = hunt::Crew::new(&[], "supported");
    model.severity = Some(Severity::Critical);
    model.fixes.push(sample(Runtime::Bun).fix());
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model,
    };
    let run = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    }
    .continue_round(&mut team, (0, held_map(ids)), |_, _, _| Ok(()))?
    .with_context(|| format!("no work in {label}"))?;
    assert!(run.ticket.id > 0);
    Ok((run.ticket.id, run.outcome, team.model))
}

fn clear_ready(repo: &Repo, id: u64) -> Result<()> {
    assert!(id > 0);
    repo.write(
        "UPDATE line SET state = 'done', outcome = 'stale' WHERE run = ?1",
        [id],
    )?;
    let updated = repo.write(
        "UPDATE run SET record = json_set(record, '$.outcome', 'stale') WHERE id = ?1",
        [id],
    )?;
    assert_eq!(updated, 1);
    Ok(())
}

fn same_bug_isolation_and_draft() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    seed_winner(&repo, ERGO, KIMI)?;
    let bug_a = add_critical_bug(&repo, "a")?;
    let t = symbiote_engine::now_ms()? - 20_000;
    let id = 901_u64;
    let stages = json!([
        repair_stage(ERGO, "proposed", 50_000, t, 1),
        review_stage("rejected", Some("regression"), t + 1000),
    ]);
    put_run(&repo, id, Some(bug_a), None, t, stages)?;
    let ids = [id];
    let (id_a, end_a, crew_a) = work_with_held(&repo, &ids, "bug_a")?;
    assert_eq!(end_a, Outcome::Ready, "{}", repo.inspect(id_a, false)?);
    let picked_a = crew_a
        .asked
        .iter()
        .find(|call| call.step == "repair")
        .context("missing repair call")?;
    assert_eq!(picked_a.model, ERGO, "same-bug unfinished run leaked");
    check_draft_row(&repo, bug_a, ERGO, "proposed")?;
    clear_ready(&repo, id_a)?;
    let bug_b = add_critical_bug(&repo, "b")?;
    let (id_b, end_b, crew_b) = work_with_held(&repo, &ids, "bug_b")?;
    assert_eq!(end_b, Outcome::Ready, "{}", repo.inspect(id_b, false)?);
    let picked_b = crew_b
        .asked
        .iter()
        .find(|call| call.step == "repair")
        .context("missing second repair call")?;
    assert_eq!(
        picked_b.model, KIMI,
        "other-bug unfinished refusals were ignored"
    );
    check_draft_row(&repo, bug_b, KIMI, "proposed")?;
    clear_ready(&repo, id_b)?;
    telemetry_failure_isolated(&repo, &ids)?;
    leave_draft_error(&repo, held_map(&ids))
}

fn telemetry_failure_isolated(repo: &Repo, ids: &[u64]) -> Result<()> {
    assert!(!ids.is_empty());
    let bug = add_critical_bug(repo, "isolated")?;
    repo.write(
        "CREATE TRIGGER draft_boom BEFORE INSERT ON draft BEGIN
            SELECT RAISE(ABORT, 'draft telemetry failure');
        END",
        [],
    )?;
    let result = work_with_held(repo, ids, "telemetry_isolated");
    repo.write("DROP TRIGGER IF EXISTS draft_boom", [])?;
    let (id, end, _) = result?;
    assert_eq!(end, Outcome::Ready, "telemetry failure aborted repair");
    let count = repo.read::<u64>(
        "SELECT json_quote(count(*)) FROM draft WHERE run = ?1",
        [id],
    )?;
    assert_eq!(count, [0]);
    clear_ready(repo, id)?;
    assert!(bug > 0);
    Ok(())
}

struct PartialPileModel;

impl Model for PartialPileModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage = merge_payload(&q)?;
            let content = if stage["evidence"]["bugs"].is_array() {
                json!({
                    "bugs": [
                        {"bug": 0, "unfixed": "lead unfixed"},
                        {"bug": 1, "pieces": [0], "invariant": "two reaches ten"},
                    ],
                    "edits": [{
                        "path": "range.ts",
                        "before": "export const two = 2",
                        "after": "export const two = 10",
                    }],
                    "summary": "fixed second bug only",
                    "tests": [],
                })
            } else {
                json!({
                    "approve": true,
                    "reason": "supported",
                    "severity": "medium",
                    "summary": "confirmed",
                })
            };
            Ok(response(content))
        })
    }
}

fn add_pile_bug(repo: &Repo, name: &str) -> Result<u64> {
    assert!(!name.is_empty());
    let mut found = resume::found(sample(Runtime::Bun), None)?;
    found.harm = Some(Severity::Medium);
    if let Some(claim) = &mut found.claim {
        claim.title = format!("{name} falls short");
        claim.probe = format!(
            "import {{ test, expect }} from \"bun:test\"\n\
             import {{ {name} }} from \"./range\"\n\
             test(\"{name}\", () => {{ expect({name}).toBe(10) }})\n"
        );
    }
    let bug = repo.add_row(&found.draft())?;
    assert!(bug > 0);
    Ok(bug)
}

fn partial_pile_disposition() -> Result<()> {
    let dir = tempdir()?;
    let mut case = sample(Runtime::Bun);
    case.source = "export const one = 1\nexport const two = 2\n";
    let repo = init(dir.path(), case)?;
    let bug_a = add_pile_bug(&repo, "one")?;
    let bug_b = add_pile_bug(&repo, "two")?;
    assert_ne!(bug_a, bug_b);
    let mut team = Team {
        model: PartialPileModel,
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let proof_sql = "SELECT json_quote(run) FROM line WHERE kind = 'proof'
        AND state = 'waiting' AND body -> '$.step.repair' IS NOT NULL ORDER BY run";
    let mut held = Held::new();
    for _ in 0..32 {
        let ready = repo.read::<u64>(proof_sql, [])?;
        if ready.len() == 2 {
            break;
        }
        held.extend(ready.into_iter().map(|run| (run, None)));
        let task = ctl
            .pick(&mut held, team.models())?
            .context("missing proof step")?;
        let run = task.run;
        match ctl.work(task, &mut OneFind(&mut team))? {
            ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            ControlFlow::Break(done) => bail!(
                "ended early: {:?} {}",
                done.outcome,
                repo.inspect(done.ticket.id, false)?
            ),
        }
    }
    let mut open = Held::new();
    let task = ctl
        .pick(&mut open, team.models())?
        .context("missing piled repair")?;
    let lead_run = task.run;
    let _ = ctl.work(task, &mut OneFind(&mut team))?;
    let sql = "SELECT json_object('run', d.run, 'at_ms', d.at_ms, 'told', json(d.told),
            'stage_res', s.record ->> '$.result')
        FROM draft d
        JOIN stage s ON s.run = d.run AND s.record ->> '$.action' = 'repair'
            AND CAST(s.record ->> '$.started_ms' AS INTEGER) = d.at_ms
        WHERE d.run = ?1";
    let rows = repo.read::<Value>(sql, [lead_run])?;
    assert_eq!(rows.len(), 1, "missing partial-pile draft row");
    assert_eq!(rows[0]["stage_res"], "no_valid_edit");
    assert_eq!(rows[0]["told"]["end"], "valid_other_lead");
    assert_eq!(rows[0]["told"]["members"].as_array().map(Vec::len), Some(2));
    Ok(())
}

fn check_draft_row(repo: &Repo, bug: u64, expected_writer: &str, expected_end: &str) -> Result<()> {
    assert!(bug > 0 && !expected_writer.is_empty());
    let sql = "SELECT json_object('run', d.run, 'at_ms', d.at_ms, 'told', json(d.told),
            'stage_at', CAST(s.record ->> '$.started_ms' AS INTEGER))
        FROM draft d
        JOIN run r ON r.id = d.run
        JOIN stage s ON s.run = d.run AND s.record ->> '$.action' = 'repair'
            AND CAST(s.record ->> '$.started_ms' AS INTEGER) = d.at_ms
        WHERE r.record ->> '$.run.bug' = ?1";
    let rows = repo.read::<Value>(sql, [bug])?;
    assert_eq!(rows.len(), 1, "missing draft telemetry row for bug {bug}");
    let row = &rows[0];
    assert_eq!(row["at_ms"], row["stage_at"]);
    let told = &row["told"];
    assert_eq!(told["width"], 1);
    assert_eq!(told["load"], 0);
    assert_eq!(told["actual"], expected_writer);
    assert_eq!(told["end"], expected_end);
    assert_eq!(told["members"][0]["run"], row["run"]);
    assert_eq!(told["members"][0]["bug"], bug);
    Ok(())
}

struct FailRepair;

impl Model for FailRepair {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage: Value = serde_json::from_str(stage_text(&q))?;
            let told = stage["instructions"].as_str().unwrap_or_default();
            if told.starts_with("Fix the single proven bug") {
                bail!("repair provider failed");
            }
            let content = json!({
                "approve": true,
                "reason": "supported",
                "severity": "critical",
                "summary": "confirmed",
            })
            .to_string();
            Ok(json!({
                "choices": [{"message": {"content": content}}],
                "usage": {"input_tokens": 10, "output_tokens": 5},
            }))
        })
    }
}

fn leave_draft_error(repo: &Repo, mut held: Held) -> Result<()> {
    let bug = add_critical_bug(repo, "err")?;
    let mut team = Team {
        model: FailRepair,
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut ctl = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let ended = loop {
        let task = ctl
            .pick(&mut held, team.models())?
            .context("no work in leave_draft_error")?;
        let run = task.run;
        match ctl.work(task, &mut OneFind(&mut team))? {
            ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            ControlFlow::Break(run) => break run,
        }
    };
    assert_eq!(ended.outcome, Outcome::Interrupted);
    let sql = "SELECT json_object('run', d.run, 'at_ms', d.at_ms, 'told', json(d.told))
        FROM draft d JOIN run r ON r.id = d.run WHERE r.record ->> '$.run.bug' = ?1";
    let rows = repo.read::<Value>(sql, [bug])?;
    assert_eq!(rows.len(), 1, "error path did not persist draft row");
    assert_eq!(rows[0]["told"]["end"], "error");
    assert_eq!(rows[0]["told"]["members"][0]["bug"], bug);
    Ok(())
}

fn seed_load_split(repo: &Repo) -> Result<()> {
    let now = symbiote_engine::now_ms()? - 60_000;
    let mut id = 100_u64;
    for &model in MODELS {
        for (ways, count, wins) in [
            (1_usize, 8_usize, if model == ERGO { 8 } else { 0 }),
            (4_usize, 18_usize, if model == KIMI { 18 } else { 0 }),
        ] {
            for nr in 0..count {
                let ok = nr < wins;
                let vote = ["rejected", "approved"][usize::from(ok)];
                let end = [Outcome::Rejected, Outcome::Landed][usize::from(ok)];
                put_run(
                    repo,
                    id,
                    Some(800 + id),
                    Some(end),
                    now + id,
                    json!([
                        repair_stage(model, "proposed", 1, now + id + 1, ways),
                        review_stage(vote, None, now + id + 2),
                    ]),
                )?;
                id += 1;
            }
        }
    }
    assert!(id > 100);
    Ok(())
}

fn holdout_and_load_routing() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    seed_load_split(&repo)?;
    let (mut saw_routed, mut saw_held) = (false, false);
    for nr in 0..32 {
        let bug = add_critical_bug(&repo, &format!("hold-{nr}"))?;
        let held = routing_draw(bug);
        if held && saw_held || !held && saw_routed {
            repo.write(
                "UPDATE line SET state = 'done', outcome = 'stale' WHERE id = ?1",
                [bug],
            )?;
            continue;
        }
        let (id, end, crew) = work_with_held(&repo, &[], &format!("hold-{nr}"))?;
        assert_eq!(end, Outcome::Ready);
        let picked = crew
            .asked
            .iter()
            .find(|call| call.step == "repair")
            .context("missing repair call")?;
        let expected = if held { KIMI } else { ERGO };
        assert_eq!(picked.model, expected, "holdout={held} picked wrong writer");
        let sql = "SELECT d.told FROM draft d JOIN run r ON r.id = d.run
            WHERE r.record ->> '$.run.bug' = ?1";
        let told = repo.read::<Value>(sql, [bug])?;
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["held"], u8::from(held));
        assert_eq!(told[0]["routed"], ERGO);
        assert_eq!(told[0]["plain"], KIMI);
        assert_eq!(told[0]["actual"], expected);
        clear_ready(&repo, id)?;
        saw_held |= held;
        saw_routed |= !held;
        if saw_held && saw_routed {
            break;
        }
    }
    assert!(saw_routed && saw_held, "did not observe both holdout arms");
    Ok(())
}

fn timestamp_collision_sql() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let at = 1_700_000_000_000_u64;
    put_run(
        &repo,
        1,
        Some(101),
        Some(Outcome::Landed),
        at - 10,
        json!([
            repair_stage(ERGO, "proposed", 1000, at, 1),
            verify_stage("checks_failed", None, at + 1000),
            repair_stage(ERGO, "proposed", 1000, at + 3000, 1),
            review_stage("approved", None, at + 5000),
        ]),
    )?;
    put_run(
        &repo,
        2,
        Some(102),
        Some(Outcome::Rejected),
        at - 10,
        json!([
            repair_stage(KIMI, "proposed", 2000, at, 1),
            review_stage("rejected", Some("incomplete"), at + 2000),
        ]),
    )?;
    for (run, at_ms, bug, held) in [
        (1_u64, at, 101_u64, 0_u8),
        (1, at + 3000, 101, 0),
        (2, at, 102, 1),
    ] {
        let told = json!({
            "round": 0, "load": 0, "width": 1, "held": held,
            "routed": ERGO, "plain": KIMI, "actual": ERGO,
            "members": [{"run": run, "bug": bug}], "end": "proposed",
        });
        repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (?1, ?2, ?3)",
            (run, at_ms, told.to_string()),
        )?;
    }
    check_bounded_review_sql(&repo, at)
}

fn check_bounded_review_sql(repo: &Repo, at: u64) -> Result<()> {
    assert!(at > 0);
    let approved = "EXISTS (
            SELECT 1 FROM stage r
            WHERE r.run = s.run AND r.nr > s.nr
                AND r.record ->> '$.action' = 'review'
                AND r.record ->> '$.result' = 'approved'
                AND NOT EXISTS (
                    SELECT 1 FROM stage n
                    WHERE n.run = s.run AND n.nr > s.nr AND n.nr < r.nr
                        AND n.record ->> '$.action' = 'repair'
                )
        )";
    let from = "FROM draft d
        JOIN json_each(d.told, '$.members') m
        JOIN stage s ON s.run = CAST(m.value ->> '$.run' AS INTEGER)
            AND CAST(s.record ->> '$.started_ms' AS INTEGER) = d.at_ms
            AND s.record ->> '$.action' = 'repair'";
    let each_sql =
        format!("SELECT json_array(d.run, d.at_ms, {approved}) {from} ORDER BY d.run, d.at_ms");
    let each = repo.read::<(u64, u64, u8)>(&each_sql, [])?;
    assert_eq!(each, vec![(1, at, 0), (1, at + 3000, 1), (2, at, 0)]);
    let grp_sql = format!(
        "SELECT json_array(
            CAST(d.told ->> '$.held' AS INTEGER),
            CAST(round(100 * avg({approved})) AS INTEGER)
        ) {from}
        GROUP BY CAST(d.told ->> '$.held' AS INTEGER)
        ORDER BY CAST(d.told ->> '$.held' AS INTEGER)"
    );
    let rows = repo.read::<(u8, u64)>(&grp_sql, [])?;
    assert_eq!(rows, vec![(0, 50), (1, 0)]);
    Ok(())
}
