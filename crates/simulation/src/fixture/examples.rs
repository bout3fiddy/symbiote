use super::intent::{self, Asked, listed, request, round, start};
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
    every_other()?;
    in_turn(Kind::Invariant)?;
    in_turn(Kind::Files)?;
    one_a_batch()?;
    counted()?;
    filed()?;
    former_book()?;
    unquoted()?;
    said_again()?;
    standing_aside()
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
    wide(&repo, "Nothing is lost.", None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    assert_eq!(rule % 2, 1);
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

fn every_other() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    assert_eq!(rule % 2, 0);
    example(&repo, "A typed number is never above the limit.", rule)?;
    for step in ["find", "hunt"] {
        let told = asked_for(&repo, step)?;
        assert_eq!(
            told["invariant"],
            "A typed number is never above the limit."
        );
        assert!(told["rule"].is_null(), "the other half is told: {told}");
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

const TYPED: &str = "A typed number is kept.";
const SHOWN: &str = "A shown number is kept.";
const SAVED: &str = "A saved number is kept.";
const SENT: &str = "A sent number is kept.";
const CHECKED: &str = "A checked number is kept.";
const DONE: &str = "Work that was done stays done.";
const DEFINITION: &str = "Kept == TRUE";

fn filing(step: &str, _: usize, request: &Value) -> Value {
    let book = &request["books"][0]["book"];
    let rules = request["books"][0]["rules"].as_object();
    let rules = rules.into_iter().flat_map(|rules| rules.keys());
    let rules: Vec<u64> = rules.filter_map(|rule| rule.parse().ok()).collect();
    let new = |name: &str, words: &str| json!({"name":name,"words":words});
    let filed = |words: &str, filing: (&str, Value)| {
        let mut entry = json!({"words":words,"harm":"low"});
        entry[filing.0] = filing.1;
        entry
    };
    if step == "derive" {
        let (first, own) = (rules.first(), rules.last());
        return json!({"invariants":[
            filed(SHOWN, ("example_of", json!(first))),
            filed(SHOWN, ("example_of", json!(own))),
            filed(SHOWN, ("new_book", new("Another book", "Nothing is lost."))),
            filed(TYPED, ("book", book.clone()))]});
    }
    let (key, value) = match request["invariant"].as_str() {
        Some(TYPED) => ("example_of", json!(rules.first())),
        Some(SHOWN) => ("book", book.clone()),
        Some(SAVED) => ("new_book", new("Work stays done.", DONE)),
        Some(SENT) => ("new_book", new("WORK STAYS DONE", "A job is not undone.")),
        _ => ("new_book", new("Formal work", "A checked thing holds.")),
    };
    let mut answer = json!({"how":"Nothing here.","files":[]});
    answer[key] = value;
    answer
}

fn held(repo: &Repo, row: u64) -> Result<Invariant> {
    match repo.above(row)?.into_iter().next().map(|row| row.body) {
        Some(Body::Invariant(invariant)) => Ok(invariant),
        _ => bail!("row {row} is no invariant"),
    }
}

fn said(source: &str, words: &str) -> Vec<Said> {
    let (source, words) = (source.into(), words.into());
    vec![Said { source, words }]
}

fn promised(repo: &Repo, quote: &str) -> Result<u64> {
    repo.add_row(&Draft {
        parent: None,
        words: format!("{quote}, as promised."),
        body: Body::promise("docs/shown.md".into(), quote.into()),
        added_by: DEEPSEEK.into(),
        run: None,
    })
}

fn quoted(repo: &Repo, words: &str) -> Result<u64> {
    let promise = promised(repo, &format!("As said: {words}"))?;
    end(repo, promise, "written")?;
    let row = invariant(repo, words, |_| {})?;
    let below = "UPDATE line SET parent = ?2 WHERE id = ?1";
    assert_eq!(repo.write(below, (row, promise))?, 1);
    Ok(row)
}

fn filed() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let mut rows = vec![];
    for words in [TYPED, SHOWN, SAVED, SENT] {
        rows.push(quoted(&repo, words)?);
    }
    rows.push(invariant(&repo, CHECKED, |_| {})?);
    let formula = "UPDATE line SET body = json_set(body, '$.formula', json_object(
        'file', 'docs/shown.md', 'name', 'Kept', 'definition', ?2)) WHERE id = ?1";
    assert_eq!(repo.write(formula, (rows[4], DEFINITION))?, 1);
    for (at, row) in rows.iter().enumerate() {
        let (_, asked) = round(&repo, filing)?;
        let told = request(&asked[0])?;
        assert_eq!(told["row"], *row, "{told}");
        if at == 0 {
            let rules = json!({rule.to_string(): RULE});
            let books = json!([{"book":book,"name":BOOK,"rules":rules}]);
            assert_eq!(told["books"], books);
        }
    }
    three_ways(&repo, (book, rule), &rows)?;
    kept(&repo, rows[1])
}

fn three_ways(repo: &Repo, (book, rule): (u64, u64), rows: &[u64]) -> Result<()> {
    let typed = held(repo, rows[0])?;
    let filing = (typed.case_of, typed.book, typed.spans);
    assert_eq!(filing, (Some(rule), None, vec![]));
    let shown = held(repo, rows[1])?;
    assert_eq!((shown.case_of, shown.book), (None, Some(book)));
    assert_eq!(
        shown.spans,
        said("docs/shown.md", &format!("As said: {SHOWN}"))
    );
    let new = held(repo, rows[2])?.book.context("no new book")?;
    assert_eq!(held(repo, rows[3])?.book, Some(new), "a book twice");
    let opened = held(repo, new)?;
    assert_eq!(
        (opened.name.as_deref(), opened.book),
        (Some("Work stays done"), None)
    );
    assert_eq!(
        opened.spans,
        said("docs/shown.md", &format!("As said: {SAVED}"))
    );
    let row = &repo.above(new)?[0];
    assert_eq!((&*row.words, row.outcome), (DONE, Some(Outcome::Written)));
    assert_ne!(row.added_by, SYMBIOTE, "places would be made for it");
    let checked = held(repo, rows[4])?;
    let definition = said("docs/shown.md", DEFINITION);
    assert_eq!(checked.spans, definition);
    let formal = checked.book.context("no formal book")?;
    assert_eq!(held(repo, formal)?.spans, definition);
    assert_eq!(
        repo.invariants(100)?["books"].as_array().map(Vec::len),
        Some(3)
    );
    Ok(())
}

fn kept(repo: &Repo, rule: u64) -> Result<()> {
    let case = example(repo, "A printed number is kept.", rule)?;
    end(repo, case, "written")?;
    let typed = "SELECT json_quote(id) FROM line WHERE words = ?1";
    let typed = *repo
        .read::<u64>(typed, [TYPED])?
        .first()
        .context("no row")?;
    let before = (held(repo, rule)?, held(repo, typed)?);
    let promise = promised(repo, "A number stays")?;
    for _ in 0..4 {
        let (_, asked) = round(repo, filing)?;
        if asked[0].0 == "derive" {
            break;
        }
    }
    assert_eq!(repo.above(promise)?[0].outcome, Some(Outcome::Written));
    assert_eq!((held(repo, rule)?, held(repo, typed)?), before);
    assert_eq!(held(repo, case)?.case_of, Some(rule));
    Ok(())
}

fn former_book() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let former = wide(&repo, DONE, None)?;
    let filed = "UPDATE line SET state = 'waiting', outcome = NULL, after_ms = 4102444800000,
        body = json_set(body, '$.name', 'Work stays done', '$.case_of', ?2) WHERE id = ?1";
    assert_eq!(repo.write(filed, (former, rule))?, 1);
    assert_eq!(
        repo.invariants(100)?["books"].as_array().map(Vec::len),
        Some(1)
    );
    let rows = [quoted(&repo, SAVED)?, quoted(&repo, SENT)?];
    for _ in &rows {
        round(&repo, filing)?;
    }
    assert_eq!(
        held(&repo, rows[0])?.book,
        None,
        "an example was taken for a book"
    );
    let new = held(&repo, rows[1])?.book.context("no new book")?;
    assert_ne!(new, former, "an example was taken for a book");
    assert_eq!(
        repo.above(former)?[0].outcome,
        None,
        "an example was opened as a book"
    );
    Ok(())
}

fn unquoted() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let mut rows = vec![];
    for words in [TYPED, SHOWN, SAVED] {
        rows.push(invariant(&repo, words, |_| {})?);
    }
    for _ in &rows {
        round(&repo, filing)?;
    }
    assert_eq!(held(&repo, rows[0])?.case_of, Some(rule));
    for row in &rows[1..] {
        let loose = held(&repo, *row)?;
        assert_eq!(
            (loose.book, loose.spans),
            (None, vec![]),
            "its own evidence"
        );
    }
    assert_eq!(
        repo.invariants(100)?["books"].as_array().map(Vec::len),
        Some(1)
    );
    Ok(())
}

fn said_again() -> Result<()> {
    let again: intent::Answers = |step, tries, request| match step {
        "derive" => json!({"invariants":[{"words":RULE.to_uppercase(),"harm":"low"}]}),
        _ => found(step, tries, request),
    };
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    wide(&repo, RULE, Some(book))?;
    let before = listed(&repo, Kind::Invariant)?.len();
    let promise = promised(&repo, "No number above the limit")?;
    for _ in 0..4 {
        if round(&repo, again)?.1[0].0 == "derive" {
            break;
        }
    }
    assert_eq!(repo.above(promise)?[0].outcome, Some(Outcome::Written));
    let after = listed(&repo, Kind::Invariant)?.len();
    assert_eq!(after, before, "written a second time");
    Ok(())
}

fn standing_aside() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let case = example(&repo, "Nothing harms the program.", rule)?;
    let other = wide(&repo, "Nothing is lost.", Some(book))?;
    let own = "UPDATE line SET added_by = 'symbiote' WHERE id IN (?1, ?2)";
    assert_eq!(repo.write(own, (case, other))?, 2);
    let found = repo.invariants(100)?;
    assert_eq!(found["books"][0]["rules"], 1, "a standing rule in the list");
    let listed = found["invariants"].as_array().context("no invariants")?;
    let held = listed.iter().find(|one| one["id"] == rule);
    let held = held.context("not listed")?;
    assert_eq!(held["examples"], 0, "a standing rule as an example");
    Ok(())
}
