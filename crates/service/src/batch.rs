use super::*;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, RecvTimeoutError};
use symbiote_core::Outcome;
use symbiote_core::pace::Account;
use symbiote_core::schedule::{
    Batch, Completion, DELIVERY_WAIT_SECS, READY_QUEUE_MAX, WORKERS_MAX, after_batch, hold,
    sync_due,
};
use symbiote_engine::{Controller, Options, Record, Round, Task, now_ms};
use symbiote_providers::seeds;

pub(super) const TICK_SECS: u64 = 1;
const RAMP_SECS: u64 = 15;

const _: () = {
    assert!(TICK_SECS > 0);
    assert!(TICK_SECS <= DELIVERY_WAIT_SECS);
    assert!(DELIVERY_WAIT_SECS <= RAMP_SECS);
};

type Next = (&'static str, Option<u64>);
type Done = ControlFlow<Record, Box<Round>>;
type Message = (u64, std::thread::Result<Result<Done>>);

impl<H: Host> Service<'_, H> {
    pub(super) fn batch(&self, watch: &mut Watch<H::Access>) -> Result<Next> {
        let is_once = self.settings.once;
        self.recover()?;
        let state = self.repo.state()?;
        assert!(self.repo.working()?.is_empty());
        if state.suspended.is_some() {
            self.sync(watch, true)?;
        }
        let active = self.poll_delivery(watch, None)?;
        if state.deliveries().next().is_some() && (is_once || self.stopped()) {
            return Ok(("delivery", Some(0)));
        }
        let after = self.repo.state()?;
        let (queued, waiting) = (after.queue.len(), after.waiting.len());
        if let Some((reason, secs)) = hold(after.suspended.is_some(), active, queued, waiting) {
            assert!(secs > 0);
            return Ok((reason, Some(watch.delay(secs, active))));
        }
        assert!(after.suspended.is_none());
        assert!(waiting < READY_QUEUE_MAX);
        if !active {
            self.sync_remote_head(&mut watch.access)?;
            watch.last_sync = Some(Instant::now());
        }
        let due_secs = self.due_secs()?;
        if self.rounds_left()? == 0 && due_secs > 0 {
            let secs = due_secs.min(DAY_SECS - now_ms()? / 1000 % DAY_SECS);
            assert!(secs > 0);
            assert!(secs <= DAY_SECS);
            return Ok(("daily_limit", Some(watch.delay(secs, active))));
        }
        let pace = self.host.pace()?;
        if !is_once && (pace.wait_ms == 0 || pace.resting()) && self.simulated(&pace)? {
            return Ok(("simulation", Some(0)));
        }
        if pace.wait_ms > 0 {
            let secs = pace.wait_ms.div_ceil(1000).min(DAY_SECS);
            assert!(secs > 0);
            return Ok(("provider_budget", Some(watch.delay(secs, active))));
        }
        let pool = Pool {
            service: self,
            pace: &pace,
        };
        pool.run(watch, active)
    }

    fn simulated(&self, pace: &Pace) -> Result<bool> {
        assert!(!self.settings.once);
        assert!(pace.wait_ms == 0 || pace.resting());
        let slice = seeds::slice(self.repo, pace, &mut self.host.sandbox());
        match &slice {
            Ok(true) => pace.finish()?,
            Ok(false) => {}
            Err(_) => self.mark("simulation_error", 0)?,
        }
        Ok(matches!(slice, Ok(true)))
    }

    fn sync(&self, watch: &mut Watch<H::Access>, active: bool) -> Result<()> {
        let paused = self.repo.state()?.suspended.is_some();
        let elapsed_secs = watch.last_sync.map(|at| at.elapsed().as_secs());
        if !sync_due(paused, active, elapsed_secs) {
            return Ok(());
        }
        assert!(paused || !active);
        assert!(!paused || elapsed_secs.is_none_or(|secs| secs > 0));
        watch.last_sync = Some(Instant::now());
        if paused {
            return self.resume_delivery(&mut watch.access);
        }
        self.sync_remote_head(&mut watch.access)
    }

    fn due_secs(&self) -> Result<u64> {
        if !self.repo.working()?.is_empty() {
            return Ok(0);
        }
        let state = self.repo.state()?;
        let now_ms = now_ms()?;
        let unfinished = self.repo.unfinished()?;
        let left = unfinished.iter().chain(&state.asks);
        let first_ms = left.map(|run| run.after_ms).min();
        assert!(first_ms.is_some() || unfinished.is_empty());
        let wait_ms = first_ms.map_or(DAY_MS, |at_ms| at_ms.saturating_sub(now_ms));
        Ok(wait_ms.div_ceil(1000).min(DAY_SECS))
    }

    fn rounds_left(&self) -> Result<u32> {
        let limit = self.settings.rounds_per_day;
        let used = self.repo.state()?.budget.used(now_ms()? / DAY_MS);
        let left = limit.saturating_sub(used);
        assert!(left <= limit);
        assert_eq!(left == 0, used >= limit);
        Ok(left)
    }
}

impl<S: SignIn> Watch<S> {
    fn delay(&self, seconds: u64, active: bool) -> u64 {
        let is_due = self.last_delivery_check.is_none();
        let delay = symbiote_core::schedule::delay(seconds, active, is_due);
        assert!(delay <= seconds);
        assert!(!active || delay <= DELIVERY_WAIT_SECS);
        assert!(active || delay == seconds);
        delay
    }

    fn receive_result(
        &mut self,
        message: Result<Message, RecvTimeoutError>,
        batch: &mut Batch,
        first_error: &mut Option<anyhow::Error>,
    ) -> Result<()> {
        let active = batch.active();
        assert!(active > 0);
        let (run, done) = match message {
            Ok(message) => message,
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("worker disconnected"),
            Err(RecvTimeoutError::Timeout) => return Ok(()),
        };
        let handed_out = self.held.remove(&run);
        assert!(matches!(handed_out, Some(None)));
        let outcome = match done {
            Ok(Ok(ControlFlow::Break(run))) => Some(run.outcome),
            Ok(Ok(ControlFlow::Continue(round))) => {
                self.held.insert(run, Some(round));
                None
            }
            Ok(Err(error)) => {
                first_error.get_or_insert(error);
                batch.drain();
                None
            }
            Err(panic) => std::panic::resume_unwind(panic),
        };
        batch.finish(outcome);
        assert_eq!(batch.active() + 1, active);
        if outcome == Some(Outcome::Ready) {
            self.last_delivery_check
                .take_if(|(check, _)| matches!(check, DeliveryCheck::Checked(_)));
        }
        Ok(())
    }
}

struct Pool<'a, H> {
    service: &'a Service<'a, H>,
    pace: &'a Pace,
}

struct Flight {
    delivery: bool,
    ramp_baseline: Account,
    last_ramp: Instant,
}

impl Flight {
    fn tick<H: Host>(
        &mut self,
        pool: &Pool<'_, H>,
        watch: &mut Watch<H::Access>,
        batch: &Batch,
    ) -> Result<usize> {
        let service = pool.service;
        assert!(!service.settings.once || batch.active() <= 1);
        watch.drain_signals()?;
        self.delivery = service.poll_delivery(watch, Some(pool.pace))?;
        service.sync(watch, self.delivery)?;
        let state = service.repo.state()?;
        let ready = state.queue.len() + state.waiting.len();
        if batch.draining() || state.suspended.is_some() || ready >= READY_QUEUE_MAX {
            return Ok(0);
        }
        let ramp = self.last_ramp.elapsed() >= Duration::from_secs(RAMP_SECS);
        let width = pool.pace.live_width(&mut self.ramp_baseline, ramp)?;
        if ramp {
            self.last_ramp = Instant::now();
        }
        assert!(width <= WORKERS_MAX);
        Ok(width)
    }
}

impl<H: Host> Pool<'_, H> {
    fn run(&self, watch: &mut Watch<H::Access>, active: bool) -> Result<Next> {
        assert_eq!(self.pace.wait_ms, 0);
        let Service {
            repo,
            settings,
            host,
        } = self.service;
        repo.start_work()?;
        let mut flight = Flight {
            delivery: active,
            ramp_baseline: self.pace.account_snapshot(),
            last_ramp: Instant::now(),
        };
        let result = self.execute(watch, &mut flight);
        self.pace.finish()?;
        if settings.auto_land {
            match repo.land_latest() {
                Ok(Some(run)) => {
                    assert_eq!(run.outcome, Outcome::Landed);
                    host.report(json!({"event":"landed","run":run}));
                }
                Ok(None) => {}
                Err(error) => eprintln!("Left the fix in the queue: {error:#}"),
            }
        }
        let interval_secs = settings.interval_secs.min(self.service.due_secs()?);
        assert!(interval_secs <= DAY_SECS);
        let (reason, planned_secs) = after_batch(result?, interval_secs);
        let delay = |secs| watch.delay(secs, flight.delivery);
        Ok((reason, planned_secs.map(delay)))
    }

    fn execute(
        &self,
        watch: &mut Watch<H::Access>,
        flight: &mut Flight,
    ) -> Result<Option<Completion>> {
        let Service { settings, host, .. } = self.service;
        self.service.mark("working", 0)?;
        let hunters = host.workers(self.pace)?.models();
        let mut batch = Batch::new(settings.once || settings.auto_land);
        let (mut width, mut is_due, mut first_error) = (self.pace.width(), true, None);
        ensure!((1..=WORKERS_MAX).contains(&width), "invalid allowance");
        std::thread::scope(|scope| -> Result<()> {
            let (sender, receiver) = mpsc::sync_channel::<Message>(WORKERS_MAX);
            let spawn = |task: Task| {
                let (sender, run) = (sender.clone(), task.run);
                scope.spawn(move || {
                    let work = std::panic::AssertUnwindSafe(|| self.worker(task));
                    let result = std::panic::catch_unwind(work);
                    if let Err(mpsc::SendError((_, Err(panic)))) = sender.send((run, result)) {
                        std::panic::resume_unwind(panic);
                    }
                });
            };
            loop {
                if is_due && batch.has_room(width) {
                    let task = self.control(|control| control.pick(&mut watch.held, hunters));
                    let task = task.unwrap_or_else(|error| {
                        first_error.get_or_insert(error);
                        batch.drain();
                        None
                    });
                    is_due = task.is_some();
                    if let Some(task) = task {
                        batch.start();
                        spawn(task);
                    }
                }
                if batch.active() == 0 {
                    return Ok(());
                }
                let is_next = is_due && batch.has_room(width);
                let wait_secs = if is_next { 0 } else { TICK_SECS };
                let message = receiver.recv_timeout(Duration::from_secs(wait_secs));
                is_due |= message.is_ok();
                watch.receive_result(message, &mut batch, &mut first_error)?;
                if self.service.stopped() {
                    batch.drain();
                }
                width = flight.tick(self, watch, &batch).unwrap_or_else(|error| {
                    first_error.get_or_insert(error);
                    0
                });
            }
        })?;
        assert!(watch.held.values().all(Option::is_some));
        assert_eq!(batch.active(), 0);
        match (batch.completion(), first_error) {
            (None, Some(error)) => Err(error),
            (outcome, None) => Ok(outcome),
            (outcome, Some(error)) => {
                eprintln!("A round broke off: {error:#}");
                Ok(outcome)
            }
        }
    }

    fn control<T>(&self, act: impl FnOnce(&mut Controller<'_>) -> Result<T>) -> Result<T> {
        let Service {
            repo,
            settings,
            host,
        } = self.service;
        let day = now_ms()? / DAY_MS;
        assert!(day > 0);
        assert!(settings.rounds_per_day > 0);
        act(&mut Controller {
            repo,
            options: Options {
                day,
                rounds_per_day: settings.rounds_per_day,
                runtime: settings.runtime,
                stop: settings.stop,
            },
            emit: &mut |event| host.show(event),
        })
    }

    fn worker(&self, task: Task) -> Result<Done> {
        assert_eq!(self.pace.wait_ms, 0);
        let mut team = self.service.host.workers(self.pace)?;
        let done = self.control(|control| control.work(task, &mut team))?;
        self.pace.enter(self.service.repo)?;
        Ok(done)
    }
}
