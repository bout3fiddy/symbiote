use super::finds::{act, find, finish, landed, pick, team};
use super::hunt::{nothing, one, told_otherwise};
use super::intent::{self, MODULE, SPEC, commit, listed, project, request, round, start, tried};
use super::*;
use symbiote_core::Severity;
use symbiote_core::line::Kind;
use symbiote_engine::line::{Files, Invariant, Place, Progress, Said};
use symbiote_providers::catalog::DEEPSEEK;

const BOOK: &str = "What a person sets is kept.";
const RULE: &str = "No number above the limit is ever shown.";
const PROMISE: &str = "A shown number is never above the limit";

pub(super) fn replay() -> Result<()> {
    filed()?;
    unquoted()?;
    said_again()?;
    read_again()?;
    own_first()?;
    standing_aside()?;
    for closed in ["declined", "disputed", "stale"] {
        uncovered(closed)?;
        not_below_a_closed_rule(closed)?;
    }
    hands_off()?;
    not_by_a_closed_rule()?;
    beside_a_closed_rule()?;
    from_a_repair()?;
    in_turn()?;
    for closed in ["stale", "duplicate"] {
        for verdict in ["supported", "wrong_invariant"] {
            closed_under_a_bug(closed, verdict)?;
        }
    }
    Ok(())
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

const TYPED: &str = "A typed number is kept.";
const SHOWN: &str = "A shown number is kept.";
const SAVED: &str = "A saved number is kept.";
const SENT: &str = "A sent number is kept.";
const CHECKED: &str = "A checked number is kept.";
const DONE: &str = "Work that was done stays done.";
const ECHOED: &str = "An echoed number is kept.";
const BARE: &str = "A bare number is kept.";
const WIDE_SHOWN: &str = "Whatever is shown stays.";
const WIDE_SAVED: &str = "Whatever is saved stays.";
const WIDE_SENT: &str = "Whatever is sent stays.";
const WIDE_CHECKED: &str = "Whatever is checked holds.";
const WIDE_ONE: &str = "Everything stays.";
const DEFINITION: &str = "Kept == TRUE";

fn filing(step: &str, _: usize, request: &Value) -> Value {
    if step == "hunt" {
        return json!({"finding":null});
    }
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
            filed(SHOWN, ("covered_by", json!(first))),
            filed(SHOWN, ("covered_by", json!(own))),
            {"words":SHOWN,"harm":"low","wide":WIDE_ONE,
                "new_book":new("Another book", "Nothing is lost.")},
            {"words":TYPED,"harm":"low","wide":WIDE_ONE,"book":book},
            {"words":"One thing is kept.","harm":"low","book":book,"wide":WIDE_ONE},
            {"words":"Two things are kept.","harm":"low","book":book,"wide":WIDE_ONE},
            {"words":WIDE_SHOWN,"harm":"low"}]});
    }
    let (key, value, wide) = match request["invariant"].as_str() {
        Some(TYPED) => ("covered_by", json!(rules.first()), None),
        Some(SHOWN) => ("book", book.clone(), Some(WIDE_SHOWN)),
        Some(ECHOED) => ("book", book.clone(), Some(WIDE_SHOWN)),
        Some(BARE) => ("book", book.clone(), Some("")),
        Some(SAVED) => ("new_book", new("Work stays done.", DONE), Some(WIDE_SAVED)),
        Some(SENT) => {
            let named = new("WORK STAYS DONE", "A job is not undone.");
            ("new_book", named, Some(WIDE_SENT))
        }
        _ => {
            let named = new("Formal work", WIDE_CHECKED);
            ("new_book", named, Some(WIDE_CHECKED))
        }
    };
    let files = match request["invariant"].as_str() {
        Some(TYPED | SHOWN) => json!([{"path":"other.ts","why":"It shows numbers."}]),
        _ => json!([]),
    };
    let mut answer = json!({"how":"It is shown.","files":files});
    answer[key] = value;
    answer["wide"] = json!(wide);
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
    for words in [TYPED, SHOWN, SAVED, SENT, ECHOED, BARE] {
        rows.push(quoted(&repo, words)?);
    }
    rows.push(invariant(&repo, CHECKED, |_| {})?);
    let formula = "UPDATE line SET body = json_set(body, '$.formula', json_object(
        'file', 'docs/shown.md', 'name', 'Kept', 'definition', ?2)) WHERE id = ?1";
    assert_eq!(repo.write(formula, (rows[6], DEFINITION))?, 1);
    for (at, row) in rows.iter().enumerate() {
        let told = find_next(&repo)?;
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

fn find_next(repo: &Repo) -> Result<Value> {
    for _ in 0..4 {
        let (_, asked) = round(repo, filing)?;
        if asked[0].0 == "find" {
            return request(&asked[0]);
        }
    }
    bail!("nothing is found")
}

fn three_ways(repo: &Repo, (book, rule): (u64, u64), rows: &[u64]) -> Result<()> {
    covered(repo, rows[0], rule)?;
    let shown = held(repo, rows[1])?;
    assert_eq!(shown.book, Some(book));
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
    let checked = held(repo, rows[6])?;
    let definition = said("docs/shown.md", DEFINITION);
    assert_eq!(checked.spans, definition);
    let formal = checked.book.context("no formal book")?;
    assert_eq!(repo.above(formal)?[0].words, WIDE_CHECKED);
    assert_eq!(held(repo, formal)?.spans, definition);
    let found = repo.invariants(100)?;
    assert_eq!(found["books"].as_array().map(Vec::len), Some(3));
    assert_eq!(found["books"][0]["rules"], 2);
    assert_eq!(found["unfiled"], 1, "only the one without wide words");
    wide_words(repo, rows)
}

fn wide_words(repo: &Repo, rows: &[u64]) -> Result<()> {
    let words = |row: u64| Ok::<_, anyhow::Error>(repo.above(row)?[0].words.clone());
    assert_eq!(words(rows[1])?, WIDE_SHOWN);
    assert_eq!(words(rows[2])?, WIDE_SAVED);
    assert_eq!(words(rows[5])?, BARE);
    assert_eq!(words(rows[6])?, WIDE_CHECKED);
    let echoed = &repo.above(rows[4])?[0];
    assert_eq!(echoed.outcome, Some(Outcome::Duplicate), "one rule twice");
    assert_eq!(held(repo, rows[5])?.book, None);
    let mut places = listed(repo, Kind::Files)?;
    places.retain(|place| place.parent == Some(rows[1]));
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].words, WIDE_SHOWN, "hunted by the narrow words");
    Ok(())
}

fn covered(repo: &Repo, row: u64, rule: u64) -> Result<()> {
    let closed = &repo.above(row)?[0];
    assert_eq!(closed.outcome, Some(Outcome::Duplicate));
    let told = held(repo, row)?;
    assert_eq!((told.book, told.spans), (None, vec![]));
    let mut places = listed(repo, Kind::Files)?;
    places.retain(|place| place.parent == Some(row));
    assert_eq!(places.len(), 1, "no place was named: {places:?}");
    assert_eq!(places[0].outcome, Some(Outcome::Stale), "it is searched");
    assert_eq!(repo.above(rule)?[0].outcome, Some(Outcome::Written));
    let found = repo.invariants(100)?;
    let listed = found["invariants"].as_array().context("no invariants")?;
    assert!(listed.iter().all(|one| one["id"] != row), "still listed");
    Ok(())
}

fn kept(repo: &Repo, rule: u64) -> Result<()> {
    let typed = "SELECT json_quote(id) FROM line WHERE words = ?1";
    let typed = *repo
        .read::<u64>(typed, [TYPED])?
        .first()
        .context("no row")?;
    let before = (held(repo, rule)?, held(repo, typed)?);
    let count = listed(repo, Kind::Invariant)?.len();
    let promise = promised(repo, "A number stays")?;
    for _ in 0..8 {
        let (_, asked) = round(repo, filing)?;
        if asked[0].0 == "derive" {
            let known = request(&asked[0])?["known"].to_string();
            assert!(!known.contains(TYPED), "covered, yet known: {known}");
            break;
        }
    }
    assert_eq!(repo.above(promise)?[0].outcome, Some(Outcome::Written));
    assert_eq!((held(repo, rule)?, held(repo, typed)?), before);
    assert_eq!(repo.above(typed)?[0].outcome, Some(Outcome::Duplicate));
    let new = &listed(repo, Kind::Invariant)?[count..];
    let told: Vec<_> = new.iter().map(|row| (&*row.words, row.outcome)).collect();
    let again = ["Two things are kept.", WIDE_SHOWN].map(|words| (words, Some(Outcome::Duplicate)));
    assert_eq!(
        told,
        [&[(WIDE_ONE, None)], &again[..]].concat(),
        "not one rule"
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
    assert_eq!(repo.above(rows[0])?[0].outcome, Some(Outcome::Duplicate));
    assert_eq!(repo.above(rule)?[0].outcome, Some(Outcome::Written));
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
        _ => covers(step, tries, request),
    };
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    wide(&repo, RULE, Some(book))?;
    let promise = promised(&repo, "No number above the limit")?;
    for _ in 0..4 {
        if round(&repo, again)?.1[0].0 == "derive" {
            break;
        }
    }
    assert_eq!(repo.above(promise)?[0].outcome, Some(Outcome::Written));
    let rules = listed(&repo, Kind::Invariant)?;
    let is_open = |rule: &&Row| rule.outcome != Some(Outcome::Duplicate);
    assert_eq!(rules.len(), 3);
    assert_eq!(rules.iter().filter(is_open).count(), 2, "asked again");
    Ok(())
}

fn covers(step: &str, _: usize, request: &Value) -> Value {
    let rules = request["books"][0]["rules"].as_object();
    let rule = rules.and_then(|rules| rules.keys().next());
    let rule: Option<u64> = rule.and_then(|rule| rule.parse().ok());
    let names = request["checks"].as_array().into_iter().flatten();
    let covered = |name: &Value| {
        let words = format!("{} holds.", name.as_str().unwrap_or_default());
        json!({"formula":name,"words":words,"harm":"low","covered_by":rule})
    };
    match step {
        "derive" => json!({"invariants":names.map(covered).collect::<Vec<_>>()}),
        _ => json!({"behaviours":[]}),
    }
}

fn read_all(repo: &Repo) -> Result<Vec<&'static str>> {
    let mut steps = vec![];
    for _ in 0..8 {
        let (outcome, asked) = tried(repo, covers)?;
        steps.extend(asked.iter().map(|(step, _)| *step));
        if outcome.is_err() {
            return Ok(steps);
        }
    }
    bail!("there is always more to do")
}

fn read_again() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    wide(&repo, RULE, Some(book))?;
    let steps = read_all(&repo)?;
    assert!(steps.contains(&"derive"), "{steps:?}");
    let before = listed(&repo, Kind::Invariant)?;
    assert!(before.len() > 2, "nothing was derived");
    let more = format!("{MODULE}\n\\* Read once more.\n");
    commit(&repo, SPEC, Some(&more))?;
    let steps = read_all(&repo)?;
    assert!(!steps.contains(&"derive"), "derived again: {steps:?}");
    assert_eq!(listed(&repo, Kind::Invariant)?.len(), before.len());
    Ok(())
}

fn own_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, "docs/shown.md", Some(PROMISE))?;
    let books = [wide(&repo, BOOK, None)?, wide(&repo, DONE, None)?];
    let elsewhere = "UPDATE line SET body = json_set(body, '$.spans[0].source', 'docs/other.md')
        WHERE id = ?1";
    let long = "kept ".repeat(380);
    for nr in 0..20 {
        let rule = wide(&repo, &format!("Rule {nr}: {long}"), Some(books[0]))?;
        assert_eq!(repo.write(elsewhere, [rule])?, 1);
    }
    let own = (0..20).map(|nr| wide(&repo, &format!("Own {nr}: {long}"), Some(books[1])));
    let own = own.collect::<Result<Vec<_>>>()?;
    promised(&repo, PROMISE)?;
    for _ in 0..4 {
        let (_, asked) = round(&repo, covers)?;
        if asked[0].0 == "derive" {
            let books = request(&asked[0])?["books"].clone();
            let listed = |at: usize| books[at]["rules"].as_object().context("no rules");
            assert!(listed(0)?.len() < 20, "all of them fit, nothing is tried");
            assert_eq!(listed(1)?.len(), own.len(), "left out its own");
            return Ok(());
        }
    }
    bail!("nothing was derived")
}

fn standing_aside() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    wide(&repo, RULE, Some(book))?;
    let other = wide(&repo, "Nothing is lost.", Some(book))?;
    let own = "UPDATE line SET added_by = 'symbiote' WHERE id = ?1";
    assert_eq!(repo.write(own, [other])?, 1);
    let found = repo.invariants(100)?;
    assert_eq!(found["books"][0]["rules"], 1, "a standing rule in the list");
    Ok(())
}

fn closed_under_a_bug(closed: &str, verdict: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    told_otherwise(&repo)?;
    let mut held = Held::new();
    let mut hunters = team(&[find("first way"), nothing()], "")?;
    let hunt = pick(&repo, &mut held, &hunters)?;
    assert_eq!(act(&repo, &mut held, hunt, &mut hunters)?, None);
    let hunt = pick(&repo, &mut held, &hunters)?;
    let close = "UPDATE line SET state = 'done', outcome = ?1 WHERE kind = 'invariant'";
    assert!(repo.write(close, [closed])? > 0);
    let mut others = team(&[], verdict)?;
    let proof = pick(&repo, &mut held, &others)?;
    let end = finish(&repo, &mut held, proof, &mut others)?;
    act(&repo, &mut held, hunt, &mut hunters)?;
    if verdict == "supported" {
        assert_eq!(end, Outcome::Ready, "{closed}");
        landed(&repo, 0)?;
    }
    drop(tried(&repo, covers)?);
    let places = listed(&repo, Kind::Files)?;
    let is_over = |place: &Row| place.state != Progress::Waiting;
    assert!(
        places.iter().all(is_over),
        "{closed} {verdict}: searched on"
    );
    let rules = listed(&repo, Kind::Invariant)?;
    let is_closed = |rule: &Row| json!(rule.outcome) == closed;
    assert!(rules.iter().all(is_closed), "{verdict}: {rules:?}");
    Ok(())
}

fn uncovered(closed: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    let row = quoted(&repo, TYPED)?;
    find_next(&repo)?;
    assert_eq!(held(&repo, row)?.covered_by, Some(rule));
    end(&repo, rule, closed)?;
    drop(tried(&repo, filing)?);
    assert_eq!(held(&repo, row)?.covered_by, None, "{closed}");
    let outcome = repo.above(row)?[0].outcome;
    assert_ne!(outcome, Some(Outcome::Duplicate), "{closed}: stays closed");
    Ok(())
}

fn again(step: &str, tries: usize, request: &Value) -> Value {
    let book = &request["books"][0]["book"];
    let rules = request["books"][0]["rules"].as_object();
    let rule = rules.and_then(|rules| rules.keys().next());
    let rule: Option<u64> = rule.and_then(|rule| rule.parse().ok());
    match step {
        "derive" => json!({"invariants":[
            {"words":TYPED,"harm":"low","covered_by":rule},
            {"words":SAVED,"harm":"low","book":book,"wide":WIDE_SAVED}]}),
        _ => filing(step, tries, request),
    }
}

fn hands_off() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    wide(&repo, RULE, Some(book))?;
    quoted(&repo, BARE)?;
    find_next(&repo)?;
    let rows = [quoted(&repo, TYPED)?, quoted(&repo, SAVED)?];
    taken(&repo, rows[0])?;
    end(&repo, rows[1], "written")?;
    let found = quoted(&repo, SHOWN)?;
    place(&repo, found, "other.ts")?;
    let looked = listed(&repo, Kind::Files)?[0].id;
    end(&repo, looked, "no_finding")?;
    let before = (held(&repo, rows[0])?, held(&repo, rows[1])?);
    let promise = promised(&repo, "A number stays")?;
    for _ in 0..8 {
        drop(tried(&repo, again)?);
    }
    assert_eq!(repo.above(promise)?[0].outcome, Some(Outcome::Written));
    assert_eq!((held(&repo, rows[0])?, held(&repo, rows[1])?), before);
    assert_eq!(repo.above(rows[1])?[0].words, SAVED);
    assert_eq!(repo.above(found)?[0].words, WIDE_SHOWN);
    assert_eq!(repo.above(looked)?[0].words, "It is shown.", "rewritten");
    Ok(())
}

fn not_by_a_closed_rule() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let closed = wide(&repo, WIDE_SHOWN, Some(book))?;
    end(&repo, closed, "declined")?;
    let row = quoted(&repo, SHOWN)?;
    find_next(&repo)?;
    assert_eq!(held(&repo, row)?.book, Some(book));
    assert_ne!(repo.above(row)?[0].outcome, Some(Outcome::Duplicate));
    Ok(())
}

fn anew(step: &str, tries: usize, request: &Value) -> Value {
    let book = &request["books"][0]["book"];
    match step {
        "derive" => json!({"invariants":[
            {"words":WIDE_SHOWN,"harm":"low","book":book,"wide":WIDE_SAVED}]}),
        _ => filing(step, tries, request),
    }
}

fn beside_a_closed_rule() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let closed = wide(&repo, WIDE_SHOWN, Some(book))?;
    end(&repo, closed, "declined")?;
    promised(&repo, "A number stays")?;
    drop(tried(&repo, anew)?);
    let rules = listed(&repo, Kind::Invariant)?;
    let is_new = |rule: &&Row| rule.words == WIDE_SAVED && rule.id > closed;
    assert_eq!(rules.iter().filter(is_new).count(), 1, "lost: {rules:?}");
    Ok(())
}

fn not_below_a_closed_rule(closed: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let rule = wide(&repo, RULE, Some(book))?;
    place(&repo, rule, "other.ts")?;
    let is_offered = || -> Result<bool> {
        let offered = repo.offered(0)?;
        Ok(offered.iter().any(|row| row.kind == Kind::Files))
    };
    assert!(is_offered()?);
    end(&repo, rule, closed)?;
    assert!(!is_offered()?, "searched below a {closed} rule");
    end(&repo, rule, "written")?;
    assert!(is_offered()?);
    Ok(())
}

fn from_a_repair() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let broken = "A number passed the limit.";
    let bug = repo.add_row(&Draft {
        parent: None,
        words: broken.into(),
        body: Body::Bug(Default::default()),
        added_by: DEEPSEEK.into(),
        run: None,
    })?;
    end(&repo, bug, "landed")?;
    let promise = promised(&repo, "")?;
    let below = "UPDATE line SET parent = ?2 WHERE id = ?1";
    let source = "UPDATE line SET body = json_set(body, '$.source', 'range.ts') WHERE id = ?1";
    assert_eq!(repo.write(source, [promise])?, 1);
    end(&repo, promise, "written")?;
    let row = invariant(&repo, SHOWN, |_| {})?;
    assert_eq!(repo.write(below, (row, promise))?, 1);
    let held_by = "UPDATE line SET id = id + 1000, parent = ?2 WHERE id = ?1";
    assert_eq!(repo.write(held_by, (row, promise))?, 1);
    let moved = "UPDATE line SET parent = ?2 WHERE id = ?1";
    assert_eq!(repo.write(moved, (promise, bug))?, 1);
    find_next(&repo)?;
    let told = held(&repo, row + 1000)?;
    assert_eq!(told.book, Some(book));
    assert_eq!(told.spans, said("range.ts", broken));
    Ok(())
}

fn taken(repo: &Repo, row: u64) -> Result<()> {
    let run = "INSERT OR IGNORE INTO run (id, record, written) VALUES (1, '{}', 1)";
    repo.write(run, [])?;
    let take = "UPDATE line SET state = 'taken', run = (SELECT max(id) FROM run) WHERE id = ?1";
    assert_eq!(repo.write(take, [row])?, 1);
    Ok(())
}

fn place(repo: &Repo, invariant: u64, path: &str) -> Result<()> {
    let path = path.to_owned();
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

fn in_turn() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = wide(&repo, BOOK, None)?;
    let many = wide(&repo, RULE, Some(book))?;
    let few = wide(&repo, "Nothing is lost.", Some(book))?;
    place(&repo, many, "other.ts")?;
    let first = listed(&repo, Kind::Files)?[0].id;
    taken(&repo, first)?;
    place(&repo, many, "range.ts")?;
    place(&repo, few, "other.ts")?;
    assert_eq!(listed(&repo, Kind::Files)?.len(), 3);
    let mut offered = repo.offered(0)?.into_iter();
    let next = offered
        .find(|row| row.kind == Kind::Files)
        .context("none")?;
    assert_eq!(repo.above(next.id)?[1].id, few, "one rule takes both");
    Ok(())
}

const DISPLAY: &str = "Display a number";
const SAVE: &str = "Save a number";
const ONCE: &str = "Retrying a save after a lost reply never adds the number twice.";

pub(super) fn actions() -> Result<()> {
    retired()?;
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let display = wide(&repo, WIDE_SHOWN, None)?;
    let save = wide(&repo, BOOK, None)?;
    let more = wide(&repo, DONE, None)?;
    wide(&repo, RULE, Some(display))?;
    for (book, words) in [(save, TYPED), (save, SAVED), (more, SENT), (more, CHECKED)] {
        wide(&repo, words, Some(book))?;
    }
    assert_eq!(round(&repo, action)?.1[0].0, "hunt");
    assert!(listed(&repo, Kind::Project)?.is_empty());
    repo.mark(&[display], None, None, Some(DISPLAY))?;
    repo.mark(&[save, more], None, None, Some(SAVE))?;
    let promise = promised(&repo, PROMISE)?;
    let wait = "UPDATE line SET after_ms = ?2 WHERE id = ?1";
    assert_eq!(
        repo.write(wait, (promise, symbiote_engine::now_ms()? + 600_000))?,
        1
    );
    assert_eq!(round(&repo, action)?.1[0].0, "hunt");
    assert!(listed(&repo, Kind::Project)?.is_empty(), "still reading");
    let later = symbiote_engine::now_ms()? + symbiote_core::pace::DAY_MS;
    assert_eq!(repo.write(wait, (promise, later))?, 1);
    let moved = wide(&repo, BARE, Some(display))?;
    for name in [DISPLAY, SAVE] {
        let (_, asked) = round(&repo, action)?;
        assert_eq!((asked.len(), asked[0].0), (1, "derive"));
        assert_eq!(request(&asked[0])?["action"], name);
        assert_eq!(listed(&repo, Kind::Project)?.len(), 2);
    }
    let rules = listed(&repo, Kind::Invariant)?;
    let row = rules
        .iter()
        .find(|row| row.words == ONCE)
        .context("no rule")?;
    let parent = &repo.above(row.id)?[1];
    assert!(matches!(&parent.body, Body::Project(doc) if doc.action.as_deref() == Some(SAVE)));
    let rule = held(&repo, row.id)?;
    assert_eq!((rule.harm, rule.book), (Severity::High, None));
    assert!(rule.security);
    assert_eq!(round(&repo, action)?.1[0].0, "find");
    assert_eq!(held(&repo, row.id)?.book, Some(save));
    searched(&repo, row.id)?;
    wide(&repo, ECHOED, Some(save))?;
    assert_eq!(round(&repo, action)?.1[0].0, "hunt", "one new rule in six");
    assert_eq!(listed(&repo, Kind::Project)?.len(), 2);
    let filed = "UPDATE line SET body = json_set(body, '$.book', ?2) WHERE id = ?1";
    assert_eq!(repo.write(filed, (moved, more))?, 1);
    let (_, asked) = round(&repo, action)?;
    assert_eq!(asked[0].0, "derive", "two new rules in seven");
    assert_eq!(request(&asked[0])?["action"], SAVE);
    assert_eq!(listed(&repo, Kind::Project)?.len(), 3);
    Ok(())
}

fn retired() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let display = wide(&repo, WIDE_SHOWN, None)?;
    let save = wide(&repo, BOOK, None)?;
    let more = wide(&repo, DONE, None)?;
    let other = wide(&repo, WIDE_SENT, None)?;
    wide(&repo, RULE, Some(display))?;
    wide(&repo, TYPED, Some(save))?;
    let old = invariant(&repo, RULE, |_| {})?;
    let wait = "UPDATE line SET after_ms = ?2 WHERE id = ?1 AND state = 'waiting'";
    let later = symbiote_engine::now_ms()? + symbiote_core::pace::DAY_MS;
    assert_eq!(repo.write(wait, (old, later))?, 1);
    repo.mark(&[display], None, None, Some(DISPLAY))?;
    repo.mark(&[save, more], None, None, Some(SAVE))?;
    repo.mark(&[other], None, None, Some("Send a number"))?;
    let before = listed(&repo, Kind::Invariant)?;
    let (outcome, asked) = round(&repo, |step, _, request| {
        assert_eq!(step, "derive");
        assert_eq!(request["action"], DISPLAY);
        json!({"invariants":[{"words":RULE,"harm":"critical","security":false},
            {"words":TYPED,"harm":"high","security":false}]})
    })?;
    assert_eq!(
        listed(&repo, Kind::Invariant)?,
        before,
        "an older rule changed"
    );
    assert_eq!((outcome, asked.len()), (Outcome::NoFinding, 1));
    let questions = listed(&repo, Kind::Project)?;
    let [done, waiting, sent] = questions.as_slice() else {
        bail!("expected one question per action")
    };
    assert_eq!(done.outcome, Some(Outcome::NoFinding));
    assert_eq!(waiting.words, SAVE);
    for row in [waiting, sent] {
        assert_eq!(repo.write(wait, (row.id, later))?, 1);
    }
    repo.mark(&[save], None, None, Some(""))?;
    assert_eq!(repo.above(waiting.id)?[0].state, Progress::Waiting);
    repo.mark(&[more], None, None, Some(DISPLAY))?;
    assert_eq!(repo.above(waiting.id)?[0].outcome, Some(Outcome::Stale));
    assert_eq!(repo.above(sent.id)?[0].state, Progress::Waiting);
    repo.mark(&[display, more], None, None, Some(""))?;
    end(&repo, other, "declined")?;
    assert_eq!(round(&repo, action)?.1[0].0, "hunt");
    assert_eq!(repo.above(sent.id)?[0].outcome, Some(Outcome::Stale));
    assert_eq!(repo.above(done.id)?[0], *done);
    Ok(())
}

fn action(step: &str, _: usize, request: &Value) -> Value {
    match step {
        "derive" => {
            let books = &request["catalogue"];
            let text = books.to_string();
            for words in [BOOK, WIDE_SHOWN, DONE, RULE, TYPED, SAVED, SENT, CHECKED] {
                assert!(text.contains(words), "left out {words}");
            }
            assert_eq!(request["code"], json!(["other.ts", "range.ts"]));
            assert_eq!(books[0]["own"], true);
            assert!(request["books"].is_null());
            if request["action"] == SAVE && !text.contains(ONCE) {
                assert_eq!(books[1]["own"], true);
                return json!({"invariants":[{"words":ONCE,"harm":"high","security":true,
                    "book":books[0]["book"],"wide":ONCE}]});
            }
            json!({"invariants":[],"why":"The rules cover the action."})
        }
        "find" => {
            assert_eq!(request["invariant"], ONCE);
            assert_eq!(request["books"][0]["name"], BOOK);
            json!({"how":"It takes the number.","book":request["books"][0]["book"],"wide":ONCE,
                "files":[{"path":"range.ts","why":"It accepts the number."}]})
        }
        "hunt" => nothing(),
        _ => panic!("unexpected {step}"),
    }
}

fn searched(repo: &Repo, rule: u64) -> Result<()> {
    for _ in 0..4 {
        let (_, asked) = round(repo, action)?;
        assert_eq!(asked[0].0, "hunt");
        let files = listed(repo, Kind::Files)?;
        let place = files.iter().find(|row| row.parent == Some(rule));
        if place.is_some_and(|row| row.outcome == Some(Outcome::NoFinding)) {
            assert!(asked[0].1.to_string().contains(ONCE));
            return Ok(());
        }
    }
    bail!("the new rule was never hunted")
}
