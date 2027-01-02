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
    same_bug_isolation_and_draft()?;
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
    assert!(started_ms > 0);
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
    put_run(
        repo,
        5,
        Some(14),
        None,
        t,
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
        ]),
    )?;
    let (lam, econ) = arms_set(repo)?;
    assert!((lam - base_lam).abs() < TOL);
    assert!(has_model(&econ, KIMI), "waiting approval missing");
    let wait_gain = econ.gain(KIMI, 0, None, None);
    assert!(wait_gain > econ.gain(GLM, 0, None, None));
    for inconclusive in ["pending", "error", "interrupted"] {
        put_run(
            repo,
            5,
            Some(14),
            None,
            t,
            json!([
                repair_stage(KIMI, "proposed", 10, t + 1, 1),
                review_stage("approved", None, t + 2),
                verify_stage(inconclusive, None, t + 3),
            ]),
        )?;
        let (_, econ) = arms_set(repo)?;
        assert!(has_model(&econ, KIMI), "lost approval on {inconclusive}");
    }
    put_run(
        repo,
        5,
        Some(14),
        None,
        t,
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_stage("error", None, t + 3),
            verify_stage("passed", None, t + 4),
        ]),
    )?;
    assert!(has_model(&arms_set(repo)?.1, KIMI));
    for invalidated in [
        json!([
            repair_stage(KIMI, "proposed", 10, t + 1, 1),
            review_stage("approved", None, t + 2),
            verify_stage("checks_failed", None, t + 3),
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

fn ready_invalidation() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let now = symbiote_engine::now_ms()?;
    let t = now - 60_000;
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
    let commit = "1111111111111111111111111111111111111111";
    repo.write(
        "UPDATE run SET record = json_set(record, '$.run.proposal',
            json_object('title', 'fix', 'branch', 'b', 'commit', ?2)) WHERE id = ?1",
        (2, commit),
    )?;
    let (lam_ready, econ_ready) = arms_set(&repo)?;
    assert!(lam_ready < lam_before, "ready spend omitted from lambda");
    assert!(has_model(&econ_ready, KIMI), "clean ready lost approval");
    repo.write(
        "INSERT INTO gate_failure (run, head, parent, jobs) VALUES (2, ?1, ?2, '{}')",
        (commit, &base.head),
    )?;
    assert!(
        !has_model(&arms_set(&repo)?.1, KIMI),
        "failed gate kept approval"
    );
    repo.write("DELETE FROM gate_failure WHERE run = 2", [])?;
    let mut reproof = standings::stage("prove", "did_not_fail", &[(QWEN, None, 1)]);
    reproof["started_ms"] = json!(t + 9000);
    reproof["duration_ms"] = json!(1000);
    repo.write(
        "INSERT INTO attempt (run, nr, record) VALUES (2, 0, ?1)",
        [reproof.to_string()],
    )?;
    assert!(
        !has_model(&arms_set(&repo)?.1, KIMI),
        "failed reproof kept approval"
    );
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
    leave_draft_error(&repo, held_map(&ids))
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
            review_stage("approved", None, at + 2000),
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
    for (run, bug, held) in [(1_u64, 101_u64, 0_u8), (2, 102, 1)] {
        let told = json!({
            "round": 0, "load": 0, "width": 1, "held": held,
            "routed": ERGO, "plain": KIMI, "actual": ERGO,
            "members": [{"run": run, "bug": bug}], "end": "proposed",
        });
        repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (?1, ?2, ?3)",
            (run, at, told.to_string()),
        )?;
    }
    let sql = "SELECT json_array(
            CAST(d.told ->> '$.held' AS INTEGER),
            CAST(round(100 * avg(r.record ->> '$.result' = 'approved')) AS INTEGER)
        )
        FROM draft d
        JOIN json_each(d.told, '$.members') m
        JOIN stage s ON s.run = CAST(m.value ->> '$.run' AS INTEGER)
            AND CAST(s.record ->> '$.started_ms' AS INTEGER) = d.at_ms
            AND s.record ->> '$.action' = 'repair'
        JOIN stage r ON r.run = s.run AND r.nr > s.nr AND r.record ->> '$.action' = 'review'
        GROUP BY CAST(d.told ->> '$.held' AS INTEGER)
        ORDER BY CAST(d.told ->> '$.held' AS INTEGER)";
    let rows = repo.read::<(u8, u64)>(sql, [])?;
    assert_eq!(rows, vec![(0, 100), (1, 0)]);
    Ok(())
}
