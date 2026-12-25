use super::*;
use symbiote_core::Severity;
use symbiote_engine::line::{
    Behaviour, Body, Bug, Document, Draft, Files, Invariant, Place, SYMBIOTE, put_back, take,
};

const WEB: [(&str, &str); 3] = [
    ("facts.ts", include_str!("../../../app/web/facts.ts")),
    (
        "invariants.ts",
        include_str!("../../../app/web/invariants.ts"),
    ),
    ("check.ts", include_str!("invariants.ts")),
];
const END: &str = "UPDATE line SET state = iif(?2 IN ('waiting', 'taken'), ?2, 'done'),
        outcome = iif(?2 IN ('waiting', 'taken'), NULL, ?2), run = ?3, tries = 1, takes = 1
    WHERE id = ?1";

type Case = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, u64)],
);

const CASES: [Case; 14] = [
    (
        "a bug is proved and a second look waits",
        "Broken, looking for more",
        &["written", "waiting"],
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
        &[("landed", 1)],
    ),
    (
        "a fix is merged and nothing more is found",
        "Bug fixed",
        &["written", "no_finding"],
        &[("landed", 1)],
    ),
    (
        "a suspicion was wrong and nothing more is found",
        "No break found",
        &["written", "no_finding"],
        &[("refuted", 2)],
    ),
    ("nothing is found", "No break found", &["no_finding"], &[]),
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
    ("the files are read", "Being checked", &["taken"], &[]),
    ("the files wait", "Not checked yet", &["waiting"], &[]),
    ("no file is known", "Not checked yet", &[], &[]),
    (
        "the list of files is empty",
        "Not checked yet",
        &["empty"],
        &[],
    ),
];

const DROPPED: [Case; 2] = [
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
];

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert_eq!(repo.invariants(1)?["invariants"], json!([]));
    assert!(repo.line_mark()?.is_empty());
    for run in 1..=3 {
        keep(&repo, &json!({"run":{"id":run}}))?;
    }
    grown(&repo)?;
    cut(&repo)?;
    shown(&repo)?;
    marked(&repo)?;
    repo.write("ALTER TABLE line RENAME TO lost", [])?;
    assert!(repo.invariants(1).is_err(), "an unread line looks empty");
    assert!(repo.line_mark().is_err());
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

fn grown(repo: &Repo) -> Result<()> {
    let spec = Document {
        path: "formal/TouchWake.tla".into(),
        oid: "a".repeat(40),
        part: 0,
    };
    let spec = add(repo, None, "formal/TouchWake.tla", Body::Project(spec))?;
    let promise = |words: &str| {
        let (source, quote) = ("README.md".into(), words.into());
        add(
            repo,
            None,
            words,
            Body::Behaviour(Behaviour { source, quote }),
        )
    };
    let held = promise("It adds up")?;
    let gone = promise("It is gone")?;
    promise("It says so")?;
    let [left, dropped] = &DROPPED;
    lay(repo, Some(gone), left)?;
    let rule = lay(repo, None, dropped)?;
    assert_eq!(repo.write(END, (rule, "stale", 3))?, 1);
    for (nr, case) in CASES.iter().enumerate() {
        lay(repo, [Some(spec), Some(held), None][nr % 3], case)?;
    }
    add(repo, Some(gone), "it went with its promise", invariant())?;
    repo.write(END, (gone, "stale", 3))?;
    let empty = "UPDATE line SET body = json_set(body, '$.files', json('[]'))
        WHERE words = 'the list of files is empty' AND kind = 'files'";
    assert_eq!(repo.write(empty, [])?, 1);
    let read = "UPDATE line SET body = json_set(body, '$.read', 1)
        WHERE words = 'nothing is found' AND kind = 'files'";
    assert_eq!(repo.write(read, [])?, 1);
    Ok(())
}

fn lay(repo: &Repo, parent: Option<u64>, (words, _, looks, bugs): &Case) -> Result<u64> {
    assert_ne!(parent, Some(0));
    let rule = add(repo, parent, words, invariant())?;
    let mut first = None;
    for look in *looks {
        let files = add(repo, Some(rule), words, files(look))?;
        first.get_or_insert(files);
        let end = if *look == "empty" { "no_finding" } else { look };
        assert_eq!(repo.write(END, (files, end, 3))?, 1);
    }
    for (end, run) in *bugs {
        let words = format!("{words}, {end}");
        let bug = add(repo, first, &words, Body::Bug(Bug::default()))?;
        assert_eq!(repo.write(END, (bug, end, run))?, 1);
    }
    Ok(rule)
}

fn invariant() -> Body {
    Body::Invariant(Invariant {
        formula: None,
        harm: Severity::High,
        spans: vec![],
    })
}

fn files(oid: &str) -> Body {
    assert!(!oid.is_empty());
    let (path, why) = ("sum.ts".into(), "it adds them up".into());
    let oid = oid.into();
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
    assert_eq!(found["invariants_total"], CASES.len() + DROPPED.len());
    assert_eq!(words(&found["invariants"]), [CASES[1].0, CASES[0].0]);
    let broken = &found["invariants"][1];
    assert_eq!(broken["bugs_total"], 3);
    let bugs = [", waiting", ", declined"].map(|end| format!("{}{end}", CASES[0].0));
    assert_eq!(words(&broken["bugs"]), bugs, "an open bug is not first");
    assert_eq!(
        (&found["behaviours_total"], &broken["looks_total"]),
        (&json!(4), &json!(2))
    );
    let looks = broken["looks"].as_array().context("no looks")?;
    assert_eq!(looks[0]["state"], "waiting", "the newest look is not first");
    Ok(())
}

fn shown(repo: &Repo) -> Result<()> {
    let dir = tempdir()?;
    for (name, text) in WEB {
        fs::write(dir.path().join(name), text)?;
    }
    let mut bun = Command::new("bun");
    bun.args(["--no-install", "check.ts"])
        .current_dir(dir.path());
    let line = serde_json::to_vec(&repo.invariants(100)?)?;
    let said = process::run(&mut bun, line, FIXTURE_BYTES_MAX, 20)?;
    let said: Value = serde_json::from_slice(&said)?;
    for (words, state, ..) in CASES.iter().chain(&DROPPED) {
        assert_eq!(said["said"][words], *state, "{words}");
        let read = ["", "1 of 1 file read"][usize::from(*words == "nothing is found")];
        let bugs = i32::from(state.starts_with("Broken"));
        assert_eq!(said["files"][words], json!([read, bugs]), "{words}");
    }
    let known = said["said"].as_object().map(|all| all.len());
    assert_eq!(known, Some(CASES.len() + DROPPED.len()));
    let headings = json!(["It is gone", "It adds up", "Touch wake", "It says so"]);
    assert_eq!(said["headings"], headings);
    assert_eq!(said["is_newest"], true, "a late answer won");
    Ok(())
}

fn marked(repo: &Repo) -> Result<()> {
    let row = |state: &str| -> Result<Row> {
        let sql = "SELECT record FROM line WHERE kind = 'files' AND state = ?1 LIMIT 1";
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
