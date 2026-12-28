use super::intent::{Asked, request, round, start};
use super::*;
use symbiote_core::Severity;
use symbiote_core::line::Kind;
use symbiote_engine::line::{Files, Invariant, Place, Said};
use symbiote_providers::catalog::DEEPSEEK;

const BOOK: &str = "What a person sets is kept.";
const RULE: &str = "No number above the limit is ever shown.";
const PROMISE: &str = "A shown number is never above the limit";

pub(super) fn replay() -> Result<()> {
    told()?;
    in_turn(Kind::Invariant)?;
    in_turn(Kind::Files)?;
    one_a_batch()?;
    counted()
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

fn place(repo: &Repo, invariant: u64) -> Result<()> {
    let path = "other.ts".to_owned();
    let (oid, why) = ("a".repeat(40), String::new());
    let files = vec![Place { path, oid, why }];
    let (how, read) = (String::new(), None);
    repo.add_row(&Draft {
        parent: Some(invariant),
        words: "It is shown.".into(),
        body: Body::Files(Files { how, files, read }),
        added_by: DEEPSEEK.into(),
        run: None,
    })?;
    Ok(())
}

fn in_turn(kind: Kind) -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rules = [
        wide(&repo, RULE, Some(book))?,
        wide(&repo, "Nothing is lost.", Some(book))?,
    ];
    let mut under = vec![];
    for (rule, count) in rules.into_iter().zip([12, 2]) {
        for nr in 0..count {
            let row = example(&repo, &format!("Case {nr} of rule {rule} holds."), rule)?;
            under.push((row, rule));
            if kind == Kind::Files {
                place(&repo, row)?;
            }
        }
    }
    let run = "INSERT INTO run (id, record, written) VALUES (1, '{}', 1)";
    assert_eq!(repo.write(run, [])?, 1);
    let mut turns = vec![];
    for _ in 0..6 {
        let mut offered = repo.offered(0)?.into_iter();
        let next = offered.find(|row| row.kind == kind).context("no turn")?;
        let row = repo.above(next.id)?;
        let at = usize::from(kind == Kind::Files);
        let invariant = row.get(at).context("no invariant")?.id;
        let rule = under.iter().find(|(row, _)| *row == invariant);
        turns.push(rule.context("no example")?.1);
        if kind == Kind::Files {
            let take = "UPDATE line SET state = 'taken', run = 1, tries = 1, takes = 1
                WHERE id = ?1";
            assert_eq!(repo.write(take, [next.id])?, 1);
        } else {
            place(&repo, invariant)?;
            end(&repo, invariant, "written")?;
        }
    }
    let [many, few] = rules;
    assert_eq!(turns, [many, few, many, few, many, many], "{kind:?}");
    Ok(())
}

fn one_a_batch() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rules = [
        wide(&repo, RULE, Some(book))?,
        wide(&repo, "Nothing is lost.", Some(book))?,
    ];
    let promise = repo.add_row(&Draft {
        parent: None,
        words: "It is shown.".into(),
        body: Body::promise("docs/shown.md".into(), String::new()),
        added_by: DEEPSEEK.into(),
        run: None,
    })?;
    end(&repo, promise, "written")?;
    let mut rows = vec![];
    for (nr, rule) in [rules[0], rules[0], rules[1]].into_iter().enumerate() {
        let row = example(&repo, &format!("Case {nr} holds."), rule)?;
        let below = "UPDATE line SET parent = ?2 WHERE id = ?1";
        assert_eq!(repo.write(below, (row, promise))?, 1);
        rows.push(row);
    }
    let told = asked_for(&repo, "find")?;
    let together = told["rules"].as_array().context("no rules")?;
    let together: Vec<_> = together.iter().map(|rule| rule["row"].as_u64()).collect();
    assert_eq!(together, [Some(rows[0]), Some(rows[2])]);
    Ok(())
}

fn counted() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let cases = [
        example(&repo, "A typed number is never above the limit.", rule)?,
        example(&repo, "A filed number is never above the limit.", rule)?,
    ];
    place(&repo, cases[0])?;
    let found = repo.invariants(100)?;
    let counts = &found["books"][0];
    assert_eq!(
        (&counts["rules"], &counts["places"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(found["unfiled"], 0);
    let listed = found["invariants"].as_array().context("no invariants")?;
    let of = |id: u64| {
        listed
            .iter()
            .find(|one| one["id"] == id)
            .context("not listed")
    };
    let held = |id: u64| -> Result<Value> {
        let one = of(id)?;
        Ok(json!([one["book"], one["case_of"], one["examples"]]))
    };
    assert_eq!(held(rule)?, json!([book, null, 2]));
    assert_eq!(held(cases[1])?, json!([book, rule, 0]));
    end(&repo, rule, "declined")?;
    let found = repo.invariants(100)?;
    let counts = &found["books"][0];
    assert_eq!(
        (&counts["rules"], &found["unfiled"]),
        (&json!(0), &json!(2))
    );
    Ok(())
}
