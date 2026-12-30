use super::*;
use symbiote_core::knobs::KNOBS;
use symbiote_core::{Claim, Lens, Proof};
use symbiote_providers::catalog::{CONTEXT_BYTES_MAX, DEEPSEEK, ERGO, GLM, KIMI};

const BLOCKED: &str = "The cause lies in an excluded file.";
const CROWD_BYTES: usize = CONTEXT_BYTES_MAX - 20 * 1024;

pub(super) fn revision_replay() -> Result<()> {
    revise()?;
    crowded()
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
        update: None,
        rest: vec![],
    });
    for (bytes, asked) in [(1, 2), (CROWD_BYTES, 1), (0, 1)] {
        let mut team = Team {
            model: Rambler(case, bytes, 0),
            sandbox: Checks(case),
        };
        let mut sheet = symbiote_engine::Sheet::default();
        let reply = team.execute(&step, &plan, &snapshot, &mut sheet)?;
        assert_eq!(team.model.2, asked, "corrected {bytes} bytes");
        assert_eq!(reply.repair_failed(), asked == 1);
        let told = sheet.correction.unwrap_or_default()["patch_error"] == BLOCKED;
        assert_eq!(told, bytes == 0, "lost why nothing was repaired");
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
                1 if lost.is_empty() => json!({"unfixed":BLOCKED}),
                1 => edits(&[[case.path, &lost, "y"]]),
                _ => case.fix(),
            }))
        })
    }
}

fn revise() -> Result<()> {
    let case = Sample {
        source: "const pick = (n: number, limit: number) => Number(Bun.spawnSync(\
            ['python3', 'limit.py', String(n), String(limit)]).stdout.toString())\n\
            export const clampToMaximum = pick\n",
        before: "= pick",
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let helper = "import sys\nprint(max(map(int, sys.argv[1:])))\n";
    intent::commit(&repo, "limit.py", Some(helper))?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"max_files":8,"include":["range.ts","limit.py"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    assert!(
        plan.editable.keys().eq([case.path]),
        "hunts in another file"
    );
    let mut team = Team {
        model: Repair(0, case),
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let r = ctl.round(&mut team)?.context("no repair")?;
    assert!(r.outcome == Outcome::Ready);
    let run = repo.inspect(r.ticket.id, false)?;
    assert!(team.model.0 == 16, "revision failed {:?}", run["stages"]);
    let mut knobs = run["knobs"].clone();
    let rules = knobs
        .as_object_mut()
        .context("missing settings")?
        .remove("file_rules");
    assert!(rules.is_some_and(|key| key.as_str().is_some_and(|s| s.len() == 64)));
    assert_eq!(knobs, json!(KNOBS), "the record hides its settings");
    let review = repo.review(r.ticket.id)?;
    assert!(
        review["files"].as_array().is_some_and(|a| a.len() == 1),
        "more than the fix"
    );
    assert_eq!(land(&repo, Some(r))?.outcome, Outcome::Landed);
    assert_eq!(fixture_text(repo.root.join(case.path))?, case.source);
    let fixed = fixture_text(repo.root.join("limit.py"))?;
    assert_eq!(fixed, helper.replace("max", "min"));
    Ok(())
}

struct Repair(usize, Sample);
impl Model for Repair {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let c = self.1;
            let turn = self.0;
            self.0 += 1;
            let answer = match turn {
                0 => json!({"command":""}),
                1 => json!({"command":format!("cat {}", c.path)}),
                2 => json!({"command":"ls nowhere"}),
                3 => {
                    let messages = q["messages"].as_array().context("missing turns")?;
                    assert!(
                        messages[4]["content"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("Nothing ran"))
                    );
                    assert!(
                        messages[6]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains(c.source.trim()))
                    );
                    assert!(
                        messages[8]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("No such file")),
                        "hid what went wrong"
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
                8..=15 => rewrite(turn, &q, c)?,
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
                "effort": "low",
                "summary": "limit.py:2 takes the larger number"
            })
        }
        7 => {
            let payload = merge_payload(q)?;
            let dispute = payload["dispute"].to_string();
            assert_eq!(q["model"], DEEPSEEK);
            assert!(dispute.contains("limit.py:2 takes the larger number"));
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

fn rewrite(turn: usize, q: &Value, c: Sample) -> Result<Value> {
    if matches!(turn, 8 | 14 | 15) {
        let part = ["causes", "places"][usize::from(turn == 8)];
        let shown = &merge_payload(q)?[part][0];
        assert_eq!(shown["path"], "limit.py", "no cause on turn {turn}");
    }
    Ok(match turn {
        8 => {
            assert_eq!(q["model"], ERGO, "wrong first writer");
            assert_eq!(q["reasoning_effort"], "high");
            edits(&[[c.path, c.before, "= Math.max.bind(null, 30)"]])
        }
        9 => {
            corrected(
                q,
                ERGO,
                "Math.max.bind(null, 30)",
                "\"probe_output\":\"error",
            )?;
            edits(&[[c.path, "NONEXISTENT", c.after]])
        }
        10 => {
            corrected(q, ERGO, "NONEXISTENT", "your copy is unchanged")?;
            json!({"edits":"range.ts"})
        }
        11 => {
            corrected(q, ERGO, "range.ts", "your copy is unchanged")?;
            edits(&[["other.ts", c.before, c.after]])
        }
        12 => {
            corrected(q, ERGO, "other.ts", "your copy is unchanged")?;
            json!({"unfixed":BLOCKED})
        }
        13 => {
            corrected(q, ERGO, BLOCKED, &format!("\"patch_error\":\"{BLOCKED}"))?;
            let mut fix = edits(&[["limit.py", "max(", "min("]]);
            fix["unfixed"] = json!(BLOCKED);
            fix
        }
        14 | 15 => {
            assert_eq!(q["model"], [GLM, KIMI][turn - 14], "wrong reviewer");
            json!({"approve":true,"reason":"supported"})
        }

        _ => unreachable!(),
    })
}

pub(super) fn corrected(q: &Value, writer: &str, draft: &str, problem: &str) -> Result<()> {
    assert_eq!(q["model"], writer, "correction changed the writer");
    assert!(matches!(
        q["reasoning_effort"].as_str(),
        Some("low" | "high")
    ));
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
