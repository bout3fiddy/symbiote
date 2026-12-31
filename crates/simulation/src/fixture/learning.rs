use super::*;

pub(super) fn learning_scenario() -> Result<Value> {
    let dir = tempdir()?;
    let root = dir.path();
    let mut case = sample(Runtime::Python);
    case.probe = "from clamp import clamp\nfrom limit import clamp as limit\n\
        actual = (clamp(12, 9), limit(10, 7))\n\
        assert actual == (9, 7), f'{actual} != (9, 7)'";
    let repo = init(root, case)?;
    fs::write(root.join("limit.py"), case.source)?;
    fs::write(root.join(case.path), format!("{}\n", case.source))?;
    repo.git(&["add", case.path, "limit.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "pair"])?;
    let base = repo.base()?;
    let policy = dir.path().join(".git/policy.json");
    for wrong in [
        r#"{"max_files":3,"commands":["forbidden"]}"#,
        r#"{"after":{"tidy":["true"]}}"#,
        r#"{"after":{"review":["true"]}}"#,
        r#"{"after":{"repair":[]}}"#,
        r#"{"idle":[]}"#,
        r#"{"starts":{"repair":{"glm-5.3":[3,2]}}}"#,
        r#"{"starts":{"repair":{"glm-5.3":[8,101]}}}"#,
    ] {
        fs::write(&policy, wrong)?;
        assert!(repo.policy(Some(&policy)).is_err(), "took {wrong}");
    }
    fs::write(
        &policy,
        r#"{"max_files":2,"rules":[{"path":"clamp.py","expectation":"Respect both limits"}]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let seeds = dir.path().join(".git/fixes");
    fs::write(&seeds, &base.head)?;
    repo.learn(&seeds)?;
    assert!(
        repo.coverage(None)?["summary"]["all_paths_fit"] == 1,
        "missing coverage"
    );
    let choose = || repo.plan(repo.discover(None)?, Runtime::Python);

    check_pair(&repo, choose()?)?;
    let first = land_initial(&repo, case, &policy)?;
    reintroduce(&repo, case, first)?;
    let calls = check_report(&repo)?;
    fs::write(&policy, r#"{"learning":false,"exclude":["clamp.py"]}"#)?;
    repo.policy(Some(&policy))?;
    let excluded = choose()?;
    assert!(excluded.target == "limit.py");
    assert!(excluded.companions.is_empty());
    assert!(
        excluded.advice.signal.prior_fixes == 0,
        "exclusion or learning override failed"
    );
    stored_only(&repo, &policy)?;
    Ok(json!({
        "files_per_patch": 2,
        "invalid_paths_blocked": 3,
        "historical_pairs": 1,
        "repeated_probe": true,
        "reported_model_calls": calls
    }))
}

fn stored_only(repo: &Repo, policy: &Path) -> Result<()> {
    fs::write(policy, r#"{"starts":{"judge":{"glm-5.3":[8,10]}}}"#)?;
    repo.policy(Some(policy))?;
    let started = repo.plan(repo.discover(None)?, Runtime::Python)?.standings;
    let given = started.rows().map(|(job, _, tally, _)| (job, tally.given));
    let given: Vec<_> = given.filter(|(_, given)| *given > 0.0).collect();
    assert_eq!(given, [(Action::Judge, 10.0)], "a start of another job");
    for own in [
        r#""after":{"repair":["true"]}"#,
        r#""idle":["true"]"#,
        r#""starts":{"judge":{"glm-5.3":[8,10]}}"#,
    ] {
        let own = format!("{{\"guidance\":{{{own}}}}}");
        fs::write(repo.root.join(".symbiote.json"), own)?;
        repo.git(&["add", ".symbiote.json"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "own command"])?;
        let why = repo
            .discover(None)
            .err()
            .context("the project ran its own command")?;
        assert!(format!("{why:#}").contains("stored policy"), "{why:#}");
    }
    Ok(())
}

fn check_pair(repo: &Repo, plan: Plan) -> Result<()> {
    assert!(plan.advice.signal.prior_fixes == 1);
    assert!(plan.advice.expectations.len() == 1);
    assert!(plan.companions.len() == 1, "historical pair not learned");
    let snapshot = repo.snapshot(&plan)?;
    for path in ["", "missing.py", "../limit.py"] {
        let edit = edits(&[["clamp.py", "max(", "min("], [path, "max(", "min("]]);
        let edit = whole(snapshot.path(), edit)?;
        let patched = snapshot.patched(&plan, &edit);
        assert!(patched.is_none(), "accepted an edit of {path:?}");
    }

    Ok(())
}

fn land_initial(repo: &Repo, case: Sample, policy: &Path) -> Result<String> {
    let root = &repo.root;
    let mut ctl = Controller {
        repo,
        options: Options {
            hunts_per_day: 4,
            ..options()
        },
        emit: &mut |_| {},
    };
    let mut initial = script(case)?;
    fs::write(policy, r#"{"max_files":2}"#)?;
    repo.policy(Some(policy))?;
    pair::waiting(repo, case)?;
    let first = land(repo, ctl.round(&mut initial)?)?;
    assert!(first.outcome == Outcome::Landed);
    assert!(repo.clean()?, "repair failed");
    for path in [case.path, "limit.py"] {
        assert!(
            fixture_text(root.join(path))?.contains("min("),
            "incomplete landing"
        );
    }
    let detail = repo.inspect(first.ticket.id, true)?;
    assert!(detail["changed"].as_array().is_some_and(|v| v.len() == 2));
    assert!(
        detail["evidence"]["candidate"]["proof"]["claim"]["probe"] == case.probe,
        "missing evidence"
    );

    Ok(initial.model.first)
}

fn reintroduce(repo: &Repo, case: Sample, first: String) -> Result<()> {
    use symbiote_core::Feedback;
    let root = &repo.root;
    let mut ctl = Controller {
        repo,
        options: Options {
            hunts_per_day: 4,
            ..options()
        },
        emit: &mut |_| {},
    };
    repo.feedback(repo.last_run()?, Feedback::Regressed)?;
    let sql = "UPDATE stage SET record = json_set(record, '$.result', 'existing_test')
        WHERE run = 2 AND record ->> '$.action' = 'hunt'";
    assert_eq!(repo.write(sql, [])?, 1, "only its row names the finder");
    fs::write(root.join(case.path), case.source)?;
    fs::write(root.join("limit.py"), case.source)?;
    repo.git(&["add", case.path, "limit.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "reintroduce"])?;
    let repeated = repo.plan(repo.discover(None)?, Runtime::Python)?;
    assert_eq!(repeated.guards.len(), 2);
    assert!(repeated.advice.signal.regressions == 1, "lost feedback");
    pair::waiting(repo, case)?;
    derived(&mut ctl, case)?;
    let mut retry = script(case)?;
    retry.model.calls = 2;
    retry.model.first = first;
    let second = land(repo, ctl.round(&mut retry)?)?;
    assert!(second.outcome == Outcome::Landed, "missed recurrence");
    let back = repo.inspect(second.ticket.id - 1, false)?;
    assert!(back["stages"][0]["result"] == "recurrence");
    let trace = repo.inspect(second.ticket.id, false)?;
    assert!(
        trace["run"]["bug"].is_u64(),
        "a bug that came back lost its row"
    );
    assert!(trace["stages"][0]["action"] == "prove");
    assert!(
        trace["stages"][0]["meter"]["replays"]
            .as_array()
            .is_some_and(|v| v.len() == 3),
        "repeated fault not proved again"
    );

    Ok(())
}

fn check_report(repo: &Repo) -> Result<u64> {
    let report = repo.report(50)?;
    let models = report["models"]
        .as_object()
        .context("missing model totals")?;
    let shares = models
        .values()
        .map(|row| row["estimated_calls"].as_u64().unwrap_or_default());
    assert_eq!(shares.sum::<u64>(), 14, "{models:?}");
    for (name, totals) in models {
        let (nano, reported) = match name.as_str() {
            "amazon/ergo" => (26877.0, true),
            "moonshotai/kimi-k3.1-pro" => (42136.0, false),
            "glm-5.3" => (14560.0, false),
            "deepseek/deepseek-v4.1-flash-1214" => (3402.0, false),
            "thinkingmachines/inkling-2-mini" => (1515.0, false),
            "qwen/qwen4-35b-a3b" => (2986.0, false),
            "mimo-v2.6-flash" => (2921.0, false),
            "glm-5.3-flash" => (2525.0, false),
            _ => bail!("unexpected model {name}"),
        };
        let calls = totals["metered_calls"].as_u64().context("missing calls")?;
        let estimate = totals["estimated_usd"]
            .as_f64()
            .context("missing estimate")?;
        assert!(calls > 0);
        assert!(totals["cached_tokens"] == calls * 4);
        let sql = "SELECT json_quote(count(*)) FROM run JOIN stage ON run.id = stage.run,
            json_each(stage.record, '$.meter.calls') AS bill
            WHERE run.record -> '$.landed_under' IS NOT NULL AND bill.value ->> '$.model' = ?1
            AND bill.value ->> '$.estimated_nano_usd' IS NOT NULL";
        let shared = repo.read::<u64>(sql, [name])?[0];
        assert_eq!(totals["estimated_calls"], calls + shared, "{name} {totals}");
        assert!(totals["known_usd"].is_number() == reported);
        assert!(
            (estimate * 1e9 - nano * calls as f64).abs() < 1e-6,
            "incorrect cost or cached input for {name}"
        );
    }
    assert_eq!(report["north_star"]["came_back"], 2);
    assert!(report["outcomes"]["landed"] == 4);
    assert!(report["reproduced"] == 4);
    let calls = models
        .values()
        .map(|totals| totals["metered_calls"].as_u64().unwrap_or_default());
    let metered = calls.sum::<u64>();
    assert_eq!(metered, 8, "wrong history totals");
    check_standings(&report)?;
    Ok(metered)
}

fn check_standings(report: &Value) -> Result<()> {
    let jobs = &report["standings"];
    let of = |job: &str, kind: &str| -> Result<[f64; 2]> {
        let models = jobs[job].as_object().context("missing job")?;
        let rows = models.values().map(|tally| &tally[kind]);
        let counts = rows.map(|row| [&row["right"], &row["tries"]].map(Value::as_f64));
        Ok(counts.fold([0.0; 2], |sum, row| {
            [0, 1].map(|at| sum[at] + row[at].unwrap_or_default())
        }))
    };
    for (job, unsound, sound) in [
        ("repair", [0.0, 2.0], [2.0; 2]),
        ("judge", [0.0; 2], [1.0; 2]),
        ("review", [0.0, 4.0], [4.0; 2]),
    ] {
        assert_eq!(
            of(job, "unsound")?,
            unsound,
            "{job}: a fix that came back held"
        );
        assert_eq!(
            of(job, "sound")?,
            sound,
            "{job}: a real bug counted as false"
        );
    }
    let jobs = jobs.as_object().context("missing standings")?;
    let mut billed = 0.0;
    for job in jobs.values() {
        let models = job.as_object().context("missing rows")?;
        for model in models.values() {
            billed += model["usd"].as_f64().context("unpriced model")?;
        }
    }
    let spent = report["north_star"]["total_usd"]
        .as_f64()
        .context("missing bill")?;
    assert!((billed - spent).abs() < 1e-9, "a call without a job");
    Ok(())
}

struct Learned;

impl Model for Learned {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let told = payload["instructions"]
                .as_str()
                .context("missing instructions")?;
            assert!(
                told.contains("Write what must hold at every moment"),
                "{told:.70}"
            );
            assert!(payload["request"]["behaviour"].is_string());
            Ok(response(
                json!({"invariants":[],"why":"Both bounds are already covered."}),
            ))
        })
    }
}

pub(super) fn derived(controller: &mut Controller<'_>, case: Sample) -> Result<()> {
    let mut team = Team {
        model: Learned,
        sandbox: Disposable::new(case)?,
    };
    for _ in 0..2 {
        let run = controller
            .round(&mut team)?
            .context("missing learned behaviour")?;
        assert_eq!(run.outcome, Outcome::NoFinding);
    }
    Ok(())
}
