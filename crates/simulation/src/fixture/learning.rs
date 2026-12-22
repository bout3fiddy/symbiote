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
    fs::write(&policy, r#"{"max_files":3,"commands":["forbidden"]}"#)?;
    assert!(
        repo.policy(Some(&policy)).is_err(),
        "unexpected policy field"
    );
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
    let choose = || repo.plan(repo.discover(None)?, Runtime::Python, "", 0);

    check_pair(&repo, choose()?)?;
    let first = land_initial(&repo, case, &policy)?;
    reintroduce(&repo, case, first)?;
    check_report(&repo)?;
    fs::write(&policy, r#"{"learning":false,"exclude":["clamp.py"]}"#)?;
    repo.policy(Some(&policy))?;
    let excluded = choose()?;
    assert!(excluded.target == "limit.py");
    assert!(excluded.companions.is_empty());
    assert!(
        excluded.advice.signal.prior_fixes == 0,
        "exclusion or learning override failed"
    );
    Ok(json!({
        "files_per_patch": 2,
        "invalid_slots_blocked": 4,
        "historical_pairs": 1,
        "repeated_probe": true,
        "reported_model_calls": 11
    }))
}

fn check_pair(repo: &Repo, plan: Plan) -> Result<()> {
    use symbiote_core::{CompanionEdit, Edit};
    assert!(plan.advice.signal.prior_fixes == 1);
    assert!(plan.advice.expectations.len() == 1);
    assert!(plan.companions.len() == 1, "historical pair not learned");
    let snapshot = repo.snapshot(&plan)?;
    let mut edit = Edit {
        invariant: None,
        before: "max(".into(),
        after: "min(".into(),
        companions: vec![],
        additional: vec![],
        files: vec![],
    };
    for slot in [0, 2, usize::MAX, 1] {
        let change = CompanionEdit {
            slot,
            before: edit.before.clone(),
            after: edit.after.clone(),
        };
        edit.companions = if slot == 1 {
            vec![change.clone(), change]
        } else {
            vec![change]
        };
        assert!(
            snapshot.patched(&plan, &edit).is_none(),
            "accepted invalid companion"
        );
    }

    Ok(())
}

fn land_initial(repo: &Repo, case: Sample, policy: &Path) -> Result<String> {
    let root = &repo.root;
    let mut ctl = Controller {
        repo,
        options: Options {
            day: 7,
            rounds_per_day: 4,
            auto_land: true,
            ..options()
        },
        emit: &mut |_| {},
    };
    fs::write(policy, r#"{"proposals_only":true,"max_files":2}"#)?;
    repo.policy(Some(policy))?;
    let mut initial = script(case)?;
    assert!(ctl.round(&mut initial).is_err());
    assert!(repo.state()?.sequence == 0);
    assert!(initial.model.calls == 0, "policy allowed auto land");
    fs::write(policy, r#"{"max_files":2}"#)?;
    repo.policy(Some(policy))?;
    let first = ctl.round(&mut initial)?.context("missing initial repair")?;
    assert!(first.outcome == Outcome::Landed);
    assert!(repo.clean()?, "repair failed");
    for path in [case.path, "limit.py"] {
        assert!(
            fixture_text(root.join(path))?.contains("min("),
            "incomplete landing"
        );
    }
    let detail = repo.inspect(1, true)?;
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
            day: 7,
            rounds_per_day: 4,
            auto_land: true,
            ..options()
        },
        emit: &mut |_| {},
    };
    repo.feedback(1, Feedback::Regressed)?;
    fs::write(root.join(case.path), case.source)?;
    fs::write(root.join("limit.py"), case.source)?;
    repo.git(&["add", case.path, "limit.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "reintroduce"])?;
    let repeated = repo.plan(repo.discover(None)?, Runtime::Python, "", 0)?;
    assert!(repeated.guards.len() == 1);
    assert!(repeated.advice.signal.regressions == 1, "lost feedback");
    let mut retry = script(case)?;
    retry.model.calls = 1;
    retry.model.first = first;
    let second = ctl.round(&mut retry)?.context("missing recurrence")?;
    assert!(second.outcome == Outcome::Landed, "missed recurrence");
    let trace = repo.inspect(2, false)?;
    assert!(trace["stages"][0]["result"] == "recurrence");
    assert!(trace["stages"][1]["action"] == "prove");
    assert!(
        trace["stages"][1]["meter"]["replays"]
            .as_array()
            .is_some_and(|v| v.len() == 3),
        "repeated fault not proved again"
    );

    Ok(())
}

fn check_report(repo: &Repo) -> Result<()> {
    let report = repo.report(50)?;
    let models = report["models"]
        .as_object()
        .context("missing model totals")?;
    for (name, totals) in models {
        let (nano, reported) = match name.as_str() {
            "amazon/ergo" => (26877.0, true),
            "moonshotai/kimi-k3.1-pro" => (42136.0, false),
            "glm-5.3" => (14560.0, false),
            "deepseek/deepseek-v4.1-flash-1214" => (3402.0, false),
            _ => bail!("unexpected model {name}"),
        };
        let calls = totals["metered_calls"].as_u64().context("missing calls")?;
        let estimate = totals["estimated_usd"]
            .as_f64()
            .context("missing estimate")?;
        assert!(calls > 0);
        assert!(totals["cached_tokens"] == calls * 4);
        assert!(totals["estimated_calls"] == calls);
        assert!(totals["known_usd"].is_number() == reported);
        assert!(
            (estimate * 1e9 - nano * calls as f64).abs() < 1e-6,
            "incorrect cost or cached input for {name}"
        );
    }
    assert!(
        report["same_probe_after_land"]
            .as_array()
            .is_some_and(|v| v.len() == 1)
    );
    assert!(report["outcomes"]["landed"] == 2);
    assert!(report["reproduced"] == 2);
    assert!(
        report["models"].as_object().is_some_and(|m| m
            .values()
            .map(|u| u["metered_calls"].as_u64().unwrap_or_default())
            .sum::<u64>()
            == 11),
        "wrong history totals"
    );

    Ok(())
}
