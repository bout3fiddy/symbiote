use super::*;
use hardening::switch_on;
use intent::{GUIDE, SPEC, answers, commit, ends, listed, project, request};
use resume::{AnyStage, found};
use symbiote_core::Edit;
use symbiote_core::line::Rank;
use symbiote_engine::{Held, now_ms};
use symbiote_providers::boundless::encode;

const PROMISE: &str = "A number never gets past the limit";
const REPORT: &str = "I asked for 12 with a limit of 9 and got 12 back";
const HOW: &str = "It clamps every number";
const OUTPUT_BYTES_MAX: usize = 256 * 1024;
const NAME: &str = "a number stays below its limit";

pub(super) fn replay() -> Result<()> {
    parts(&[
        patches,
        || carried().context("a fix on a newer main"),
        refused,
        each_kind,
        each_patch,
        || searched(false),
        || searched(true).context("while a model hunts"),
        || joined(false),
        || joined(true).context("while a model hunts"),
        unused,
        not_its_own,
        cut_off,
        || read_by_hand(false),
        || read_by_hand(true).context("a fix by hand after an approved one"),
        kept_test,
    ])
}

fn each_kind() -> Result<()> {
    let kinds = [
        ("project", "read", "written"),
        ("behaviour", "derive", "written"),
        ("invariant", "find", "written"),
        ("files", "hunt", "no_finding"),
    ];
    let walk =
        |&(kind, step, end): &_| walked(kind, step, end).with_context(|| format!("add {kind}"));
    abreast(&kinds, walk).map(drop)
}

fn each_patch() -> Result<()> {
    let by_models = &["repair", "review"][..];
    let patches = [
        ("Math.min", false, &["review"][..], "ready"),
        ("Math.floor", false, by_models, "regression"),
        ("Math.min", true, by_models, "stale"),
    ];
    let hand_in = |&(after, is_moving, asked, end): &_| {
        by_hand(after, is_moving, asked, end)
            .with_context(|| format!("{after}, main moves: {is_moving}"))
    };
    abreast(&patches, hand_in).map(drop)
}

pub(super) fn symbiote(repo: &Repo, words: &[&str]) -> Result<Value> {
    let home = ".git/home";
    repo.git(&["init", "-q", home])?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(words)
        .arg(&repo.root)
        .arg("--json")
        .env("SYMBIOTE_HOME", repo.root.join(home));
    let said = process::run(&mut command, vec![], OUTPUT_BYTES_MAX, 30)?;
    assert!(!said.is_empty());
    Ok(serde_json::from_slice(&said)?)
}

fn cut_off() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let mut command = Command::new(std::env::current_exe()?);
    let command = command.arg("status").arg(&repo.root).arg("--json");
    let ended = command
        .env("SYMBIOTE_HOME", repo.root.join(".git/home"))
        .stdout(writer)
        .status()?;
    assert!(ended.success(), "a report nobody reads to its end: {ended}");
    Ok(())
}

fn number(row: &Value) -> Result<u64> {
    assert!(row["words"].is_string());
    row["id"].as_u64().context("a row without a number")
}

fn now(repo: &Repo, id: &Value) -> Result<Value> {
    let rows = symbiote(repo, &["rows"])?["rows"].take();
    let rows = rows.as_array().context("no rows")?.iter();
    let row = rows.clone().find(|row| row["id"] == *id);
    Ok(row.context("a row nobody can see")?.clone())
}

fn refused() -> Result<()> {
    let dir = tempdir()?;
    let repo = intent::documents(intent::sources(dir.path())?)?;
    assert_eq!(symbiote(&repo, &["rows"])?["rows"], json!([]));
    assert!(!repo.state_dir.exists(), "a look at the rows left a file");
    let promise = symbiote(&repo, &["add", "behaviour", PROMISE])?;
    let bug = symbiote(&repo, &["bug", REPORT])?;
    assert_eq!(symbiote(&repo, &["add", "bug", REPORT])?["id"], bug["id"]);
    let count = repo.rows(None, None)?.len();
    fs::write(repo.root.join("a.test.ts"), "test")?;
    let test = repo.root.join("a.test.ts");
    let (test, bug) = (test.to_str().context("path")?, bug["id"].to_string());
    let promise = promise["id"].to_string();
    for words in [
        &["project", "gone.md"][..],
        &["behaviour", " "],
        &["behaviour", PROMISE, "--file", "range.ts"],
        &["files", PROMISE],
        &["files", PROMISE, "--file", "range.ts", "--file", "gone.ts"],
        &["files", PROMISE, "--file", "range.ts", "--parent", &promise],
        &["bug", REPORT, "--file", "gone.ts"],
        &["bug", REPORT, "--test", test],
        &["bug", REPORT, "--patch", test],
        &["proof", REPORT, "--parent", &bug],
        &["proof", REPORT, "--parent", &bug, "--test", test],
        &["fix", REPORT, "--parent", &bug, "--patch", test],
        &["approval", REPORT, "--parent", &bug],
    ] {
        let taken = symbiote(&repo, &[&["add"], words].concat());
        assert!(taken.is_err(), "took {words:?}");
    }
    assert_eq!(repo.rows(None, None)?.len(), count, "kept a refused row");
    Ok(())
}

fn walked(kind: &str, step: &str, end: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let told = [PROMISE, GUIDE][usize::from(kind == "project")];
    let words: &[&str] = match kind {
        "files" => &[
            "add", kind, told, "--file", "range.ts", "--file", "other.ts",
        ],
        _ => &["add", kind, told],
    };
    let first = symbiote(&repo, words)?;
    assert_eq!(
        (&first["kind"], &first["state"]),
        (&json!(kind), &json!("waiting"))
    );
    assert_eq!(symbiote(&repo, words)?["id"], first["id"], "added twice");
    let (_, asked) = intent::round(&repo, answers)?;
    assert_eq!(asked[0].0, step, "worked on something else first");
    let asked = request(&asked[0])?;
    let is_told = asked.to_string().contains(PROMISE);
    assert_eq!(is_told, kind != "project", "{asked}");
    assert_ne!(asked["source"], "", "a source without a name");
    let row = now(&repo, &first["id"])?;
    assert_eq!((&row["state"], &row["runs"]), (&json!(end), &json!([1])));
    let below = row["below"].as_array().map(Vec::len);
    assert_eq!(below > Some(0), kind != "files", "{row}");
    let documents = symbiote(&repo, &["rows", "--all", "--kind", "project"])?;
    assert!(documents.to_string().contains(SPEC), "{documents}");
    let again = symbiote(&repo, words)?;
    assert_eq!(again["id"] == first["id"], kind != "files", "{again}");
    if kind == "files" {
        let rule = &listed(&repo, Kind::Invariant)?[0];
        assert_eq!(
            (&*rule.words, json!(rule.id)),
            (PROMISE, first["parent"].clone())
        );
        let rule = rule.id.to_string();
        let looks = ["add", kind, HOW, "--parent", &rule, "--file", "range.ts"];
        let looks = symbiote(&repo, &looks)?;
        assert_eq!(
            (&looks["words"], &looks["note"]),
            (&json!(PROMISE), &json!(HOW))
        );
    }
    Ok(())
}

struct Asked(Sample, Vec<&'static str>, String, bool);

impl Model for Asked {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?["messages"].to_string();
        let steps = [
            ("Fix the single proven bug at its root cause", "repair"),
            ("Repair each entry in evidence.bugs", "repair"),
            ("SKEPTICAL REFUTATION", "judge"),
            ("RAW PROPOSED", "review"),
        ];
        let step = steps.iter().find(|(mark, _)| request.contains(mark));
        let step = step.map_or("hunt", |(_, step)| *step);
        ensure!(step != "review" || self.3, "timed out");
        if !self.1.contains(&step) {
            self.1.push(step);
        }
        if step == "repair" {
            self.2 += &request;
        }
        AnyStage(self.0, "supported").complete(input)
    }
}

fn worked(repo: &Repo) -> Result<(Outcome, Asked)> {
    let case = sample(Runtime::Bun);
    let mut team = Team {
        sandbox: Disposable::new(case)?,
        model: Asked(case, vec![], String::new(), true),
    };
    let mut ctl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl
        .continue_round(&mut team, (0, Held::new()), |_, _, held| {
            pair::join(repo, held)
        })?
        .context("missing run")?;
    Ok((run.outcome, team.model))
}

fn saved(repo: &Repo, name: &str, text: &str) -> Result<String> {
    let path = repo.root.join(".git").join(name);
    fs::write(&path, text)?;
    Ok(path.to_str().context("path")?.to_owned())
}

fn patch(after: &str) -> String {
    let case = sample(Runtime::Bun);
    let (path, line) = (case.path, case.source.trim_end());
    let fixed = line.replace(case.before, after);
    assert_ne!(line, fixed);
    format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-{line}\n+{fixed}\n")
}

fn proven(repo: &Repo, bug: &str) -> Result<Value> {
    let case = sample(Runtime::Bun);
    let test = saved(repo, "limit.test.ts", case.probe)?;
    let file = ["--file", case.path];
    let proof = ["add", "proof", HOW, "--parent", bug, "--test", &test];
    let proof = symbiote(repo, &[&proof[..], &file].concat())?;
    assert_eq!(proof["id"].to_string(), bug, "{proof}");
    Ok(proof)
}

pub(super) fn approve(repo: &Repo, fix: &Value) -> Result<Value> {
    let fix = number(fix)?.to_string();
    let approval = ["add", "approval", "I have read it", "--parent", &fix];
    let row = symbiote(repo, &approval)?;
    assert_eq!(row["id"], symbiote(repo, &approval)?["id"], "added twice");
    assert_eq!(row["parent"].to_string(), fix);
    Ok(row)
}

fn by_hand(after: &str, is_moving: bool, asked: &[&str], end: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let bug = symbiote(&repo, &["bug", REPORT])?["id"].to_string();
    let path = saved(&repo, "fix.patch", &patch(after))?;
    let fix = [
        "add",
        "fix",
        "Take the other number",
        "--parent",
        &bug,
        "--patch",
        &path,
    ];
    assert!(symbiote(&repo, &fix).is_err(), "a fix without a test");
    proven(&repo, &bug)?;
    proven(&repo, &bug).context("added twice")?;
    let row = symbiote(&repo, &fix)?;
    assert_eq!(symbiote(&repo, &fix)?["id"], row["id"], "added twice");
    assert_eq!(
        (&row["state"], &row["runs"]),
        (&json!("waiting"), &json!([]))
    );
    assert!(approve(&repo, &row).is_err(), "approved a fix of its own");
    let told = Told {
        kind: Kind::Approval,
        words: HOW.into(),
        parent: Some(number(&row)?),
        files: vec![],
        test: None,
        patch: None,
        overrules: vec![],
    };
    let refusal = repo.tell(&told).unwrap_err().to_string();
    assert!(refusal.contains("models review it"), "{refusal}");
    assert!(repo.unfinished()?.is_empty(), "a patch is no round");
    let source = sample(Runtime::Bun).source;
    if is_moving {
        commit(&repo, "range.ts", Some(&source.replace("=> ", "=>  ")))?;
    }
    let (outcome, model) = worked(&repo)?;
    assert_eq!(outcome, Outcome::Ready);
    let models: Vec<_> = model.1.iter().filter(|step| asked.contains(step)).collect();
    assert_eq!(models.len(), asked.len(), "{:?}", model.1);
    for step in ["repair", "review"] {
        let is_asked = model.1.contains(&step);
        assert_eq!(is_asked, asked.contains(&step), "{step}: {:?}", model.1);
    }
    let why = ["Math.floor", "before substring"][usize::from(is_moving)];
    assert!(model.2.is_empty() || model.2.contains(why), "{}", model.2);
    let row = now(&repo, &row["id"])?;
    assert_eq!((&row["state"], &row["runs"]), (&json!(end), &json!([1])));
    assert_eq!(now(&repo, &row["parent"])?["state"], "ready");
    assert!(
        repo.next(now_ms()?)?.is_some(),
        "its evidence does not hold"
    );
    let stages = repo.inspect(1, false)?["stages"].take();
    let stages = stages.as_array().context("no stages")?;
    let own = stages.iter().find(|stage| stage["action"] == "repair");
    let own = &own.context("no fix")?["meter"];
    assert_eq!(
        (&own["model"], &own["calls"]),
        (&json!("agent"), &Value::Null)
    );
    Ok(())
}

fn elsewhere(step: &str, tries: usize, request: &Value) -> Value {
    assert!(!step.is_empty());
    match step {
        "find" => json!({"how":HOW,"files":[{"path":"other.ts","why":"It shows it."}]}),
        _ => answers(step, tries, request),
    }
}

fn joined(is_hunted: bool) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = intent::start(dir.path())?;
    let test = saved(&repo, "limit.test.ts", case.probe)?;
    let tested = |words| symbiote(&repo, &["bug", words, "--file", case.path, "--test", &test]);
    let first = symbiote(&repo, &["bug", REPORT])?;
    if is_hunted {
        assert_eq!(intent::tried(&repo, elsewhere)?.0?, Outcome::Written);
    }
    let busy = || {
        tested(PROMISE)?;
        assert!(tested(REPORT).is_err(), "ended a report in other hands");
        Ok(())
    };
    let (outcome, _) = intent::tried_during(&repo, elsewhere, &busy)?;
    outcome?;
    let kept = tested(REPORT)?;
    assert_eq!(kept["words"], format!("{PROMISE}\n{REPORT}"));
    let gone = now(&repo, &first["id"])?;
    assert_eq!(
        (&gone["state"], &gone["same_as"]),
        (&json!("duplicate"), &kept["id"])
    );
    assert_eq!(gone["below"][0]["state"], "stale", "still looked for");
    assert_eq!(worked(&repo)?.0, Outcome::Ready);
    assert_eq!(now(&repo, &kept["id"])?["state"], "ready");
    Ok(())
}

fn searched(is_hunted: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = intent::start(dir.path())?;
    let bug = symbiote(&repo, &["bug", REPORT])?["id"].to_string();
    let early = || {
        assert!(
            proven(&repo, &bug).is_err(),
            "took a row out of other hands"
        );
        Ok(())
    };
    let (outcome, _) = intent::tried_during(&repo, elsewhere, &early)?;
    assert_eq!(outcome?, Outcome::Written);
    let own = || {
        proven(&repo, &bug)?;
        assert_eq!(worked(&repo)?.0, Outcome::Ready);
        Ok(())
    };
    if is_hunted {
        let (outcome, _) = intent::tried_during(&repo, elsewhere, &own)?;
        assert_eq!(outcome?, Outcome::NoFinding);
    } else {
        own()?;
    }
    let end = [Outcome::Stale, Outcome::NoFinding][usize::from(is_hunted)];
    assert_eq!(ends(&repo, Kind::Files)?[0], Some(end));
    let row = now(&repo, &serde_json::from_str(&bug)?)?;
    assert_eq!(
        row["state"], "ready",
        "the search closed a proven bug: {row}"
    );
    Ok(())
}

fn unused() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = intent::start(dir.path())?;
    let path = "other.ts";
    repo.add_row(&found(Sample { path, ..case }, None)?.draft())?;
    let bug = repo.add_row(&found(case, None)?.draft())?.to_string();
    let add = |after: &str| -> Result<Value> {
        let path = saved(&repo, "fix.patch", &patch(after))?;
        symbiote(
            &repo,
            &["add", "fix", HOW, "--parent", &bug, "--patch", &path],
        )
    };
    let early = add("0 + Math.min")?;
    add("Math.min")?;
    let first = repo.offered(now_ms()?)?.swap_remove(0);
    assert_eq!(
        (first.id.to_string(), first.rank),
        (bug.clone(), Rank::Report)
    );
    assert_eq!(worked(&repo)?.0, Outcome::Ready);
    let next = repo.next(now_ms()?)?.context("nothing waits")?;
    assert_eq!(next["id"], 1);
    assert_eq!(now(&repo, &early["id"])?["state"], "waiting");
    repo.done(1, Some(1), None, Some("not wanted"))?;
    assert_eq!(
        now(&repo, &early["id"])?["state"],
        "stale",
        "waits for ever"
    );
    assert!(add("Math.min").is_err(), "a fix for a bug that has ended");
    Ok(())
}

fn not_its_own() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let after = "Math.max.bind(null, 50)";
    let mut team = Team {
        sandbox: Disposable::new(case)?,
        model: Asked(Sample { after, ..case }, vec![], String::new(), true),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let bug = symbiote(&repo, &["bug", REPORT])?["id"].to_string();
    proven(&repo, &bug)?;
    let mut held = Held::new();
    use Action::{Judge, Prove, Repair, Verify};
    let steps = [Prove, Judge, Repair, Verify, Verify, Repair, Verify, Repair];
    for (nr, action) in (1..).zip(steps) {
        pair::join(&repo, &held)?;
        let task = ctl.pick(&mut held, team.models())?.context("no work")?;
        let run = task.run;
        assert_eq!(repo.working()?[0].action, action);
        assert_eq!(run == 2, nr == 5);
        let ControlFlow::Continue(round) = ctl.work(task, &mut team)? else {
            bail!("ended at step {nr}")
        };
        held.insert(run, Some(round));
        if nr == 4 {
            let path = saved(&repo, "fix.patch", &patch("Math.floor"))?;
            symbiote(
                &repo,
                &["add", "fix", HOW, "--parent", &bug, "--patch", &path],
            )?;
        }
        if nr == 7 {
            team.model = Asked(case, vec![], String::new(), true);
        }
    }
    assert_eq!(team.model.1, ["repair"]);
    let told = team.model.2;
    assert!(told.contains("Math.floor"), "lost the refused fix: {told}");
    assert!(!told.contains("\"assistant\""), "told as its own: {told}");
    Ok(())
}

fn read_by_hand(is_wrong: bool) -> Result<()> {
    let mut case = sample(Runtime::Bun);
    if is_wrong {
        case.after = "Math.floor";
    }
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut team = Team {
        sandbox: Disposable::new(case)?,
        model: Asked(case, vec![], String::new(), false),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    pair::waiting(&repo, case)?;
    let bug = symbiote(&repo, &["bug", REPORT])?["id"].to_string();
    proven(&repo, &bug)?;
    while listed(&repo, Kind::Fix)?.is_empty() {
        let task = ctl.pick(&mut Held::new(), team.models())?;
        let done = ctl.work(task.context("no work")?, &mut team)?;
        assert!(done.is_continue(), "ended without a fix");
    }
    let fix = json!(listed(&repo, Kind::Fix)?[0]);
    let approval = approve(&repo, &fix)?;
    if is_wrong {
        let path = saved(&repo, "fix.patch", &patch("Math.min"))?;
        let own = ["add", "fix", HOW, "--parent", &bug, "--patch", &path];
        symbiote(&repo, &own)?;
    }
    let (outcome, model) = worked(&repo)?;
    assert_eq!(outcome, Outcome::Ready);
    let (asked, ends) = match is_wrong {
        true => (&["review"][..], ["stale", "regression"]),
        false => (&[][..], ["written", "ready"]),
    };
    assert_eq!(model.1, asked, "the wrong fix was approved");
    let states = [&approval, &fix].map(|row| now(&repo, &row["id"]));
    for (row, end) in states.into_iter().zip(ends) {
        assert_eq!(row?["state"], end);
    }
    Ok(())
}

fn kept_test() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    switch_on(&repo)?;
    let bug = symbiote(&repo, &["bug", REPORT])?["id"].to_string();
    proven(&repo, &bug)?;
    let test = format!(
        "+import {{ test, expect }} from 'bun:test'\n+import {{ clampToMaximum }} from './range'\n\
            +test('{NAME}', () => expect(clampToMaximum(20, 10)).toBe(10))\n"
    );
    let test = format!("--- /dev/null\n+++ b/range.test.ts\n@@ -0,0 +1,3 @@\n{test}");
    let path = saved(&repo, "fix.patch", &(patch("Math.min") + &test))?;
    let fix = ["add", "fix", HOW, "--parent", &bug, "--patch", &path];
    assert!(symbiote(&repo, &fix).is_err(), "a fix without its own test");
    symbiote(&repo, &[&fix[..], &["--test", NAME]].concat())?;
    assert_eq!(worked(&repo)?.0, Outcome::Ready);
    let changed = &repo.inspect(1, false)?["changed"];
    assert_eq!(*changed, json!(["range.ts", "range.test.ts"]));
    Ok(())
}

fn patches() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let source = format!("// a\n// b\n// a\n{}", case.source);
    commit(&repo, case.path, Some(&source))?;
    let found = repo.discover(None)?;
    let plan = repo.plan_for_target(found, Runtime::Bun, case.path, None, None)?;
    let snapshot = repo.snapshot(&plan)?;
    let path = repo.root.join(case.path);
    for (before, after) in [
        ("// a\n// b", "// a\n// c\n// b"),
        ("// b\n// a", "// b\n// c"),
        ("// b\n", ""),
        (case.source.trim_end(), "export const none = 1"),
    ] {
        let fixed = source.replacen(before, after, 1);
        assert_ne!(fixed, source);
        fs::write(&path, &fixed)?;
        let patch = repo.bytes(&["diff"], vec![], OUTPUT_BYTES_MAX)?;
        let edits = snapshot.edits(&plan, &String::from_utf8(patch)?)?;
        let (invariant, test) = (None, None);
        let edit = Edit {
            invariant,
            test,
            edits,
            parts: vec![],
        };
        let files = snapshot.try_patched(&plan, &edit);
        let files = files.map_err(anyhow::Error::msg)?;
        assert_eq!(files[0].contents, fixed, "{edit:?}");
    }
    let line = patch("Math.min");
    let outside = line.replace("range.ts", "../range.ts");
    let twice = [("one", "b"), ("two", "one")].map(|(own, next)| {
        let hunk = format!("@@ -1,2 +1,3 @@\n // a\n+// {own}\n // {next}\n");
        format!("--- a/{0}\n+++ b/{0}\n{hunk}", case.path)
    });
    assert_eq!(snapshot.edits(&plan, &twice[0])?.len(), 1);
    let twice = twice.concat();
    for wrong in [
        "",
        "no patch",
        &line[..line.len() / 2],
        &line,
        &outside,
        &twice,
    ] {
        assert!(snapshot.edits(&plan, wrong).is_err(), "took {wrong}");
    }
    for (make, told) in [
        ("chmod +x range.ts", "old mode 100644"),
        ("ln -s range.ts link.ts", "new file mode 120000"),
        ("echo >run.sh; chmod +x run.sh", "new file mode 100755"),
        ("printf 'a\\0b' >wide.bin", "GIT binary patch"),
    ] {
        repo.git(&["reset", "-q", "--hard"])?;
        let mut shell = Command::new("bash");
        let shell = shell.args(["-c", make]).current_dir(&repo.root);
        process::run(shell, vec![], OUTPUT_BYTES_MAX, 30)?;
        repo.git(&["add", "-A"])?;
        let patch = repo.bytes(&["diff", "--cached", "--binary"], vec![], OUTPUT_BYTES_MAX)?;
        let why = snapshot.edits(&plan, &String::from_utf8(patch)?);
        let why = why.err().context("took what is no text")?.to_string();
        assert!(why.contains(told), "{make}: {why}");
    }
    Ok(())
}

fn carried() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true,"max_files":3}"#)?;
    repo.policy(Some(&policy))?;
    let lines: String = (0..64).map(|nr| format!("// line {nr}\n")).collect();
    let code = format!("{}{lines}", case.source);
    let tests = |own: &str| {
        let head = "import { test, expect, describe } from 'bun:test'\n";
        let old = "  test('old', () => expect(1).toBe(1))\n";
        format!("{head}describe('range', () => {{\n{old}{own}}})\n")
    };
    let [ours, theirs] =
        ["ours", "theirs"].map(|name| format!("  test('{name}', () => expect(2).toBe(2))\n"));
    let list = |own: &str| format!("export const known = [\n  'old',\n{own}]\n");
    let paths = [case.path, "range.test.ts", "known.test.ts"];
    let write = |texts: [&str; 3]| {
        let mut all = paths.iter().zip(texts);
        all.try_for_each(|(path, text)| fs::write(repo.root.join(path), text))
    };
    for (path, text) in paths.iter().zip([&code, &tests(""), &list("")]) {
        commit(&repo, path, Some(text))?;
    }
    let plan = || repo.plan_for_target(repo.discover(None)?, Runtime::Bun, case.path, None, None);
    let old = plan()?;
    let fix = |code: &str| {
        let code = code.replace(case.before, case.after);
        code.replace("// line 40\n", "// our line\n")
    };
    write([&fix(&code), &tests(&ours), &list("  'ours',\n")])?;
    let patch = repo.bytes(&["diff"], vec![], OUTPUT_BYTES_MAX)?;
    let there = repo.snapshot(&old)?;
    let edits = there.edits(&old, &String::from_utf8(patch)?)?;
    assert_eq!(edits.len(), 4, "one edit a change: {edits:?}");
    let is_short = |edit: &symbiote_core::FileEdit| edit.before.lines().count() < 4;
    assert!(
        edits.iter().all(is_short),
        "kept what nobody changed: {edits:?}"
    );
    let edit = Edit {
        invariant: None,
        test: None,
        edits,
        parts: vec![],
    };
    let moved = code.replace("// line 20\n", "// their line\n");
    for (moved, is_fit) in [
        (moved, true),
        (code.replace("// line 40", "// both"), false),
    ] {
        write([&moved, &tests(&theirs), &list("  'theirs',\n")])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "theirs"])?;
        let new = plan()?;
        let files = repo.snapshot(&new)?.try_patched(&new, &edit);
        let why = files.as_ref().err();
        assert_eq!(why.is_none(), is_fit, "{why:?}");
        let Ok(files) = files else { continue };
        let both = [
            fix(&moved),
            tests(&(theirs.clone() + &ours)),
            list("  'theirs',\n  'ours',\n"),
        ];
        let files: Vec<_> = files.into_iter().map(|file| file.contents).collect();
        assert!(both.iter().all(|text| files.contains(text)), "{files:?}");
    }
    Ok(())
}
