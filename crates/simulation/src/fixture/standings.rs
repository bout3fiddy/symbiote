use super::*;
use symbiote_core::dispatch::SPARES_MAX;
use symbiote_core::knobs::{Effort, LEVELS};
use symbiote_core::line::Kind;
use symbiote_core::standing::Standings;
use symbiote_core::{Feedback, Severity};
use symbiote_providers::catalog::{
    DEEPSEEK, ERGO, GLM, GLM_FLASH, INKLING, KIMI, MIMO, MODELS, QWEN,
};
use symbiote_providers::model::Finish;

type Call<'a> = (&'a str, Option<&'a str>, u64);
type Row<'a> = (&'a str, &'a str, [u64; 2], [u64; 2], u32, u64);

const DAY_MS: u64 = 86_400_000;
const TOLD: &str = "carried over";
const OUTDATED: u64 = 11;
const FALSE_ALARM: u64 = 13;
const REFUTED: u64 = 15;
const CUT_OFF: u64 = 16;
const RED: u64 = 17;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    for (id, days, model) in [
        (1, 35, DEEPSEEK),
        (2, 35, DEEPSEEK),
        (3, 35, DEEPSEEK),
        (4, 0, KIMI),
    ] {
        let review = stage("review", "approved", &[(model, Some("approved"), 1)]);
        record(&repo, id, days, Outcome::Landed, json!([review]))?;
    }
    finished(&repo)?;
    unlanded(&repo)?;
    drafts()?;
    resumed_cost()?;
    vetoed()?;
    review_prices()?;
    replaced_proof()?;
    above()?;
    declined()?;
    last_word()?;
    handed_in()?;
    three_times()?;
    for (first, bug) in [(20, 1001), (21, 1003)] {
        finished_by_another(first, bug).with_context(|| format!("bug {bug}"))?;
    }
    rescue(1001, Severity::High, KIMI)?;
    rescue(1009, Severity::High, GLM)?;
    rescue(1001, Severity::Medium, GLM)?;
    rescue_score()?;
    derived_offset()?;
    finisher_by_round()?;
    remembered()?;
    finished_last()?;
    scarce_price()?;
    stalled_worth()?;
    stalled_repair_turns()?;
    stalled_turn_cap()?;
    let report = repo.report(50)?;
    check_quarters(&report["standings"], &TALLIES)?;
    let stood_in = &report["stages"]["review"]["models"][ERGO];
    let name = format!("instead_of_{MIMO}");
    assert_eq!(stood_in[name], 3, "hid a takeover: {stood_in}");
    check_seats(&repo)
}

pub(super) fn stage(action: &str, result: &str, calls: &[Call<'_>]) -> Value {
    assert_eq!(calls.is_empty(), action == "verify");
    let calls: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(at, (model, reason, usd))| {
            let told = *reason == Some(TOLD);
            let before = at.checked_sub(1).map(|at| calls[at]);
            let silent = before.filter(|call| call.1 == Some("invalid_vote"));
            json!({
                "model": model,
                "instead_of": silent.map(|call| call.0),
                "reason": if told { Some("approved") } else { *reason },
                "input_tokens": (!told).then_some(1000),
                "output_tokens": (!told).then_some(100),
                "estimated_nano_usd": (!told).then_some(usd * 1_000_000),
                "checks": [], "replays": [], "guards": {},
            })
        })
        .collect();
    json!({
        "action": action, "result": result, "started_ms": 1, "duration_ms": 1,
        "meter": {
            "model": calls.first().map(|call| &call["model"]),
            "reason": calls.first().map(|call| &call["reason"]),
            "checks": [], "replays": [], "guards": {}, "calls": calls,
        },
    })
}

pub(super) fn record(
    repo: &Repo,
    id: u64,
    days: u64,
    outcome: impl Into<Option<Outcome>>,
    stages: Value,
) -> Result<()> {
    let outcome = outcome.into();
    let base = repo.base()?;
    let finished_ms = symbiote_engine::now_ms()? - days * DAY_MS;
    let mut run = durability::interrupted(&base, id, ERGO, "expected_json");
    run["outcome"] = json!(outcome);
    run["started_ms"] = (finished_ms - 1000).into();
    run["finished_ms"] = json!(outcome.map(|_| finished_ms));
    run["run"]["target"] = sample(Runtime::Bun).path.into();
    run["changed"] = json!([]);
    let is_whole = !stages[1].is_null();
    if outcome == Some(Outcome::Landed) && !is_whole {
        run["feedback"] = json!(Feedback::Regressed);
    }
    if !stages.is_null() {
        run["stages"] = stages;
    }
    if id == FALSE_ALARM {
        run["feedback"] = json!(Feedback::FalsePositive);
    }
    run["run"]["bug"] = match id {
        5 | CUT_OFF => json!(1),
        FALSE_ALARM | 14 => json!(2),
        REFUTED => json!(3),
        _ => Value::Null,
    };
    if id == REFUTED {
        run["lens"] = json!(symbiote_core::Lens::Guards);
    }
    if id == RED {
        run["fingerprint"] = json!("red");
        run["delivery"] = json!({"repository":"own/fix","merged":null,
            "gate":"failed","outcome":"rejected"});
    }
    if id == OUTDATED {
        run["harness_epoch"] = json!(symbiote_core::HARNESS_EPOCH - 1);
    }
    run["prior_attempts"] = match outcome {
        Some(Outcome::Rejected) => json!([stage("review", "error", &[(QWEN, None, 13)])]),
        Some(Outcome::Landed) if is_whole => {
            let earlier = [(KIMI, Some("approved"), 2)];
            let more = stage("hunt", "found", &[(DEEPSEEK, None, 5)]);
            let draft = stage("repair", "proposed", &[(GLM, None, 1)]);
            json!([
                more,
                draft,
                stage("verify", "checks_failed", &[]),
                stage("review", "approved", &earlier),
            ])
        }
        _ => json!([]),
    };
    keep(repo, &run)
}

fn finished(repo: &Repo) -> Result<()> {
    let approved = Some("approved");
    let silent = (ERGO, Some("no_answer"), 3);
    let mut hunt = stage("hunt", "supported", &[silent, (DEEPSEEK, None, 100)]);
    hunt["meter"]["model"] = DEEPSEEK.into();
    let [draft, refusal] = [
        stage("repair", "proposed", &[(GLM, None, 20)]),
        stage(
            "review",
            "rejected",
            &[
                (QWEN, Some("rejected"), 1),
                (MIMO, Some("invalid_vote"), 1),
                (ERGO, Some("rejected"), 1),
            ],
        ),
    ];
    let mut landed = vec![
        hunt.clone(),
        stage(
            "judge",
            "approved",
            &[(ERGO, Some("discarded"), 30), (GLM, approved, 10)],
        ),
        draft.clone(),
        refusal.clone(),
        stage(
            "repair",
            "proposed",
            &[
                (ERGO, None, 40),
                (INKLING, Some("no_answer"), 4),
                (KIMI, Some("discarded"), 7),
            ],
        ),
    ];
    let votes = [
        (GLM, approved, 3),
        (QWEN, approved, 2),
        (MIMO, None, 2),
        (MIMO, Some(TOLD), 0),
    ];
    landed.push(stage("review", "approved", &votes));
    record(repo, 5, 0, Outcome::Landed, json!(landed))?;
    let mut cut = [
        hunt,
        stage("judge", "approved", &[(GLM, approved, 10)]),
        stage("repair", "proposed", &[(KIMI, None, 50)]),
        stage("review", "error", &[(QWEN, Some("rejected"), 1)]),
    ];
    cut[3]["meter"]["reason"] = "incomplete_inference".into();
    record(repo, 6, 0, Outcome::Interrupted, json!(cut))?;
    let unwanted = json!(cut[..2]);
    record(repo, FALSE_ALARM, 0, Outcome::Landed, unwanted.clone())?;
    record(repo, 14, 0, Outcome::Declined, unwanted)?;
    for id in 7..=8 {
        record(repo, id, 0, Outcome::Interrupted, Value::Null)?;
    }
    for id in [9, OUTDATED] {
        record(repo, id, 0, Outcome::Rejected, json!([draft, refusal]))?;
    }
    Ok(())
}

fn unlanded(repo: &Repo) -> Result<()> {
    let approved = Some("approved");
    let split = [
        (KIMI, approved, 1),
        (INKLING, Some("rejected"), 1),
        (QWEN, Some("rejected"), 1),
    ];
    let refuted = json!([
        stage("hunt", "found", &[(MIMO, None, 6)]),
        stage("judge", "rejected", &split),
    ]);
    record(repo, REFUTED, 0, Outcome::Refuted, refuted)?;
    let proven_later = json!([
        stage("hunt", "found", &[(KIMI, None, 6)]),
        stage("judge", "approved", &[(INKLING, approved, 1)]),
    ]);
    record(repo, CUT_OFF, 0, Outcome::Interrupted, proven_later)?;
    let red = json!([
        stage("repair", "no_valid_edit", &[(QWEN, None, 1)]),
        stage("repair", "proposed", &[(MIMO, None, 1)]),
        stage("verify", "checks_failed", &[]),
        stage("repair", "proposed", &[(DEEPSEEK, None, 1)]),
        stage("verify", "passed", &[]),
        stage("review", "approved", &[(INKLING, approved, 1)]),
    ]);
    record(repo, RED, 0, Outcome::Rejected, red)?;
    let running = stage("hunt", "pending", &[(KIMI, None, 9)]);
    record(repo, 12, 0, None, json!([running]))
}

fn drafts() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let (approved, rejected) = (Some("approved"), Some("rejected"));
    let split = [
        (KIMI, approved, 1),
        (INKLING, rejected, 1),
        (QWEN, rejected, 1),
    ];
    let stages = json!([
        stage("repair", "interrupted", &[(KIMI, None, 1)]),
        stage("repair", "proposed", &[(QWEN, None, 1)]),
        stage("repair", "proposed", &[(MIMO, None, 1)]),
        stage("verify", "checks_failed", &[]),
        stage("repair", "proposed", &[(DEEPSEEK, None, 1)]),
        stage("verify", "passed", &[]),
        stage("review", "rejected", &split),
        stage("repair", "proposed", &[(ERGO, None, 1)]),
        stage("verify", "checks_failed", &[]),
        stage("repair", "proposed", &[(ERGO, None, 1)]),
        stage("verify", "passed", &[]),
        stage(
            "review",
            "approved",
            &[(KIMI, approved, 1), (MIMO, approved, 1)]
        ),
    ]);
    record(&repo, 1, 0, Outcome::Landed, stages)?;
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let [red, passed] = ["checks_failed", "passed"].map(|end| stage("verify", end, &[]));
    let refused = stage("review", "rejected", &split);
    let first = stage(
        "repair",
        "proposed",
        &[(ERGO, None, 1), (INKLING, Some("no_answer"), 1)],
    );
    let refusals = json!([
        first,
        red,
        draft(ERGO),
        passed,
        refused,
        draft(ERGO),
        red,
        draft(QWEN),
        passed,
        refused
    ]);
    record(&repo, 2, 0, Outcome::Regression, refusals)?;
    let cut_off = stage("repair", "error", &[(ERGO, None, 1)]);
    let broken_off = json!([draft(ERGO), red, cut_off]);
    record(&repo, 3, 0, Outcome::Interrupted, broken_off)?;
    let each = [
        ("hunt", DEEPSEEK, [0, 0], [0, 0], 0, 5),
        ("repair", KIMI, [0, 0], [0, 0], 0, 1),
        ("repair", QWEN, [0, 4], [0, 0], 4, 2),
        ("repair", MIMO, [0, 4], [0, 0], 0, 1),
        ("repair", DEEPSEEK, [0, 4], [0, 0], 0, 1),
        ("repair", INKLING, [0, 0], [0, 0], 4, 1),
        ("repair", ERGO, [0, 20], [4, 4], 4, 7),
        ("repair", GLM, [0, 4], [0, 0], 0, 1),
        ("review", KIMI, [0, 3], [8, 8], 0, 6),
        ("review", INKLING, [3, 3], [0, 0], 0, 3),
        ("review", QWEN, [0, 0], [0, 0], 0, 3),
        ("review", MIMO, [0, 0], [4, 4], 0, 1),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
}

fn resumed_cost() -> Result<()> {
    use symbiote_core::economy::price;
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let mut stages = [
        stage("repair", "proposed", &[(KIMI, None, 2)]),
        stage("review", "rejected", &[(GLM, Some("rejected"), 3)]),
        stage(
            "repair",
            "proposed",
            &[(GLM, Some("no_answer"), 5), (ERGO, None, 7)],
        ),
        stage("review", "approved", &[(QWEN, Some("approved"), 11)]),
    ];
    for (at, step) in stages.iter_mut().enumerate() {
        step["started_ms"] = json!((at + 1) * 600_000);
        step["duration_ms"] = json!(0);
    }
    stages[2]["meter"]["model"] = json!(ERGO);
    record(&repo, 1, 0, Outcome::Landed, json!(stages))?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    for (at, result, cost) in [(0, "interrupted", 500), (1, "error", 17)] {
        let mut lost = stage("repair", result, &[(MIMO, None, cost)]);
        lost["meter"]["calls"][0]["request"] = json!(at + 1);
        if at == 1 {
            lost["meter"]["calls"][0]["reported_usd"] = json!(0.017);
        }
        lost["started_ms"] = json!(1 + at * 1_300_000);
        lost["duration_ms"] = json!(60_000);
        let sql = "INSERT INTO attempt VALUES (1, ?1, ?2)";
        assert_eq!(repo.write(sql, (at, lost.to_string()))?, 1);
    }
    settle_interrupted(&repo)?;
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let books = plan.economy.books;
    let total = price(0.058, 2.0);
    assert!((books.lambda * total - 2.0).abs() < 1e-9);
    assert!(books.value(0).abs() < 1e-9);
    assert!((books.value(1) - 2.0 * price(0.018, 1.0) / total).abs() < 1e-9);
    let mut rows = plan.standings.rows();
    let lost = rows.find(|(job, model, ..)| (*job, *model) == (Action::Repair, MIMO));
    let lost = lost.context("missing failed repair")?.2;
    assert_eq!(lost.tries, [0.0; 2]);
    assert!(lost.open > 0.0);
    let draft = stage("repair", "proposed", &[(KIMI, None, 2)]);
    let stopped = json!([
        draft,
        stage("verify", "checks_failed", &[]),
        draft,
        stage("review", "rejected", &[(GLM, Some("rejected"), 3)]),
        stage("repair", "proposed", &[(ERGO, None, 11)]),
        stage("repair", "interrupted", &[(MIMO, None, 13)]),
    ]);
    record(&repo, 2, 0, Outcome::Interrupted, stopped)?;
    let tie = "UPDATE run SET record = json_set(record, '$.finished_ms',
        (SELECT record ->> '$.finished_ms' FROM run WHERE id = 1)) WHERE id = 2";
    assert_eq!(repo.write(tie, [])?, 1);
    let books = repo.plan(repo.discover(None)?, Runtime::Bun)?.economy.books;
    let spent = total + price(0.031, 6.0 / 60_000.0);
    let first = (price(0.018, 1.0) + price(0.007, 4.0 / 60_000.0)) / 2.0;
    assert!((books.lambda * spent - 2.0).abs() < 1e-9);
    assert!((books.value(1) + books.lambda * price(0.040, 1.0) - 2.0).abs() < 1e-9);
    assert!((books.value(0) + books.lambda * first - books.value(1)).abs() < 1e-9);
    Ok(())
}

fn settle_interrupted(repo: &Repo) -> Result<()> {
    use symbiote_core::request::Charge;
    let before = repo.inspect(1, false)?;
    let attempts = &before["prior_attempts"];
    let first = &attempts[0]["meter"]["calls"][0];
    assert_eq!(attempts[0]["result"], "interrupted");
    assert_eq!(first["estimated_nano_usd"], 500_000_000);
    let books = repo.plan(repo.discover(None)?, Runtime::Bun)?.economy.books;
    let total = symbiote_core::economy::price(0.545, 2.0);
    assert!((books.lambda * total - 2.0).abs() < 1e-9);
    let bills = [1, 2].map(|id| {
        let attempt = 1 + (id - 1) * 1_300_000;
        symbiote_engine::Bill {
            id,
            run: 1,
            attempt,
            at_ms: attempt,
            ended_ms: attempt + 60_000,
            model: MIMO.into(),
            charge: Charge::Answered(13_000_000),
        }
    });
    for _ in 0..2 {
        assert_eq!(repo.enter(1, &bills)?, [1, 2]);
        let after = repo.inspect(1, false)?;
        let settled = &after["prior_attempts"];
        let calls = &settled[0]["meter"]["calls"];
        assert_eq!(calls.as_array().map(Vec::len), Some(1));
        assert_eq!(calls[0]["estimated_nano_usd"], 13_000_000);
        assert_eq!(settled[1], attempts[1]);
    }
    Ok(())
}

fn review_prices() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let (yes, no) = (Some("approved"), Some("rejected"));
    let split = [(MIMO, no, 1), (QWEN, yes, 1), (ERGO, no, 1)];
    let agreed = [
        (GLM, Some("invalid_vote"), 1),
        (KIMI, yes, 1),
        (INKLING, yes, 1),
    ];
    let stages = json!([
        stage("review", "rejected", &split),
        stage("review", "approved", &agreed),
    ]);
    record(&repo, 1, 0, Outcome::Landed, stages)?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let mut votes = repo.plan(repo.discover(None)?, Runtime::Bun)?.standings;
    let mut worth = |price| {
        votes.priced(price, Severity::default());
        [MIMO, QWEN, ERGO, KIMI, GLM].map(|model| {
            let mut rows = votes.rows();
            let own = rows.find(|(job, by, ..)| *job == Action::Review && *by == model);
            let (_, _, tally, score) = own.expect("a review");
            assert_eq!(tally.tries == [0.0; 2], model == ERGO);
            assert_eq!(tally.tries[0] > 0.0, [MIMO, QWEN].contains(&model));
            score
        })
    };
    let (low, high) = (worth(1.0), worth(2.0));
    let price = |at: usize| low[at] - high[at];
    for at in 0..3 {
        assert!((price(at) - price(3)).abs() < 1e-9);
    }
    assert!(price(4) > price(3));
    Ok(())
}

fn replaced_proof() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let no = Some("rejected");
    let refused = stage("judge", "invalid_probe", &[(ERGO, no, 1), (GLM, no, 1)]);
    let fresh = stage("hunt", "found", &[(MIMO, None, 1)]);
    let mut proof = stage("verify", "reproduced", &[]);
    proof["action"] = json!("prove");
    let approved = stage("judge", "approved", &[(KIMI, Some("approved"), 1)]);
    let stages = json!([proof, refused, fresh, proof, approved]);
    record(&repo, 5, 0, Outcome::Landed, stages)?;
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    for model in [ERGO, GLM, KIMI] {
        let mut rows = plan.standings.rows();
        let own = rows.find(|(job, by, ..)| *job == Action::Judge && *by == model);
        let tally = own.context("missing judge")?.2;
        assert_eq!(tally.tries, tally.right);
        assert_eq!(tally.open > 0.0, model != KIMI);
        assert_eq!(tally.right[1] > 0.0, model == KIMI);
    }
    Ok(())
}

fn vetoed() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let (approved, rejected) = (Some("approved"), Some("rejected"));
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let split = [(GLM, rejected, 0), (GLM, rejected, 1), (QWEN, approved, 1)];
    let veto = stage("review", "rejected", &split);
    let paid = [(GLM, None, 1), (GLM, approved, 2), (QWEN, None, 3)];
    let mut paused = stage("review", "error", &paid);
    paused["meter"]["reason"] = json!("provider_budget_paused");
    let told = Some(TOLD);
    let votes = [
        (GLM, told, 0),
        (GLM, told, 0),
        (QWEN, None, 4),
        (QWEN, told, 0),
    ];
    let mut resumed = stage("review", "approved", &votes);
    let calls = &mut resumed["meter"]["calls"];
    calls[0]["reason"] = Value::Null;
    for at in [0, 1, 3] {
        calls[at]["started_ms"] = json!(2);
        calls[at]["duration_ms"] = json!(0);
    }
    let alone = stage("review", "rejected", &[(GLM, rejected, 1)]);
    let stages = json!([
        draft(MIMO),
        veto,
        draft(INKLING),
        alone,
        draft(KIMI),
        paused,
        resumed
    ]);
    record(&repo, 1, 0, Outcome::Landed, stages)?;
    let each = [
        ("hunt", DEEPSEEK, [0, 0], [0, 0], 0, 5),
        ("repair", GLM, [0, 4], [0, 0], 0, 1),
        ("repair", MIMO, [0, 0], [0, 0], 4, 1),
        ("repair", INKLING, [0, 4], [0, 0], 0, 1),
        ("repair", KIMI, [0, 0], [4, 4], 0, 1),
        ("review", GLM, [0, 0], [4, 4], 8, 5),
        ("review", KIMI, [0, 0], [4, 4], 0, 2),
        ("review", QWEN, [0, 0], [4, 4], 4, 8),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
        .context("credit for a refusal nobody confirmed")?;
    let pair = |model, cost| [(model, None, 1), (model, None, cost), (model, rejected, 1)];
    let both = [pair(QWEN, 1), pair(KIMI, 1)].concat();
    let mut reviews = [&pair(GLM, 2)[..], &both].map(|calls| stage("review", "rejected", calls));
    let turns = ["review_open", "review_changes", "review_changes rejected"];
    for review in &mut reviews {
        let calls = review["meter"]["calls"]
            .as_array_mut()
            .context("no calls")?;
        for (nr, call) in calls.iter_mut().enumerate() {
            call["started_ms"] = json!(1 + usize::from(nr % turns.len() == 2));
            call["duration_ms"] = json!(1);
            call["summary"] = json!(turns[nr % turns.len()]);
        }
    }
    for (id, count, first) in [(31, 1, 1), (32, 15, 0)] {
        let stages: Vec<_> = reviews.iter().cycle().take(count * 2).collect();
        record(&repo, id, 0, Outcome::Rejected, json!(stages))?;
        let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
        assert_eq!(plan.standings.review_first([GLM, QWEN]), Some(first));
    }
    Ok(())
}

fn above() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let steps = [
        (21, "read", GLM, 1),
        (22, "derive", KIMI, 2),
        (23, "find", QWEN, 3),
        (24, "find", INKLING, 4),
        (25, "find", QWEN, 4),
        (26, "find", QWEN, 4),
        (27, "read", MIMO, 11),
        (28, "derive", ERGO, 12),
        (29, "find", DEEPSEEK, 13),
    ];
    let bugs = [(30, 18), (31, 9), (32, 10), (33, 18), (34, 21), (35, 24)];
    for (id, bug) in bugs.into_iter().chain([(FALSE_ALARM, 15)]) {
        let stages = json!([stage("hunt", "found", &[(ERGO, None, 1)])]);
        let end = [Outcome::Landed, Outcome::Stale][usize::from(id == 30)];
        record(&repo, id, 0, end, stages)?;
        placed(&repo, id, "bug", bug)?;
    }
    placed(&repo, 30, "row", 17)?;
    let rows = [
        (1, "project", None, 0, "written"),
        (2, "behaviour", Some(1), 21, "written"),
        (3, "invariant", Some(2), 22, "interrupted"),
        (4, "invariant", Some(2), 22, "stale"),
        (5, "files", Some(3), 23, "no_finding"),
        (6, "files", Some(4), 24, "refuted"),
        (7, "files", Some(4), 25, "no_finding"),
        (8, "files", Some(4), 26, "written"),
        (9, "bug", Some(8), 0, "landed"),
        (10, "bug", Some(8), 0, "landed"),
        (11, "project", None, 0, "written"),
        (12, "behaviour", Some(11), 27, "written"),
        (13, "invariant", Some(12), 28, "interrupted"),
        (14, "files", Some(13), 29, "written"),
        (15, "bug", Some(14), 0, "landed"),
        (16, "behaviour", Some(10), 29, "written"),
        (17, "files", Some(13), 29, "found"),
        (18, "bug", None, 0, "landed"),
        (19, "invariant", Some(2), 28, "disputed"),
        (20, "files", Some(19), 29, "written"),
        (21, "bug", Some(20), 0, "landed"),
        (22, "invariant", Some(2), 22, "declined"),
        (23, "files", Some(22), 26, "written"),
        (24, "bug", Some(23), 0, "landed"),
    ];
    laid_out(&repo, &steps, &rows)?;
    refused(&repo, 4)?;
    refused(&repo, 22)?;
    let each = [
        ("read", GLM, [0, 0], [4, 4], 0, 1),
        ("read", MIMO, [0, 0], [0, 0], 1, 1),
        ("derive", KIMI, [0, 5], [0, 0], 1, 1),
        ("derive", ERGO, [0, 0], [0, 0], 2, 1),
        ("find", QWEN, [0, 0], [8, 8], 2, 3),
        ("find", INKLING, [0, 0], [0, 0], 1, 1),
        ("find", DEEPSEEK, [0, 0], [4, 4], 2, 1),
        ("hunt", ERGO, [0, 4], [24, 24], 0, 7),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
}

fn declined() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let steps = [
        (21, "read", INKLING, 1),
        (22, "derive", MIMO, 2),
        (23, "find", KIMI, 3),
        (24, "read", QWEN, 1),
        (25, "derive", QWEN, 5),
        (26, "read", KIMI, 7),
        (27, "derive", INKLING, 9),
        (28, "derive", DEEPSEEK, 9),
        (29, "find", ERGO, 12),
        (30, "derive", GLM, 9),
        (31, "find", KIMI, 16),
        (32, "find", GLM, 21),
        (33, "find", KIMI, 23),
        (34, "find", KIMI, 15),
        (35, "find", MIMO, 22),
        (36, "find", GLM_FLASH, 17),
    ];
    let rows = [
        (1, "project", None, 0, "written"),
        (2, "behaviour", Some(1), 21, "written"),
        (3, "invariant", Some(2), 22, "declined"),
        (4, "files", Some(3), 23, "declined"),
        (5, "behaviour", Some(1), 24, "written"),
        (6, "invariant", Some(5), 25, "declined"),
        (7, "project", None, 0, "written"),
        (8, "behaviour", Some(7), 26, "declined"),
        (9, "project", None, 0, "written"),
        (10, "invariant", Some(9), 27, "stale"),
        (11, "files", Some(10), 0, "declined"),
        (12, "invariant", Some(9), 28, "declined"),
        (13, "files", Some(12), 29, "declined"),
        (14, "invariant", Some(9), 27, "stale"),
        (15, "invariant", Some(9), 30, "disputed"),
        (16, "invariant", Some(9), 30, "written"),
        (17, "invariant", Some(9), 30, "written"),
        (18, "invariant", Some(9), 30, "written"),
        (19, "invariant", Some(9), 30, "stale"),
        (20, "invariant", Some(9), 30, "disputed"),
        (21, "invariant", Some(9), 30, "written"),
        (22, "invariant", Some(9), 30, "written"),
        (23, "invariant", Some(9), 30, "written"),
        (24, "invariant", Some(9), 30, "waiting"),
    ];
    laid_out(&repo, &steps, &rows)?;
    for row in [3, 12, 14, 19, 20] {
        refused(&repo, row)?;
    }
    let formula = "UPDATE line SET body = json_set(body, '$.formula', 'Rule') WHERE parent = ?1";
    assert_eq!(repo.write(formula, [9])?, 13);
    read_against(&repo)?;
    let each = [
        ("read", INKLING, [0, 0], [0, 0], 1, 1),
        ("read", QWEN, [0, 0], [0, 0], 1, 1),
        ("read", KIMI, [0, 1], [0, 0], 0, 1),
        ("derive", MIMO, [0, 4], [0, 0], 0, 1),
        ("derive", QWEN, [0, 1], [0, 0], 0, 1),
        ("derive", INKLING, [0, 1], [0, 0], 1, 1),
        ("derive", DEEPSEEK, [0, 4], [0, 0], 0, 1),
        ("derive", GLM, [0, 1], [2, 2], 7, 1),
        ("find", KIMI, [0, 0], [0, 0], 1, 4),
        ("find", ERGO, [0, 0], [0, 0], 5, 2),
        ("find", GLM, [0, 0], [0, 0], 0, 1),
        ("find", GLM_FLASH, [0, 0], [0, 0], 0, 1),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
}

fn last_word() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let steps = [
        (21, "read", GLM, 1),
        (22, "derive", KIMI, 2),
        (23, "find", QWEN, 3),
        (24, "derive", ERGO, 2),
        (25, "find", INKLING, 6),
        (26, "derive", DEEPSEEK, 2),
        (27, "find", MIMO, 9),
    ];
    let rows = [
        (1, "project", None, 0, "written"),
        (2, "behaviour", Some(1), 21, "written"),
        (3, "invariant", Some(2), 22, "declined"),
        (4, "files", Some(3), 23, "refuted"),
        (5, "bug", Some(4), 0, "refuted"),
        (6, "invariant", Some(2), 24, "declined"),
        (7, "files", Some(6), 25, "refuted"),
        (8, "bug", Some(7), 0, "refuted"),
        (9, "invariant", Some(2), 26, "stale"),
        (10, "files", Some(9), 27, "disputed"),
        (11, "bug", Some(10), 0, "disputed"),
    ];
    laid_out(&repo, &steps, &rows)?;
    for (id, bug) in [(30, 5), (31, 8), (32, 11)] {
        let stages = json!([stage("verify", "passed", &[])]);
        record(&repo, id, 0, Outcome::Disputed, stages)?;
        placed(&repo, id, "bug", bug)?;
    }
    for row in [3, 6, 9] {
        refused(&repo, row)?;
    }
    let source = "UPDATE line SET body = json_set(body, '$.is_source_wrong', json('true'))
        WHERE id = 6";
    assert_eq!(repo.write(source, [])?, 1);
    let each = [
        ("read", GLM, [0, 0], [0, 0], 1, 1),
        ("derive", KIMI, [0, 4], [0, 0], 0, 1),
        ("derive", ERGO, [0, 0], [4, 4], 0, 1),
        ("derive", DEEPSEEK, [0, 1], [0, 0], 0, 1),
        ("find", QWEN, [0, 0], [0, 0], 1, 1),
        ("find", INKLING, [0, 0], [0, 0], 1, 1),
        ("find", MIMO, [0, 0], [0, 0], 1, 1),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
}

fn read_against(repo: &Repo) -> Result<()> {
    for (id, version) in [(31, 4), (32, 4), (33, 3), (34, 4), (35, 4), (36, 4)] {
        let sql = "UPDATE run SET record = json_set(record,
            '$.knobs', json_object('find_version', ?2)) WHERE id = ?1";
        assert_eq!(repo.write(sql, (id, version))?, 1);
    }
    let along = "UPDATE line SET run = 31 WHERE id IN (18, 24)";
    assert_eq!(repo.write(along, [])?, 2);
    let left_out = "UPDATE line SET state = 'waiting', outcome = NULL WHERE id = 24";
    assert_eq!(repo.write(left_out, [])?, 1);
    let unknown = "UPDATE stage SET record = json_set(record, '$.meter.model', NULL,
        '$.meter.calls[0].model', NULL) WHERE run = 35";
    assert_eq!(repo.write(unknown, [])?, 1);
    let stood_in = "UPDATE stage SET record = json_insert(json_set(record,
        '$.meter.calls[0].model', ?1, '$.meter.calls[0].reason', 'no_answer'),
        '$.meter.calls[#]', json_extract(record, '$.meter.calls[0]')) WHERE run = 32";
    assert_eq!(repo.write(stood_in, [ERGO])?, 1);
    Ok(())
}

fn tried_out(repo: &Repo) -> Result<()> {
    let waiting = "UPDATE line SET state = 'waiting', outcome = NULL WHERE outcome = 'waiting'";
    assert_eq!(repo.write(waiting, [])?, 2);
    use Outcome::{Landed, NoFinding, Unproven};
    for (id, bug, end) in [
        (31, 4, Landed),
        (FALSE_ALARM, 8, Landed),
        (32, 11, Landed),
        (33, 5, Unproven),
        (34, 17, NoFinding),
    ] {
        let stages = json!([stage("verify", "passed", &[])]);
        record(repo, id, 0, end, stages)?;
        placed(repo, id, "bug", bug)?;
        assert_eq!(
            repo.write("UPDATE line SET run = ?1 WHERE id = ?2", (id, bug))?,
            1
        );
    }
    let moved = "UPDATE run SET record = json_set(record, '$.run.base.head', ?1) WHERE id = 34";
    assert_eq!(repo.write(moved, ["0".repeat(40)])?, 1);
    placed(repo, 27, "bug", 15)?;
    for (id, end) in [(27, "landed"), (28, "interrupted"), (29, "no_finding")] {
        let sql = "UPDATE run SET record = json_set(record, '$.outcome', ?2) WHERE id = ?1";
        assert_eq!(repo.write(sql, (id, end))?, 1);
    }
    let broken = "UPDATE stage SET record = json_set(record, '$.meter.reason', 'context_full')
        WHERE run = 28";
    assert_eq!(repo.write(broken, [])?, 1);
    let nothing = "UPDATE stage SET record = json_set(record, '$.result', 'no_finding')
        WHERE run = 29";
    assert_eq!(repo.write(nothing, [])?, 1);
    Ok(())
}

fn handed_in() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let steps = [
        (21, "derive", KIMI, 1),
        (22, "find", QWEN, 2),
        (23, "hunt", ERGO, 3),
        (24, "derive", GLM, 1),
        (25, "find", INKLING, 9),
        (26, "hunt", MIMO, 10),
        (27, "hunt", DEEPSEEK, 10),
        (28, "hunt", KIMI, 10),
        (29, "hunt", GLM_FLASH, 10),
    ];
    let rows = [
        (1, "project", None, 0, "written"),
        (2, "invariant", Some(1), 21, "written"),
        (3, "files", Some(2), 22, "written"),
        (4, "bug", Some(3), 23, "landed"),
        (5, "bug", Some(3), 23, "unproven"),
        (6, "bug", Some(3), 23, "refuted"),
        (7, "bug", Some(3), 23, "waiting"),
        (8, "bug", Some(3), 23, "landed"),
        (9, "invariant", Some(1), 24, "written"),
        (10, "files", Some(9), 25, "written"),
        (11, "bug", None, 26, "landed"),
        (12, "bug", Some(10), 26, "duplicate"),
        (13, "bug", Some(10), 26, "interrupted"),
        (14, "bug", Some(10), 26, "stale"),
        (15, "bug", None, 27, "landed"),
        (16, "bug", Some(10), 28, "waiting"),
        (17, "bug", Some(10), 26, "no_finding"),
    ];
    laid_out(&repo, &steps, &rows)?;
    tried_out(&repo)?;
    let each = [
        ("derive", KIMI, [0, 0], [4, 4], 0, 1),
        ("derive", GLM, [0, 0], [0, 0], 1, 1),
        ("find", QWEN, [0, 0], [4, 4], 0, 1),
        ("find", INKLING, [0, 0], [0, 0], 1, 1),
        ("hunt", ERGO, [0, 8], [4, 4], 5, 1),
        ("hunt", MIMO, [0, 0], [4, 4], 8, 1),
        ("hunt", DEEPSEEK, [0, 0], [4, 4], 0, 1),
        ("hunt", KIMI, [0, 0], [0, 0], 1, 1),
        ("hunt", GLM_FLASH, [0, 4], [0, 0], 0, 1),
    ];
    check_quarters(&repo.report(50)?["standings"], &each)
}

fn three_times() -> Result<()> {
    let dir = tempdir()?;
    let repo = hunt::one(dir.path())?;
    for (id, model) in (21..).zip(MODELS.repeat(8)) {
        let (vote, end) = match model {
            GLM => ("approved", Outcome::Landed),
            _ => ("rejected", Outcome::Rejected),
        };
        let draft = stage("repair", "proposed", &[(model, None, 1)]);
        let review = stage("review", vote, &[(QWEN, Some(vote), 1)]);
        let stages = json!([draft, stage("verify", "passed", &[]), review]);
        record(&repo, id, 0, end, stages)?;
    }
    let find = hunt::found("upper bound", sample(Runtime::Bun).probe);
    let (end, _) = hunt::work(&repo, &[find], "no edit")?;
    assert_eq!(end, Outcome::NoRepair);
    let bug = intent::listed(&repo, Kind::Bug)?.remove(0);
    let run = repo.inspect(bug.run.context("no run")?, false)?;
    let drafts = run["stages"].as_array().context("no stages")?.iter();
    let drafts = drafts.filter(|stage| stage["action"] == "repair");
    let writers: Vec<_> = drafts
        .map(|stage| stage["meter"]["model"].as_str())
        .collect();
    assert_eq!(writers.len(), Severity::Medium.rounds() as usize);
    assert!(
        writers.iter().all(|writer| *writer == Some(GLM)),
        "{writers:?}"
    );
    Ok(())
}

fn finished_by_another(first: u64, bug: u64) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let mut ids = first..;
    for model in MODELS.repeat(8) {
        let stood_in = stage("repair", "proposed", &[(QWEN, None, 1), (model, None, 1)]);
        let single = json!([stood_in, review("approved")]);
        let refused = json!([draft(model), review("rejected")]);
        let second = [
            ("rejected", Outcome::Rejected),
            ("approved", Outcome::Landed),
        ];
        let (vote, end) = second[usize::from(model == KIMI)];
        let both = json!([draft(QWEN), review("rejected"), draft(model), review(vote)]);
        let one = match model {
            GLM => (single, Outcome::Landed),
            _ => (refused, Outcome::Rejected),
        };
        for (stages, end) in [one, (both, end)] {
            record(&repo, ids.next().context("no number")?, 0, end, stages)?;
        }
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    pair::waiting(&repo, sample(Runtime::Bun))?;
    let id = repo.add_row(&resume::found(sample(Runtime::Bun), Some(KIMI))?.draft())?;
    let moved = "UPDATE line SET id = ?1 WHERE id = ?2";
    assert_eq!(repo.write(moved, [bug, id])?, 1);
    let (end, crew) = hunt::work(&repo, &[], "incomplete")?;
    assert_eq!(end, Outcome::Rejected);
    let drafts: Vec<_> = crew.asked.iter().filter(|c| c.step == "repair").collect();
    let writers: Vec<_> = drafts.iter().map(|call| call.model.as_str()).collect();
    let told = drafts
        .iter()
        .map(|call| call.messages.contains("take_over"));
    let told: Vec<_> = told.collect();
    if !symbiote_core::may_change_hands(Some(bug), 1) {
        assert_eq!(writers, [GLM; 3], "the old way is never tried");
        assert_eq!(told, [false; 3]);
        return Ok(());
    }
    assert_eq!(writers, [GLM, KIMI, KIMI], "the best finisher stood by");
    assert_eq!(told, [false, true, true]);
    let said = r#"\"said\":"#;
    assert!(!drafts[1].messages.contains(said), "the patch as a note");
    Ok(())
}

fn rescue(bug: u64, harm: Severity, next: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let draft = |model, cost| stage("repair", "proposed", &[(model, None, cost)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let mut judge = stage("judge", "approved", &[(QWEN, Some("approved"), 1)]);
    judge["meter"]["severity"] = json!(Severity::High);
    let mut ids = 21..;
    for model in MODELS.repeat(12) {
        let cheap = model == GLM;
        let dear = model == KIMI;
        let result = |win| {
            if win {
                Outcome::Landed
            } else {
                Outcome::Rejected
            }
        };
        let vote = |win| review(if win { "approved" } else { "rejected" });
        let first = json!([draft(model, 1), vote(cheap)]);
        let retry = draft(model, if dear { 1000 } else { 1 });
        let both = json!([judge, draft(QWEN, 1), vote(false), retry, vote(dear)]);
        for (win, stages) in [(cheap, first), (dear, both)] {
            record(
                &repo,
                ids.next().context("missing id")?,
                0,
                result(win),
                stages,
            )?;
        }
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    pair::waiting(&repo, sample(Runtime::Bun))?;
    let id = repo.add_row(&resume::found(sample(Runtime::Bun), Some(KIMI))?.draft())?;
    assert_eq!(
        repo.write("UPDATE line SET id = ?1 WHERE id = ?2", [bug, id])?,
        1
    );
    let mut crew = hunt::Crew::new(&[], "incomplete");
    crew.severity = Some(harm);
    for nr in (0..harm.rounds()).rev() {
        let mut fix = sample(Runtime::Bun).fix();
        fix["edits"][0]["after"] = json!(format!("Math.min{}", ".bind(null)".repeat(nr.into())));
        crew.fixes.push(fix);
    }
    let (end, crew) = hunt::work_as(&repo, crew)?;
    assert_eq!(end, Outcome::Rejected);
    let drafts = crew.asked.iter().filter(|call| call.step == "repair");
    let writers: Vec<_> = drafts.map(|call| call.model.as_str()).collect();
    assert_eq!(writers[0], GLM);
    assert_eq!(writers[1], next, "after refusal of {bug} at {harm:?}");
    let lead = repo.above(bug)?[0].run.context("no lead")?;
    let run = repo.inspect(lead, false)?;
    let draws = &run["knobs"]["draws"];
    if harm >= Severity::High {
        let partner = intent::listed(&repo, Kind::Bug)?[0].id;
        assert_ne!(partner, bug);
        assert_eq!(draws[0]["bugs"], json!([bug, partner]), "{draws}");
        assert_eq!(draws[0]["by_chance"], next == KIMI);
        assert_eq!(draws[0]["probability"], 0.5);
    } else {
        assert!(draws.is_null());
    }
    Ok(())
}

fn rescue_score() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let draft = stage("repair", "proposed", &[(GLM, None, 10)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 5)]);
    let mut judge = stage("judge", "approved", &[(QWEN, Some("approved"), 1)]);
    judge["meter"]["severity"] = json!(Severity::High);
    let bugs = [
        (1001, "bug", None, 0, "landed"),
        (1009, "bug", None, 0, "landed"),
    ];
    laid_out(&repo, &[], &bugs)?;
    let loss = json!([judge, draft, review("rejected"), draft, review("rejected")]);
    let win = json!([judge, draft, review("approved")]);
    for (id, bug, stages, end) in [
        (21, 1001, &loss, Outcome::Rejected),
        (22, 1009, &loss, Outcome::Rejected),
        (23, 1001, &win, Outcome::Landed),
        (24, 1001, &win, Outcome::Landed),
        (25, 1009, &win, Outcome::Landed),
    ] {
        record(&repo, id, 0, end, stages.clone())?;
        let sql = "UPDATE run SET record = json_set(record,
            '$.run.bug', ?1, '$.fingerprint', cast(id AS TEXT)) WHERE id = ?2";
        assert_eq!(repo.write(sql, [bug, id])?, 1);
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let time = "UPDATE stage SET record = json_set(record, '$.started_ms', ?1 + run * 10 + nr)";
    let today = symbiote_engine::now_ms()? / DAY_MS * DAY_MS;
    assert!(repo.write(time, [today])? > 0);
    let landed = "UPDATE run SET record = json_set(record,
        '$.started_ms', ?1, '$.finished_ms', ?1 + 1000)";
    assert_eq!(repo.write(landed, [today])?, 5);
    enroll(&repo, today)?;
    repo.feedback(25, Feedback::Regressed)?;
    let report = repo.report(5)?;
    let arms = &report["refusal_trial"];
    for group in ["control", "chance"] {
        assert_eq!(arms[group]["bugs"], 1);
        assert_eq!(arms[group]["landed"], 1);
    }
    assert_eq!(arms["control"]["kept"], 0);
    assert_eq!(arms["control"]["points"], 0);
    assert_eq!(arms["chance"]["kept"], 1);
    assert_eq!(arms["chance"]["points"], 8);
    let paid = arms["chance"]["usd"]
        .as_f64()
        .context("missing retry cost")?;
    assert!((paid - 0.047).abs() < 1e-9, "{arms}");
    assert_eq!(report["north_star"]["points"], 8);
    let days = report["daily_utc"].as_array().context("missing days")?;
    assert_eq!(days.len(), 1);
    assert_eq!(days[0]["points"], 8);
    let rate = days[0]["points_per_usd"].as_f64().context("missing rate")?;
    assert!((rate - 8.0 / 0.110).abs() < 1e-9);
    let books = repo.plan(repo.discover(None)?, Runtime::Bun)?.economy.books;
    let total = symbiote_core::economy::price(0.110, 19.0 / 60_000.0);
    assert!((books.lambda - 8.0 / total).abs() < 1e-9);
    let cost = symbiote_core::economy::price(0.015, 2.0 / 60_000.0);
    assert!((books.value(1) + books.lambda * cost).abs() < 1e-9);
    repo.feedback(23, Feedback::FalsePositive)?;
    repo.feedback(24, Feedback::FalsePositive)?;
    assert_eq!(repo.report(5)?["north_star"]["points"], 0);
    Ok(())
}

fn derived_offset() -> Result<()> {
    use std::collections::BTreeSet;
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let runs = [
        (1, 101, None, json!([draft(GLM), review("rejected")])),
        (
            2,
            101,
            Some(Outcome::Rejected),
            json!([draft("agent"), review("rejected")]),
        ),
        (
            3,
            101,
            Some(Outcome::Landed),
            json!([draft(KIMI), review("approved")]),
        ),
        (
            4,
            102,
            Some(Outcome::Landed),
            json!([draft(ERGO), review("approved")]),
        ),
    ];
    for (id, bug, end, stages) in runs {
        record(&repo, id, 0, end, stages)?;
        placed(&repo, id, "bug", bug)?;
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    assert_eq!(plan.economy.books.last_round(), 2);
    let arms: BTreeSet<_> = plan
        .economy
        .arms()
        .map(|((model, _), round, _)| (model, round))
        .collect();
    assert_eq!(arms, BTreeSet::from([(ERGO, 0), (GLM, 0), (KIMI, 2)]));
    Ok(())
}

fn finisher_by_round() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let mut ids = 21..;
    for model in MODELS.repeat(12) {
        let mut save = |prior: usize, win: bool| -> Result<()> {
            let vote = ["rejected", "approved"][usize::from(win)];
            let end = [Outcome::Rejected, Outcome::Landed][usize::from(win)];
            let mut stages = Vec::with_capacity(2 * prior + 2);
            for _ in 0..prior {
                stages.push(draft(QWEN));
                stages.push(review("rejected"));
            }
            stages.push(draft(model));
            stages.push(review(vote));
            let id = ids.next().context("missing id")?;
            record(&repo, id, 0, end, Value::Array(stages))
        };
        save(1, model == ERGO)?;
        save(3, model == KIMI)?;
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    assert_eq!(plan.economy.books.last_round(), 3);
    let repair = Step::Repair(symbiote_core::Proof {
        claim: symbiote_core::Claim::default(),
        failure: "x".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    });
    for (refusals, expected) in [(1, ERGO), (3, KIMI)] {
        let sheet = symbiote_engine::Sheet {
            writers: vec![GLM.to_owned()],
            refusals,
            kin: Some((symbiote_core::economy::Handoff::Value, vec![])),
            ..Default::default()
        };
        let asked = unanswered(&repo, &plan, (&repair, sheet, false))?;
        assert_eq!(asked[0].0, expected, "refusals {refusals}");
    }
    Ok(())
}

fn enroll(repo: &Repo, today: u64) -> Result<()> {
    let old = repo.report(5)?;
    assert_eq!(old["north_star"]["points"], 16);
    for arm in ["control", "chance"] {
        assert_eq!(
            old["refusal_trial"][arm]["bugs"], 0,
            "enrolled an old refusal"
        );
    }
    let draw = "UPDATE run SET record = json_set(record, '$.knobs.draws', json(?2)) WHERE id = ?1";
    for (run, bug, at, arm) in [
        (21, 1001, 213, true),
        (22, 1009, 223, false),
        (23, 1001, 231, false),
    ] {
        let draws = json!([{
            "started_ms":today + at, "drawn":bug, "bugs":[bug, 9000 + run],
            "by_chance":arm, "probability":0.5
        }]);
        assert_eq!(repo.write(draw, (run, draws.to_string()))?, 1);
    }
    let lower = "UPDATE stage SET record = json_set(record, '$.meter.severity', 'low')
        WHERE run IN (21,22) AND record ->> '$.action' = 'judge'";
    assert_eq!(repo.write(lower, [])?, 2);
    Ok(())
}

fn finished_last() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let mut draft = stage("repair", "proposed", &[(KIMI, None, 1000)]);
    let mut check = stage("verify", "passed", &[]);
    draft["duration_ms"] = json!(0);
    check["duration_ms"] = json!(0);
    record(&repo, 1, 0, Outcome::Landed, json!([draft, check]))?;
    record(&repo, 2, 1, Outcome::NoRepair, json!([draft]))?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let price = || {
        let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
        let mut expected = plan.standings.clone();
        expected.priced(plan.economy.books.lambda, Severity::default());
        let rows: Vec<_> = plan.standings.rows().collect();
        let wanted: Vec<_> = expected.rows().collect();
        assert!(!rows.is_empty());
        assert_eq!(rows.len(), wanted.len());
        for (got, want) in rows.iter().zip(&wanted) {
            assert!((got.3 - want.3).abs() < 1e-9, "rate diverged from lambda");
        }
        anyhow::Ok(plan.economy.books.lambda)
    };
    let latest = price()?;
    assert!(latest > 1.0, "discounted the last round to finish");
    let tie = "UPDATE run SET record = json_set(record, '$.finished_ms',
        (SELECT record ->> '$.finished_ms' FROM run WHERE id = 1)) WHERE id = 2";
    assert_eq!(repo.write(tie, [])?, 1);
    let tied = price()?;
    assert!((tied - 1.0).abs() < 1e-9, "a run number changed the price");
    Ok(())
}

fn remembered() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let fix = json!([
        stage("judge", "approved", &[(ERGO, Some("approved"), 1)]),
        stage("repair", "proposed", &[(KIMI, None, 1)]),
        stage("review", "approved", &[(QWEN, Some("approved"), 1)]),
    ]);
    record(&repo, 1, 0, Outcome::Landed, fix)?;
    let learned = |harm: &str| {
        let sql = "UPDATE stage SET record = json_set(record, '$.meter.severity', ?1)
            WHERE run = 1 AND record ->> '$.action' = 'judge'";
        assert_eq!(repo.write(sql, [harm])?, 1);
        let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
        anyhow::Ok(plan.economy.books.lambda)
    };
    let low = learned("low")?;
    let critical = learned("critical")?;
    assert!(low > 0.0);
    assert!((critical - 16.0 * low).abs() < 1e-9, "{low} to {critical}");
    let mut missed = stage("hunt", "error", &[(QWEN, None, 1)]);
    missed["meter"]["calls"][0]["reported_usd"] = json!(0.1);
    record(&repo, 2, 0, Outcome::NoFinding, json!([missed]))?;
    assert!(learned("critical")? < critical / 2.0);
    let newer = "WITH RECURSIVE newer (id) AS (
            SELECT max(id) + 1 FROM run UNION ALL SELECT id + 1 FROM newer WHERE id < ?1
        ) INSERT INTO run
        SELECT newer.id, json_set(record, '$.run.id', newer.id), NULL, 9 + newer.id
        FROM newer JOIN run ON run.id = 2";
    for (last, is_known) in [(4096, true), (4097, false)] {
        assert!(repo.write(newer, [last])? > 0);
        let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
        let mut writers = plan.economy.arms().map(|((model, _), ..)| model);
        assert_eq!(writers.any(|model| model == KIMI), is_known, "after {last}");
    }
    Ok(())
}

type Placed<'a> = (u64, &'a str, Option<u64>, u64, &'a str);

fn laid_out(repo: &Repo, steps: &[(u64, &str, &str, u64)], rows: &[Placed<'_>]) -> Result<()> {
    for (id, step, model, row) in steps {
        let result = ["written", "found"][usize::from(*step == "hunt")];
        let stages = json!([stage(step, result, &[(model, None, 1)])]);
        record(repo, *id, 0, Outcome::Written, stages)?;
        placed(repo, *id, "row", *row)?;
    }
    for (id, kind, parent, run, outcome) in rows {
        let writer = steps.iter().find(|step| step.0 == *run);
        let writer = writer.map_or("agent", |step| step.2);
        let taker = steps.iter().rfind(|step| step.3 == *id).map(|step| step.0);
        let sql = "INSERT INTO line
            (id, kind, parent, added_by, outcome, run, words, body, same, state)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'x', ?7, ?1, 'done')";
        let hunt = (*kind == "bug" && *run > 0).then_some(run);
        let body = json!({ "hunt": hunt }).to_string();
        let row = (id, kind, parent, writer, outcome, taker, body);
        assert_eq!(repo.write(sql, row)?, 1);
    }
    Ok(())
}

fn refused(repo: &Repo, row: u64) -> Result<()> {
    let sql = "UPDATE line SET body = json_set(body, '$.wrong', 'Too strong.') WHERE id = ?1";
    assert_eq!(repo.write(sql, [row])?, 1);
    Ok(())
}

fn placed(repo: &Repo, run: u64, key: &str, id: u64) -> Result<()> {
    let sql = "UPDATE run SET record = json_set(record, '$.run.' || ?2, ?3) WHERE id = ?1";
    assert_eq!(repo.write(sql, (run, key, id))?, 1);
    Ok(())
}

const TALLIES: [Row<'_>; 22] = [
    ("hunt", DEEPSEEK, [0, 0], [4, 4], 4, 410),
    ("hunt", ERGO, [0, 12], [0, 0], 0, 1012),
    ("hunt", KIMI, [0, 0], [4, 4], 4, 15),
    ("hunt", MIMO, [0, 0], [0, 0], 4, 6),
    ("judge", GLM, [0, 4], [4, 4], 8, 40),
    ("judge", INKLING, [0, 0], [4, 4], 4, 2),
    ("judge", KIMI, [0, 0], [0, 0], 4, 1),
    ("judge", QWEN, [0, 0], [0, 0], 4, 1),
    ("repair", DEEPSEEK, [0, 4], [0, 0], 0, 1),
    ("repair", ERGO, [0, 0], [4, 4], 0, 70),
    ("repair", GLM, [0, 16], [0, 0], 0, 42),
    ("repair", INKLING, [0, 0], [0, 0], 4, 4),
    ("repair", KIMI, [0, 0], [0, 0], 4, 50),
    ("repair", MIMO, [0, 4], [0, 0], 0, 1),
    ("repair", QWEN, [0, 4], [0, 0], 0, 1),
    ("review", DEEPSEEK, [0, 12], [0, 0], 0, 3),
    ("review", GLM, [0, 0], [4, 4], 0, 3),
    ("review", KIMI, [0, 8], [4, 4], 0, 12),
    ("review", ERGO, [2, 2], [0, 0], 0, 2),
    ("review", INKLING, [0, 4], [0, 0], 0, 1),
    ("review", MIMO, [0, 2], [0, 0], 0, 4),
    ("review", QWEN, [2, 2], [4, 4], 12, 31),
];

fn check_quarters(jobs: &Value, rows: &[Row<'_>]) -> Result<()> {
    for &(job, model, unsound, sound, open, usd) in rows {
        let row = &jobs[job][model];
        let of = |kind: &str| {
            let counts = [&row[kind]["right"], &row[kind]["tries"]];
            counts.map(|count| count.as_f64().map(|count| (count * 4.0) as u64))
        };
        assert_eq!(of("unsound"), unsound.map(Some), "{job} by {model}");
        assert_eq!(of("sound"), sound.map(Some), "{job} by {model}");
        let left = row["open"].as_f64().map(|left| left * 4.0);
        assert_eq!(left, Some(f64::from(open)), "{job} by {model}");
        let spent = row["usd"].as_f64().context("no cost")?;
        let is_billed = (spent * 1000.0 - usd as f64).abs() < 1e-6;
        assert!(is_billed, "{job} by {model} cost {spent}");
    }
    let jobs = jobs.as_object().context("no standings")?;
    let models = jobs.values().filter_map(Value::as_object);
    let is_used = |row: &&Value| row["usd"] != 0.0 || row["open"] != 0.0;
    let used = models.flat_map(|models| models.values().filter(is_used));
    assert_eq!(used.count(), rows.len(), "work nobody expected");
    Ok(())
}

struct Refusing {
    asked: Vec<(String, Effort)>,
    is_begun: bool,
}

impl Model for Refusing {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        assert!(input.profile.allows(input.effort));
        self.asked.push((input.profile.id.to_owned(), input.effort));
        ensure!(std::mem::take(&mut self.is_begun), "Boundless HTTP 502");
        Ok(Response {
            text: "soon".into(),
            finish: Finish::Stop,
            ..Response::default()
        })
    }
}

fn deciding_seat() {
    use symbiote_core::standing::{Seat, Truth};
    let mut votes = Standings::default();
    let job = Action::Judge;
    votes.starts(job, KIMI, [1, 100]);
    let pool = [GLM, GLM_FLASH, KIMI, ERGO];
    let pick = |votes: &Standings, out: &[String]| votes.pick(job, Seat::Alone, &pool, out);
    for model in [GLM, KIMI, ERGO, GLM, KIMI, ERGO] {
        assert_eq!(pick(&votes, &[]), Some(model));
        votes.voted(job, &[(model, Some(true))], Truth::Shown(true), 1.0);
    }
    let mut silent = Standings::default();
    silent.unanswered(job, GLM, 1.0, 1.0, true);
    silent.took(job, GLM, 1.0, 1.0);
    assert_eq!(pick(&silent, &[]), Some(KIMI), "ignored a failed trial");
    let mut priced = votes.clone();
    for (model, cost) in [(GLM, 20_000_000), (KIMI, 1_000_000), (ERGO, 10_000_000)] {
        priced.spent(job, model, cost, 1.0);
    }
    for _ in 0..4 {
        assert_eq!(
            pick(&priced, &[]),
            Some(KIMI),
            "paid more for the same answer"
        );
        priced.voted(job, &[(KIMI, Some(true))], Truth::Shown(true), 1.0);
        priced.spent(job, KIMI, 1_000_000, 1.0);
    }
    priced.voted(job, &[(ERGO, Some(false))], Truth::Shown(false), 1.0);
    assert_eq!(pick(&priced, &[]), Some(ERGO), "lost a proven judge");
    votes.voted(job, &[(ERGO, Some(false))], Truth::Shown(false), 1.0);
    assert_eq!(pick(&votes, &[]), Some(ERGO));
    assert_eq!(pick(&votes, &[ERGO.into()]), Some(GLM));
}

fn check_seats(repo: &Repo) -> Result<()> {
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    assert_ne!(plan.standings, Standings::default());
    let misses = |name: &str| {
        let mut rows = plan.standings.rows();
        let row = rows.find(|(job, model, ..)| (*job, *model) == (Action::Review, name));
        row.map(|(_, _, tally, _)| tally.tries[0])
    };
    assert!(misses(DEEPSEEK).is_some(), "old misses forgotten");
    assert!(misses(DEEPSEEK) < misses(KIMI), "old misses in full");
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim::default(),
        failure: "x".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let (judge, repair) = (Step::Judge(proof.clone()), Step::Repair(proof));
    deciding_seat();
    let everyone = [ERGO, DEEPSEEK, MIMO, QWEN, KIMI, INKLING, GLM];
    check_line(repo, &plan, (&judge, &[], false), &everyone)?;
    check_line(
        repo,
        &plan,
        (&Step::Hunt, &[], false),
        &[KIMI, DEEPSEEK, MIMO, GLM],
    )?;
    assert!(plan.economy.books.lambda > 0.0);
    for writers in [&[][..], &[GLM_FLASH], &[KIMI, GLM], MODELS] {
        for is_begun in [false, true] {
            let mut turns: Vec<_> = writers.iter().map(|model| model.to_string()).collect();
            let (mut tried, mut line) = (vec![], vec![]);
            while tried.len() <= SPARES_MAX {
                let same = writers.last().copied().filter(|_| tried.is_empty());
                let next = same.or_else(|| plan.economy.next(MODELS, &turns, &tried, 0));
                let next = next.context("nobody is left")?;
                if is_begun && tried.is_empty() {
                    turns.push(next.to_owned());
                    turns.dedup();
                    line.push(next);
                }
                tried.push(next.to_owned());
                line.push(next);
            }
            check_line(repo, &plan, (&repair, writers, is_begun), &line)?;
        }
    }
    for level in LEVELS {
        let sheet = symbiote_engine::Sheet {
            writers: vec![KIMI.to_owned()],
            level,
            ..Default::default()
        };
        let asked = unanswered(repo, &plan, (&repair, sheet, false))?;
        assert_eq!(
            asked[0],
            (KIMI.to_owned(), level),
            "a writer changed its level"
        );
    }
    Ok(())
}

fn check_line(
    repo: &Repo,
    plan: &Plan,
    (step, writers, is_begun): (&Step, &[&str], bool),
    line: &[&str],
) -> Result<()> {
    let sheet = symbiote_engine::Sheet {
        writers: writers.iter().map(|model| model.to_string()).collect(),
        ..Default::default()
    };
    let asked = unanswered(repo, plan, (step, sheet, is_begun))?;
    let asked: Vec<_> = asked.iter().map(|(model, _)| model).collect();
    assert_eq!(asked, line, "{step:?} after {writers:?}");
    Ok(())
}

fn unanswered(
    repo: &Repo,
    plan: &Plan,
    (step, mut sheet, is_begun): (&Step, symbiote_engine::Sheet, bool),
) -> Result<Vec<(String, Effort)>> {
    let mut team = Team {
        model: Refusing {
            asked: vec![],
            is_begun,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let reply = team.execute(step, plan, &repo.snapshot(plan)?, &mut sheet);
    assert!(reply.is_err());
    assert!(!team.model.asked.is_empty());
    Ok(team.model.asked)
}

pub(super) fn severity() {
    use symbiote_core::Severity::{High, Low};
    use symbiote_core::economy::{Economy, Episode, Turn};
    use symbiote_core::standing::Truth::Shown;

    let choose = |harm: symbiote_core::Severity, same: bool| {
        let runs = (0..40).map(|nr| {
            let dear = nr % 2 == 0;
            let usd = if dear { 0.04 } else { 0.01 };
            Episode {
                id: nr + 1,
                weight: 1.0,
                points: u64::from(dear || nr % 4 == 1) * Severity::Medium.quarters(),
                end: Some(dear || nr % 4 == 1),
                cost: usd + 0.05,
                debt: 0.0,
                refused: 0,
                turns: vec![Turn {
                    writer: if dear && !same { ERGO } else { KIMI }.into(),
                    effort: if dear { Effort::High } else { Effort::Low },
                    word: None,
                    cost: usd,
                    ..Turn::default()
                }],
            }
        });
        let economy = Economy::new(runs.collect(), &Default::default(), None, harm);
        let model = economy.next(&[ERGO, KIMI], &[], &[], 0);
        let level = economy.level(KIMI, 0, None);
        assert!((economy.books.lambda - 60.0 / 3.0).abs() < 1e-9);
        (model, level)
    };
    assert_eq!(choose(Low, false).0, Some(KIMI));
    assert_eq!(choose(High, false).0, Some(ERGO));
    assert_eq!(choose(Low, true).1, Effort::Low);
    assert_eq!(choose(High, true).1, Effort::High);
    for job in [Action::Judge, Action::Review] {
        let mut votes = Standings::default();
        for nr in 0..100 {
            for (model, cost) in [(KIMI, 7_000_000), (ERGO, 100_000_000)] {
                votes.tried(job, model, Shown(true), true, 1.0);
                votes.tried(job, model, Shown(false), model == ERGO || nr % 5 > 0, 1.0);
                votes.spent(job, model, cost, 1.0);
            }
        }
        let picks = [Low, High].map(|harm| {
            votes.priced(4.0, harm);
            votes.line(job, &[KIMI, ERGO], &[])[0]
        });
        assert_eq!(picks, [KIMI, ERGO], "{job:?}");
    }
}

fn seed_round_history(repo: &Repo, rounds: usize) -> Result<()> {
    assert!(rounds > 0);
    let draft = |model| stage("repair", "proposed", &[(model, None, 1)]);
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let mut ids = 21..;
    for model in MODELS.repeat(12) {
        let first_vote = if model == GLM { "approved" } else { "rejected" };
        let first_end = if model == GLM {
            Outcome::Landed
        } else {
            Outcome::Rejected
        };
        let mut escalated = Vec::with_capacity(2 * rounds + 2);
        for _ in 0..rounds {
            escalated.push(draft(QWEN));
            escalated.push(review("rejected"));
        }
        let late_vote = if model == KIMI {
            "approved"
        } else {
            "rejected"
        };
        let late_end = if model == KIMI {
            Outcome::Landed
        } else {
            Outcome::Rejected
        };
        escalated.push(draft(model));
        escalated.push(review(late_vote));
        let first = json!([draft(model), review(first_vote)]);
        for (stages, end) in [(first, first_end), (Value::Array(escalated), late_end)] {
            record(repo, ids.next().context("missing id")?, 0, end, stages)?;
        }
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    Ok(())
}

pub(super) fn writer_round_across_runs() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let rounds = usize::from(Severity::Critical.rounds());
    seed_round_history(&repo, rounds)?;
    let mut found = resume::found(sample(Runtime::Bun), None)?;
    found.harm = Some(Severity::Critical);
    let bug = repo.add_row(&found.draft())?;
    let mut first = hunt::Crew::new(&[], "incomplete");
    first.severity = Some(Severity::Critical);
    for nr in (0..rounds).rev() {
        let mut fix = sample(Runtime::Bun).fix();
        fix["edits"][0]["after"] = json!(format!("Math.min{}", ".bind(null)".repeat(nr)));
        first.fixes.push(fix);
    }
    let (end, first) = hunt::work_as(&repo, first)?;
    assert_eq!(end, Outcome::Rejected);
    let drafts: Vec<_> = first.asked.iter().filter(|c| c.step == "repair").collect();
    assert_eq!(drafts.len(), rounds);
    assert_eq!(drafts[0].model, GLM, "round 0 did not pick round-0 writer");
    let state = repo.read::<(String, u32)>(
        "SELECT json_array(state, tries) FROM line WHERE id = ?1",
        [bug],
    )?;
    assert_eq!(state, [("waiting".into(), 1)]);
    let mut second = hunt::Crew::new(&[], "supported");
    second.severity = Some(Severity::Critical);
    let mut fix = sample(Runtime::Bun).fix();
    fix["edits"][0]["after"] = json!(format!("Math.min{}", ".bind(null)".repeat(rounds + 1)));
    second.fixes.push(fix);
    let (end, second) = hunt::work_as(&repo, second)?;
    assert_eq!(end, Outcome::Ready);
    let drafts: Vec<_> = second.asked.iter().filter(|c| c.step == "repair").collect();
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        drafts[0].model, KIMI,
        "new run with {rounds} prior refusals restarted at round 0"
    );
    Ok(())
}

fn seed_capped_history(repo: &Repo, rounds: usize) -> Result<()> {
    assert!(rounds > 0);
    let draft = |model, effort, usd| {
        let mut step = stage("repair", "proposed", &[(model, None, usd)]);
        step["meter"]["effort"] = json!(effort);
        step["meter"]["calls"][0]["effort"] = json!(effort);
        step
    };
    let review = |vote| stage("review", vote, &[(QWEN, Some(vote), 1)]);
    let mut ids = 21..;
    for &model in MODELS {
        for level in LEVELS {
            let win0 = model == GLM && level == Effort::Low;
            let (vote0, end0) = if win0 {
                ("approved", Outcome::Landed)
            } else {
                ("rejected", Outcome::Rejected)
            };
            let first = json!([draft(model, level, 1), review(vote0)]);
            for _ in 0..12 {
                let id = ids.next().context("missing id")?;
                record(repo, id, 0, end0, first.clone())?;
            }
            let win3 = model == KIMI && level == Effort::High;
            let (vote3, end3) = if win3 {
                ("approved", Outcome::Landed)
            } else {
                ("rejected", Outcome::Rejected)
            };
            let mut late = Vec::with_capacity(2 * rounds + 2);
            for _ in 0..rounds {
                late.push(draft(QWEN, Effort::High, 1));
                late.push(review("rejected"));
            }
            late.push(draft(model, level, 1));
            late.push(review(vote3));
            let late = Value::Array(late);
            for _ in 0..8 {
                let id = ids.next().context("missing id")?;
                record(repo, id, 0, end3, late.clone())?;
            }
        }
    }
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    Ok(())
}

fn check_capped_seeds(repo: &Repo) -> Result<()> {
    use std::collections::BTreeMap;
    use symbiote_core::economy::{Economy, Episode, Turn};
    let turn = |writer: &str, effort, cost| Turn {
        writer: writer.into(),
        effort,
        cost,
        ..Turn::default()
    };
    let mut episodes = Vec::new();
    let mut push = |win, cost, turns| {
        let id = episodes.len() as u64 + 1;
        episodes.push(Episode {
            id,
            weight: 1.0,
            points: u64::from(win) * Severity::High.quarters(),
            end: Some(win),
            cost,
            debt: 0.0,
            refused: 0,
            turns,
        });
    };
    for &model in MODELS {
        for level in LEVELS {
            let win0 = model == GLM && level == Effort::Low;
            for _ in 0..40 {
                push(win0, 0.02, vec![turn(model, level, 0.01)]);
            }
            let mut turns = vec![turn(QWEN, Effort::High, 0.01); 3];
            turns.push(turn(model, level, 0.01));
            for nr in 0..20 {
                let win3 = level == Effort::High && (model == KIMI || model == ERGO && nr < 10);
                push(win3, 0.05, turns.clone());
            }
        }
    }
    let mut plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let repair = Step::Repair(symbiote_core::Proof {
        claim: symbiote_core::Claim::default(),
        failure: "x".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    });
    for seed in 0..24 {
        let starts = BTreeMap::new();
        plan.economy = Economy::new(episodes.clone(), &starts, Some(seed), Severity::High);
        assert_eq!(plan.economy.books.last_round(), 3);
        let zero = unanswered(repo, &plan, (&repair, Default::default(), false))?;
        assert_eq!(zero[0], (GLM.to_owned(), Effort::Low), "seed {seed}");
        for prior in [5, 8] {
            let sheet = symbiote_engine::Sheet {
                refusals: prior,
                ..Default::default()
            };
            let asked = unanswered(repo, &plan, (&repair, sheet, false))?;
            assert_eq!(asked[0], (KIMI.to_owned(), Effort::High), "seed {seed}");
            assert_eq!(asked[1], (ERGO.to_owned(), Effort::High), "seed {seed}");
        }
    }
    Ok(())
}

pub(super) fn capped_writer_round() -> Result<()> {
    assert_eq!(symbiote_core::economy::Books::default().last_round(), 0);
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let rounds = usize::from(Severity::Critical.rounds());
    assert_eq!(rounds, 5);
    seed_capped_history(&repo, usize::from(Severity::High.rounds()) - 1)?;
    let last = || -> Result<usize> {
        Ok(repo
            .plan(repo.discover(None)?, Runtime::Bun)?
            .economy
            .books
            .last_round())
    };
    assert_eq!(last()?, 3);
    let mut found = resume::found(sample(Runtime::Bun), None)?;
    found.harm = Some(Severity::Critical);
    let bug = repo.add_row(&found.draft())?;
    let patch = |nr| {
        let mut fix = sample(Runtime::Bun).fix();
        fix["edits"][0]["after"] = json!(format!("Math.min{}", ".bind(null)".repeat(nr)));
        fix
    };
    let mut first = hunt::Crew::new(&[], "incomplete");
    first.severity = Some(Severity::Critical);
    first.fixes = (0..rounds).rev().map(patch).collect();
    let (end, first) = hunt::work_as(&repo, first)?;
    assert_eq!(end, Outcome::Rejected);
    let drafts: Vec<_> = first.asked.iter().filter(|c| c.step == "repair").collect();
    assert_eq!(drafts.len(), rounds);
    assert_eq!(
        (drafts[0].model.as_str(), drafts[0].effort),
        (GLM, Effort::Low)
    );
    assert_eq!(last()?, 3);
    let mut second = hunt::Crew::new(&[], "incomplete");
    second.severity = Some(Severity::Critical);
    second.fixes = vec![json!({"unfixed": "blocked"}), patch(6), patch(5)];
    let (end, second) = hunt::work_as(&repo, second)?;
    assert_eq!(end, Outcome::NoRepair);
    let drafts: Vec<_> = second.asked.iter().filter(|c| c.step == "repair").collect();
    assert_eq!(
        (drafts[0].model.as_str(), drafts[0].effort),
        (KIMI, Effort::High)
    );
    assert_eq!(last()?, 3);
    let state = repo.read::<(String, u32)>(
        "SELECT json_array(state, tries) FROM line WHERE id = ?1",
        [bug],
    )?;
    assert_eq!(state, [("waiting".into(), 2)]);
    let mut third = hunt::Crew::new(&[], "supported");
    third.severity = Some(Severity::Critical);
    third.fixes = vec![patch(7)];
    let (end, third) = hunt::work_as(&repo, third)?;
    assert_eq!(end, Outcome::Ready);
    let drafts: Vec<_> = third.asked.iter().filter(|c| c.step == "repair").collect();
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        (drafts[0].model.as_str(), drafts[0].effort),
        (KIMI, Effort::High)
    );
    check_capped_seeds(&repo)
}

struct CaptureReview<W> {
    inner: W,
    need: f64,
    captured: Option<(Standings, f64, Severity)>,
    reviews: usize,
}

impl<W: Workers> Workers for CaptureReview<W> {
    fn models(&self) -> &'static [&'static str] {
        self.inner.models()
    }
    fn need(&self) -> f64 {
        self.need
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if matches!(step, Step::Review(_)) {
            self.reviews += 1;
            self.captured = Some((
                plan.standings.clone(),
                plan.economy.books.lambda,
                step.severity(),
            ));
        }
        self.inner.execute(step, plan, snapshot, sheet)
    }
}

struct ApproveModel;

impl Model for ApproveModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            Ok(response(pair::answer(
                &payload,
                json!({"approve": true, "reason": "supported"}),
            )))
        })
    }
}

fn review_plan_at(root: &Path, need: f64) -> Result<(Standings, f64, Severity)> {
    let case = sample(Runtime::Bun);
    let repo = init(root, case)?;
    crate::delivery::preflight(&repo)?;
    let mut draft = stage("repair", "proposed", &[(GLM, None, 10)]);
    let mut review = stage(
        "review",
        "approved",
        &[(KIMI, Some("approved"), 1), (ERGO, Some("approved"), 10)],
    );
    draft["duration_ms"] = json!(0);
    review["duration_ms"] = json!(0);
    record(&repo, 1, 0, Outcome::Landed, json!([draft, review]))?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    pair::waiting(&repo, case)?;
    let mut workers = CaptureReview {
        inner: script(case)?,
        need,
        captured: None,
        reviews: 0,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut workers)?.context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert_eq!(workers.reviews, 1);
    workers.captured.context("missing review")
}

fn rebase_unlearned(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/guidance.json");
    fs::write(&policy, r#"{"learning":false}"#)?;
    repo.policy(Some(&policy))?;
    crate::delivery::preflight(&repo)?;
    pair::waiting(&repo, case)?;
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl
        .round(&mut script(case)?)?
        .context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    fs::write(
        repo.root.join(case.path),
        format!("export const unrelated = 1\n{}", case.source),
    )?;
    repo.git(&["add", case.path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "overlap"])?;
    let mut host = rebase::MemHost::at(repo.base()?.head);
    repo.accept(id, || Ok(&mut host))?;
    rebase::require_review(&repo, id)?;
    let mut workers = CaptureReview {
        inner: Team {
            model: ApproveModel,
            sandbox: Disposable::new(case)?,
        },
        need: 1.0,
        captured: None,
        reviews: 0,
    };
    let (end, errors) = rebase::follow(&repo, id, &mut host, &mut workers)?;
    assert_eq!(end, "landed");
    assert_eq!(errors, 0);
    assert_eq!(workers.reviews, 1);
    let (standings, ..) = workers.captured.context("missing rebase review")?;
    assert!(standings.rows().next().is_none());
    Ok(())
}

pub(super) fn scarce_price() -> Result<()> {
    let dir0 = tempdir()?;
    let (standings0, lambda0, harm0) = review_plan_at(dir0.path(), 0.0)?;
    let dir1 = tempdir()?;
    let (standings1, lambda1, harm1) = review_plan_at(dir1.path(), 1.0)?;
    assert_eq!(harm0, harm1);
    assert!(
        (lambda0 - 4.0 * lambda1).abs() < 1e-4,
        "{lambda0} vs {lambda1}"
    );
    let worth_of = |standings: &Standings, model: &str| {
        standings
            .rows()
            .find(|(job, by, ..)| *job == Action::Review && *by == model)
            .expect("missing reviewer")
            .3
    };
    let gap0 = worth_of(&standings0, KIMI) - worth_of(&standings0, ERGO);
    let gap1 = worth_of(&standings1, KIMI) - worth_of(&standings1, ERGO);
    assert!(gap0 > 0.0);
    assert!((gap1 / gap0 - 4.0).abs() < 1e-4, "gap0={gap0}, gap1={gap1}");
    let mut expected = standings0.clone();
    expected.priced(lambda0, harm0);
    let expected_gap0 = worth_of(&expected, KIMI) - worth_of(&expected, ERGO);
    let rate = gap0 / (expected_gap0 / lambda0);
    assert!(
        (rate - lambda0).abs() < 1e-9,
        "rate={rate}, lambda={lambda0}"
    );
    rebase_unlearned(sample(Runtime::Bun))
}

fn stalled_worth() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let approved = Some("approved");
    for id in 1..=4 {
        let mut review = stage(
            "review",
            "approved",
            &[(ERGO, approved, 1), (KIMI, approved, 1), (GLM, approved, 1)],
        );
        review["duration_ms"] = json!(0);
        record(&repo, id, 0, Outcome::Landed, json!([review]))?;
    }
    let mut stalled = stage(
        "review",
        "approved",
        &[(ERGO, Some("provider_failure"), 0), (DEEPSEEK, approved, 1)],
    );
    stalled["duration_ms"] = json!(0);
    stalled["meter"]["calls"][0]["stalled"] = json!(true);
    let mut throttled = stage(
        "review",
        "approved",
        &[
            (KIMI, Some("provider_budget_paused"), 0),
            (DEEPSEEK, approved, 1),
        ],
    );
    throttled["duration_ms"] = json!(0);
    let mut cancelled = stage("review", "interrupted", &[(GLM, Some("interrupted"), 0)]);
    cancelled["duration_ms"] = json!(0);
    let stages = json!([stalled, throttled, cancelled]);
    record(&repo, 5, 0, Outcome::Landed, stages)?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let row = |model: &str| {
        plan.standings
            .rows()
            .find(|(job, by, ..)| *job == Action::Review && *by == model)
            .expect("missing reviewer")
    };
    let (_, _, ergo, ergo_worth) = row(ERGO);
    let (_, _, kimi, kimi_worth) = row(KIMI);
    let (_, _, glm, glm_worth) = row(GLM);
    assert!(ergo.silent > 0.0, "stalled call not counted");
    assert_eq!(kimi.silent, 0.0, "throttled call counted as dead");
    assert_eq!(glm.silent, 0.0, "cancelled call counted as dead");
    assert!((kimi_worth - glm_worth).abs() < 1e-9);
    assert!(ergo_worth < kimi_worth, "stalled call did not lower worth");
    Ok(())
}

fn stalled_repair_turns() -> Result<()> {
    use symbiote_core::economy::price;
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let mut repair = stage(
        "repair",
        "proposed",
        &[(MIMO, Some("provider_failure"), 10), (ERGO, None, 20)],
    );
    repair["duration_ms"] = json!(1_200_000);
    repair["meter"]["model"] = json!(ERGO);
    repair["meter"]["calls"][0]["stalled"] = json!(true);
    repair["meter"]["calls"][0]["duration_ms"] = json!(960_000);
    repair["meter"]["calls"][1]["duration_ms"] = json!(240_000);
    let mut review = stage("review", "approved", &[(QWEN, Some("approved"), 0)]);
    review["duration_ms"] = json!(0);
    record(&repo, 1, 0, Outcome::Landed, json!([repair, review]))?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let books = &plan.economy.books;
    let total = price(0.03, 20.0);
    assert!((books.lambda * total - 2.0).abs() < 1e-9);
    assert!(books.value(0).abs() < 1e-9);
    let writers: Vec<_> = plan.economy.arms().map(|((m, _), ..)| m).collect();
    assert!(writers.contains(&MIMO), "stalled writer missing");
    assert!(writers.contains(&ERGO), "stand-in writer missing");
    let report = repo.report(50)?;
    let worth = |model: &str| {
        report["standings"]["repair"][model]["worth"]
            .as_f64()
            .expect("repair worth")
    };
    let expected_ergo = 0.75 * books.lambda * price(0.01, 16.0);
    assert!(
        worth(MIMO).abs() < 1e-9,
        "stalled writer worth {}",
        worth(MIMO)
    );
    assert!(
        (worth(ERGO) - expected_ergo).abs() < 1e-4,
        "stand-in worth {} vs {expected_ergo}",
        worth(ERGO)
    );
    Ok(())
}

fn stalled_turn_cap() -> Result<()> {
    use symbiote_core::economy::{TURNS_MAX, price};
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let mut repair = stage("repair", "proposed", &[(DEEPSEEK, None, 5)]);
    repair["started_ms"] = json!(100_000);
    repair["duration_ms"] = json!(60_000);
    repair["meter"]["calls"][0]["duration_ms"] = json!(60_000);
    let mut review = stage("review", "approved", &[(QWEN, Some("approved"), 0)]);
    review["started_ms"] = json!(200_000);
    review["duration_ms"] = json!(0);
    record(&repo, 1, 0, Outcome::Landed, json!([repair, review]))?;
    assert!(repo.write("DELETE FROM attempt", [])? > 0);
    let attempts = 20_usize;
    assert!(attempts * 4 > TURNS_MAX);
    let models = [MIMO, ERGO, KIMI, GLM];
    for at in 0..attempts {
        let calls = models.map(|model| (model, Some("provider_failure"), 1));
        let mut failed = stage("repair", "error", &calls);
        failed["started_ms"] = json!(1 + at as u64);
        failed["duration_ms"] = json!(240_000);
        for nr in 0..4 {
            failed["meter"]["calls"][nr]["stalled"] = json!(true);
            failed["meter"]["calls"][nr]["duration_ms"] = json!(60_000);
        }
        let sql = "INSERT INTO attempt VALUES (1, ?1, ?2)";
        assert_eq!(repo.write(sql, (at, failed.to_string()))?, 1);
    }
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    assert!(plan.economy.arms().any(|((model, _), ..)| model == MIMO));
    let report = repo.report(50)?;
    assert!(report["standings"]["repair"][MIMO]["worth"].is_f64());
    let total = price(0.005 + attempts as f64 * 0.004, 1.0 + attempts as f64 * 4.0);
    assert!((plan.economy.books.lambda * total - 2.0).abs() < 1e-9);
    assert!(plan.economy.books.value(0).abs() < 1e-9);
    Ok(())
}
