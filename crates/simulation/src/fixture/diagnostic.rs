use super::*;
use symbiote_providers::catalog::{ERGO, MIMO};

const LIMITED: &str = "Math.min.bind(null, 99)";
const VERDICTS: [&str; 2] = ["special-cased inputs", "missing general fix"];

pub(super) fn diagnostic_replay() -> Result<()> {
    let lives = [(false, false), (true, false), (true, true)];
    abreast(&lives, |&(reject_review, is_forgotten)| {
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
        crate::delivery::preflight(&repo)?;
        let mut team = Team {
            model: CheckRetry {
                turn: 0,
                case,
                reject_review,
                is_forgotten,
                verdicts: vec![],
                told: vec![],
            },
            sandbox: Disposable::new(case)?,
        };
        let mut ctl = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        let ended = loop {
            held.clear();
            if is_forgotten {
                repo.write("DELETE FROM talk", [])?;
            }
            let task = ctl.pick(&mut held, team.models())?.context("no work")?;
            let run = task.run;
            match ctl.work(task, &mut OneFind(&mut team))? {
                ControlFlow::Break(run) if run.outcome == Outcome::Written => {
                    found_by(&repo, MIMO)?;
                    continue;
                }
                ControlFlow::Break(run) => break run,
                ControlFlow::Continue(round) => held.insert(run, Some(round)),
            };
        };
        assert_eq!(ended.outcome, Outcome::Ready);
        assert_eq!(team.model.turn, [7, 12][usize::from(reject_review)]);
        let refused = "SELECT json_quote(count(*)) FROM line
            WHERE kind = 'fix' AND outcome = 'rejected'";
        let due = [2 * u64::from(reject_review)];
        assert_eq!(repo.read::<u64>(refused, [])?, due, "refused fixes");
        let finder = "SELECT json_quote(body ->> '$.finder') FROM line WHERE kind = 'bug'";
        assert_eq!(repo.read::<String>(finder, [])?, [MIMO]);
        assert!(resume::apart(&repo, repo.last_run()?)? >= 3);
        metered(&repo, &team.model.told)?;
        if is_forgotten {
            handoff(&repo, case)?;
        }
        Ok(())
    })
    .map(drop)
}

fn metered(repo: &Repo, told: &[usize]) -> Result<()> {
    let sql = "SELECT value -> '$.case_bytes' FROM stage, json_each(record, '$.meter.calls')
        WHERE record ->> '$.action' = 'repair' AND value -> '$.case_bytes' IS NOT NULL
        ORDER BY run, nr";
    let sent = repo.read::<usize>(sql, [])?;
    assert!(
        sent.starts_with(told),
        "told more or less: {sent:?}, {told:?}"
    );
    assert!(sent.len() <= told.len() + 1);
    Ok(())
}

fn handoff(repo: &Repo, case: Sample) -> Result<()> {
    let writers = "SELECT record -> '$.meter.model' FROM stage
        WHERE record ->> '$.action' = 'repair' AND record ->> '$.result' = 'proposed'
        ORDER BY run, nr";
    let writers = repo.read::<String>(writers, [])?;
    assert_eq!(writers, [ERGO; 3], "a refused writer goes on");
    rebase::interrupted::read_by_others(repo, case, &[MIMO, ERGO])
}

fn found_by(repo: &Repo, finder: &str) -> Result<()> {
    assert!(!finder.is_empty());
    for sql in [
        "UPDATE stage SET record = json_set(record, '$.meter.model', ?1)
            WHERE record ->> '$.action' = 'hunt'",
        "UPDATE line SET body = json_set(body, '$.finder', ?1) WHERE kind = 'bug'",
    ] {
        assert!(repo.write(sql, [finder])? <= 1);
    }
    Ok(())
}

struct CheckRetry {
    turn: usize,
    case: Sample,
    reject_review: bool,
    is_forgotten: bool,
    verdicts: Vec<(Value, bool, &'static str)>,
    told: Vec<usize>,
}
impl Model for CheckRetry {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let (c, turn) = (self.case, self.turn);
            self.turn += 1;
            let answer = if !self.reject_review {
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                    3 => {
                        let special = "(n > limit ? limit : n === 5 ? 99 : n)";
                        edits(&[[c.path, "Math.max(n, limit)", special]])
                    }
                    4 => {
                        check_diagnostic(&continued(&q, "n === 5 ? 99", "other.test.ts")?)?;
                        c.fix()
                    }
                    _ => bail!("unexpected check diagnostic turn {turn}"),
                }
            } else {
                let earlier = VERDICTS.map(|verdict| q["messages"].to_string().contains(verdict));
                let is_first = stage_text(&q).contains("works less well with it?");
                let own = |verdict| (q["model"].clone(), is_first, verdict);
                let is_own = |verdict| self.verdicts.contains(&own(verdict));
                let expected = match turn {
                    6 | 9 => [true; 2],
                    _ => VERDICTS.map(|verdict| !self.is_forgotten && is_own(verdict)),
                };
                assert_eq!(earlier, expected, "turn {turn} has the wrong conversation");
                let draft = |turn| edits(&[[c.path, c.before, ["Math.min", LIMITED][turn % 2]]]);
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 10 | 11 => json!({"approve":true,"reason":"supported"}),
                    4 | 5 | 7 | 8 => {
                        let summary = VERDICTS[(turn - 1) % 3];
                        self.verdicts.push(own(summary));
                        let ways = json!([{"way":format!("open: {summary}"),"closed":false}]);
                        json!({"approve":false,"reason":"overfit","summary":summary,"ways":ways})
                    }
                    3 => draft(0),
                    6 | 9 => {
                        let retry = turn / 3 - 1;
                        let corr = if self.is_forgotten {
                            afresh(&q, ERGO)?
                        } else {
                            continued(&q, "Math.min", "review_rejection")?
                        };
                        assert_eq!(corr["retry"], retry);
                        self.told.push(corr["earlier_failures"].to_string().len());
                        tried(&corr, if self.is_forgotten { retry } else { 1 })?;
                        let refused = &corr["prior"]["replace_patch"]["edits"][0]["after"];
                        let after = ["Math.min", LIMITED][(retry - 1) % 2];
                        assert_eq!(*refused, json!(c.source.replace(c.before, after)));
                        assert_eq!(
                            (&corr["review_rejection"], &corr["reason"]),
                            (&json!("overfit"), &json!("overfit"))
                        );
                        let summary = corr["review_summary"].to_string();
                        assert!(summary.contains(VERDICTS[0]), "{corr}");
                        match retry {
                            1 => draft(retry),
                            _ => edits(&[[c.path, "Math.max(n, limit)", "Math.min(limit, n)"]]),
                        }
                    }
                    _ => bail!("unexpected review rejection turn {turn}"),
                }
            };
            Ok(response(answer))
        })
    }
}

fn afresh(q: &Value, writer: &str) -> Result<Value> {
    assert_eq!(q["model"], writer, "the wrong writer");
    assert_eq!(q["messages"].as_array().map(Vec::len), Some(3));
    Ok(merge_payload(q)?["correction"].take())
}

fn tried(corr: &Value, count: usize) -> Result<()> {
    let tried = corr["earlier_failures"].as_array().context("no case")?;
    assert_eq!(tried.len(), count, "{corr}");
    for (at, one) in tried.iter().enumerate() {
        let found = one["found"].to_string();
        let is_told = |own| found.contains(&format!("open: {own}"));
        assert!(VERDICTS.into_iter().all(is_told), "{corr}");
        let is_last = at + 1 == count;
        assert_eq!(one["patch"].is_null(), is_last, "told twice or not at all");
        assert!(is_last || one["patch"].to_string().contains("+"), "{one}");
    }
    Ok(())
}

fn continued(q: &Value, draft: &str, problem: &str) -> Result<Value> {
    repairs::corrected(q, ERGO, draft, problem)?;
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
    assert!(!diag.is_empty());
    assert!(diag.len() <= 16 * 1024);
    assert!(diag.contains("Expected: 5"));
    assert!(diag.contains("Received: 99"));
    let earlier = corr["earlier_failures"].to_string();
    assert!(earlier.contains("Received: 99"), "forgot why it failed");
    assert!(
        failed.contains(&json!(["other.test.ts", "preserves equal five"])),
        "missing verify check diagnostic: {corr}"
    );

    Ok(())
}
