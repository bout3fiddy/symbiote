mod budget;
mod isolation;
mod pressure;
mod source;
mod verdict;

pub(super) use budget::budget;
pub(super) use isolation::isolation;
pub(super) use pressure::pressure;
pub(super) use source::source;
pub(super) use verdict::verdict;

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use symbiote_core::schedule::{Pool, Slot};
use symbiote_core::{Candidate, Claim, Edit, Proof, Severity};
use symbiote_engine::process::Ran;
use symbiote_engine::shadow::{Observer, ShadowSignal, VerifiedEvent, channel as shadow_channel};
use symbiote_providers::shadow::{self as shadow_lane, Heard as ShadowHeard, ShadowStop};

pub(super) const TEST_FAIL_CONSTANT: &str =
    "from clamp import clamp\nactual = clamp(5, 5)\nassert actual == 5, f'{actual} != 5'\n";
pub(super) const TEST_PASS_ALWAYS: &str = "assert 1 == 1\n";
pub(super) const POLL: Duration = Duration::from_millis(20);
pub(super) const POLLS_MAX: usize = 500;
pub(super) const MODE_NORMAL: usize = 0;
pub(super) const MODE_SHORT: usize = 1;
pub(super) const MODE_KILL_FOREGROUND: usize = 2;
pub(super) const MODE_STUCK_COPY: usize = 3;
pub(super) const MODE_FAIL_DROP: usize = 4;
pub(super) const MODE_LOW_FREE_FINISH: usize = 5;
pub(super) const MODE_FAST_SHADOW: usize = 6;

pub(super) struct Spy {
    tag: &'static str,
    mode: AtomicUsize,
    epoch: AtomicUsize,
    check_calls: AtomicUsize,
    saw_check: AtomicBool,
    saw_idle: AtomicBool,
    saw_end: AtomicBool,
    last_secs: AtomicU64,
    active: AtomicUsize,
    max_active: AtomicUsize,
    room_bytes: AtomicU64,
    free_bytes: AtomicU64,
    end_marker: AtomicBool,
    stuck_copy: AtomicU64,
}

impl Spy {
    pub(super) const fn new(tag: &'static str) -> Self {
        Self {
            tag,
            mode: AtomicUsize::new(MODE_NORMAL),
            epoch: AtomicUsize::new(0),
            check_calls: AtomicUsize::new(0),
            saw_check: AtomicBool::new(false),
            saw_idle: AtomicBool::new(false),
            saw_end: AtomicBool::new(false),
            last_secs: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            room_bytes: AtomicU64::new(16 * 1024 * 1024 * 1024),
            free_bytes: AtomicU64::new(16 * 1024 * 1024 * 1024),
            end_marker: AtomicBool::new(false),
            stuck_copy: AtomicU64::new(0),
        }
    }

    pub(super) fn reset(&self, mode: usize) -> PathBuf {
        self.mode.store(mode, Ordering::SeqCst);
        self.check_calls.store(0, Ordering::SeqCst);
        self.saw_check.store(false, Ordering::SeqCst);
        self.saw_idle.store(false, Ordering::SeqCst);
        self.saw_end.store(false, Ordering::SeqCst);
        self.last_secs.store(0, Ordering::SeqCst);
        self.active.store(0, Ordering::SeqCst);
        self.max_active.store(0, Ordering::SeqCst);
        self.room_bytes
            .store(16 * 1024 * 1024 * 1024, Ordering::SeqCst);
        self.free_bytes
            .store(16 * 1024 * 1024 * 1024, Ordering::SeqCst);
        self.end_marker.store(false, Ordering::SeqCst);
        self.stuck_copy.store(0, Ordering::SeqCst);
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let home = std::env::temp_dir().join(format!(
            "symbiote-{}-shadow-{}-{epoch}",
            std::process::id(),
            self.tag
        ));
        assert!(home.is_absolute());
        assert_eq!(self.check_calls.load(Ordering::SeqCst), 0);
        home
    }

    pub(super) fn home_path(&self) -> PathBuf {
        let epoch = self.epoch.load(Ordering::SeqCst);
        assert!(epoch > 0);
        let home = std::env::temp_dir().join(format!(
            "symbiote-{}-shadow-{}-{epoch}",
            std::process::id(),
            self.tag
        ));
        assert!(home.is_absolute());
        home
    }

    fn handle_check(
        &self,
        mode: usize,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<Ran> {
        self.check_calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(parsed) = args[3].parse::<u64>() {
            self.last_secs.store(parsed, Ordering::SeqCst);
        }
        if mode == MODE_KILL_FOREGROUND && args[3].parse::<u64>().unwrap_or(0) > 10 {
            self.end_marker.store(true, Ordering::SeqCst);
            let fault = b"symbiote:started\nSYMBIOTE_FAULT=killed\n".as_slice();
            return Ok(Ran {
                code: 137,
                head: fault.to_vec(),
                tail: vec![],
                size: fault.len(),
            });
        }
        if mode == MODE_SHORT {
            let patch = "python3 -c 'from pathlib import Path; \
                p=Path(\".symbiote-run.py\"); \
                p.write_text(p.read_text()\
                .replace(\"CHECK_SECS = 10\",\"CHECK_SECS = 1\",1)\
                .replace(\"PROBE_SECS = 10\",\"PROBE_SECS = 1\",1))\
                '; exec python3 .symbiote-run.py";
            let rewritten = args[args.len() - 1].replace("exec python3 .symbiote-run.py", patch);
            let mut patched: Vec<&str> = args[..args.len() - 1].to_vec();
            patched.push(&rewritten);
            return FOLDERS.call(&patched, input, kept, secs);
        }
        if mode == MODE_LOW_FREE_FINISH {
            self.free_bytes.store(64 * 1024 * 1024, Ordering::SeqCst);
        }
        if mode == MODE_FAST_SHADOW {
            let head = b"symbiote:started\nSYMBIOTE_RESULT={\"stopped\":null,\"checks\":true,\
                \"probes\":[],\"extra\":[[{\"code\":0,\"output\":\"SYMBIOTE_PASS\\n\"},\
                {\"code\":0,\"output\":\"SYMBIOTE_PASS\\n\"},\
                {\"code\":0,\"output\":\"SYMBIOTE_PASS\\n\"}]],\"timings\":[],\"guards\":[]}\n"
                .to_vec();
            let size = head.len();
            return Ok(Ran {
                code: 0,
                head,
                tail: vec![],
                size,
            });
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

impl Machine for Spy {
    fn check_home(&self) -> Result<PathBuf> {
        let home = self.home_path();
        fs::create_dir_all(&home)?;
        assert!(home.is_dir());
        assert!(home.is_absolute());
        Ok(home)
    }

    fn check_room(&self) -> (u64, u64) {
        let limit = self.room_bytes.load(Ordering::SeqCst);
        let free = self.free_bytes.load(Ordering::SeqCst);
        assert!(limit > 0);
        assert!(self.epoch.load(Ordering::SeqCst) > 0);
        (free, limit)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        let mode = self.mode.load(Ordering::SeqCst);
        if args[0] == "check" {
            self.saw_check.store(true, Ordering::SeqCst);
        }
        if args[0] == "idle" {
            self.saw_idle.store(true, Ordering::SeqCst);
        }
        if args[0] == "end" {
            self.saw_end.store(true, Ordering::SeqCst);
            self.end_marker.store(true, Ordering::SeqCst);
            let home = self.home_path();
            let _ = fs::write(home.join("ended"), "1");
            return Ok(Ran {
                code: 0,
                head: vec![],
                tail: vec![],
                size: 0,
            });
        }
        if mode == MODE_FAIL_DROP && args[0] == "drop" && !args[1].starts_with("base-") {
            anyhow::bail!("simulated copy drop failure");
        }
        if mode == MODE_STUCK_COPY && args == ["list"] {
            let mut out = FOLDERS.call(args, input, kept, secs)?;
            let stuck_id = self.stuck_copy.load(Ordering::SeqCst);
            if stuck_id > 0 {
                let extra = format!("temp-stuck-{stuck_id}\n");
                out.head.extend_from_slice(extra.as_bytes());
                out.size = out.head.len();
            }
            return Ok(out);
        }
        if mode == MODE_STUCK_COPY && args[0] == "drop" && args[1].starts_with("temp-stuck-") {
            return Ok(Ran {
                code: 0,
                head: vec![],
                tail: vec![],
                size: 0,
            });
        }
        if let ["from", _, _] = args {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now, Ordering::SeqCst);
            if mode == MODE_FAST_SHADOW {
                return Ok(empty_ran());
            }
        }
        if args[0] == "drop" && !args[1].starts_with("base-") {
            let prev = self.active.load(Ordering::SeqCst);
            if prev > 0 {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
            if mode == MODE_FAST_SHADOW {
                return Ok(empty_ran());
            }
        }
        if args[0] == "check" {
            return self.handle_check(mode, args, input, kept, secs);
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

fn empty_ran() -> Ran {
    let ran = Ran {
        code: 0,
        head: vec![],
        tail: vec![],
        size: 0,
    };
    assert_eq!(ran.code, 0);
    assert_eq!(ran.size, 0);
    ran
}

pub(super) fn seed_check_spell(repo: &Repo, ended_ms: u64, busy_ms: u64, slot: Slot) -> Result<()> {
    assert!(ended_ms > 0);
    let sql = "INSERT INTO spell (ended_ms, slot, pool, busy_ms, units)
               VALUES (?1, ?2, ?3, ?4, 0)";
    let saved = repo.write(sql, (ended_ms, slot as u8, Pool::Checks as u8, busy_ms))?;
    assert_eq!(saved, 1);
    Ok(())
}

pub(super) fn add_bug(repo: &Repo, target: &str, runtime: Runtime, probe: &str) -> Result<u64> {
    add_bug_named(repo, target, runtime, &format!("bug on {target}"), probe)
}

pub(super) fn add_bug_named(
    repo: &Repo,
    target: &str,
    runtime: Runtime,
    title: &str,
    probe: &str,
) -> Result<u64> {
    assert!(!target.is_empty());
    assert!(!title.is_empty());
    let claim = json!({
        "title": title,
        "severity": "high",
        "probe": probe,
        "claim": "invariant must hold"
    });
    let bug = Bug {
        target: Some(target.into()),
        runtime: Some(runtime),
        claim: Some(serde_json::from_value(claim)?),
        ..Bug::default()
    };
    let id = repo.add_row(&bug.draft())?;
    assert!(id > 0);
    Ok(id)
}

pub(super) fn seed_run_with_review(
    repo: &Repo,
    (run_id, bug_id, target): (u64, u64, &str),
    (review_ms, result, departed): (u64, &str, Value),
) -> Result<()> {
    assert!(run_id > 0 && bug_id > 0);
    let base = repo.base()?;
    let record = json!({
        "version": 1,
        "run": {
            "id": run_id,
            "base": base,
            "target": target,
            "bug": bug_id
        },
        "started_ms": review_ms.saturating_sub(1000),
        "finished_ms": review_ms + 50,
        "runtime": "python",
        "companions": [],
        "changed": [target],
        "title": format!("bug on {target}"),
        "stages": [{
            "action": "review",
            "started_ms": review_ms,
            "duration_ms": 50,
            "result": result,
            "meter": {"checks": [], "replays": [], "reason": "regression"}
        }],
        "departed": departed,
        "outcome": "rejected"
    });
    keep(repo, &record)?;
    assert_eq!(repo.inspect(run_id, false)?["run"]["id"], json!(run_id));
    Ok(())
}

pub(super) fn insert_replay_row(
    repo: &Repo,
    (run_id, at_ms, nr, bug_id): (u64, u64, usize, u64),
    (target, reason, test, draft): (&str, &str, Option<&str>, Option<&str>),
) -> Result<()> {
    assert!(run_id > 0 && at_ms > 0);
    let sql = "INSERT INTO replay
        (run, at_ms, nr, bug, target, reason, test, draft, done_ms)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
    let done_ms = draft.is_none().then_some(at_ms + 10);
    let saved = repo.write(
        sql,
        (
            run_id, at_ms, nr as i64, bug_id, target, reason, test, draft, done_ms,
        ),
    )?;
    assert_eq!(saved, 1);
    Ok(())
}

pub(super) fn make_candidate(target: &str, probe: &str, edit: Edit) -> Candidate {
    assert!(!target.is_empty());
    assert!(!probe.is_empty());
    Candidate {
        proof: Proof {
            claim: Claim {
                title: format!("bug on {target}"),
                probe: probe.into(),
                severity: Some(Severity::High),
                ..Claim::default()
            },
            failure: "AssertionError: bad".into(),
            judge_reasons: vec![],
            ways: vec![],
            update: None,
            rest: vec![],
        },
        edit,
    }
}

pub(super) fn shadow_rows(repo: &Repo) -> Result<Vec<Value>> {
    let sql = "SELECT json_object(
            'epoch', epoch, 'run', run, 'verify_ms', verify_ms, 'seat', seat, 'width', width,
            'member', member, 'bug', bug, 'target', target, 'replay_target', replay_target,
            'recipe_sha', recipe_sha, 'replay_recipe_sha', replay_recipe_sha,
            'prior_run', prior_run, 'at_ms', at_ms, 'prior_seat', prior_seat,
            'test_sha', test_sha, 'reason', reason, 'grade', grade, 'severity', severity,
            'review_ms', review_ms, 'verdict', verdict, 'next_reason', next_reason,
            'review_duration_ms', review_duration_ms, 'review_nano_usd', review_nano_usd,
            'state', state, 'outcome', outcome, 'duration_ms', duration_ms,
            'why', why, 'ambiguity', ambiguity
        ) FROM shadow_review ORDER BY run, verify_ms, seat";
    let rows = repo.read(sql, [])?;
    assert!(rows.len() <= 256);
    Ok(rows)
}

pub(super) fn window_rows(repo: &Repo) -> Result<Vec<Value>> {
    let sql = "SELECT json_object(
            'id', id, 'opened_ms', opened_ms, 'closed_ms', closed_ms, 'invalid', invalid,
            'overflow', overflow, 'oversize', oversize, 'disconnected', disconnected,
            'lost', lost
        ) FROM shadow_window ORDER BY id";
    let rows = repo.read(sql, [])?;
    assert!(rows.len() <= 256);
    Ok(rows)
}

pub(super) fn wait_shadow(running: &mut shadow_lane::Shadow) -> Result<ShadowHeard> {
    for _ in 0..POLLS_MAX {
        match running.hear()? {
            ShadowHeard::Busy => std::thread::sleep(POLL),
            done => return Ok(done),
        }
    }
    bail!("shadow did not finish in time")
}

pub(super) fn ready_signal() -> Arc<ShadowSignal> {
    let signal = Arc::new(ShadowSignal::new());
    signal.mark_ready();
    assert!(signal.is_ready());
    signal
}

pub(super) fn run_one_shadow(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
) -> Result<ShadowHeard> {
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let Some(mut running) = shadow_lane::start(machine, repo, signal, stop)? else {
        return Ok(ShadowHeard::Idle);
    };
    wait_shadow(&mut running)
}

pub(super) fn setup_observer(repo: &Repo) -> (Repo, Observer) {
    assert!(repo.state_dir.is_absolute());
    let (sender, observer) = shadow_channel(repo.state_dir.clone());
    let observed = repo.with_shadow(sender);
    assert_eq!(observed.state_dir, repo.state_dir);
    (observed, observer)
}

pub(super) fn verified_event(
    repo: &Repo,
    plan: &Plan,
    (run, verify_ms): (u64, u64),
    candidate: Candidate,
) -> VerifiedEvent {
    assert!(run > 0 && verify_ms > 0);
    assert_eq!(plan.base.head.len(), 40);
    let _ = repo;
    VerifiedEvent {
        run,
        verify_ms,
        base: plan.base.clone(),
        target: plan.target.clone(),
        runtime: plan.recipe.runtime,
        recipe: plan.recipe.clone(),
        candidate,
    }
}
