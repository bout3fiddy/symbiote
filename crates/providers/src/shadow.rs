use crate::machine::{self, Copy, Machine, ShadowLease};
use crate::sandbox::{Sandbox, Unavailable};
use crate::verification::observed_with_secs;
use anyhow::{Result, anyhow};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use symbiote_core::schedule::{
    SHADOW_POLL_MS, SHADOW_RESERVE_MS, SHADOW_TEST_SECS, ShadowAdmission, ShadowCancel,
    ShadowWatch, shadow_admit, shadow_cancel, shadow_occupancy_ms, shadow_pressure_fresh,
};
use symbiote_core::{Claim, Observation, REPLAYS, reproduced};
use symbiote_engine::shadow::budget::{
    ShadowBudget, ShadowReservation, has_active_reservation, load_budget, save_budget,
};
use symbiote_engine::shadow::{PrepareShadow, PreparedShadow, ShadowSignal};
use symbiote_engine::{Plan, Repo, now_ms};

const POLL: Duration = Duration::from_millis(SHADOW_POLL_MS);
type Observed = Result<Vec<(usize, [Observation; REPLAYS])>>;

const _: () = {
    assert!(SHADOW_POLL_MS == 100);
    assert!(SHADOW_TEST_SECS == 10);
    assert!(SHADOW_RESERVE_MS == 15_000);
};

fn never_stop() -> bool {
    const { assert!(SHADOW_TEST_SECS > 0) };
    let stop = false;
    assert!(!stop);
    stop
}

#[derive(Clone)]
pub struct ShadowStop {
    pub switching: Arc<AtomicBool>,
    pub ended: Arc<AtomicBool>,
    pub stop: fn() -> bool,
}

impl ShadowStop {
    pub fn from_flag(ended: Arc<AtomicBool>) -> Self {
        let stop = Self {
            switching: Arc::new(AtomicBool::new(false)),
            ended,
            stop: never_stop,
        };
        assert!(!stop.switching.load(Ordering::Relaxed));
        assert!(!(stop.stop)());
        stop
    }

    pub fn is_stopped(&self) -> bool {
        let switching = self.switching.load(Ordering::Acquire);
        let ended = self.ended.load(Ordering::Acquire);
        let callback = (self.stop)();
        let stopped = switching || ended || callback;
        assert!(!ended || stopped);
        assert!(!switching || stopped);
        stopped
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    Busy,
    Done,
    Idle,
}

pub struct Shadow {
    is_ended: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<bool>>>,
}

struct ShadowSandbox<'a> {
    machine: &'static dyn Machine,
    name: String,
    is_ended: Arc<AtomicBool>,
    lease: &'a mut Option<ShadowLease>,
}

impl Sandbox for ShadowSandbox<'_> {
    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(root.is_absolute());
        assert!(self.name.starts_with("temp-"));
        if self.lease.is_none() {
            return Err(Unavailable::BUSY.into());
        }
        machine::spare_for(
            self.machine,
            plan,
            root,
            &self.name,
            SHADOW_TEST_SECS,
            &self.is_ended,
            Some(self.lease),
        )
    }

    fn machine(&self) -> &dyn Machine {
        assert!(self.name.starts_with("temp-"));
        assert!(!self.name.contains('/'));
        self.machine
    }
}

pub fn start(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
    stop: ShadowStop,
) -> Result<Option<Shadow>> {
    assert!(repo.state_dir.is_absolute());
    if stop.is_stopped() || !signal.is_ready() || repo.is_paused()? {
        return Ok(None);
    }
    let check_home = machine.check_home()?;
    if !repo.shadow_has_pending()? && !has_active_reservation(&check_home, &repo.project())? {
        return Ok(None);
    }
    let _ = signal.take_latched();
    let pressure = signal.snapshot();
    if !shadow_pressure_fresh(pressure, signal.now_ms())
        || pressure.queued_checks > 0
        || pressure.due_recheck
    {
        return Ok(None);
    }
    let Some(lease) = machine::try_shadow_lease(machine)? else {
        return Ok(None);
    };
    let is_ended = Arc::new(AtomicBool::new(false));
    let ended = is_ended.clone();
    let repo = repo.clone();
    let signal = signal.clone();
    let mut lease = Some(lease);
    let worker = thread::spawn(move || {
        let result = run_shadow(machine, &repo, &signal, &ended, &stop, &mut lease);
        drop(lease);
        result
    });
    assert!(worker.thread().id() != thread::current().id());
    Ok(Some(Shadow {
        is_ended,
        worker: Some(worker),
    }))
}

impl Shadow {
    pub fn cancel(&self) {
        self.is_ended.store(true, Ordering::SeqCst);
        assert!(self.is_ended.load(Ordering::SeqCst));
        assert!(Arc::strong_count(&self.is_ended) >= 1);
    }

    pub fn stop_and_wait(&mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        assert!(self.worker.is_none());
        assert!(self.is_ended.load(Ordering::SeqCst));
    }

    pub fn hear(&mut self) -> Result<Heard> {
        let done = self.worker.take_if(|worker| worker.is_finished());
        let Some(worker) = done else {
            let status = if self.worker.is_none() {
                Heard::Done
            } else {
                Heard::Busy
            };
            assert_ne!(status, Heard::Idle);
            return Ok(status);
        };
        let ran = worker.join().map_err(|_| anyhow!("shadow panicked"))??;
        assert!(self.worker.is_none());
        Ok(if ran { Heard::Done } else { Heard::Idle })
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        self.stop_and_wait();
        assert!(self.worker.is_none());
        assert!(self.is_ended.load(Ordering::SeqCst));
    }
}

fn reconcile_active(
    machine: &'static dyn Machine,
    repo: &Repo,
    check_home: &Path,
    project: &str,
    budget: &mut ShadowBudget,
    now: u64,
) -> Result<bool> {
    assert!(check_home.is_absolute() && now > 0);
    let Some(active) = budget.active.clone() else {
        return Ok(true);
    };
    let Ok(names) = machine::names(machine) else {
        return Ok(false);
    };
    if names.contains(&active.copy_name) {
        let _ = Copy::known(machine, active.copy_name.clone()).end();
        let _ = Copy::known(machine, active.copy_name.clone()).drop();
        let Ok(after) = machine::names(machine) else {
            return Ok(false);
        };
        if after.contains(&active.copy_name) {
            return Ok(false);
        }
    }
    let key = (active.run, active.verify_ms, active.seat);
    let _ = repo.shadow_finish(
        key,
        ("skipped", "unknown", Some("interrupted")),
        (now, None),
    );
    let _ = budget.reconcile_interrupted(now);
    save_budget(check_home, project, budget)?;
    assert!(budget.active.is_none());
    Ok(true)
}

fn check_admitted(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
    budget: &ShadowBudget,
    paused_or_stopped: bool,
    now: u64,
) -> Result<Option<u64>> {
    assert!(now > 0);
    let Some(window_ms) = repo.shadow_check_window_ms(now)? else {
        return Ok(None);
    };
    let waiting_tickets = machine::waiting_check_tickets(machine)?;
    let clock_regressed = budget.clock_regressed(now);
    let rolling_shadow_ms = budget.rolling_ms(now, true).unwrap_or(u64::MAX);
    let input = ShadowAdmission {
        pressure: signal.snapshot(),
        now_ms: signal.now_ms(),
        waiting_tickets,
        paused_or_stopped,
        clock_regressed,
        rolling_shadow_ms,
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: window_ms,
    };
    assert_eq!(input.reserve_ms, SHADOW_RESERVE_MS);
    Ok(shadow_admit(input).ok().map(|()| window_ms))
}

fn run_shadow(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
    is_ended: &Arc<AtomicBool>,
    stop: &ShadowStop,
    lease: &mut Option<ShadowLease>,
) -> Result<bool> {
    assert!(repo.state_dir.is_absolute());
    if !signal.is_ready() {
        return Ok(false);
    }
    let check_home = machine.check_home()?;
    let project = repo.project();
    let now = now_ms()?;
    let mut budget = load_budget(&check_home, &project)?;
    if !reconcile_active(machine, repo, &check_home, &project, &mut budget, now)? {
        return Ok(false);
    }
    let Some(row) = repo.shadow_next_queued()? else {
        return Ok(false);
    };
    assert!(row.run > 0 && row.verify_ms > 0);
    if signal.take_latched() {
        return Ok(false);
    }
    let stopped = is_ended.load(Ordering::Acquire) || stop.is_stopped() || repo.is_paused()?;
    let Some(window_ms) = check_admitted(machine, repo, signal, &budget, stopped, now)? else {
        return Ok(false);
    };
    let key = (row.run, row.verify_ms, row.seat);
    let prepared = match repo.shadow_prepare(row)? {
        PrepareShadow::Ready(prepared) => *prepared,
        PrepareShadow::Skipped(why) => {
            repo.shadow_finish(key, ("skipped", "unknown", Some(why)), (now, None))?;
            return Ok(true);
        }
    };
    let copy_name = machine::passing();
    let reservation = ShadowReservation {
        run: key.0,
        verify_ms: key.1,
        seat: key.2,
        started_ms: now,
        reserve_ms: SHADOW_RESERVE_MS,
        copy_name: copy_name.clone(),
    };
    if !budget.reserve(reservation, now, window_ms)? {
        return Ok(false);
    }
    save_budget(&check_home, &project, &budget)?;
    if !repo.shadow_mark_running(key, now, &prepared.replay_recipe_sha)? {
        budget.settle(now, 0)?;
        save_budget(&check_home, &project, &budget)?;
        return Ok(false);
    }
    execute_reserved(
        machine,
        repo,
        signal,
        (is_ended, stop),
        (lease, &check_home, &project),
        (&mut budget, prepared, copy_name),
    )
}

fn prelaunch_cancel(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
    is_ended: &Arc<AtomicBool>,
    stop: &ShadowStop,
) -> Option<&'static str> {
    assert!(repo.state_dir.is_absolute());
    let stopped =
        is_ended.load(Ordering::Acquire) || stop.is_stopped() || repo.is_paused().unwrap_or(true);
    if stopped {
        return Some("stopped");
    }
    let latched = signal.take_latched();
    let pressure = signal.snapshot();
    if !shadow_pressure_fresh(pressure, signal.now_ms()) {
        return Some("stale_pressure");
    }
    let (waiting, capacity_lost) =
        machine::shadow_watch_room(machine, &repo.project()).unwrap_or((1, true));
    let pressured = latched
        || pressure.queued_checks > 0
        || pressure.due_recheck
        || waiting > 0
        || capacity_lost;
    assert!(
        !pressured
            || latched
            || waiting > 0
            || capacity_lost
            || pressure.queued_checks > 0
            || pressure.due_recheck
    );
    pressured.then_some("preempted")
}

fn confirm_copy_gone(machine: &'static dyn Machine, copy_name: &str) -> bool {
    assert!(copy_name.starts_with("temp-"));
    let Ok(names) = machine::names(machine) else {
        return false;
    };
    if !names.contains(&copy_name.to_owned()) {
        return true;
    }
    let _ = Copy::known(machine, copy_name.to_owned()).end();
    let _ = Copy::known(machine, copy_name.to_owned()).drop();
    let Ok(after) = machine::names(machine) else {
        return false;
    };
    assert!(after.len() <= names.len() + 1024);
    !after.contains(&copy_name.to_owned())
}

fn execute_reserved(
    machine: &'static dyn Machine,
    repo: &Repo,
    signal: &Arc<ShadowSignal>,
    (is_ended, stop): (&Arc<AtomicBool>, &ShadowStop),
    (lease, check_home, project): (&mut Option<ShadowLease>, &Path, &str),
    (budget, prepared, copy_name): (&mut ShadowBudget, PreparedShadow, String),
) -> Result<bool> {
    let key = (prepared.row.run, prepared.row.verify_ms, prepared.row.seat);
    let started = Instant::now();
    if let Some(why) = prelaunch_cancel(machine, repo, signal, is_ended, stop) {
        let done_ms = now_ms()?;
        let actual_ms = shadow_occupancy_ms(started.elapsed().as_nanos());
        budget.settle(done_ms, actual_ms)?;
        save_budget(check_home, project, budget)?;
        repo.shadow_finish(
            key,
            ("skipped", "unknown", Some(why)),
            (done_ms, Some(actual_ms)),
        )?;
        return Ok(true);
    }
    let (cancel, joined) = thread::scope(|scope| {
        let exec = scope.spawn(|| {
            let mut sandbox = ShadowSandbox {
                machine,
                name: copy_name.clone(),
                is_ended: is_ended.clone(),
                lease,
            };
            let claim = Claim {
                title: "shadow".into(),
                probe: prepared.test,
                ..Claim::default()
            };
            let tests = [(&claim, &prepared.plan.recipe)];
            observed_with_secs(
                &mut sandbox,
                (&prepared.plan, &prepared.snapshot),
                &tests,
                prepared.patches,
                Some(SHADOW_TEST_SECS),
            )
        });
        let cancel = watch_execution(
            (machine, repo, signal),
            (is_ended, stop),
            budget,
            (&exec, &copy_name, started),
        );
        let joined = exec.join();
        (cancel, joined)
    });
    if !confirm_copy_gone(machine, &copy_name) {
        return Ok(false);
    }
    let done_ms = now_ms()?;
    let actual_ms = shadow_occupancy_ms(started.elapsed().as_nanos());
    budget.settle(done_ms, actual_ms)?;
    save_budget(check_home, project, budget)?;
    let (state, outcome, why) = classify_run(cancel, joined);
    assert!(matches!(state, "done" | "skipped"));
    repo.shadow_finish(key, (state, outcome, why), (done_ms, Some(actual_ms)))?;
    Ok(true)
}

fn check_watch_cancel(
    (machine, repo, signal): (&'static dyn Machine, &Repo, &Arc<ShadowSignal>),
    (is_ended, stop): (&Arc<AtomicBool>, &ShadowStop),
    budget: &ShadowBudget,
    started: Instant,
    deadline_ms: u64,
) -> Option<ShadowCancel> {
    assert!(deadline_ms > 0);
    let now = now_ms().unwrap_or(0);
    let pressure = signal.snapshot();
    let (waiting_tickets, capacity_lost) =
        machine::shadow_watch_room(machine, &repo.project()).unwrap_or((1, true));
    let watch = ShadowWatch {
        queued_checks: pressure.queued_checks,
        due_recheck: pressure.due_recheck,
        pressure_latched: signal.take_latched(),
        waiting_tickets,
        capacity_lost,
        paused_or_stopped: is_ended.load(Ordering::Acquire)
            || stop.is_stopped()
            || repo.is_paused().unwrap_or(true),
        higher_priority: crate::idle::has_hourly_due(repo).unwrap_or(false),
        elapsed_ms: started.elapsed().as_millis() as u64,
        deadline_ms,
        rolling_shadow_ms: if now > 0 {
            budget.rolling_ms(now, false).unwrap_or(u64::MAX)
        } else {
            u64::MAX
        },
        reserve_ms: SHADOW_RESERVE_MS,
        check_window_ms: if now > 0 {
            repo.shadow_check_window_ms(now).ok().flatten().unwrap_or(0)
        } else {
            0
        },
    };
    assert_eq!(watch.reserve_ms, SHADOW_RESERVE_MS);
    shadow_cancel(watch)
}

fn watch_execution(
    (machine, repo, signal): (&'static dyn Machine, &Repo, &Arc<ShadowSignal>),
    (is_ended, stop): (&Arc<AtomicBool>, &ShadowStop),
    budget: &ShadowBudget,
    (exec, copy_name, started): (&thread::ScopedJoinHandle<'_, Observed>, &str, Instant),
) -> Option<ShadowCancel> {
    assert!(copy_name.starts_with("temp-"));
    let deadline_ms = SHADOW_TEST_SECS * 1000;
    let mut cancelled = None;
    loop {
        if !exec.is_finished() {
            thread::sleep(POLL);
        }
        let finished = exec.is_finished();
        if cancelled.is_none()
            && let Some(reason) = check_watch_cancel(
                (machine, repo, signal),
                (is_ended, stop),
                budget,
                started,
                deadline_ms,
            )
        {
            cancelled = Some(reason);
            is_ended.store(true, Ordering::SeqCst);
            if !finished {
                let name = copy_name.to_owned();
                thread::spawn(move || {
                    let _ = Copy::known(machine, name).end();
                });
            }
        }
        if finished {
            break;
        }
    }
    assert!(exec.is_finished());
    cancelled
}

fn classify_run(
    cancel: Option<ShadowCancel>,
    joined: std::thread::Result<Observed>,
) -> (&'static str, &'static str, Option<&'static str>) {
    if let Some(reason) = cancel {
        let why = reason.why();
        assert!(!why.is_empty());
        return ("skipped", "unknown", Some(why));
    }
    let Ok(result) = joined else {
        return ("skipped", "unknown", Some("error"));
    };
    let outcome = match result {
        Ok(seen) => {
            assert_eq!(seen.len(), 1);
            classify_observations(&seen[0].1)
        }
        Err(error) => classify_error(&error),
    };
    assert!(matches!(outcome.0, "done" | "skipped"));
    outcome
}

fn classify_observations(
    obs: &[Observation; REPLAYS],
) -> (&'static str, &'static str, Option<&'static str>) {
    assert_eq!(obs.len(), REPLAYS);
    let classified = if reproduced(obs).is_some() {
        ("done", "fail", None)
    } else if obs.iter().all(|one| *one == Observation::Pass) {
        ("done", "pass", None)
    } else if obs.contains(&Observation::TimedOut) {
        ("done", "unknown", Some("timed_out"))
    } else if obs.contains(&Observation::Other) {
        ("done", "unknown", Some("broken"))
    } else {
        ("done", "unknown", Some("unsteady"))
    };
    assert_eq!(classified.1 == "unknown", classified.2.is_some());
    classified
}

fn classify_error(error: &anyhow::Error) -> (&'static str, &'static str, Option<&'static str>) {
    let found = error.downcast_ref::<Unavailable>().copied();
    let why = match found {
        Some(why) if why == machine::LATE => "timed_out",
        Some(why) if why == machine::CROWDED => "memory",
        Some(why) if why == machine::COPY_GONE => "copy_gone",
        Some(Unavailable::BUSY) => "preempted",
        Some(Unavailable::FULL | Unavailable::MACHINE) => "infra",
        _ => "error",
    };
    assert!(!why.is_empty());
    assert!(why.is_ascii());
    ("skipped", "unknown", Some(why))
}
