use super::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use symbiote_core::pace::DAY_MS;
use symbiote_core::pile::Part;
use symbiote_core::{Candidate, Claim, Edit, FileEdit, Observation, Proof, REPLAYS, model_family};
use symbiote_engine::process::Ran;
use symbiote_engine::replay::own_test;
use symbiote_engine::{Check, Meter, Shown};
use symbiote_providers::catalog::MODELS;
use symbiote_providers::idle as idle_lane;
use symbiote_providers::replay::{self as replay_lane, Heard, Replay};
use symbiote_providers::sandbox::{Local, Unavailable};

const ENDED_MAX: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);
const POLLS_MAX: usize = 15_000;
const MODE_NORMAL: usize = 0;
const MODE_SHORT: usize = 1;
const MODE_CROWDED: usize = 2;
const MODE_BUSY: usize = 3;
const MODE_YIELD_SECOND: usize = 4;
const MODE_HIDE_BASE: usize = 5;
const MODE_NOT_STARTED: usize = 6;
const MODE_PANIC: usize = 7;
const TEST_REGRESSION: &str =
    "from clamp import clamp\nactual = clamp(5, 5)\nassert actual == 5, f'{actual} != 5'\n";
const TEST_INCOMPLETE: &str =
    "from clamp import clamp\nactual = clamp(3, 9)\nassert actual == 3, f'{actual} != 3'\n";
const TEST_LANDED_FAILS: &str =
    "from clamp import clamp\nactual = clamp(12, 9)\nassert actual == 100, f'{actual} != 100'\n";
const TEST_BROKEN: &str = "def (\nassert True\n";
const TEST_TIMED_OUT: &str = "import time\ntime.sleep(3)\nassert True\n";
const TEST_UNSTEADY: &str = "import time\nassert False, f'tick-{time.time_ns()}'\n";

static SPY: Spy = Spy::new();

pub(super) fn replay() -> Result<()> {
    survives().context("survives case end")?;
    denominator().context("denominator reasons")?;
    truths().context("replay truths")?;
    chunk().context("multi-bug chunk")?;
    yields().context("yields and isolation")?;
    stops().context("pause and service stop")?;
    turns().context("idle lane turn order")?;
    same_grades().context("grades unchanged")?;
    reload().context("version 16 reload")
}

struct Spy {
    mode: AtomicUsize,
    epoch: AtomicUsize,
    idle_calls: AtomicUsize,
    room_checks: AtomicUsize,
    active: AtomicUsize,
    max_active: AtomicUsize,
    copy: AtomicUsize,
    saw_check: AtomicBool,
    saw_new: AtomicBool,
}

impl Spy {
    const fn new() -> Self {
        Self {
            mode: AtomicUsize::new(MODE_NORMAL),
            epoch: AtomicUsize::new(0),
            idle_calls: AtomicUsize::new(0),
            room_checks: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            copy: AtomicUsize::new(usize::MAX),
            saw_check: AtomicBool::new(false),
            saw_new: AtomicBool::new(false),
        }
    }

    fn reset(&self, mode: usize) -> PathBuf {
        self.mode.store(mode, Ordering::SeqCst);
        self.idle_calls.store(0, Ordering::SeqCst);
        self.room_checks.store(0, Ordering::SeqCst);
        self.active.store(0, Ordering::SeqCst);
        self.max_active.store(0, Ordering::SeqCst);
        self.copy.store(usize::MAX, Ordering::SeqCst);
        self.saw_check.store(false, Ordering::SeqCst);
        self.saw_new.store(false, Ordering::SeqCst);
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        std::env::temp_dir().join(format!("symbiote-{}-replay-{epoch}", std::process::id()))
    }

    fn is_left(&self) -> bool {
        let nr = self.copy.load(Ordering::SeqCst);
        nr != usize::MAX
            && FOLDERS
                .project(&format!("temp-{}-{nr}", std::process::id()))
                .exists()
    }
    fn check_call(
        &self,
        mode: usize,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<Ran> {
        self.idle_calls.fetch_add(1, Ordering::SeqCst);
        if mode == MODE_CROWDED || mode == MODE_NOT_STARTED {
            let fault = if mode == MODE_CROWDED {
                b"symbiote:started\nSYMBIOTE_FAULT=killed\n".as_slice()
            } else {
                b"symbiote:started\nSYMBIOTE_FAULT=not_started\n".as_slice()
            };
            return Ok(Ran {
                code: 75,
                head: fault.to_vec(),
                tail: vec![],
                size: fault.len(),
            });
        }
        if mode == MODE_PANIC {
            panic!("simulated replay panic");
        }
        if mode == MODE_SHORT {
            let patch = "python3 -c 'from pathlib import Path; \
                p=Path(\".symbiote-run.py\"); \
                p.write_text(p.read_text().replace(\"PROBE_SECS = 300\",\"PROBE_SECS = 1\",1))\
                '; exec python3 .symbiote-run.py";
            let rewritten = args[args.len() - 1].replace("exec python3 .symbiote-run.py", patch);
            let mut patched: Vec<&str> = args[..args.len() - 1].to_vec();
            patched.push(&rewritten);
            return FOLDERS.call(&patched, input, kept, secs);
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

impl Machine for Spy {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        let epoch = self.epoch.load(Ordering::SeqCst);
        let home =
            std::env::temp_dir().join(format!("symbiote-{}-replay-{epoch}", std::process::id()));
        fs::create_dir_all(&home)?;
        Ok(home)
    }

    fn check_room(&self) -> (u64, u64) {
        const TWO_CHECKS: u64 = 16 * 1024 * 1024 * 1024;
        let check = self.room_checks.fetch_add(1, Ordering::SeqCst) + 1;
        let mode = self.mode.load(Ordering::SeqCst);
        if mode == MODE_BUSY || (mode == MODE_YIELD_SECOND && check == 2) {
            return (0, 0);
        }
        (TWO_CHECKS, TWO_CHECKS)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        let mode = self.mode.load(Ordering::SeqCst);
        if args[0] == "check" {
            self.saw_check.store(true, Ordering::SeqCst);
        }
        if args[0] == "new" {
            self.saw_new.store(true, Ordering::SeqCst);
        }
        if mode == MODE_HIDE_BASE && args == ["list"] {
            return Ok(Ran {
                code: 0,
                head: vec![],
                tail: vec![],
                size: 0,
            });
        }
        if let ["from", _, name] = args {
            let nr = name.rsplit('-').next().context("no copy nr")?;
            self.copy.store(nr.parse()?, Ordering::SeqCst);
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now, Ordering::SeqCst);
        }
        if args[0] == "drop" && !args[1].starts_with("base-") {
            let prev = self.active.load(Ordering::SeqCst);
            if prev > 0 {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
        }
        if args[0] == "check" {
            return self.check_call(mode, args, input, kept, secs);
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

fn add_critical_bug(repo: &Repo, case: Sample) -> Result<u64> {
    let claim = json!({
        "title": "clamp returns max instead of min",
        "severity": "critical",
        "probe": case.probe,
        "claim": "clamp must return the smaller value"
    });
    let bug = Bug {
        target: Some(case.path.into()),
        runtime: Some(case.runtime),
        claim: Some(serde_json::from_value(claim)?),
        ..Bug::default()
    };
    let id = repo.add_row(&bug.draft())?;
    assert!(id > 0);
    Ok(id)
}

fn finish_replay(repo: &Repo, mut running: Replay) -> Result<Heard> {
    for _ in 0..POLLS_MAX {
        match running.hear(repo)? {
            Heard::Busy => std::thread::sleep(POLL),
            other => return Ok(other),
        }
    }
    bail!("replay did not finish in time")
}

fn run_one_replay(repo: &Repo) -> Result<Heard> {
    let running = replay_lane::start(&SPY, repo, &[])?
        .with_context(|| format!("expected due replay: {:?}", replay_rows(repo)))?;
    finish_replay(repo, running)
}

fn replay_rows(repo: &Repo) -> Result<Vec<Value>> {
    let sql = "SELECT json_object(
            'run', run, 'at_ms', at_ms, 'nr', nr, 'bug', bug, 'target', target,
            'reason', reason, 'test', test, 'has_draft', draft IS NOT NULL,
            'landed_run', landed_run, 'refused', refused, 'landed', landed,
            'base', base, 'why', why, 'done', done_ms IS NOT NULL
        ) FROM replay ORDER BY run, at_ms, nr";
    repo.read(sql, [])
}

struct ReviewFlow {
    case: Sample,
    action: &'static str,
    draft_turn: usize,
    wrote_file: bool,
}

impl Model for ReviewFlow {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| self.answer(request))
    }
}

impl ReviewFlow {
    fn answer(&mut self, request: Value) -> Result<Value> {
        let payload = merge_payload(&request)?;
        let instructions = payload["instructions"].as_str().unwrap_or_default();
        if instructions.contains("SKEPTICAL REFUTATION") {
            return Ok(response(json!({"approve": true, "reason": "supported"})));
        }
        let messages = request["messages"].as_array().context("messages")?;
        let has_tool = messages.iter().any(|m| m["role"] == "tool");
        if !payload["hardening_files"].is_null() {
            if self.draft_turn == 0 && self.action == "large" && !has_tool {
                let cmd = "python3 -c 'open(\"clamp.py\",\"w\").write(\
                    \"def clamp(n, limit):\\n    return 9  #\" + \"x\"*(260*1024) + \"\\n\")'";
                return Ok(response(json!({"command": cmd})));
            }
            self.draft_turn += 1;
            let edit = if self.draft_turn == 1 {
                if self.action == "large" {
                    json!({})
                } else if self.case.runtime == Runtime::Bun {
                    edits(&[[self.case.path, "Math.max(n, limit)", "(n < limit ? n : 9)"]])
                } else {
                    edits(&[[self.case.path, "max(n, limit)", "9"]])
                }
            } else {
                self.case.fix()
            };
            return Ok(response(edit));
        }
        if self.draft_turn == 1 {
            let probe = payload["probe_path"].as_str().unwrap_or("test_probe.py");
            if !has_tool && !self.wrote_file && self.action != "no_test" {
                self.wrote_file = true;
                let cmd = match self.action {
                    "review_test" | "large" => {
                        format!("cat <<'EOF' >{probe}.review.0\n{TEST_REGRESSION}EOF")
                    }
                    "edit_existing" => {
                        "printf '\\ntest(\"extra\", () => expect(1).toBe(2))\\n' >> range.test.ts"
                            .to_owned()
                    }
                    _ => bail!("unknown action"),
                };
                return Ok(response(json!({"command": cmd})));
            }
            return Ok(response(json!({
                "approve": false,
                "reason": "regression",
                "summary": "returns constant 9"
            })));
        }
        Ok(response(json!({"approve": true, "reason": "supported"})))
    }
}

fn survives() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let bug_id = add_critical_bug(&repo, case)?;
    let mut team = Team {
        model: ReviewFlow {
            case,
            action: "review_test",
            draft_turn: 0,
            wrote_file: false,
        },
        sandbox: Local(&FOLDERS, || false),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let record = ctl.round(&mut team)?.context("missing round")?;
    let run_id = record.ticket.id;
    ensure!(
        record.outcome == Outcome::Ready,
        "outcome {:?}: {:?}",
        record.outcome,
        repo.inspect(run_id, false)?
    );
    land(&repo, Some(record))?;
    let failures = repo.read::<Value>(
        "SELECT coalesce(body -> '$.attempts.failures', json('null')) FROM line WHERE id = ?1",
        [bug_id],
    )?;
    assert_eq!(failures, vec![Value::Null], "Case::end left failures");
    let rows = replay_rows(&repo)?;
    assert_eq!(rows.len(), 1, "expected 1 replay row: {rows:?}");
    let row = &rows[0];
    assert_eq!(row["run"], json!(run_id));
    assert_eq!(row["nr"], json!(0));
    assert_eq!(row["bug"], json!(bug_id));
    assert_eq!(row["target"], json!(case.path));
    assert_eq!(row["reason"], json!("regression"));
    assert_eq!(row["test"], json!(TEST_REGRESSION));
    assert_eq!(row["has_draft"], json!(1));
    assert_eq!(row["done"], json!(0));
    let matched = repo.read::<u64>(
        "SELECT json(count(*)) FROM stage
         WHERE run = ?1 AND record ->> '$.action' = 'review'
           AND record ->> '$.started_ms' = ?2",
        (run_id, row["at_ms"].as_u64().context("at_ms")?),
    )?;
    assert_eq!(matched, vec![1], "at_ms did not match review stage");
    Ok(())
}

fn denominator() -> Result<()> {
    check_own_test_parser();
    for (runtime, action, expected_why, has_test) in [
        (Runtime::Python, "no_test", "no_test", false),
        (Runtime::Bun, "edit_existing", "not_replayable", false),
        (Runtime::Python, "large", "large", true),
    ] {
        let dir = tempdir()?;
        let case = sample(runtime);
        let repo = init(dir.path(), case)?;
        if runtime == Runtime::Bun {
            fs::write(dir.path().join("range.test.ts"), "test('ok', () => {})\n")?;
            repo.git(&["add", "range.test.ts"])?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "test"])?;
        }
        let plan = repo.plan(repo.discover(Some(runtime))?, runtime)?;
        Local(&FOLDERS, || false).prepare(&plan, &repo.snapshot(&plan)?)?;
        add_critical_bug(&repo, case)?;
        let mut team = Team {
            model: ReviewFlow {
                case,
                action,
                draft_turn: 0,
                wrote_file: false,
            },
            sandbox: Local(&FOLDERS, || false),
        };
        let mut ctl = Controller {
            repo: &repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        let record = ctl.round(&mut team)?.context("missing round")?;
        ensure!(
            record.outcome == Outcome::Ready,
            "{action} outcome {:?}: {:?}",
            record.outcome,
            repo.inspect(record.ticket.id, false)?
        );
        land(&repo, Some(record))?;
        let rows = replay_rows(&repo)?;
        assert_eq!(rows.len(), 1, "{action}: {rows:?}");
        assert_eq!(rows[0]["why"], json!(expected_why), "{action}");
        assert_eq!(rows[0]["done"], json!(1), "{action}");
        assert_eq!(rows[0]["has_draft"], json!(0), "{action}");
        assert_eq!(rows[0]["test"].is_string(), has_test, "{action}");
    }
    check_expiry()
}

fn check_own_test_parser() {
    let no_nl = "diff --git a/p.py.review.0 b/p.py.review.0\n\
        new file mode 100644\nindex 0000000..1111111\n--- /dev/null\n\
        +++ b/p.py.review.0\n@@ -0,0 +1 @@\n+assert False\n\\ No newline at end of file\n";
    assert_eq!(own_test(no_nl, "p.py", 0).as_deref(), Some("assert False"));
    let extra = format!(
        "diff --git a/p.py b/p.py\nindex 1..2 100644\n--- a/p.py\n+++ b/p.py\n\
         @@ -1 +1 @@\n-old\n+new\n{no_nl}"
    );
    assert_eq!(own_test(&extra, "p.py", 0).as_deref(), Some("assert False"));
    let blank = "diff --git a/p.py.review.0 b/p.py.review.0\n\
        new file mode 100644\n--- /dev/null\n+++ b/p.py.review.0\n@@ -0,0 +1 @@\n+   \n";
    assert_eq!(own_test(blank, "p.py", 0), None);
    let modified = "diff --git a/p.py b/p.py\nindex 1..2 100644\n--- a/p.py\n\
        +++ b/p.py\n@@ -1 +1 @@\n-old\n+new\n";
    assert_eq!(own_test(modified, "p.py", 0), None);
    let two_hunks = "diff --git a/p.py.review.0 b/p.py.review.0\n\
        new file mode 100644\n--- /dev/null\n+++ b/p.py.review.0\n\
        @@ -0,0 +1 @@\n+a\n@@ -0,0 +2 @@\n+b\n";
    assert_eq!(own_test(two_hunks, "p.py", 0), None);
}

fn check_expiry() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let bug_id = add_critical_bug(&repo, case)?;
    let mut team = Team {
        model: ReviewFlow {
            case,
            action: "review_test",
            draft_turn: 0,
            wrote_file: false,
        },
        sandbox: Local(&FOLDERS, || false),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let first = ctl.round(&mut team)?.context("first round")?;
    let run1 = first.ticket.id;
    let now = symbiote_engine::now_ms()?;
    let stale_ms = now.saturating_sub(15 * DAY_MS);
    let old_ms = now.saturating_sub(61 * DAY_MS);
    repo.write(
        "UPDATE replay SET at_ms = ?1 WHERE run = ?2",
        (stale_ms, run1),
    )?;
    repo.write(
        "INSERT INTO replay (run, at_ms, nr, bug, target, reason, test, draft, why, done_ms)
         VALUES (?1, ?2, 1, ?3, ?4, 'regression', ?5, NULL, 'no_test', ?2)",
        (run1, old_ms, bug_id, case.path, TEST_REGRESSION),
    )?;
    repo.write(
        "UPDATE line SET state = 'done', outcome = 'declined' WHERE kind = 'approval'",
        [],
    )?;
    let second_case = Sample {
        probe: "from clamp import clamp\nactual = clamp(15, 9)\n\
                assert actual == 9, f'{actual} != 9'",
        ..case
    };
    add_critical_bug(&repo, second_case)?;
    team.model = ReviewFlow {
        case: second_case,
        action: "no_test",
        draft_turn: 0,
        wrote_file: false,
    };
    let second = ctl.round(&mut team)?.context("second round")?;
    assert_eq!(second.outcome, Outcome::Ready);
    let stale = repo.read::<Value>(
        "SELECT json_object('why', why, 'done', done_ms IS NOT NULL, 'draft', draft IS NOT NULL)
         FROM replay WHERE run = ?1 AND nr = 0",
        [run1],
    )?;
    assert_eq!(
        stale,
        vec![json!({"why": "never_landed", "done": 1, "draft": 0})]
    );
    let old = repo.read::<u64>(
        "SELECT json(count(*)) FROM replay WHERE run = ?1 AND nr = 1",
        [run1],
    )?;
    assert_eq!(old, vec![0], "60-day old row was not deleted");
    Ok(())
}

fn seed_landed(repo: &Repo, case: Sample) -> Result<(u64, u64, Edit)> {
    let base = repo.base()?;
    let bug_id = add_critical_bug(repo, case)?;
    let now = symbiote_engine::now_ms()?;
    let landed_edit = whole(&repo.root, case.fix())?;
    let draft_edit = whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?;
    let proof = json!({
        "run": {"id": 1, "base": base, "target": case.path, "bug": bug_id},
        "candidate": {
            "proof": {
                "claim": {"title": "t", "probe": case.probe},
                "failure": "12 != 9"
            },
            "edit": landed_edit
        }
    });
    let trace = json!({
        "version": 1,
        "run": {"id": 1, "base": base, "target": case.path, "bug": bug_id},
        "started_ms": now - 5000,
        "finished_ms": now - 1000,
        "runtime": "python",
        "companions": [],
        "changed": [case.path],
        "stages": [],
        "outcome": "landed",
        "evidence": proof
    });
    keep(repo, &trace)?;
    Ok((1, bug_id, draft_edit))
}

fn insert_replay(
    repo: &Repo,
    (run, at_ms, nr, bug): (u64, u64, usize, u64),
    target: &str,
    test: &str,
    draft: &Edit,
) -> Result<()> {
    let draft_json = serde_json::to_string(draft)?;
    let saved = repo.write(
        "INSERT INTO replay (run, at_ms, nr, bug, target, reason, test, draft)
         VALUES (?1, ?2, ?3, ?4, ?5, 'regression', ?6, ?7)",
        (run, at_ms, nr, bug, target, test, draft_json),
    )?;
    assert_eq!(saved, 1);
    Ok(())
}

struct TruthCase<'a> {
    mode: usize,
    test: &'a str,
    edit: &'a Edit,
    refused: &'a str,
    landed: Option<&'a str>,
    base: Option<&'a str>,
    why: Option<&'a str>,
}

type TruthSpec = (
    usize,
    &'static str,
    bool,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

const TRUTH_SPECS: [TruthSpec; 10] = [
    (
        MODE_NORMAL,
        TEST_REGRESSION,
        false,
        "fail",
        Some("pass"),
        Some("pass"),
        None,
    ),
    (
        MODE_NORMAL,
        TEST_INCOMPLETE,
        false,
        "fail",
        Some("pass"),
        Some("fail"),
        None,
    ),
    (
        MODE_NORMAL,
        TEST_BROKEN,
        false,
        "open",
        None,
        None,
        Some("broken"),
    ),
    (
        MODE_SHORT,
        TEST_TIMED_OUT,
        false,
        "open",
        None,
        None,
        Some("timed_out"),
    ),
    (
        MODE_NORMAL,
        TEST_UNSTEADY,
        false,
        "open",
        None,
        None,
        Some("unsteady"),
    ),
    (
        MODE_NORMAL,
        TEST_LANDED_FAILS,
        false,
        "fail",
        Some("fail"),
        None,
        None,
    ),
    (
        MODE_NORMAL,
        TEST_REGRESSION,
        true,
        "open",
        None,
        None,
        Some("moved"),
    ),
    (
        MODE_CROWDED,
        TEST_REGRESSION,
        false,
        "open",
        None,
        None,
        Some("memory"),
    ),
    (
        MODE_HIDE_BASE,
        TEST_REGRESSION,
        false,
        "open",
        None,
        None,
        Some("copy_gone"),
    ),
    (
        MODE_NOT_STARTED,
        TEST_REGRESSION,
        false,
        "open",
        None,
        None,
        Some("error"),
    ),
];

fn truth_cases<'a>(draft: &'a Edit, moved: &'a Edit) -> [TruthCase<'a>; 10] {
    TRUTH_SPECS.map(
        |(mode, test, is_moved, refused, landed, base, why)| TruthCase {
            mode,
            test,
            edit: if is_moved { moved } else { draft },
            refused,
            landed,
            base,
            why,
        },
    )
}

fn truths() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let now = symbiote_engine::now_ms()?;
    let moved_draft = Edit {
        invariant: None,
        test: None,
        edits: vec![FileEdit {
            path: case.path.into(),
            before: "no_such_line_here".into(),
            after: "replacement".into(),
        }],
        parts: vec![],
    };
    for (idx, item) in truth_cases(&draft, &moved_draft).into_iter().enumerate() {
        SPY.reset(item.mode);
        let at_ms = now - 4000 + idx as u64;
        let key = (run_id, at_ms, idx, bug_id);
        insert_replay(&repo, key, case.path, item.test, item.edit)?;
        assert!(matches!(run_one_replay(&repo)?, Heard::Done));
        assert!(item.mode != MODE_HIDE_BASE || !SPY.saw_new.load(Ordering::SeqCst));
        let row = repo.read::<Value>(
            "SELECT json_object('refused', refused, 'landed', landed, 'base', base,
             'why', why, 'landed_run', landed_run, 'draft', draft IS NOT NULL)
             FROM replay WHERE run = ?1 AND nr = ?2",
            (run_id, idx),
        )?;
        assert_eq!(
            row,
            vec![json!({
                "refused": item.refused,
                "landed": item.landed,
                "base": item.base,
                "why": item.why,
                "landed_run": run_id,
                "draft": 0
            })],
            "case {idx} mismatch"
        );
    }
    truths_panic(&repo, case, run_id, bug_id, &draft)?;
    truths_edge_filters(&repo, case, run_id, bug_id, &draft)
}

fn truths_panic(repo: &Repo, case: Sample, run_id: u64, bug_id: u64, draft: &Edit) -> Result<()> {
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        repo,
        (run_id, now - 50_000, 15, bug_id),
        case.path,
        TEST_REGRESSION,
        draft,
    )?;
    SPY.reset(MODE_PANIC);
    assert!(run_one_replay(repo).is_err(), "panic did not error");
    assert_eq!(SPY.active.load(Ordering::SeqCst), 0, "panic leaked copy");
    assert!(!SPY.is_left(), "panic left copy folder");
    let row = repo.read::<Value>(
        "SELECT json_object('refused', refused, 'why', why, 'draft', draft IS NOT NULL,
         'done', done_ms IS NOT NULL) FROM replay WHERE run = ?1 AND nr = 15",
        [run_id],
    )?;
    assert_eq!(
        row,
        vec![json!({"refused": "open", "why": "error", "draft": 0, "done": 1})]
    );
    Ok(())
}

fn truths_edge_filters(
    repo: &Repo,
    case: Sample,
    run_id: u64,
    bug_id: u64,
    draft: &Edit,
) -> Result<()> {
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        repo,
        (run_id, now - 60_000, 20, bug_id),
        "missing_file.py",
        TEST_REGRESSION,
        draft,
    )?;
    insert_replay(
        repo,
        (run_id, now - 60_001, 21, bug_id),
        case.path,
        TEST_REGRESSION,
        draft,
    )?;
    let due = repo
        .replay_due(&[])?
        .context("should loop past plan failure")?;
    assert_eq!(due.nr, 21);
    let plan_why = repo.read::<Value>(
        "SELECT json_object('why', why, 'refused', refused) FROM replay WHERE run = ?1 AND nr = 20",
        [run_id],
    )?;
    assert_eq!(plan_why, vec![json!({"why": "plan", "refused": "open"})]);
    repo.write(
        "UPDATE run SET record = json_set(record, '$.feedback', 'false-positive') WHERE id = ?1",
        [run_id],
    )?;
    assert!(
        repo.replay_due(&[])?.is_none(),
        "replayed false-positive landing"
    );
    repo.write(
        "UPDATE run SET record = json_remove(record, '$.feedback'), proof = NULL WHERE id = ?1",
        [run_id],
    )?;
    assert!(
        repo.replay_due(&[])?.is_none(),
        "gone candidate did not settle"
    );
    let gone = repo.read::<Value>(
        "SELECT json_object('why', why, 'refused', refused) FROM replay WHERE run = ?1 AND nr = 21",
        [run_id],
    )?;
    assert_eq!(gone, vec![json!({"why": "gone", "refused": "open"})]);
    Ok(())
}

fn chunk() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("extra.py"),
        "def bonus(x):\n    return x - 1\n",
    )?;
    repo.git(&["add", "extra.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "extra"])?;
    idle::prepare(&repo)?;
    let plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Python))?,
        Runtime::Python,
        case.path,
        None,
        None,
    )?;
    let snap = repo.snapshot(&plan)?;
    let test_member = "from clamp import clamp\nfrom extra import bonus\n\
        actual = clamp(3, 9) + bonus(10)\nassert actual == 14, f'{actual} != 14'\n";
    let step = chunk_review_step(&plan, &snap, case)?;
    let origin = super::panel::begun(&repo, 1)?;
    let mut sheet = Sheet {
        origin: Some(origin),
        ..Sheet::default()
    };
    let mut team = chunk_review_team(&snap.probe_path, test_member);
    let answer = team.execute(&step, &plan, &snap, &mut sheet)?;
    assert_eq!(answer, Reply::Review(false));
    let diff = sheet.shown[&1].tests.first().context("member 1 test")?;
    let extracted = own_test(diff, &snap.probe_path, 1).context("extracted member test")?;
    assert_eq!(extracted, test_member);
    chunk_land_under_other_host(&repo, case, &extracted)?;
    chunk_parted_recorded()
}

struct PartedWorkers {
    test_member: String,
    parted_run: Option<u64>,
    member_run: Option<u64>,
}

fn parted_votes() -> Meter {
    let family = |model: &str| model_family(model).to_owned();
    let is_other = |model: &&&str| family(model) != family(MODELS[0]);
    let first = *MODELS.iter().find(is_other).expect("second family");
    let second = *MODELS
        .iter()
        .find(|model| is_other(model) && family(model) != family(first))
        .expect("third family");
    assert_ne!(first, second);
    let calls = [first, second].map(|model| Meter {
        model: Some(model.into()),
        reason: Some("approved".into()),
        ..Meter::default()
    });
    Meter {
        model: Some(first.into()),
        reason: Some("supported".into()),
        calls: calls.into(),
        ..Meter::default()
    }
}

fn new_file_diff(path: &str, body: &str) -> String {
    assert!(!path.is_empty());
    assert!(!body.is_empty());
    let lines: Vec<_> = body.lines().map(|line| format!("+{line}")).collect();
    format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n\
         --- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{}\n",
        lines.len(),
        lines.join("\n")
    )
}

impl PartedWorkers {
    fn review(&mut self, fix: &Candidate, snapshot: &Snapshot, sheet: &mut Sheet) -> Reply {
        assert_eq!(fix.proof.rest.len(), 2);
        self.member_run = Some(fix.proof.rest[0].run);
        sheet.meter = parted_votes();
        sheet.meter.reason = Some("incomplete".into());
        let diff1 = new_file_diff(
            &format!("{}.review.1", snapshot.probe_path),
            &self.test_member,
        );
        let diff2 = new_file_diff(
            &format!("{}.review.2", snapshot.probe_path),
            "expect(1).toBe(2)\n",
        );
        sheet.shown.insert(
            1,
            Shown {
                tests: vec![diff1],
                ..Shown::default()
            },
        );
        sheet.shown.insert(
            2,
            Shown {
                tests: vec![diff2],
                ..Shown::default()
            },
        );
        sheet.unreal = vec![(2, Reply::Judge(false))];
        let voter = sheet.meter.calls[0].model.clone().unwrap_or_default();
        sheet.refused = vec![
            (1, voter.clone(), "incomplete".into()),
            (2, voter, "wrong".into()),
        ];
        Reply::Parted {
            refused: vec![1, 2],
            fits: false,
        }
    }
}

impl Workers for PartedWorkers {
    fn models(&self) -> &'static [&'static str] {
        MODELS
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        Ok(match step {
            Step::Prove(claim) => Reply::Prove(std::array::from_fn(|_| {
                Observation::Assertion(claim.title.clone())
            })),
            Step::Judge(_) => {
                sheet.meter = parted_votes();
                Reply::Judge(true)
            }
            Step::Repair(proof) => {
                let mut titles = vec![proof.claim.title.clone()];
                titles.extend(proof.rest.iter().map(|one| one.proof.claim.title.clone()));
                let edits = titles
                    .iter()
                    .map(|name| FileEdit {
                        path: plan.target.clone(),
                        before: format!("export const {name} = 1\n"),
                        after: format!("export const {name} = 2\n"),
                    })
                    .collect();
                let parts = (0..titles.len())
                    .map(|nr| Part {
                        pieces: vec![nr],
                        test: None,
                        invariant: None,
                    })
                    .collect();
                sheet.meter.model = Some(MODELS[0].into());
                Reply::Repair(Some(Edit {
                    invariant: None,
                    test: None,
                    edits,
                    parts,
                }))
            }
            Step::Verify(_) => {
                sheet.meter.checks = vec![Check {
                    phase: "check".into(),
                    index: 0,
                    code: 0,
                    duration_ms: 1,
                    test: None,
                }];
                Reply::Verify {
                    checks: true,
                    probes: [const { Observation::Pass }; REPLAYS],
                }
            }
            Step::Review(fix) => self.review(fix, snapshot, sheet),
            _ => bail!("unexpected step"),
        })
    }
}

fn chunk_parted_recorded() -> Result<()> {
    let dir = tempdir()?;
    let source = "export const one = 1\nexport const two = 1\nexport const three = 1\n";
    let case = Sample {
        source,
        ..sample(Runtime::Bun)
    };
    let repo = init(dir.path(), case)?;
    for title in ["one", "two", "three"] {
        let probe = format!(
            "import {{ {title} }} from './range';\nif ({title} !== 2) throw new Error('{title}');"
        );
        let claim = json!({
            "title": title,
            "severity": "medium",
            "probe": probe,
            "claim": format!("{title} must be 2")
        });
        let bug = Bug {
            target: Some(case.path.into()),
            runtime: Some(Runtime::Bun),
            claim: Some(serde_json::from_value(claim)?),
            ..Bug::default()
        };
        repo.add_row(&Draft {
            added_by: MODELS[0].into(),
            ..bug.draft()
        })?;
    }
    let test_member = "import { two } from './range';\nif (two !== 3) throw new Error('bad');\n";
    let mut workers = PartedWorkers {
        test_member: test_member.into(),
        parted_run: None,
        member_run: None,
    };
    drive_parted(&repo, &mut workers)?;
    let parted_run = workers.parted_run.context("no parted review")?;
    let member_run = workers.member_run.context("no member run")?;
    let member_bug = repo.read::<u64>(
        "SELECT json(record ->> '$.run.bug') FROM run WHERE id = ?1",
        [member_run],
    )?;
    let rows = replay_rows(&repo)?;
    assert_eq!(rows.len(), 1, "expected only nr=1 row: {rows:?}");
    assert_eq!(rows[0]["run"], json!(parted_run));
    assert_eq!(rows[0]["nr"], json!(1));
    assert_eq!(rows[0]["bug"], json!(member_bug[0]));
    assert_eq!(rows[0]["reason"], json!("incomplete"));
    assert_eq!(rows[0]["test"], json!(test_member));
    assert_eq!(rows[0]["has_draft"], json!(1));
    assert_eq!(rows[0]["done"], json!(0));
    Ok(())
}

fn drive_parted(repo: &Repo, workers: &mut PartedWorkers) -> Result<()> {
    let mut held = Held::new();
    let mut ctl = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let ready_sql = "SELECT json_quote(run) FROM line WHERE kind = 'proof'
        AND state = 'waiting' AND body -> '$.step.repair' IS NOT NULL ORDER BY run";
    for _ in 0..STEPS_MAX {
        let ready = repo.read::<u64>(ready_sql, [])?;
        if ready.len() == 3 {
            break;
        }
        held.extend(ready.into_iter().map(|run| (run, None)));
        let task = ctl.pick(&mut held, MODELS)?.context("missing proof task")?;
        let run = task.run;
        let ControlFlow::Continue(round) = ctl.work(task, workers)? else {
            bail!("ended before repair");
        };
        held.insert(run, Some(round));
    }
    held.clear();
    for _ in 0..STEPS_MAX {
        let task = ctl.pick(&mut held, MODELS)?.context("missing chunk task")?;
        let run = task.run;
        let res = ctl.work(task, workers)?;
        if workers.member_run.is_some() {
            workers.parted_run = Some(run);
            return Ok(());
        }
        match res {
            ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            ControlFlow::Break(_) => break,
        }
    }
    bail!("never reached parted review")
}

fn chunk_review_step(plan: &Plan, snap: &Snapshot, case: Sample) -> Result<Step> {
    let proof = Proof {
        claim: Claim {
            title: "lead bug".into(),
            probe: case.probe.into(),
            ..Claim::default()
        },
        failure: "12 != 9".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let edit = whole(snap.path(), edits(&[[case.path, "max(n, limit)", "9"]]))?;
    Ok(super::panel::list(
        plan,
        Step::Review(Candidate { proof, edit }),
        2,
    ))
}

struct ChunkModel {
    probe: String,
    test: String,
    turn: usize,
}

impl Model for ChunkModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |_| {
            self.turn += 1;
            if self.turn == 1 {
                let cmd = format!("cat <<'EOF' >{}.review.1\n{}EOF", self.probe, self.test);
                return Ok(response(json!({"command": cmd})));
            }
            if self.turn == 2 {
                return Ok(response(json!({
                    "approve": false,
                    "bugs": [0, 1],
                    "reason": "incomplete",
                    "summary": "member still broken"
                })));
            }
            Ok(response(json!({
                "bugs": [
                    {"nr": 0, "approve": false, "reason": "incomplete", "summary": "broken"},
                    {"nr": 1, "approve": false, "reason": "incomplete", "summary": "broken"}
                ]
            })))
        })
    }
}

fn chunk_review_team(probe: &str, test: &str) -> Team<ChunkModel, Local> {
    Team {
        model: ChunkModel {
            probe: probe.into(),
            test: test.into(),
            turn: 0,
        },
        sandbox: Local(&FOLDERS, || false),
    }
}

fn chunk_traces(
    repo: &Repo,
    case: Sample,
    (host_id, member_id): (u64, u64),
    (bug_lead, bug_member): (u64, u64),
    now: u64,
) -> Result<()> {
    let base = repo.base()?;
    let host_edit = whole(
        &repo.root,
        edits(&[
            [case.path, "max(n, limit)", "min(n, limit)"],
            ["extra.py", "return x - 1", "return x + 1"],
        ]),
    )?;
    let host_trace = json!({
        "version": 1,
        "run": {"id": host_id, "base": base, "target": "extra.py", "bug": bug_lead},
        "started_ms": now - 5000,
        "finished_ms": now - 1000,
        "runtime": "python",
        "companions": [],
        "changed": [case.path, "extra.py"],
        "stages": [],
        "outcome": "landed",
        "evidence": {
            "run": {"id": host_id, "base": base, "target": "extra.py", "bug": bug_lead},
            "candidate": {
                "proof": {"claim": {"title": "h", "probe": case.probe}, "failure": "f"},
                "edit": host_edit
            }
        }
    });
    let member_trace = json!({
        "version": 1,
        "run": {"id": member_id, "base": base, "target": "extra.py", "bug": bug_member},
        "started_ms": now - 5000,
        "finished_ms": now - 1000,
        "runtime": "python",
        "companions": [],
        "changed": ["extra.py"],
        "stages": [],
        "outcome": "landed",
        "landed_under": host_id
    });
    let refused_trace = json!({
        "version": 1,
        "run": {"id": 1, "base": base, "target": case.path, "bug": bug_lead},
        "started_ms": now - 6000,
        "finished_ms": now - 5500,
        "runtime": "python",
        "companions": [],
        "changed": [case.path],
        "stages": [],
        "outcome": "rejected"
    });
    keep(repo, &refused_trace)?;
    keep(repo, &host_trace)?;
    keep(repo, &member_trace)
}

fn chunk_land_under_other_host(repo: &Repo, case: Sample, test: &str) -> Result<()> {
    let now = symbiote_engine::now_ms()?;
    let bug_lead = add_critical_bug(repo, case)?;
    let member_case = Sample {
        path: "extra.py",
        probe: "from extra import bonus\nassert bonus(10) == 11\n",
        ..case
    };
    let bug_member = add_critical_bug(repo, member_case)?;
    assert_ne!(bug_lead, bug_member);
    let draft_edit = whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?;
    let host_id = 10u64;
    chunk_traces(repo, case, (host_id, 11), (bug_lead, bug_member), now)?;
    insert_replay(
        repo,
        (1, now - 4000, 1, bug_member),
        case.path,
        test,
        &draft_edit,
    )?;
    SPY.reset(MODE_NORMAL);
    let heard = run_one_replay(repo)?;
    assert!(matches!(heard, Heard::Done));
    let row = repo.read::<Value>(
        "SELECT json_object('refused', refused, 'landed', landed, 'base', base,
         'landed_run', landed_run, 'why', why) FROM replay WHERE run = 1 AND nr = 1",
        [],
    )?;
    assert_eq!(
        row,
        vec![json!({
            "refused": "fail",
            "landed": "pass",
            "base": "fail",
            "landed_run": host_id,
            "why": Value::Null
        })]
    );
    Ok(())
}

fn yields() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    let check_home = SPY.reset(MODE_YIELD_SECOND);
    fs::create_dir_all(&check_home)?;
    let window = check_home.join("check-window.lock");
    fs::write(&window, [3u8, 2u8])?;
    let heard = run_one_replay(&repo)?;
    let Heard::Wait(work, error) = heard else {
        bail!("expected Wait on code 75 preemption");
    };
    assert_eq!(
        error.downcast_ref::<Unavailable>(),
        Some(&Unavailable::BUSY)
    );
    assert_eq!(SPY.idle_calls.load(Ordering::SeqCst), 1);
    assert_eq!(SPY.room_checks.load(Ordering::SeqCst), 2);
    let unsettled = repo.read::<u64>(
        "SELECT json(count(*)) FROM replay WHERE run = ?1 AND done_ms IS NULL",
        [run_id],
    )?;
    assert_eq!(unsettled, vec![1], "preemption settled row");
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    let resumed = replay_lane::resume(&SPY, *work);
    let heard = finish_replay(&repo, resumed)?;
    assert!(matches!(heard, Heard::Done));
    assert_eq!(
        SPY.idle_calls.load(Ordering::SeqCst),
        3,
        "re-ran finished tree"
    );
    assert!(
        SPY.saw_check.load(Ordering::SeqCst),
        "did not use check verb"
    );
    assert!(
        SPY.max_active.load(Ordering::SeqCst) <= 1,
        "more than 1 copy"
    );
    assert_eq!(SPY.active.load(Ordering::SeqCst), 0, "left a copy");
    assert_eq!(
        fixture_bytes(&window)?,
        vec![3u8, 2u8],
        "check window changed"
    );
    check_home_files(&check_home)?;
    let _ = fs::remove_dir_all(&check_home);
    yields_rotates()
}

fn check_home_files(check_home: &Path) -> Result<()> {
    assert!(check_home.is_dir());
    for entry in fs::read_dir(check_home)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .context("file name")?
            .to_string_lossy()
            .into_owned();
        let allowed = name == "check-window.lock"
            || name == "check.lock"
            || (name.starts_with("check-") && name.ends_with(".lock"));
        assert!(allowed, "made {name}");
        if name.starts_with("check-peaks-") {
            assert_eq!(fs::metadata(&path)?.len(), 0, "wrote peaks");
        }
    }
    Ok(())
}

fn yields_rotates() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 3000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 1, bug_id),
        case.path,
        TEST_INCOMPLETE,
        &draft,
    )?;
    SPY.reset(MODE_YIELD_SECOND);
    let Heard::Wait(work, error) = run_one_replay(&repo)? else {
        bail!("expected Wait on first row");
    };
    assert_eq!(
        error.downcast_ref::<Unavailable>(),
        Some(&Unavailable::BUSY)
    );
    let key = work.key();
    assert!(matches!(key, replay_lane::Key::Replay(_, _, 0)));
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    let other = replay_lane::start(&SPY, &repo, &[key])?.context("did not rotate to second row")?;
    assert!(matches!(other.key(), replay_lane::Key::Replay(_, _, 1)));
    assert!(matches!(finish_replay(&repo, other)?, Heard::Done));
    assert!(
        replay_lane::start(&SPY, &repo, &[key])?.is_none(),
        "unexpected third row"
    );
    let resumed = replay_lane::resume(&SPY, *work);
    assert!(matches!(finish_replay(&repo, resumed)?, Heard::Done));
    assert_eq!(
        SPY.idle_calls.load(Ordering::SeqCst),
        6,
        "re-ran finished tree"
    );
    Ok(())
}

fn stops() -> Result<()> {
    let (dir, marker_dir) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let started = marker_dir.path().join("started");
    let ended = marker_dir.path().join("ended");
    let slow_test = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(1000):\n    if Path({:?}).exists():\n        break\n\
             time.sleep(0.02)\nassert False\n",
        started.to_string_lossy(),
        ended.to_string_lossy()
    );
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        &slow_test,
        &draft,
    )?;
    SPY.reset(MODE_NORMAL);
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            idle_lane::keep(&SPY, (&repo, None), || is_over.load(Ordering::SeqCst));
        });
        let check = (|| -> Result<()> {
            idle::until("replay started", || started.exists() && SPY.is_left())?;
            fs::remove_file(&started)?;
            let paused = Instant::now();
            repo.pause(true)?;
            idle::until("copy dropped on pause", || !SPY.is_left())?;
            assert!(paused.elapsed() < ENDED_MAX, "pause waited for replay");
            fs::write(&ended, "")?;
            std::thread::sleep(Duration::from_millis(250));
            fs::remove_file(&ended)?;
            repo.pause(false)?;
            idle::until("replay restarted", || started.exists() && SPY.is_left())?;
            Ok(())
        })();
        let stopping = Instant::now();
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        assert!(stopping.elapsed() < ENDED_MAX, "stop waited for replay");
        check?;
        idle::until("copy dropped on stop", || !SPY.is_left())?;
        fs::write(&ended, "")?;
        let unsettled = repo.read::<u64>(
            "SELECT json(count(*)) FROM replay WHERE run = ?1 AND done_ms IS NULL",
            [run_id],
        )?;
        assert_eq!(unsettled, vec![1], "cancelled replay settled row");
        Ok(())
    })
}

fn turns() -> Result<()> {
    turns_without_idle_command()?;
    turns_hourly_first()?;
    turns_hourly_during_backoff()
}

fn turns_without_idle_command() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    SPY.reset(MODE_NORMAL);
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            idle_lane::keep(&SPY, (&repo, None), || is_over.load(Ordering::SeqCst));
        });
        let done = idle::until("replay without idle command", || {
            repo.read::<u64>(
                "SELECT json(count(*)) FROM replay WHERE run = ?1 AND done_ms IS NOT NULL",
                [run_id],
            )
            .is_ok_and(|rows| rows == [1])
        });
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        done
    })
}

fn turns_hourly_first() -> Result<()> {
    let (dir, folder) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let started = folder.path().join("hourly-started");
    let release = folder.path().join("hourly-go");
    let script = ">hourly-started; for _ in $(seq 500); do [ -e hourly-go ] && break; \
        sleep 0.02; done; echo hourly >>order\n";
    fs::write(folder.path().join("idle"), script)?;
    idle::set(&repo, folder.path(), "sh idle")?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    SPY.reset(MODE_NORMAL);
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            idle_lane::keep(&SPY, (&repo, None), || is_over.load(Ordering::SeqCst));
        });
        let checked = (|| -> Result<()> {
            idle::until("hourly started first", || started.exists())?;
            assert_eq!(
                SPY.idle_calls.load(Ordering::SeqCst),
                0,
                "replay ran before hourly"
            );
            fs::write(&release, "")?;
            let last = repo.state_dir.join("idle-turn");
            idle::until("hourly finished", || last.exists())?;
            idle::until("replay ran after hourly", || {
                repo.read::<u64>(
                    "SELECT json(count(*)) FROM replay WHERE run = ?1 AND done_ms IS NOT NULL",
                    [run_id],
                )
                .is_ok_and(|rows| rows == [1])
            })
        })();
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        checked
    })
}

fn turns_hourly_during_backoff() -> Result<()> {
    let (dir, folder) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let log = folder.path().join("order");
    fs::write(folder.path().join("idle"), "echo hourly >>order\n")?;
    idle::set(&repo, folder.path(), "sh idle")?;
    let last = repo.state_dir.join("idle-turn");
    fs::write(&last, "")?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    SPY.reset(MODE_BUSY);
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            idle_lane::keep(&SPY, (&repo, None), || is_over.load(Ordering::SeqCst));
        });
        let checked = (|| -> Result<()> {
            idle::until("replay hit busy backoff", || {
                SPY.room_checks.load(Ordering::SeqCst) >= 1
            })?;
            fs::File::open(&last)?.set_modified(std::time::UNIX_EPOCH)?;
            let started = Instant::now();
            idle::until("hourly ran during replay backoff", || log.exists())?;
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "hourly delayed by backoff"
            );
            Ok(())
        })();
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        checked
    })
}

fn same_grades() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    idle::prepare(&repo)?;
    let (run_id, bug_id, draft) = seed_landed(&repo, case)?;
    let standings_before = repo.report(1)?["standings"].clone();
    let traces_before = repo.read::<Value>("SELECT record FROM trace ORDER BY id", [])?;
    let now = symbiote_engine::now_ms()?;
    insert_replay(
        &repo,
        (run_id, now - 4000, 0, bug_id),
        case.path,
        TEST_REGRESSION,
        &draft,
    )?;
    insert_replay(
        &repo,
        (run_id, now - 3999, 1, bug_id),
        case.path,
        TEST_INCOMPLETE,
        &draft,
    )?;
    SPY.reset(MODE_NORMAL);
    assert!(matches!(run_one_replay(&repo)?, Heard::Done));
    assert!(matches!(run_one_replay(&repo)?, Heard::Done));
    let standings_after = repo.report(1)?["standings"].clone();
    let traces_after = repo.read::<Value>("SELECT record FROM trace ORDER BY id", [])?;
    assert_eq!(standings_before, standings_after, "standings changed");
    assert_eq!(traces_before, traces_after, "traces changed");
    Ok(())
}

fn reload() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Python))?;
    repo.store().change(|db| {
        db.execute("DROP TABLE replay", [])?;
        let gone: u64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'replay'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(gone, 0);
        Ok(())
    })?;
    let version = repo.read::<u32>("SELECT json(user_version) FROM pragma_user_version", [])?;
    assert_eq!(version, vec![16]);
    let table = repo.read::<u64>(
        "SELECT json(count(*)) FROM sqlite_master WHERE type = 'table' AND name = 'replay'",
        [],
    )?;
    assert_eq!(table, vec![1]);
    let indexes = repo.read::<u64>(
        "SELECT json(count(*)) FROM sqlite_master
         WHERE type = 'index' AND name IN ('replay_due', 'replay_at')",
        [],
    )?;
    assert_eq!(indexes, vec![2]);
    assert!(repo.replay_due(&[])?.is_none());
    Ok(())
}
