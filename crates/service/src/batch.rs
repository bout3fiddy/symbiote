use super::*;
use std::sync::mpsc::{self, RecvTimeoutError};
use symbiote_core::Outcome;
use symbiote_core::pace::Account;
use symbiote_core::schedule::{
    Batch, Completion, DELIVERY_WAIT_SECS, READY_QUEUE_MAX, REMOTE_WAKE_SECS, WORKERS_MAX, hold,
    sync_due,
};
use symbiote_engine::acceptance::Policy;
use symbiote_engine::{Controller, Options, now_ms};
use symbiote_providers::seeds;

const STAGGER_MS: u64 = 500;
const STAGGER_MS_MAX: u64 = 3_000;
const STOP_POLL_MS: u64 = 250;
pub(super) const TICK_SECS: u64 = 1;
const RAMP_SECS: u64 = 15;

const _: () = {
    assert!(STOP_POLL_MS > 0);
    assert!(STOP_POLL_MS <= STAGGER_MS);
    assert!(STAGGER_MS <= STAGGER_MS_MAX);
    assert!(STAGGER_MS.checked_mul(WORKERS_MAX as u64).is_some());
    assert!(STAGGER_MS_MAX < DELIVERY_WAIT_SECS * 1000);
    assert!(TICK_SECS > 0);
    assert!(TICK_SECS <= DELIVERY_WAIT_SECS);
    assert!(DELIVERY_WAIT_SECS <= RAMP_SECS);
    assert!(STOP_POLL_MS <= TICK_SECS * 1000);
    assert!(REMOTE_WAKE_SECS <= DAY_SECS);
};

type Next = (&'static str, Pause);
type WorkerResult = Result<Option<Outcome>>;
type Message = std::thread::Result<WorkerResult>;

impl<H: Host> Service<'_, H> {
    pub(super) fn batch(&self, watch: &mut Watch<H::Access>) -> Result<Next> {
        let is_once = self.settings.once;
        self.recover()?;
        let state = self.repo.state()?;
        assert!(state.jobs.is_empty());
        if state.suspended.is_some() {
            self.sync(watch, true)?;
        }
        let active = self.poll_delivery(watch, None)?;
        if state.deliveries().next().is_some() && (is_once || self.stopped()) {
            return Ok(("delivery", Pause::Secs(0)));
        }
        let after = self.repo.state()?;
        let (queued, waiting) = (after.queue.len(), after.waiting.len());
        if let Some((reason, secs)) = hold(after.suspended.is_some(), active, queued, waiting) {
            assert!(secs > 0);
            return Ok((reason, watch.delay(secs, active)));
        }
        assert!(after.suspended.is_none());
        assert!(waiting < READY_QUEUE_MAX);
        if !active {
            self.sync_remote_head(&mut watch.access)?;
            watch.last_sync = Some(Instant::now());
        }
        let head = self.repo.base()?.head;
        if watch.failed_baseline_head.as_ref() == Some(&head) {
            return Ok(("baseline_failed", watch.delay(REMOTE_WAKE_SECS, active)));
        }
        watch.failed_baseline_head = None;
        let due_secs = self.due_secs()?;
        if self.rounds_left()? == 0 && due_secs > 0 {
            let secs = due_secs.min(DAY_SECS - now_ms()? / 1000 % DAY_SECS);
            assert!(secs > 0);
            assert!(secs <= DAY_SECS);
            return Ok(("daily_limit", watch.delay(secs, active)));
        }
        let pace = self.host.pace()?;
        if !is_once && (pace.wait_ms == 0 || pace.resting()) && self.simulated(&pace)? {
            return Ok(("simulation", Pause::Secs(0)));
        }
        if pace.wait_ms > 0 {
            let secs = pace.wait_ms.div_ceil(1000).min(DAY_SECS);
            assert!(secs > 0);
            return Ok(("provider_budget", watch.delay(secs, active)));
        }
        let pool = Pool {
            service: self,
            pace: &pace,
        };
        pool.run(watch, active, head)
    }

    fn simulated(&self, pace: &Pace) -> Result<bool> {
        assert!(!self.settings.once);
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
        watch.last_sync = Some(Instant::now());
        if paused {
            return self.resume_delivery(&mut watch.access);
        }
        self.sync_remote_head(&mut watch.access)
    }

    fn due_secs(&self) -> Result<u64> {
        if !self.repo.state()?.jobs.is_empty() {
            return Ok(0);
        }
        let now_ms = now_ms()?;
        let unfinished = self.repo.unfinished()?;
        let first_ms = unfinished.iter().map(|run| run.after_ms).min();
        let wait_ms = first_ms.map_or(DAY_MS, |at_ms| at_ms.saturating_sub(now_ms));
        Ok(wait_ms.div_ceil(1000).min(DAY_SECS))
    }

    fn rounds_left(&self) -> Result<u32> {
        let limit = self.settings.rounds_per_day;
        let used = self.repo.state()?.budget.used(now_ms()? / DAY_MS);
        let left = limit.saturating_sub(used);
        assert!(left <= limit);
        Ok(left)
    }
}

impl<S: SignIn> Watch<S> {
    fn delay(&self, seconds: u64, active: bool) -> Pause {
        let is_due = self.last_delivery_check.is_none();
        let delay = symbiote_core::schedule::delay(seconds, active, is_due);
        assert!(delay <= seconds);
        assert!(!active || delay <= DELIVERY_WAIT_SECS);
        assert!(active || delay == seconds);
        Pause::Secs(delay)
    }

    fn receive_result(
        &mut self,
        message: Result<Message, RecvTimeoutError>,
        batch: &mut Batch,
        first_error: &mut Option<anyhow::Error>,
    ) -> Result<()> {
        let active = batch.active();
        assert!(active > 0);
        let outcome = match message {
            Ok(Ok(Ok(outcome))) => outcome,
            Ok(Ok(Err(error))) => {
                first_error.get_or_insert(error);
                None
            }
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("worker disconnected"),
            Err(RecvTimeoutError::Timeout) => return Ok(()),
        };
        batch.finish(outcome);
        assert_eq!(batch.active() + 1, active);
        assert!(outcome.is_some() || batch.draining());
        if outcome == Some(Outcome::Ready) {
            self.last_delivery_check
                .take_if(|(check, _)| matches!(check, DeliveryCheck::Checked(_)));
        }
        Ok(())
    }

    fn complete(
        &mut self,
        head: String,
        interval_secs: u64,
        active: bool,
        outcome: Option<Completion>,
    ) -> Next {
        assert!(self.failed_baseline_head.is_none());
        assert!(interval_secs <= DAY_SECS);
        match outcome {
            Some(Completion::BaselineFailed) => {
                self.failed_baseline_head = Some(head);
                ("baseline_failed", self.delay(REMOTE_WAKE_SECS, active))
            }
            Some(Completion::Ready) => ("ready", Pause::Secs(0)),
            Some(Completion::Complete) => ("complete", self.delay(interval_secs, active)),
            None | Some(Completion::Interrupted) => ("interrupted", Pause::Retry),
        }
    }
}

struct Pool<'a, H> {
    service: &'a Service<'a, H>,
    pace: &'a Pace,
}

struct Flight {
    delivery: bool,
    policy: Option<Policy>,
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
        watch.drain_signals()?;
        self.delivery = service.poll_delivery(watch, Some(pool.pace))?;
        service.sync(watch, self.delivery)?;
        if batch.draining() {
            return Ok(0);
        }
        assert!(!service.settings.once);
        let state = service.repo.state()?;
        let ready = state.queue.len() + state.waiting.len();
        if batch.full(state.suspended.is_some(), ready, service.rounds_left()?) {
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
    fn run(&self, watch: &mut Watch<H::Access>, active: bool, head: String) -> Result<Next> {
        assert!(!head.is_empty());
        assert_eq!(self.pace.wait_ms, 0);
        let Service {
            repo,
            settings,
            host,
        } = self.service;
        let mut flight = Flight {
            delivery: active,
            policy: repo.start_work()?,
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
        Ok(watch.complete(head, interval_secs, flight.delivery, result?))
    }

    fn execute(
        &self,
        watch: &mut Watch<H::Access>,
        flight: &mut Flight,
    ) -> Result<Option<Completion>> {
        let is_single = self.service.settings.once || self.service.settings.auto_land;
        let initial = if is_single { 1 } else { self.pace.width() };
        ensure!((1..=WORKERS_MAX).contains(&initial), "invalid allowance");
        self.service.mark("working", 0)?;
        let mut batch = Batch::default();
        let mut first_error = None;
        std::thread::scope(|scope| -> Result<()> {
            let (sender, receiver) = mpsc::sync_channel::<Message>(WORKERS_MAX);
            let spawn = |policy: Option<Policy>, stagger_ms: u64| {
                let sender = sender.clone();
                scope.spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.worker(policy, stagger_ms)
                    }));
                    if let Err(mpsc::SendError(Err(panic))) = sender.send(result) {
                        std::panic::resume_unwind(panic);
                    }
                });
            };
            for index in 0..initial {
                assert_eq!(batch.active(), index);
                let admitted = batch.start(initial);
                assert!(admitted);
                let stagger_ms = (index as u64 * STAGGER_MS).min(STAGGER_MS_MAX);
                spawn(flight.policy.clone(), stagger_ms);
            }
            assert_eq!(batch.active(), initial);
            if is_single {
                assert_eq!(initial, 1);
                batch.drain();
            }
            while batch.active() > 0 {
                let message = receiver.recv_timeout(Duration::from_secs(TICK_SECS));
                watch.receive_result(message, &mut batch, &mut first_error)?;
                if self.service.stopped() {
                    batch.drain();
                    continue;
                }
                let width = flight.tick(self, watch, &batch).unwrap_or_else(|error| {
                    first_error.get_or_insert(error);
                    0
                });
                while !self.service.stopped() && batch.start(width) {
                    assert!(!is_single);
                    assert!(!batch.draining());
                    spawn(flight.policy.clone(), 0);
                }
            }
            Ok(())
        })?;
        match (batch.completion(), first_error) {
            (None, Some(error)) => Err(error),
            (outcome, None) => Ok(outcome),
            (outcome, Some(error)) => {
                eprintln!("A round broke off: {error:#}");
                Ok(outcome)
            }
        }
    }

    fn worker(&self, delivery: Option<Policy>, stagger_ms: u64) -> WorkerResult {
        assert!(stagger_ms <= STAGGER_MS_MAX);
        let mut left_ms = stagger_ms;
        while left_ms > 0 && !self.service.stopped() {
            let step_ms = left_ms.min(STOP_POLL_MS);
            std::thread::sleep(Duration::from_millis(step_ms));
            left_ms -= step_ms;
        }
        if self.service.stopped() {
            return Ok(None);
        }
        let Service {
            repo,
            settings,
            host,
        } = self.service;
        let mut team = host.workers(self.pace)?;
        let mut controller = Controller {
            repo,
            options: Options {
                delivery,
                day: now_ms()? / DAY_MS,
                rounds_per_day: settings.rounds_per_day,
                runtime: settings.runtime,
                trial: symbiote_core::knobs::TRIAL,
                stop: settings.stop,
            },
            emit: &mut |event| host.show(event),
        };
        Ok(controller.round(&mut team)?.map(|record| record.outcome))
    }
}
