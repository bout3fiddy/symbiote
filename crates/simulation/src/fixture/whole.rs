use super::hunt::{Call, found, nothing, work};
use super::intent::{Answers, commit, ends, listed, request, round, start, tried};
use super::*;
use symbiote_core::Severity;
use symbiote_core::intent::PLACES_MAX;
use symbiote_core::line::{Kind, STANDING};
use symbiote_engine::line::{AGENT, Body, Draft, Files, Formula, Invariant, Place, Said};
use symbiote_providers::catalog::DEEPSEEK;

const OPENED: &str = "Somebody opens a saved list";
const START: &str = "export const shown = (n: number) => clampToMaximum(n, 9)";
const STEPS_MAX: usize = 12;
const TYPED: &str = "docs/typed.md";
const FILED: &str = "docs/filed.md";
const LIST: &str = "docs/list.md";
const RULE: &str = "No number above the limit is ever shown, whichever way it came in.";
const SECOND: &str = "A number that was taken out never comes back.";
const JUDGED: &str = "Every number is shown twice.";
const OLD: &str = "A typed number is never above the limit.";
const LONE: &str = "No number is asked for twice.";
const STRAY: &str = "A number is shown in full.";
const QUOTED: &str = "A number is never shown as a word.";
const HANDED: &str = "A number is never sent to a stranger.";
const NAME: &str = "Numbers keep their limit";
const LIMIT: &str = "export const limit = 9\n";
const SHOWN: &str = "import { limit } from './helper'\n\
    export const shown = (n: number) => Math.min(n, limit)\n";

pub(super) fn replay() -> Result<()> {
    from_the_code()?;
    wrong_guess()?;
    spanned()?;
    unnamed()?;
    in_turn()?;
    filed()?;
    half()?;
    crowded()
}

fn guessed(step: &str, tries: usize, request: &Value) -> Value {
    let start = |line: &str| json!({"words":OPENED,"starts":[{"source":"other.ts","words":line}]});
    let known = request["known"].to_string();
    assert!(!known.contains(SECOND), "a guess is known as a promise");
    match step {
        "derive" if request["behaviour"].is_string() => json!({"invariants":[],"why":"None."}),
        "read" if tries == 0 => json!({"behaviours":[start("clampToMaximum(n, 9)")]}),
        "read" => json!({"behaviours":[start(START)]}),
        "derive" => {
            assert_eq!(request["action"], OPENED);
            assert_eq!(request["catalogue"], json!([]));
            json!({"invariants":[{"event":"The list is opened twice.","nearest":null,
                "leaves_open":"Nothing guards it.","words":SECOND,"harm":"high"}]})
        }
        "find" => json!({"how":"It shows a number.",
            "files":[{"path":"other.ts","why":"It shows it."}]}),
        _ => json!({"finding":null,"covered":"nothing"}),
    }
}

pub(super) fn opened(paths: &[&str]) -> Draft {
    let start = |path: &&str| Said {
        source: (*path).into(),
        words: START.into(),
    };
    let mut body = Body::promise(String::new(), String::new());
    if let Body::Behaviour(action) = &mut body {
        action.starts = paths.iter().map(start).collect();
    }
    Draft {
        parent: None,
        words: OPENED.into(),
        body,
        added_by: DEEPSEEK.into(),
        run: None,
    }
}

fn wrong_guess() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    let action = repo.add_row(&opened(&["other.ts"]))?;
    let rule = repo.add_row(&Draft {
        parent: Some(action),
        added_by: DEEPSEEK.into(),
        ..drafted(SECOND, Severity::Critical, false)
    })?;
    for row in [action, rule] {
        assert_eq!(repo.write(done, [row])?, 1);
    }
    for path in ["range.ts", "other.ts"] {
        let oid = repo.git(&["rev-parse", &format!("HEAD:{path}")])?;
        let (path, why) = (path.into(), "It shows it.".into());
        let files = vec![Place {
            path,
            oid: oid.trim().into(),
            why,
        }];
        let (how, read) = ("It shows a number.".into(), None);
        repo.add_row(&Draft {
            parent: Some(rule),
            words: SECOND.into(),
            body: Body::Files(Files { how, files, read }),
            added_by: DEEPSEEK.into(),
            run: None,
        })?;
    }
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (outcome, crew) = work(&repo, &[hunt], "wrong_invariant")?;
    assert_eq!(outcome, Outcome::Refuted);
    assert_eq!(crew.steps(), ["hunt", "judge", "judge"], "asked for quotes");
    let told = |call: &Call| call.request.contains("Nobody has promised it");
    assert!(crew.asked.iter().all(told));
    let rules = ends(&repo, Kind::Invariant)?;
    assert_eq!(rules, [Some(Outcome::Declined)], "hunted again");
    let files = ends(&repo, Kind::Files)?;
    assert_eq!(files, [Some(Outcome::Declined), Some(Outcome::Stale)]);
    let inbox = repo.inbox(9)?["items"].to_string();
    assert!(!inbox.contains("disputed"), "a guess asks for a word");
    Ok(())
}

fn from_the_code() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    assert_eq!(
        round(&repo, guessed)?.1[0].0,
        "hunt",
        "one hunt reads it whole"
    );
    fs::create_dir(repo.root.join("more"))?;
    for nr in 0..PLACES_MAX {
        let text = format!("export const number = {nr}\n");
        fs::write(repo.root.join(format!("more/{nr}.ts")), text)?;
    }
    repo.git(&["add", "more"])?;
    let filler = "// It is long.\n".repeat(8 * 1024);
    let long = format!("import {{ clampToMaximum }} from './range'\n{filler}{START}\n{filler}");
    commit(&repo, "other.ts", Some(&long))?;
    commit(&repo, "more/last.ts", Some("export const last = 1\n"))?;
    let (outcome, asked) = round(&repo, guessed)?;
    let steps: Vec<_> = asked.iter().map(|one| one.0).collect();
    assert_eq!((outcome, &steps[..]), (Outcome::Written, &["read"; 2][..]));
    assert!(asked[1].1.to_string().contains("copy a whole line"));
    let action = listed(&repo, Kind::Behaviour)?.pop().context("no action")?;
    assert!(matches!(&action.body, Body::Behaviour(told) if told.starts[0].words == START));
    let (_, asked) = round(&repo, guessed)?;
    assert_eq!((asked.len(), asked[0].0), (1, "derive"));
    let sent = merge_payload(&asked[0].1)?;
    assert_eq!(sent["companions"][0]["path"], "other.ts");
    let part = sent["companions"][0]["source"].as_str().context("cut")?;
    assert!(part.contains(START) && (100_000..long.len()).contains(&part.len()));
    let guess = listed(&repo, Kind::Invariant)?.pop().context("no rule")?;
    assert_eq!((&*guess.words, guess.parent), (SECOND, Some(action.id)));
    let promise = Body::promise(String::new(), String::new());
    repo.add_row(&Draft {
        words: RULE.into(),
        body: promise,
        ..opened(&[])
    })?;
    assert_eq!(round(&repo, guessed)?.1[0].0, "derive");
    let known = repo.add_row(&narrow(RULE, Severity::High))?;
    let offered = repo.offered(0)?;
    let guess = offered.iter().find(|row| row.id == guess.id);
    let guess = guess.context("not offered")?;
    assert!(guess.is_again);
    repo.mark(&[guess.id], Some(Severity::Critical), None, None)?;
    assert_eq!(offered[0].id, known, "a guess goes before a known rule");
    let mut steps = vec![];
    while steps.last() != Some(&true) {
        assert!(steps.len() < STEPS_MAX, "the guess was never hunted");
        let (_, asked) = round(&repo, guessed)?;
        assert_ne!(asked[0].0, "read", "listed again");
        steps.push(stage_text(&asked[0].1).contains("Nobody has promised it"));
    }
    assert_eq!(listed(&repo, Kind::Project)?.len(), 1);
    Ok(())
}

fn promises(source: &str) -> [String; 3] {
    let said = match source {
        TYPED => [
            "A number somebody types is never shown above the limit",
            "The page says why it lowers a number",
            "A number taken out on the page is gone",
        ],
        FILED => [
            "A number from a file is never shown above the limit",
            "A file that is sent twice counts once",
            "A file never brings back a number taken out",
        ],
        _ => [
            "This page shows every number once",
            "This page is the same on every device",
            "This page keeps its order after a restart",
        ],
    };
    said.map(|said| match source {
        TYPED | FILED => said.to_owned(),
        _ => format!("{said}, says {source}"),
    })
}

fn sentence(source: &str, at: usize) -> String {
    format!("{}.", promises(source)[at])
}

fn write_documents(repo: &Repo, paths: &[&str]) -> Result<()> {
    for path in paths {
        commit(repo, path, Some(&promises(path).join(".\n\n")))?;
    }
    Ok(())
}

fn project(root: &Path) -> Result<Repo> {
    let repo = start(root)?;
    let source = sample(Runtime::Bun).source;
    let filed = format!(
        "import {{ limit }} from './helper'\n{source}\
        export const filed = (n: number) => clampToMaximum(n, limit)\n"
    );
    for (path, code) in [
        ("helper.ts", LIMIT),
        ("other.ts", SHOWN),
        ("range.ts", &filed),
    ] {
        commit(&repo, path, Some(code))?;
    }
    write_documents(&repo, &[TYPED, FILED])?;
    Ok(repo)
}

fn number(request: &Value, words: &str) -> u64 {
    let text = request["text"].as_str().unwrap_or_default();
    let line = text.lines().find_map(|line| line.strip_suffix(words));
    let number = line.and_then(|line| line.trim_end_matches(['.', ' ']).parse().ok());
    number.unwrap_or_else(|| panic!("{words} is not in {text}"))
}

fn answers(step: &str, tries: usize, request: &Value) -> Value {
    let place = |how: &str, paths: [&str; 2]| {
        let files = paths.map(|path| json!({"path":path,"why":"It shows or limits numbers."}));
        json!({"how":how,"files":files})
    };
    let typed = place("Somebody types one.", ["other.ts", "helper.ts"]);
    match step {
        "read" => {
            let source = request["source"].as_str().unwrap_or_default();
            let said =
                promises(source).map(|said| json!({"words":format!("{said}."),"quote":said}));
            json!({"behaviours":said})
        }
        "find" if request["spans"].is_null() => json!({"how":"Nothing here.","files":[]}),
        "find" if tries == 0 => json!({"places":[typed,
            place("Typed again.", ["helper.ts", "other.ts"])]}),
        "find" => json!({"places":[typed,
            place("A file brings many.", ["range.ts", "helper.ts"])]}),
        "hunt" => nothing(),
        _ => {
            assert_eq!(
                request["known"],
                json!([]),
                "a wide rule hides one of a feature"
            );
            json!({"invariants":[]})
        }
    }
}

fn wide(words: &str, spans: [u64; 2]) -> Value {
    json!({"name":NAME,"words":words,"harm":"high","spans":spans})
}

fn first_rule(step: &str, tries: usize, request: &Value) -> Value {
    if !request["sentences"].is_u64() {
        return answers(step, tries, request);
    }
    let of = |source, at| number(request, &sentence(source, at));
    let (typed, why, filed) = (of(TYPED, 0), of(TYPED, 1), of(FILED, 0));
    match tries {
        0 => json!({"invariants":[wide(RULE, [typed, why]), wide(RULE, [typed, 999])]}),
        _ => json!({"invariants":[wide(RULE, [typed, filed])]}),
    }
}

fn until_whole(repo: &Repo, answers: Answers) -> Result<(Outcome, Vec<(&'static str, Value)>)> {
    for _ in 0..16 {
        let (outcome, asked) = round(repo, answers)?;
        assert_ne!(asked[0].0, "hunt", "the whole was never looked at");
        if asked[0].0 == "derive" && request(&asked[0])?["sentences"].is_u64() {
            return Ok((outcome, asked));
        }
    }
    bail!("the backlog has no end")
}

fn spanned() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let (outcome, asked) = until_whole(&repo, first_rule)?;
    assert_eq!((outcome, asked.len()), (Outcome::Written, 2));
    let open = "SELECT json_quote(count(*)) FROM line
        WHERE state <> 'done' AND kind IN ('project', 'behaviour')";
    assert_eq!(repo.read::<u32>(open, [])?, [0], "documents are still due");
    let told = request(&asked[0])?;
    assert_eq!(told["sentences"], 6);
    assert_eq!(told["code"], json!(["helper.ts", "other.ts", "range.ts"]));
    let refused = asked[1].1.to_string();
    for why in [
        "spans needs sentences from two documents",
        "spans has 999, no number in text",
    ] {
        assert!(refused.contains(why), "{refused}");
    }
    let [rule] = &listed(&repo, Kind::Invariant)?[..] else {
        bail!("not one rule")
    };
    let Body::Invariant(Invariant { spans, name, .. }) = &rule.body else {
        bail!("no rule")
    };
    let said = [FILED, TYPED].map(|source| Said {
        source: source.into(),
        words: sentence(source, 0),
    });
    assert_eq!((&*rule.words, &spans[..]), (RULE, &said[..]));
    assert_eq!(name.as_deref(), Some(NAME));
    assert_eq!(repo.invariants(100)?["books"][0]["name"], NAME);
    let (outcome, asked) = round(&repo, first_rule)?;
    assert_eq!((outcome, asked.len()), (Outcome::Written, 2));
    assert_eq!(request(&asked[0])?["spans"], json!(said));
    let told = asked[1].1.to_string();
    assert!(
        told.contains("way 2 has the files of an earlier one"),
        "{told}"
    );
    hunted(&repo, rule.id)?;
    grown(&repo)
}

fn unnamed() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let answers: Answers = |step, tries, request| {
        if !request["sentences"].is_u64() {
            return answers(step, tries, request);
        }
        let of = |at| [TYPED, FILED].map(|source| number(request, &sentence(source, at)));
        let (mut first, mut second) = (wide(RULE, of(0)), wide(SECOND, of(2)));
        first["name"] = Value::Null;
        second["name"] = json!("n".repeat(41));
        let mut third = wide(JUDGED, of(1));
        third["name"] = json!(7);
        json!({"invariants":[first, second, third]})
    };
    let (outcome, asked) = until_whole(&repo, answers)?;
    assert_eq!((outcome, asked.len()), (Outcome::Written, 1));
    let rules = listed(&repo, Kind::Invariant)?;
    let names = rules.iter().map(|rule| match &rule.body {
        Body::Invariant(rule) => (rule.spans.len(), rule.name.as_deref()),
        _ => (0, None),
    });
    assert_eq!(names.collect::<Vec<_>>(), [(2, None); 3]);
    Ok(())
}

fn hunted(repo: &Repo, rule: u64) -> Result<()> {
    use Outcome::{NoFinding, Ready};
    let rows = listed(repo, Kind::Files)?;
    let places = rows.iter().map(|row| match &row.body {
        Body::Files(Files { how, files, .. }) => (row.parent, &**how, &*files[0].path),
        _ => (None, "", ""),
    });
    let expected = [
        (Some(rule), "Somebody types one.", "other.ts"),
        (Some(rule), "A file brings many.", "range.ts"),
    ];
    assert_eq!(places.collect::<Vec<_>>(), expected);
    let (outcome, first) = work(repo, &[nothing()], "")?;
    assert_eq!(outcome, NoFinding);
    assert_eq!(
        ends(repo, Kind::Files)?,
        [Some(NoFinding), None],
        "one place for all"
    );
    let hunt = found("a file gets past the limit", sample(Runtime::Bun).probe);
    let (outcome, second) = work(repo, &[hunt], "supported")?;
    assert_eq!(outcome, Ready);
    assert!(second.steps().contains(&"judge"));
    let calls = first.asked.iter().zip([expected[0].1]);
    let calls = calls.chain(second.asked.iter().map(|call| (call, expected[1].1)));
    for (call, how) in calls {
        for words in [RULE, how, TYPED, &sentence(TYPED, 0), &sentence(FILED, 0)] {
            assert!(call.request.contains(words), "without {words}");
        }
    }
    let [bug, partner] = &listed(repo, Kind::Bug)?[..] else {
        bail!("missing rule bug or partner")
    };
    assert!(partner.parent.is_none());
    assert_eq!(bug.parent, Some(rows[1].id));
    assert_eq!(
        repo.land_run(bug.run.context("no run")?)?.outcome,
        Outcome::Landed
    );
    Ok(())
}

fn grown(repo: &Repo) -> Result<()> {
    write_documents(repo, &[LIST, "docs/shown.md"])?;
    let again: Answers = |step, tries, request| match request["sentences"].is_u64() {
        true => json!({"invariants":[]}),
        false => answers(step, tries, request),
    };
    let mut steps = vec![];
    for _ in 0..16 {
        steps.push(round(repo, again)?.1[0].0);
    }
    let whole = "SELECT json_quote(count(*)) FROM line
        WHERE kind = 'project' AND body ->> '$.path' = '.'";
    let asked = repo.read::<u32>(whole, [])?;
    assert_eq!(asked, [1], "a book, and the whole again: {steps:?}");
    Ok(())
}

fn drafted(words: &str, harm: Severity, is_wide: bool) -> Draft {
    let said = [TYPED, FILED].map(|source| Said {
        source: source.into(),
        words: "It holds.".into(),
    });
    let spans = said.into_iter().filter(|_| is_wide).collect();
    Draft {
        parent: None,
        words: words.into(),
        body: Body::rule(None, harm, spans),
        added_by: SYMBIOTE.into(),
        run: None,
    }
}

fn in_turn() -> Result<()> {
    let dir = tempdir()?;
    let repo = intent::sources(dir.path())?;
    let one = repo.add_row(&drafted(RULE, Severity::High, false))?;
    let all = repo.add_row(&drafted(RULE, Severity::High, true))?;
    assert_eq!(repo.add_row(&drafted(RULE, Severity::Low, true))?, all);
    let worst = repo.add_row(&drafted(SECOND, Severity::Critical, false))?;
    let offered: Vec<_> = repo.offered(0)?.iter().map(|row| row.id).collect();
    assert_eq!(
        offered,
        [worst, all, one],
        "a rule of the whole has to wait"
    );
    Ok(())
}

fn filing(step: &str, _: usize, request: &Value) -> Value {
    let books = request["books"].as_array().map_or(&[][..], Vec::as_slice);
    assert!(books.len() < 2, "a refused rule is a book");
    let book = books.first().map(|book| &book["book"]);
    assert!(books.iter().all(|book| book["name"] == RULE));
    match step {
        "read" => json!({"behaviours":[{"words":"It is shown.","quote":promises(LIST)[0]}]}),
        "derive" if request["sentences"].is_u64() => json!({"invariants":[]}),
        "derive" => json!({"invariants":[
            {"words":JUDGED,"harm":"low","wide":JUDGED,"book":book},
            {"words":SECOND,"harm":"low","wide":SECOND,"book":999},
            {"words":QUOTED,"harm":"low","wide":QUOTED,"book":"7","name":["7"]},
            {"words":STANDING[0].1,"harm":"low","wide":STANDING[0].1,"book":book},
            {"words":OLD,"harm":"low","wide":OLD,"book":book}]}),
        "find" if request["invariant"] == STRAY => {
            let files = json!([{"path":"other.ts","why":"It shows numbers."}]);
            let wide = &request["invariant"];
            json!({"places":[{"how":"It is shown.","book":null,"files":files},
                {"how":"It is shown again.","book":book,"wide":wide,"files":files}]})
        }
        "find"
            if [SECOND, LONE, HANDED]
                .iter()
                .any(|rule| request["invariant"] == *rule) =>
        {
            json!({"how":"Nothing here.","book":book,"wide":request["invariant"],"files":[]})
        }
        "find" => json!({"how":"It is shown.","book":book,"wide":request["invariant"],
            "files":[{"path":"other.ts","why":"It shows numbers."}]}),
        _ => nothing(),
    }
}

fn narrow(words: &str, harm: Severity) -> Draft {
    Draft {
        added_by: DEEPSEEK.into(),
        ..drafted(words, harm, false)
    }
}

fn under(repo: &Repo, row: u64, quote: &str) -> Result<()> {
    let promise = repo.add_row(&Draft {
        body: Body::promise("docs/old.md".into(), quote.into()),
        ..narrow(quote, Severity::Low)
    })?;
    let held = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(held, [promise])?, 1);
    let below = "UPDATE line SET id = ?2 + 1000, parent = ?2 WHERE id = ?1";
    assert_eq!(repo.write(below, (row, promise))?, 1);
    Ok(())
}

fn book_of(repo: &Repo, words: &str) -> Result<Option<u64>> {
    let rules = listed(repo, Kind::Invariant)?;
    let rule = rules.into_iter().find(|rule| rule.words == words);
    match rule.context("no such rule")?.body {
        Body::Invariant(rule) => Ok(rule.book),
        _ => bail!("no rule"),
    }
}

fn count(repo: &Repo, book: u64) -> Result<(Value, Value)> {
    let mut found = repo.invariants(100)?;
    assert_eq!(found["books"].as_array().map(Vec::len), Some(1));
    assert_eq!(found["books"][0]["id"], book);
    Ok((found["books"][0]["rules"].take(), found["unfiled"].take()))
}

fn filed() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = repo.add_row(&drafted(RULE, Severity::High, true))?;
    let refused = repo.add_row(&drafted("No number is shown.", Severity::High, true))?;
    let end = "UPDATE line SET state = 'done', outcome = ?2 WHERE id = ?1";
    for (rule, outcome) in [(book, "written"), (refused, "declined")] {
        assert_eq!(repo.write(end, (rule, outcome))?, 1);
    }
    assert_eq!(count(&repo, book)?, (json!(0), json!(0)));
    for (words, added_by, outcome, named) in [
        (LONE, DEEPSEEK, Outcome::NoFinding, Some(book)),
        (STRAY, DEEPSEEK, Outcome::Written, None),
        (HANDED, AGENT, Outcome::NoFinding, None),
    ] {
        let row = repo.add_row(&Draft {
            added_by: added_by.into(),
            ..narrow(words, Severity::Critical)
        })?;
        if words == LONE {
            under(&repo, row, "No number twice")?;
        }
        let (ended, asked) = round(&repo, filing)?;
        assert_eq!((ended, asked[0].0), (outcome, "find"), "{words}");
        assert_eq!(book_of(&repo, words)?, named, "{words}");
        let is_offered = request(&asked[0])?["books"].is_array();
        assert_eq!(is_offered, added_by != AGENT, "{words}");
    }
    let old = repo.add_row(&narrow(OLD, Severity::High))?;
    under(&repo, old, "Never above the limit")?;
    assert_eq!(count(&repo, book)?, (json!(1), json!(2)));
    commit(&repo, LIST, Some(&sentence(LIST, 0)))?;
    let mut steps = vec![];
    for _ in 0..48 {
        let step = round(&repo, filing)?.1[0].0;
        steps.push(step);
        if step == "derive"
            && book_of(&repo, JUDGED).is_ok()
            && !steps[..steps.len() - 1].contains(&step)
        {
            assert_eq!(book_of(&repo, JUDGED)?, Some(book));
            assert_eq!(book_of(&repo, SECOND)?, None, "a book nobody offered");
            assert_eq!(book_of(&repo, QUOTED)?, None, "a bad number costs the rule");
            assert_eq!(
                book_of(&repo, OLD)?,
                Some(book),
                "a rule said again gets no book"
            );
            let rules = repo.rows(Some(Kind::Invariant), None)?;
            let mut standing = rules.iter().filter(|rule| rule.words == STANDING[0].1);
            let rule = standing.next().context("no standing rule")?;
            assert!(matches!(&rule.body, Body::Invariant(rule) if rule.book.is_none()));
        }
        if count(&repo, book)?.1 == 1 && steps.contains(&"derive") {
            break;
        }
    }
    assert_eq!(count(&repo, book)?, (json!(5), json!(1)), "{steps:?}");
    let against = "UPDATE line SET outcome = 'disputed' WHERE id = ?1";
    assert_eq!(repo.write(against, [book])?, 1);
    let found = repo.invariants(100)?;
    assert_eq!(
        (&found["books"], &found["unfiled"]),
        (&json!([]), &json!(6))
    );
    Ok(())
}

fn half() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let book = repo.add_row(&drafted(RULE, Severity::High, true))?;
    let end = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(end, [book])?, 1);
    repo.add_row(&narrow(LONE, Severity::Critical))?;
    let answers: Answers = |step, _, request| {
        assert_eq!((step, &request["invariant"]), ("find", &json!(LONE)));
        let book = &request["books"][0]["book"];
        assert!(book.is_u64(), "no book is offered");
        json!({"places":[{"how":"Nothing here.","book":book,"files":[]},
            {"how":"It is shown.","book":book,
                "files":[{"path":"missing.ts","why":"It shows numbers."}]}]})
    };
    let (_, asked) = tried(&repo, answers)?;
    assert!(!asked.is_empty());
    let rules = listed(&repo, Kind::Invariant)?;
    let [_, rule] = &rules[..] else {
        bail!("not two rules")
    };
    assert_eq!(rule.outcome, None, "half an answer ends the rule");
    assert!(matches!(&rule.body, Body::Invariant(rule) if rule.book.is_none()));
    Ok(())
}

fn crowded() -> Result<()> {
    const COUNT: usize = 1000;
    let dir = tempdir()?;
    let repo = intent::sources(dir.path())?;
    let many = "INSERT INTO line (kind, words, body, same, added_by, state, outcome)
        WITH RECURSIVE at (nr) AS (SELECT 1 UNION ALL SELECT nr + 1 FROM at WHERE nr < ?1)
        SELECT 'behaviour', nr || ' ' || printf('%.*c', 200, 'x'), json_object(
            'source', iif(nr < ?1, 'docs/a.md', 'docs/z.md'), 'quote', ''), nr, 'agent',
            'done', 'written' FROM at";
    assert_eq!(repo.write(many, [COUNT as u32])?, COUNT);
    let refused = repo.add_row(&drafted(RULE, Severity::High, true))?;
    let formula = Formula {
        file: "formal/a.tla".into(),
        name: "Gone".into(),
        definition: "TRUE".into(),
    };
    let argued = repo.add_row(&Draft {
        body: Body::rule(Some(formula), Severity::High, vec![]),
        ..drafted(SECOND, Severity::High, false)
    })?;
    let end = "UPDATE line SET state = 'done', outcome = ?2 WHERE id = ?1";
    let judged = repo.add_row(&drafted(JUDGED, Severity::High, true))?;
    for (rule, outcome) in [(refused, "declined"), (argued, "disputed")] {
        assert_eq!(repo.write(end, (rule, outcome))?, 1);
    }
    let against = "The guide says otherwise.";
    assert_eq!(
        refuse(&repo, judged, against, false)?.outcome,
        Some(Outcome::Declined)
    );
    let nothing: Answers = |_, _, _| json!({"invariants":[],"finding":null,"why":"All is known."});
    let rests = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 1, takes = 1,
        after_ms = ?1 WHERE id = 1";
    assert_eq!(
        repo.write(rests, [symbiote_engine::now_ms()? + 600_000])?,
        1
    );
    assert_eq!(
        round(&repo, nothing)?.1[0].0,
        "hunt",
        "one promise still rests"
    );
    let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = 1";
    assert_eq!(repo.write(done, [])?, 1);
    let (outcome, asked) = round(&repo, nothing)?;
    assert_eq!((outcome, asked[0].0), (Outcome::NoFinding, "derive"));
    let passage = asked[0].1["messages"][1]["content"].as_str();
    let passage: Value = serde_json::from_str(passage.context("no text")?)?;
    let text = passage["text"].as_str().context("no text")?;
    assert!((150_000..175_000).contains(&text.len()), "{}", text.len());
    assert!(!text.contains(SECOND), "told what two sources disagree on");
    let last = format!("docs/z.md\n{COUNT}. ");
    assert!(text.contains(&last), "one document is not heard");
    let shown = text.lines().filter(|line| line.ends_with('x')).count();
    let told = format!("{shown} of {COUNT} sentences read together. All is known.");
    assert_eq!(repo.inspect(2, false)?["covered"], told);
    Ok(())
}
