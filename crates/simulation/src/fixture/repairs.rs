use super::*;
use symbiote_core::knobs::{Effort, KNOBS, Knobs, Trial, Writer};
use symbiote_core::{Claim, Lens, Proof};
use symbiote_providers::catalog::{CONTEXT_BYTES_MAX, DEEPSEEK, ERGO, GLM, KIMI, author};

const CROWD_BYTES: usize = CONTEXT_BYTES_MAX - 20 * 1024;

pub(super) const TRIAL: Trial = Trial {
    name: "fixture",
    b: Knobs {
        repair: [Effort::Low, Effort::High],
        writers: [Writer::Kimi, Writer::Ergo],
        recording: true,
        ..KNOBS
    },
};

pub(super) fn revision_replay() -> Result<()> {
    revise(None)?;
    revise(Some(TRIAL))?;
    crowded()?;
    lost_recording()
}

fn crowded() -> Result<()> {
    let case = sample(Runtime::Python);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let runtime = Some(case.runtime);
    let plan = repo.plan_at("HEAD", case.path, Lens::Break, "fixture", runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let step = Step::Repair(Proof {
        claim: Claim {
            title: "upper bound".into(),
            probe: case.probe.into(),
            ..Claim::default()
        },
        failure: "12 != 9".into(),
        judge_reasons: vec![],
    });
    for (bytes, asked) in [(1, 2), (CROWD_BYTES, 1)] {
        let mut team = Team {
            model: Rambler(case, bytes, 0),
            sandbox: early::Checks::new(case, early::Fault::None),
        };
        let mut sheet = symbiote_engine::Sheet::default();
        let reply = team.execute(&step, &plan, &snapshot, &mut sheet)?;
        assert_eq!(team.model.2, asked, "corrected {bytes} bytes");
        assert_eq!(reply.repair_failed(), asked == 1);
    }
    Ok(())
}

struct Rambler(Sample, usize, usize);

impl Model for Rambler {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let Self(case, bytes, asked) = self;
            if request["model"] != ERGO {
                return Ok(response(json!({"approve":true})));
            }
            *asked += 1;
            let lost = "?".repeat(*bytes);
            Ok(response(match asked {
                1 => edits(&[[case.path, &lost, "y"]]),
                _ => case.fix(),
            }))
        })
    }
}

fn lost_recording() -> Result<()> {
    let case = Sample {
        source: "delete process.env.SYMBIOTE_RECORDING\nexport const clampToMaximum = \
            (n: number, limit: number) => Math.max(n, limit)\n",
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    take_side_a(&repo)?;
    let b = Knobs {
        recording: true,
        ..KNOBS
    };
    let trial = Some(Trial { b, ..TRIAL });
    let mut ctl = Controller {
        repo: &repo,
        options: Options { trial, ..options() },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut script(case)?)?.context("no round")?;
    assert_eq!(run.outcome, Outcome::Ready, "a lost recording cost a fix");
    let run = repo.inspect(run.ticket.id, false)?;
    assert_eq!(run["knobs"]["recording"], true, "nothing was asked for");
    assert!(!run["stages"].to_string().contains("\"recording\":"));
    Ok(())
}

pub(super) fn take_side_a(repo: &Repo) -> Result<()> {
    let mut run = durability::interrupted(&repo.base()?, 1, ERGO, "http_429");
    run["trial"] = json!({"trial":TRIAL.name,"side":"a","hunter":ERGO});
    let mut judged = run["stages"][0].clone();
    (judged["action"], judged["result"]) = ("judge".into(), "approved".into());
    run["stages"] = json!([run["stages"][0], judged]);
    keep(repo, &run)?;
    let mut state = repo.state()?;
    state.sequence = 1;
    repo.save(&state)
}

fn revise(trial: Option<Trial>) -> Result<()> {
    let case = Sample {
        probe: r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("limit", () => {
    expect(clampToMaximum(12, 9, "two  spaces\n", { deep: [1] })).toBe(9)
})"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true,"max_files":8}"#)?;
    repo.policy(Some(&policy))?;
    take_side_a(&repo)?;
    let knobs = trial.map_or(KNOBS, |trial| trial.b);
    let mut team = Team {
        model: Repair(0, case, knobs),
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options { trial, ..options() },
        emit: &mut |_| {},
    };
    let r = ctl.round(&mut team)?.context("no repair")?;
    assert!(r.outcome == Outcome::Ready);
    let run = repo.inspect(2, false)?;
    assert!(team.model.0 == 18, "revision failed {:?}", run["stages"]);
    assert_eq!(run["knobs"], json!(knobs), "the record hides its settings");
    let side = trial.map(|_| "b");
    assert_eq!(run["trial"]["side"].as_str(), side, "wrong side");
    let shares = &repo.report(8)?["trials"][TRIAL.name];
    let counts = |i: usize| ["hunts", "confirmed"].map(|key| shares[i][key].as_u64());
    let own = trial.map_or(0, |_| 1);
    let repairs = trial.map_or(0, |_| 2);
    assert_eq!(shares[1]["repairs"].as_u64(), Some(repairs), "{shares}");
    assert_eq!([counts(0), counts(1)], [[Some(1); 2], [Some(own); 2]]);
    let review = repo.review(2)?;
    assert!(
        review["files"].as_array().is_some_and(|a| a.len() == 2),
        "missing durable test"
    );
    Ok(())
}

struct Repair(usize, Sample, Knobs);
impl Model for Repair {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let c = self.1;
            let turn = self.0;
            self.0 += 1;
            let answer = match turn {
                0 => json!({"read":999}),
                1 => json!({"read":0}),
                2 => json!({"read":0}),
                3 => {
                    let messages = q["messages"].as_array().context("missing turns")?;
                    assert!(
                        messages[4]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("invalid context slot"))
                    );
                    assert!(
                        messages[6]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("excerpt"))
                    );
                    assert!(
                        messages[8]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("repeated page")),
                        "missing read correction"
                    );
                    json!({
                        "finding":{
                            "title": "upper bound",
                            "probe": c.probe.replace("clampToMaximum(",
                            "clampMissing(")
                        }
                    })
                }
                4 => json!({"finding":{"title":"upper bound","probe":c.probe}}),

                5..=7 => dispute(turn, &q)?,
                8..=17 => rewrite(turn, &q, c, self.2)?,
                _ => bail!("unexpected extra turn"),
            };
            Ok(response(answer))
        })
    }
}

fn dispute(turn: usize, q: &Value) -> Result<Value> {
    Ok(match turn {
        5 => {
            assert_eq!(q["model"], GLM);
            assert!(
                q["messages"][2]["content"]
                    .as_str()
                    .is_some_and(|m| !m.contains("\"dispute\"")),
                "unexpected first judge"
            );
            json!({"approve":false,"reason":"ambiguous","summary":"verify upper bound contract"})
        }
        6 => {
            assert_eq!(q["model"], KIMI);
            assert!(
                q["messages"][2]["content"]
                    .as_str()
                    .is_some_and(|m| !m.contains("\"dispute\"")),
                "unexpected second judge"
            );
            json!({
                "approve": true,
                "reason": "supported",
                "summary": "line 1 uses Math.max instead of Math.min"
            })
        }
        7 => {
            let payload = merge_payload(q)?;
            let dispute = payload["dispute"].to_string();
            assert_eq!(q["model"], DEEPSEEK);
            assert!(dispute.contains("line 1 uses Math.max instead of Math.min"));
            assert!(dispute.contains("verify upper bound contract"));
            assert!(!dispute.contains("amazon/ergo"));
            assert!(!dispute.contains(KIMI));
            assert!(
                !dispute.contains(GLM),
                "missing anonymized dispute brief: {dispute}"
            );
            json!({"approve":true,"reason":"supported"})
        }

        _ => unreachable!(),
    })
}

fn rewrite(turn: usize, q: &Value, c: Sample, knobs: Knobs) -> Result<Value> {
    let [writer, next] = knobs.writers.map(author);
    let corrected = |q, draft, problem| corrected_by(writer, q, draft, problem);
    Ok(match turn {
        8 => {
            assert_eq!(q["model"], writer, "wrong first writer");
            assert_eq!(q["reasoning_effort"], json!(knobs.repair[0]));
            recorded(q, knobs.recording)?;
            edits(&[[c.path, c.before, "Math.max.bind(null, 30)"]])
        }
        9 => {
            corrected(q, "Math.max.bind(null, 30)", "\"probe\":")?;
            edits(&[[c.path, "NONEXISTENT", c.after]])
        }
        10 => {
            corrected(q, "NONEXISTENT", "before substring not found")?;
            json!({"edits":"range.ts"})
        }
        11 => {
            corrected(q, "range.ts", "invalid edit JSON: invalid type")?;
            edits(&[["other.ts", c.before, c.after]])
        }
        12 => {
            corrected(q, "other.ts", "not an editable or hardening path")?;
            edits(&[[c.path, "null, 30", "null, 40"]])
        }
        13 => {
            corrected(q, "null, 40", "\"probe\":")?;
            edits(&[[c.path, "null, 40", "null, 50"]])
        }
        14 => {
            corrected(q, "null, 50", "\"probe\":")?;
            edits(&[[c.path, "null, 50", "null, 60"]])
        }
        15 => {
            let payload = merge_payload(q)?;
            let refused = &payload["correction"]["prior"]["replace_patch"];
            assert_eq!(q["model"], next, "a refused writer went on");
            assert_eq!(q["reasoning_effort"], json!(knobs.repair[1]));
            assert_eq!(refused["edits"].as_array().map(Vec::len), Some(4));
            edits(&[[c.path, "Math.max.bind(null, 60)", c.after]])
        }
        16 | 17 => {
            let models = [ERGO, GLM, KIMI, DEEPSEEK];
            let independent = |model: &&str| ![ERGO, next].contains(model);
            let models: Vec<_> = models.into_iter().filter(independent).collect();
            assert_eq!(q["model"], models[turn - 16], "wrong reviewer");
            json!({"approve":true,"reason":"supported"})
        }

        _ => unreachable!(),
    })
}

fn recorded(q: &Value, is_recorded: bool) -> Result<()> {
    let payload = merge_payload(q)?;
    let calls = payload["recording"]["calls"].as_str();
    assert_eq!(calls.is_some(), is_recorded, "a side lost its evidence");
    let wrong = r#"clampToMaximum(12, 9, "two  spaces\n", { deep: [ 1 ], }) -> 12  range.ts:1"#;
    assert!(calls.is_none_or(|calls| calls.contains(wrong)), "{calls:?}");
    Ok(())
}

pub(super) fn corrected(q: &Value, draft: &str, problem: &str) -> Result<()> {
    corrected_by(ERGO, q, draft, problem)
}

fn corrected_by(writer: &str, q: &Value, draft: &str, problem: &str) -> Result<()> {
    assert_eq!(q["model"], writer, "correction changed the writer");
    assert_eq!(q["reasoning_effort"], "high");
    assert_ne!(q["tool_choice"], "none");
    let messages = q["messages"].as_array().context("missing messages")?;
    let [.., answer, evidence] = messages.as_slice() else {
        bail!("missing correction");
    };
    let says = |message: &Value, text: &str| {
        message["content"]
            .as_str()
            .is_some_and(|said| said.contains(text))
    };
    assert_eq!(answer["role"], "assistant");
    assert!(says(answer, draft), "writer lost its own draft: {answer}");
    assert_eq!(evidence["role"], "user");
    assert!(says(evidence, problem), "missing evidence: {evidence}");
    Ok(())
}
