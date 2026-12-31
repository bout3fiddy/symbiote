use super::*;
use hardening::switch_on;
use hunt::{Crew, at_once, dispute, files, nothing, three, work, work_as};
use intent::{MODULE, SPEC, commit, listed, project};

const TEST: &str = "range.test.ts";
const NAMED: &str = "range.test.ts:a number above its limit stays";
const NAME: &str = "a number never passes its limit";
const WORDS: &str = "The limit counts, whatever the test expects.";
const OLD: &str = "expect(clampToMaximum(20, 10)).toBe(20)";
const FIX: [&str; 3] = ["range.ts", "Math.max", "Math.min"];
const PACKAGE: &str = r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#;
const TESTS: &str = "import { test, expect } from 'bun:test'
import { clampToMaximum } from './range'

test('equal numbers', () => {
  expect(clampToMaximum(5, 5)).toBe(5)
})

test('a number above its limit stays', () => {
  expect(clampToMaximum(20, 10)).toBe(20)
  expect(clampToMaximum(7, 7)).toBe(7)
})
";

pub(super) fn replay() -> Result<()> {
    parts(&[
        rewritten,
        refused,
        by_hand,
        another_find,
        another_test,
        said_in_words,
        found_elsewhere,
        same_test,
        said_again,
        outlived,
        another_rule,
        own_report,
        outside,
        fixed_already,
        paid_once,
    ])
}

fn paid_once() -> Result<()> {
    let steps = one_bug("")?;
    for reached in ["judge", "ready"] {
        assert_eq!(one_bug(reached)?, steps, "paid twice: {reached}");
    }
    Ok(())
}

pub(super) fn say(repo: &Repo, words: &str, test: Option<&str>, names: &[&str]) -> Result<Value> {
    say_below(repo, files(repo)?.parent, (words, test), names)
}

fn say_below(
    repo: &Repo,
    parent: Option<u64>,
    (words, test): (&str, Option<&str>),
    names: &[&str],
) -> Result<Value> {
    repo.tell(&Told {
        kind: Kind::Bug,
        words: words.to_owned(),
        parent,
        files: test.iter().map(|_| "range.ts".to_owned()).collect(),
        test: test.map(str::to_owned),
        patch: None,
        overrules: names.iter().map(|name| (*name).to_owned()).collect(),
    })
}

fn start(root: &Path) -> Result<(Repo, u64)> {
    let (repo, bug) = dispute(root)?;
    commit(&repo, "package.json", Some(PACKAGE))?;
    commit(&repo, TEST, Some(TESTS))?;
    Ok((repo, bug))
}

fn rewrite(new: &str, more: &[[&str; 3]]) -> Value {
    let own = format!("test('{NAME}', () => {{\n  expect(clampToMaximum(30, 10)).toBe(10)\n}})\n");
    let mut fix = edits(&[&[FIX, [TEST, OLD, new], [TEST, "", &own]], more].concat());
    fix["test"] = json!(NAME);
    fix
}

fn rewritten() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    let told = say(&repo, WORDS, None, &[NAMED])?;
    assert_eq!(told["id"], bug);
    assert_eq!(told["state"], "waiting");
    assert_eq!(three(&repo, bug)?, [None, None, Some(Outcome::Written)]);
    let new = "expect(clampToMaximum(20, 10)).toBe(10)";
    let idle = rewrite("expect(clampToMaximum(10, 10)).toBe(10)", &[]);
    let other = rewrite(new, &[[TEST, "(5, 5)).toBe(5)", "(5, 5)).toBeDefined()"]]);
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![rewrite(new, &[]), idle, other];
    let (outcome, crew) = work_as(&repo, crew)?;
    assert_eq!((outcome, crew.fixes.len()), (Outcome::Ready, 0));
    for call in &crew.asked {
        for told in [WORDS, OLD, "decided against them"] {
            assert!(call.request.contains(told), "{} without {told}", call.step);
        }
    }
    let told: String = crew.asked.iter().map(|call| &*call.messages).collect();
    for why in [
        "must keep every line",
        "has to fail on an assertion without the fix",
    ] {
        assert!(told.contains(why), "nobody was told: {why}");
    }
    let run = repo.above(bug)?[0].run.context("no run")?;
    say_below(&repo, None, (WORDS, None), &["range.test.ts:equal numbers"])?;
    assert!(repo.review(run).is_err(), "merged without the owner's word");
    say(&repo, WORDS, None, &[NAMED])?;
    say(&repo, "It has to be soon.", None, &[])?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"retain_regression":true,"exclude":["range.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let review = repo.review(run).expect_err("sent an extra test");
    let local = repo.land_run(run).expect_err("landed an extra test");
    for error in [review, local] {
        assert!(
            format!("{error:#}").contains("hardening edit weakened"),
            "{error:#}"
        );
    }
    switch_on(&repo)?;
    fs::write(repo.root.join(".git/order"), "range.ts\n")?;
    repo.git(&["config", "diff.orderFile", ".git/order"])?;
    repo.review(run)?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    let kept = repo.git(&["show", &format!("HEAD:{TEST}")])?;
    assert!(
        kept.starts_with(TESTS.replace(OLD, new).trim_end()),
        "{kept}"
    );
    for _ in 0..8 {
        let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
        let request = &crew.asked[0].request;
        if request.contains("\"repaired\"") {
            assert!(
                !request.contains("overruled"),
                "told of a test that is gone"
            );
            return Ok(());
        }
    }
    bail!("nobody looks there again")
}

fn outside() -> Result<()> {
    const FAR: &str = "tests/range.e2e.ts";
    const STAYS: &str = "expect(clampToMaximum(200, 100)).toBe(200)";
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"max_files":3,"retain_regression":true,
            "include":["range.ts","range.test.ts","more.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let far = TESTS.replace("bun:test", "a-browser").replace(OLD, STAYS);
    commit(&repo, FAR, Some(&far))?;
    commit(&repo, "more.test.ts", Some(TESTS))?;
    let [more, other] = ["more.test.ts", FAR].map(|path| NAMED.replace(TEST, path));
    say(&repo, WORDS, None, &[NAMED, &more, &other])?;
    let new = "expect(clampToMaximum(20, 10)).toBe(10)";
    let goes = "expect(clampToMaximum(200, 100)).toBe(100)";
    let due = [["more.test.ts", OLD, new], [FAR, STAYS, goes]];
    let fix = |more: &[[&str; 3]]| rewrite(new, &[&due, more].concat());
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![
        fix(&[]),
        fix(&[[FAR, "", "test('one more', () => {})"]]),
        fix(&[[FAR, "(5, 5)).toBe(5)", "(5, 5)).toBeDefined()"]]),
    ];
    let (outcome, crew) = work_as(&repo, crew)?;
    assert_eq!((outcome, crew.fixes.len()), (Outcome::Ready, 0));
    let refused = "outside the policy's paths nothing else changes";
    let mut told = crew.asked.iter().map(|call| &call.messages);
    assert!(
        told.any(|told| told.contains(refused)),
        "nobody was told why"
    );
    for call in crew.asked.iter().filter(|call| call.step == "review") {
        assert!(call.request.contains(STAYS) && call.messages.contains(goes));
    }
    let run = repo.above(bug)?[0].run.context("no run")?;
    repo.review(run)?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    let kept = repo.git(&["show", &format!("HEAD:{FAR}")])?;
    assert_eq!(kept.trim_end(), far.replace(STAYS, goes).trim_end());
    let rows = json!(repo.above(bug)?).to_string();
    for told in [WORDS, OLD, STAYS] {
        assert!(rows.contains(told), "forgot {told}");
    }
    Ok(())
}

fn refused() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    let is_refused = |names: &[&str]| say(&repo, WORDS, None, names).is_err();
    switch_on(&repo)?;
    commit(&repo, "more.test.ts", Some(&format!("{TESTS}{TESTS}")))?;
    let line = format!("test('one', () => {{}}); test('two', () => {{}})\n{TESTS}");
    commit(&repo, "line.test.ts", Some(&line))?;
    for names in [
        "a number above its limit stays",
        "range.test.ts:a number above",
        "range.ts:clampToMaximum",
        "gone.test.ts:a number above its limit stays",
        "more.test.ts:a number above its limit stays",
        "line.test.ts:one",
        "line.test.ts:two",
    ] {
        assert!(is_refused(&[NAMED, names]), "took {names}");
    }
    for words in ["", &"x".repeat(2001)] {
        let why = say(&repo, words, None, &[NAMED]).unwrap_err().to_string();
        assert!(why.contains("say it in 1 to 2000"), "{why}");
    }
    let rule = files(&repo)?.parent;
    let told = |kind, parent| {
        repo.tell(&Told {
            kind,
            words: WORDS.into(),
            parent,
            files: vec![],
            test: None,
            patch: None,
            overrules: vec![NAMED.into()],
        })
    };
    assert!(told(Kind::Invariant, None).is_err());
    assert!(told(Kind::Bug, Some(bug)).is_err());
    assert_eq!(three(&repo, bug)?, [Some(Outcome::Disputed); 3]);
    refuse(&repo, rule.context("no rule")?, "The test is right.", true)?;
    assert!(is_refused(&[NAMED]), "went over a person's no");
    Ok(())
}

fn by_hand() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    let [path, before, after] = FIX;
    let source = fixture_text(repo.root.join(path))?;
    fs::write(repo.root.join(path), source.replace(before, after))?;
    fs::write(repo.root.join(TEST), TESTS.replace("toBe(20)", "toBe(10)"))?;
    let patch = repo.git(&["diff"])? + "\n";
    repo.git(&["checkout", "--", "."])?;
    let name = NAMED.split_once(':').map(|(_, name)| name.to_owned());
    for names in [&[][..], &[NAMED]] {
        say(&repo, WORDS, None, names)?;
        let fix = repo.tell(&Told {
            kind: Kind::Fix,
            words: "It takes the lower one".into(),
            parent: Some(bug),
            files: vec![],
            test: name.clone(),
            patch: Some(patch.clone()),
            overrules: vec![],
        });
        assert_eq!(fix.is_ok(), !names.is_empty(), "{fix:?}");
    }
    let (outcome, crew) = work_as(&repo, Crew::new(&[], "supported"))?;
    assert_eq!(outcome, Outcome::Ready);
    assert!(!crew.steps().contains(&"repair"), "wrote another one");
    Ok(())
}

fn another_find() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    say(&repo, WORDS, None, &[NAMED])?;
    let theirs = "UPDATE line SET added_by = 'somebody' WHERE id = ?1";
    assert_eq!(repo.write(theirs, [bug])?, 1);
    let (outcome, crew) = work_as(&repo, Crew::new(&[], "sources_disagree"))?;
    assert!(crew.asked.iter().all(|call| !call.request.contains(WORDS)));
    assert_eq!(outcome, Outcome::Refuted, "two judges disputed it again");
    Ok(())
}

fn another_test() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = dispute(dir.path())?;
    let better = sample(Runtime::Bun).probe.replace("12, 9", "15, 9");
    let told = say(&repo, WORDS, Some(&better), &[])?;
    assert_eq!(told["id"], json!(bug));
    let (outcome, _) = work_as(&repo, Crew::new(&[], "supported"))?;
    assert_eq!(outcome, Outcome::Ready);
    let run = repo.above(bug)?[0].run.context("no run")?;
    let record = repo.inspect(run, true)?;
    let shown = &record["evidence"]["candidate"]["proof"]["claim"]["probe"];
    assert_eq!(*shown, json!(better), "went on with the old test");
    Ok(())
}

fn said_in_words() -> Result<()> {
    let dir = tempdir()?;
    let (repo, find) = dispute(dir.path())?;
    let own = report(&repo, WORDS, None, None)?["id"].take();
    assert_eq!(say(&repo, WORDS, None, &[])?["id"], json!(find));
    let own = own.as_u64().context("no number")?;
    assert_eq!(three(&repo, own)?, [Some(Outcome::Duplicate)]);
    let more = say(&repo, &"x".repeat(1990), None, &[]);
    assert!(more.is_err(), "cut off what a person says");
    Ok(())
}

fn found_elsewhere() -> Result<()> {
    let dir = tempdir()?;
    let (repo, find) = dispute(dir.path())?;
    let test = sample(Runtime::Bun).probe.replace("12, 9", "15, 9");
    let own = report(&repo, "It got past.", Some("other.ts"), Some(test.clone()))?;
    let theirs = "UPDATE line SET parent = 1 WHERE id = ?1";
    assert_eq!(repo.write(theirs, [own["id"].as_u64()])?, 1);
    let why = say(&repo, WORDS, Some(&test), &[]).unwrap_err().to_string();
    assert_eq!(
        why,
        format!("row {} is about the same bug already", own["id"])
    );
    assert_eq!(three(&repo, find)?, [Some(Outcome::Disputed); 3]);
    Ok(())
}

fn same_test() -> Result<()> {
    let dir = tempdir()?;
    let (repo, find) = dispute(dir.path())?;
    let probe = sample(Runtime::Bun).probe.to_owned();
    let own = report(&repo, "It got past.", Some("range.ts"), Some(probe))?;
    assert_eq!(say(&repo, WORDS, None, &[])?["id"], own["id"]);
    let ends = [Some(Outcome::Duplicate), None, Some(Outcome::Written)];
    assert_eq!(three(&repo, find)?, ends);
    assert_eq!(
        repo.above(find)?[0].added_by,
        "agent",
        "held against its finder"
    );
    Ok(())
}

fn said_again() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    say(&repo, WORDS, None, &[])?;
    let mut rounds = 0;
    while three(&repo, bug)?[0].is_none() {
        let (outcome, _) = work_as(&repo, Crew::new(&[], "supported"))?;
        assert!(matches!(outcome, Outcome::Regression | Outcome::NoRepair));
        at_once(&repo)?;
        rounds += 1;
        assert!(rounds < 9, "tries without end");
    }
    assert_eq!(say(&repo, WORDS, None, &[NAMED])?["id"], json!(bug));
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![rewrite("expect(clampToMaximum(20, 10)).toBe(10)", &[])];
    assert_eq!(work_as(&repo, crew)?.0, Outcome::Ready);
    let run = repo.above(bug)?[0].run.context("no run")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    assert_eq!(three(&repo, bug)?[0], Some(Outcome::Landed));
    Ok(())
}

fn read_again(repo: &Repo, bug: u64, text: &str) -> Result<()> {
    let later = "UPDATE line SET after_ms = 1 << 52 WHERE id = ?1";
    assert_eq!(repo.write(later, [bug])?, 1);
    commit(repo, SPEC, Some(text))?;
    assert_eq!(work(repo, &[], "")?.1.steps(), ["derive"]);
    at_once(repo)
}

fn lapsed(repo: &Repo) -> Result<bool> {
    let note = repo.listed(Some(Kind::Bug), None, true)?[0]["note"].take();
    let is_told = note.as_str().is_some_and(|note| note.contains(NAMED));
    assert_eq!(is_told, !note.is_null(), "{note}");
    Ok(is_told)
}

fn outlived() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    say(&repo, WORDS, None, &[NAMED])?;
    read_again(&repo, bug, &format!("{MODULE}\\* More words.\n"))?;
    assert!(!lapsed(&repo)?);
    commit(&repo, TEST, Some(&TESTS.replace('7', "8")))?;
    assert!(lapsed(&repo)?, "nobody hears that the test has changed");
    say(&repo, WORDS, None, &[NAMED])?;
    assert!(!lapsed(&repo)?);
    let rule = repo.above(bug)?.remove(2);
    let Body::Invariant(mut told) = rule.body else {
        bail!("no rule")
    };
    told.overruled.clear();
    let again = repo.add_row(&Draft {
        parent: rule.parent,
        words: rule.words,
        body: Body::Invariant(told),
        added_by: rule.added_by,
        run: None,
    })?;
    assert_eq!(again, rule.id, "wrote the same rule down twice");
    let mut team = Team {
        model: Crew::new(&[], "supported"),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    team.model.fixes = vec![rewrite("expect(clampToMaximum(20, 10)).toBe(10)", &[])];
    let mut run = None;
    let mut held = Held::new();
    while run.is_none() {
        pair::join(&repo, &held)?;
        let mut ctl = Controller {
            repo: &Repo::open(dir.path())?,
            options: options(),
            emit: &mut |_| {},
        };
        let task = ctl.pick(&mut held, team.models())?.context("no step")?;
        let id = task.run;
        match ctl.work(task, &mut team)? {
            ControlFlow::Break(done) => run = Some(done),
            ControlFlow::Continue(round) => drop(held.insert(id, Some(round))),
        }
    }
    assert_eq!(run.context("no run")?.outcome, Outcome::Ready);
    for call in &team.model.asked {
        assert!(call.request.contains(OLD), "{} is not told", call.step);
    }
    Ok(())
}

fn another_rule() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = start(dir.path())?;
    switch_on(&repo)?;
    say(&repo, WORDS, None, &[NAMED])?;
    read_again(&repo, bug, &MODULE.replace("<= limit", "< limit"))?;
    assert_eq!(three(&repo, bug)?, [None, None, Some(Outcome::Stale)]);
    assert!(lapsed(&repo)?, "nobody hears that the rule has changed");
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![rewrite("expect(clampToMaximum(20, 10)).toBe(10)", &[])];
    let (outcome, _) = work_as(&repo, crew)?;
    assert_ne!(outcome, Outcome::Ready, "rewrote it for another rule");
    Ok(())
}

fn own_report() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    commit(&repo, "package.json", Some(PACKAGE))?;
    commit(&repo, TEST, Some(TESTS))?;
    switch_on(&repo)?;
    let probe = sample(Runtime::Bun).probe;
    let told = || say_below(&repo, None, (WORDS, Some(probe)), &[NAMED]);
    let bug = told()?["id"].as_u64().context("no number")?;
    commit(&repo, TEST, Some(&TESTS.replace('7', "8")))?;
    assert!(lapsed(&repo)?, "nobody hears that the test has changed");
    assert_eq!(told()?["id"], json!(bug));
    assert!(!lapsed(&repo)?);
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![rewrite("expect(clampToMaximum(20, 10)).toBe(10)", &[])];
    let (outcome, crew) = work_as(&repo, crew)?;
    assert_eq!(outcome, Outcome::Ready);
    for call in &crew.asked {
        for told in [WORDS, OLD, "decided against them"] {
            assert!(call.request.contains(told), "{} without {told}", call.step);
        }
    }
    let run = repo.above(bug)?[0].run.context("no run")?;
    repo.review(run)?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    Ok(())
}

fn fixed_already() -> Result<()> {
    let dir = tempdir()?;
    let (repo, find) = dispute(dir.path())?;
    let test = sample(Runtime::Bun).probe.replace("12, 9", "15, 9");
    let own = report(&repo, WORDS, Some("range.ts"), Some(test.clone()))?["id"].take();
    let own = own.as_u64().context("no number")?;
    assert_eq!(
        work_as(&repo, Crew::new(&[], "supported"))?.0,
        Outcome::Ready
    );
    let run = repo.above(own)?[0].run.context("no run")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    assert_eq!(say(&repo, WORDS, Some(&test), &[])?["id"], json!(own));
    let ends = three(&repo, own)?;
    assert_eq!(ends[0], Some(Outcome::Landed), "fixes it twice");
    assert_eq!(ends[2], Some(Outcome::Written));
    assert!(ends[1].is_some(), "the files never end");
    let bugs = repo.listed(Some(Kind::Bug), None, true)?;
    assert_eq!(bugs.len(), 3);
    assert_eq!(bugs[2]["same_as"], own);
    assert_eq!(three(&repo, find)?[0], Some(Outcome::Duplicate));
    Ok(())
}

fn one_bug(reached: &str) -> Result<Vec<&'static str>> {
    let dir = tempdir()?;
    let (repo, find) = dispute(dir.path())?;
    let test = sample(Runtime::Bun).probe.replace("12, 9", "15, 9");
    pair::waiting(&repo, sample(Runtime::Bun))?;
    let partner = listed(&repo, Kind::Bug)?.pop().context("no partner")?;
    let own = report(&repo, WORDS, Some("other.ts"), Some(test.clone()))?["id"].take();
    let own = own.as_u64().context("no number")?;
    let mut team = Team {
        model: Crew::new(&[], "supported"),
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut run = None;
    while !reached.is_empty() && run.is_none() && !team.model.steps().contains(&reached) {
        let task = ctl.pick(&mut Held::new(), team.models())?;
        run = ctl.work(task.context("no step")?, &mut team)?.break_value();
    }
    for _ in 0..2 {
        assert_eq!(say(&repo, WORDS, Some(&test), &[])?["id"], json!(own));
    }
    let shown = repo.listed(Some(Kind::Bug), None, true)?;
    let shown = shown.iter().map(|bug| (&bug["id"], &bug["same_as"]));
    let due = [
        (&json!(own), &Value::Null),
        (&json!(partner.id), &Value::Null),
        (&json!(find), &json!(own)),
    ];
    assert_eq!(shown.collect::<Vec<_>>(), due);
    assert_eq!(three(&repo, own)?, [None, None, Some(Outcome::Written)]);
    let run = match run {
        Some(run) => run,
        None => ctl.round(&mut team)?.context("no run")?,
    };
    assert_eq!((run.outcome, run.ticket.bug), (Outcome::Ready, Some(own)));
    repo.review(run.ticket.id)?;
    assert_eq!(repo.land_run(run.ticket.id)?.outcome, Outcome::Landed);
    let ends = [Outcome::Landed, Outcome::Written, Outcome::Written];
    assert_eq!(three(&repo, own)?, ends.map(Some));
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 3, "a fourth bug");
    Ok(team.model.steps())
}
