use super::*;

struct Cut;

impl Sandbox for Cut {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, _: &Path) -> Result<Vec<u8>> {
        panic!("killed during simulation")
    }
}

struct Says(&'static str);

impl Sandbox for Says {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, _: &Path) -> Result<Vec<u8>> {
        Ok(self.0.into())
    }
}

struct Undone(Disposable, Sample);

impl Sandbox for Undone {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        let source = fixture_text(root.join(self.1.path))?;
        assert!(source.contains(self.1.before), "the known fix stayed in");
        assert!(source.contains("def unrelated_helper"), "an older commit");
        self.0.run(plan, root)
    }
}

fn team<S>(sandbox: S) -> Team<resume::AnyStage, S> {
    let model = resume::AnyStage(sample(Runtime::Python), "supported");
    Team { model, sandbox }
}

fn slice(repo: &Repo, sandbox: impl Sandbox) -> Result<Outcome> {
    let mut actions = vec![];
    let ended = Controller {
        repo,
        options: options(),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team(sandbox))?;
    assert_eq!(actions, [Action::Simulate]);
    Ok(ended.context("no slice")?.outcome)
}

fn odd_answers(repo: &Repo) -> Result<()> {
    let path = repo.state_dir.join("simulation.json");
    let kept = fixture_bytes(&path)?;
    let ledger = || Ok::<Value, anyhow::Error>(serde_json::from_slice(&fixture_bytes(&path)?)?);
    let ended = slice(repo, Says("SEEDS={\"skipped\":true}"))?;
    let skipped = ledger()?;
    let counts = |told: &Value| json!([told["seeds"], told["skipped"], told["slices"]]);
    assert_eq!(
        (ended, counts(&skipped)),
        (Outcome::NoFinding, json!([0, 1, 1]))
    );
    fs::write(&path, &kept)?;
    assert_eq!(slice(repo, Says("SEEDS={}"))?, Outcome::Interrupted);
    let broken = ledger()?;
    assert_eq!(counts(&broken), json!([0, 1, 1]), "a broken one counts");
    assert_eq!(
        broken["head"],
        repo.base()?.head,
        "tries it again and again"
    );
    assert_eq!(
        broken["failure"],
        Value::Null,
        "blames a seed that never ran"
    );
    fs::write(path, kept)?;
    Ok(())
}

fn beside_other_work(repo: &Repo) -> Result<()> {
    let other = Some("def other():\n    return 1\n");
    intent::commit(repo, "other.py", other)?;
    let mut held = Held::new();
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let models = team(Cut).models();
    let slice = controller.pick(&mut held, models)?.context("no slice")?;
    controller.pick(&mut held, models)?.context("stood still")?;
    let working = repo.working()?;
    assert_eq!(
        (working[0].id, working[0].action),
        (slice.run, Action::Simulate)
    );
    assert_ne!(working[1].action, Action::Simulate, "two at once");
    Ok(())
}

pub(super) fn simulator_seeds_replay() -> Result<()> {
    let case = sample(Runtime::Python);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("clamp.py"),
        format!("{}\n\n\n\ndef keep():\n    return 1\n", case.source),
    )?;
    fs::write(
        dir.path().join("sim_runner.py"),
        "import os, sys\nfrom clamp import clamp\n\
            start, count = int(sys.argv[1]), int(sys.argv[2])\n\
            steps = int(os.environ.get('STEPS', '500'))\n\
            for seed in range(start, start + count):\n    if seed == 1005 \
            and steps >= 17 and clamp(12, 9) != 9:\n        print(f'seed \
            {seed} failed')\n        raise SystemExit(1)\n\
            print(f'all {count} seeds passed')\n",
    )?;
    repo.git(&["add", "clamp.py", "sim_runner.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sim"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"exclude":["sim_runner.py"]}"#)?;
    repo.policy(Some(&policy))?;
    let sim_cfg = json!({
        "enabled": true,
        "next": 1000,
        "runtime": "python",
        "command": ["python3", "sim_runner.py", "{start}", "{count}"],
        "target": "clamp.py",
        "probe_template": "from clamp import clamp\nactual = clamp(12, 9)\n\
            assert actual == 9, f'seed={seed} steps={steps} actual={actual}'"
    });
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&sim_cfg)?,
    )?;
    odd_answers(&repo)?;
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| slice(&repo, Cut)));
    assert!(cut.is_err(), "the cut slice finished");
    let cut = repo.recover_workers()?;
    assert_eq!(slice(&repo, Disposable::new(case)?)?, Outcome::Written);
    let last = repo.last_run()?;
    assert_eq!(cut, [last], "a slice cut short was never run again");
    let [bug] = &open_bugs(&repo, false)?[..] else {
        bail!("shrunk seed claim not queued once");
    };
    assert_eq!(bug.words, "Simulator seed 1005 fails within 17 steps");

    land_repair(&repo, case)?;
    let head = repo.base()?.head;
    record_escape(&repo, &head)?;
    skip_broken(&repo, &head)?;
    check_advisories(&repo)?;
    beside_other_work(&repo)
}

fn land_repair(repo: &Repo, case: Sample) -> Result<()> {
    pair::submit(repo, case)?;
    let mut actions = Vec::new();
    let run = Controller {
        repo,
        options: Options {
            runtime: Some(Runtime::Python),
            ..options()
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team(Disposable::new(case)?))?;
    let landed = land(repo, run)?;
    assert!(landed.outcome == Outcome::Landed);
    assert_eq!(actions[0], Action::Prove);
    let trace = repo.inspect(landed.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    let review = stages.iter().find(|s| s["action"] == "review");
    let calls = &review.context("missing review")?["meter"]["calls"];
    assert_eq!(calls.as_array().map(Vec::len), Some(4));
    assert!(
        open_bugs(repo, false)?.is_empty(),
        "simulator claim did not land cleanly: {:?} {:?}",
        landed.outcome,
        actions
    );

    Ok(())
}

fn record_escape(repo: &Repo, head: &str) -> Result<()> {
    let mut ledger: Value =
        serde_json::from_slice(&fixture_bytes(repo.state_dir.join("simulation.json"))?)?;
    assert_eq!(repo.good_merges()?, [head], "a landed fix is not tried");
    let clamp_after = fixture_text(repo.root.join("clamp.py"))?;
    fs::write(
        repo.root.join("clamp.py"),
        format!("{clamp_after}\ndef unrelated_helper(x):\n    return x + 1\n"),
    )?;
    repo.git(&["add", "clamp.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "unrelated"])?;
    ledger["slices"] = json!(4);
    ledger["next"] = json!(1010);
    ledger["failure"] = Value::Null;
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&ledger)?,
    )?;
    record_covered(repo, &mut ledger)?;
    let case = sample(Runtime::Python);
    let sandbox = Undone(Disposable::new(case)?, case);
    assert_eq!(slice(repo, sandbox)?, Outcome::NoFinding);
    let inbox = repo.inbox(16)?;
    let report = repo.report(16)?;
    assert!(inbox["simulator"]["escapes"] == 1);
    assert!(
        inbox["simulator"]["escape_shas"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == head))
    );
    assert!(
        report["attention"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "simulator_gap"))
    );
    assert!(
        report["health"].is_object(),
        "surviving contextual mutant escape not surfaced: inbox={inbox}"
    );

    Ok(())
}

fn record_covered(repo: &Repo, ledger: &mut Value) -> Result<()> {
    let path = repo.state_dir.join("simulation.json");
    let kept = fixture_bytes(&path)?;
    ledger["support_roots"] = json!(["sim/"]);
    fs::write(&path, serde_json::to_vec(ledger)?)?;
    let skipped = || -> Result<Value> {
        slice(repo, Says("SEEDS={\"passed\":500}"))?;
        let told: Value = serde_json::from_slice(&fixture_bytes(&path)?)?;
        assert_eq!(told["escapes"], 0);
        fs::write(&path, serde_json::to_vec(ledger)?)?;
        Ok(told["skipped"].clone())
    };
    assert_eq!(skipped()?, 0, "blamed for a file it never runs");
    fs::create_dir(repo.root.join("sim"))?;
    fs::write(repo.root.join("sim/check.py"), "LIMIT = 9\n")?;
    repo.git(&["add", "sim/check.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sim check"])?;
    let landed = "UPDATE run SET record = json_set(record, '$.run.proposal.commit', ?1)
        WHERE record ->> '$.outcome' = 'landed' AND record ->> '$.landed_under' IS NULL";
    let parts = "SELECT json_quote(count(*)) FROM run WHERE record ->> '$.outcome' = 'landed'";
    assert_eq!(repo.read::<u64>(parts, [])?, [2]);
    let [plain] = &repo.good_merges()?[..] else {
        bail!("not one fix landed");
    };
    assert_eq!(repo.write(landed, [&repo.base()?.head])?, 1);
    assert_eq!(skipped()?, 1, "forgot a fix it covers");
    assert_eq!(repo.write(landed, [plain])?, 1);
    fs::write(path, kept)?;
    Ok(())
}

fn skip_broken(repo: &Repo, head: &str) -> Result<()> {
    fs::write(
        repo.root.join("clamp.py"),
        format!(
            "{}\ndef exported_for_sim():\n    return 1\n",
            fixture_text(repo.root.join("clamp.py"))?
        ),
    )?;
    fs::write(
        repo.root.join("sim_runner.py"),
        "import sys\nfrom clamp import clamp, exported_for_sim\n\
            assert exported_for_sim() == 1\n\
            start, count = int(sys.argv[1]), int(sys.argv[2])\n\
            print(f'all {count} seeds passed')\n",
    )?;
    repo.git(&["add", "clamp.py", "sim_runner.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "export"])?;
    let broken_sha = repo.base()?.head;
    let mut ledger2: Value =
        serde_json::from_slice(&fixture_bytes(repo.state_dir.join("simulation.json"))?)?;
    ledger2["mutants"] = json!([broken_sha]);
    ledger2["cursor"] = json!(0);
    ledger2["slices"] = json!(4);
    ledger2["failure"] = Value::Null;
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&ledger2)?,
    )?;
    assert_eq!(slice(repo, Says(""))?, Outcome::NoFinding);
    let after_skip: Value =
        serde_json::from_slice(&fixture_bytes(repo.state_dir.join("simulation.json"))?)?;
    assert!(after_skip["skipped"].as_u64().unwrap_or_default() >= 1);
    assert!(
        after_skip["failure"].is_null(),
        "broken-load mutant should skip without setting failure: {after_skip}"
    );
    let replay_plan = repo.plan_at(
        head,
        "clamp.py",
        symbiote_core::Lens::Break,
        "amazon/ergo",
        Some(Runtime::Python),
    )?;
    assert!(replay_plan.base.head == head);
    assert!(replay_plan.target == "clamp.py");
    assert!(replay_plan.lens == symbiote_core::Lens::Break);
    assert!(replay_plan.hunter_model.as_deref() == Some("amazon/ergo"));
    assert!(
        repo.base()?.head == broken_sha,
        "plan_at mutated checkout or missed commit"
    );

    Ok(())
}

fn check_advisories(repo: &Repo) -> Result<()> {
    fs::write(
        repo.state_dir.join("advisory-ledger.json"),
        serde_json::to_vec(&json!({
            "head": repo.base()?.head,
            "lock_hash": "abc",
            "scanned_ms": 1,
            "packages_scanned": 1,
            "items": [{
                "id": "GHSA-test-1",
                "aliases": [],
                "ecosystem": "PyPI",
                "package": "urllib3",
                "version": "2.2.2",
                "severity": "high",
                "summary": "test advisory",
                "fixed": "2.2.3",
                "reachable": true,
                "reason": "called by client"
            }, {
                "id": "GHSA-test-2",
                "package": "idna",
                "direct_more": 2
            }]
        }))?,
    )?;
    let adv_report = repo.report(16)?;
    let adv_inbox = repo.inbox(16)?;
    assert_eq!(
        adv_report["advisories"],
        json!({"count": 2, "reachable": 1, "unchecked": 1, "more_declarations": 2})
    );
    assert!(
        adv_report["attention"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "reachable_advisory"))
    );
    assert!(
        adv_inbox["advisories"]
            .as_array()
            .is_some_and(|a| a.len() == 2),
        "advisory surfacing failed: report={adv_report}"
    );

    Ok(())
}
