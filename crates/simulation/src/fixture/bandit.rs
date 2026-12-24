use super::*;
use symbiote_providers::catalog::{ERGO, FIXER, HUNTER, SECOND};

const ASKED: [&str; 9] = [ERGO, ERGO, FIXER, HUNTER, ERGO, ERGO, FIXER, ERGO, SECOND];

pub(super) fn bandit_and_rollover_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("other.ts"),
        "export const noop = (x: number) => x\n",
    )?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let mut team = Team {
        model: RolloverModel {
            phase: 0,
            turn: 0,
            messages: 0,
            resting: &[],
        },
        sandbox: Disposable::new(case)?,
    };
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"include":["range.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let mut controller = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    };
    let r1 = controller.round(&mut team)?;
    let r1 = r1.context("missing phase 0 round")?;
    assert!(r1.outcome == Outcome::Ready);
    assert_eq!(team.model.turn, ASKED.len());
    let credits = [("hunt", FIXER), ("judge", ERGO), ("repair", FIXER)];
    credited(&repo, r1.ticket.id, &credits)?;
    let handed = [(ERGO, FIXER), (ERGO, FIXER)];
    stood_in(&repo, r1.ticket.id, &handed)?;
    land(&repo, Some(r1))?;
    fs::write(&policy, r#"{"include":["other.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    team.model.phase = 1;
    team.model.turn = 0;
    team.model.resting = &[ERGO, FIXER, HUNTER];
    let r2 = controller.round(&mut team)?;
    let r2 = r2.context("missing phase 1 round")?;
    assert!(r2.outcome == Outcome::NoFinding, "expected no finding");
    credited(&repo, r2.ticket.id, &[("hunt", SECOND)])?;
    stood_in(&repo, r2.ticket.id, &[(FIXER, SECOND)])?;
    fs::write(&policy, r#"{"include":["range.ts","other.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let (hb, hg) = team.hunters();
    let st = repo.state()?;
    let plan = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
        (hb, hg),
        symbiote_engine::now_ms()?,
    )?;
    assert!(plan.target == "range.ts");
    assert!(
        plan.lens == symbiote_core::Lens::Guards,
        "bandit cost inversion: winner range.ts lost to loser other.ts: target={} lens={:?}",
        plan.target,
        plan.lens
    );
    tiny_file_waits()
}

fn credited(repo: &Repo, run: u64, credits: &[(&str, &str)]) -> Result<()> {
    let trace = repo.inspect(run, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    for (action, model) in credits {
        let stage = stages.iter().find(|stage| stage["action"] == *action);
        let meter = &stage.context("missing stage")?["meter"];
        assert_eq!(meter["model"], *model, "credited the wrong {action} model");
    }
    Ok(())
}

fn stood_in(repo: &Repo, run: u64, expected: &[(&str, &str)]) -> Result<()> {
    let sql = "SELECT json_array(call.value ->> '$.instead_of', call.value ->> '$.model')
        FROM stage, json_each(record, '$.meter.calls') AS call
        WHERE run = ?1 AND call.value ->> '$.instead_of' IS NOT NULL ORDER BY nr, call.key";
    let handed = repo.read::<Value>(sql, [run])?;
    assert_eq!(json!(handed), json!(expected), "hid who took over");
    Ok(())
}

fn tiny_file_waits() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let choose = || repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0);
    assert_eq!(choose()?.target, "range.ts");
    let line = "export const pad = 'xxxxxxxxxxxx'\n";
    let wide = format!("export const pad = '{}'\n", "x".repeat(12_000));
    for (files, next, why) in [
        (
            [("tiny.ts", line.to_owned()), ("wide.ts", wide.clone())],
            "wide.ts",
            "a tiny file was hunted first",
        ),
        (
            [("wide.ts", wide + line), ("worn.ts", line.repeat(300))],
            "worn.ts",
            "much fresh code waited behind little",
        ),
        (
            [("vast.ts", line.repeat(900)), ("worn.ts", line.repeat(301))],
            "worn.ts",
            "a vast change hid a file that keeps changing",
        ),
    ] {
        for (name, source) in files {
            fs::write(dir.path().join(name), source)?;
            repo.git(&["add", name])?;
        }
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", next])?;
        assert_eq!(choose()?.target, next, "{why}");
    }
    let mut state = repo.state()?;
    for (id, commit) in [(1, "HEAD~1"), (2, "HEAD")] {
        let fixed = durability::RecordedRun {
            id,
            target: "range.ts",
            fp: commit,
            outcome: Outcome::Landed,
            model: ERGO,
            nano_usd: 0,
        };
        let mut run = durability::trace(&repo.base()?, fixed);
        let merged = repo.git(&["rev-parse", commit])?;
        run["delivery"] = json!({"repository":"own/fix","merged":merged.trim(),
            "gate":"passed","outcome":"landed"});
        keep(&repo, &run)?;
    }
    state.sequence = 2;
    repo.save(&state)?;
    assert_eq!(choose()?.target, "wide.ts", "its own fixes drew it back");
    Ok(())
}

struct RolloverModel {
    phase: usize,
    turn: usize,
    messages: usize,
    resting: &'static [&'static str],
}

impl Model for RolloverModel {
    fn is_resting(&self, model: &str) -> bool {
        self.resting.contains(&model)
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let turn = self.turn;
            self.turn += 1;
            let probe = "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\n\
            test('r', () => expect(clampToMaximum(12, 9)).toBe(9))";
            if self.phase == 0 {
                assert_eq!(q["model"], ASKED[turn], "wrong model at turn {turn}");
                let messages = q["messages"].as_array().map_or(0, Vec::len);
                let went_on = std::mem::replace(&mut self.messages, messages) + 1 == messages;
                assert_eq!(
                    went_on,
                    matches!(turn, 2 | 6),
                    "started over at turn {turn}"
                );
                let (answer, cost) = match turn {
                    0 => (json!({"search":"clampToMaximum"}), 0.01),
                    1 | 3 | 5 => bail!("Boundless HTTP 502"),
                    2 => (
                        json!({"finding":{"title":"upper bound","probe":probe}}),
                        0.04,
                    ),
                    6 => (sample(Runtime::Bun).fix(), 5.0),
                    _ => (json!({"approve":true,"reason":"supported"}), 1.5),
                };
                return Ok(json!({
                    "usage":{"prompt_tokens":10,"completion_tokens":10,"cost_usd":cost},
                    "choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]
                }));
            }
            Ok(json!({
                "usage":{"prompt_tokens":10,"completion_tokens":10,"cost_usd":0.05},
                "choices": [{
                    "finish_reason": "stop",
                    "message":{
                        "content": json!({
                            "finding": null
                        }).to_string()
                    }
                }]
            }))
        })
    }
}

pub(super) fn mend_turns_and_patch_error_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let many_lines: String = (0..30)
        .map(|i| format!("export const line_{i} = {i}\n"))
        .collect();
    fs::write(dir.path().join("other.ts"), many_lines)?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"include":["range.ts"],"references":["other.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: MendTurnsModel {
            stage_calls: 0,
            saw_mend: false,
            saw_patch_error: false,
            saw_skip: false,
            judge_turns: 0,
            case,
        },
        sandbox: Disposable::new(case)?,
    };
    let run = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing mend/turns run")?;
    assert!(run.outcome == Outcome::Ready);
    assert!(team.model.saw_mend);
    assert_eq!(team.model.judge_turns, 60, "a judge got fewer turns");
    assert!(team.model.saw_patch_error);
    let trace = repo.inspect(run.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    let calls = stages.iter().map(|stage| &stage["meter"]["calls"]);
    let why = calls.filter_map(Value::as_array).flatten();
    let told = |call: &Value| call["summary"].to_string().contains("not found");
    assert!(why.into_iter().any(told), "refusal lost");
    assert!(
        team.model.saw_skip,
        "outcome={:?} mend={} patch_error={} skip={}",
        run.outcome, team.model.saw_mend, team.model.saw_patch_error, team.model.saw_skip
    );
    Ok(())
}

struct MendTurnsModel {
    stage_calls: usize,
    saw_mend: bool,
    saw_patch_error: bool,
    saw_skip: bool,
    judge_turns: usize,
    case: Sample,
}

impl Model for MendTurnsModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let msgs = q["messages"].as_array().context("missing messages")?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            if inst.contains("did not produce a deterministic assertion failure") {
                self.saw_mend = true;
                assert!(
                    payload["correction"]["prior"]["repair_probe"].is_object(),
                    "missing repair_probe in mend turn"
                );
                return Ok(response(
                    json!({"finding":{"title":"upper bound","probe":self.case.probe}}),
                ));
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return self.judge(msgs);
            }
            if inst.contains("Fix ONLY the single proven") {
                if payload["correction"]["patch_error"]
                    .as_str()
                    .is_some_and(|s| s.contains("before substring not found"))
                {
                    self.saw_patch_error = true;
                    return Ok(response(self.case.fix()));
                }
                return Ok(response(edits(&[[
                    self.case.path,
                    "NONEXISTENT_TOKEN",
                    "Math.min",
                ]])));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                return Ok(response(
                    json!({"approve":true,"reason":"supported","summary":"clean fix"}),
                ));
            }
            self.stage_calls += 1;
            let passing_probe = "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\n\
            test('passes unmodified', () => expect(clampToMaximum(5, \
            5)).toBe(5))";
            Ok(response(
                json!({"finding":{"title":"upper bound","probe":passing_probe}}),
            ))
        })
    }
}

impl MendTurnsModel {
    fn judge(&mut self, msgs: &[Value]) -> Result<Value> {
        let told = |text: &str| {
            let mut texts = msgs.iter().filter_map(|m| m["content"].as_str());
            texts.any(|s| s.contains(text))
        };
        let t = self.judge_turns;
        assert_eq!(
            told("You are nearly out of turns"),
            t >= 45,
            "warned at {t}"
        );
        assert_eq!(told("You are out of turns"), t >= 60, "stopped at {t}");
        if t < 60 {
            self.judge_turns += 1;
            if t == 1 {
                if let Some(last) = msgs.last().and_then(|m| m["content"].as_str())
                    && last.contains("next_skip")
                {
                    self.saw_skip = true;
                }
                return Ok(response(
                    json!({"search":"line_","prefix":"other.ts","skip":24}),
                ));
            }
            if t == 0 {
                return Ok(response(json!({"search":"line_","prefix":"other.ts"})));
            }
            return Ok(response(json!({"search":format!("probe_sym_{t}")})));
        }
        Ok(response(
            json!({"approve":true,"reason":"supported","summary":"line 1 uses Math.max"}),
        ))
    }
}
