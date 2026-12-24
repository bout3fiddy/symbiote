use super::*;
use symbiote_core::Feedback;
use symbiote_core::standing::{Standings, Truth};
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, INKLING, KIMI, MIMO, QWEN};

type Call<'a> = (&'a str, Option<&'a str>, u64);

const DAY_MS: u64 = 86_400_000;
const TOLD: &str = "carried over";
const OUTDATED: u64 = 11;
const FALSE_ALARM: u64 = 13;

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
    let report = repo.report(50)?;
    check_tallies(&report["standings"])?;
    let stood_in = &report["stages"]["review"]["models"][ERGO];
    let name = format!("instead_of_{MIMO}");
    assert_eq!(stood_in[name], 3, "hid a takeover: {stood_in}");
    check_seats(&repo)
}

fn stage(action: &str, result: &str, calls: &[Call<'_>]) -> Value {
    assert!(!calls.is_empty());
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
            "model": calls[0]["model"], "reason": calls[0]["reason"],
            "checks": [], "replays": [], "guards": {}, "calls": calls,
        },
    })
}

fn record(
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
    if id == OUTDATED {
        run["harness_epoch"] = json!(symbiote_core::HARNESS_EPOCH - 1);
    }
    run["prior_attempts"] = match outcome {
        Some(Outcome::Rejected) => json!([stage("review", "error", &[(QWEN, None, 13)])]),
        Some(Outcome::Landed) if is_whole => {
            let earlier = [(KIMI, Some("approved"), 2)];
            let more = stage("hunt", "found", &[(DEEPSEEK, None, 5)]);
            json!([more, stage("review", "approved", &earlier)])
        }
        _ => json!([]),
    };
    keep(repo, &run)?;
    let mut state = repo.state()?;
    state.sequence = id;
    repo.save(&state)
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
    let running = stage("hunt", "pending", &[(KIMI, None, 9)]);
    record(repo, 12, 0, None, json!([running]))
}

fn check_tallies(jobs: &Value) -> Result<()> {
    for (job, model, unsound, sound, [voted, open], usd) in [
        ("hunt", DEEPSEEK, [0, 0], [1, 1], [0, 0], 410),
        ("hunt", ERGO, [0, 0], [0, 4], [0, 0], 1012),
        ("hunt", KIMI, [0, 0], [0, 0], [0, 0], 9),
        ("judge", GLM, [0, 1], [1, 1], [0, 2], 40),
        ("judge", QWEN, [0, 0], [0, 0], [0, 0], 0),
        ("repair", ERGO, [0, 0], [1, 1], [0, 0], 70),
        ("repair", GLM, [0, 0], [0, 2], [2, 0], 40),
        ("repair", INKLING, [0, 0], [0, 1], [0, 0], 4),
        ("repair", KIMI, [0, 0], [0, 0], [0, 1], 50),
        ("review", DEEPSEEK, [0, 3], [0, 0], [0, 0], 3),
        ("review", GLM, [0, 0], [1, 1], [0, 0], 3),
        ("review", KIMI, [0, 2], [1, 1], [0, 0], 12),
        ("review", ERGO, [2, 2], [0, 0], [2, 0], 2),
        ("review", MIMO, [0, 2], [0, 0], [2, 0], 2),
        ("review", QWEN, [2, 2], [1, 1], [2, 0], 18),
    ] {
        let row = &jobs[job][model];
        let of = |kind: &str| {
            let counts = [&row[kind]["right"], &row[kind]["tries"]];
            counts.map(|count| count.as_f64().map(|count| count as u64))
        };
        assert_eq!(of("unsound"), unsound.map(Some), "{job} by {model}");
        assert_eq!(of("sound"), sound.map(Some), "{job} by {model}");
        let labels = [&row["voted"], &row["open"]].map(Value::as_f64);
        assert_eq!(labels, [voted, open].map(|n| Some(f64::from(n))));
        let spent = row["usd"].as_f64().context("no cost")?;
        let is_billed = (spent * 1000.0 - usd as f64).abs() < 1e-6;
        assert!(is_billed, "{job} by {model} cost {spent}");
    }
    let names = jobs.as_object().context("no standings")?;
    assert_eq!(names.len(), 4, "a job without work");
    Ok(())
}

struct Refusing(Vec<String>);

impl Model for Refusing {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        self.0.push(input.profile.id.to_owned());
        bail!("Boundless HTTP 502")
    }
}

fn check_seats(repo: &Repo) -> Result<()> {
    let mut plan = repo.plan(repo.discover(None)?, Runtime::Bun, "", 0)?;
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
    };
    let (judge, repair) = (Step::Judge(proof.clone()), Step::Repair(proof));
    let everyone = [GLM, ERGO, KIMI, DEEPSEEK, INKLING, QWEN, MIMO];
    check_line(repo, &plan, (&judge, 0), &everyone)?;
    check_line(
        repo,
        &plan,
        (&Step::Hunt, 0),
        &[DEEPSEEK, GLM, KIMI, INKLING],
    )?;
    check_line(repo, &plan, (&repair, 0), &[ERGO, DEEPSEEK, QWEN, MIMO])?;
    check_line(repo, &plan, (&repair, 1), &[DEEPSEEK, ERGO, QWEN, MIMO])?;
    for _ in 0..9 {
        let standings = &mut plan.standings;
        standings.tried(Action::Repair, KIMI, Truth::Shown(true), true, 1.0);
    }
    check_line(repo, &plan, (&repair, 0), &[DEEPSEEK, KIMI, ERGO, QWEN])?;
    check_line(repo, &plan, (&repair, 1), &[KIMI, ERGO, DEEPSEEK, QWEN])
}

fn check_line(repo: &Repo, plan: &Plan, (step, retry): (&Step, u8), line: &[&str]) -> Result<()> {
    let mut team = Team {
        model: Refusing(vec![]),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = symbiote_engine::Sheet {
        correction: (retry > 0).then(|| json!({"retry":retry})),
        ..Default::default()
    };
    let reply = team.execute(step, plan, &repo.snapshot(plan)?, &mut sheet);
    assert!(reply.is_err());
    assert_eq!(team.model.0, line, "{:?} {retry}", step.action());
    Ok(())
}
