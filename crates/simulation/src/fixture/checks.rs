use super::*;
use symbiote_core::{Claim, Observation, REPLAYS};
use symbiote_engine::Sheet;
use symbiote_providers::check_sandbox;

pub(super) const RANGE_TEST: &str = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { clampToMaximum } from "./range"
test("upper bound", () => assert.equal(clampToMaximum(12, 9), 9))
test("smaller values", () => assert.equal(clampToMaximum(9, 9), 9))
"#;

pub(super) fn existing_test_history() -> Result<()> {
    let dir = tempdir()?;
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let repo = init(dir.path(), case)?;
    fs::write(repo.root.join("range.test.ts"), RANGE_TEST)?;
    repo.git(&["add", "range.test.ts"])?;
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "existing assertion",
    ])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"include":["range.ts"],"references":["range.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let plan = || {
        repo.plan_for_target(
            repo.discover(Some(Runtime::Bun))?,
            Runtime::Bun,
            case.path,
            None,
            None,
        )
    };
    let mut state = repo.state()?;
    state.record_baseline(
        plan()?.key(),
        vec![["range.test.ts".into(), "upper bound".into()]],
        false,
    );
    repo.save(&state)?;
    let mut team = Team {
        model: MultiRed {
            step: 6,
            third_probe: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let (run, actions) = run_one(&repo, &mut team)?;
    land(&repo, Some(run.clone()))?;
    assert!(!actions.contains(&Action::Hunt));
    let next = plan()?;
    assert!(next.guards.is_empty());
    assert_eq!(next.advice.fixed_here, ["upper bound"]);
    let mut run = repo.inspect(run.ticket.id, true)?;
    run["evidence"]["candidate"]["proof"]["claim"]["title"] = json!("tampered");
    keep(&repo, &run)?;
    assert!(plan().is_err(), "changed existing proof was trusted");
    Ok(())
}

pub(super) fn odd_tests() -> Result<()> {
    let twice = r#"test("upper bound", () => {})"#;
    let thrown = r#"test("thrown", () => { throw new Error("gone") })"#;
    let late = r#"test("late", () => {
    queueMicrotask(() => { throw new Error("later") })
    assert.equal(1, 2)
})"#;
    for (extra, title, is_proof) in [
        ("", "upper bound", true),
        (twice, "upper bound", false),
        (thrown, "upper bound", true),
        (thrown, "thrown", false),
        (late, "upper bound", false),
    ] {
        let dir = tempdir()?;
        let case = sample(Runtime::Bun);
        let repo = init(dir.path(), case)?;
        let tests = format!("{RANGE_TEST}{extra}\n");
        fs::write(repo.root.join("range.test.ts"), &tests)?;
        repo.git(&["add", "range.test.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "odd tests"])?;
        let found = repo.discover(Some(Runtime::Bun))?;
        let plan = repo.plan_for_target(found, Runtime::Bun, case.path, None, None)?;
        let step = Step::Prove(Claim {
            title: title.into(),
            probe: tests,
            existing: Some("range.test.ts".into()),
            ..Claim::default()
        });
        let (mut sandbox, mut sheet) = (Disposable::new(case)?, Sheet::default());
        let snapshot = repo.snapshot(&plan)?;
        let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        let Reply::Prove(seen) = reply else {
            bail!("missing replays of {title}");
        };
        assert_eq!(seen.len(), REPLAYS);
        for one in seen {
            let is_failure = matches!(one, Observation::Assertion(_));
            assert_eq!(is_failure, is_proof, "{title} beside {extra}: {one:?}");
            assert_ne!(one, Observation::Pass, "{title} beside {extra}");
        }
    }
    Ok(())
}

pub(super) fn failing_suite() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;

    install_failure_cases(&repo, dir.path())?;
    let third_probe = r#"import { test, expect } from "bun:test"
import { thirdClamp } from "./third"
test("third", () => expect(thirdClamp(12, 9)).toBe(9))"#;
    let mut team = Team {
        model: MultiRed {
            step: 0,
            third_probe: third_probe.into(),
        },
        sandbox: Disposable::new(case)?,
    };
    let base = repo.base()?;
    let (first, actions) = run_one(&repo, &mut team)?;
    let refusal = repo
        .land_run(first.ticket.id)
        .err()
        .context("unclean suite landed")?;
    assert!(
        refusal.to_string().contains("clean project checks"),
        "{refusal}"
    );
    assert_eq!(
        repo.base()?,
        base,
        "manual landing despite existing failures"
    );
    assert!(first.outcome == Outcome::Ready);
    assert!(first.ticket.target == "third.ts");
    assert!(
        !actions.contains(&Action::Baseline),
        "differential pass failed: {:?} {:?}",
        first.outcome,
        actions
    );
    let cached = repo.state()?.baseline_cache;
    assert!(cached.len() == 1);
    assert!(
        cached[0].failures.len() == 2,
        "missing 2 cached baseline failures: {cached:?}"
    );
    let second = repair_existing(&repo, &mut team)?;
    let third = repair_existing(&repo, &mut team)?;
    assert_ne!(second, third);
    Ok(())
}

fn repair_existing(repo: &Repo, team: &mut Team<MultiRed, Disposable>) -> Result<String> {
    let before = team.sandbox.trips;
    let (run, actions) = run_one(repo, team)?;
    assert_eq!(run.outcome, Outcome::Ready);
    let trips = team.sandbox.trips - before;
    assert_eq!(trips, 2, "measured the failures from before again");
    assert!(matches!(
        run.ticket.target.as_str(),
        "range.ts" | "other.ts"
    ));
    assert!(
        !actions.contains(&Action::Hunt),
        "unexpected hunt for known failed test"
    );
    let commit = run.ticket.proposal.context("missing candidate")?.commit;
    assert_eq!(
        repo.git(&["diff", "--name-only", "HEAD", &commit])?,
        run.ticket.target
    );
    Ok(run.ticket.target)
}

fn install_failure_cases(repo: &Repo, root: &Path) -> Result<()> {
    let other_src = "export const otherClamp = (n: number, limit: number) => Math.max(n, limit)\n";
    let other_test = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { otherClamp } from "./other"
test("other bound", () => assert.equal(otherClamp(12, 9), 9))
"#;
    let third_src = "export const thirdClamp = (n: number, limit: number) => Math.max(n, limit)\n";
    fs::write(root.join("range.test.ts"), RANGE_TEST)?;
    fs::write(root.join("other.ts"), other_src)?;
    fs::write(root.join("other.test.ts"), other_test)?;
    repo.git(&["add", "range.test.ts", "other.ts", "other.test.ts"])?;
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "two existing assertions",
    ])?;
    fs::write(root.join("third.ts"), third_src)?;
    repo.git(&["add", "third.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "third"])?;
    let policy = root.join(".git/policy.json");
    fs::write(
        &policy,
        r#"{
    "include": [
        "third.ts",
        "range.ts",
        "other.ts"
    ],
    "references": [
        "range.test.ts",
        "other.test.ts"
    ]
}"#,
    )?;
    repo.policy(Some(&policy))?;

    Ok(())
}

fn run_one(
    repo: &Repo,
    team: &mut Team<MultiRed, Disposable>,
) -> Result<(symbiote_engine::Record, Vec<Action>)> {
    let mut actions = Vec::new();
    let record = Controller {
        repo,
        options: Options { ..options() },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(team)?
    .context("missing round")?;

    Ok((record, actions))
}

struct MultiRed {
    step: usize,
    third_probe: String,
}

impl Model for MultiRed {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let payload: Value = serde_json::from_str(
                request["messages"][1]["content"]
                    .as_str()
                    .context("missing payload")?,
            )?;
            let target = payload["path"].as_str().unwrap_or("");
            let answer = match self.step {
                0 => {
                    assert!(target == "third.ts", "expected third.ts hunt, got {target}");
                    json!({"finding":{"title":"third clamp","probe":self.third_probe}})
                }
                1 | 2 | 4 | 5 | 6 | 7 | 9 | 10 | 11 | 12 | 14 | 15 => {
                    json!({"approve":true,"reason":"supported"})
                }
                3 => edits(&[[target, "Math.max", "Math.min"]]),
                8 | 13 => {
                    assert!(
                        target == "range.ts" || target == "other.ts",
                        "unexpected red repair target {target}"
                    );
                    edits(&[[target, "Math.max", "Math.min"]])
                }
                _ => bail!("unexpected multi-red step {}", self.step),
            };
            self.step += 1;
            Ok(response(answer))
        })
    }
}

pub(super) fn flake_and_lru_replay() -> Result<()> {
    baseline_cache();
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    flaky_round(case, false)?;
    flaky_round(case, true)
}

fn flaky_round(case: Sample, delivered: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("transient flake", () => expect(clampToMaximum(5, 5)).toBe(5))
"#;
    fs::write(dir.path().join("range.test.ts"), test)?;
    repo.git(&["add", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "flake"])?;
    let mut team = Team {
        model: script::Script::new(case),
        sandbox: FlakySandbox {
            inner: Disposable::new(case)?,
            suite_calls: 0,
            flaky_call: 1 + usize::from(delivered),
        },
    };
    if delivered {
        crate::delivery::preflight(&repo)?;
    }
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing flake run")?;
    assert!(run.outcome == Outcome::Ready);
    let calls = team.sandbox.suite_calls;
    if !delivered {
        assert_eq!(calls, 3, "flake recheck did not rescue transient failure");
        return differential_proposal(&repo, run.ticket.id);
    }
    assert_eq!(calls, 1, "a passed fix was tested again");
    let state = repo.state()?;
    assert!(
        state.baseline_cache.is_empty(),
        "a quick check is no baseline"
    );
    assert_eq!(fixes(&repo, false)?, [run.ticket.id]);
    let trace = repo.inspect(run.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    let verify = stages.iter().find(|stage| stage["action"] == "verify");
    let verify = verify.context("missing verification")?;
    assert_eq!(verify["result"], "passed");
    assert_eq!(verify["meter"]["replays"], json!(["pass", "pass", "pass"]));
    let ran = verify["meter"]["checks"].as_array().into_iter().flatten();
    let ran = ran.filter(|check| check["phase"] == "check").count();
    assert_eq!(ran, 1, "ran more than the nearest tests");
    Ok(())
}

fn baseline_cache() {
    let mut state = symbiote_engine::State::default();
    for i in 0..25 {
        state.record_baseline(format!("{i:040x}:Bun"), vec![], false);
    }
    assert!(state.baseline_cache.len() == 20);
    assert!(state.baseline_entry(&format!("{:040x}:Bun", 0)).is_none());
    assert!(state.baseline_entry(&format!("{:040x}:Bun", 5)).is_some());
    assert!(
        state.baseline_entry(&format!("{:040x}:Bun", 24)).is_some(),
        "baseline LRU eviction broken"
    );
    let key = format!("{:040x}:Bun", 24);
    for unparsed in [false, true] {
        state.record_baseline(key.clone(), Vec::new(), false);
        assert_eq!(state.baseline, key);
        let failures = if unparsed {
            Vec::new()
        } else {
            vec![["range.test.ts".into(), "upper bound".into()]]
        };
        state.record_baseline(key.clone(), failures, unparsed);
        assert!(state.baseline.is_empty());
        assert_eq!(state.baseline_cache.len(), 20);
        let entry = state.baseline_entry(&key).expect("replacement baseline");
        assert_eq!(entry.unparsed, unparsed);
        assert_eq!(entry.failures.is_empty(), unparsed);
    }
}

fn differential_proposal(repo: &Repo, id: u64) -> Result<()> {
    let trace = repo.inspect(id, false)?;
    let verify_stage = trace["stages"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["action"] == "verify"))
        .context("missing verify stage")?;
    assert!(
        verify_stage["meter"]["differential_pass"] == true,
        "missing differential_pass flag"
    );
    let review = repo.review(id)?;
    assert!(
        review["independent_review"] == true,
        "differential bundle rejected"
    );
    assert_eq!(review["proposals_only"], true);
    assert_eq!(review["published"], false);
    assert!(repo.deliveries()?.is_empty());
    let report = repo.report(1)?;
    let fixes = &report["north_star"];
    assert_eq!(fixes["ready"], 1);
    assert_eq!(fixes["differential_ready"], 1);
    assert_eq!(fixes["verified_fixes"], 0);
    assert_eq!(fixes["durable_fixes"], 0);
    assert!(fixes["usd_per_verified_fix"].is_null());
    crate::delivery::reject_unclean(repo, id)?;
    Ok(())
}

struct FlakySandbox {
    inner: Disposable,
    suite_calls: usize,
    flaky_call: usize,
}

impl Sandbox for FlakySandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        let runner = fixture_text(root.join(RUNNER))?;
        let is_suite = runner.contains(r#"\"suite\":true"#);
        if is_suite {
            self.suite_calls += 1;
            if self.suite_calls == self.flaky_call {
                let passed = json!({
                    "code": 0,
                    "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"
                });
                let result = json!({
                    "checks": false,
                    "suite_only_fail": true,
                    "probes": [passed, passed, passed],
                    "timings": [{"phase": "check", "index": 0, "code": 1, "duration_ms": 10}],
                    "guards": [],
                    "check_diagnostic": "(fail) transient flake",
                    "failed_tests": [["range.test.ts", "transient flake"]],
                });
                return Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes());
            }
        }
        self.inner.run(root)
    }
}
