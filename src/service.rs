use super::{Attach, DAY_SECS, STOP, day, describe, report};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use symbiote_core::Outcome;
use symbiote_engine::{Controller, Options, Repo, atomic, now_ms, storage_home};
use symbiote_providers::github::Github;
use symbiote_providers::{Boat, Boundless, Team, budget, github::Access};
const RETRY_MAX_SECS: u64 = 600;
const DELIVERY_WAIT_SECS: u64 = 15;
const DELIVERY_STEPS_MAX: usize = 4;
const REMOTE_WAKE_SECS: u64 = 300;
const READY_QUEUE_MAX: usize = 12;
const STAGGER_MS: u64 = 500;
const STAGGER_MAX_MS: u64 = 3000;
const CONSECUTIVE_INTERRUPTS_MAX: usize = 3;

fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

fn socket(repo: &Repo) -> Result<std::path::PathBuf> {
    let mut name = DefaultHasher::new();
    repo.state_dir.hash(&mut name);
    Ok(storage_home()?.join(format!("notice-{:016x}.sock", name.finish())))
}

pub fn notify(repo: &Repo) -> Result<()> {
    ensure!(repo.running()?, "no active controller");
    UnixDatagram::unbound()?.send_to(b"work", socket(repo)?)?;
    Ok(())
}

pub fn status(repo: &Repo) -> Value {
    let mut value: Value = std::fs::read(repo.state_dir.join("service.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if let Some(review) = std::fs::read(repo.state_dir.join("review-state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        && repo
            .state()
            .ok()
            .and_then(|s| s.delivery)
            .is_some_and(|job| Some(job.id) == review["id"].as_u64())
    {
        value["review"] = review;
    }
    value
}

fn mark(repo: &Repo, event: &str, delay: u64, json: bool) -> Result<()> {
    let attention = repo
        .report(50)
        .ok()
        .and_then(|r| r.get("attention").cloned())
        .unwrap_or_else(|| json!([]));
    let value = json!({
        "event": event,
        "since_ms": now_ms()?,
        "pid": std::process::id(),
        "wait_secs": delay,
        "attention": attention,
    });
    atomic(
        &repo.state_dir,
        "service.json",
        &serde_json::to_vec(&value)?,
    )?;
    report(value, json);
    Ok(())
}

#[derive(Default)]
struct Login {
    waiting: Option<JoinHandle<(Access, Result<Github>)>>,
    session: Option<Access>,
    client: Option<Github>,
    paused: bool,
    paused_revision: Option<u64>,
}

impl Login {
    fn invalidate(&mut self) {
        self.client = None;
    }

    fn open(&mut self, repo: &Repo, once: bool) -> Result<Option<Github>> {
        if self.paused {
            let rev = symbiote_providers::github::revision().ok();
            if rev.is_some() && rev != self.paused_revision {
                self.paused = false;
                self.paused_revision = None;
                self.client = None;
            } else {
                return Ok(None);
            }
        }
        if let Some(client) = &self.client {
            return Ok(Some(client.clone()));
        }
        let task = if let Some(task) = self.waiting.take() {
            task
        } else {
            let path = socket(repo)?;
            let mut session = self.session.take().unwrap_or_default();
            std::thread::spawn(move || {
                let result = session.open();
                if let Ok(sender) = UnixDatagram::unbound() {
                    let _ = sender.set_nonblocking(true);
                    let _ = sender.send_to(b"auth", path);
                }
                (session, result)
            })
        };
        if !once && !task.is_finished() {
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(50));
                if task.is_finished() {
                    break;
                }
            }
        }
        if !once && !task.is_finished() {
            self.waiting = Some(task);
            return Ok(None);
        }
        let (session, result) = task
            .join()
            .map_err(|_| anyhow::anyhow!("GitHub login stopped"))?;
        self.session = Some(session);
        self.paused = result.is_err();
        self.paused_revision = self
            .paused
            .then(|| symbiote_providers::github::revision().ok())
            .flatten();
        if let Ok(ref gh) = result {
            self.client = Some(gh.clone());
        }
        result.map(Some)
    }
}

struct RebaseTeam<'a>(Option<&'a budget::Pace>);

impl symbiote_engine::Workers for RebaseTeam<'_> {
    fn execute(
        &mut self,
        step: &symbiote_core::Step,
        plan: &symbiote_engine::Plan,
        snapshot: &symbiote_engine::Snapshot,
        meter: &mut symbiote_engine::Meter,
    ) -> Result<symbiote_core::Reply> {
        if matches!(
            step,
            symbiote_core::Step::Baseline
                | symbiote_core::Step::Prove(_)
                | symbiote_core::Step::Verify(_)
        ) {
            return symbiote_providers::check_sandbox(&mut Boat, step, plan, snapshot, meter);
        }
        if let Some(pace) = self.0 {
            let mut team = Team {
                model: Boundless::for_follow_up(pace, stopped)?,
                sandbox: Boat,
            };
            return team.execute(step, plan, snapshot, meter);
        }
        let pace = budget::Pace::acquire()?;
        let mut team = Team {
            model: Boundless::for_follow_up(&pace, stopped)?,
            sandbox: Boat,
        };
        let reply = team.execute(step, plan, snapshot, meter)?;
        pace.finish()?;
        Ok(reply)
    }
}

fn poll_delivery(
    repo: &Repo,
    args: &Attach,
    json: bool,
    access: &mut Login,
    last_delivery_check: &mut Option<(u64, Instant)>,
    shared_pace: Option<&budget::Pace>,
) -> Result<(bool, bool)> {
    let state = repo.state()?;
    let Some(delivery) = &state.delivery else {
        *last_delivery_check = None;
        return Ok((false, false));
    };
    let due = args.once
        || last_delivery_check.is_none_or(|(id, at)| {
            id != delivery.id || at.elapsed() >= Duration::from_secs(DELIVERY_WAIT_SECS)
        });
    let mut had_error = false;
    if due {
        for _ in 0..DELIVERY_STEPS_MAX {
            let current = repo.state()?;
            let Some(job) = current.delivery.clone() else {
                *last_delivery_check = None;
                return Ok((false, false));
            };
            let client = access.open(repo, args.once);
            let attempt = client.and_then(|client| {
                if let Some(client) = client {
                    if shared_pace.is_none() {
                        mark(repo, "delivery", 0, json)?;
                    }
                    let mut rebaser = RebaseTeam(shared_pace);
                    repo.accept_with(job.id, || Ok(client), Some(&mut rebaser))
                } else {
                    Ok(json!({"event": if access.paused {"github_attention"} else {"github_login_pending"},"id":job.id}))
                }
            });
            let notice = match &attempt {
                Ok(v) => v["event"].as_str().unwrap_or("delivery"),
                Err(_) if access.paused => "github_attention",
                Err(_) => "review_attention",
            };
            atomic(
                &repo.state_dir,
                "review-state.json",
                &serde_json::to_vec(&json!({"event":notice,"id":job.id,"since_ms":now_ms()?}))?,
            )?;
            match attempt {
                Ok(answer) => {
                    *last_delivery_check = Some((job.id, Instant::now()));
                    report(answer, json);
                }
                Err(error) => {
                    had_error = true;
                    access.invalidate();
                    let reason = if format!("{error:#}").contains("GitHub") {
                        "github_attention"
                    } else {
                        "review_attention"
                    };
                    mark(repo, reason, 0, json)?;
                    if args.once {
                        return Err(error);
                    }
                    break;
                }
            }
            let updated = repo.state()?;
            let Some(next) = &updated.delivery else {
                *last_delivery_check = None;
                break;
            };
            let advanced_job = next.id != job.id;
            let rebased_ready = next.id == job.id
                && matches!(next.phase, symbiote_core::accept::Phase::Preparing)
                && next.base() != job.base();
            if args.once || stopped() || (!advanced_job && !rebased_ready) {
                break;
            }
        }
    }
    let after = repo.state()?;
    if !had_error
        && !args.once
        && !stopped()
        && shared_pace.is_none()
        && after.suspended.is_none()
        && after.jobs.is_empty()
        && let Some(active) = &after.delivery
        && matches!(active.phase, symbiote_core::accept::Phase::Monitoring(_))
        && !after.queue.is_empty()
    {
        let mut rebaser = RebaseTeam(None);
        if let Ok(Some(result)) = repo.pre_rebase_next(&mut rebaser) {
            report(result, json);
            *last_delivery_check = None;
        }
    }
    let after = repo.state()?;
    Ok((after.delivery.is_some(), had_error))
}

fn sync_remote_head(repo: &Repo, args: &Attach, access: &mut Login, etag: &mut Option<String>) {
    let Ok(policy) = repo.github_policy() else {
        return;
    };
    let Ok(Some(client)) = access.open(repo, args.once) else {
        return;
    };
    match client.branch_changed(&policy, etag) {
        Ok(Some(head)) if repo.base().ok().is_some_and(|b| b.head != head) => {
            let _ = repo.refresh();
        }
        Err(_) => access.invalidate(),
        _ => {}
    }
}

fn batch(
    repo: &Repo,
    args: &Attach,
    json: bool,
    access: &mut Login,
    etag: &mut Option<String>,
    failed_baseline_head: &mut Option<String>,
    last_delivery_check: &mut Option<(u64, Instant)>,
) -> Result<(&'static str, u64)> {
    let state = repo.state()?;
    if state.suspended.is_some() {
        return Ok(("delivery_suspended", REMOTE_WAKE_SECS));
    }
    let (mut delivery_active, had_error) =
        poll_delivery(repo, args, json, access, last_delivery_check, None)?;
    if state.delivery.is_some() && (args.once || stopped()) {
        return Ok(("delivery", 0));
    }
    if had_error {
        return Ok(("delivery_waiting", DELIVERY_WAIT_SECS));
    }
    let after = repo.state()?;
    if after.suspended.is_some() {
        return Ok(("delivery_suspended", REMOTE_WAKE_SECS));
    }
    if delivery_active && after.queue.len() >= READY_QUEUE_MAX {
        return Ok(("delivery_waiting", DELIVERY_WAIT_SECS));
    }
    if !delivery_active && !access.paused && access.waiting.is_none() {
        sync_remote_head(repo, args, access, etag);
    }
    let cap_wait = |secs: u64, active_delivery: bool, immediate: bool| {
        if active_delivery && immediate {
            0
        } else if active_delivery {
            secs.min(DELIVERY_WAIT_SECS)
        } else {
            secs
        }
    };
    let immediate_delivery = last_delivery_check.is_none();
    let current_head = repo.base().ok().map(|b| b.head);
    if let Some(bad) = failed_baseline_head.as_deref() {
        if current_head.as_deref() == Some(bad) {
            return Ok((
                "baseline_failed",
                cap_wait(REMOTE_WAKE_SECS, delivery_active, immediate_delivery),
            ));
        }
        *failed_baseline_head = None;
    }
    let state = repo.state()?;
    if state.budget.day == day()? && state.budget.rounds >= args.rounds_per_day {
        return Ok((
            "daily_limit",
            cap_wait(
                DAY_SECS - SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() % DAY_SECS,
                delivery_active,
                immediate_delivery,
            ),
        ));
    }
    let pace = budget::Pace::acquire()?;
    if !args.once && (pace.wait_ms == 0 || pace.resting()) {
        match symbiote_providers::seeds::slice(repo, &pace, &mut Boat) {
            Ok(true) => {
                pace.finish()?;
                return Ok(("simulation", 0));
            }
            Ok(false) => {}
            Err(_) => mark(repo, "simulation_error", 0, json)?,
        }
    }
    if pace.wait_ms > 0 {
        let wait = cap_wait(
            pace.wait_ms.div_ceil(1000),
            delivery_active,
            immediate_delivery,
        );
        return Ok(("provider_budget", wait));
    }
    let mut ready = repo.work_base()?;
    let initial_width = if args.once { 1 } else { pace.width() };
    ensure!(initial_width > 0, "empty allowance");
    mark(repo, "working", 0, json)?;
    let mut ramp_baseline = pace.account_snapshot();
    let mut last_ramp = Instant::now();
    let mut last_head_sync = Instant::now();
    let mut results = Vec::new();
    let mut first_error: Option<anyhow::Error> = None;
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel::<Result<Option<symbiote_engine::Record>>>();
        let mut active = 0usize;
        let mut draining = false;
        let mut consecutive_interrupts = 0usize;
        let spawn_worker =
            |stagger_ms: u64,
             github: symbiote_engine::acceptance::Preflight,
             tx: std::sync::mpsc::Sender<Result<Option<symbiote_engine::Record>>>| {
                let pace = &pace;
                scope.spawn(move || {
                    let res = (|| -> Result<Option<symbiote_engine::Record>> {
                        let mut left = stagger_ms;
                        while left > 0 {
                            if stopped() {
                                return Ok(None);
                            }
                            let step = left.min(250);
                            std::thread::sleep(Duration::from_millis(step));
                            left -= step;
                        }
                        let mut team = Team {
                            model: Boundless::from_env(pace, stopped)?,
                            sandbox: Boat,
                        };
                        let mut emit = |event| describe(event, json);
                        Controller {
                            repo,
                            options: Options {
                                github: Some(github),
                                day: day()?,
                                rounds_per_day: args.rounds_per_day,
                                auto_land: false,
                                runtime: args.runtime,
                                agent: None,
                                stop: stopped,
                            },
                            emit: &mut emit,
                        }
                        .round(&mut team)
                    })();
                    let _ = tx.send(res);
                });
            };
        for idx in 0..initial_width {
            let stagger = ((idx as u64) * STAGGER_MS).min(STAGGER_MAX_MS);
            spawn_worker(stagger, ready.clone(), tx.clone());
            active += 1;
        }
        if args.once {
            draining = true;
        }
        while active > 0 {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Ok(Some(record))) => {
                    active -= 1;
                    let outcome = record.outcome;
                    results.push(outcome);
                    if outcome == Outcome::Interrupted {
                        consecutive_interrupts += 1;
                        if consecutive_interrupts >= CONSECUTIVE_INTERRUPTS_MAX {
                            draining = true;
                        }
                    } else {
                        consecutive_interrupts = 0;
                    }
                    if outcome == Outcome::BaselineFailed {
                        draining = true;
                    }
                    if outcome == Outcome::Ready {
                        *last_delivery_check = None;
                    }
                }
                Ok(Ok(None)) => {
                    active -= 1;
                    draining = true;
                }
                Ok(Err(err)) => {
                    active -= 1;
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    draining = true;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if stopped() {
                draining = true;
                continue;
            }
            if let Ok((active_deliv, deliv_err)) =
                poll_delivery(repo, args, json, access, last_delivery_check, Some(&pace))
            {
                delivery_active = active_deliv;
                if deliv_err {
                    draining = true;
                }
            }
            if !delivery_active
                && !access.paused
                && access.waiting.is_none()
                && last_head_sync.elapsed() >= Duration::from_secs(REMOTE_WAKE_SECS)
            {
                sync_remote_head(repo, args, access, etag);
                if let Ok(base) = repo.work_base() {
                    ready = base;
                }
                last_head_sync = Instant::now();
            }
            if draining {
                continue;
            }
            let Ok(st) = repo.state() else {
                draining = true;
                continue;
            };
            let today = day().unwrap_or(st.budget.day);
            if st.suspended.is_some()
                || (st.budget.day == today
                    && st.budget.rounds.saturating_add(active as u32) >= args.rounds_per_day)
                || (delivery_active && st.queue.len() >= READY_QUEUE_MAX)
            {
                draining = true;
                continue;
            }
            let allow_ramp = last_ramp.elapsed() >= Duration::from_secs(DELIVERY_WAIT_SECS);
            match pace.live_width(&mut ramp_baseline, allow_ramp) {
                Ok((target_width, resting)) => {
                    if allow_ramp {
                        last_ramp = Instant::now();
                    }
                    if resting || target_width == 0 {
                        draining = true;
                    } else {
                        while active < target_width && !stopped() {
                            spawn_worker(0, ready.clone(), tx.clone());
                            active += 1;
                        }
                    }
                }
                Err(_) => draining = true,
            }
        }
    });
    pace.finish()?;
    if let Some(err) = first_error
        && results.is_empty()
    {
        return Err(err);
    }
    if results.contains(&Outcome::BaselineFailed) {
        *failed_baseline_head = current_head;
        return Ok((
            "baseline_failed",
            cap_wait(
                REMOTE_WAKE_SECS,
                delivery_active,
                last_delivery_check.is_none(),
            ),
        ));
    }
    if results.contains(&Outcome::Ready) {
        *last_delivery_check = None;
        return Ok(("ready", 0));
    }
    if results.is_empty() || results.iter().all(|o| *o == Outcome::Interrupted) {
        return Ok(("interrupted", 1));
    }
    Ok((
        "complete",
        cap_wait(
            args.interval,
            delivery_active,
            last_delivery_check.is_none(),
        ),
    ))
}

pub fn run(repo: &Repo, args: &Attach, json: bool) -> Result<()> {
    std::fs::create_dir_all(storage_home()?)?;
    let socket_path = socket(repo)?;
    if socket_path.try_exists()? {
        use std::os::unix::fs::FileTypeExt;
        ensure!(
            socket_path.symlink_metadata()?.file_type().is_socket(),
            "invalid controller endpoint"
        );
        std::fs::remove_file(&socket_path)?;
    }
    let signal = UnixDatagram::bind(&socket_path)?;
    let wake = socket_path.clone();
    ctrlc::set_handler(move || {
        STOP.store(true, Ordering::Relaxed);
        if let Ok(sender) = UnixDatagram::unbound() {
            let _ = sender.send_to(b"stop", &wake);
        }
    })?;
    let mut access = Login::default();
    let mut branch_etag: Option<String> = None;
    let mut failed_baseline_head: Option<String> = None;
    let mut last_delivery_check: Option<(u64, Instant)> = None;
    let mut backoff = 1;
    let closed = repo.recover_workers()?;
    if !closed.is_empty() {
        report(
            json!({"event":"interrupted_workers_closed","ids":closed}),
            json,
        );
    }
    while !stopped() {
        signal.set_nonblocking(true)?;
        let mut bytes = [0u8; 4];
        while let Ok(n) = signal.recv(&mut bytes) {
            if &bytes[..n] == b"work" {
                access.paused = false;
                access.invalidate();
                failed_baseline_head = None;
                last_delivery_check = None;
            }
        }
        signal.set_nonblocking(false)?;
        let (reason, mut delay) = match batch(
            repo,
            args,
            json,
            &mut access,
            &mut branch_etag,
            &mut failed_baseline_head,
            &mut last_delivery_check,
        ) {
            Ok(v) => v,
            Err(error) if args.once => return Err(error),
            Err(error) => {
                let text = format!("{error:#}");
                let reason = if text.contains("Boat") {
                    "boat_unavailable"
                } else if text.contains("GitHub") {
                    "github_attention"
                } else {
                    "controller_error"
                };
                repo.recover_workers()?;
                (reason, 1)
            }
        };
        if delay == 1 && reason != "complete" && reason != "provider_budget" {
            delay = backoff;
            backoff = (backoff * 2).min(RETRY_MAX_SECS);
        } else {
            backoff = 1;
        }
        mark(repo, reason, delay, json)?;
        if args.once || stopped() {
            break;
        }
        if delay > 0 || reason == "baseline_failed" {
            signal.set_read_timeout((delay > 0).then_some(Duration::from_secs(delay)))?;
            let mut bytes = [0u8; 4];
            match signal.recv(&mut bytes) {
                Ok(n) => {
                    if &bytes[..n] == b"work" {
                        access.paused = false;
                        failed_baseline_head = None;
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e).context("controller wait failed"),
            }
        }
    }
    std::fs::remove_file(socket_path)?;
    mark(repo, "stopped", 0, json)
}
