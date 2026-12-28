use super::intent::{Asked, request, round, start};
use super::*;
use symbiote_core::Severity;
use symbiote_engine::line::{Invariant, Said};
use symbiote_providers::catalog::DEEPSEEK;

const BOOK: &str = "What a person sets is kept.";
const RULE: &str = "No number above the limit is ever shown.";
const PROMISE: &str = "A shown number is never above the limit";

pub(super) fn replay() -> Result<()> {
    told()
}

fn invariant(repo: &Repo, words: &str, change: impl FnOnce(&mut Invariant)) -> Result<u64> {
    let mut body = Body::rule(None, Severity::High, vec![]);
    if let Body::Invariant(invariant) = &mut body {
        change(invariant);
    }
    repo.add_row(&Draft {
        parent: None,
        words: words.into(),
        body,
        added_by: DEEPSEEK.into(),
        run: None,
    })
}

fn end(repo: &Repo, row: u64, outcome: &str) -> Result<()> {
    let sql = "UPDATE line SET state = 'done', outcome = ?2 WHERE id = ?1";
    assert_eq!(repo.write(sql, (row, outcome))?, 1);
    Ok(())
}

fn wide(repo: &Repo, words: &str, book: Option<u64>) -> Result<u64> {
    let row = invariant(repo, words, |invariant| {
        let (source, words) = ("docs/shown.md".into(), PROMISE.into());
        invariant.spans = vec![Said { source, words }];
        invariant.book = book;
    })?;
    end(repo, row, "written")?;
    Ok(row)
}

fn example(repo: &Repo, words: &str, rule: u64) -> Result<u64> {
    invariant(repo, words, |invariant| invariant.case_of = Some(rule))
}

fn found(step: &str, _: usize, _: &Value) -> Value {
    match step {
        "find" => json!({"how":"It is shown.",
            "files":[{"path":"other.ts","why":"It shows numbers."}]}),
        _ => json!({"finding":null}),
    }
}

fn asked_for(repo: &Repo, step: &str) -> Result<Value> {
    let (_, asked): (_, Asked) = round(repo, found)?;
    assert_eq!(asked[0].0, step);
    let told = request(&asked[0])?;
    match told.as_str().and_then(|told| told.lines().last()) {
        Some(last) => Ok(serde_json::from_str(last)?),
        None => Ok(told),
    }
}

fn told() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let wider = json!({"words":RULE,"book":BOOK,
        "spans":[{"source":"docs/shown.md","words":PROMISE}]});
    example(&repo, "A typed number is never above the limit.", rule)?;
    for step in ["find", "hunt"] {
        let told = asked_for(&repo, step)?;
        assert_eq!(told["rule"], wider, "{step}: {told}");
        assert_eq!(
            told["invariant"],
            "A typed number is never above the limit."
        );
    }
    example(&repo, "A filed number is never above the limit.", rule)?;
    end(&repo, rule, "disputed")?;
    for step in ["find", "hunt"] {
        let told = asked_for(&repo, step)?;
        assert!(told["rule"].is_null(), "told of a disputed rule: {told}");
    }
    Ok(())
}
