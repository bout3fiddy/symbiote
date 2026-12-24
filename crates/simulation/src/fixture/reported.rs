use super::*;
use resume::{AnyStage, queue};
use symbiote_core::Severity::{self, High, Low};
use symbiote_core::bug::{Kind, LINE_MAX, Waiting, line_up};
use symbiote_providers::boundless::{decode, encode};

const WORDS: &str = "I asked for 12 with a limit of 9 and got 12 back, it should be 9";
const NOTE: &str = "clampToMaximum keeps the larger number";
const CROWD: usize = 10_050;
const REPORTERS: usize = 16;
const DECLINED: usize = 100;

pub(super) fn replay() -> Result<()> {
    in_order();
    unread()?;
    named()?;
    for is_moving in [false, true] {
        searched(is_moving).with_context(|| format!("main moves: {is_moving}"))?;
    }
    missed()?;
    tested()?;
    red_main()?;
    crowded()?;
    passed_over()?;
    outside_rows()
}

fn start(root: &Path, case: Sample) -> Result<Repo> {
    let repo = init(root, case)?;
    fs::write(
        root.join("other.ts"),
        "export const same = (n: number) => n\n",
    )?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let mut state = repo.state()?;
    state.revision = format!("{}:Bun", repo.base()?.head);
    state.changes_break = vec!["other.ts".into()];
    fs::create_dir_all(&repo.state_dir)?;
    repo.save(&state)?;
    Ok(repo)
}

fn round(repo: &Repo, model: Reporter<'_>) -> Result<(Outcome, Vec<Action>, Vec<String>)> {
    let mut actions = vec![];
    let mut team = Team {
        sandbox: Disposable::new(model.case)?,
        model,
    };
    let run = Controller {
        repo,
        options: options(),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action);
            }
        },
    }
    .round(&mut team)?
    .context("missing run")?;
    Ok((run.outcome, actions, team.model.hunters))
}

fn in_order() {
    let bug = |id: u64, kind: Kind, tries: u64, severity: Option<Severity>| Waiting {
        id,
        kind,
        tries,
        severity,
    };
    let line = line_up(vec![
        bug(1, Kind::Find, 1, Some(High)),
        bug(2, Kind::Find, 0, None),
        bug(3, Kind::Find, 0, Some(Low)),
        bug(5, Kind::Find, 0, Some(High)),
        bug(4, Kind::Find, 0, Some(High)),
        bug(6, Kind::Redo, 3, None),
        bug(7, Kind::Report, 1, None),
        bug(8, Kind::Report, 0, None),
    ]);
    let ids: Vec<_> = line.iter().map(|bug| bug.id).collect();
    assert_eq!(ids, [8, 7, 6, 4, 5, 3, 2, 1]);
}

fn unread() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert!(repo.bugs(None)?.is_empty());
    assert!(!repo.state_dir.exists(), "a look at the list left a file");
    Ok(())
}

fn named() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    for (words, file) in [(" \n", None), (WORDS, Some("package.json"))] {
        assert!(
            repo.report_bug(words, file, None).is_err(),
            "took {words} {file:?}"
        );
    }
    let long = "é".repeat(2001);
    assert!(repo.report_bug(&long, None, None).is_err());
    assert!(repo.bugs(None)?.is_empty(), "kept a refused report");
    queue(&repo, case)?;
    let told = repo.report_bug(WORDS, Some(case.path), None)?;
    let again = repo.report_bug(WORDS, Some(case.path), None)?;
    assert_eq!(told, again, "added twice");
    assert_eq!(told["state"], "waiting");
    let (end, actions, hunters) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Hunt));
    assert_eq!(hunters.len(), 1);
    let run = repo.inspect(1, false)?;
    assert_eq!(
        (&run["run"]["bug"], &run["run"]["target"]),
        (&told["id"], &json!(case.path))
    );
    assert_eq!(open_bugs(&repo, false)?.len(), 2, "worked off a lead first");
    assert_eq!(
        repo.state()?.changes_break,
        ["other.ts"],
        "ticked off a file it never hunted"
    );
    let bugs = repo.bugs(None)?;
    let [bug] = &bugs[..] else {
        bail!("{} rows", bugs.len());
    };
    assert_eq!(
        (&bug["state"], &bug["runs"]),
        (&json!("ready"), &json!([1]))
    );
    assert_eq!(bug["title"], "upper bound");
    let same = repo.report_bug(WORDS, Some(case.path), None)?;
    assert_eq!(
        same["id"], told["id"],
        "a bug with a fix ready is still open"
    );
    repo.git(&["merge", "-q", "--squash", &branch_of(bug)?])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fix"])?;
    repo.done(1, None, Some(&repo.base()?.head), None)?;
    assert_eq!(repo.bugs(None)?[0]["state"], "landed");
    let again = repo.report_bug(WORDS, Some(case.path), None)?;
    assert_ne!(
        again["id"], told["id"],
        "a closed report swallowed a new one"
    );
    Ok(())
}

fn branch_of(bug: &Value) -> Result<String> {
    let branch = bug["fix"]["branch"].as_str();
    Ok(branch.context("missing fix")?.to_owned())
}

fn searched(is_moving: bool) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    repo.report_bug(WORDS, None, None)?;
    let mut model = Reporter::new(&repo, case);
    model.is_moving = is_moving;
    let (end, actions, hunters) = round(&repo, model)?;
    assert_eq!(
        actions[..3],
        [Action::Discover, Action::Hunt, Action::Prove]
    );
    assert_eq!(end, Outcome::Ready);
    assert_eq!(hunters[0], hunters[1], "changed the model on the way");
    let run = repo.inspect(1, false)?;
    assert_eq!(run["run"]["target"], case.path, "stayed in the wrong file");
    assert_eq!(run["stages"][0]["result"], "located");
    assert_eq!(repo.state()?.changes_break, ["other.ts"]);
    assert_eq!(repo.bugs(None)?[0]["state"], "ready");
    let mut free = Reporter::new(&repo, case);
    (free.words, free.finds) = (None, false);
    let (_, actions, _) = round(&repo, free)?;
    assert_eq!(actions, [Action::Hunt], "took a bug whose fix is ready");
    Ok(())
}

fn missed() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    repo.report_bug(WORDS, None, None)?;
    let mut cut = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = cut.round(&mut Cut)?.context("missing run")?;
    assert_eq!(run.outcome, Outcome::Interrupted);
    assert_eq!(repo.bugs(None)?[0]["state"], "working", "lost a report");
    repo.write("UPDATE next SET after_ms = 0", [])?;
    let mut asked = std::collections::BTreeSet::new();
    for (place, state) in [
        (Some(case.path), "waiting"),
        (None, "waiting"),
        (Some(case.path), "no_finding"),
    ] {
        let mut model = Reporter::new(&repo, case);
        (model.place, model.finds) = (place, false);
        let (end, _, hunters) = round(&repo, model)?;
        assert_eq!(end, Outcome::NoFinding);
        assert_eq!(hunters.len(), 1 + usize::from(place.is_some()));
        assert!(asked.insert(hunters[0].clone()), "asked {hunters:?} again");
        let bug = &repo.bugs(None)?[0];
        assert_eq!(
            (&bug["state"], &bug["answer"]),
            (&json!(state), &json!(NOTE))
        );
    }
    let base = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(base, Runtime::Bun, case.path, None, None)?;
    assert!(plan.advice.covered_notes.is_empty(), "misled later hunts");
    let mut free = Reporter::new(&repo, case);
    (free.words, free.finds) = (None, false);
    let (_, actions, _) = round(&repo, free)?;
    assert_eq!(actions, [Action::Hunt], "never let go of a report");
    Ok(())
}

fn outside_rows() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    assert!(repo.bugs(None)?.is_empty());
    let add = |values: &str| {
        let sql = format!("INSERT INTO bug (words, target) VALUES ({values})");
        let script = "import sqlite3, sys\n\
            base = sqlite3.connect(sys.argv[1])\n\
            base.execute(sys.argv[2])\n\
            base.commit()";
        let base = repo.state_dir.join("symbiote.db");
        let mut python = Command::new("python3");
        python.args(["-I", "-c", script]).arg(base).arg(sql);
        process::run(&mut python, vec![], 4096, 10)
    };
    for wrong in [
        "' \t\n', NULL",
        "NULL, NULL",
        "printf('%2001d', 1), NULL",
        "x'00', NULL",
    ] {
        assert!(add(wrong).is_err(), "took a row with {wrong}");
    }
    add(&format!("'{WORDS}', 'gone.ts'"))?;
    let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Discover));
    assert_eq!(repo.bugs(None)?[0]["runs"], json!([1]));
    Ok(())
}

fn tested() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let test = || Some(case.probe.to_owned());
    assert!(repo.report_bug(WORDS, None, test()).is_err(), "no file");
    let wrong = case.probe.replace("toBe(", "toBeLessThan(90 + ");
    assert_ne!(wrong, case.probe);
    repo.report_bug(WORDS, Some(case.path), Some(wrong))?;
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (end, actions, _) = round(&repo, blind)?;
    assert_eq!(end, Outcome::NoFinding);
    assert_eq!(actions, [Action::Prove, Action::Hunt]);
    let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Hunt));
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    repo.report_bug(WORDS, Some(case.path), test())?;
    let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Prove));
    Ok(())
}

fn red_main() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let test = "range.test.ts";
    fs::write(repo.root.join(test), checks::RANGE_TEST)?;
    repo.git(&["add", test])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "red"])?;
    let found = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(found, Runtime::Bun, case.path, None, None)?;
    let mut state = repo.state()?;
    let red = [test, "upper bound"].map(str::to_owned);
    state.record_baseline(plan.key(), vec![red], false);
    repo.save(&state)?;
    let told = repo.report_bug(WORDS, Some("other.ts"), None)?;
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (_, actions, _) = round(&repo, blind)?;
    assert_eq!(actions, [Action::Hunt], "a red test went first");
    assert_eq!(repo.inspect(1, false)?["run"]["bug"], told["id"]);
    Ok(())
}

fn crowded() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let oldest = repo.report_bug(WORDS, Some(case.path), None)?;
    let crowd = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
        INSERT OR IGNORE INTO bug (words, target, runtime, claim)
        SELECT iif(n % 2, 'report ' || n, NULL), 'gone.ts', 'bun',
            iif(n % 2, NULL, json_object('title', 'find ' || n, 'probe', 'probe ' || n)) FROM nr";
    assert_eq!(repo.write(crowd, [CROWD])?, CROWD);
    let again = repo.report_bug(WORDS, Some(case.path), None)?;
    assert_eq!(again["id"], oldest["id"], "forgot what was reported first");
    let shared = &repo;
    std::thread::scope(|scope| {
        let report = |nr: usize| scope.spawn(move || add_words(shared, nr / 4));
        let reports: Vec<_> = (0..REPORTERS).map(report).collect();
        let ends = reports.into_iter().map(|report| report.join());
        ends.for_each(|end| end.expect("a reporter stopped").expect("a report was lost"));
    });
    assert_eq!(repo.bug_counts()?["open"], 1 + CROWD + REPORTERS / 4);
    let (mut seen, mut before) = (0, None);
    while let Some(last) = repo.bugs(before)?.last() {
        seen += repo.bugs(before)?.len();
        before = last["id"].as_u64();
        assert!(seen <= CROWD, "a page came twice");
    }
    assert_eq!(seen, 1 + CROWD / 2 + REPORTERS / 4, "a report vanished");
    let (end, _, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!(end, Outcome::Ready);
    assert_eq!(repo.inspect(1, false)?["run"]["bug"], oldest["id"]);
    repo.write(crowd, [LINE_MAX as usize - 1 - REPORTERS / 4])?;
    for _ in 0..2 {
        assert_eq!(repo.bug_counts()?["open"], LINE_MAX);
        let refused = repo.report_bug("one too many", None, None);
        let refused = refused.err().context("a line without end")?;
        assert!(format!("{refused:#}").contains("open already"));
        let again = repo.report_bug(WORDS, Some(case.path), None)?;
        assert_eq!(again["id"], oldest["id"], "a full line forgot a report");
    }
    Ok(())
}

fn passed_over() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    repo.report_bug(WORDS, Some(case.path), Some(case.probe.to_owned()))?;
    let (end, ..) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!(end, Outcome::Ready);
    repo.done(1, None, None, Some("not wanted"))?;
    let again = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
        INSERT INTO bug (words, target, runtime, claim)
        SELECT 'again ' || n, target, runtime, claim FROM nr, bug";
    assert_eq!(repo.write(again, [DECLINED])?, DECLINED);
    let last = repo.report_bug(WORDS, Some("other.ts"), None)?;
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (end, actions, _) = round(&repo, blind)?;
    assert_eq!((end, actions), (Outcome::NoFinding, vec![Action::Hunt]));
    let taken = &repo.inspect(2, false)?["run"]["bug"];
    assert_eq!(*taken, last["id"], "hidden behind bugs that must wait");
    Ok(())
}

fn add_words(repo: &Repo, nr: usize) -> Result<()> {
    let words = format!("seen by several at once: {nr}");
    assert_eq!(repo.report_bug(&words, None, None)?["words"], words);
    Ok(())
}

struct Reporter<'a> {
    repo: &'a Repo,
    case: Sample,
    words: Option<&'static str>,
    place: Option<&'static str>,
    finds: bool,
    is_moving: bool,
    hunters: Vec<String>,
}

impl<'a> Reporter<'a> {
    fn new(repo: &'a Repo, case: Sample) -> Self {
        Self {
            repo,
            case,
            words: Some(WORDS),
            place: Some(case.path),
            finds: true,
            is_moving: false,
            hunters: vec![],
        }
    }

    fn locate(&mut self, request: &Value) -> Result<Value> {
        let start = merge_payload(request)?;
        assert!(start["catalog"].is_object());
        for part in ["path", "source", "neighbor", "companions", "focus"] {
            assert!(start[part].is_null(), "{part} hints at a file");
        }
        if std::mem::take(&mut self.is_moving) {
            fs::write(self.repo.root.join("third.ts"), "export const more = 1\n")?;
            self.repo.git(&["add", "third.ts"])?;
            self.repo
                .git(&["-c", "commit.gpgSign=false", "commit", "-qm", "newer"])?;
        }
        let is_told = request["messages"].to_string().contains("invalid target");
        let place = self.place.filter(|_| is_told || self.place.is_none());
        let wrong = (!is_told && self.place.is_some()).then_some("package.json");
        Ok(json!({"target":place.or(wrong),"covered":NOTE}))
    }
}

impl Model for Reporter<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let stage: Value = serde_json::from_str(stage_text(&request))?;
        let is_told = |words: &str| stage["request"].as_str().is_some_and(|t| t.contains(words));
        match self.words {
            Some(words) => assert!(is_told(words), "worked without the report"),
            None => assert!(stage["request"].is_null(), "told of a closed report"),
        }
        let told = stage["instructions"].as_str().context("missing words")?;
        let messages = request["messages"].to_string();
        let is_search = told.contains("Name the one source file");
        let is_mend = told.contains("Your previous probe");
        let is_first = !messages.contains("finding is recorded.");
        let is_hunt = is_first && (is_mend || told.contains("OBJECTIVE:"));
        let model = request["model"].as_str().context("missing model")?;
        if (is_search && !messages.contains("invalid target")) || is_hunt {
            self.hunters.push(model.to_owned());
        }
        if is_search {
            let place = self.locate(&request)?;
            return decode(input.profile, response(place));
        }
        if is_hunt && !self.finds {
            let answer = json!({"finding":null,"covered":NOTE});
            return decode(input.profile, response(answer));
        }
        AnyStage(self.case, "supported").complete(input)
    }
}
