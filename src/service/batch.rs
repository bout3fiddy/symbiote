use super::*;
use delivery::{poll_delivery, resumed, sync_remote_head};
use std::sync::mpsc::{self, RecvTimeoutError};
use symbiote_core::schedule::{Batch, Completion, WORKERS_MAX, hold, sync_due};
use symbiote_engine::acceptance::Policy;

const STAGGER_MS: u64 = 500;
const STAGGER_MS_MAX: u64 = 3_000;
const STOP_POLL_MS: u64 = 250;
const TICK_SECS: u64 = 1;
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
};

type Next = (&'static str, Pause);
type WorkerResult = Result<Option<Outcome>>;

pub(super) fn run(repo: &Repo, args: &Attach, json: bool, watch: &mut Watch) -> Result<Next> {
    let state = repo.state()?;
    if state.suspended.is_some() {
        watch.sync(repo, args, json, true)?;
    }
    let active = poll_delivery(
        repo,
        args,
        json,
        &mut watch.access,
        &mut watch.last_delivery_check,
        None,
    )?;
    if state.deliveries().next().is_some() && (args.once || stopped()) {
        return Ok(("delivery", Pause::Secs(0)));
    }
    let after = repo.state()?;
    let (queued, waiting) = (after.queue.len(), after.waiting.len());
    if let Some((reason, secs)) = hold(after.suspended.is_some(), active, queued, waiting) {
        return Ok((reason, watch.delay(secs, active)));
    }
    if !active && watch.can_sync() {
        sync_remote_head(repo, args, &mut watch.access)?;
        watch.last_sync = Some(Instant::now());
    }
    let head = repo.base()?.head;
    if watch.failed_baseline_head.as_ref() == Some(&head) {
        return Ok(("baseline_failed", watch.delay(REMOTE_WAKE_SECS, active)));
    }
    watch.failed_baseline_head = None;
    let due_secs = due_secs(repo)?;
    let is_used_up = after.budget.day == day()? && after.budget.rounds >= args.rounds_per_day;
    if is_used_up && due_secs > 0 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let secs = due_secs.min(DAY_SECS - now % DAY_SECS);
        return Ok(("daily_limit", watch.delay(secs, active)));
    }
    let pace = factory::pace()?;
    if !args.once && (pace.wait_ms == 0 || pace.resting()) {
        match symbiote_providers::seeds::slice(repo, &pace, &mut factory::sandbox()) {
            Ok(true) => {
                pace.finish()?;
                return Ok(("simulation", Pause::Secs(0)));
            }
            Ok(false) => {}
            Err(_) => mark(repo, "simulation_error", 0, json)?,
        }
    }
    if pace.wait_ms > 0 {
        return Ok((
            "provider_budget",
            watch.delay(pace.wait_ms.div_ceil(1000), active),
        ));
    }
    let pool = Pool {
        repo,
        args,
        json,
        pace: &pace,
    };
    pool.run(watch, active, head)
}

fn due_secs(repo: &Repo) -> Result<u64> {
    let now_ms = now_ms()?;
    let unfinished = repo.unfinished()?;
    let waits = unfinished
        .iter()
        .map(|run| run.after_ms.saturating_sub(now_ms));
    let first_ms = waits.min();
    Ok(first_ms.map_or(DAY_SECS, |wait| wait.div_ceil(1000).min(DAY_SECS)))
}

impl Watch {
    fn delay(&self, seconds: u64, active: bool) -> Pause {
        let delay =
            symbiote_core::schedule::delay(seconds, active, self.last_delivery_check.is_none());
        assert!(delay <= seconds);
        assert!(!active || delay <= DELIVERY_WAIT_SECS);
        assert!(active || delay == seconds);
        Pause::Secs(delay)
    }

    fn receive_result(
        &mut self,
        message: Result<std::thread::Result<WorkerResult>, RecvTimeoutError>,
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

    fn can_sync(&self) -> bool {
        !self.access.paused && self.access.waiting.is_none()
    }

    fn sync(&mut self, repo: &Repo, args: &Attach, json: bool, active: bool) -> Result<()> {
        let paused = repo.state()?.suspended.is_some();
        let elapsed_secs = self.last_sync.map(|at| at.elapsed().as_secs());
        if !(paused || self.can_sync()) || !sync_due(paused, active, elapsed_secs) {
            return Ok(());
        }
        self.last_sync = Some(Instant::now());
        if paused {
            return resumed(repo, args.once, json, &mut self.access);
        }
        sync_remote_head(repo, args, &mut self.access)
    }

    fn complete(
        &mut self,
        head: String,
        interval: u64,
        active: bool,
        outcome: Option<Completion>,
    ) -> Next {
        assert!(self.failed_baseline_head.is_none());
        assert!(interval <= DAY_SECS);
        match outcome {
            Some(Completion::BaselineFailed) => {
                self.failed_baseline_head = Some(head);
                ("baseline_failed", self.delay(REMOTE_WAKE_SECS, active))
            }
            Some(Completion::Ready) => ("ready", Pause::Secs(0)),
            Some(Completion::Complete) => ("complete", self.delay(interval, active)),
            None | Some(Completion::Interrupted) => ("interrupted", Pause::Retry),
        }
    }
}

struct Pool<'a> {
    repo: &'a Repo,
    args: &'a Attach,
    json: bool,
    pace: &'a budget::Pace,
}

struct Flight {
    delivery: bool,
    policy: Option<Policy>,
    ramp_baseline: symbiote_core::pace::Account,
    last_ramp: Instant,
}

impl Flight {
    fn new(pool: &Pool<'_>, delivery: bool) -> Result<Self> {
        assert_eq!(pool.pace.wait_ms, 0);
        assert!(!pool.args.dry_run);
        Ok(Self {
            delivery,
            policy: pool.repo.start_work()?,
            ramp_baseline: pool.pace.account_snapshot(),
            last_ramp: Instant::now(),
        })
    }

    fn tick(&mut self, pool: &Pool<'_>, watch: &mut Watch, batch: &mut Batch) -> Result<usize> {
        watch.drain_signals()?;
        let active = poll_delivery(
            pool.repo,
            pool.args,
            pool.json,
            &mut watch.access,
            &mut watch.last_delivery_check,
            Some(pool.pace),
        )?;
        self.delivery = active;
        watch.sync(pool.repo, pool.args, pool.json, active)?;
        if batch.draining() {
            return Ok(0);
        }
        let state = pool.repo.state()?;
        let limit = pool.args.rounds_per_day;
        let remaining = if state.budget.day == day()? {
            limit.saturating_sub(state.budget.rounds)
        } else {
            limit
        };
        assert!(remaining <= limit);
        if batch.full(
            state.suspended.is_some(),
            state.queue.len() + state.waiting.len(),
            remaining,
        ) {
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

impl Pool<'_> {
    fn run(&self, watch: &mut Watch, active: bool, head: String) -> Result<Next> {
        assert!(!head.is_empty());
        let mut flight = Flight::new(self, active)?;
        let result = self.execute(watch, &mut flight);
        self.pace.finish()?;
        if self.args.auto_land {
            match self.repo.land_latest() {
                Ok(run) => report(json!({"event":"landed","run":run}), self.json),
                Err(error) => eprintln!("Left the fix in the queue: {error:#}"),
            }
        }
        let interval = self.args.interval.min(due_secs(self.repo)?);
        Ok(watch.complete(head, interval, flight.delivery, result?))
    }

    fn execute(&self, watch: &mut Watch, flight: &mut Flight) -> Result<Option<Completion>> {
        let is_single = self.args.once || self.args.auto_land;
        let initial = if is_single { 1 } else { self.pace.width() };
        ensure!((1..=WORKERS_MAX).contains(&initial), "invalid allowance");
        mark(self.repo, "working", 0, self.json)?;
        let mut batch = Batch::default();
        let mut first_error = None;
        std::thread::scope(|scope| -> Result<()> {
            let (sender, receiver) =
                mpsc::sync_channel::<std::thread::Result<WorkerResult>>(WORKERS_MAX);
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
                spawn(
                    flight.policy.clone(),
                    (index as u64 * STAGGER_MS).min(STAGGER_MS_MAX),
                );
            }
            assert_eq!(batch.active(), initial);
            if is_single {
                assert_eq!(initial, 1);
                batch.drain();
            }
            while batch.active() > 0 {
                let message = receiver.recv_timeout(Duration::from_secs(TICK_SECS));
                watch.receive_result(message, &mut batch, &mut first_error)?;
                if stopped() {
                    batch.drain();
                    continue;
                }
                let width = match flight.tick(self, watch, &mut batch) {
                    Ok(width) => width,
                    Err(error) => {
                        first_error.get_or_insert(error);
                        0
                    }
                };
                while !stopped() && batch.start(width) {
                    assert!(!is_single);
                    assert!(!batch.draining());
                    spawn(flight.policy.clone(), 0);
                }
            }
            Ok(())
        })?;
        match (batch.completion(), first_error) {
            (None, Some(error)) => Err(error),
            (outcome, _) => Ok(outcome),
        }
    }

    fn worker(&self, delivery: Option<Policy>, stagger_ms: u64) -> WorkerResult {
        assert!(stagger_ms <= STAGGER_MS_MAX);
        assert!(self.args.rounds_per_day > 0);
        let mut left = stagger_ms;
        while left > 0 {
            if stopped() {
                return Ok(None);
            }
            let step = left.min(STOP_POLL_MS);
            std::thread::sleep(Duration::from_millis(step));
            left -= step;
        }
        if stopped() {
            return Ok(None);
        }
        let mut team = factory::workers(self.pace, stopped)?;
        let mut controller = Controller {
            repo: self.repo,
            options: Options {
                delivery,
                day: day()?,
                rounds_per_day: self.args.rounds_per_day,
                runtime: self.args.runtime,
                trial: symbiote_core::knobs::TRIAL,
                stop: stopped,
            },
            emit: &mut |event| describe(event, self.json),
        };
        Ok(controller.round(&mut team)?.map(|record| record.outcome))
    }
}
