use super::*;

pub(super) fn revision_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true,"max_files":8}"#)?;
    repo.policy(Some(&policy))?;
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
    assert!(
        team.model.0 == 15,
        "revision failed {:?}",
        repo.inspect(1, false)?["stages"]
    );
    let review = repo.review(1)?;
    assert!(
        review["files"].as_array().is_some_and(|a| a.len() == 2),
        "missing durable test"
    );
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
                8..=14 => rewrite(turn, &q, c)?,
                _ => bail!("unexpected extra turn"),
            };
            Ok(response(answer))
        })
    }
}

fn dispute(turn: usize, q: &Value) -> Result<Value> {
    Ok(match turn {
        5 => {
            assert!(q["model"] == "glm-5.3");
            assert!(
                q["messages"][2]["content"]
                    .as_str()
                    .is_some_and(|m| !m.contains("\"dispute\"")),
                "unexpected first judge"
            );
            json!({"approve":false,"reason":"ambiguous","summary":"verify upper bound contract"})
        }
        6 => {
            assert!(q["model"] == "moonshotai/kimi-k3.1-pro");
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
            assert!(q["model"] == "deepseek/deepseek-v4.1-flash-1214");
            assert!(dispute.contains("line 1 uses Math.max instead of Math.min"));
            assert!(dispute.contains("verify upper bound contract"));
            assert!(!dispute.contains("amazon/ergo"));
            assert!(!dispute.contains("glm-5.3"));
            assert!(
                !dispute.contains("kimi"),
                "missing anonymized dispute brief: {dispute}"
            );
            json!({"approve":true,"reason":"supported"})
        }

        _ => unreachable!(),
    })
}

fn rewrite(turn: usize, q: &Value, c: Sample) -> Result<Value> {
    Ok(match turn {
        8 => {
            assert!(
                q["model"] == "moonshotai/kimi-k3.1-pro",
                "first guards repair must use kimi"
            );
            json!({"before":c.before,"after":"Math.max.bind(null, 30)"})
        }
        9 => {
            corrected(q, "Math.max.bind(null, 30)", "\"probe\":")?;
            json!({"before":"NONEXISTENT","after":c.after})
        }
        10 => {
            corrected(q, "NONEXISTENT", "before substring not found")?;
            json!({"before":c.before,"after":c.after,"files":"range.ts"})
        }
        11 => {
            corrected(
                q,
                "\"files\":\"range.ts\"",
                "invalid edit JSON: invalid type",
            )?;
            json!({"before":c.before,"after":"Math.max.bind(null, 40)"})
        }
        12 => {
            assert!(q["model"] == "glm-5.3");
            assert!(
                q["messages"][2]["content"]
                    .as_str()
                    .is_some_and(|m| m.contains("replace_patch") && m.contains("null, 40")),
                "missing independent rewrite"
            );
            json!({"before":c.before,"after":c.after})
        }
        13 => {
            assert!(
                q["model"] == "moonshotai/kimi-k3.1-pro",
                "wrong first reviewer"
            );
            json!({"approve":true,"reason":"supported"})
        }
        14 => {
            assert!(
                q["model"] == "deepseek/deepseek-v4.1-flash-1214",
                "wrong second reviewer"
            );
            json!({"approve":true,"reason":"supported"})
        }

        _ => unreachable!(),
    })
}

pub(super) fn corrected(q: &Value, draft: &str, problem: &str) -> Result<()> {
    assert!(
        q["model"] == "moonshotai/kimi-k3.1-pro",
        "correction changed the writer"
    );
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
