use super::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use symbiote_core::schedule::{CheckPlace, Slot};
use symbiote_engine::shadow::{SHADOW_EVENT_BYTES_MAX, SHADOW_QUEUE_MAX, ShadowEvent};
use symbiote_providers::idle::{self as idle_lane, ShadowControl};
use symbiote_providers::machine::{check_slots, try_shadow_lease, waiting_check_tickets};
use symbiote_providers::sandbox::Local;
use symbiote_providers::shadow::ShadowStop;

static SPY: Spy = Spy::new("isolation");

pub(in crate::fixture) fn isolation() -> Result<()> {
    together_excludes_shadow().context("together excludes shadow from Crowded")?;
    racing_scanner_and_error_isolation().context("racing scanner and shadow error isolation")?;
    bidirectional_takeover_drains_shadow().context("bidirectional takeover drains shadow")?;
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
    let signal = Arc::new(ShadowSignal::new());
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
    let signal = Arc::new(ShadowSignal::new());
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

fn bidirectional_takeover_drains_shadow() -> Result<()> {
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
    let home = SPY.reset(MODE_NORMAL);
    let (started, ended) = (marker_dir.path().join("tk-started"), home.join("ended"));
    let test = hold_script(&started, &ended);
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&test), None),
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
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(0, false);
    let switching = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| -> Result<()> {
        let control = ShadowControl {
            signal: signal.clone(),
            stop: ShadowStop {
                switching: switching.clone(),
                ended: Arc::new(AtomicBool::new(false)),
                stop: || false,
            },
            done: done_flag.clone(),
        };
        let keeper = scope.spawn(|| {
            idle_lane::keep_with_shadow(&SPY, (&repo, None), Some(control), || false);
        });
        idle::until("shadow started for takeover", || started.exists())?;
        assert!(try_shadow_lease(&SPY)?.is_none());
        switching.store(true, Ordering::SeqCst);
        idle::until("shadow drained before takeover lease release", || {
            done_flag.load(Ordering::Acquire)
        })?;
        assert!(try_shadow_lease(&SPY)?.is_some());
        assert_all_slots_free(&home)?;
        assert_eq!(SPY.active.load(Ordering::SeqCst), 0);
        keeper.join().expect("keeper panicked");
        Ok(())
    })?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}
