use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use symbiote_core::economy::{Economy, Episode, Turn, price};
use symbiote_core::schedule::CheckPlace;
use symbiote_core::{Claim, Proof, Severity};
use symbiote_engine::line::Body;
use symbiote_engine::process::Ran;
use symbiote_providers::idle as idle_lane;
use symbiote_providers::replay::{self as replay_lane, Heard, Key, Replay};
use symbiote_providers::sandbox::Unavailable;

const ENDED_MAX: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);
const POLLS_MAX: usize = 15_000;
const ROOM_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const _: () = {
    assert!(ROOM_BYTES > 0);
    assert!(ROOM_BYTES > symbiote_core::schedule::CHECK_MARGIN_BYTES);
};
const WRITER_A: &str = "deepseek/deepseek-v4.1-flash-1214";
const WRITER_B: &str = "glm-5.3";
const REVIEWER: &str = "amazon/ergo";
const HUNTER: &str = "qwen/qwen3-coder";

static SPY: BlameSpy = BlameSpy::new();

pub(super) fn replay() -> Result<()> {
    fix_breaks_other_case().context("fix breaks other case")?;
    bug_older_than_fix().context("bug older than fix")?;
    older_fix_guilty().context("older fix guilty")?;
    open_verdicts().context("open verdicts")?;
    chunk_single_charge().context("chunk single charge")?;
    past_scan_cap().context("past scan cap")?;
    respects_check_room().context("respects check room")?;
    stops_mid_test().context("pause and stop mid-test")?;
    blame_before_replay().context("blame priority over replay")?;
    reload_v16().context("version 16 reload")
}

struct BlameSpy {
    epoch: AtomicUsize,
    copy: AtomicUsize,
    panic_next: AtomicBool,
}

impl BlameSpy {
    const fn new() -> Self {
        Self {
            epoch: AtomicUsize::new(0),
            copy: AtomicUsize::new(usize::MAX),
            panic_next: AtomicBool::new(false),
        }
    }

    fn reset(&self) -> PathBuf {
        self.copy.store(usize::MAX, Ordering::SeqCst);
        self.panic_next.store(false, Ordering::SeqCst);
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(epoch > 0);
        assert!(std::process::id() > 0);
        std::env::temp_dir().join(format!("symbiote-{}-blame-{epoch}", std::process::id()))
    }

    fn is_left(&self) -> bool {
        let nr = self.copy.load(Ordering::SeqCst);
        nr != usize::MAX
            && FOLDERS
                .project(&format!("temp-{}-{nr}", std::process::id()))
                .exists()
    }
}

impl Machine for BlameSpy {
    fn check_home(&self) -> Result<PathBuf> {
        let epoch = self.epoch.load(Ordering::SeqCst);
        assert!(epoch > 0);
        let home =
            std::env::temp_dir().join(format!("symbiote-{}-blame-{epoch}", std::process::id()));
        fs::create_dir_all(&home)?;
        assert!(home.is_dir());
        Ok(home)
    }

    fn check_room(&self) -> (u64, u64) {
        assert!(self.epoch.load(Ordering::SeqCst) > 0);
        (ROOM_BYTES, ROOM_BYTES)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        assert!(secs > 0);
        if let ["from", _, name] = args {
            let nr = name.rsplit('-').next().context("copy nr")?;
            self.copy.store(nr.parse()?, Ordering::SeqCst);
        }
        if args[0] == "check" && self.panic_next.swap(false, Ordering::SeqCst) {
            panic!("simulated blame panic");
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

fn py_repo(root: &Path, body: &str) -> Result<Repo> {
    assert!(root.is_absolute());
    assert!(!body.is_empty());
    let repo = empty_repo(root)?;
    fs::write(root.join("pyproject.toml"), "[project]\nname = \"app\"\n")?;
    fs::write(root.join("app.py"), body)?;
    repo.git(&["add", "-f", "--", "pyproject.toml", "app.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    Ok(repo)
}

fn commit_file(repo: &Repo, path: &str, body: &str, msg: &str) -> Result<String> {
    assert!(!path.is_empty());
    assert!(!msg.is_empty());
    let full = repo.root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&full, body)?;
    repo.git(&["add", "-f", "--", path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", msg])?;
    Ok(repo.base()?.head)
}

fn add_bug_row(repo: &Repo, target: &str, title: &str, probe: &str, at_ms: u64) -> Result<u64> {
    assert!(!target.is_empty() && !probe.is_empty());
    let claim = Claim {
        title: title.into(),
        probe: probe.into(),
        severity: Some(symbiote_core::Severity::High),
        ..Claim::default()
    };
    let bug = Bug {
        target: Some(target.into()),
        runtime: Some(Runtime::Python),
        claim: Some(claim),
        harm: Some(symbiote_core::Severity::High),
        ..Bug::default()
    };
    let id = repo.add_row(&bug.draft())?;
    let changed = repo.write("UPDATE line SET added_ms = ?1 WHERE id = ?2", (at_ms, id))?;
    assert_eq!(changed, 1);
    Ok(id)
}

fn open_proof(
    repo: &Repo,
    (run_id, bug_id): (u64, u64),
    (target, title, probe): (&str, &str, &str),
    started_ms: u64,
) -> Result<u64> {
    assert!(run_id > 0 && bug_id > 0);
    let base = repo.base()?;
    let run_trace = json!({
        "version": 1,
        "harness_epoch": symbiote_core::HARNESS_EPOCH,
        "run": { "id": run_id, "base": base, "target": target, "bug": bug_id },
        "started_ms": started_ms,
        "runtime": "python",
        "companions": [],
        "changed": [],
        "stages": []
    });
    keep(repo, &run_trace)?;
    let proof = Proof {
        claim: Claim {
            title: title.into(),
            probe: probe.into(),
            severity: Some(symbiote_core::Severity::High),
            ..Claim::default()
        },
        failure: "AssertionError".into(),
        judge_reasons: vec!["confirmed".into()],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let body = Body::Proof(json!({
        "step": { "repair": proof },
        "attempts": { "retries": {} }
    }));
    let id = repo.add_row(&Draft {
        parent: Some(bug_id),
        words: title.into(),
        body,
        added_by: SYMBIOTE.into(),
        run: Some(run_id),
    })?;
    assert!(id > bug_id);
    Ok(id)
}

struct FixTrace<'a> {
    id: u64,
    bug: Option<u64>,
    target: &'a str,
    changed: &'a [&'a str],
    merged: &'a str,
    finished_ms: u64,
    writer: &'a str,
    nano_usd: u64,
    landed_under: Option<u64>,
    outcome: Outcome,
}

fn fix_stages(started: u64, writer: &str, nano_usd: u64) -> Value {
    assert!(started > 0);
    assert!(!writer.is_empty());
    let empty = json!({"checks": [], "replays": [], "guards": {}});
    let mut hunt = empty.clone();
    hunt["model"] = json!(HUNTER);
    hunt["input_tokens"] = json!(100);
    hunt["output_tokens"] = json!(20);
    hunt["estimated_nano_usd"] = json!(10_000_000u64);
    let mut repair = empty.clone();
    repair["model"] = json!(writer);
    repair["input_tokens"] = json!(500);
    repair["output_tokens"] = json!(100);
    repair["estimated_nano_usd"] = json!(nano_usd);
    let mut vote = empty.clone();
    vote["model"] = json!(REVIEWER);
    vote["reason"] = json!("approved");
    vote["started_ms"] = json!(started + 200);
    vote["duration_ms"] = json!(50);
    vote["input_tokens"] = json!(200);
    vote["output_tokens"] = json!(20);
    vote["estimated_nano_usd"] = json!(20_000_000u64);
    let mut review = empty;
    review["calls"] = json!([vote]);
    json!([
        {"action": "hunt", "started_ms": started, "duration_ms": 100,
            "result": "proposed", "meter": hunt},
        {"action": "repair", "started_ms": started + 100, "duration_ms": 100,
            "result": "proposed", "meter": repair},
        {"action": "review", "started_ms": started + 200, "duration_ms": 100,
            "result": "approved", "meter": review}
    ])
}

fn keep_fix(repo: &Repo, base: &symbiote_engine::Base, fix: FixTrace<'_>) -> Result<()> {
    assert!(fix.id > 0 && fix.finished_ms > 1000);
    assert!(!fix.target.is_empty());
    let started = fix.finished_ms - 500;
    let landed = fix.outcome == Outcome::Landed;
    let proposal = landed.then(|| {
        json!({"title": format!("fix {}", fix.id),
            "branch": format!("symbiote/{}", fix.id), "commit": fix.merged})
    });
    let delivery = landed.then(|| {
        json!({
            "repository": "example/app",
            "outcome": "landed",
            "merged": fix.merged,
            "gate": "passed"
        })
    });
    let probe = format!("assert {} == {}\n", fix.id, fix.id);
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", fix.target, probe.trim()))
    );
    let evidence = landed.then(|| {
        json!({
            "candidate": {
                "proof": { "claim": { "title": format!("fix {}", fix.id), "probe": probe } }
            }
        })
    });
    let mut rec = json!({
        "version": 1,
        "harness_epoch": symbiote_core::HARNESS_EPOCH,
        "run": {"id": fix.id, "base": base, "target": fix.target,
            "bug": fix.bug, "proposal": proposal},
        "started_ms": started,
        "finished_ms": fix.finished_ms,
        "runtime": "python",
        "companions": [],
        "changed": fix.changed,
        "outcome": fix.outcome,
        "fingerprint": fingerprint,
        "delivery": delivery,
        "evidence": evidence,
        "landed_under": fix.landed_under,
        "stages": fix_stages(started, fix.writer, fix.nano_usd)
    });
    if fix.landed_under.is_none() {
        rec.as_object_mut().expect("object").remove("landed_under");
    }
    keep(repo, &rec)
}

fn landed_fix<'a>(
    id: u64,
    bug: Option<u64>,
    target: &'a str,
    merged: &'a str,
    finished_ms: u64,
    writer: &'a str,
) -> FixTrace<'a> {
    assert!(id > 0 && finished_ms > 1000);
    assert!(!target.is_empty());
    FixTrace {
        id,
        bug,
        target,
        changed: &["app.py"],
        merged,
        finished_ms,
        writer,
        nano_usd: 100_000_000,
        landed_under: None,
        outcome: Outcome::Landed,
    }
}

fn finish(repo: &Repo, mut running: Replay) -> Result<Heard> {
    assert!(running.key().is_valid());
    for _ in 0..POLLS_MAX {
        match running.hear(repo)? {
            Heard::Busy => std::thread::sleep(POLL),
            other => {
                assert!(matches!(other, Heard::Done | Heard::Wait(..)));
                return Ok(other);
            }
        }
    }
    bail!("blame did not finish in time")
}

fn run_one(repo: &Repo) -> Result<Heard> {
    let running = replay_lane::start(&SPY, repo, &[])?.context("expected due blame")?;
    assert!(matches!(running.key(), Key::Blame(..)));
    finish(repo, running)
}

fn blame_rows(repo: &Repo) -> Result<Vec<Value>> {
    assert!(repo.state_dir.is_absolute());
    let rows = repo.read(
        "SELECT json_object('bug', bug, 'fix', fix, 'seen', seen, 'why', why)
         FROM blame ORDER BY bug, fix",
        [],
    )?;
    assert!(rows.len() <= 64);
    Ok(rows)
}

fn reviewer_right(report: &Value) -> f64 {
    let right = report["standings"]["review"][REVIEWER]["sound"]["right"]
        .as_f64()
        .expect("reviewer sound right");
    assert!(right >= 0.0);
    assert!(right.is_finite());
    right
}

fn reviewer_unsound(report: &Value) -> f64 {
    let tries = report["standings"]["review"][REVIEWER]["unsound"]["tries"]
        .as_f64()
        .expect("reviewer unsound tries");
    assert!(tries >= 0.0);
    assert!(tries.is_finite());
    tries
}

fn hunter_right(report: &Value) -> f64 {
    let right = report["standings"]["hunt"][HUNTER]["sound"]["right"]
        .as_f64()
        .expect("hunter sound right");
    assert!(right >= 0.0);
    assert!(right.is_finite());
    right
}

fn writer_worth(report: &Value) -> f64 {
    let worth = report["standings"]["repair"][WRITER_A]["worth"]
        .as_f64()
        .expect("writer worth");
    assert!(worth.is_finite());
    assert!(worth < 1e6);
    worth
}

fn run_cost(repair_nano_usd: u64) -> f64 {
    assert!(repair_nano_usd > 0);
    let usd = (10_000_000 + repair_nano_usd + 20_000_000) as f64 / 1e9;
    let cost = price(usd, 200.0 / 60_000.0);
    assert!(cost > usd);
    cost
}

fn expected_writer_worth(debt: f64) -> f64 {
    assert!(debt >= 0.0 && debt.is_finite());
    let turn = |writer: &str, nano_usd: u64| Turn {
        writer: writer.into(),
        harm: Severity::High,
        cost: price(nano_usd as f64 / 1e9, 100.0 / 60_000.0) + price(0.02, 100.0 / 60_000.0),
        ..Turn::default()
    };
    let runs = vec![
        Episode {
            id: 10,
            weight: 1.0,
            points: 0,
            end: Some(false),
            cost: run_cost(100_000_000),
            debt,
            refused: 0,
            turns: vec![turn(WRITER_A, 100_000_000)],
        },
        Episode {
            id: 20,
            weight: 1.0,
            points: 0,
            end: Some(false),
            cost: run_cost(200_000_000),
            debt: 0.0,
            refused: 0,
            turns: vec![turn(WRITER_B, 200_000_000)],
        },
        Episode {
            id: 21,
            weight: 1.0,
            points: Severity::High.quarters(),
            end: Some(true),
            cost: run_cost(400_000_000),
            debt: 0.0,
            refused: 0,
            turns: vec![turn(WRITER_B, 400_000_000)],
        },
    ];
    let econ = Economy::new(runs, &BTreeMap::new(), None, Severity::default());
    let worth = econ.books.value(0) + econ.gain(WRITER_A, 0, None, None);
    assert!(worth.is_finite());
    worth
}

fn fix_breaks_other_case() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(
        dir.path(),
        "def clamp(n, limit):\n    if n > limit:\n        return limit\n    return n\n\
         def keep_pos(n):\n    return max(n, 0)\n",
    )?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let bug1 = add_bug_row(&repo, "app.py", "bug1", "assert True\n", now - 20_000)?;
    let sha1 = commit_file(
        &repo,
        "app.py",
        "def clamp(n, limit):\n    if n > limit:\n        return limit\n    return n\n\
         def keep_pos(n):\n    return n - 1\n",
        "fix1 breaks keep_pos",
    )?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(bug1), "app.py", &sha1, now - 15_000, WRITER_A),
    )?;
    idle::prepare(&repo)?;
    let probe2 = "from app import keep_pos\nassert keep_pos(5) == 5\n";
    let bug2 = add_bug_row(&repo, "app.py", "keep_pos regressed", probe2, now - 10_000)?;
    open_proof(
        &repo,
        (20, bug2),
        ("app.py", "keep_pos regressed", probe2),
        now - 9_000,
    )?;
    SPY.reset();
    assert!(matches!(run_one(&repo)?, Heard::Done));
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug2, "fix": 10, "seen": "pass", "why": Value::Null})]
    );
    verify_blame_grades(&repo, bug2, now)
}

fn verify_blame_grades(repo: &Repo, bug2: u64, now: u64) -> Result<()> {
    let before = repo.report(50)?;
    assert_eq!(before["north_star"]["came_back"], 0);
    assert_eq!(before["north_star"]["durable_fixes"], 1);
    assert_eq!(reviewer_right(&before), 1.0);
    assert_eq!(reviewer_unsound(&before), 0.0);
    assert_eq!(hunter_right(&before), 1.0);
    let gain_before = repo
        .plan(repo.discover(None)?, Runtime::Python)?
        .economy
        .gain(WRITER_A, 0, None, None);
    let base1 = repo.base()?;
    let sha2 = commit_file(
        repo,
        "app.py",
        "def clamp(n, limit):\n    if n > limit:\n        return limit\n    return n\n\
         def keep_pos(n):\n    return max(n, 0)\n",
        "fix2 restores keep_pos",
    )?;
    keep_fix(
        repo,
        &base1,
        FixTrace {
            nano_usd: 200_000_000,
            outcome: Outcome::Rejected,
            ..landed_fix(20, Some(bug2), "app.py", &sha2, now - 6_000, WRITER_B)
        },
    )?;
    keep_fix(
        repo,
        &base1,
        FixTrace {
            nano_usd: 400_000_000,
            ..landed_fix(21, Some(bug2), "app.py", &sha2, now - 4_000, WRITER_B)
        },
    )?;
    let after = repo.report(50)?;
    assert_eq!(after["north_star"]["came_back"], 1);
    assert_eq!(after["north_star"]["durable_fixes"], 1);
    assert_eq!(reviewer_right(&after), 1.0);
    assert_eq!(reviewer_unsound(&after), 1.0);
    assert_eq!(hunter_right(&after), 3.0);
    let actual_worth = writer_worth(&after);
    let both_debt = run_cost(200_000_000) + run_cost(400_000_000);
    assert!((actual_worth - expected_writer_worth(both_debt)).abs() < 0.01);
    assert!((actual_worth - expected_writer_worth(run_cost(200_000_000))).abs() > 1.0);
    assert!((actual_worth - expected_writer_worth(run_cost(400_000_000))).abs() > 1.0);
    let gain_after = repo
        .plan(repo.discover(None)?, Runtime::Python)?
        .economy
        .gain(WRITER_A, 0, None, None);
    assert!(gain_after < gain_before, "blamed writer gain did not drop");
    repo.write(
        "UPDATE run SET record = json_set(record, '$.feedback', 'false-positive') WHERE id = 21",
        [],
    )?;
    let false_alarm = repo.report(50)?;
    assert_eq!(false_alarm["north_star"]["came_back"], 0);
    assert_eq!(false_alarm["north_star"]["durable_fixes"], 2);
    let gain_restored = repo
        .plan(repo.discover(None)?, Runtime::Python)?
        .economy
        .gain(WRITER_A, 0, None, None);
    assert!(gain_restored > gain_after, "false positive kept debt");
    Ok(())
}

fn bug_older_than_fix() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(
        dir.path(),
        "def clamp(n, limit):\n    return max(n, limit)\ndef helper():\n    return 1\n",
    )?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let bug1 = add_bug_row(&repo, "app.py", "bug1", "assert True\n", now - 20_000)?;
    let sha1 = commit_file(
        &repo,
        "app.py",
        "def clamp(n, limit):\n    return max(n, limit)\ndef helper():\n    return 2\n",
        "unrelated helper edit",
    )?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(bug1), "app.py", &sha1, now - 15_000, WRITER_A),
    )?;
    idle::prepare(&repo)?;
    let probe = "from app import clamp\nassert clamp(10, 5) == 5, 'clamp != 5'\n";
    let bug2 = add_bug_row(&repo, "app.py", "old clamp bug", probe, now - 10_000)?;
    open_proof(
        &repo,
        (20, bug2),
        ("app.py", "old clamp bug", probe),
        now - 9_000,
    )?;
    SPY.reset();
    assert!(matches!(run_one(&repo)?, Heard::Done));
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug2, "fix": 10, "seen": "fail", "why": Value::Null})]
    );
    let base1 = repo.base()?;
    let sha2 = commit_file(
        &repo,
        "app.py",
        "def clamp(n, limit):\n    return min(n, limit)\ndef helper():\n    return 2\n",
        "fix old bug",
    )?;
    keep_fix(
        &repo,
        &base1,
        landed_fix(21, Some(bug2), "app.py", &sha2, now - 5_000, WRITER_B),
    )?;
    let rep = repo.report(50)?;
    assert_eq!(rep["north_star"]["came_back"], 0);
    assert_eq!(rep["north_star"]["durable_fixes"], 2);
    Ok(())
}

fn older_fix_guilty() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(
        dir.path(),
        "def one():\n    return 1\n\n\n\n\ndef two():\n    return 2\n",
    )?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 30_000)?;
    let sha1 = commit_file(
        &repo,
        "app.py",
        "def one():\n    return 99\n\n\n\n\ndef two():\n    return 2\n",
        "older fix breaks one",
    )?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha1, now - 25_000, WRITER_A),
    )?;
    let base1 = repo.base()?;
    let b2 = add_bug_row(&repo, "app.py", "b2", "assert True\n", now - 20_000)?;
    let sha2 = commit_file(
        &repo,
        "app.py",
        "def one():\n    return 99\n\n\n\n\ndef two():\n    return 20\n",
        "newer fix touches two",
    )?;
    keep_fix(
        &repo,
        &base1,
        landed_fix(11, Some(b2), "app.py", &sha2, now - 15_000, WRITER_B),
    )?;
    idle::prepare(&repo)?;
    let probe = "from app import one\nassert one() == 1, 'one != 1'\n";
    let bug3 = add_bug_row(&repo, "app.py", "one broken", probe, now - 10_000)?;
    open_proof(
        &repo,
        (20, bug3),
        ("app.py", "one broken", probe),
        now - 9_000,
    )?;
    SPY.reset();
    let first = replay_lane::start(&SPY, &repo, &[])?.context("expected newer fix first")?;
    assert_eq!(first.key(), Key::Blame(bug3, 11));
    assert!(matches!(finish(&repo, first)?, Heard::Done));
    let second = replay_lane::start(&SPY, &repo, &[])?.context("expected older fix next")?;
    assert_eq!(second.key(), Key::Blame(bug3, 10));
    assert!(matches!(finish(&repo, second)?, Heard::Done));
    assert!(replay_lane::start(&SPY, &repo, &[])?.is_none());
    assert_eq!(
        blame_rows(&repo)?,
        vec![
            json!({"bug": bug3, "fix": 10, "seen": "pass", "why": Value::Null}),
            json!({"bug": bug3, "fix": 11, "seen": "fail", "why": Value::Null}),
        ]
    );
    Ok(())
}

fn open_verdicts() -> Result<()> {
    open_moved_and_broken()?;
    open_created_target_and_tests()?;
    later_edit_merges()?;
    overlap_stays_open()
}

fn open_moved_and_broken() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def val():\n    return 1\n")?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 30_000)?;
    let sha1 = commit_file(&repo, "app.py", "def val():\n    return 2\n", "fix1")?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha1, now - 25_000, WRITER_A),
    )?;
    let sha2 = commit_file(&repo, "app.py", "def val():\n    return 3\n", "overwrite")?;
    assert_ne!(sha1, sha2);
    idle::prepare(&repo)?;
    let bug_moved = add_bug_row(&repo, "app.py", "moved", "assert False\n", now - 10_000)?;
    open_proof(
        &repo,
        (20, bug_moved),
        ("app.py", "moved", "assert False\n"),
        now - 9_000,
    )?;
    assert!(repo.blame_due(&[])?.is_none());
    let base_broken = repo.base()?;
    let b2 = add_bug_row(&repo, "app.py", "b2", "assert True\n", now - 8_000)?;
    let sha3 = commit_file(&repo, "app.py", "def val():\n    return 4\n", "fix3")?;
    keep_fix(
        &repo,
        &base_broken,
        landed_fix(11, Some(b2), "app.py", &sha3, now - 6_000, WRITER_B),
    )?;
    idle::prepare(&repo)?;
    let bug_broken = add_bug_row(&repo, "app.py", "broken", "def (\n", now - 4_000)?;
    open_proof(
        &repo,
        (21, bug_broken),
        ("app.py", "broken", "def (\n"),
        now - 3_000,
    )?;
    SPY.reset();
    let running = replay_lane::start(&SPY, &repo, &[])?.context("expected broken test blame")?;
    assert_eq!(running.key(), Key::Blame(bug_broken, 11));
    assert!(matches!(finish(&repo, running)?, Heard::Done));
    let rows = blame_rows(&repo)?;
    assert!(rows.contains(&json!({"bug": bug_moved, "fix": 10, "seen": "open", "why": "moved"})));
    assert!(rows.contains(&json!({"bug": bug_broken, "fix": 11, "seen": "open", "why": "broken"})));
    Ok(())
}

fn open_created_target_and_tests() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def val():\n    return 1\n")?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "fresh.py", "b1", "assert True\n", now - 20_000)?;
    let sha_new = commit_file(
        &repo,
        "fresh.py",
        "def fresh():\n    return 0\n",
        "create fresh",
    )?;
    keep_fix(
        &repo,
        &base0,
        FixTrace {
            changed: &["fresh.py"],
            ..landed_fix(10, Some(b1), "fresh.py", &sha_new, now - 18_000, WRITER_A)
        },
    )?;
    let base1 = repo.base()?;
    let b2 = add_bug_row(&repo, "app.py", "b2", "assert True\n", now - 16_000)?;
    let sha_test = commit_file(
        &repo,
        "test_app.py",
        "def test_ok():\n    assert True\n",
        "only test",
    )?;
    keep_fix(
        &repo,
        &base1,
        FixTrace {
            changed: &["app.py", "test_app.py"],
            ..landed_fix(11, Some(b2), "app.py", &sha_test, now - 14_000, WRITER_B)
        },
    )?;
    let bug_new = add_bug_row(
        &repo,
        "fresh.py",
        "fresh bug",
        "from fresh import fresh\nassert fresh() == 1\n",
        now - 10_000,
    )?;
    open_proof(
        &repo,
        (20, bug_new),
        (
            "fresh.py",
            "fresh bug",
            "from fresh import fresh\nassert fresh() == 1\n",
        ),
        now - 9_000,
    )?;
    let bug_test = add_bug_row(&repo, "app.py", "test only", "assert False\n", now - 8_000)?;
    open_proof(
        &repo,
        (21, bug_test),
        ("app.py", "test only", "assert False\n"),
        now - 7_000,
    )?;
    assert!(repo.blame_due(&[])?.is_none());
    let rows = blame_rows(&repo)?;
    assert!(rows.contains(&json!({"bug": bug_new, "fix": 10, "seen": "open", "why": "moved"})));
    assert!(rows.contains(&json!({"bug": bug_test, "fix": 11, "seen": "open", "why": "tests"})));
    Ok(())
}

fn later_edit_merges() -> Result<()> {
    let dir = tempdir()?;
    let old = "def one():\n    return 1\n\n\ndef two():\n    return 2\n";
    let repo = py_repo(dir.path(), old)?;
    let base = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let first = add_bug_row(&repo, "app.py", "first", "assert True\n", now - 30_000)?;
    let sha = commit_file(&repo, "app.py", &old.replace("1", "99"), "fix")?;
    let fix = landed_fix(10, Some(first), "app.py", &sha, now - 25_000, WRITER_A);
    keep_fix(&repo, &base, fix)?;
    let later = old.replace("1", "99").replace("two", "three");
    commit_file(&repo, "app.py", &later, "later edit")?;
    let parent = format!("{sha}^");
    let limit = symbiote_engine::SOURCE_BYTES_MAX;
    let patch = repo.bytes(&["diff", &parent, &sha, "--", "app.py"], vec![], limit)?;
    let strict = repo.bytes(&["apply", "--reverse", "--check", "-"], patch, limit);
    assert!(strict.is_err());
    idle::prepare(&repo)?;
    let probe = "from app import one\nassert one() == 1\n";
    let bug = add_bug_row(&repo, "app.py", "one", probe, now - 10_000)?;
    open_proof(&repo, (20, bug), ("app.py", "one", probe), now - 9_000)?;
    let due = repo.blame_due(&[])?.context("expected merged blame")?;
    let body = String::from_utf8(fixture_bytes(due.snapshot.path().join("app.py"))?)?;
    assert_eq!(body, old.replace("two", "three"));
    drop(due);
    SPY.reset();
    assert!(matches!(run_one(&repo)?, Heard::Done));
    let row = json!({"bug": bug, "fix": 10, "seen": "pass", "why": Value::Null});
    assert_eq!(blame_rows(&repo)?, vec![row]);
    Ok(())
}

fn overlap_stays_open() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    commit_file(&repo, "a_util.py", "SIZE = 1\n", "util")?;
    let base = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let first = add_bug_row(&repo, "app.py", "first", "assert True\n", now - 30_000)?;
    fs::write(repo.root.join("a_util.py"), "SIZE = 2\n")?;
    repo.git(&["add", "-f", "--", "a_util.py"])?;
    let sha = commit_file(&repo, "app.py", "def one():\n    return 2\n", "fix both")?;
    let fix = landed_fix(10, Some(first), "app.py", &sha, now - 25_000, WRITER_A);
    let changed = &["a_util.py", "app.py"];
    keep_fix(&repo, &base, FixTrace { changed, ..fix })?;
    commit_file(&repo, "app.py", "def one():\n    return 3\n", "overlap")?;
    let bug = add_bug_row(&repo, "app.py", "one", "assert False\n", now - 10_000)?;
    open_proof(
        &repo,
        (20, bug),
        ("app.py", "one", "assert False\n"),
        now - 9_000,
    )?;
    assert!(repo.blame_due(&[])?.is_none());
    let row = json!({"bug": bug, "fix": 10, "seen": "open", "why": "moved"});
    assert_eq!(blame_rows(&repo)?, vec![row]);
    Ok(())
}

fn chunk_single_charge() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    commit_file(&repo, "other.py", "def other():\n    return 2\n", "other")?;
    let base1 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "other.py", "b1", "assert True\n", now - 25_000)?;
    let b2 = add_bug_row(&repo, "app.py", "b2", "assert True\n", now - 24_000)?;
    fs::write(dir.path().join("other.py"), "def other():\n    return 3\n")?;
    fs::write(dir.path().join("app.py"), "def one():\n    return 99\n")?;
    repo.git(&["add", "-f", "--", "other.py", "app.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "chunk"])?;
    let sha = repo.base()?.head;
    let both = &["other.py", "app.py"];
    keep_fix(
        &repo,
        &base1,
        FixTrace {
            changed: both,
            ..landed_fix(10, Some(b1), "other.py", &sha, now - 15_000, WRITER_A)
        },
    )?;
    keep_fix(
        &repo,
        &base1,
        FixTrace {
            changed: both,
            landed_under: Some(10),
            ..landed_fix(11, Some(b2), "app.py", &sha, now - 15_000, WRITER_B)
        },
    )?;
    idle::prepare(&repo)?;
    let probe = "from app import one\nassert one() == 1, 'one != 1'\n";
    let bug3 = add_bug_row(&repo, "app.py", "chunk reg", probe, now - 10_000)?;
    open_proof(
        &repo,
        (20, bug3),
        ("app.py", "chunk reg", probe),
        now - 9_000,
    )?;
    SPY.reset();
    let running = replay_lane::start(&SPY, &repo, &[])?.context("expected chunk member")?;
    assert_eq!(running.key(), Key::Blame(bug3, 11));
    assert!(matches!(finish(&repo, running)?, Heard::Done));
    assert!(replay_lane::start(&SPY, &repo, &[])?.is_none());
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug3, "fix": 11, "seen": "pass", "why": Value::Null})]
    );
    Ok(())
}

fn finished_bodies() -> Result<(String, String, String)> {
    let make_bug = |target: &str| {
        serde_json::to_string(&Bug {
            target: Some(target.into()),
            runtime: Some(Runtime::Python),
            harm: Some(Severity::High),
            ..Bug::default()
        })
    };
    let proof = Proof {
        claim: Claim {
            title: "old".into(),
            probe: "assert False\n".into(),
            severity: Some(Severity::High),
            ..Claim::default()
        },
        failure: "AssertionError".into(),
        judge_reasons: vec!["confirmed".into()],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let (app, other) = (make_bug("app.py")?, make_bug("other.py")?);
    assert!(!app.is_empty() && !other.is_empty());
    let body = json!({"step": {"repair": proof}, "attempts": {"retries": {}}}).to_string();
    assert!(!body.is_empty());
    Ok((app, other, body))
}

fn seed_finished_rows(
    repo: &Repo,
    base: &symbiote_engine::Base,
    count: u64,
    start_ms: u64,
) -> Result<()> {
    assert!(count > 256);
    assert!(start_ms > 0);
    let (app_bug, other_bug, proof_body) = finished_bodies()?;
    let bug_sql = "INSERT INTO line (kind, words, body, same, added_by, added_ms)
        VALUES ('bug', ?1, ?2, ?3, ?4, ?5)";
    let proof_sql = "INSERT INTO line (kind, parent, words, body, same, added_by, added_ms, run)
        VALUES ('proof', ?1, 'proof', ?2, ?3, ?4, ?5, ?6)";
    repo.store().change(|db| {
        for idx in 0..count {
            let (run_id, at_ms) = (100 + idx, start_ms + idx * 10);
            let (target, bug_body) = if idx % 2 == 0 {
                ("app.py", app_bug.as_str())
            } else {
                ("other.py", other_bug.as_str())
            };
            let same = format!("old-b-{idx}");
            db.execute(bug_sql, (&same, bug_body, &same, SYMBIOTE, at_ms))?;
            let bug_id = db.last_insert_rowid() as u64;
            let trace = json!({
                "version": 1, "harness_epoch": symbiote_core::HARNESS_EPOCH,
                "run": {"id": run_id, "base": base, "target": target, "bug": bug_id},
                "started_ms": at_ms + 1, "runtime": "python",
                "companions": [], "changed": []
            })
            .to_string();
            db.execute(
                "INSERT INTO run (id, record, written) VALUES (?1, ?2, ?3)",
                (run_id, trace, run_id + 10_000),
            )?;
            let psame = format!("old-p-{idx}");
            db.execute(
                proof_sql,
                (bug_id, &proof_body, &psame, SYMBIOTE, at_ms + 2, run_id),
            )?;
            if idx % 2 == 0 {
                db.execute(
                    "INSERT INTO blame (bug, fix, seen, why, done_ms)
                     VALUES (?1, 10, 'fail', NULL, ?2)",
                    (bug_id, at_ms + 3),
                )?;
            }
        }
        Ok(())
    })
}

fn past_scan_cap() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def keep_pos(n):\n    return max(n, 0)\n")?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 500_000)?;
    let sha1 = commit_file(
        &repo,
        "app.py",
        "def keep_pos(n):\n    return n - 1\n",
        "break keep_pos",
    )?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha1, now - 450_000, WRITER_A),
    )?;
    idle::prepare(&repo)?;
    let head_base = repo.base()?;
    seed_finished_rows(&repo, &head_base, 270, now - 400_000)?;
    let bug_open = add_bug_row(&repo, "app.py", "blank probe", " \n", now - 20_000)?;
    open_proof(
        &repo,
        (500, bug_open),
        ("app.py", "blank probe", " \n"),
        now - 19_000,
    )?;
    let probe = "from app import keep_pos\nassert keep_pos(5) == 5\n";
    let bug_due = add_bug_row(&repo, "app.py", "late due bug", probe, now - 10_000)?;
    open_proof(
        &repo,
        (501, bug_due),
        ("app.py", "late due bug", probe),
        now - 9_000,
    )?;
    SPY.reset();
    let running = replay_lane::start(&SPY, &repo, &[])?.context("did not reach bug past 256")?;
    assert_eq!(running.key(), Key::Blame(bug_due, 10));
    assert!(matches!(finish(&repo, running)?, Heard::Done));
    let seen_open = repo.read::<Value>(
        "SELECT json_object('seen', seen, 'why', why) FROM blame WHERE bug = ?1 AND fix = 10",
        [bug_open],
    )?;
    assert_eq!(seen_open, vec![json!({"seen": "open", "why": "gone"})]);
    let seen_due = repo.read::<Value>(
        "SELECT json_object('seen', seen, 'why', why) FROM blame WHERE bug = ?1 AND fix = 10",
        [bug_due],
    )?;
    assert_eq!(seen_due, vec![json!({"seen": "pass", "why": Value::Null})]);
    assert!(replay_lane::start(&SPY, &repo, &[])?.is_none());
    Ok(())
}

fn respects_check_room() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 20_000)?;
    let sha = commit_file(&repo, "app.py", "def one():\n    return 9\n", "break")?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha, now - 15_000, WRITER_A),
    )?;
    idle::prepare(&repo)?;
    let probe = "from app import one\nassert one() == 1, 'one != 1'\n";
    let bug2 = add_bug_row(&repo, "app.py", "reg", probe, now - 10_000)?;
    open_proof(&repo, (20, bug2), ("app.py", "reg", probe), now - 9_000)?;
    let home = SPY.reset();
    fs::create_dir_all(&home)?;
    fs::write(home.join("check-window.lock"), [1u8, 0u8])?;
    let Heard::Wait(_, error) = run_one(&repo)? else {
        bail!("expected BUSY when cap == 1");
    };
    assert_eq!(
        error.downcast_ref::<Unavailable>(),
        Some(&Unavailable::BUSY)
    );
    assert!(blame_rows(&repo)?.is_empty());
    fs::write(home.join("check-window.lock"), [3u8, 0u8])?;
    let waiter = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-0.lock"))?;
    waiter.lock()?;
    let place = CheckPlace {
        ticket: 1,
        bytes: 1024 * 1024 * 1024,
        is_running: false,
    };
    std::os::unix::fs::FileExt::write_all_at(&waiter, &place.save(), 0)?;
    let Heard::Wait(_, error) = run_one(&repo)? else {
        bail!("expected BUSY when a check is waiting");
    };
    assert_eq!(
        error.downcast_ref::<Unavailable>(),
        Some(&Unavailable::BUSY)
    );
    assert!(blame_rows(&repo)?.is_empty());
    drop(waiter);
    assert!(matches!(run_one(&repo)?, Heard::Done));
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug2, "fix": 10, "seen": "pass", "why": Value::Null})]
    );
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn stops_mid_test() -> Result<()> {
    let (dir, marker_dir) = (tempdir()?, tempdir()?);
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    let base0 = repo.base()?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 20_000)?;
    let sha = commit_file(&repo, "app.py", "def one():\n    return 9\n", "break")?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha, now - 15_000, WRITER_A),
    )?;
    idle::prepare(&repo)?;
    let started = marker_dir.path().join("started");
    let ended = marker_dir.path().join("ended");
    let slow = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(1000):\n    if Path({:?}).exists():\n        break\n\
             time.sleep(0.02)\nfrom app import one\nassert one() == 1\n",
        started.to_string_lossy(),
        ended.to_string_lossy()
    );
    let bug2 = add_bug_row(&repo, "app.py", "slow reg", &slow, now - 10_000)?;
    open_proof(
        &repo,
        (20, bug2),
        ("app.py", "slow reg", &slow),
        now - 9_000,
    )?;
    SPY.reset();
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            idle_lane::keep(&SPY, (&repo, None), || is_over.load(Ordering::SeqCst));
        });
        let check = (|| -> Result<()> {
            idle::until("blame started", || started.exists() && SPY.is_left())?;
            fs::remove_file(&started)?;
            let paused = Instant::now();
            repo.pause(true)?;
            idle::until("copy dropped on pause", || !SPY.is_left())?;
            assert!(paused.elapsed() < ENDED_MAX, "pause waited for blame");
            fs::write(&ended, "")?;
            std::thread::sleep(Duration::from_millis(250));
            fs::remove_file(&ended)?;
            repo.pause(false)?;
            idle::until("blame restarted", || started.exists() && SPY.is_left())?;
            Ok(())
        })();
        let stopping = Instant::now();
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        assert!(stopping.elapsed() < ENDED_MAX, "stop waited for blame");
        check?;
        idle::until("copy dropped on stop", || !SPY.is_left())?;
        fs::write(&ended, "")?;
        assert!(blame_rows(&repo)?.is_empty(), "cancelled blame wrote row");
        Ok(())
    })
}

fn blame_before_replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    let base0 = repo.base()?;
    idle::prepare(&repo)?;
    let draft = whole(&repo.root, edits(&[["app.py", "return 1", "return 9"]]))?;
    let now = symbiote_engine::now_ms()?;
    let b1 = add_bug_row(&repo, "app.py", "b1", "assert True\n", now - 20_000)?;
    let sha = commit_file(&repo, "app.py", "def one():\n    return 9\n", "break")?;
    keep_fix(
        &repo,
        &base0,
        landed_fix(10, Some(b1), "app.py", &sha, now - 15_000, WRITER_A),
    )?;
    let draft_json = serde_json::to_string(&draft)?;
    repo.write(
        "UPDATE run SET proof = json_set(proof, '$.candidate.edit', json(?1)) WHERE id = 10",
        [&draft_json],
    )?;
    repo.write(
        "INSERT INTO replay (run, at_ms, nr, bug, target, reason, test, draft)
         VALUES (10, ?1, 0, ?2, 'app.py', 'rejected', 'assert True\n', ?3)",
        (now - 18_000, b1, &draft_json),
    )?;
    idle::prepare(&repo)?;
    let probe = "from app import one\nassert one() == 1, 'one != 1'\n";
    let bug2 = add_bug_row(&repo, "app.py", "reg", probe, now - 10_000)?;
    open_proof(&repo, (20, bug2), ("app.py", "reg", probe), now - 9_000)?;
    SPY.reset();
    SPY.panic_next.store(true, Ordering::SeqCst);
    let mut panicked = replay_lane::start(&SPY, &repo, &[])?.context("expected blame first")?;
    assert_eq!(panicked.key(), Key::Blame(bug2, 10));
    let mut settled_err = false;
    for _ in 0..POLLS_MAX {
        match panicked.hear(&repo) {
            Ok(Heard::Busy) => std::thread::sleep(POLL),
            Err(_) => {
                settled_err = true;
                break;
            }
            Ok(_) => bail!("expected panic error"),
        }
    }
    assert!(settled_err);
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug2, "fix": 10, "seen": "open", "why": "error"})]
    );
    let next = replay_lane::start(&SPY, &repo, &[])?.context("expected replay after blame")?;
    assert!(matches!(next.key(), Key::Replay(10, _, 0)));
    assert!(matches!(finish(&repo, next)?, Heard::Done));
    Ok(())
}

fn reload_v16() -> Result<()> {
    let dir = tempdir()?;
    let repo = py_repo(dir.path(), "def one():\n    return 1\n")?;
    repo.store().change(|db| {
        db.execute_batch(
            "DROP TABLE blame; DROP TABLE merge_seen; DROP TABLE review_again; DROP TABLE draft;",
        )?;
        let gone: u64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'
             AND name IN ('blame', 'merge_seen', 'review_again', 'draft')",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(gone, 0);
        Ok(())
    })?;
    let version = repo.read::<u32>("SELECT json(user_version) FROM pragma_user_version", [])?;
    assert_eq!(version, vec![16]);
    let tables = repo.read::<u64>(
        "SELECT json(count(*)) FROM sqlite_master WHERE type = 'table'
         AND name IN ('blame', 'merge_seen', 'review_again', 'draft')",
        [],
    )?;
    assert_eq!(tables, vec![4]);
    let indexes = repo.read::<u64>(
        "SELECT json(count(*)) FROM sqlite_master WHERE type = 'index'
         AND name IN ('blame_pass', 'draft_at')",
        [],
    )?;
    assert_eq!(indexes, vec![2]);
    assert!(repo.blame_due(&[])?.is_none());
    let now = symbiote_engine::now_ms()?;
    let bug = add_bug_row(&repo, "app.py", "uniq", "assert False\n", now - 5_000)?;
    let base = repo.base()?;
    keep_fix(
        &repo,
        &base,
        landed_fix(1, None, "app.py", &base.head, now - 10_000, WRITER_A),
    )?;
    check_draft_table(&repo)?;
    keep_fix(
        &repo,
        &base,
        landed_fix(2, None, "app.py", &base.head, now - 9_000, WRITER_B),
    )?;
    repo.write(
        "INSERT OR IGNORE INTO blame (bug, fix, seen, why, done_ms)
         VALUES (?1, 1, 'pass', NULL, ?2)",
        (bug, now),
    )?;
    repo.write(
        "INSERT OR IGNORE INTO blame (bug, fix, seen, why, done_ms)
         VALUES (?1, 2, 'pass', NULL, ?2)",
        (bug, now),
    )?;
    assert_eq!(
        blame_rows(&repo)?,
        vec![json!({"bug": bug, "fix": 1, "seen": "pass", "why": Value::Null})]
    );
    Ok(())
}

fn check_draft_table(repo: &Repo) -> Result<()> {
    assert_eq!(
        repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (1, 1000, '{\"round\":0,\"held\":0}')",
            [],
        )?,
        1
    );
    assert!(
        repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (1, 0, '{}')",
            [],
        )
        .is_err()
    );
    assert!(
        repo.write(
            "INSERT INTO draft (run, at_ms, told) VALUES (1, 1001, '[]')",
            [],
        )
        .is_err()
    );
    Ok(())
}
