mod batch;
mod delivery;
mod look;
mod notice;
pub use look::{FETCH_MS_MAX, INVENTORY_MS_MAX, LOOK_AGAIN_MS, LOOK_RETRY_MS, Look, look_out};
pub use notice::{notify, notify_all, status, take_over};

use anyhow::{Context, Result};
use batch::TICK_SECS;
use delivery::Login;
use notice::WORK;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::net::UnixDatagram;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use symbiote_core::pace::DAY_MS;
use symbiote_core::schedule::{Backoff, CheckTurns};
use symbiote_engine::acceptance::SignIn;
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::shadow::{ShadowSignal, channel as shadow_channel};
use symbiote_engine::{Event, Held, Lease, Repo, Runtime, Workers, sweep};
use symbiote_providers::budget::Pace;
use symbiote_providers::idle::{self, ShadowControl};
use symbiote_providers::machine::Machine;
use symbiote_providers::sandbox;
use symbiote_providers::shadow::ShadowStop;

pub const DAY_SECS: u64 = DAY_MS / 1000;
const SIGNALS_PER_TICK_MAX: usize = 64;
const SHADOW_LEAVE_POLL: Duration = Duration::from_millis(20);
const _: () = {
    assert!(DAY_MS.is_multiple_of(1000));
    assert!(DAY_SECS > 0);
    assert!(SIGNALS_PER_TICK_MAX > 0);
    assert!(SHADOW_LEAVE_POLL.as_millis() > 0);
};

pub struct Settings {
    pub home: PathBuf,
    pub runtime: Option<Runtime>,
    pub hunts_per_day: u32,
    pub usd_per_day: Option<f64>,
    pub interval_secs: u64,
    pub once: bool,
    pub auto_land: bool,
    pub stop: fn() -> bool,
}

pub trait Host: Sync {
    type Access: SignIn;
    const MACHINE: &'static dyn Machine;
    const LOOK_SECS: u64 = batch::LOOK_SECS;
    const PILE_CLOCK: fn() -> Result<u64> = symbiote_engine::now_ms;
    fn access(&self) -> Self::Access;
    fn pace(&self) -> Result<Pace>;
    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a>;
    fn settle_due(&self, due: Vec<symbiote_core::request::Sent>) -> Result<bool>;
    fn tidy(&self, project: &str) -> Result<()>;
    fn advisories(&self) -> impl AdvisorySource + Send + 'static;
    fn show(&self, event: Event);
    fn report(&self, value: Value);
    fn leave(&self) -> Result<()>;
}

struct SignalDone(Arc<AtomicBool>);

impl Drop for SignalDone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        assert!(self.0.load(Ordering::Acquire));
        assert!(Arc::strong_count(&self.0) >= 1);
    }
}

struct Service<'a, H> {
    repo: &'a Repo,
    settings: &'a Settings,
    host: &'a H,
    switching: Arc<AtomicBool>,
    shadow: Arc<ShadowSignal>,
    shadow_ended: Arc<AtomicBool>,
    shadow_done: Arc<AtomicBool>,
    observer_done: Arc<AtomicBool>,
}

struct Watch<'a, S: SignIn> {
    signal: UnixDatagram,
    access: Login<S>,
    is_woken: bool,
    is_full: bool,
    cleaning: Option<(Instant, std::thread::JoinHandle<()>)>,
    has_news: bool,
    starts: u64,
    checks: CheckTurns,
    last_sync: Option<Instant>,
    checks_unavailable: bool,
    held: Held,
    leaving: BTreeSet<u64>,
    sending: Option<u64>,
    launch: delivery::Launch<'a, S>,
    lane: symbiote_engine::acceptance::Lane,
    courier: Option<delivery::Courier<'a, S>>,
    words: Option<BTreeMap<u64, Lease>>,
}

pub fn run<H: Host>(repo: &Repo, settings: &Settings, host: &H) -> Result<()> {
    assert!(settings.hunts_per_day > 0);
    assert!(settings.interval_secs <= DAY_SECS);
    assert!(!settings.auto_land || !repo.automatic()?);
    std::fs::create_dir_all(&settings.home)?;
    if let Some(limit) = settings.usd_per_day {
        assert!(limit.is_finite() && limit > 0.0);
    }
    symbiote_providers::budget::index_days(&settings.home)?;
    let shadow_signal = Arc::new(ShadowSignal::new());
    let (repo, observer) = if settings.once {
        (repo.clone(), None)
    } else {
        let (sender, observer) = shadow_channel(repo.state_dir.clone());
        (
            repo.with_shadow(sender)
                .with_shadow_signal(shadow_signal.clone()),
            Some(observer.with_signal(shadow_signal.clone())),
        )
    };
    let switching = Arc::new(AtomicBool::new(false));
    let shadow_ended = Arc::new(AtomicBool::new(false));
    let shadow_done = Arc::new(AtomicBool::new(settings.once));
    let observer_done = Arc::new(AtomicBool::new(observer.is_none()));
    let service = Service {
        repo: &repo,
        settings,
        host,
        switching: switching.clone(),
        shadow: shadow_signal.clone(),
        shadow_ended: shadow_ended.clone(),
        shadow_done: shadow_done.clone(),
        observer_done: observer_done.clone(),
    };
    let signal = notice::listen(&notice::socket(&settings.home, &repo))?;
    if settings.once {
        service.settle_due()?;
    }
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        if !settings.once {
            service.spawn_background(scope, &is_over, observer);
        }
        let watched = catch_unwind(AssertUnwindSafe(|| service.watch(signal, scope)));
        shadow_ended.store(true, Ordering::SeqCst);
        is_over.store(true, Ordering::Relaxed);
        watched.unwrap_or_else(|panic| resume_unwind(panic))
    })
}

impl<H: Host> Service<'_, H> {
    fn spawn_background<'a>(
        &'a self,
        scope: &'a std::thread::Scope<'a, '_>,
        is_over: &'a AtomicBool,
        observer: Option<symbiote_engine::shadow::Observer>,
    ) {
        assert!(!self.settings.once);
        assert!(!self.shadow_done.load(Ordering::Acquire));
        assert_eq!(
            self.observer_done.load(Ordering::Acquire),
            observer.is_none()
        );
        let stopped = move || is_over.load(Ordering::Relaxed) || self.stopped();
        let observer_stop = move || stopped() || self.shadow_ended.load(Ordering::Acquire);
        let repo_ref = self.repo;
        let settings = self.settings;
        scope.spawn(move || {
            while !stopped() {
                match self.settle_due() {
                    Ok(true) => {
                        let _ = notice::tell(&notice::socket(&settings.home, repo_ref), b"paid");
                    }
                    Ok(false) => {}
                    Err(error) => eprintln!("Checking unanswered requests: {error:#}"),
                }
                std::thread::sleep(Duration::from_secs(TICK_SECS));
            }
        });
        if let Some(mut observer) = observer {
            let observer_done = self.observer_done.clone();
            scope.spawn(move || {
                let _done = SignalDone(observer_done);
                observer.run(&observer_stop);
            });
        } else {
            self.observer_done.store(true, Ordering::Release);
        }
        let target = (repo_ref, settings.runtime);
        let is_ready = move || !repo_ref.is_paused().unwrap_or(true);
        let wake = move || {
            let socket = notice::socket(&settings.home, repo_ref);
            let _ = notice::tell(&socket, WORK);
        };
        let control = ShadowControl {
            signal: self.shadow.clone(),
            stop: ShadowStop {
                switching: self.switching.clone(),
                ended: self.shadow_ended.clone(),
                stop: settings.stop,
            },
            done: self.shadow_done.clone(),
        };
        scope.spawn(move || {
            idle::keep_with_shadow(H::MACHINE, target, Some(control), stopped);
        });
        let host = self.host;
        scope.spawn(move || look_out(target, || host.advisories(), wake, is_ready, stopped));
    }
    fn settle_due(&self) -> Result<bool> {
        let due = symbiote_providers::budget::due(&self.settings.home)?;
        if due.is_empty() {
            return Ok(false);
        }
        self.host.settle_due(due)
    }

    fn watch<'a>(
        &'a self,
        signal: UnixDatagram,
        scope: &'a std::thread::Scope<'a, '_>,
    ) -> Result<()> {
        let (leaving, sending) = self.repo.inherited()?;
        let mut watch = Watch {
            signal,
            access: Login::default(),
            is_woken: true,
            is_full: false,
            cleaning: None,
            has_news: false,
            starts: 0,
            checks: CheckTurns::default(),
            last_sync: None,
            checks_unavailable: false,
            held: Held::new(),
            leaving,
            sending,
            launch: Box::new(move |due, mut access| {
                scope.spawn(move || {
                    let result = self.attempt(due, &mut access);
                    (access, result)
                })
            }),
            lane: Default::default(),
            courier: None,
            words: None,
        };
        let others = watch.leaving.iter().map(|run| (*run, None));
        watch.held.extend(others);
        let mut backoff = Backoff::default();
        while !self.stopped() {
            watch.drain_signals(&self.switching)?;
            if self.stopped() {
                break;
            }
            watch.has_news = false;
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
            if self.stopped() {
                break;
            }
            if !watch.is_full || reason != sandbox::Unavailable::FULL.0 {
                self.mark(reason, delay_secs)?;
            }
            if self.settings.once {
                break;
            }
            if delay_secs > 0 && !watch.has_news {
                self.sleep(&mut watch, delay_secs)?;
            }
        }
        self.leave(&mut watch)?;
        self.collect(&mut watch, true).map(drop)
    }

    fn leave(&self, watch: &mut Watch<H::Access>) -> Result<()> {
        assert!(self.stopped() || self.settings.once);
        let mut own = watch.out();
        own.retain(|run| !watch.leaving.contains(run));
        assert!(watch.workers(&own) <= symbiote_core::schedule::TASKS_MAX);
        if let Some(words) = &mut watch.words {
            let count = words.len();
            words.retain(|run, _| own.contains(run));
            assert!(words.len() <= count);
            return Ok(());
        }
        let words = own
            .into_iter()
            .map(|run| Ok((run, self.repo.leave(run, watch.sending)?)));
        watch.words = Some(words.collect::<Result<_>>()?);
        std::fs::remove_file(notice::socket(&self.settings.home, self.repo))?;
        self.mark("stopped", 0)?;
        self.stop_shadow();
        self.host.leave()
    }

    fn stop_shadow(&self) {
        self.shadow_ended.store(true, Ordering::SeqCst);
        while !self.shadow_done.load(Ordering::Acquire)
            || !self.observer_done.load(Ordering::Acquire)
        {
            std::thread::sleep(SHADOW_LEAVE_POLL);
        }
        assert!(self.shadow_ended.load(Ordering::Acquire));
        assert!(self.shadow_done.load(Ordering::Acquire));
        assert!(self.observer_done.load(Ordering::Acquire));
    }

    fn stopped(&self) -> bool {
        self.switching.load(Ordering::Acquire) || (self.settings.stop)()
    }

    fn mark(&self, event: &str, delay_secs: u64) -> Result<()> {
        assert!(!event.is_empty());
        assert!(delay_secs <= DAY_SECS);
        let mut value = notice::served(self.repo, event, delay_secs, self.settings)?;
        if event == sandbox::Unavailable::FULL.0 {
            value["message"] =
                json!("The disk is low on space. New steps will resume when there is room.");
        }
        self.host.report(value);
        Ok(())
    }

    fn sleep(&self, watch: &mut Watch<H::Access>, delay_secs: u64) -> Result<()> {
        assert!((1..=DAY_SECS).contains(&delay_secs));
        let by = Instant::now() + Duration::from_secs(delay_secs);
        for _ in 0..delay_secs {
            let is_led = !watch.leaving.is_empty();
            let left = by.saturating_duration_since(Instant::now());
            let most = Duration::from_secs(if is_led { TICK_SECS } else { DAY_SECS });
            if left.is_zero() || self.stopped() {
                break;
            }
            watch.signal.set_read_timeout(Some(left.min(most)))?;
            if watch.receive(&self.switching)? || is_led && self.repo.leaving()? != watch.leaving {
                break;
            }
        }
        Ok(())
    }

    fn follow(&self, watch: &mut Watch<H::Access>) -> Result<()> {
        if watch.leaving.is_empty() {
            return Ok(());
        }
        let left = self.repo.leaving()?;
        assert!(left.is_subset(&watch.leaving));
        assert!(watch.words.is_none());
        if left == watch.leaving {
            return Ok(());
        }
        let mut out = watch.out();
        out.retain(|run| !watch.leaving.contains(run) || left.contains(run));
        let pace = Pace::acquire_in(&self.settings.home, None)?;
        pace.cut_off(&self.repo.project(), &out)?;
        let lost = self.repo.recover(&|run| out.contains(run))?;
        assert!(lost.iter().all(|run| !out.contains(run)));
        watch
            .held
            .retain(|run, round| round.is_some() || out.contains(run));
        watch.sending = watch.sending.filter(|run| out.contains(run));
        (watch.leaving, watch.has_news) = (left, true);
        assert_eq!(watch.out(), out);
        Ok(())
    }

    fn recover(&self, watch: &mut Watch<H::Access>) -> Result<()> {
        self.follow(watch)?;
        if watch.courier.is_some() {
            return watch.recover(self.repo);
        }
        assert_eq!(watch.out(), watch.leaving);
        assert!(watch.words.is_none());
        let pace = Pace::acquire_in(&self.settings.home, None)?;
        pace.cut_off(&self.repo.project(), &watch.leaving)?;
        let closed = self.repo.recover_workers()?;
        pace.enter(self.repo)?;
        assert!(closed.iter().all(|id| *id > 0));
        if !closed.is_empty() {
            let event = json!({"event":"interrupted_workers_closed","ids":closed});
            self.host.report(event);
        }
        if !watch.leaving.is_empty() {
            return Ok(());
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

impl<S: SignIn> Watch<'_, S> {
    fn workers(&self, runs: &BTreeSet<u64>) -> usize {
        let sending = self.sending.is_some_and(|id| runs.contains(&id));
        assert!(!sending || !runs.is_empty());
        runs.len() - usize::from(sending)
    }

    fn drain_signals(&mut self, switching: &AtomicBool) -> Result<()> {
        self.signal.set_nonblocking(true)?;
        for _ in 0..SIGNALS_PER_TICK_MAX {
            if !self.receive(switching)? {
                break;
            }
        }
        self.signal.set_nonblocking(false)?;
        Ok(())
    }

    fn receive(&mut self, switching: &AtomicBool) -> Result<bool> {
        use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
        let mut bytes = [0u8; WORK.len() + 1];
        match self.signal.recv(&mut bytes) {
            Ok(size) => {
                if &bytes[..size] == notice::SWITCH.as_bytes() {
                    switching.store(true, Ordering::Release);
                } else if &bytes[..size] == WORK {
                    self.access.renew();
                    self.last_sync = None;
                }
                (self.is_woken, self.has_news) = (true, true);
                Ok(true)
            }
            Err(error) if matches!(error.kind(), WouldBlock | TimedOut | Interrupted) => Ok(false),
            Err(error) => Err(error).context("controller wait failed"),
        }
    }
}
