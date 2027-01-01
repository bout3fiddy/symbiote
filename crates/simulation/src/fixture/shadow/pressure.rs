use super::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use symbiote_core::schedule::{
    CheckPlace, SHADOW_PRESSURE_FRESH_MS, SHADOW_RESERVE_MS, SHADOW_TEST_SECS, ShadowAdmission,
    ShadowCancel, ShadowDeny, ShadowPressure, ShadowWatch, Slot, shadow_admit, shadow_cancel,
};
use symbiote_engine::shadow::ShadowEvent;
use symbiote_providers::shadow::{self as shadow_lane, Heard as ShadowHeard, ShadowStop};

static SPY: Spy = Spy::new("pressure");

pub(in crate::fixture) fn pressure() -> Result<()> {
    freshness_and_quiet_staleness().context("freshness limit and quiet staleness")?;
    active_checks_admitted_without_idle_verb().context("active checks admitted")?;
    review_recheck_vs_check_recheck().context("review vs check rechecks")?;
    queued_work_and_waiting_ticket_preempt().context("queued work and waiting ticket preempt")?;
    watcher_completion_race_and_capacity().context("watcher completion race and capacity loss")
}

fn freshness_and_quiet_staleness() -> Result<()> {
    let base = ShadowAdmission {
        pressure: ShadowPressure {
            queued_checks: 0,
            due_recheck: false,
            observed_ms: None,
        },
        now_ms: 50_000,
        waiting_tickets: 0,
        paused_or_stopped: false,
        clock_regressed: false,
        rolling_shadow_ms: 0,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: 2_000_000,
    };
    assert_eq!(shadow_admit(base), Err(ShadowDeny::StalePressure));
    let stale = ShadowAdmission {
        pressure: ShadowPressure {
            observed_ms: Some(50_000 - SHADOW_PRESSURE_FRESH_MS - 1),
            ..base.pressure
        },
        ..base
    };
    assert_eq!(shadow_admit(stale), Err(ShadowDeny::StalePressure));
    let exact = ShadowAdmission {
        pressure: ShadowPressure {
            observed_ms: Some(50_000 - SHADOW_PRESSURE_FRESH_MS),
            ..base.pressure
        },
        ..base
    };
    assert_eq!(shadow_admit(exact), Ok(()));
    let running_quiet = ShadowWatch {
        queued_checks: 0,
        due_recheck: false,
        pressure_latched: false,
        waiting_tickets: 0,
        capacity_lost: false,
        paused_or_stopped: false,
        higher_priority: false,
        elapsed_ms: 5_000,
        deadline_ms: SHADOW_TEST_SECS * 1000,
        rolling_shadow_ms: 0,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: 2_000_000,
    };
    assert_eq!(shadow_cancel(running_quiet), None);
    let latched = ShadowWatch {
        pressure_latched: true,
        ..running_quiet
    };
    assert_eq!(shadow_cancel(latched), Some(ShadowCancel::Pressure));
    let lost = ShadowWatch {
        capacity_lost: true,
        ..running_quiet
    };
    assert_eq!(shadow_cancel(lost), Some(ShadowCancel::CapacityLost));
    assert_eq!(ShadowCancel::CapacityLost.why(), "preempted");
    Ok(())
}

fn active_checks_admitted_without_idle_verb() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 2_000_000, Slot::Verify)?;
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
    let cand = make_candidate(
        case.path,
        case.probe,
        whole(&repo.root, edits(&[[case.path, "max(n, limit)", "9"]]))?,
    );
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        &repo,
        &plan,
        (1, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let home = SPY.reset(MODE_NORMAL);
    fs::create_dir_all(&home)?;
    fs::write(home.join("check-window.lock"), [3u8, 0u8])?;
    let active_file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-0.lock"))?;
    let active_place = CheckPlace {
        ticket: 1,
        bytes: 512 * 1024 * 1024,
        is_running: true,
    };
    active_file.write_all_at(&active_place.save(), 0)?;
    let _held = symbiote_engine::Lease::of(active_file)?.context("active lock")?;
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(1, false);
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, &repo, &signal)?, ShadowHeard::Done);
    assert!(SPY.saw_check.load(Ordering::SeqCst));
    assert!(!SPY.saw_idle.load(Ordering::SeqCst));
    assert_eq!(SPY.last_secs.load(Ordering::SeqCst), SHADOW_TEST_SECS);
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["state"], json!("done"));
    assert_eq!(rows[0]["outcome"], json!("fail"));
    drop(_held);
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn review_recheck_vs_check_recheck() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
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
    fs::write(repo.root.join("other.py"), "EXTRA = 1\n")?;
    repo.git(&["add", "other.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "advance"])?;
    let mut host = rebase::MemHost::at(repo.base()?.head);
    let id = run.ticket.id;
    repo.accept(id, || Ok(&mut host))?;
    rebase::require_review(&repo, id)?;
    repo.accept(id, || Ok(&mut host))?;
    let now = symbiote_engine::now_ms()? + 10_000;
    assert!(repo.is_recheck_due(now));
    assert!(repo.is_check_recheck_due(now));
    for _ in 0..2 {
        let fix = repo
            .take_recheck(now, false, &|_| false)
            .context("missing check recheck")?;
        fix.run(&repo, &mut team)??;
    }
    assert!(repo.is_recheck_due(now));
    assert!(!repo.is_check_recheck_due(now));
    Ok(())
}

fn queued_work_and_waiting_ticket_preempt() -> Result<()> {
    let (dir, marker_dir) = (tempdir()?, tempdir()?);
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let plan = idle::prepare(&repo)?;
    let bug_id = add_bug(&repo, case.path, Runtime::Python, case.probe)?;
    let now = symbiote_engine::now_ms()?;
    seed_check_spell(&repo, now, 2_000_000, Slot::Verify)?;
    seed_run_with_review(
        &repo,
        (1, bug_id, case.path),
        (now - 5000, "rejected", json!([])),
    )?;
    let home = SPY.reset(MODE_NORMAL);
    let (started, ended) = (marker_dir.path().join("started"), home.join("ended"));
    let slow_test = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(500):\n    if Path({:?}).exists():\n        break\n    time.sleep(0.02)\n\
         assert True\n",
        started.to_string_lossy(),
        ended.to_string_lossy()
    );
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&slow_test), None),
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
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(0, false);
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let mut running =
        shadow_lane::start(&SPY, &repo, &signal, stop)?.context("shadow did not start")?;
    idle::until("shadow test started", || started.exists())?;
    signal.publish(1, false);
    signal.publish(0, false);
    let mut heard = ShadowHeard::Busy;
    for _ in 0..POLLS_MAX {
        heard = running.hear()?;
        if heard != ShadowHeard::Busy {
            break;
        }
        std::thread::sleep(POLL);
    }
    assert_eq!(heard, ShadowHeard::Done);
    assert!(SPY.saw_end.load(Ordering::SeqCst));
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["outcome"], json!("unknown"));
    assert_eq!(rows[0]["why"], json!("preempted"));
    assert_waiting_ticket_denies(
        (&repo, &plan, &home),
        (&sender, &mut obs, &signal),
        cand,
        now,
    )?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn assert_waiting_ticket_denies(
    (repo, plan, home): (&Repo, &Plan, &Path),
    (sender, obs, signal): (
        &symbiote_engine::shadow::Sender,
        &mut Observer,
        &Arc<ShadowSignal>,
    ),
    cand: Candidate,
    now: u64,
) -> Result<()> {
    sender.send(ShadowEvent::Verified(Box::new(verified_event(
        repo,
        plan,
        (1, now - 1000),
        cand,
    ))));
    obs.step(now - 900);
    let wait_file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-0.lock"))?;
    let waiting = CheckPlace {
        ticket: 9,
        bytes: 512 * 1024 * 1024,
        is_running: false,
    };
    wait_file.write_all_at(&waiting.save(), 0)?;
    let _held = symbiote_engine::Lease::of(wait_file)?.context("waiting lock")?;
    signal.clear_latch();
    signal.publish(0, false);
    assert_eq!(run_one_shadow(&SPY, repo, signal)?, ShadowHeard::Idle);
    assert_eq!(shadow_rows(repo)?[1]["state"], json!("queued"));
    Ok(())
}

fn watcher_completion_race_and_capacity() -> Result<()> {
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
    let (started, release) = (
        marker_dir.path().join("race-started"),
        marker_dir.path().join("race-release"),
    );
    let race_test = format!(
        "from pathlib import Path\nimport time\nPath({:?}).write_text('1')\n\
         for _ in range(500):\n    if Path({:?}).exists():\n        break\n    time.sleep(0.005)\n\
         assert True\n",
        started.to_string_lossy(),
        release.to_string_lossy()
    );
    insert_replay_row(
        &repo,
        (1, now - 5000, 0, bug_id),
        (case.path, "regression", Some(&race_test), None),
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
    let signal = Arc::new(ShadowSignal::new());
    signal.publish(0, false);
    let switching = Arc::new(AtomicBool::new(false));
    let stop = ShadowStop {
        switching: switching.clone(),
        ended: Arc::new(AtomicBool::new(false)),
        stop: || false,
    };
    let mut running =
        shadow_lane::start(&SPY, &repo, &signal, stop)?.context("shadow race did not start")?;
    idle::until("race test started", || started.exists())?;
    switching.store(true, Ordering::SeqCst);
    fs::write(&release, "1")?;
    for _ in 0..POLLS_MAX {
        if running.hear()? != ShadowHeard::Busy {
            break;
        }
        std::thread::sleep(POLL);
    }
    let rows = shadow_rows(&repo)?;
    assert_eq!(rows[0]["state"], json!("skipped"));
    assert_eq!(rows[0]["outcome"], json!("unknown"));
    assert_eq!(rows[0]["why"], json!("stopped"));
    verify_capacity_loss_preempts(&repo, &home, &signal, &started, &release)?;
    let _ = fs::remove_dir_all(&home);
    Ok(())
}

fn verify_capacity_loss_preempts(
    repo: &Repo,
    home: &Path,
    signal: &Arc<ShadowSignal>,
    started: &Path,
    release: &Path,
) -> Result<()> {
    let _ = fs::remove_file(started);
    let _ = fs::remove_file(release);
    SPY.saw_end.store(false, Ordering::SeqCst);
    fs::create_dir_all(home)?;
    fs::write(home.join("check-window.lock"), [3u8, 0u8])?;
    signal.clear_latch();
    signal.publish(0, false);
    let stop = ShadowStop::from_flag(Arc::new(AtomicBool::new(false)));
    let mut running =
        shadow_lane::start(&SPY, repo, signal, stop)?.context("shadow cap did not start")?;
    idle::until("cap test started", || started.exists())?;
    fs::write(home.join("check-window.lock"), [1u8, 0u8])?;
    idle::until("capacity loss called end", || {
        SPY.saw_end.load(Ordering::SeqCst)
    })?;
    fs::write(release, "1")?;
    wait_shadow(&mut running)?;
    let rows = shadow_rows(repo)?;
    assert_eq!(rows[1]["state"], json!("skipped"));
    assert_eq!(rows[1]["outcome"], json!("unknown"));
    assert_eq!(rows[1]["why"], json!("preempted"));
    assert!(SPY.saw_end.load(Ordering::SeqCst));
    Ok(())
}
