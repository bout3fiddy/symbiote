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

    history(&repo, &base)?;
    verify_report(&repo)?;
    schema_repair(&repo)?;
    reject_large_edits(&repo)?;
    tools::replay_models(&repo)?;
    retries::replay(&repo)?;
    interrupted_history(&repo, &base)?;
    returned(&repo, &base)
}

pub(super) struct RecordedRun<'a> {
    pub(super) id: u64,
    pub(super) target: &'a str,
    pub(super) fp: &'a str,
    pub(super) outcome: Outcome,
    pub(super) model: &'a str,
    pub(super) nano_usd: u64,
}

pub(super) fn trace(base: &symbiote_engine::Base, run: RecordedRun<'_>) -> Value {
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

fn history(repo: &Repo, base: &symbiote_engine::Base) -> Result<()> {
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
            outcome: Outcome::Landed,
            model: "glm-5.3",
            nano_usd: 250_000_000,
        },
    ] {
        keep(repo, &trace(base, run))?;
    }
    Ok(())
}

fn verify_report(repo: &Repo) -> Result<()> {
    let rep = repo.report(50)?;
    let ns = &rep["north_star"];
    assert!(ns["landed"] == 3);
    assert!(ns["ready"] == 0);
    assert!(ns["came_back"] == 1);
    assert!(ns["durable_fixes"] == 2);
    assert!(ns["verified_fixes"] == 2);
    assert!((ns["stickiness_rate"].as_f64().unwrap_or(0.0) - 2.0 / 3.0).abs() < 1e-6);
    assert!((ns["total_usd"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6);
    assert!((ns["usd_per_durable_fix"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-6);
    assert!(
        (ns["durable_fixes_per_usd"].as_f64().unwrap_or(0.0) - 2.0).abs() < 1e-6,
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
    let mut sheet = symbiote_engine::Sheet::default();
    let reply = team.execute(&symbiote_core::Step::Hunt, &plan, &snap, &mut sheet)?;
    let symbiote_core::Reply::Hunt(Some(found)) = &reply else {
        bail!("no find: {reply:?}");
    };
    assert_eq!(found.title, "off by one ".repeat(15)[..160]);
    assert!(found.existing.is_none());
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
                        "title": "off by\none ".repeat(20),
                        "existing": "a.ts",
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
    let small = "export function big(n: number) { return n }\n";
    let copied = |lines| big.clone() + &"export const copy = 1\n".repeat(lines);
    for (after, refusal) in [
        (small.into(), "deletes too many lines"),
        (copied(100), ""),
        (copied(101), "adds 101 lines net"),
    ] {
        let spec = [
            "spec/rules.tla",
            "INV == TRUE\n",
            "INV == TRUE\nINV2 == TRUE\n",
        ];
        let edit = whole(gsnap.path(), edits(&[["a.ts", &big, &after], spec]))?;
        let why = gsnap.try_patched(&gplan, &edit).err().unwrap_or_default();
        assert!(why.contains(refusal), "unexpected refusal: {why}");
        assert_eq!(why.is_empty(), refusal.is_empty(), "{why}");
    }
    Ok(())
}

fn reject_spec_changes(gplan: &Plan, gsnap: &Snapshot) -> Result<()> {
    let fix = ["a.ts", "return v0", "return v0 + 1"];
    let mut bloat = String::from("INV == TRUE\n");
    for i in 0..85 {
        bloat.push_str(&format!("INV{i} == TRUE\n"));
    }
    let bloat = ["spec/rules.tla", "INV == TRUE\n", &bloat];
    let bloat_edit = whole(gsnap.path(), edits(&[fix, bloat]))?;
    let bloat_err = gsnap
        .try_patched(gplan, &bloat_edit)
        .err()
        .context("expected hardening scope limit error")?;
    assert!(
        bloat_err.contains("exceeds scope limit"),
        "unexpected bloat error: {bloat_err}"
    );
    let skip = "INV == TRUE\ntest.skip('x', () => {})\n";
    let skip = ["spec/rules.tla", "INV == TRUE\n", skip];
    let skip_edit = whole(gsnap.path(), edits(&[fix, skip]))?;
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

pub(super) fn interrupted(
    base: &symbiote_engine::Base,
    id: u64,
    model: &str,
    reason: &str,
) -> Value {
    json!({
        "version": 1,
        "harness_epoch": symbiote_core::HARNESS_EPOCH,
        "run": {
            "id": id,
            "base": { "head": base.head, "branch": base.branch },
            "target": "a.ts",
            "proposal": null
        },
        "started_ms": 1_700_000_000_000u64 + id * 1000,
        "finished_ms": 1_700_000_000_500u64 + id * 1000,
        "runtime": "bun",
        "lens": if id.is_multiple_of(2) { "break" } else { "guards" },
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

const HUNTERS: [&str; 2] = ["deepseek/deepseek-v4.1-flash-1214", "glm-5.3"];

fn returned(repo: &Repo, base: &symbiote_engine::Base) -> Result<()> {
    for (id, change, count) in [
        (21, ("/run/undo", json!({"commit":base.head})), 1),
        (22, ("/started_ms", json!(1_700_000_001_000_u64)), 1),
        (23, ("/outcome", json!("ready")), 1),
        (24, ("/feedback", json!("false-positive")), 1),
        (25, ("/run/undo", Value::Null), 3),
    ] {
        let run = RecordedRun {
            id,
            target: "a.ts",
            fp: "fp-durable",
            outcome: Outcome::Landed,
            model: "glm-5.3",
            nano_usd: 0,
        };
        let mut run = trace(base, run);
        run["run"]["undo"] = Value::Null;
        *run.pointer_mut(change.0).context("no such part")? = change.1;
        keep(repo, &run)?;
        let came_back = &repo.report(50)?["north_star"]["came_back"];
        assert_eq!(came_back, count, "after run {id}");
    }
    Ok(())
}

fn interrupted_history(repo: &Repo, base: &symbiote_engine::Base) -> Result<()> {
    let interrupted = |base, id, model, reason| {
        let mut run = interrupted(base, id, model, reason);
        run["finished_ms"] = json!(symbiote_engine::now_ms()?);
        Ok::<_, anyhow::Error>(run)
    };
    for id in 4..=10u64 {
        keep(repo, &interrupted(base, id, HUNTERS[0], "expected_json")?)?;
    }
    keep(repo, &interrupted(base, 11, "glm-5.3", "http_429")?)?;
    for id in 12..=20u64 {
        let mut retest = interrupted(base, id, "glm-5.3", "expected_json")?;
        let mut prove = retest["stages"][0].clone();
        prove["action"] = "prove".into();
        retest["stages"] = json!([prove, retest["stages"][0]]);
        keep(repo, &retest)?;
    }
    let hunts = &repo.report(50)?["standings"]["hunt"];
    let tries = |model: &str, kind: &str| hunts[model][kind]["tries"].as_f64().unwrap_or(0.0);
    let tried = |model| (tries(model, "sound") + tries(model, "unsound")).round();
    assert_eq!(
        HUNTERS.map(tried),
        [7.0, 0.0],
        "failed hunts must count and tests of a known bug must not"
    );

    Ok(())
}
