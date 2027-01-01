use super::*;
use symbiote_core::{Claim, Observation, REPLAYS};
use symbiote_engine::Sheet;
use symbiote_providers::{catalog::MODELS, check_sandbox};

pub(super) const RANGE_TEST: &str = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { clampToMaximum } from "./range"
test("upper bound", () => assert.equal(clampToMaximum(12, 9), 9))
test("smaller values", () => assert.equal(clampToMaximum(9, 9), 9))
"#;

pub(super) fn existing_partner() -> Result<()> {
    same_named_sources()?;
    for existing_first in [true, false] {
        partners(existing_first, false)?;
        partners(existing_first, true)?;
    }
    Ok(())
}

fn partners(existing_first: bool, retain: bool) -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = red(dir.path(), case)?;
    if retain {
        let policy = dir.path().join(".git/policy.json");
        fs::write(&policy, r#"{"retain_regression":true}"#)?;
        repo.policy(Some(&policy))?;
    }
    let key = format!("{}:Bun", repo.base()?.head);
    observed(&repo, &key, json!([["range.test.ts", "upper bound"]]))?;
    let mut team = Team {
        model: Partners(case, existing_first),
        sandbox: Replays(Disposable::new(case)?, existing_first),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let mut held = prove_partners(&mut ctl, &mut team, case)?;
    if !existing_first {
        let sql = "UPDATE line SET body = json_set(body, '$.harm', 'high')
            WHERE kind = 'bug' AND body ->> '$.claim.severity' = 'low'";
        assert_eq!(repo.write(sql, [])?, 1);
    }
    let pending = repo.piles()?;
    let bugs = pending.piles.iter().flat_map(|pile| &pile.bugs);
    let bugs = Vec::from_iter(bugs);
    assert_eq!(bugs.len(), 2);
    assert_eq!(bugs[0].target, bugs[1].target);
    assert!(bugs.iter().all(|bug| !bug.is_urgent));
    if retain {
        return retained_partner(&mut ctl, &mut held, &bugs, existing_first);
    }
    let mut task = ctl
        .pick(&mut held, MODELS)?
        .with_context(|| format!("no repair for two proven bugs: {pending:?}"))?;
    assert_eq!(repo.working()?[0].action, Action::Repair);
    assert_eq!(repo.piles()?.chunks[&task.run].len(), 2);
    let lead = task.run;
    for action in [Action::Verify, Action::Review] {
        let work = ctl.work(task, &mut team)?;
        held.insert(lead, Some(work.continue_value().context("lost repair")?));
        task = ctl
            .pick(&mut held, MODELS)?
            .context("missing shared step")?;
        assert_eq!(repo.working()?[0].action, action);
        assert_eq!(task.run, lead);
    }
    let work = ctl.work(task, &mut team)?;
    let record = work.break_value().context("no proposal")?;
    assert_eq!(record.outcome, Outcome::Ready);
    let policy = dir.path().join(".git/policy.json");
    let original = fixture_bytes(&policy)?;
    fs::write(&policy, r#"{"include":["range.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let error = repo.review(lead).expect_err("lost the tracked test");
    assert!(format!("{error:#}").contains("existing test evidence mismatch"));
    fs::write(&policy, original)?;
    repo.policy(Some(&policy))?;
    assert_eq!(repo.review(lead)?["independent_review"], true);
    assert_eq!(team.sandbox.0.trips, 3);
    shared_cost(&repo, record)
}

fn retained_partner(
    ctl: &mut Controller<'_>,
    held: &mut Held,
    bugs: &[&symbiote_core::pile::Collected],
    existing_first: bool,
) -> Result<()> {
    let repo = ctl.repo;
    ctl.options.pile_clock = symbiote_engine::now_ms;
    assert!(
        ctl.pick(held, MODELS)?.is_none(),
        "lost the partner's required regression test"
    );
    assert!(repo.piles()?.chunks.is_empty());
    if existing_first {
        return Ok(());
    }
    let high_run = bugs
        .iter()
        .find(|bug| bug.harm == symbiote_core::Severity::High)
        .context("missing high bug")?
        .run;
    let age = "UPDATE line SET added_ms = added_ms - 300000
        WHERE kind = 'proof' AND run = ?1";
    assert_eq!(repo.write(age, [high_run])?, 1);
    let solo = ctl.pick(held, MODELS)?.context("expired high stuck")?;
    assert_eq!(solo.run, high_run);
    assert_eq!(repo.piles()?.chunks[&high_run], [high_run]);
    let other = bugs
        .iter()
        .find(|bug| bug.run != high_run)
        .context("missing existing bug")?;
    assert!(!repo.piles()?.chunks[&high_run].contains(&other.run));
    assert_eq!(repo.above(other.bug)?[0].outcome, None);
    Ok(())
}

fn prove_partners(
    ctl: &mut Controller<'_>,
    team: &mut Team<Partners, Replays>,
    case: Sample,
) -> Result<Held> {
    let repo = ctl.repo;
    let mut held = Held::new();
    for index in 0..2 {
        if index == 1 {
            assert!(ctl.pick(&mut held, MODELS)?.is_none(), "started alone");
            pair::submit(repo, case)?;
        }
        for action in [Action::Prove, Action::Judge] {
            let task = ctl.pick(&mut held, MODELS)?;
            let task = task.context("missing proof or judge")?;
            assert_eq!(repo.working()?[0].action, action);
            let run = task.run;
            let work = ctl.work(task, team)?;
            let next = work.continue_value().context("lost proof")?;
            held.insert(run, Some(next));
        }
    }
    Ok(held)
}

fn shared_cost(repo: &Repo, record: Record) -> Result<()> {
    let lead = record.ticket.id;
    let sql = "SELECT json_array(run, value ->> '$.estimated_nano_usd') FROM stage,
        json_each(record, '$.meter.calls') WHERE record ->> '$.action' IN ('repair', 'review')
        ORDER BY run, nr, key";
    let before = repo.read::<[u64; 2]>(sql, [])?;
    assert!(before.len() > 1);
    assert!(before.iter().all(|&[run, cost]| run == lead && cost > 1));
    land(repo, Some(record))?;
    let costs = repo.read::<[u64; 2]>(sql, [])?;
    assert_eq!(costs.len(), 2 * before.len());
    let (one, two) = costs.split_at(before.len());
    for ((a, b), [_, total]) in one.iter().zip(two).zip(before) {
        assert_ne!(a[0], b[0]);
        let (own, other) = if a[0] == lead { (a, b) } else { (b, a) };
        assert_eq!(own[0], lead);
        assert_eq!(own[1], total.div_ceil(2));
        assert_eq!(other[1], total / 2);
    }
    Ok(())
}

struct Partners(Sample, bool);

impl Model for Partners {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let payload = merge_payload(&request)?;
            let evidence = &payload["evidence"];
            let asked = payload["instructions"]
                .as_str()
                .context("missing instructions")?;
            if asked.contains("SKEPTICAL REFUTATION") {
                return Ok(response(json!({"approve":true,"reason":"supported"})));
            }
            let tracked = &payload["tracked_tests"];
            assert_eq!(tracked.as_array().map(Vec::len), Some(1));
            assert_eq!(tracked[0]["bug"], usize::from(!self.1));
            assert_eq!(tracked[0]["path"], "range.test.ts");
            assert_ne!(payload["probe_path"], tracked[0]["path"]);
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if let Some(bugs) = evidence["bugs"].as_array() {
                assert_eq!(bugs.len(), 2);
                let mut fix = self.0.fix();
                let mut parts = vec![];
                for (nr, bug) in bugs.iter().enumerate() {
                    let claim = &bug["claim"];
                    let tracked = claim["existing"] == "range.test.ts";
                    assert_eq!(tracked, (nr == 0) == self.1);
                    assert!(bug["failure"].is_string());
                    let rule = if tracked {
                        "Respect the cap"
                    } else {
                        "Keep negative values"
                    };
                    parts.push(json!({"bug":nr,"pieces":[0],"invariant":rule}));
                }
                fix["bugs"] = json!(parts);
                return Ok(metered_response(fix, usage));
            }
            let proof = &evidence["proof"];
            assert_eq!(proof["rest"].as_array().map(Vec::len), Some(1));
            let other = &proof["rest"][0]["proof"];
            assert_eq!(proof["claim"]["existing"].is_string(), self.1);
            assert_eq!(other["claim"]["existing"].is_string(), !self.1);
            if asked.contains("still happen with this patch?") {
                let votes = [0, 1].map(|nr| json!({"nr":nr,"approve":true,"reason":"supported"}));
                return Ok(metered_response(json!({"bugs":votes}), usage));
            }
            let answer = json!({"approve":true,"reason":"supported","bugs":[]});
            Ok(metered_response(answer, usage))
        })
    }
}

struct Replays(Disposable, bool);

impl Sandbox for Replays {
    fn machine(&self) -> &dyn Machine {
        self.0.machine()
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        let output = self.0.run(plan, root)?;
        let text = std::str::from_utf8(&output)?;
        let verdict = text
            .lines()
            .find_map(|s| s.strip_prefix("SYMBIOTE_RESULT="));
        let result: Value = serde_json::from_str(verdict.context("no result")?)?;
        let probes = result["probes"].as_array().context("missing probes")?;
        assert_eq!(probes.len(), REPLAYS);
        if self.0.trips <= 2 {
            assert!(probes.iter().all(|probe| probe["code"] == 1));
        } else {
            let extra = result["extra"].as_array().context("missing partner")?;
            assert_eq!(extra.len(), 1);
            let other = extra[0].as_array().context("missing partner probes")?;
            assert_eq!(other.len(), REPLAYS);
            for (runs, tracked) in [(probes, self.1), (other, !self.1)] {
                assert!(runs.iter().all(|probe| probe["code"] == 0));
                let matches = |probe: &Value| (probe["output"] == "passed") == tracked;
                assert!(runs.iter().all(matches));
            }
        }
        Ok(output)
    }
}

pub(super) fn existing_test_history() -> Result<()> {
    unfixable()?;
    excluded_probe()?;
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = red(dir.path(), case)?;
    let plan = || {
        repo.plan_for_target(
            repo.discover(Some(Runtime::Bun))?,
            Runtime::Bun,
            case.path,
            None,
            None,
        )
    };
    observed(
        &repo,
        &plan()?.key(),
        json!([["range.test.ts", "upper bound"]]),
    )?;
    let mut team = Team {
        model: MultiRed {
            step: 6,
            third_probe: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let (run, actions) = run_one(&repo, &mut team)?;
    let id = run.ticket.id;
    let policy = dir.path().join(".git/policy.json");
    let original = fixture_bytes(&policy)?;
    fs::write(&policy, r#"{"include":["range.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let review = repo.review(id).expect_err("sent without the test");
    assert!(format!("{review:#}").contains("existing test evidence mismatch"));
    let local = repo.land_run(id).expect_err("landed without the test");
    assert!(format!("{local:#}").contains("existing test evidence mismatch"));
    fs::write(&policy, original)?;
    repo.policy(Some(&policy))?;
    repo.review(id)?;
    land(&repo, Some(run.clone()))?;
    assert!(!actions.contains(&Action::Hunt));
    let rule = "UPDATE stage SET record = json_set(record, '$.meter.rule_id', 'bounds')
        WHERE record ->> '$.action' = 'review' AND record ->> '$.result' = 'approved' AND run = ?1";
    assert_eq!(repo.write(rule, [id])?, 1);
    let next = plan()?;
    assert_eq!(next.guards.len(), 1);
    assert_ne!(next.guards[0].0, id);
    assert_eq!(next.advice.fixed_here, [pair::TITLE, "upper bound"]);
    assert_eq!(next.advice.prior_rules, ["bounds"]);
    let mut run = repo.inspect(run.ticket.id, true)?;
    run["evidence"]["candidate"]["proof"]["claim"]["title"] = json!("tampered");
    keep(&repo, &run)?;
    assert!(plan().is_err(), "changed existing proof was trusted");
    Ok(())
}

fn excluded_probe() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = red(dir.path(), case)?;
    let key = format!("{}:Bun", repo.base()?.head);
    observed(&repo, &key, json!([["range.test.ts", "upper bound"]]))?;
    let mut team = script(case)?;
    let mut emit = |_| {};
    let mut ctl = intent::controller(&repo, &mut emit);
    let proof = ctl.pick(&mut Held::new(), MODELS)?.context("no proof")?;
    assert_eq!(repo.working()?[0].action, Action::Prove);
    let run = proof.run;
    let saved = ctl
        .work(proof, &mut team)?
        .continue_value()
        .context("lost proof")?;
    let mut held = Held::from([(run, Some(saved))]);
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"include":["range.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let next = ctl.pick(&mut held, MODELS)?.context("no resumed proof")?;
    assert!(repo.working()?.is_empty(), "sent an excluded probe");
    let run = ctl
        .work(next, &mut team)?
        .break_value()
        .context("still judging")?;
    assert_eq!(run.outcome, Outcome::Interrupted);
    Ok(())
}

fn red(root: &Path, case: Sample) -> Result<Repo> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..case
    };
    let repo = init(root, case)?;
    intent::commit(&repo, "range.test.ts", Some(RANGE_TEST))?;
    let policy = root.join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"include":["range.ts"],"references":["range.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    Ok(repo)
}

fn unfixable() -> Result<()> {
    let dir = tempdir()?;
    let case = Sample {
        after: "Math.max.bind(null, 50)",
        ..sample(Runtime::Bun)
    };
    let repo = red(dir.path(), case)?;
    let is_due = || -> Result<bool> {
        let key = format!("{}:Bun", repo.base()?.head);
        observed(&repo, &key, json!([["range.test.ts", "upper bound"]]))?;
        let (_, first) = repo.first(repo.discover(None)?, MODELS)?;
        Ok(first.is_some_and(|(step, _)| step == Action::Prove))
    };
    for _ in 0..3 {
        assert!(is_due()?, "gave up too early");
        let (run, _) = resume::paired_round(&repo, case)?;
        assert_eq!(run.outcome, Outcome::NoRepair);
    }
    assert!(!is_due()?, "the same test on the same main once more");
    intent::commit(&repo, "notes.md", Some("Something else."))?;
    assert!(!is_due()?, "nothing the test touches has changed");
    let later = format!("{}export const later = 1\n", case.source);
    intent::commit(&repo, case.path, Some(&later))?;
    assert!(is_due()?, "never looks at that test again");
    intent::commit(
        &repo,
        "range.test.ts",
        Some(&RANGE_TEST.replace("12", "13")),
    )?;
    assert!(is_due()?);
    let mut crew = hunt::Crew::new(&[], "no edit");
    crew.severity = Some(symbiote_core::Severity::High);
    assert_eq!(hunt::work_as(&repo, crew)?.0, Outcome::NoRepair);
    let sql = "SELECT json_array(id,run) FROM line WHERE kind='bug'
        AND body ->> '$.claim.existing' = 'range.test.ts' ORDER BY run DESC LIMIT 1";
    let [id, run] = repo.read::<[u64; 2]>(sql, [])?[0];
    resume::charge_run(&repo, run, symbiote_core::Severity::High.limit_nano_usd())?;
    assert!(repo.above(id)?[0].bug()?.rest_until_ms.is_some());
    let partner = repo.last_run()?;
    assert_eq!(partner, run + 1);
    resume::charge_run(
        &repo,
        partner,
        symbiote_core::Severity::Medium.limit_nano_usd(),
    )?;
    intent::commit(&repo, case.path, Some(case.source))?;
    assert!(!is_due()?, "a changed target bypassed the rest");
    Ok(())
}

fn same_named_sources() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let test = "from clamp import clamp\n\n\ndef test_upper():\n    assert clamp(12, 9) == 9\n";
    intent::commit(&repo, "tests/test_clamp.py", Some(test))?;
    let proven = || -> Result<Option<String>> {
        let key = format!("{}:Python", repo.base()?.head);
        observed(&repo, &key, json!([["tests/test_clamp.py", "test_upper"]]))?;
        let (plan, first) = repo.first(repo.discover(None)?, MODELS)?;
        let is_proof = first.is_some_and(|(step, _)| step == Action::Prove);
        Ok(is_proof.then_some(plan.target))
    };
    assert_eq!(proven()?.as_deref(), Some(case.path));
    intent::commit(&repo, "other/clamp.py", Some(case.source))?;
    assert_eq!(proven()?, None, "guessed between two sources of one name");
    intent::commit(&repo, "other/clamp.py", None)?;
    assert_eq!(proven()?.as_deref(), Some(case.path));
    Ok(())
}

pub(super) fn odd_tests() -> Result<()> {
    let twice = r#"test("upper bound", () => {})"#;
    let thrown = r#"test("thrown", () => { throw new Error("gone") })"#;
    let late = r#"test("late", () => {
    queueMicrotask(() => { throw new Error("later") })
    assert.equal(1, 2)
})"#;
    let grouped = r#"require("bun:test").describe("a", () => test("b > c", () => {
    assert.equal(1, 2)
}))"#;
    let killed = r#"require("bun:test").afterAll(() => process.kill(process.pid, "SIGTERM"))"#;
    let lives = [
        ("", "upper bound", true),
        (killed, "upper bound", false),
        (twice, "upper bound", false),
        (thrown, "upper bound", true),
        (thrown, "thrown", false),
        (late, "upper bound", true),
        (late, "late", false),
        (grouped, "a > b > c", true),
    ];
    abreast(&lives, |&(extra, title, is_proof)| {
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
        Ok(())
    })
    .map(drop)
}

const THIRD: &str = "export const thirdClamp = (n: number, limit: number) => Math.max(n, limit)\n";
const THIRD_PROBE: &str = r#"import { test, expect } from "bun:test"
import { thirdClamp } from "./third"
test("third", () => expect(thirdClamp(12, 9)).toBe(9))"#;

pub(super) fn failing_suite() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;

    install_failure_cases(&repo, dir.path())?;
    let mut team = Team {
        model: MultiRed {
            step: 0,
            third_probe: THIRD_PROBE.into(),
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
    let known = repo.read::<Vec<Value>>("SELECT failures FROM baseline", [])?;
    assert_eq!(known.iter().map(Vec::len).collect::<Vec<_>>(), [2]);
    repair_existing(&repo, &mut team)?;
    Ok(())
}

fn repair_existing(repo: &Repo, team: &mut Team<MultiRed, Disposable>) -> Result<()> {
    let before = team.sandbox.trips;
    let (run, actions) = run_one(repo, team)?;
    assert_eq!(run.outcome, Outcome::Ready);
    let trips = team.sandbox.trips - before;
    assert_eq!(trips, 3, "two proofs and one verification");
    assert_eq!(actions.iter().filter(|a| **a == Action::Prove).count(), 2);
    assert_eq!(actions.iter().filter(|a| **a == Action::Verify).count(), 1);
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
        "other.ts\nrange.ts"
    );
    Ok(())
}

fn install_failure_cases(repo: &Repo, root: &Path) -> Result<()> {
    let other_src = "export const otherClamp = (n: number, limit: number) => Math.max(n, limit)\n";
    let other_test = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { otherClamp } from "./other"
test("other bound", () => assert.equal(otherClamp(12, 9), 9))
"#;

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
    fs::write(root.join("third.ts"), THIRD)?;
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
    .continue_round(team, (0, Held::new()), |team, _, held| {
        if team.model.third_probe.is_empty() {
            pair::join(repo, held)?;
        } else if team.model.step <= 3 {
            let third = Sample {
                path: "third.ts",
                source: THIRD,
                probe: THIRD_PROBE,
                ..sample(Runtime::Bun)
            };
            pair::join_for(repo, held, third)?;
        }
        Ok(())
    })?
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
            let stage = merge_payload(&request)?;
            if !self.third_probe.is_empty() && self.step >= 6 {
                self.step += 1;
                return existing_answer(&stage);
            }
            let answer = match self.step {
                0 => {
                    assert!(target == "third.ts", "expected third.ts hunt, got {target}");
                    json!({"finding":{"title":"third clamp","probe":self.third_probe}})
                }
                1 | 2 | 4 | 5 | 6 | 7 | 9 | 10 => {
                    json!({"approve":true,"reason":"supported"})
                }
                3 => edits(&[[target, "Math.max", "Math.min"]]),
                8 => {
                    assert!(
                        target == "range.ts" || target == "other.ts",
                        "unexpected red repair target {target}"
                    );
                    edits(&[[target, "Math.max", "Math.min"]])
                }
                _ => bail!("unexpected multi-red step {}", self.step),
            };
            self.step += 1;
            Ok(response(pair::answer(&merge_payload(&request)?, answer)))
        })
    }
}

fn existing_answer(stage: &Value) -> Result<Value> {
    let bugs = &stage["evidence"]["bugs"];
    let approve = json!({"approve":true,"reason":"supported"});
    if let Some(bugs) = bugs.as_array() {
        let paths = bugs.iter().filter_map(|b| b["path"].as_str());
        let paths: Vec<_> = paths.collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&"other.ts") && paths.contains(&"range.ts"));
        let mut fix = edits(
            &paths
                .iter()
                .map(|p| [*p, "Math.max", "Math.min"])
                .collect::<Vec<_>>(),
        );
        fix["bugs"] = json!([{"bug":0,"pieces":[0]},{"bug":1,"pieces":[1]}]);
        return Ok(response(fix));
    }
    if stage["evidence"]["proof"]["rest"].is_array() {
        let mut answer = approve;
        if stage["instructions"].to_string().contains("still happen") {
            answer = json!({"bugs":[{"nr":0,"approve":true},{"nr":1,"approve":true}]});
        } else {
            answer["bugs"] = json!([]);
        }
        return Ok(response(answer));
    }
    assert!(
        stage["instructions"]
            .to_string()
            .contains("SKEPTICAL REFUTATION")
    );
    Ok(response(approve))
}

pub(super) fn flake_and_lru_replay() -> Result<()> {
    baselines()?;
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let test = Some("range.test.ts");
    flaky_round(case, false, test, &[1, 2])?;
    flaky_round(case, false, test, &[1])?;
    flaky_round(case, false, Some("absent.test.ts"), &[1])?;
    flaky_round(case, false, None, &[1])?;
    flaky_round(case, true, test, &[1])?;
    flaky_round(case, true, test, &[2])
}

fn flaky_round(
    case: Sample,
    delivered: bool,
    file: Option<&'static str>,
    flaky_calls: &'static [usize],
) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("transient flake", () => expect(clampToMaximum(5, 5)).toBe(5))
"#;
    fs::write(dir.path().join("range.test.ts"), test)?;
    repo.git(&["add", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "flake"])?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: script::Script::new(case),
        sandbox: FlakySandbox {
            inner: Disposable::new(case)?,
            suite_calls: 0,
            flaky_calls,
            file,
        },
    };
    if delivered {
        crate::delivery::preflight(&repo)?;
    }
    let mut emit = |_| {};
    let mut ctl = intent::controller(&repo, &mut emit);
    let run = ctl.round(&mut team)?.context("missing flake run")?;
    assert_eq!(run.outcome, Outcome::Ready, "flake {flaky_calls:?}");
    let calls = team.sandbox.suite_calls;
    if !delivered {
        if flaky_calls.contains(&2) {
            assert_eq!(calls, 2);
            return differential_proposal(&repo, run.ticket.id);
        }
        let extra = usize::from(file.is_some()) + usize::from(file == Some("range.test.ts"));
        assert_eq!(calls, 2 + extra);
        if file.is_some() {
            let fixes = &repo.report(1)?["north_star"];
            assert_eq!(fixes["differential_ready"], 0);
            assert_eq!(repo.land_run(run.ticket.id)?.outcome, Outcome::Landed);
            return Ok(());
        }
        let trace = repo.inspect(run.ticket.id, false)?;
        let told = trace["stages"].to_string();
        assert!(told.contains("failed once and passed when it ran again"));
        return Ok(());
    }
    let due = [2, 1][usize::from(!flaky_calls.contains(&1))];
    assert_eq!(calls, due, "one more run for a failure alone");
    let sql = "SELECT failures FROM baseline WHERE instr(key, ' ') = 0";
    let known = repo.read::<Value>(sql, [])?;
    assert!(known.is_empty(), "a quick check is no baseline");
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

pub(super) fn observed(repo: &Repo, key: &str, failures: Value) -> Result<()> {
    let sql = "INSERT OR REPLACE INTO baseline VALUES (?1, ?2)";
    assert_eq!(repo.write(sql, [key, &failures.to_string()])?, 1);
    Ok(())
}

fn baselines() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let key = |nr: u32| format!("{nr:040x}:Bun");
    let red = json!([["range.test.ts", "upper bound"]]);
    for (nr, failures) in (0..25).map(|nr| (nr, json!([]))).chain([(5, red.clone())]) {
        observed(&repo, &key(nr), failures)?;
    }
    let sql = "SELECT json_array(key, json(failures)) FROM baseline ORDER BY rowid";
    let known = repo.read::<(String, Value)>(sql, [])?;
    assert_eq!(known.len(), 20);
    assert_eq!(known[0].0, key(6), "forgot one that is newer");
    assert_eq!(known[19], (key(5), red));
    Ok(())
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
    flaky_calls: &'static [usize],
    file: Option<&'static str>,
}

impl Sandbox for FlakySandbox {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        let runner = fixture_text(root.join(RUNNER))?;
        let is_suite = runner.contains(r#"\"suite\":true"#);
        if is_suite {
            self.suite_calls += 1;
            assert_eq!(plan.recipe.is_patient, self.suite_calls > 1);
            if runner.contains("./range.test.ts") {
                assert_eq!(runner.contains("--timeout"), plan.recipe.is_patient);
            }
            if self.suite_calls >= 3 && self.file.is_some() {
                let targeted = self.suite_calls == 3 && self.file == Some("range.test.ts");
                assert_eq!(runner.contains("./range.test.ts"), targeted);
            }
            if self.flaky_calls.contains(&self.suite_calls) {
                let passed = json!({
                    "code": 0,
                    "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"
                });
                let result = json!({
                    "checks": false,
                    "suite_only_fail": self.file.is_some(),
                    "probes": [passed, passed, passed],
                    "extra": if runner.contains(r#"\"extra\":[{"#) {
                        json!([[passed, passed, passed]])
                    } else { json!([]) },
                    "timings": [{"phase": "check", "index": 0, "code": 1, "duration_ms": 10}],
                    "guards": [],
                    "check_diagnostic": "(fail) transient flake",
                    "failed_tests": if let Some(file) = self.file {
                        json!([[file, "transient flake"]])
                    } else {
                        json!([])
                    },
                });
                return Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes());
            }
        }
        self.inner.run(plan, root)
    }
}
