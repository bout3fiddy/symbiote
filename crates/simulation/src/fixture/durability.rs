use super::*;

pub(super) fn north_star_durability_replay() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::write(
        dir.path().join("a.ts"),
        "export function a(n: number) { return n + 1 }\n",
    )?;
    fs::write(
        dir.path().join("b.ts"),
        "export function b(n: number) { return n + 2 }\n",
    )?;

    let repo = fixture_repo(dir.path())?;
    let base = repo.base()?;
    let runs_dir = repo.state_dir.join("runs");
    fs::create_dir_all(&runs_dir)?;

    history(&repo, &runs_dir, &base)?;
    verify_report(&repo)?;
    schema_repair(&repo)?;
    reject_large_edits(&repo)?;
    tools::replay_models(&repo)?;
    interrupted_history(&repo, &runs_dir, &base)
}

struct RecordedRun<'a> {
    id: u64,
    target: &'a str,
    fp: &'a str,
    outcome: Outcome,
    model: &'a str,
    nano_usd: u64,
}

fn trace(base: &symbiote_engine::Base, run: RecordedRun<'_>) -> Value {
    let RecordedRun {
        id,
        target,
        fp,
        outcome,
        model,
        nano_usd,
    } = run;
    let feedback: Option<symbiote_core::Feedback> = None;
    json!({
        "version": 1,
        "run": {
            "id": id,
            "base": { "head": base.head, "branch": base.branch },
            "target": target,
            "proposal": null
        },
        "started_ms": 1_700_000_000_000u64 + id * 1000,
        "finished_ms": 1_700_000_000_500u64 + id * 1000,
        "runtime": "bun",
        "lens": "break",
        "cached": true,
        "advice": null,
        "companions": [],
        "changed": [target],
        "outcome": outcome,
        "feedback": feedback,
        "fingerprint": fp,
        "title": format!("bug {id}"),
        "stages": [
            {
                "action": "hunt",
                "started_ms": 1_700_000_000_000u64 + id * 1000,
                "duration_ms": 100,
                "result": "proposed",
                "meter": {
                    "model": model,
                    "input_tokens": 1000,
                    "output_tokens": 100,
                    "estimated_nano_usd": nano_usd,
                    "checks": [],
                    "replays": [],
                    "guards": {}
                }
            },
            {
                "action": "prove",
                "started_ms": 1_700_000_000_100u64 + id * 1000,
                "duration_ms": 100,
                "result": "reproduced",
                "meter": { "checks": [], "replays": [], "guards": {} }
            },
            {
                "action": "judge",
                "started_ms": 1_700_000_000_200u64 + id * 1000,
                "duration_ms": 100,
                "result": "approved",
                "meter": { "model": "amazon/ergo", "checks": [], "replays": [], "guards": {} }
            }
        ]
    })
}

fn history(repo: &Repo, runs_dir: &Path, base: &symbiote_engine::Base) -> Result<()> {
    for run in [
        RecordedRun {
            id: 1,
            target: "a.ts",
            fp: "fp-durable",
            outcome: Outcome::Landed,
            model: "deepseek/deepseek-v4.1-flash-1214",
            nano_usd: 250_000_000,
        },
        RecordedRun {
            id: 2,
            target: "b.ts",
            fp: "fp-came-back",
            outcome: Outcome::Landed,
            model: "glm-5.3",
            nano_usd: 500_000_000,
        },
        RecordedRun {
            id: 3,
            target: "b.ts",
            fp: "fp-came-back",
            outcome: Outcome::Ready,
            model: "glm-5.3",
            nano_usd: 250_000_000,
        },
    ] {
        fs::write(
            runs_dir.join(format!("{}.json", run.id)),
            serde_json::to_vec(&trace(base, run))?,
        )?;
    }
    let mut st = repo.state()?;
    st.sequence = 3;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st)?)?;

    Ok(())
}

fn verify_report(repo: &Repo) -> Result<()> {
    let rep = repo.report(50)?;
    let ns = &rep["north_star"];
    assert!(ns["landed"] == 2);
    assert!(ns["ready"] == 1);
    assert!(ns["came_back"] == 1);
    assert!(ns["durable_fixes"] == 1);
    assert!(ns["verified_fixes"] == 2);
    assert!((ns["stickiness_rate"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-6);
    assert!((ns["total_usd"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6);
    assert!((ns["usd_per_durable_fix"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6);
    assert!(
        (ns["durable_fixes_per_usd"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6,
        "unexpected north_star metrics: {ns}"
    );

    Ok(())
}

fn schema_repair(repo: &Repo) -> Result<()> {
    let plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    let snap = repo.snapshot(&plan)?;
    let mut team = Team {
        model: SchemaFixModel {
            calls: 0,
            saw_schema_error: false,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut meter = symbiote_engine::Meter::default();
    let reply = team.execute(&symbiote_core::Step::Hunt, &plan, &snap, &mut meter)?;
    assert!(matches!(reply, symbiote_core::Reply::Hunt(Some(_))));
    assert!(team.model.calls == 2);
    assert!(
        team.model.saw_schema_error,
        "hunt schema recovery failed: reply={reply:?} calls={} saw={}",
        team.model.calls, team.model.saw_schema_error
    );

    Ok(())
}

struct SchemaFixModel {
    calls: usize,
    saw_schema_error: bool,
}

impl Model for SchemaFixModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            self.calls += 1;
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            let reply = if self.calls == 1 {
                json!({"title": "bad probe", "probe": "console.log(1)", "extra": true})
            } else {
                let messages = request["messages"].as_array().context("missing messages")?;
                let evidence = messages.last().and_then(|m| m["content"].as_str());
                if evidence.is_some_and(|said| said.contains("invalid claim: unknown field")) {
                    self.saw_schema_error = true;
                }
                json!({
                    "finding": {
                        "title": "off by one",
                        "probe": "import { test, expect } from 'bun:test'\n\
                            test('t', () => expect(1).toBe(2))\n"
                    },
                    "covered": "checked a.ts",
                    "notes": "benign extra key"
                })
            };
            Ok(metered_response(reply, usage))
        })
    }
}

fn reject_large_edits(repo: &Repo) -> Result<()> {
    fs::create_dir_all(repo.root.join("spec"))?;
    fs::write(repo.root.join("spec/rules.tla"), "INV == TRUE\n")?;
    let mut big = String::from("export function big(n: number) {\n");
    for i in 0..50 {
        big.push_str(&format!("  const v{i} = n + {i}\n"));
    }
    big.push_str("  return v0\n}\n");
    fs::write(repo.root.join("a.ts"), &big)?;
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "guards"])?;
    symbiote_engine::atomic(
        &repo.state_dir,
        "policy.json",
        br#"{"max_files":4,"hardening_paths":["spec/"]}"#,
    )?;
    let gplan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    let gsnap = repo.snapshot(&gplan)?;

    reject_spec_changes(&gplan, &gsnap)?;
    let delete_edit = symbiote_core::Edit {
        before: big,
        after: "export function big(n: number) { return n }\n".into(),
        invariant: None,
        companions: vec![],
        files: vec![],
        additional: vec![],
    };
    let del_err = gsnap
        .try_patched(&gplan, &delete_edit)
        .err()
        .context("expected feature deletion error")?;
    assert!(
        del_err.contains("deletes too many lines"),
        "unexpected delete error: {del_err}"
    );
    Ok(())
}

fn reject_spec_changes(gplan: &Plan, gsnap: &Snapshot) -> Result<()> {
    let spec_slot = gplan
        .context
        .iter()
        .position(|p| p == "spec/rules.tla")
        .context("missing spec slot")?;
    let mut bloat = String::from("INV == TRUE\n");
    for i in 0..85 {
        bloat.push_str(&format!("INV{i} == TRUE\n"));
    }
    let bloat_edit = symbiote_core::Edit {
        before: "return v0".into(),
        after: "return v0 + 1".into(),
        invariant: None,
        companions: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: spec_slot,
            before: "INV == TRUE\n".into(),
            after: bloat,
        }],
        additional: vec![],
    };
    let bloat_err = gsnap
        .try_patched(gplan, &bloat_edit)
        .err()
        .context("expected hardening scope limit error")?;
    assert!(
        bloat_err.contains("exceeds scope limit"),
        "unexpected bloat error: {bloat_err}"
    );
    let skip_edit = symbiote_core::Edit {
        before: "return v0".into(),
        after: "return v0 + 1".into(),
        invariant: None,
        companions: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: spec_slot,
            before: "INV == TRUE\n".into(),
            after: "INV == TRUE\ntest.skip('x', () => {})\n".into(),
        }],
        additional: vec![],
    };
    let skip_err = gsnap
        .try_patched(gplan, &skip_edit)
        .err()
        .context("expected hardening skip error")?;
    assert!(
        skip_err.contains("must not skip"),
        "unexpected skip error: {skip_err}"
    );

    Ok(())
}

fn interrupted(base: &symbiote_engine::Base, id: u64, model: &str, reason: &str) -> Value {
    json!({
        "version": 1,
        "run": {
            "id": id,
            "base": { "head": base.head, "branch": base.branch },
            "target": "a.ts",
            "proposal": null
        },
        "started_ms": 1_700_000_000_000u64 + id * 1000,
        "finished_ms": 1_700_000_000_500u64 + id * 1000,
        "runtime": "bun",
        "lens": "break",
        "cached": true,
        "advice": null,
        "companions": [],
        "changed": ["a.ts"],
        "outcome": "interrupted",
        "feedback": null,
        "fingerprint": null,
        "title": null,
        "stages": [
            {
                "action": "hunt",
                "started_ms": 1_700_000_000_000u64 + id * 1000,
                "duration_ms": 100,
                "result": "error",
                "meter": {
                    "model": model,
                    "reason": reason,
                    "input_tokens": 1000,
                    "output_tokens": 100,
                    "estimated_nano_usd": 500_000_000u64,
                    "checks": [],
                    "replays": [],
                    "guards": {}
                }
            }
        ]
    })
}

fn interrupted_history(repo: &Repo, runs_dir: &Path, base: &symbiote_engine::Base) -> Result<()> {
    for id in 4..=10u64 {
        fs::write(
            runs_dir.join(format!("{id}.json")),
            serde_json::to_vec(&interrupted(
                base,
                id,
                "deepseek/deepseek-v4.1-flash-1214",
                "expected_json",
            ))?,
        )?;
    }
    fs::write(
        runs_dir.join("11.json"),
        serde_json::to_vec(&interrupted(base, 11, "glm-5.3", "http_429"))?,
    )?;
    let mut st2 = repo.state()?;
    st2.sequence = 11;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st2)?)?;
    let picked = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "",
        0,
        (
            &["deepseek/deepseek-v4.1-flash-1214", "glm-5.3"],
            &["amazon/ergo", "glm-5.3"],
        ),
        1_700_000_020_000,
    )?;
    assert!(
        picked.hunter_model.as_deref() != Some("deepseek/deepseek-v4.1-flash-1214"),
        "bandit did not penalize repeated expected_json self-failures: {:?}",
        picked.hunter_model
    );

    Ok(())
}
