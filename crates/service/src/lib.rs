mod batch;
mod delivery;
mod look;
mod notice;
pub use look::{FETCH_MS_MAX, INVENTORY_MS_MAX, LOOK_AGAIN_MS, LOOK_RETRY_MS, Look, look_out};
pub use notice::{notify, notify_all, status};

use anyhow::{Context, Result};
use delivery::Login;
use notice::WORK;
use serde_json::{Value, json};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use symbiote_core::pace::DAY_MS;
use symbiote_core::schedule::Backoff;
use symbiote_engine::acceptance::SignIn;
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::{Event, Held, Repo, Runtime, Workers, sweep};
use symbiote_providers::budget::Pace;
use symbiote_providers::idle;
use symbiote_providers::machine::Machine;
use symbiote_providers::sandbox;

pub const DAY_SECS: u64 = DAY_MS / 1000;
const SIGNALS_PER_TICK_MAX: usize = 64;
const _: () = {
    assert!(DAY_MS.is_multiple_of(1000));
    assert!(DAY_SECS > 0);
    assert!(SIGNALS_PER_TICK_MAX > 0);
};

pub struct Settings {
    pub home: PathBuf,
    pub runtime: Option<Runtime>,
    pub hunts_per_day: u32,
    pub interval_secs: u64,
    pub once: bool,
    pub auto_land: bool,
    pub stop: fn() -> bool,
}

pub trait Host: Sync {
    type Access: SignIn;
    const MACHINE: &'static dyn Machine;
    fn access(&self) -> Self::Access;
    fn pace(&self) -> Result<Pace>;
    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a>;
    fn tidy(&self, project: &str) -> Result<()>;
    fn advisories(&self) -> impl AdvisorySource + Send + 'static;
    fn show(&self, event: Event);
    fn report(&self, value: Value);
}

struct Service<'a, H> {
    repo: &'a Repo,
    settings: &'a Settings,
    host: &'a H,
}

struct Watch<S: SignIn> {
    signal: UnixDatagram,
    access: Login<S>,
    is_woken: bool,
    last_sync: Option<Instant>,
    held: Held,
}

pub fn run<H: Host>(repo: &Repo, settings: &Settings, host: &H) -> Result<()> {
    assert!(settings.hunts_per_day > 0);
    assert!(settings.interval_secs <= DAY_SECS);
    assert!(!settings.auto_land || !repo.automatic()?);
    std::fs::create_dir_all(&settings.home)?;
    let service = Service {
        repo,
        settings,
        host,
    };
    let socket = notice::socket(&settings.home, repo);
    let signal = notice::listen(&socket)?;
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        if !settings.once {
            let is_over = || is_over.load(Ordering::Relaxed) || service.stopped();
            let is_ready = || !repo.is_paused().unwrap_or(true);
            scope.spawn(move || idle::keep(H::MACHINE, (repo, settings.runtime), is_over));
            scope.spawn(move || {
                look_out(
                    (repo, settings.runtime),
                    || host.advisories(),
                    is_ready,
                    is_over,
                )
            });
        }
        let watched = service.watch(signal);
        is_over.store(true, Ordering::Relaxed);
        watched
    })?;
    std::fs::remove_file(socket)?;
    service.mark("stopped", 0)
}

impl<H: Host> Service<'_, H> {
    fn watch(&self, signal: UnixDatagram) -> Result<()> {
        let mut watch = Watch {
            signal,
            access: Login::default(),
            is_woken: true,
            last_sync: None,
            held: Held::new(),
        };
        let mut backoff = Backoff::default();
        while !self.stopped() {
            watch.drain_signals()?;
            let (reason, planned_secs) = match self.batch(&mut watch) {
                Ok(next) => next,
                Err(error) if self.settings.once => return Err(error),
                Err(error) => {
                    eprintln!("Starting over: {error:#}");
                    (failure_reason(&error), None)
                }
            };
            let delay_secs = backoff.delay(planned_secs).min(DAY_SECS);
            assert!(delay_secs <= DAY_SECS);
            assert!(delay_secs > 0 || planned_secs.is_some());
            self.mark(reason, delay_secs)?;
            if self.settings.once || self.stopped() {
                break;
            }
            if delay_secs > 0 {
                let wait = Some(Duration::from_secs(delay_secs));
                watch.signal.set_read_timeout(wait)?;
                watch.receive()?;
            }
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        (self.settings.stop)()
    }

    fn mark(&self, event: &str, delay_secs: u64) -> Result<()> {
        assert!(!event.is_empty());
        assert!(delay_secs <= DAY_SECS);
        let value = notice::served(self.repo, event, delay_secs, self.settings.hunts_per_day)?;
        self.host.report(value);
        Ok(())
    }

    fn recover(&self) -> Result<()> {
        let pace = Pace::acquire_in(&self.settings.home, None)?;
        pace.cut_off(&self.repo.project())?;
        let closed = self.repo.recover_workers()?;
        pace.enter(self.repo)?;
        assert!(closed.iter().all(|id| *id > 0));
        if !closed.is_empty() {
            let event = json!({"event":"interrupted_workers_closed","ids":closed});
            self.host.report(event);
        }
        let swept = sweep(&self.settings.home);
        if let Err(error) = swept.and(self.host.tidy(&self.repo.project())) {
            eprintln!("Left copies behind: {error:#}");
        }
        Ok(())
    }
}

fn failure_reason(error: &anyhow::Error) -> &'static str {
    if let Some(failure) = error.downcast_ref::<sandbox::Unavailable>() {
        failure.0
    } else if format!("{error:#}").contains("GitHub") {
        "github_attention"
    } else {
        "controller_error"
    }
}

impl<S: SignIn> Watch<S> {
    fn drain_signals(&mut self) -> Result<()> {
        self.signal.set_nonblocking(true)?;
        for _ in 0..SIGNALS_PER_TICK_MAX {
            if !self.receive()? {
                break;
            }
        }
        self.signal.set_nonblocking(false)?;
        Ok(())
    }

    fn receive(&mut self) -> Result<bool> {
        use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
        let mut bytes = [0u8; WORK.len() + 1];
        match self.signal.recv(&mut bytes) {
            Ok(size) => {
                if &bytes[..size] == WORK {
                    self.access.renew();
                    self.last_sync = None;
                }
                self.is_woken = true;
                Ok(true)
            }
            Err(error) if matches!(error.kind(), WouldBlock | TimedOut | Interrupted) => Ok(false),
            Err(error) => Err(error).context("controller wait failed"),
        }
    }
}
