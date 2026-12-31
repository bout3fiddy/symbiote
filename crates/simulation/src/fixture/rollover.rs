use super::*;
use symbiote_providers::catalog::{ERGO, GLM, KIMI};

const ASKED: [&str; 9] = [ERGO, ERGO, GLM, ERGO, KIMI, ERGO, GLM, ERGO, KIMI];

pub(super) fn replay() -> Result<()> {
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
    let r1 = controller.continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(&repo, held)
    })?;
    let r1 = r1.context("missing phase 0 round")?;
    assert!(r1.outcome == Outcome::Ready);
    assert_eq!(team.model.turn, ASKED.len());
    let credits = [("hunt", GLM), ("judge", KIMI), ("repair", GLM)];
    credited(&repo, r1.ticket.id, &credits)?;
    let handed = [(ERGO, GLM), (ERGO, KIMI), (ERGO, GLM)];
    stood_in(&repo, (0, r1.ticket.id), &handed)?;
    let last = repo.last_run()?;
    assert_eq!(last, r1.ticket.id + 1);
    land(&repo, Some(r1))?;
    learning::derived(&mut controller, case)?;
    fs::write(&policy, r#"{"include":["other.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    team.model.phase = 1;
    team.model.turn = 0;
    let r2 = controller.round(&mut team)?;
    let r2 = r2.context("missing phase 1 round")?;
    assert!(r2.outcome == Outcome::NoFinding, "expected no finding");
    let own = "SELECT json_quote(record ->> '$.meter.model' = record ->> '$.meter.calls[0].model')
        FROM stage WHERE run > ?1 AND record ->> '$.action' = 'hunt'";
    assert_eq!(
        repo.read::<u64>(own, [last])?,
        [1],
        "credited another model"
    );
    stood_in(&repo, (last, repo.last_run()?), &[])?;
    Ok(())
}

fn credited(repo: &Repo, run: u64, credits: &[(&str, &str)]) -> Result<()> {
    let sql = "SELECT record FROM stage WHERE run <= ?1 ORDER BY run, nr";
    let stages = repo.read::<Value>(sql, [run])?;
    for (action, model) in credits {
        let stage = stages.iter().find(|stage| stage["action"] == *action);
        let meter = &stage.context("missing stage")?["meter"];
        assert_eq!(meter["model"], *model, "credited the wrong {action} model");
    }
    Ok(())
}

fn stood_in(repo: &Repo, runs: (u64, u64), expected: &[(&str, &str)]) -> Result<()> {
    let sql = "SELECT json_array(call.value ->> '$.instead_of', call.value ->> '$.model')
        FROM stage, json_each(record, '$.meter.calls') AS call
        WHERE run > ?1 AND run <= ?2 AND call.value ->> '$.instead_of' IS NOT NULL
        ORDER BY run, nr, call.key";
    let handed = repo.read::<Value>(sql, runs)?;
    assert_eq!(json!(handed), json!(expected), "hid who took over");
    Ok(())
}

struct RolloverModel {
    phase: usize,
    turn: usize,
    messages: usize,
}

impl Model for RolloverModel {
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
                let went_on = std::mem::replace(&mut self.messages, messages) + 2 == messages;
                assert_eq!(
                    went_on,
                    matches!(turn, 1 | 2 | 6),
                    "started over at turn {turn}"
                );
                let (answer, cost) = match turn {
                    0 => (json!({"command":"grep -n clampToMaximum range.ts"}), 0.01),
                    1 | 3 | 5 => bail!("Boundless HTTP 502"),
                    2 => (
                        json!({"finding":{"title":"upper bound","probe":probe}}),
                        0.04,
                    ),
                    6 => (sample(Runtime::Bun).fix(), 5.0),
                    _ => (json!({"approve":true,"reason":"supported"}), 1.5),
                };
                let usage = json!({"prompt_tokens":10,"completion_tokens":10,"cost_usd":cost});
                let answer = pair::answer(&merge_payload(&q)?, answer);
                return Ok(metered_response(answer, usage));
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
    mended("clampToMaximum(9, 9)).toBe(9)", PASSED)?;
    mended("clampToMaximum(12, 9)).toBe(Math.random())", UNSTEADY)
}

fn mended(first: &'static str, said: &'static str) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let many_lines: String = (0..1500)
        .map(|i| format!("export const line_{i} = {i}\n"))
        .collect();
    fs::write(dir.path().join(case.path), many_lines + case.source)?;
    fs::write(dir.path().join("other.ts"), "export const limit = 9\n")?;
    repo.git(&["add", case.path, "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"include":["range.ts"],"references":["other.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: MendTurnsModel {
            saw_mend: false,
            saw_patch_error: false,
            judge_turns: 0,
            case,
            first,
            said,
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
    assert_eq!(team.model.judge_turns, 120, "a judge got fewer turns");
    assert!(team.model.saw_patch_error);
    let trace = repo.inspect(run.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    let calls = stages.iter().map(|stage| &stage["meter"]["calls"]);
    let why = calls.filter_map(Value::as_array).flatten();
    let told = |call: &Value| call["summary"].to_string().contains("unchanged");
    assert!(why.into_iter().any(told), "refusal lost");
    assert!(team.model.saw_mend, "ended as {:?}", run.outcome);
    Ok(())
}

const PASSED: &str = "This does not count as a proof: every test passes";
const UNSTEADY: &str =
    "This does not count as a proof: its runs on the same code ended differently";

struct MendTurnsModel {
    saw_mend: bool,
    saw_patch_error: bool,
    judge_turns: usize,
    case: Sample,
    first: &'static str,
    said: &'static str,
}

impl Model for MendTurnsModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let msgs = q["messages"].as_array().context("missing messages")?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            if inst.contains("Your previous probe") {
                self.saw_mend = true;
                let correction = &payload["correction"];
                assert!(correction["prior"]["repair_probe"].is_object());
                let why = correction["probe_output"]
                    .as_str()
                    .context("missing reason")?;
                assert!(
                    why.starts_with(self.said),
                    "mends without the reason: {why}"
                );
                if self.said == PASSED {
                    assert!(why.contains("other.ts:1"));
                    let page = payload["source"].as_str().context("missing source")?;
                    assert!(!page.contains(self.case.before));
                    let places = &payload["places"];
                    assert_eq!(places[0]["path"], self.case.path);
                    let cited = places[0]["source"].as_str().context("missing excerpt")?;
                    assert!(cited.contains(self.case.source));
                    assert_eq!(places[1]["path"], "other.ts");
                    assert_eq!(places[1]["source"], "export const limit = 9\n");
                    assert!(inst.contains("another reachable trigger or boundary value"));
                    assert!(inst.contains("same promised result"));
                    assert!(inst.contains("the line that disproves"));
                }
                return Ok(response(
                    json!({"finding":{"title":"upper bound","probe":self.case.probe}}),
                ));
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return self.judge(msgs);
            }
            if payload["evidence"]["bugs"].is_array() {
                let fix = if payload["correction"]["patch_error"]
                    .as_str()
                    .is_some_and(|s| s.contains("your copy is unchanged"))
                {
                    self.saw_patch_error = true;
                    self.case.fix()
                } else {
                    edits(&[[self.case.path, "NONEXISTENT_TOKEN", "Math.min"]])
                };
                return Ok(response(pair::answer(&payload, fix)));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                let vote = json!({"approve":true,"reason":"supported","summary":"clean fix"});
                return Ok(response(pair::answer(&payload, vote)));
            }
            assert!(payload["places"].is_null());
            let probe = format!(
                "import {{ test, expect }} from 'bun:test'\n\
                import {{ clampToMaximum }} from './range'\n\
                console.log('Expected: other.ts:' + 1)\n\
                test('no proof yet', () => expect({})",
                self.first
            );
            let evidence = (self.said == PASSED).then_some("range.ts:1501");
            Ok(response(
                json!({"finding":{"title":"upper bound","probe":probe,"evidence":evidence}}),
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
        assert_eq!(told("30 turns and "), t >= 90, "warned at {t}");
        assert_eq!(told("You are out of turns"), t >= 120, "stopped at {t}");
        if t < 120 {
            self.judge_turns += 1;
            return Ok(response(json!({"command":format!(": {t}")})));
        }
        Ok(response(
            json!({"approve":true,"reason":"supported","summary":"range.ts:1501 uses Math.max"}),
        ))
    }
}
