use super::{Attach, DAY_SECS, STOP, day, describe, report};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use symbiote_core::Outcome;
use symbiote_engine::{Controller, Options, Repo, atomic, now_ms, storage_home};
use symbiote_providers::github::Github;
use symbiote_providers::{Boat, Boundless, Team, budget, github::Access};
const RETRY_MAX_SECS: u64 = 600;
const DELIVERY_WAIT_SECS: u64 = 60;
const REMOTE_WAKE_SECS: u64 = 300;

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
    paused: bool,
}

impl Login {
    fn open(&mut self, repo: &Repo, once: bool) -> Result<Option<Github>> {
        if self.paused {
            return Ok(None);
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
            self.waiting = Some(task);
            return Ok(None);
        }
        let (session, result) = task
            .join()
            .map_err(|_| anyhow::anyhow!("GitHub login stopped"))?;
        self.session = Some(session);
        self.paused = result.is_err();
        result.map(Some)
    }
}

struct RebaseTeam;

impl symbiote_engine::Workers for RebaseTeam {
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

fn sync_remote_head(repo: &Repo, args: &Attach, access: &mut Login, etag: &mut Option<String>) {
    let Ok(policy) = repo.github_policy() else {
        return;
    };
    let Ok(Some(client)) = access.open(repo, args.once) else {
        return;
    };
    if let Ok(Some(head)) = client.branch_changed(&policy, etag)
        && repo.base().ok().is_some_and(|b| b.head != head)
    {
        let _ = repo.refresh();
    }
}

fn batch(
    repo: &Repo,
    args: &Attach,
    json: bool,
    access: &mut Login,
    etag: &mut Option<String>,
    failed_baseline_head: &mut Option<String>,
) -> Result<(&'static str, u64)> {
    let state = repo.state()?;
    if state.suspended.is_none()
        && let Some(delivery) = &state.delivery
    {
        let client = access.open(repo, args.once);
        let attempt = client.and_then(|client| {
            if let Some(client) = client {
                mark(repo, "delivery", 0, json)?;
                let mut rebaser = RebaseTeam;
                repo.accept_with(delivery.id, || Ok(client), Some(&mut rebaser))
            } else {
                Ok(json!({"event": if access.paused {"github_attention"} else {"github_login_pending"},"id":delivery.id}))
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
            &serde_json::to_vec(&json!({"event":notice,"id":delivery.id,"since_ms":now_ms()?}))?,
        )?;
        match attempt {
            Ok(answer) => report(answer, json),
            Err(error) => {
                let reason = if format!("{error:#}").contains("GitHub") {
                    "github_attention"
                } else {
                    "review_attention"
                };
                mark(repo, reason, 0, json)?;
                if args.once {
                    return Err(error);
                }
            }
        }
        if args.once || stopped() {
            return Ok(("delivery", 0));
        }
        if repo.state()?.delivery.is_some() {
            return Ok(("delivery_waiting", DELIVERY_WAIT_SECS));
        }
    }
    sync_remote_head(repo, args, access, etag);
    let current_head = repo.base().ok().map(|b| b.head);
    if let Some(bad) = failed_baseline_head.as_deref() {
        if current_head.as_deref() == Some(bad) {
            return Ok(("baseline_failed", REMOTE_WAKE_SECS));
        }
        *failed_baseline_head = None;
    }
    let state = repo.state()?;
    if state.budget.day == day()? && state.budget.rounds >= args.rounds_per_day {
        return Ok((
            "daily_limit",
            DAY_SECS - SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() % DAY_SECS,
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
        let mut wait = pace.wait_ms.div_ceil(1000);
        if repo.state()?.delivery.is_some() {
            wait = wait.min(DELIVERY_WAIT_SECS);
        }
        return Ok(("provider_budget", wait));
    }
    let ready = repo.work_base()?;
    let width = if args.once { 1 } else { pace.width() };
    ensure!(width > 0, "empty allowance");
    mark(repo, "working", 0, json)?;
    let records = std::thread::scope(|scope| {
        let mut jobs = vec![];
        for idx in 0..width {
            let github = Some(ready.clone());
            let pace = &pace;
            jobs.push(scope.spawn(move || {
                for _ in 0..(idx as u64 * 2) {
                    if stopped() {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                let mut team = Team {
                    model: Boundless::from_env(pace, stopped)?,
                    sandbox: Boat,
                };
                let mut emit = |event| describe(event, json);
                Controller {
                    repo,
                    options: Options {
                        github,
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
            }));
        }
        jobs.into_iter()
            .map(|j| j.join().map_err(|_| anyhow::anyhow!("worker stopped"))?)
            .collect::<Result<Vec<_>>>()
    });
    pace.finish()?;
    let results = records?
        .into_iter()
        .flatten()
        .map(|r| r.outcome)
        .collect::<Vec<_>>();
    if results.contains(&Outcome::BaselineFailed) {
        *failed_baseline_head = current_head;
        return Ok(("baseline_failed", REMOTE_WAKE_SECS));
    }
    if results.contains(&Outcome::Ready) {
        return Ok(("ready", 0));
    }
    if results.is_empty() || results.iter().all(|o| *o == Outcome::Interrupted) {
        return Ok(("interrupted", 1));
    }
    Ok(("complete", args.interval))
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
                failed_baseline_head = None;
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
