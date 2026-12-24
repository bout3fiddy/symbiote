use super::*;

struct Cut;

impl Sandbox for Cut {
    fn run(&mut self, _: &Path) -> Result<Vec<u8>> {
        panic!("killed during simulation")
    }
}

struct Says(&'static str);

impl Sandbox for Says {
    fn run(&mut self, _: &Path) -> Result<Vec<u8>> {
        Ok(self.0.into())
    }
}

fn odd_answers(repo: &Repo) -> Result<()> {
    let path = repo.state_dir.join("simulation.json");
    let kept = fixture_bytes(&path)?;
    let ledger = || Ok::<Value, anyhow::Error>(serde_json::from_slice(&fixture_bytes(&path)?)?);
    let first = &ledger()?["next"];
    let mut skips = Says("SEEDS={\"skipped\":true}");
    assert!(symbiote_providers::seeds::slice_on(repo, &mut skips, true)?);
    let skipped = ledger()?;
    let counts = json!([skipped["next"], skipped["skipped"], skipped["slices"]]);
    assert_eq!(counts, json!([first, 1, 1]), "moved past skipped seeds");
    assert!(symbiote_providers::seeds::slice_on(repo, &mut Says("SEEDS={}"), true).is_err());
    let broken = ledger()?;
    assert_eq!(broken["failure"]["error"], "unconfirmed_simulation");
    assert_eq!(broken["slices"], 1, "counted a broken slice");
    fs::write(path, kept)?;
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
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        symbiote_providers::seeds::slice_on(&repo, &mut Cut, true)
    }));
    assert!(cut.is_err(), "the cut slice finished");
    odd_answers(&repo)?;
    let mut vm = Disposable::new(case)?;
    let ran = symbiote_providers::seeds::slice_on(&repo, &mut vm, true)?;
    assert!(ran, "a slice cut short was never run again");
    let again = symbiote_providers::seeds::slice_on(&repo, &mut vm, true)?;
    assert!(!again, "looked for more while a failure is open");
    let [bug] = &open_bugs(&repo, false)?[..] else {
        bail!("shrunk seed claim not queued once");
    };
    let title = bug.claim.as_ref().map(|claim| claim.title.as_str());
    assert_eq!(title, Some("Simulator seed 1005 fails within 17 steps"));

    land_repair(&repo, case)?;
    let head = repo.base()?.head;
    record_escape(&repo, &mut vm, &head)?;
    skip_broken(&repo, &mut vm, &head)?;
    check_advisories(&repo)
}

fn land_repair(repo: &Repo, case: Sample) -> Result<()> {
    let mut team = script(case)?;
    team.model.calls = 1;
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
    .round(&mut team)?;
    let landed = land(repo, run)?;
    assert!(landed.outcome == Outcome::Landed);
    assert!(!actions.contains(&Action::Hunt));
    assert!(
        open_bugs(repo, false)?.is_empty(),
        "simulator claim did not land cleanly: {:?} {:?}",
        landed.outcome,
        actions
    );

    Ok(())
}

fn record_escape(repo: &Repo, vm: &mut Disposable, head: &str) -> Result<()> {
    let mut ledger: Value =
        serde_json::from_slice(&fixture_bytes(repo.state_dir.join("simulation.json"))?)?;
    assert!(
        ledger["mutants"]
            .as_array()
            .is_some_and(|m| m.iter().any(|v| v == head)),
        "landed commit not appended to simulation.json#mutants: {ledger}"
    );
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
    let mut_ran = symbiote_providers::seeds::slice_on(repo, vm, true)?;
    assert!(mut_ran, "contextual mutation slice did not run");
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
    let plain = repo.base()?.head;
    repo.record_simulation_mutant(&plain)?;
    fs::create_dir(repo.root.join("sim"))?;
    fs::write(repo.root.join("sim/check.py"), "LIMIT = 9\n")?;
    repo.git(&["add", "sim/check.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sim check"])?;
    let covered = repo.base()?.head;
    repo.record_simulation_mutant(&covered)?;
    let known = fixture_text(&path)?;
    assert!(!known.contains(&plain), "blamed for a file it never runs");
    assert!(known.contains(&covered), "forgot a fix it covers");
    fs::write(path, kept)?;
    Ok(())
}

fn skip_broken(repo: &Repo, vm: &mut Disposable, head: &str) -> Result<()> {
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
    let skip_ran = symbiote_providers::seeds::slice_on(repo, vm, true)?;
    assert!(skip_ran, "broken-load mutant slice failed to run cleanly");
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
        repo.state_dir.join("advisories.json"),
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
            }]
        }))?,
    )?;
    let adv_report = repo.report(16)?;
    let adv_inbox = repo.inbox(16)?;
    assert!(adv_report["advisories"]["reachable"] == 1);
    assert!(
        adv_report["attention"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "reachable_advisory"))
    );
    assert!(
        adv_inbox["advisories"]
            .as_array()
            .is_some_and(|a| a.len() == 1),
        "advisory surfacing failed: report={adv_report}"
    );

    Ok(())
}
