use super::*;
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use symbiote_core::schedule::{CheckPlace, Slot};
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::shadow::{SHADOW_EVENT_BYTES_MAX, SHADOW_QUEUE_MAX, ShadowEvent};
use symbiote_engine::{Event, LEASE_WAIT, Lease, Workers};
use symbiote_providers::budget::Pace;
use symbiote_providers::github;
use symbiote_providers::idle::{self as idle_lane, ShadowControl};
use symbiote_providers::machine::{
    ShadowLease, ShadowTurn, check_slots, try_shadow_lease, try_shadow_place, waiting_check_tickets,
};
use symbiote_providers::sandbox::Local;
use symbiote_providers::shadow::ShadowStop;
use symbiote_service::{Host, Settings};

static SPY: Spy = Spy::new("isolation");

pub(in crate::fixture) fn isolation() -> Result<()> {
    together_excludes_shadow().context("together excludes shadow from Crowded")?;
    atomic_release_shadow_turn().context("atomic release_shadow_turn ordering")?;
    marker_clear_failure_and_drop_fallback().context("marker clear failure and drop fallback")?;
    racing_scanner_and_error_isolation().context("racing scanner and shadow error isolation")?;
    bidirectional_takeover_drains_shadow().context("bidirectional takeover drains shadow")?;
    takeover_waits_for_outgoing_observer().context("takeover waits for outgoing observer")?;
    idle_lane_ordering().context("idle lane priority order")?;
    busy_sqlite_and_drops().context("busy sqlite and dropped events")?;
    live_round_capture().context("live round capture and unchanged standings")?;
    cascades_and_v16_takeover().context("cascades and v16 old-new-old-new takeover")
}

fn together_excludes_shadow() -> Result<()> {
    let (dir, marker_dir) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 3_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    let home = SPY.reset(MODE_KILL_FOREGROUND);
    fs::create_dir_all(&home)?;
    let window = home.join("check-window.lock");
    fs::write(&window, [4u8, 0u8])?;
    let (started, release) = (
        marker_dir.path().join("started"),
        marker_dir.path().join("release"),
    );
    let hold_test = hold_script(&started, &release);
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&hold_test), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 1000),
        cand.clone(),
    ))));
    obs.step(now - 900);
    let slots_before = check_slots(&SPY, &repo.project())?;
    let signal = ready_signal();
    signal.publish(0, false);
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let mut running = symbiote_providers::shadow::start(&SPY, &repo, &signal, stop)?
        .context("shadow did not start")?;
    idle::until("shadow running", || started.exists())?;
    assert_eq!(check_slots(&SPY, &repo.project())?, slots_before);
    SPY.end_marker.store(false, Ordering::SeqCst);
    let snapshot = repo.snapshot(&plan)?;
    let fg_err = symbiote_providers::check_sandbox(
        &mut Local(&SPY, || SPY.end_marker.load(Ordering::SeqCst)),
        &Step::Prove(cand.proof.claim.clone()),
        &plan,
        &snapshot,
        &mut Sheet::default(),
    );
    assert!(fg_err.is_err());
    assert!(SPY.end_marker.load(Ordering::SeqCst));
    assert_eq!(fixture_bytes(&window)?, vec![4u8, 0u8]);
    fs::write(&release, "1")?;
    wait_shadow(&mut running)?;
    assert_eq!(
        fixture_bytes(home.join("check-shadow.lock"))?,
        vec![u8::MAX]
    );
    verify_real_crowded_lowers_cap(&home, &window, &plan, &snapshot, cand.proof.claim)?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn hold_script(started: &Path, release: &Path) -> String {
    assert!(started.is_absolute() && release.is_absolute());
    let script = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(500):\n    if Path({:?}).exists():\n        break\n    time.sleep(0.02)\n\
         assert True\n",
        started.to_string_lossy(),
        release.to_string_lossy()
    );
    assert!(!script.is_empty());
    script
}

fn verify_real_crowded_lowers_cap(
    home: &Path,
    window: &Path,
    plan: &Plan,
    snapshot: &Snapshot,
    claim: Claim,
) -> Result<()> {
    let other_file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-1.lock"))?;
    other_file.write_all_at(
        &CheckPlace {
            ticket: 5,
            bytes: 512 * 1024 * 1024,
            is_running: true,
        }
        .save(),
        0,
    )?;
    let _other_lock = symbiote_engine::Lease::of(other_file)?.context("fg peer")?;
    SPY.end_marker.store(false, Ordering::SeqCst);
    let fg_err = symbiote_providers::check_sandbox(
        &mut Local(&SPY, || SPY.end_marker.load(Ordering::SeqCst)),
        &Step::Prove(claim),
        plan,
        snapshot,
        &mut Sheet::default(),
    );
    assert!(fg_err.is_err());
    assert!(SPY.end_marker.load(Ordering::SeqCst));
    assert_eq!(fixture_bytes(window)?[0], 1u8);
    Ok(())
}

fn idle_lane_ordering() -> Result<()> {
    let (dir, folder) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 3_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(TEST_PASS_ALWAYS), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let log = folder.path().join("idle.log");
    fs::write(folder.path().join("idle"), "echo ran >>idle.log\n")?;
    idle::set(&repo, folder.path(), "sh idle")?;
    let last = repo.state_dir.join("idle-turn");
    fs::write(&last, "")?;
    let home = SPY.reset(MODE_NORMAL);
    let signal = ready_signal();
    signal.publish(0, false);
    let is_over = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let control = ShadowControl {
            signal: signal.clone(),
            stop: ShadowStop::from_flag(is_over.clone()),
            done: done_flag.clone(),
        };
        let keeper = scope.spawn(|| {
            idle_lane::keep_with_shadow(&SPY, (&repo, None), Some(control), || {
                is_over.load(Ordering::SeqCst)
            });
        });
        let done = idle::until("shadow ran before non-hourly idle", || {
            shadow_rows(&repo)
                .ok()
                .and_then(|rows| rows.first().cloned())
                .is_some_and(|r| r["state"] == json!("done"))
        });
        is_over.store(true, Ordering::SeqCst);
        keeper.join().expect("keeper panicked");
        done
    })?;
    assert!(done_flag.load(Ordering::Acquire));
    assert!(!log.exists(), "non-hourly idle ran before shadow");
    assert!(!SPY.saw_idle.load(Ordering::SeqCst));
    assert!(SPY.max_active.load(Ordering::SeqCst) <= 1);
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn busy_sqlite_and_drops() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    obs.step(now - 4000);
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    repo.store().change(|_| {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            &repo,
            &plan,
            (1, now - 3000),
            cand.clone(),
        ))));
        assert!(obs.step(now - 2900));
        Ok(())
    })?;
    obs.step(now - 2800);
    let win = &window_rows(&repo)?[0];
    assert!(win["lost"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(win["invalid"], json!("dropped"));
    let mut huge_cand = cand.clone();
    huge_cand.proof.claim.probe = "x".repeat(SHADOW_EVENT_BYTES_MAX + 128);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 2000),
        huge_cand,
    ))));
    for i in 0..(SHADOW_QUEUE_MAX + 3) {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            &repo,
            &plan,
            (1, now - 1500 + i as u64),
            cand.clone(),
        ))));
    }
    obs.step(now - 1000);
    let win = &window_rows(&repo)?[0];
    assert_eq!(win["oversize"], json!(1));
    assert_eq!(win["overflow"], json!(3));
    let (dead_tx, dead_rx) = shadow_channel(repo.state_dir.clone());
    drop(dead_rx);
    dead_tx.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 500),
        cand,
    ))));
    assert_eq!(dead_tx.counters().take()[2], 1);
    Ok(())
}

fn live_round_capture() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let base_repo = init(dir.path(), case)?;
    let (sender, mut obs) = shadow_channel(base_repo.state_dir.clone());
    let repo = base_repo.with_shadow(sender);
    pair::waiting(&repo, case)?;
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut team = Team {
        model: rebase::gates::Limited(script::Script::new(case), false),
        sandbox: Disposable::new(case)?,
    };
    let run = ctl.round(&mut team)?.context("missing round")?;
    assert_eq!(run.outcome, Outcome::Ready);
    obs.step(symbiote_engine::now_ms()?);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["why"], json!("no_prior_review"));
    assert_eq!(rows[0]["verdict"], json!("approved"));
    assert!(rows[0]["review_duration_ms"].is_u64());
    Ok(())
}

fn cascades_and_v16_takeover() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    let old_tables = repo.read::<u64>(
        "SELECT json(count(*)) FROM sqlite_master
         WHERE type = 'table' AND name IN ('shadow_window', 'shadow_review')",
        [],
    )?;
    assert_eq!(old_tables, vec![0], "store() created shadow tables");
    let standings_before = repo.report(1)?["standings"].clone();
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
    )?;
    let (sender, mut obs1) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 2000),
        cand.clone(),
    ))));
    obs1.step(now - 1900);
    drop(obs1);
    let version = repo.read::<u32>("SELECT json(user_version) FROM pragma_user_version", [])?;
    assert_eq!(version, vec![16]);
    assert_eq!(shadow_rows(&repo)?.len(), 1);
    assert_eq!(repo.report(1)?["standings"], standings_before);
    repo.write("DELETE FROM replay WHERE run = 1", [])?;
    assert!(shadow_rows(&repo)?.is_empty(), "replay cascade failed");
    let (sender2, mut obs2) = shadow_channel(repo.state_dir.clone());
    obs2.step(now - 1000);
    let windows = window_rows(&repo)?;
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["invalid"], json!("abandoned"));
    assert!(windows[0]["closed_ms"].is_u64());
    assert!(windows[1]["closed_ms"].is_null());
    sender2.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 500),
        cand,
    ))));
    obs2.step(now - 400);
    assert_eq!(shadow_rows(&repo)?.len(), 1);
    repo.write("DELETE FROM stage WHERE run = 1", [])?;
    repo.write("DELETE FROM line WHERE run = 1", [])?;
    repo.write("DELETE FROM run WHERE id = 1", [])?;
    assert!(shadow_rows(&repo)?.is_empty(), "run cascade failed");
    Ok(())
}

fn racing_scanner_and_error_isolation() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let snapshot = repo.snapshot(&plan)?;
    let claim = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?)
        .proof
        .claim;
    let claim2 = claim.clone();
    let home = SPY.reset(MODE_KILL_FOREGROUND);
    fs::create_dir_all(&home)?;
    let window = home.join("check-window.lock");
    fs::write(&window, [4u8, 0u8])?;
    let stale = CheckPlace {
        ticket: 99,
        bytes: 512 * 1024 * 1024,
        is_running: true,
    };
    fs::write(home.join("check-1.lock"), stale.save())?;
    let stop_scan = Arc::new(AtomicBool::new(false));
    let flag = stop_scan.clone();
    let scanner = std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            let _ = waiting_check_tickets(&SPY);
        }
    });
    for _ in 0..4 {
        let _ = symbiote_providers::check_sandbox(
            &mut Local(&SPY, || false),
            &Step::Prove(claim.clone()),
            &plan,
            &snapshot,
            &mut Sheet::default(),
        );
    }
    stop_scan.store(true, Ordering::SeqCst);
    scanner.join().expect("scanner panicked");
    assert_eq!(fixture_bytes(&window)?, vec![4u8, 0u8]);
    fs::create_dir_all(home.join("check-shadow.lock"))?;
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    let res = symbiote_providers::check_sandbox(
        &mut Local(&SPY, || false),
        &Step::Prove(claim),
        &plan,
        &snapshot,
        &mut Sheet::default(),
    );
    assert!(res.is_ok(), "shadow lock dir failed foreground check");
    verify_shadow_headroom_neutrality(&home, &window, &plan, &snapshot, claim2)?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn verify_shadow_headroom_neutrality(
    home: &Path,
    window: &Path,
    plan: &Plan,
    snapshot: &Snapshot,
    claim: Claim,
) -> Result<()> {
    let _ = fs::remove_dir_all(home.join("check-shadow.lock"));
    fs::write(window, [2u8, 3u8])?;
    let shadow_lease = try_shadow_lease(&SPY)?.context("shadow lease")?;
    shadow_lease.try_clone_file()?.write_all_at(&[1u8], 0)?;
    let slot_file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-1.lock"))?;
    slot_file.write_all_at(
        &CheckPlace {
            ticket: 7,
            bytes: 256 * 1024 * 1024,
            is_running: true,
        }
        .save(),
        0,
    )?;
    let _slot_lease = symbiote_engine::Lease::of(slot_file)?.context("shadow slot")?;
    SPY.mode.store(MODE_LOW_FREE_FINISH, Ordering::SeqCst);
    SPY.free_bytes
        .store(16 * 1024 * 1024 * 1024, Ordering::SeqCst);
    let res = symbiote_providers::check_sandbox(
        &mut Local(&SPY, || false),
        &Step::Prove(claim.clone()),
        plan,
        snapshot,
        &mut Sheet::default(),
    );
    assert!(res.is_ok());
    assert_eq!(fixture_bytes(window)?, vec![2u8, 3u8]);
    drop(_slot_lease);
    drop(shadow_lease);
    SPY.free_bytes
        .store(16 * 1024 * 1024 * 1024, Ordering::SeqCst);
    let res2 = symbiote_providers::check_sandbox(
        &mut Local(&SPY, || false),
        &Step::Prove(claim),
        plan,
        snapshot,
        &mut Sheet::default(),
    );
    assert!(res2.is_ok());
    assert_eq!(fixture_bytes(window)?, vec![2u8, 0u8]);
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    Ok(())
}

fn assert_all_slots_free(home: &Path) -> Result<()> {
    assert!(home.is_dir());
    let turns = symbiote_engine::check_turns()?;
    for place in 0..turns {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(home.join(format!("check-{place}.lock")))?;
        assert!(
            symbiote_engine::Lease::of(file)?.is_some(),
            "surviving shadow slot {place} after takeover drain"
        );
    }
    Ok(())
}

fn watch_window_marker_loop(home: &Path, turns: usize, stop: &AtomicBool) -> Result<()> {
    let win = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-window.lock"))?;
    let shadow = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-shadow.lock"))?;
    let mut slots = Vec::with_capacity(turns);
    for place in 0..turns {
        slots.push(
            File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(home.join(format!("check-{place}.lock")))?,
        );
    }
    while !stop.load(Ordering::Relaxed) {
        win.lock()?;
        if shadow.try_lock().is_err() {
            let mut raw = [u8::MAX; 1];
            let count = shadow.read_at(&mut raw, 0)?;
            let marker = (count == 1 && (raw[0] as usize) < turns).then_some(raw[0] as usize);
            let mut held = None;
            for (place, file) in slots.iter().enumerate() {
                if file.try_lock().is_err() {
                    held = Some(place);
                } else {
                    let _ = file.unlock();
                }
            }
            assert_eq!(
                marker, held,
                "shadow marker {marker:?} disagreed with held slot {held:?} under window lock"
            );
        } else {
            let _ = shadow.unlock();
        }
        let _ = win.unlock();
        std::thread::yield_now();
    }
    Ok(())
}

fn atomic_release_shadow_turn() -> Result<()> {
    let (dir, marker_dir) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 30_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    let home = SPY.reset(MODE_NORMAL);
    let (started, release) = (
        marker_dir.path().join("rel-started"),
        marker_dir.path().join("rel-release"),
    );
    let hold_test = hold_script(&started, &release);
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&hold_test), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 2000),
        cand.clone(),
    ))));
    obs.step(now - 1900);
    let signal = ready_signal();
    signal.publish(0, false);
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let mut running = symbiote_providers::shadow::start(&SPY, &repo, &signal, stop)?
        .context("shadow did not start for atomic release")?;
    idle::until("shadow started for atomic release", || started.exists())?;
    let win = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-window.lock"))?;
    win.lock()?;
    fs::write(&release, "1")?;
    idle::until("copy dropped while window locked", || {
        SPY.active.load(Ordering::SeqCst) == 0
    })?;
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(fixture_bytes(home.join("check-shadow.lock"))?, vec![0u8]);
    let slot0 = File::options()
        .read(true)
        .write(true)
        .open(home.join("check-0.lock"))?;
    assert!(Lease::of(slot0)?.is_none());
    drop(win);
    wait_shadow(&mut running)?;
    assert_eq!(
        fixture_bytes(home.join("check-shadow.lock"))?,
        vec![u8::MAX]
    );
    assert_all_slots_free(&home)?;
    stress_atomic_release(&repo, &plan, &home, (&sender, &mut obs, &signal), cand, now)?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn stress_atomic_release(
    repo: &Repo,
    plan: &Plan,
    home: &Path,
    (sender, obs, signal): (
        &symbiote_engine::shadow::Sender,
        &mut Observer,
        &Arc<ShadowSignal>,
    ),
    cand: Candidate,
    now: u64,
) -> Result<()> {
    let turns = symbiote_engine::check_turns()?;
    SPY.mode.store(MODE_FAST_SHADOW, Ordering::SeqCst);
    let stop_watch = Arc::new(AtomicBool::new(false));
    let flag = stop_watch.clone();
    let watch_home = home.to_path_buf();
    let watcher = std::thread::spawn(move || -> Result<()> {
        watch_window_marker_loop(&watch_home, turns, &flag)
    });
    let flag2 = stop_watch.clone();
    let watch_home2 = home.to_path_buf();
    let watcher2 = std::thread::spawn(move || -> Result<()> {
        watch_window_marker_loop(&watch_home2, turns, &flag2)
    });
    for i in 0..12u64 {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            repo,
            plan,
            (1, now - 1500 + i),
            cand.clone(),
        ))));
        obs.step(now - 1400 + i);
        signal.publish(0, false);
        assert_eq!(run_one_shadow(&SPY, repo, signal)?, ShadowHeard::Done);
    }
    stop_watch.store(true, Ordering::SeqCst);
    watcher.join().expect("atomic release watcher panicked")?;
    watcher2.join().expect("atomic release watcher2 panicked")?;
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    assert_all_slots_free(home)?;
    Ok(())
}

struct TakeoverHost {
    home: PathBuf,
    check_home: PathBuf,
    case: Sample,
    lease: Lease,
    left: Arc<AtomicBool>,
    clean_on_leave: Arc<AtomicBool>,
}

impl Host for TakeoverHost {
    type Access = github::Access;
    const MACHINE: &'static dyn Machine = &SPY;
    const LOOK_SECS: u64 = 1;

    fn access(&self) -> Self::Access {
        github::Access::default()
    }

    fn pace(&self) -> Result<Pace> {
        Pace::acquire_in(&self.home, Some(Box::new(crate::pace::Offer::Free)))
    }

    fn workers<'a>(&self, _pace: &'a Pace) -> Result<impl Workers + 'a> {
        let team = Team {
            model: script::Script::new(self.case),
            sandbox: Local(&SPY, || false),
        };
        Ok(symbiote_providers::Updating {
            team,
            source: advisory::Feed::Silent,
        })
    }

    fn settle_due(&self, _due: Vec<symbiote_core::request::Sent>) -> Result<bool> {
        Ok(false)
    }

    fn tidy(&self, _project: &str) -> Result<()> {
        Ok(())
    }

    fn advisories(&self) -> impl AdvisorySource + Send + 'static {
        advisory::Feed::Silent
    }

    fn show(&self, _event: Event) {}

    fn report(&self, _value: Value) {}

    fn leave(&self) -> Result<()> {
        let lease_free = try_shadow_lease(&SPY)?.is_some();
        let slots_ok = assert_all_slots_free(&self.check_home).is_ok();
        let copies_gone = SPY.active.load(Ordering::SeqCst) == 0;
        self.clean_on_leave
            .store(lease_free && slots_ok && copies_gone, Ordering::SeqCst);
        self.left.store(true, Ordering::SeqCst);
        self.lease.end()?;
        assert!(self.clean_on_leave.load(Ordering::Acquire));
        Ok(())
    }
}

fn run_service_takeover(
    repo: &Repo,
    svc_home: &Path,
    check_home: &Path,
    case: Sample,
    (started, release): (&Path, &Path),
) -> Result<()> {
    let lease = repo.lease(LEASE_WAIT)?;
    let left = Arc::new(AtomicBool::new(false));
    let clean = Arc::new(AtomicBool::new(false));
    let host = TakeoverHost {
        home: svc_home.to_path_buf(),
        check_home: check_home.to_path_buf(),
        case,
        lease,
        left: left.clone(),
        clean_on_leave: clean.clone(),
    };
    let settings = Settings {
        home: svc_home.to_path_buf(),
        runtime: Some(Runtime::Python),
        hunts_per_day: 1,
        usd_per_day: None,
        interval_secs: 1,
        once: false,
        auto_land: false,
        stop: || false,
    };
    std::thread::scope(|scope| -> Result<()> {
        let runner = scope.spawn(|| symbiote_service::run(repo, &settings, &host));
        idle::until("shadow started under Service", || started.exists())?;
        assert!(try_shadow_lease(&SPY)?.is_none());
        assert!(repo.running()?);
        symbiote_service::take_over(svc_home, repo)?;
        idle::until("takeover triggered shadow copy end", || {
            SPY.saw_end.load(Ordering::SeqCst)
        })?;
        std::thread::sleep(Duration::from_millis(200));
        assert!(!left.load(Ordering::Acquire));
        assert!(repo.running()?);
        fs::write(release, "1")?;
        runner.join().expect("service panicked")?;
        Ok(())
    })?;
    assert!(left.load(Ordering::Acquire));
    assert!(clean.load(Ordering::Acquire));
    assert!(!repo.running()?);
    Ok(())
}

fn run_keeper_takeover(
    repo: &Repo,
    check_home: &Path,
    (started, release): (&Path, &Path),
) -> Result<()> {
    let signal = ready_signal();
    signal.publish(0, false);
    let switching = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::new(AtomicBool::new(false));
    let left = Arc::new(AtomicBool::new(false));
    let clean = Arc::new(AtomicBool::new(false));
    let lease = repo.lease(LEASE_WAIT)?;
    std::thread::scope(|scope| -> Result<()> {
        let control = ShadowControl {
            signal: signal.clone(),
            stop: ShadowStop {
                switching: switching.clone(),
                ended: ended.clone(),
                stop: || false,
            },
            done: done_flag.clone(),
        };
        let keeper = scope.spawn(|| {
            idle_lane::keep_with_shadow(&SPY, (repo, None), Some(control), || false);
        });
        idle::until("shadow started for takeover", || started.exists())?;
        assert!(try_shadow_lease(&SPY)?.is_none());
        assert!(repo.running()?);
        let leave = scope.spawn(|| -> Result<()> {
            switching.store(true, Ordering::Release);
            ended.store(true, Ordering::SeqCst);
            while !done_flag.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let ok = try_shadow_lease(&SPY)?.is_some()
                && assert_all_slots_free(check_home).is_ok()
                && SPY.active.load(Ordering::SeqCst) == 0;
            clean.store(ok, Ordering::SeqCst);
            left.store(true, Ordering::SeqCst);
            lease.end()?;
            Ok(())
        });
        idle::until("takeover triggered shadow copy end", || {
            SPY.saw_end.load(Ordering::SeqCst)
        })?;
        std::thread::sleep(Duration::from_millis(200));
        assert!(!done_flag.load(Ordering::Acquire));
        assert!(!left.load(Ordering::Acquire));
        assert!(repo.running()?);
        fs::write(release, "1")?;
        leave.join().expect("leave thread panicked")?;
        keeper.join().expect("keeper panicked");
        Ok(())
    })?;
    assert!(done_flag.load(Ordering::Acquire));
    assert!(left.load(Ordering::Acquire));
    assert!(clean.load(Ordering::Acquire));
    assert!(!repo.running()?);
    Ok(())
}

fn can_bind_unix_socket(dir: &Path) -> bool {
    let path = dir.join("probe.sock");
    let ok = std::os::unix::net::UnixDatagram::bind(&path).is_ok();
    let _ = fs::remove_file(&path);
    assert!(dir.is_dir());
    ok
}

fn bidirectional_takeover_drains_shadow() -> Result<()> {
    let (dir, svc_dir, marker_dir) = (tempdir()?, tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 3_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    let home = SPY.reset(MODE_NORMAL);
    let (started, release) = (
        marker_dir.path().join("tk-started"),
        marker_dir.path().join("tk-release"),
    );
    let test = hold_script(&started, &release);
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&test), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    for offset in [2000u64, 1000u64] {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            &repo,
            &plan,
            (1, now - offset),
            cand.clone(),
        ))));
    }
    obs.step(now - 900);
    drop(obs);
    run_keeper_takeover(&repo, &home, (&started, &release))?;
    if can_bind_unix_socket(svc_dir.path()) {
        let _ = fs::remove_file(&started);
        let _ = fs::remove_file(&release);
        SPY.saw_end.store(false, Ordering::SeqCst);
        repo.write(
            "UPDATE line SET state = 'done', outcome = 'fixed' WHERE id = ?1",
            [bug_id],
        )?;
        repo.write(
            "UPDATE run SET record = json_set(record, '$.run.search', 'map') WHERE id = 1",
            [],
        )?;
        run_service_takeover(&repo, svc_dir.path(), &home, case, (&started, &release))?;
    }
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

struct ObserverLeaveHost {
    home: PathBuf,
    repo: Repo,
    case: Sample,
    lease: Lease,
    verify_ms: u64,
    left: Arc<AtomicBool>,
    windows_on_leave: Arc<AtomicUsize>,
}

impl Host for ObserverLeaveHost {
    type Access = github::Access;
    const MACHINE: &'static dyn Machine = &SPY;
    const LOOK_SECS: u64 = 1;

    fn access(&self) -> Self::Access {
        github::Access::default()
    }

    fn pace(&self) -> Result<Pace> {
        Pace::acquire_in(&self.home, Some(Box::new(crate::pace::Offer::Free)))
    }

    fn workers<'a>(&self, _pace: &'a Pace) -> Result<impl Workers + 'a> {
        let team = Team {
            model: script::Script::new(self.case),
            sandbox: Local(&SPY, || false),
        };
        Ok(symbiote_providers::Updating {
            team,
            source: advisory::Feed::Silent,
        })
    }

    fn settle_due(&self, _due: Vec<symbiote_core::request::Sent>) -> Result<bool> {
        Ok(false)
    }

    fn tidy(&self, _project: &str) -> Result<()> {
        Ok(())
    }

    fn advisories(&self) -> impl AdvisorySource + Send + 'static {
        advisory::Feed::Silent
    }

    fn show(&self, _event: Event) {}

    fn report(&self, _value: Value) {}

    fn leave(&self) -> Result<()> {
        let windows = window_rows(&self.repo)?.len();
        self.windows_on_leave.store(windows, Ordering::Release);
        self.left.store(true, Ordering::SeqCst);
        assert!(self.repo.shadow_mark_running(
            (1, self.verify_ms, 0),
            symbiote_engine::now_ms()?,
            &"a".repeat(64),
        )?);
        self.lease.end()?;
        assert!(self.left.load(Ordering::Acquire));
        Ok(())
    }
}

fn seed_observer_takeover_repo(dir: &Path, case: Sample) -> Result<(Repo, u64)> {
    let repo = init(dir, case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    let verify_ms = now - 1000;
    seed_check_spell(&repo, now, 3_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(TEST_PASS_ALWAYS), None),
    )?;
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, verify_ms),
        cand,
    ))));
    obs.step(now - 900);
    drop(obs);
    assert_eq!(window_rows(&repo)?.len(), 1);
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("queued"));
    Ok((repo, verify_ms))
}

fn takeover_waits_for_outgoing_observer() -> Result<()> {
    let (dir, svc_dir) = (tempdir()?, tempdir()?);
    if !can_bind_unix_socket(svc_dir.path()) {
        return Ok(());
    }
    let case = sample(Runtime::Python);
    let (repo, verify_ms) = seed_observer_takeover_repo(dir.path(), case)?;
    let home = SPY.reset(MODE_NORMAL);
    let left = Arc::new(AtomicBool::new(false));
    let windows_on_leave = Arc::new(AtomicUsize::new(0));
    let host = ObserverLeaveHost {
        home: svc_dir.path().to_path_buf(),
        repo: repo.clone(),
        case,
        lease: repo.lease(LEASE_WAIT)?,
        verify_ms,
        left: left.clone(),
        windows_on_leave: windows_on_leave.clone(),
    };
    let settings = Settings {
        home: svc_dir.path().to_path_buf(),
        runtime: Some(Runtime::Python),
        hunts_per_day: 1,
        usd_per_day: None,
        interval_secs: 1,
        once: false,
        auto_land: false,
        stop: || true,
    };
    std::thread::scope(|scope| -> Result<()> {
        let mut runner = None;
        repo.store().change(|_| {
            runner = Some(scope.spawn(|| symbiote_service::run(&repo, &settings, &host)));
            idle::until("service entered leave", || {
                symbiote_service::status(&repo)
                    .ok()
                    .is_some_and(|v| v["event"] == json!("stopped"))
            })?;
            std::thread::sleep(Duration::from_millis(60));
            assert!(!left.load(Ordering::Acquire));
            Ok(())
        })?;
        runner
            .expect("service runner")
            .join()
            .expect("service panicked")?;
        Ok(())
    })?;
    assert!(left.load(Ordering::Acquire));
    assert_eq!(windows_on_leave.load(Ordering::Acquire), 2);
    assert_eq!(window_rows(&repo)?.len(), 2);
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("running"));
    assert!(!repo.running()?);
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn persistent_clear_failure_drops_shadow_lease(repo: &Repo, home: &Path) -> Result<()> {
    assert!(home.is_absolute());
    let turns = symbiote_engine::check_turns()?;
    assert!(turns >= 1);
    let held =
        ShadowTurn::claim(&SPY, home, &repo.project(), turns, None)?.context("claim spare slot")?;
    let place = held.place();
    let shadow_path = home.join("check-shadow.lock");
    fs::write(&shadow_path, [place as u8])?;
    let ino_before = fs::metadata(&shadow_path)?.ino();
    let ro = File::options().read(true).open(&shadow_path)?;
    let mut lease = ShadowLease::from_file(ro)?;
    assert!(lease.is_some());
    assert_eq!(try_shadow_place(home, turns)?, Some(place));
    let slot_path = home.join(format!("check-{place}.lock"));
    let slot_probe = File::options().read(true).write(true).open(&slot_path)?;
    assert!(Lease::of(slot_probe)?.is_none());
    let held = held.attach(&mut lease);
    let released = held.release_now();
    assert!(released.is_err());
    assert!(lease.is_none());
    assert_eq!(try_shadow_place(home, turns)?, None);
    assert!(shadow_path.is_file());
    assert_eq!(fs::metadata(&shadow_path)?.ino(), ino_before);
    let slot_after = File::options().read(true).write(true).open(&slot_path)?;
    assert!(Lease::of(slot_after)?.is_some());
    assert!(try_shadow_lease(&SPY)?.is_some());
    Ok(())
}

fn drop_fallback_once(repo: &Repo, home: &Path, turns: usize, readonly: bool) -> Result<()> {
    assert!(home.is_absolute() && turns >= 1);
    let held =
        ShadowTurn::claim(&SPY, home, &repo.project(), turns, None)?.context("claim spare slot")?;
    let place = held.place();
    let shadow_path = home.join("check-shadow.lock");
    fs::write(&shadow_path, [place as u8])?;
    let ino_before = fs::metadata(&shadow_path)?.ino();
    let file = if readonly {
        File::options().read(true).open(&shadow_path)?
    } else {
        File::options().read(true).write(true).open(&shadow_path)?
    };
    let mut lease = ShadowLease::from_file(file)?;
    assert!(lease.is_some());
    assert_eq!(try_shadow_place(home, turns)?, Some(place));
    let window_path = home.join("check-window.lock");
    let _ = fs::remove_file(&window_path);
    fs::create_dir(&window_path)?;
    let slot_path = home.join(format!("check-{place}.lock"));
    let ready = AtomicBool::new(false);
    let shadow_free = std::thread::scope(|scope| -> Result<bool> {
        let watcher = scope.spawn(|| -> Result<bool> {
            let slot = File::options().read(true).write(true).open(&slot_path)?;
            let shadow = File::options().read(true).open(&shadow_path)?;
            ready.store(true, Ordering::Release);
            slot.lock()?;
            let free = shadow.try_lock().is_ok();
            if free {
                let _ = shadow.unlock();
            }
            let _ = slot.unlock();
            Ok(free)
        });
        while !ready.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(2));
        let held = held.attach(&mut lease);
        drop(held);
        watcher.join().expect("drop fallback watcher panicked")
    })?;
    fs::remove_dir(&window_path)?;
    assert!(shadow_free);
    assert!(lease.is_none());
    assert_eq!(try_shadow_place(home, turns)?, None);
    assert!(shadow_path.is_file());
    assert_eq!(fs::metadata(&shadow_path)?.ino(), ino_before);
    let slot_after = File::options().read(true).write(true).open(&slot_path)?;
    assert!(Lease::of(slot_after)?.is_some());
    Ok(())
}

fn marker_clear_failure_and_drop_fallback() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let home = SPY.reset(MODE_NORMAL);
    fs::create_dir_all(&home)?;
    let turns = symbiote_engine::check_turns()?;
    assert!(turns >= 1);
    persistent_clear_failure_drops_shadow_lease(&repo, &home)?;
    for _ in 0..20 {
        drop_fallback_once(&repo, &home, turns, true)?;
    }
    drop_fallback_once(&repo, &home, turns, false)?;
    assert!(try_shadow_lease(&SPY)?.is_some());
    let _ = fs::remove_dir_all(&home);
    Ok(())
}
