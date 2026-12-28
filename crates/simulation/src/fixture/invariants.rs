use super::app::App;
use super::*;
use std::collections::BTreeMap;
use std::thread;
use std::time::Duration;
use symbiote_core::Severity;
use symbiote_engine::Origin;
use symbiote_engine::line::{
    Body, Bug, Document, Draft, Files, Place, SYMBIOTE, done, put_back, take,
};

macro_rules! web {
    ($($name:literal)*) => {
        [$(($name, include_str!(concat!("../../../app/web/", $name)))),*]
    };
}

const WEB: [(&str, &str); 7] = web!("facts.ts" "focus.ts" "invariants.ts" "links.ts" "story.ts"
    "colours.ts" "text.ts");
const MISREAD: &str = "The text allows one more. | It says so twice.";
const OTHERS: [u64; 2] = [5, 7];
const REPORT: Case = (
    "The total is one too high",
    "Broken",
    &["written"],
    &[("waiting", 1)],
);
const DISPUTE: u64 = 6;
const FIXED: u64 = 8;
const GAP: u64 = 9;
const BUSY: u64 = 18;
const PATIENCE: usize = 60;
const BOTH: &str = "a.md says “It adds.” b.md says “It shows.”";
type Case = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, u64)],
);

const CASES: [Case; 33] = [
    (
        "two sources disagree and a second look waits",
        "Two sources disagree",
        &["disputed", "waiting"],
        &[("disputed", DISPUTE), ("disputed", 4)],
    ),
    (
        "its bug was given up",
        "Not checked yet",
        &["interrupted"],
        &[("interrupted", 2)],
    ),
    (
        "a bug is proved and its place stays open",
        "Broken",
        &["taken"],
        &[("waiting", 1)],
    ),
    (
        "a bug is proved and a second look waits",
        "Broken, looking for more",
        &["no_finding", "written", "waiting"],
        &[("waiting", 1), ("refuted", 2), ("declined", 2)],
    ),
    (
        "a bug waits for its test",
        "Being tested",
        &["written", "waiting"],
        &[("waiting", 2)],
    ),
    (
        "a fix is merged and a second look waits",
        "Bug fixed, looking for more",
        &["written", "waiting"],
        &[("landed", FIXED)],
    ),
    (
        "a fix is merged and nothing more is found",
        "Bug fixed",
        &["written", "no_finding"],
        &[("landed", FIXED)],
    ),
    (
        "a suspicion was wrong and nothing more is found",
        "No break found",
        &["written", "no_finding"],
        &[("refuted", 2)],
    ),
    ("nothing is found", "No break found", &["no_finding"], &[]),
    (
        "nothing is found and nobody noted what was read",
        "Partly checked",
        &["old"],
        &[],
    ),
    ("a file was left unread", "Partly checked", &["part"], &[]),
    (
        "a file was left unread and the next check read it",
        "No break found",
        &["old.ts part", "old.ts no_finding"],
        &[],
    ),
    (
        "every file was read and the next check left one out",
        "No break found",
        &["old.ts no_finding", "old.ts part"],
        &[],
    ),
    (
        "nothing was found and new files wait",
        "Not checked yet",
        &["no_finding", "waiting"],
        &[],
    ),
    (
        "nothing was found and new files are read",
        "Being checked again",
        &["no_finding", "taken"],
        &[],
    ),
    (
        "nothing was found and the newest check was cut off",
        "Not checked yet",
        &["no_finding", "interrupted"],
        &[],
    ),
    (
        "nothing was found and the newest files are outdated",
        "Not checked yet",
        &["no_finding", "stale"],
        &[],
    ),
    (
        "nothing was found and the same files wait once more",
        "No break found",
        &["old.ts no_finding", "old.ts waiting"],
        &[],
    ),
    (
        "nothing was found and one more look was cut off",
        "No break found",
        &["old.ts no_finding", "old.ts interrupted"],
        &[],
    ),
    (
        "its files were passed by",
        "Not checked yet",
        &["interrupted"],
        &[],
    ),
    ("the files are read", "Being checked", &["taken"], &[]),
    ("the files wait", "Not checked yet", &["waiting"], &[]),
    ("no file is known", "Not checked yet", &[], &[]),
    (
        "one of two places was looked at",
        "No break in 1 of 2 files",
        &["written", "min.ts no_finding", "waiting"],
        &[],
    ),
    (
        "one of two places was given up",
        "No break in 1 of 2 files",
        &["min.ts no_finding", "interrupted"],
        &[],
    ),
    (
        "both places were looked at",
        "No break found",
        &["waiting", "min.ts stale", "no_finding", "min.ts no_finding"],
        &[],
    ),
    (
        "one of two places was left out",
        "No break found",
        &["min.ts waiting", "no_finding", "min.ts stale"],
        &[],
    ),
    (
        "the list of files is empty",
        "Not checked yet",
        &["empty"],
        &[],
    ),
    (
        "its bug was refused for the rule, which still holds",
        "Partly checked",
        &["declined"],
        &[("refuted", 4)],
    ),
    (
        "its files showed a bug of another promise",
        "No break found",
        &["no_finding"],
        &[("waiting", OTHERS[0])],
    ),
    (
        "its files showed only a bug that was known",
        "Partly checked",
        &["duplicate"],
        &[("waiting", OTHERS[1])],
    ),
    (
        "a model refused it for the last time",
        "Called wrong, a person has to decide",
        &[],
        &[],
    ),
    (
        "a merged fix was marked wrong later",
        "Broken",
        &["written"],
        &[("landed", GAP)],
    ),
];

const DROPPED: [Case; 8] = [
    (
        "its promise is gone and a bug is proved",
        "Broken, no longer promised",
        &["written"],
        &[("waiting", 1)],
    ),
    (
        "its text is gone and a bug waits for its test",
        "Being tested, no longer promised",
        &["written", "stale"],
        &[("waiting", 2)],
    ),
    (
        "its text is gone and its bug is fixed",
        "Bug fixed, no longer promised",
        &["written"],
        &[("landed", FIXED)],
    ),
    (
        "its text is gone and its suspicion was wrong",
        "No longer promised",
        &["written"],
        &[("refuted", 2)],
    ),
    (
        "its bug showed that it is wrong",
        "The rule was wrong",
        &["declined"],
        &[("refuted", 4)],
    ),
    (
        "somebody refused it before a look",
        "The rule was wrong",
        &[],
        &[],
    ),
    (
        "its formula was put into other words",
        "No longer promised",
        &[],
        &[],
    ),
    (
        "its text is gone and a person has settled what two sources say",
        "No longer promised",
        &["written"],
        &[("refuted", DISPUTE)],
    ),
];

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert_eq!(repo.invariants(1)?["invariants"], json!([]));
    assert!(repo.line_mark()?.is_empty());
    ran(&repo)?;
    grown(&repo)?;
    cut(&repo)?;
    let app = App::open(&repo)?;
    shown(&first(&repo, &app)?)?;
    bounded(&repo)?;
    marked(&repo)?;
    decided(&repo, &app)?;
    again(&repo, &app)?;
    moved(&repo, &app)?;
    turned(&repo, &app)?;
    thought(&repo, &app)?;
    repo.write("ALTER TABLE line RENAME TO lost", [])?;
    assert!(repo.invariants(1).is_err(), "an unread line looks empty");
    assert!(repo.line_mark().is_err());
    unread(&app, "Decided")?;
    unread(&App::open(&repo)?, "")
}

fn step(action: &str, result: &str, summary: &str) -> Value {
    assert!(!action.is_empty());
    assert!(!result.is_empty());
    json!({"action":action,"result":result,"started_ms":1,"duration_ms":1,
        "meter":{"summary":summary}})
}

fn ran(repo: &Repo) -> Result<()> {
    let run = |id: u64| json!({"run":{"id":id,"target":"sum.ts"}});
    for id in 1..=3 {
        keep(repo, &run(id))?;
    }
    for (id, result, summary) in [
        (4, "wrong_invariant", MISREAD),
        (DISPUTE, "sources_disagree", BOTH),
    ] {
        let mut run = run(id);
        run["stages"] = json!([step("judge", result, summary)]);
        keep(repo, &run)?;
    }
    for (id, title, outcome, result, test) in [
        (1, "it waits", None, "reproduced", "1"),
        (FIXED, "its fix is in", Some("landed"), "reproduced", "8"),
        (GAP, "its fix was wrong", Some("landed"), "reproduced", "9"),
        (
            10,
            "nobody has its row",
            Some("disputed"),
            "reproduced",
            "10",
        ),
        (11, "its test passes", Some("stale"), "reproduced", "11"),
        (
            12,
            "its test passes",
            Some("unproven"),
            "did_not_fail",
            "11",
        ),
        (13, "another test passes", Some("stale"), "reproduced", "13"),
        (
            14,
            "another test passes",
            Some("unproven"),
            "did_not_fail",
            "14",
        ),
    ] {
        let mut run = run(id);
        run["title"] = json!(title);
        run["outcome"] = json!(outcome);
        run["feedback"] = json!((id == GAP).then_some("regressed"));
        run["stages"] = json!([step("prove", result, "")]);
        run["evidence"] = json!({"claim":{"probe":test}});
        keep(repo, &run)?;
    }
    Ok(())
}

fn page(line: &Value, sheet: &Value) -> Result<Value> {
    let dir = tempdir()?;
    for (name, text) in WEB {
        fs::write(dir.path().join(name), text)?;
    }
    fs::write(dir.path().join("check.ts"), include_str!("invariants.ts"))?;
    let mut bun = Command::new("bun");
    bun.args(["--no-install", "check.ts"])
        .current_dir(dir.path());
    let given = serde_json::to_vec(&json!({"line":line,"sheet":sheet}))?;
    let said = process::run(&mut bun, given, FIXTURE_BYTES_MAX, 20)?;
    let said: Value = serde_json::from_slice(&said)?;
    assert!(said["points"].is_array());
    assert!(said["word"].is_string());
    Ok(said)
}

fn decided(repo: &Repo, app: &App) -> Result<()> {
    let settle = "UPDATE line SET outcome = iif(kind = 'bug', 'refuted', 'stale')
        WHERE outcome = 'disputed'";
    assert!(repo.write(settle, [])? > 2);
    let sheet = app.sheet(|sheet| sheet["disputes"] == json!([]))?;
    let said = page(&app.ask("invariants")?, &sheet)?;
    assert_eq!(said["bugs"]["two sources"], "Decided");
    let open = "Two sources disagree";
    assert_eq!(said["bugs"]["nobody has its row"], open, "without a record");
    assert_eq!(said["points"], json!([open]));
    Ok(())
}

fn again(repo: &Repo, app: &App) -> Result<()> {
    let bug = |above, words: &str| add(repo, above, words, Body::Bug(Bug::default()));
    let tried = |id: u64, bug: u64, title: &str, how: Option<&str>, marked: Option<&str>| {
        assert!(!title.is_empty());
        let stages = [step("prove", "reproduced", "")];
        let run = json!({"run":{"id":id,"target":"sum.ts","bug":bug},"title":title,
            "outcome":how,"feedback":marked,"stages":stages});
        keep(repo, &run)?;
        how.map_or(Ok(()), |how| end(repo, bug, how, id))
    };
    let left = bug(None, "it was given up")?;
    tried(15, left, "it was given up", Some("unproven"), None)?;
    bug(Some(left), "somebody reported it again")?;
    let fixed = bug(None, "it came back")?;
    let is_wrong = Some("regressed");
    tried(16, fixed, "it came back", Some("landed"), is_wrong)?;
    let fix = repo.add_row(&Draft {
        parent: Some(fixed),
        words: "its fix".into(),
        body: Body::Fix(json!({})),
        added_by: SYMBIOTE.into(),
        run: Some(16),
    })?;
    let rest = bug(Some(fix), "what its fix left")?;
    let place = add(repo, Some(rest), "what its fix left", files("sum.ts", 1))?;
    tried(
        17,
        bug(Some(place), "it is found")?,
        "it is found",
        None,
        None,
    )?;
    let is_there = |run: &Value| run["title"] == "it is found";
    let is_read = |all: &Vec<Value>| all.iter().any(is_there);
    let sheet = app.sheet(|sheet| sheet["runs"].as_array().is_some_and(is_read))?;
    let said = page(&app.ask("invariants")?, &sheet)?;
    for (title, word) in [
        ("it was given up", json!("Open")),
        ("it is found", json!("Open")),
        ("it came back", Value::Null),
    ] {
        assert_eq!(said["bugs"][title], word, "{title}");
    }
    Ok(())
}

fn turned(repo: &Repo, app: &App) -> Result<()> {
    let text = "function ways(a, b) {\n  if (a && b) return a ? 1 : 2\n  for (;;) {}\n}\n";
    fs::write(repo.root.join("ways.ts"), text)?;
    repo.git(&["add", "ways.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "ways"])?;
    let past = app.ask("file?path=ways.ts")?;
    let known = json!([{"name":"ways","line":1,"lines":4,"branches":5,"forks":[
        {"line":2,"kind":"if"}, {"line":2,"kind":"both"}, {"line":2,"kind":"choice"},
        {"line":3,"kind":"loop"},
    ]}]);
    assert_eq!(past["functions"], known);
    assert!(app.ask("file?path=../ways.ts").is_err());
    Ok(())
}

fn thought(repo: &Repo, app: &App) -> Result<()> {
    assert_eq!(app.ask("ideas")?, Value::Null, "ideas without a file");
    let file = repo.state_dir.join("ideas.json");
    let keep = |told: &Value| fs::write(&file, told.to_string());
    let idea = json!({"id":"a-1","idea":"Read less","from":"a","state":"next",
        "since":"2026-01-02","why":null});
    let told = json!({"updated_ms":7,"ideas":[idea]});
    keep(&told)?;
    assert_eq!(app.ask("ideas")?, told);
    for (field, wrong) in [("state", json!("soon")), ("idea", json!(""))] {
        let mut told = told.clone();
        told["ideas"][0][field] = wrong;
        keep(&told)?;
        assert!(app.ask("ideas").is_err(), "took a wrong {field}");
    }
    keep(&json!({"updated_ms":7,"ideas":vec![&idea; 501]}))?;
    assert!(app.ask("ideas").is_err(), "took too many ideas");
    fs::write(&file, "{\"updated_ms\":")?;
    assert!(app.ask("ideas").is_err(), "took half a file");
    fs::remove_file(file)?;
    Ok(())
}

fn moved(repo: &Repo, app: &App) -> Result<()> {
    assert_eq!(app.ask("moves")?, json!([]), "nobody works yet");
    let mut open = step("hunt", "started", "");
    open["duration_ms"] = Value::Null;
    keep(
        repo,
        &json!({"run":{"id":BUSY,"target":"sum.ts"},"stages":[open]}),
    )?;
    let call = |id: &str, command: &str| {
        let given = json!({ "command": command }).to_string();
        json!({"id":id,"name":"run","arguments":given})
    };
    let talk = json!({
        "messages": [
            {"Calls":{"calls":[call("a", "cat sum.ts")]}},
            {"Tool":{"id":"a","content":"exit 1\nno such file"}},
        ],
        "reply": {"calls":[call("b", "sed -n 1,9p sum.ts")]},
    });
    let sql = "INSERT INTO talk (run, who, step, record) VALUES (?1, 'hunter', 'hunt', ?2)";
    repo.write(sql, (BUSY, talk.to_string()))?;
    let own = Origin {
        project: repo.project(),
        run: BUSY,
        attempt: 1,
        step: "hunt".into(),
    };
    let begun = "{\"invariants\":[{\"words\":\"A total is";
    own.show(begun);
    assert_eq!(repo.writing(BUSY), begun);
    let is_on = |id: &Value| *id == json!(BUSY);
    app.sheet(|sheet| {
        let active = sheet["active"].as_array();
        active.is_some_and(|all| all.iter().any(is_on))
    })?;
    for _ in 0..PATIENCE {
        let said = app.ask("moves")?;
        if said == json!([]) {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        assert_eq!(said[0]["run"], BUSY);
        assert_eq!(said[0]["total"], 2);
        assert_eq!(said[0]["writes"], begun);
        own.show("");
        assert_eq!(repo.writing(BUSY), "", "a finished answer stays");
        let shown = app.ask(&format!("changes?run={BUSY}"))?;
        assert_eq!(shown["changes"], "", "nothing was changed");
        assert!(app.ask("changes?run=99999").is_err(), "shows any run");
        own.show(begun);
        repo.write("DELETE FROM stage WHERE run = ?1", [BUSY])?;
        assert!(repo.recover_workers()?.is_empty());
        assert_eq!(repo.writing(BUSY), "", "a killed service leaves it");
        let done = json!({"nr":0,"command":"cat sum.ts","code":1,"is_done":true});
        assert_eq!(said[0]["moves"][0], done);
        assert_eq!(said[0]["moves"][1]["is_done"], false, "it still runs");
        return Ok(());
    }
    bail!("the app never showed what the agent does")
}

fn unread(app: &App, before: &str) -> Result<()> {
    let sheet = app.sheet(|sheet| sheet["unread"] != json!([]))?;
    assert_eq!(sheet["unread"][0], "invariants");
    assert!(app.ask("invariants").is_err(), "an unread map looks empty");
    let none = json!({"behaviours":[],"invariants":[]});
    let said = page(&none, &sheet)?;
    assert_eq!(said["word"], "Cannot be read", "nothing seems to be wrong");
    assert_eq!(said["bugs"]["two sources"].as_str().unwrap_or(""), before);
    Ok(())
}

fn add(repo: &Repo, parent: Option<u64>, words: &str, body: Body) -> Result<u64> {
    assert_ne!(parent, Some(0));
    let id = repo.add_row(&Draft {
        parent,
        words: words.into(),
        body,
        added_by: SYMBIOTE.into(),
        run: None,
    })?;
    assert!(Some(id) > parent);
    Ok(id)
}

pub(super) fn end(repo: &Repo, id: u64, how: &str, run: u64) -> Result<()> {
    assert!(!how.is_empty());
    repo.store().change(|db| {
        let row = take(db, id, run, 0)?;
        match how {
            "taken" => Ok(()),
            "waiting" => put_back(db, &row, 0),
            _ => done(db, &row, serde_json::from_value(json!(how))?),
        }
    })
}

fn grown(repo: &Repo) -> Result<()> {
    let spec = Document {
        path: "formal/TouchWake.tla".into(),
        oid: "a".repeat(40),
        part: 0,
    };
    let spec = add(repo, None, "formal/TouchWake.tla", Body::Project(spec))?;
    let promise = |words: &str| {
        let (source, quote) = ("README.md".into(), words.into());
        add(repo, None, words, Body::promise(source, quote))
    };
    let held = promise("It adds up")?;
    let gone = promise("It is gone")?;
    promise("It says so")?;
    let [left, dropped @ ..] = &DROPPED;
    lay(repo, Some(gone), left)?;
    let report = add(repo, None, REPORT.0, Body::Bug(Bug::default()))?;
    below(repo, report, &REPORT)?;
    for case in dropped {
        let rule = lay(repo, None, case)?;
        end(repo, rule, "stale", 3)?;
    }
    for (nr, case) in CASES.iter().enumerate() {
        lay(repo, [Some(spec), Some(held), None][nr % 3], case)?;
    }
    let wide = r#"UPDATE line SET body = json_set(body, '$.spans', json('[
        {"source":"a.md","words":"It adds."},{"source":"b.md","words":"It shows."}]'))
        WHERE words = 'no file is known'"#;
    assert_eq!(repo.write(wide, [])?, 1);
    let named = r#"UPDATE line SET body = json_set(body, '$.formula', json('
        {"file":"formal/Sum.tla","name":"AddsUp","definition":"AddsUp == TRUE"}'))
        WHERE kind = 'invariant' AND words IN (?1, ?2, 'nothing is found')"#;
    assert_eq!(repo.write(named, [DROPPED[4].0, DROPPED[6].0])?, 3);
    let wrong = "UPDATE line SET body = json_set(body, '$.wrong', 'no')
        WHERE words IN (?1, ?2)";
    assert_eq!(repo.write(wrong, [DROPPED[5].0, CASES[31].0])?, 2);
    let open = "UPDATE line SET state = 'done', outcome = 'disputed'
        WHERE kind = 'invariant' AND words IN (?1, ?2)";
    assert_eq!(repo.write(open, [CASES[0].0, CASES[31].0])?, 2);
    add(repo, Some(gone), "it went with its promise", invariant())?;
    end(repo, gone, "stale", 3)?;
    Ok(())
}

fn lay(repo: &Repo, parent: Option<u64>, case: &Case) -> Result<u64> {
    let rule = add(repo, parent, case.0, invariant())?;
    below(repo, rule, case)
}

fn below(repo: &Repo, rule: u64, (words, _, looks, bugs): &Case) -> Result<u64> {
    assert!(!words.is_empty());
    let mut first = None;
    for (nr, look) in looks.iter().enumerate() {
        let (path, look) = look.split_once(' ').unwrap_or(("sum.ts", look));
        let version = if path == "old.ts" { 0 } else { nr };
        let files = add(repo, Some(rule), words, files(path, version))?;
        first.get_or_insert(files);
        let (how, read) = match look {
            "empty" => ("no_finding", r#"{"files":[]}"#),
            "old" => ("no_finding", "{}"),
            "part" => ("no_finding", r#"{"read":0}"#),
            "no_finding" => (look, r#"{"read":1}"#),
            _ => (look, "{}"),
        };
        end(repo, files, how, 3)?;
        let body = "UPDATE line SET body = json_patch(body, ?2) WHERE id = ?1";
        assert_eq!(repo.write(body, (files, read))?, 1);
    }
    for (how, run) in *bugs {
        let words = format!("{words}, {how}");
        let above = first.filter(|_| !OTHERS.contains(run));
        let mut find = Bug::default();
        if above.is_none() {
            keep(
                repo,
                &json!({"run":{"id":run,"row":first,"target":"sum.ts"}}),
            )?;
            find.hunt = Some(*run);
        }
        let bug = add(repo, above, &words, Body::Bug(find))?;
        end(repo, bug, how, *run)?;
    }
    Ok(rule)
}

fn invariant() -> Body {
    Body::rule(None, Severity::High, vec![])
}

fn files(path: &str, version: usize) -> Body {
    assert!(!path.is_empty());
    let (path, why) = (path.into(), "it adds them up".into());
    let oid = version.to_string();
    Body::Files(Files {
        how: "it adds the parts up".into(),
        files: vec![Place { path, oid, why }],
        read: None,
    })
}

fn cut(repo: &Repo) -> Result<()> {
    let found = repo.invariants(2)?;
    let words = |list: &Value| -> Vec<String> {
        let list = list.as_array().into_iter().flatten();
        list.filter_map(|each| Some(each["words"].as_str()?.to_owned()))
            .collect()
    };
    assert_eq!(found["invariants_total"], CASES.len() + DROPPED.len() + 1);
    assert_eq!(words(&found["invariants"]), [CASES[4].0, CASES[3].0]);
    let broken = &found["invariants"][1];
    assert_eq!(broken["bugs_total"], 3);
    let bugs = [", waiting", ", declined"].map(|end| format!("{}{end}", CASES[3].0));
    assert_eq!(words(&broken["bugs"]), bugs, "an open bug is not first");
    assert_eq!(
        (&found["behaviours_total"], &broken["looks_total"]),
        (&json!(4), &json!(2))
    );
    let looks = broken["looks"].as_array().context("no looks")?;
    assert_eq!(
        looks[0]["outcome"], "written",
        "the newest look is not first"
    );
    Ok(())
}

fn first(repo: &Repo, app: &App) -> Result<Value> {
    let bug = "SELECT json_quote(id) FROM line WHERE kind = 'bug' AND run = ?1
        AND outcome = 'disputed'";
    let bug = repo.read::<u64>(bug, [DISPUTE])?.pop().context("no bug")?;
    let steps = [
        step("prove", "reproduced", ""),
        step("judge", "sources_disagree", BOTH),
    ];
    let disputed = json!({"run":{"id":DISPUTE,"target":"sum.ts","bug":bug},
        "title":"two sources","outcome":"disputed","stages":steps});
    keep(repo, &disputed)?;
    let is_there = |run: &Value| run["title"] == "two sources";
    let is_read = |all: &Vec<Value>| all.iter().any(is_there);
    let sheet = app.sheet(|sheet| sheet["runs"].as_array().is_some_and(is_read))?;
    assert_eq!(sheet["disputes"].as_array().map(Vec::len), Some(2));
    assert_eq!(sheet["unread"], json!([]));
    let ends = sheet["runs"].as_array().context("no runs")?;
    let ended = ends.iter().find(|run| is_there(run));
    assert_eq!(ended.context("no run")?["end"]["said"], "Unclear rule");
    let said = page(&repo.invariants(100)?, &sheet)?;
    let words = json!({"it waits":"Open", "its fix is in":"Fixed",
        "its fix was wrong":"Fix had a gap", "two sources":"Two sources disagree",
        "nobody has its row":"Two sources disagree", "its test passes":"Fixed meanwhile",
        "another test passes":"Fix outdated"});
    assert_eq!(said["bugs"], words);
    let open = "Two sources disagree";
    let points = json!([open, "Rule in doubt", open]);
    assert_eq!(
        (&said["points"], &said["word"]),
        (&points, &json!("Stopped"))
    );
    Ok(said)
}

fn shown(said: &Value) -> Result<()> {
    for (words, state, looks, _) in CASES.iter().chain(&DROPPED).chain([&REPORT]) {
        assert_eq!(said["said"][words], *state, "{words}");
        let mut ended = looks
            .iter()
            .rev()
            .filter_map(|look| look.split(' ').next_back());
        let read = match ended.find(|look| *look != "waiting") {
            Some("part") => "0 of 1 file read",
            Some("no_finding") => "1 of 1 file read",
            Some("old") => "1 file, not known if read to the end",
            Some("empty") => "0 files, not known if read to the end",
            _ => "",
        };
        let bugs = i32::from(state.starts_with("Broken"));
        assert_eq!(said["files"][words], json!([read, bugs]), "{words}");
    }
    let known = said["said"].as_object().map(|all| all.len());
    assert_eq!(known, Some(CASES.len() + DROPPED.len() + 1));
    for (words, sources) in [
        (
            CASES[0].0,
            json!([["formal/TouchWake.tla", "Read from here"]]),
        ),
        (CASES[1].0, json!([["README.md", "“It adds up”"]])),
        (CASES[2].0, json!([])),
        (REPORT.0, json!([])),
        (
            "no file is known",
            json!([["a.md", "“It adds.”"], ["b.md", "“It shows.”"]]),
        ),
    ] {
        assert_eq!(said["sources"][words], sources, "{words}");
    }
    let [wrong, old, next] = [DROPPED[4].0, DROPPED[6].0, "nothing is found"];
    assert_eq!(said["misread"], json!([MISREAD, BOTH, MISREAD, MISREAD]));
    for (rule, twins) in [
        (wrong, json!([old, next])),
        (next, json!([wrong, old])),
        (CASES[1].0, json!([])),
    ] {
        assert_eq!(said["twins"][rule], twins, "{rule}");
    }
    let others = [CASES[29].0, CASES[30].0].map(|rule| (rule, [format!("{rule}, waiting")]));
    let others: BTreeMap<_, _> = others.into_iter().collect();
    assert_eq!(said["others"], json!(others));
    assert_eq!(said["reports"], json!([REPORT.0]));
    assert_eq!(said["closed"], DROPPED.len() - 2, "closed rules that count");
    let first = "The text allows one more.";
    let reasons = BTreeMap::from([(CASES[0].0, first), (CASES[31].0, "no")]);
    assert_eq!(said["undecided"], json!(reasons));
    let headings = json!(["It is gone", "It adds up", "Touch wake", "It says so"]);
    assert_eq!(said["headings"], headings);
    assert_eq!(said["is_newest"], true, "a late answer won");
    Ok(())
}

fn bounded(repo: &Repo) -> Result<()> {
    let words = "there are many files";
    let rule = add(repo, None, words, invariant())?;
    for nr in 0..20 {
        let row = add(repo, Some(rule), words, files(&format!("{nr}.ts"), nr))?;
        match nr {
            0..5 => end(repo, row, "no_finding", 3)?,
            19 => end(repo, row, "taken", 3)?,
            _ => {}
        }
    }
    let found = repo.invariants(100)?;
    let found = found["invariants"].as_array().context("no list")?;
    let found = found.iter().find(|each| each["id"] == rule);
    let found = found.context("not on the map")?;
    let counts = ["files_total", "files_begun", "looks_total"].map(|name| &found[name]);
    assert_eq!(counts, [20, 5, 6]);
    let paths = found["files"].as_array().context("no files")?;
    let paths: Vec<_> = paths.iter().map(|file| file["path"].clone()).collect();
    let next = [19].into_iter().chain(5..16);
    let next: Vec<_> = next.map(|nr| json!(format!("{nr}.ts"))).collect();
    assert_eq!(paths, next, "not what is read now and next");
    Ok(())
}

fn marked(repo: &Repo) -> Result<()> {
    let row = |state: &str| -> Result<Row> {
        let sql = "SELECT record FROM line WHERE kind = 'files' AND state = ?1
            AND parent NOT IN (SELECT id FROM line WHERE outcome = 'disputed') LIMIT 1";
        repo.read(sql, [state])?.pop().context("no such row")
    };
    let (taken, waiting) = (row("taken")?, row("waiting")?);
    let count = |mark: &[Value]| -> Vec<Value> {
        mark.iter()
            .map(|group| json!([group[0], group[1], group[2]]))
            .collect()
    };
    let before = repo.line_mark()?;
    assert_eq!(repo.line_mark()?, before);
    repo.store().change(|db| {
        put_back(db, &taken, 0)?;
        take(db, waiting.id, 2, 0)
    })?;
    let after = repo.line_mark()?;
    assert_eq!(count(&after), count(&before));
    assert_ne!(after, before, "two rows changed places unseen");
    let outdated = "UPDATE line SET outcome = 'stale' WHERE id = (
        SELECT min(id) FROM line WHERE kind = 'files' AND outcome = 'no_finding')";
    assert_eq!(repo.write(outdated, [])?, 1);
    assert_ne!(repo.line_mark()?, after, "a row went out of date unseen");
    Ok(())
}
