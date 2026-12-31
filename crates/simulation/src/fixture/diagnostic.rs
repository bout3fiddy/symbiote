use super::*;
use symbiote_providers::catalog::{ERGO, MIMO};

const LIMITED: &str = "Math.min.bind(null, 99)";
const VERDICTS: [&str; 2] = ["special-cased inputs", "missing general fix"];

pub(super) fn diagnostic_replay() -> Result<()> {
    let (fresh, gap) = (Some(0), Some(9));
    let lives = [(false, None), (true, None), (true, fresh), (true, gap)];
    abreast(&lives, |&(reject_review, forget)| {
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
        let model = CheckRetry {
            turn: 0,
            case,
            reject_review,
            forget,
            told: vec![],
        };
        let sandbox = Disposable::new(case)?;
        let mut team = Team { model, sandbox };
        let mut ctl = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        let ended = loop {
            pair::join(&repo, &held)?;
            held.clear();
            if forget == fresh {
                repo.write("DELETE FROM talk", [])?;
            } else if forget == Some(team.model.turn) {
                let gap = "UPDATE talk SET record = json_remove(record,
                    '$.messages[#-2]', '$.messages[#-2]') WHERE who = 'repair'
                    AND record ->> '$.messages[#-2].User' LIKE '%earlier_failures%'";
                assert_eq!(repo.write(gap, [])?, 1);
            }
            let task = ctl.pick(&mut held, team.models())?.context("no work")?;
            let run = task.run;
            match ctl.work(task, &mut OneFind(&mut team))? {
                ControlFlow::Break(r) if r.outcome == Outcome::Written => found_by(&repo, MIMO)?,
                ControlFlow::Break(run) => break run,
                ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            };
        };
        assert_eq!(ended.outcome, Outcome::Ready);
        assert_eq!(team.model.turn, [7, 12][usize::from(reject_review)]);
        confirmed(&repo, ended.ticket.id, reject_review)?;
        metered(&repo, ended.ticket.id, &team.model.told)?;
        if forget == fresh {
            handoff(&repo, case)?;
        }
        Ok(())
    })
    .map(drop)
}

fn confirmed(repo: &Repo, id: u64, reject_review: bool) -> Result<()> {
    let refused = "SELECT json_quote(count(*)) FROM line
        WHERE kind = 'fix' AND outcome = 'rejected'";
    assert_eq!(repo.read::<u64>(refused, [])?, [2 * reject_review as u64]);
    let finder = "SELECT json_quote(body ->> '$.finder') FROM line
        WHERE kind = 'bug' AND parent IS NOT NULL";
    assert_eq!(repo.read::<String>(finder, [])?, [MIMO]);
    assert!(resume::apart(repo, id)? >= 3);
    Ok(())
}

fn metered(repo: &Repo, id: u64, told: &[usize]) -> Result<()> {
    let sql = "SELECT json_quote(count(*)) FROM stage, json_each(record, '$.meter.calls')
        WHERE value -> '$.case_bytes' IS NOT NULL OR value -> '$.member_severities' IS NOT NULL";
    assert_eq!(
        repo.read::<usize>(sql, [])?,
        [0],
        "older readers reject the meter"
    );
    let run = repo.inspect(id, false)?;
    let stages = run["stages"].as_array().context("missing stages")?;
    let repairs = stages.iter().filter(|stage| stage["action"] == "repair");
    let calls = repairs.flat_map(|stage| stage["meter"]["calls"].as_array().into_iter().flatten());
    let sent: Vec<_> = calls
        .filter_map(|call| call["case_bytes"].as_u64().map(|n| n as usize))
        .collect();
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
        AND run IN (SELECT run FROM line WHERE kind = 'approval') ORDER BY run, nr";
    let writers = repo.read::<String>(writers, [])?;
    assert_eq!(writers, [ERGO; 3], "a refused writer goes on");
    rebase::interrupted::read_by_others(repo, case, &[MIMO, ERGO])
}

fn found_by(repo: &Repo, finder: &str) -> Result<()> {
    assert!(!finder.is_empty());
    for sql in [
        "UPDATE stage SET record = json_set(record, '$.meter.model', ?1)
            WHERE record ->> '$.action' = 'hunt'",
        "UPDATE line SET body = json_set(body, '$.finder', ?1)
            WHERE kind = 'bug' AND parent IS NOT NULL",
    ] {
        assert!(repo.write(sql, [finder])? <= 1);
    }
    Ok(())
}

struct CheckRetry {
    turn: usize,
    case: Sample,
    reject_review: bool,
    forget: Option<usize>,
    told: Vec<usize>,
}
impl Model for CheckRetry {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let (c, turn) = (self.case, self.turn);
            self.turn += 1;
            let messages = q["messages"].to_string();
            let earlier = VERDICTS.map(|verdict| messages.contains(verdict));
            let review = self.reject_review;
            assert_eq!(earlier, [review && matches!(turn, 6 | 9); 2], "turn {turn}");
            let draft = |before, after| edits(&[[c.path, before, after]]);
            let full = "Math.max(n, limit)";
            let answer = match (review, turn) {
                (_, 0) => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                (_, 1 | 2) | (false, 5 | 6) | (true, 10 | 11) => {
                    json!({"approve":true,"reason":"supported"})
                }
                (false, 3) => draft(full, "(n > limit ? limit : n === 5 ? 99 : n)"),
                (false, 4) => {
                    check_diagnostic(&continued(&q, "n === 5 ? 99", "other.test.ts")?)?;
                    c.fix()
                }
                (true, 3) => draft(c.before, "Math.min"),
                (true, 4 | 5 | 7 | 8) => {
                    let summary = VERDICTS[(turn - 1) % 3];
                    let ways = json!([{"way":format!("open: {summary}"),"closed":false}]);
                    json!({"approve":false,"reason":"overfit","summary":summary,"ways":ways})
                }
                (true, 6 | 9) => {
                    let retry = turn / 3 - 1;
                    let corr = if self.forget == Some(0) {
                        afresh(&q, ERGO)?
                    } else {
                        continued(&q, "Math.min", "review_rejection")?
                    };
                    assert_eq!(corr["retry"], retry);
                    self.told.push(corr["earlier_failures"].to_string().len());
                    let seen = messages.matches("review_rejection").count();
                    assert_eq!(seen, if self.forget.is_none() { retry } else { 1 });
                    tried(&corr, retry + 1 - seen)?;
                    let refused = &corr["prior"]["replace_patch"]["edits"][0]["after"];
                    let after = ["Math.min", LIMITED][retry - 1];
                    assert_eq!(*refused, json!(c.source.replace(c.before, after)));
                    assert_eq!(corr["review_rejection"], "overfit");
                    assert_eq!(corr["reason"], "overfit");
                    assert!(corr["review_summary"].to_string().contains(VERDICTS[0]));
                    match retry {
                        1 => draft(c.before, LIMITED),
                        _ => draft(full, "Math.min(limit, n)"),
                    }
                }
                _ => bail!("unexpected diagnostic turn {turn}"),
            };
            Ok(response(pair::answer(&merge_payload(&q)?, answer)))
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
    assert_eq!(tried.len(), count, "missing or repeated refusal");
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
