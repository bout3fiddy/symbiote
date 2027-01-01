use super::*;
use symbiote_core::pace::DAY_MS;
use symbiote_core::schedule::{
    SHADOW_RESERVE_MS, SHADOW_TEST_SECS, ShadowAdmission, ShadowCancel, ShadowDeny, ShadowPressure,
    ShadowWatch, Slot, shadow_admit, shadow_budget_allows, shadow_cancel, shadow_occupancy_ms,
};
use symbiote_engine::shadow::ShadowEvent;
use symbiote_engine::shadow::budget::{
    ShadowBudget, ShadowReservation, budget_path, has_active_reservation, load_budget, save_budget,
};
use symbiote_providers::machine::try_shadow_lease;
use symbiote_providers::shadow::{self as shadow_lane, Heard as ShadowHeard, ShadowStop};

static SPY: Spy = Spy::new("budget");

pub(in crate::fixture) fn budget() -> Result<()> {
    boundary_and_expiry_and_clock().context("budget boundary and clock checks")?;
    reservation_and_cleanup_occupancy().context("reservation persisted and settled")?;
    interrupted_reservation_reconciliation().context("interrupted reservation")?;
    restart_readiness_gates_idle_start().context("restart readiness gates idle start")?;
    restart_with_only_orphaned_reservation().context("restart with only orphaned reservation")?;
    fail_closed_and_unconfirmed_drop().context("empty budget and unconfirmed copy drop")?;
    concurrent_leases_and_timeout().context("concurrent leases and 10s deadline")
}

fn boundary_and_expiry_and_clock() -> Result<()> {
    assert!(!shadow_budget_allows(0, SHADOW_RESERVE_MS, 1_499_999));
    assert!(shadow_budget_allows(0, SHADOW_RESERVE_MS, 1_500_000));
    assert!(!shadow_budget_allows(u64::MAX, SHADOW_RESERVE_MS, u64::MAX));
    assert_eq!(shadow_occupancy_ms(0), 0);
    assert_eq!(shadow_occupancy_ms(1), 1);
    assert_eq!(shadow_occupancy_ms(1_000_001), 2);
    check_boundary_on_repo()?;
    let watch = ShadowWatch {
        queued_checks: 0,
        due_recheck: false,
        pressure_latched: false,
        waiting_tickets: 0,
        capacity_lost: false,
        paused_or_stopped: false,
        higher_priority: false,
        elapsed_ms: 9_999,
        deadline_ms: SHADOW_TEST_SECS * 1000,
        rolling_shadow_ms: 0,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: 1_499_999,
    };
    assert_eq!(shadow_cancel(watch), Some(ShadowCancel::BudgetExpired));
    let regressed = ShadowAdmission {
        pressure: ShadowPressure {
            queued_checks: 0,
            due_recheck: false,
            observed_ms: Some(1000),
        },
        now_ms: 1000,
        waiting_tickets: 0,
        paused_or_stopped: false,
        clock_regressed: true,
        rolling_shadow_ms: 0,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: 2_000_000,
    };
    assert_eq!(shadow_admit(regressed), Err(ShadowDeny::ClockRegression));
    Ok(())
}

fn check_boundary_on_repo() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now - DAY_MS, 5_000_000, Slot::Prove)?;
    seed_check_spell(&repo, now - 1000, 1_000_000, Slot::Verify)?;
    seed_check_spell(&repo, now - 500, 499_999, Slot::Merge)?;
    assert_eq!(repo.shadow_check_window_ms(now)?, Some(1_499_999));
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
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let home = SPY.reset(MODE_NORMAL);
    let signal = ready_signal();
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Idle);
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("queued"));
    seed_check_spell(&repo, now - 100, 1, Slot::Prove)?;
    assert_eq!(repo.shadow_check_window_ms(now)?, Some(1_500_000));
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("done"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn reservation_and_cleanup_occupancy() -> Result<()> {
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
    let started = marker_dir.path().join("started");
    let release = marker_dir.path().join("release");
    let test = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(500):\n    if Path({:?}).exists():\n        break\n    time.sleep(0.02)\n\
         assert True\n",
        started.to_string_lossy(),
        release.to_string_lossy()
    );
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
    let signal = ready_signal();
    signal.publish(0, false);
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let mut running = symbiote_providers::shadow::start(&SPY, &repo, &signal, stop)?
        .context("shadow did not start")?;
    idle::until("shadow started", || started.exists())?;
    let mid = load_budget(&home, &repo.project())?;
    assert!(mid.active.is_some());
    assert_eq!(
        mid.active.as_ref().expect("active").reserve_ms,
        SHADOW_RESERVE_MS
    );
    fs::write(&release, "1")?;
    for _ in 0..POLLS_MAX {
        if running.hear()? != ShadowHeard::Busy {
            break;
        }
        std::thread::sleep(POLL);
    }
    let after = load_budget(&home, &repo.project())?;
    assert!(after.active.is_none());
    assert_eq!(after.debits.len(), 1);
    assert!(after.debits[0].busy_ms >= 1);
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("done"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn interrupted_reservation_reconciliation() -> Result<()> {
    let dir = tempdir()?;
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
        (case.path, "regression", Some(TEST_FAIL_CONSTANT), None),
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
    let home = SPY.reset(MODE_STUCK_COPY);
    SPY.stuck_copy.store(77, Ordering::SeqCst);
    fs::create_dir_all(&home)?;
    save_budget(
        &home,
        &repo.project(),
        &ShadowBudget {
            last_now_ms: now - 500,
            active: Some(ShadowReservation {
                run: 1,
                verify_ms: now - 2000,
                seat: 0,
                started_ms: now - 500,
                reserve_ms: SHADOW_RESERVE_MS,
                copy_name: "temp-stuck-77".into(),
            }),
            debits: vec![],
        },
    )?;
    let signal = ready_signal();
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Idle);
    assert!(load_budget(&home, &repo.project())?.active.is_some());
    SPY.stuck_copy.store(0, Ordering::SeqCst);
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    let settled = load_budget(&home, &repo.project())?;
    assert!(settled.active.is_none());
    assert!(
        settled
            .debits
            .iter()
            .any(|d| d.busy_ms == SHADOW_RESERVE_MS)
    );
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["why"], json!("interrupted"));
    assert_eq!(rows[1]["state"], json!("done"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn seed_restart_repo(dir: &Path, now: u64, offsets: &[u64]) -> Result<Repo> {
    assert!(!offsets.is_empty());
    let case = sample(Runtime::Python);
    let repo = init(dir, case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    seed_check_spell(&repo, now, 3_000_000, Slot::Verify)?;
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
    let (sender, mut obs) = shadow_channel(repo.state_dir.clone());
    let cand = make_candidate(case.path, case.probe, whole(&repo.root, case.fix())?);
    for &offset in offsets {
        sender.send(ShadowEvent::Verified(Box::new(verified_event(
            &repo,
            &plan,
            (1, now - offset),
            cand.clone(),
        ))));
    }
    obs.step(now - 900);
    assert!(repo.shadow_mark_running((1, now - offsets[0], 0), now - 800, &"b".repeat(64))?);
    Ok(repo)
}

fn restart_readiness_gates_idle_start() -> Result<()> {
    let dir = tempdir()?;
    let now = symbiote_engine::now_ms()?;
    let repo = seed_restart_repo(dir.path(), now, &[2000, 1000])?;
    let home = SPY.reset(MODE_NORMAL);
    let signal = Arc::new(ShadowSignal::new());
    let observed = repo.with_shadow_signal(signal.clone());
    let (_sender, obs) = shadow_channel(repo.state_dir.clone());
    let mut obs = obs.with_signal(signal.clone());
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    signal.publish(0, false);
    assert!(!signal.is_ready());
    assert!(observed.shadow_next_queued()?.is_none());
    assert!(shadow_lane::start(&SPY, &observed, &signal, stop.clone())?.is_none());
    let before = shadow_rows(&repo)?;
    assert_eq!(before[0]["state"], json!("running"));
    assert_eq!(before[1]["state"], json!("queued"));
    obs.step(now - 500);
    assert!(signal.is_ready());
    let after_init = shadow_rows(&repo)?;
    assert_eq!(after_init[0]["state"], json!("skipped"));
    assert_eq!(after_init[0]["why"], json!("interrupted"));
    assert_eq!(after_init[1]["state"], json!("queued"));
    assert!(observed.shadow_next_queued()?.is_some());
    signal.publish(0, false);
    let mut running = shadow_lane::start(&SPY, &observed, &signal, stop)?
        .context("ready observer did not unblock shadow start")?;
    assert_eq!(wait_shadow(&mut running)?, ShadowHeard::Done);
    let done = shadow_rows(&repo)?;
    assert_eq!(done[0]["state"], json!("skipped"));
    assert_eq!(done[0]["why"], json!("interrupted"));
    assert_eq!(done[1]["state"], json!("done"));
    assert_eq!(done[1]["outcome"], json!("pass"));
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn restart_with_only_orphaned_reservation() -> Result<()> {
    let dir = tempdir()?;
    let now = symbiote_engine::now_ms()?;
    let repo = seed_restart_repo(dir.path(), now, &[2000])?;
    let home = SPY.reset(MODE_NORMAL);
    fs::create_dir_all(&home)?;
    save_budget(
        &home,
        &repo.project(),
        &ShadowBudget {
            last_now_ms: now - 1800,
            active: Some(ShadowReservation {
                run: 1,
                verify_ms: now - 2000,
                seat: 0,
                started_ms: now - 1800,
                reserve_ms: SHADOW_RESERVE_MS,
                copy_name: "temp-orphan-99".into(),
            }),
            debits: vec![],
        },
    )?;
    let signal = Arc::new(ShadowSignal::new());
    let (_sender, obs) = shadow_channel(repo.state_dir.clone());
    let mut obs = obs.with_signal(signal.clone());
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    signal.publish(0, false);
    assert!(!signal.is_ready());
    assert!(has_active_reservation(&home, &repo.project())?);
    assert!(shadow_lane::start(&SPY, &repo, &signal, stop.clone())?.is_none());
    obs.step(now - 500);
    assert!(signal.is_ready());
    assert_eq!(shadow_rows(&repo)?[0]["state"], json!("skipped"));
    assert_eq!(shadow_rows(&repo)?[0]["why"], json!("interrupted"));
    assert!(!repo.shadow_has_pending()?);
    assert!(has_active_reservation(&home, &repo.project())?);
    signal.publish(0, false);
    let mut running = shadow_lane::start(&SPY, &repo, &signal, stop.clone())?
        .context("orphaned reservation did not trigger shadow start")?;
    assert_eq!(wait_shadow(&mut running)?, ShadowHeard::Idle);
    assert!(!has_active_reservation(&home, &repo.project())?);
    let settled = load_budget(&home, &repo.project())?;
    assert!(settled.active.is_none());
    assert_eq!(settled.debits.len(), 1);
    assert_eq!(settled.debits[0].busy_ms, SHADOW_RESERVE_MS);
    signal.publish(0, false);
    assert!(shadow_lane::start(&SPY, &repo, &signal, stop)?.is_none());
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn concurrent_leases_and_timeout() -> Result<()> {
    let dir = tempdir()?;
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
    let slow_test = "import time\ntime.sleep(3)\nassert True\n";
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(slow_test), None),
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
    let home = SPY.reset(MODE_SHORT);
    let first = try_shadow_lease(&SPY)?.context("first lease")?;
    assert!(try_shadow_lease(&SPY)?.is_none());
    let signal = ready_signal();
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Idle);
    drop(first);
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["outcome"], json!("unknown"));
    assert_eq!(rows[0]["why"], json!("timed_out"));
    let watch_at_deadline = ShadowWatch {
        queued_checks: 0,
        due_recheck: false,
        pressure_latched: false,
        waiting_tickets: 0,
        capacity_lost: false,
        paused_or_stopped: false,
        higher_priority: false,
        elapsed_ms: SHADOW_TEST_SECS * 1000,
        deadline_ms: SHADOW_TEST_SECS * 1000,
        rolling_shadow_ms: 0,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: 2_000_000,
    };
    assert_eq!(
        shadow_cancel(watch_at_deadline),
        Some(ShadowCancel::Deadline)
    );
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn fail_closed_and_unconfirmed_drop() -> Result<()> {
    let dir = tempdir()?;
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
    let home = SPY.reset(MODE_NORMAL);
    fs::create_dir_all(&home)?;
    let file = budget_path(&home, &repo.project());
    fs::write(&file, b"")?;
    assert!(load_budget(&home, &repo.project()).is_err());
    let signal = ready_signal();
    signal.publish(0, false);
    assert!(run_one_shadow(&SPY, &repo, &signal).is_err());
    assert_eq!(fixture_bytes(&file)?, Vec::<u8>::new());
    fs::remove_file(&file)?;
    SPY.mode.store(MODE_FAIL_DROP, Ordering::SeqCst);
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Idle);
    let preserved = load_budget(&home, &repo.project())?;
    assert!(preserved.active.is_some());
    assert!(preserved.debits.is_empty());
    SPY.mode.store(MODE_NORMAL, Ordering::SeqCst);
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Idle);
    let settled = load_budget(&home, &repo.project())?;
    assert!(settled.active.is_none());
    assert_eq!(settled.debits[0].busy_ms, SHADOW_RESERVE_MS);
    let _ = fs::remove_dir_all(&home);
    Ok(())
}
