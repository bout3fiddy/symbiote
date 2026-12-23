use super::*;

pub(super) fn diagnostic_replay() -> Result<()> {
    for reject_review in [false, true] {
        let case = Sample {
            metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
            ..sample(Runtime::Bun)
        };
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("preserves equal five", () => {
    for (let i = 0; i < 400; i++) console.log("noise ".repeat(20))
    expect(clampToMaximum(5, 5)).toBe(5)
})
"#;
        fs::write(dir.path().join("other.test.ts"), test)?;
        repo.git(&["add", "other.test.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "suite"])?;
        let mut team = Team {
            model: CheckRetry {
                turn: 0,
                case,
                reject_review,
            },
            sandbox: Disposable::new(case)?,
        };
        let mut ctl = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        let r = ctl.round(&mut team)?.context("missing diagnostic run")?;
        let expected_turns = if reject_review { 12 } else { 7 };
        assert!(r.outcome == Outcome::Ready);
        assert!(
            team.model.turn == expected_turns,
            "diagnostic replay failed: {:?} turns={}",
            r.outcome,
            team.model.turn
        );
    }
    Ok(())
}
struct CheckRetry {
    turn: usize,
    case: Sample,
    reject_review: bool,
}
impl Model for CheckRetry {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let c = self.case;
            let turn = self.turn;
            self.turn += 1;
            let payload = merge_payload(&q)?;
            let answer = if !self.reject_review {
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                    3 => {
                        json!({
                            "before": "Math.max(n, limit)",
                            "after": "(n > limit ? limit : n === 5 ? 99 : n)"
                        })
                    }
                    4 => {
                        check_diagnostic(&continued(&q, "n === 5 ? 99")?)?;
                        json!({"before":c.before,"after":c.after})
                    }
                    _ => bail!("unexpected check diagnostic turn {turn}"),
                }
            } else {
                let earlier = ["special-cased inputs", "missing general fix"]
                    .map(|verdict| q["messages"].to_string().contains(verdict));
                let expected = match turn {
                    7 => [true, false],
                    8 | 11 => [false, true],
                    6 | 9 => [true; 2],
                    _ => [false; 2],
                };
                assert_eq!(earlier, expected, "turn {turn} has the wrong conversation");
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 10 | 11 => json!({"approve":true,"reason":"supported"}),
                    3 => json!({"before":c.before,"after":c.after}),
                    4 | 7 => {
                        json!({"approve":false,"reason":"overfit","summary":"special-cased inputs"})
                    }
                    5 | 8 => {
                        json!({"approve":false,"reason":"overfit","summary":"missing general fix"})
                    }
                    6 | 9 => {
                        let corr = if turn == 6 {
                            continued(&q, c.after)?
                        } else {
                            assert_eq!(q["model"], "glm-5.3", "second rejection kept its writer");
                            assert_eq!(q["messages"].as_array().map(Vec::len), Some(3));
                            payload["correction"].clone()
                        };
                        assert!(corr["prior"]["replace_patch"]["after"] == c.after);
                        assert!(corr["review_rejection"] == "overfit");
                        assert!(corr["reason"] == "overfit");
                        assert!(
                            corr["review_summary"]
                                .to_string()
                                .contains("special-cased inputs"),
                            "missing review rejection correction: {corr}"
                        );
                        json!({"before":c.before,"after":c.after})
                    }
                    _ => bail!("unexpected review rejection turn {turn}"),
                }
            };
            Ok(response(answer))
        })
    }
}

fn continued(q: &Value, draft: &str) -> Result<Value> {
    repairs::corrected(q, draft, "\"retry\":1")?;
    let messages = q["messages"].as_array().context("missing messages")?;
    assert!(messages.len() > 4, "writer lost its conversation");
    let refused = messages.last().and_then(|m| m["content"].as_str());
    let (_, evidence) = refused.and_then(|s| s.split_once('\n')).context("bare")?;
    Ok(serde_json::from_str(evidence)?)
}

fn check_diagnostic(corr: &Value) -> Result<()> {
    let diag = corr["check_diagnostic"]
        .as_str()
        .context("missing check_diagnostic")?;
    let failed = corr["failed_tests"]
        .as_array()
        .context("missing failed_tests")?;
    assert!(
        corr["prior"]["replace_patch"]["after"]
            .as_str()
            .is_some_and(|s| s.contains("99"))
    );
    assert!(corr["probe_output"].is_null());
    assert!(!diag.is_empty());
    assert!(diag.len() <= 16 * 1024);
    assert!(diag.contains("Expected: 5"));
    assert!(diag.contains("Received: 99"));
    assert!(
        failed.contains(&json!(["other.test.ts", "preserves equal five"])),
        "missing verify check diagnostic: {corr}"
    );

    Ok(())
}
