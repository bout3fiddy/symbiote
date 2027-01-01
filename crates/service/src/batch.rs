use super::*;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, RecvTimeoutError};
use symbiote_core::schedule::Pool as Resource;
use symbiote_core::schedule::{
    Batch, CheckSlots, Completion, DELIVERY_WAIT_SECS, Hunts, Places, REMOTE_WAKE_SECS, TASKS_MAX,
    WORKERS_MAX, after_batch, delay, ordinary_turn, sync_due,
};
use symbiote_core::{Action, Outcome};
use symbiote_engine::{Controller, Options, Record, Round, Task, now_ms};
use symbiote_providers::machine::{check_slots, has_room, make_room};

pub(super) const TICK_SECS: u64 = 1;
pub(super) const LOOK_SECS: u64 = 15;
const SPACE_SECS: u64 = 5;
const CLEAN_SECS: u64 = 60;

const _: () = {
    assert!(TICK_SECS > 0);
    assert!(SPACE_SECS >= TICK_SECS);
    assert!(SPACE_SECS <= LOOK_SECS);
    assert!(LOOK_SECS < CLEAN_SECS);
    assert!(TICK_SECS <= DELIVERY_WAIT_SECS);
    assert!(DELIVERY_WAIT_SECS <= LOOK_SECS);
};

type Next = (&'static str, Option<u64>);
type Done = ControlFlow<Record, Box<Round>>;
type Message = (u64, std::thread::Result<Result<Done>>);

impl<H: Host> Service<'_, H> {
    pub(super) fn batch(&self, watch: &mut Watch<H::Access>) -> Result<Next> {
        let is_once = self.settings.once;
        self.recover(watch)?;
        let is_open = !self.repo.deliveries()?.is_empty();
        self.collect(watch, false)?;
        let active = self.send(watch)?;
        if is_once {
            self.collect(watch, true)?;
        }
        let is_checked = !self.repo.is_recheck_due(now_ms()?);
        if self.stopped() || is_open && is_once && is_checked {
            return Ok(("delivery", Some(0)));
        }
        if !active {
            self.sync_remote_head(watch)?;
            watch.last_sync = Some(Instant::now());
        }
        if self.repo.is_paused()? {
            return Ok(("paused", Some(delay(DAY_SECS, active))));
        }
        let (since, pace) = (Instant::now(), self.host.pace()?);
        if pace.room == 0 {
            return self.rest(&pace, since, active);
        }
        let pool = Pool {
            service: self,
            pace: &pace,
            since,
        };
        pool.run(watch, active)
    }

    fn rest(&self, pace: &Pace, since: Instant, active: bool) -> Result<Next> {
        assert!(pace.wait_ms > 0);
        let now_ms = now_ms()?;
        let left_ms = pace
            .wait_ms
            .saturating_sub(since.elapsed().as_millis() as u64);
        let unfinished = self.repo.unfinished_at((H::PILE_CLOCK)()?)?.into_iter();
        let later = unfinished.filter(|run| !run.is_due(now_ms));
        let wait_ms = later.fold(left_ms, |least, run| least.min(run.after_ms - now_ms));
        let secs = wait_ms.div_ceil(1000).min(DAY_SECS);
        assert!(secs > 0 || left_ms == 0);
        Ok(("provider_budget", Some(delay(secs, active))))
    }

    fn sync(&self, watch: &mut Watch<H::Access>, active: bool) -> Result<()> {
        let elapsed_secs = watch.last_sync.map(|at| at.elapsed().as_secs());
        if !sync_due(active, elapsed_secs) {
            return Ok(());
        }
        assert!(!active);
        assert!(elapsed_secs.is_none_or(|secs| secs > 0));
        watch.last_sync = Some(Instant::now());
        self.sync_remote_head(watch)
    }

    fn due_secs(&self, watch: &Watch<H::Access>) -> Result<u64> {
        let now_ms = now_ms()?;
        let mut working = self.repo.working()?.into_iter();
        if working.any(|job| !watch.is_out(&job.id)) || self.repo.is_recheck_due(now_ms) {
            return Ok(0);
        }
        let unfinished = self.repo.unfinished_at((H::PILE_CLOCK)()?)?;
        let first_ms = unfinished.iter().map(|run| run.after_ms).min();
        assert!(first_ms.is_some() || unfinished.is_empty());
        assert!(unfinished.iter().all(|run| run.id > 0));
        let wait_ms = first_ms.map_or(DAY_MS, |at_ms| at_ms.saturating_sub(now_ms));
        Ok(wait_ms.div_ceil(1000).min(DAY_SECS))
    }
}

impl<S: SignIn> Watch<'_, S> {
    pub(super) fn is_out(&self, run: &u64) -> bool {
        assert!(*run > 0);
        assert!(!self.held.contains_key(&0));
        self.held.get(run).is_some_and(Option::is_none)
    }

    pub(super) fn out(&self) -> BTreeSet<u64> {
        let out = self.held.iter().filter(|(_, round)| round.is_none());
        let out: BTreeSet<u64> = out.map(|(run, _)| *run).collect();
        assert!(out.iter().all(|run| self.is_out(run)));
        out
    }

    fn active_checks(&self, steps: &[(u64, Action)]) -> usize {
        let checks = steps.iter().filter(|(_, action)| action.is_check());
        let runs = checks
            .map(|(run, _)| *run)
            .chain(self.checks.active().iter().copied());
        let active: BTreeSet<u64> = runs.collect();
        assert!(!active.contains(&0));
        assert!(active.len() <= TASKS_MAX);
        active.len()
    }

    fn asking(&self, steps: &[(u64, Action)]) -> BTreeSet<u64> {
        let mut asking = self.out();
        if let Some(run) = self.sending {
            asking.remove(&run);
        }
        asking.retain(|run| !self.checks.active().contains(run));
        for (run, _) in steps.iter().filter(|(_, action)| action.is_free()) {
            asking.remove(run);
        }
        assert_eq!(asking.len(), self.workers(&asking));
        assert!(asking.iter().all(|run| self.is_out(run)));
        asking
    }

    pub(super) fn recover(&self, repo: &Repo) -> Result<()> {
        let lost = repo.recover(&|run| self.is_out(run))?;
        assert!(lost.len() <= TASKS_MAX);
        assert!(lost.iter().all(|run| *run > 0));
        Ok(())
    }

    fn receive_result(
        &mut self,
        message: Result<Message, RecvTimeoutError>,
        batch: &mut Batch,
        broken: &mut Broken,
    ) -> Result<()> {
        let (run, done) = match message {
            Ok(message) => message,
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("worker disconnected"),
            Err(RecvTimeoutError::Timeout) => return Ok(()),
        };
        let active = batch.active();
        assert!(active > 0);
        self.checks.finish(run);
        let handed_out = self.held.remove(&run);
        assert!(matches!(handed_out, Some(None)));
        let outcome = match done {
            Ok(Ok(ControlFlow::Break(run))) => Some(run.outcome),
            Ok(Ok(ControlFlow::Continue(round))) => {
                self.held.insert(run, Some(round));
                None
            }
            Ok(Err(error)) => {
                broken.sift(Err::<(), _>(error));
                Some(Outcome::Interrupted)
            }
            Err(_) => panic!("a worker broke"),
        };
        batch.finish(run, outcome);
        assert_eq!(batch.active() + 1, active);
        Ok(())
    }
}

#[derive(Default)]
struct Broken(Option<anyhow::Error>);

impl Broken {
    fn sift<T: Default>(&mut self, done: Result<T>) -> T {
        let error = match done {
            Ok(done) => return done,
            Err(error) => error,
        };
        let told = format!("{error:#}");
        assert!(!told.is_empty());
        if self
            .0
            .replace(error)
            .is_none_or(|last| format!("{last:#}") != told)
        {
            eprintln!("A step broke off: {told}");
        }
        assert!(self.0.is_some());
        T::default()
    }
}

struct Pool<'a, H> {
    service: &'a Service<'a, H>,
    pace: &'a Pace,
    since: Instant,
}

struct Flight {
    delivery: bool,
    is_due: bool,
    is_spent: bool,
    is_reserved: bool,
    last_look: Instant,
    checks: CheckSlots,
    busy: usize,
}

impl Flight {
    fn room(&self, seats: usize) -> usize {
        assert!(seats > 0);
        let extra = if self.checks.short == 0 {
            0
        } else {
            self.checks.short.max(self.busy).min(WORKERS_MAX)
        };
        let room = seats + extra;
        assert!((1..=TASKS_MAX).contains(&room));
        room
    }

    fn tick<H: Host>(
        &mut self,
        pool: &Pool<'_, H>,
        watch: &mut Watch<H::Access>,
        batch: &mut Batch,
    ) -> Result<usize> {
        let service = pool.service;
        self.is_due |= service
            .collect(watch, false)
            .inspect_err(|_| batch.drain())?;
        if service.stopped() {
            return Ok(0);
        }
        assert!(!service.settings.once || batch.active() <= 1);
        watch.drain_signals(&service.switching)?;
        if service.stopped() || batch.draining() {
            return Ok(0);
        }
        let project = service.repo.project();
        if self.checks.short > 0 {
            let before = self.checks;
            self.checks = check_slots(H::MACHINE, &project)?;
            self.is_due |= self.checks.any > before.any || self.checks.short > before.short;
        }
        service.follow(watch)?;
        self.is_due |= watch.has_news;
        if batch.active() > 0 {
            self.delivery = service.send(watch)?;
            service.sync(watch, self.delivery)?;
        }
        let steps = service.repo.active_steps()?;
        self.busy = watch.active_checks(&steps);
        let asking = watch.asking(&steps);
        let width = pool.pace.live_width_for(&project, &asking)?;
        assert!(H::LOOK_SECS >= TICK_SECS);
        if self.last_look.elapsed() >= Duration::from_secs(H::LOOK_SECS) {
            self.last_look = Instant::now();
            self.is_due = true;
        }
        assert!(width <= pool.pace.room);
        Ok(width)
    }
}

impl<H: Host> Pool<'_, H> {
    fn run(&self, watch: &mut Watch<H::Access>, active: bool) -> Result<Next> {
        assert!(self.pace.room > 0);
        let Service { repo, settings, .. } = self.service;
        repo.start_work()?;
        let mut flight = Flight {
            delivery: active,
            is_due: true,
            is_spent: false,
            is_reserved: false,
            last_look: Instant::now(),
            checks: if settings.once || settings.auto_land {
                CheckSlots::default()
            } else {
                check_slots(H::MACHINE, &repo.project())?
            },
            busy: watch.active_checks(&repo.active_steps()?),
        };
        let result = self.execute(watch, &mut flight);
        self.pace.finish()?;
        if settings.auto_land
            && !self.service.stopped()
            && watch.sending.is_none()
            && let Some(id) = repo.latest_approval()?
        {
            watch.dispatch(id, None);
            flight.delivery = true;
            if settings.once {
                self.service.collect(watch, true)?;
            }
        }
        let done = result?;
        if self.service.stopped() {
            return Ok(("stopped", Some(0)));
        }
        if watch.is_full {
            return Ok((sandbox::Unavailable::FULL.0, Some(SPACE_SECS)));
        }
        if done.is_none() && self.pace.wait_ms > 0 {
            return self.service.rest(self.pace, self.since, flight.delivery);
        }
        let due_secs = self.service.due_secs(watch)?;
        assert!(due_secs <= DAY_SECS);
        let hunts_done = due_secs > 0 && repo.hunts_today()? >= settings.hunts_per_day;
        let (reason, planned_secs) = if done.is_none() && (flight.is_spent || hunts_done) {
            let mut wait = if due_secs == 0 {
                REMOTE_WAKE_SECS
            } else {
                due_secs
            };
            if flight.is_spent {
                let left_ms = DAY_MS - now_ms()? % DAY_MS;
                wait = wait.min(left_ms.div_ceil(1000));
                if flight.is_reserved {
                    wait = wait.min(symbiote_core::request::LISTED_MS.div_ceil(1000));
                }
            }
            ("daily_limit", Some(wait.min(REMOTE_WAKE_SECS)))
        } else {
            after_batch(done, settings.interval_secs.min(due_secs))
        };
        assert!(planned_secs.is_none_or(|secs| secs <= DAY_SECS));
        let secs = planned_secs.map(|secs| delay(secs, flight.delivery));
        assert!(secs <= planned_secs);
        Ok((reason, secs))
    }

    fn execute(
        &self,
        watch: &mut Watch<H::Access>,
        flight: &mut Flight,
    ) -> Result<Option<Completion>> {
        let Service { settings, host, .. } = self.service;
        let single = settings.once || settings.auto_land;
        if !watch.is_full {
            self.service.mark("working", 0)?;
        }
        let hunters = host.workers(self.pace)?.models();
        let mut batch = Batch::new(single);
        let (mut width, mut broken) = (self.pace.width(), Broken::default());
        assert_eq!(width == 0, self.pace.wait_ms > 0);
        std::thread::scope(|scope| -> Result<()> {
            let (sender, receiver) = mpsc::sync_channel::<Message>(TASKS_MAX);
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
                if self.service.stopped() {
                    batch.drain();
                    if watch.courier.is_none() || self.service.switching.load(Ordering::Relaxed) {
                        self.service.leave(watch)?;
                    }
                }
                let room = flight
                    .room(self.pace.room)
                    .saturating_sub(watch.workers(&watch.leaving));
                if flight.is_due && batch.has_room(room) {
                    watch.has_news = false;
                    let task = self.pick(watch, hunters, &batch, width, flight, &mut broken);
                    let task = broken.sift(task);
                    flight.is_due = task.is_some();
                    if let Some(task) = task {
                        batch.start();
                        spawn(task);
                    }
                }
                let more = settings.auto_land && batch.draining() && !self.service.stopped();
                if batch.active() == 0 && (watch.courier.is_none() || more) {
                    return Ok(());
                }
                let is_next = flight.is_due && batch.has_room(room);
                let wait_secs = if is_next { 0 } else { TICK_SECS };
                let message = receiver.recv_timeout(Duration::from_secs(wait_secs));
                flight.is_due |= message.is_ok();
                watch.receive_result(message, &mut batch, &mut broken)?;
                let live = broken.sift(flight.tick(self, watch, &mut batch));
                flight.is_due |= live > width;
                width = live;
            }
        })?;
        assert_eq!(
            watch.out(),
            watch.leaving.iter().copied().chain(watch.sending).collect()
        );
        assert_eq!(batch.active(), 0);
        match (batch.completion(), broken.0) {
            (None | Some(Completion::Interrupted), Some(error)) => Err(error),
            (outcome, _) => Ok(outcome),
        }
    }

    fn is_full(&self, watch: &mut Watch<H::Access>) -> Result<bool> {
        let full = !has_room(H::MACHINE)?;
        if full != watch.is_full {
            let (reason, secs) = if full {
                (sandbox::Unavailable::FULL.0, SPACE_SECS)
            } else {
                ("working", 0)
            };
            self.service.mark(reason, secs)?;
            watch.is_full = full;
        }
        if full {
            let busy = watch.cleaning.as_ref().is_some_and(|(start, worker)| {
                !worker.is_finished() || start.elapsed().as_secs() < CLEAN_SECS
            });
            if !busy {
                let project = self.service.repo.project();
                let worker = std::thread::Builder::new().spawn(move || {
                    if let Err(error) = make_room(H::MACHINE, Some(&project)) {
                        eprintln!("Could not make room for working copies: {error:#}");
                    }
                })?;
                watch.cleaning = Some((Instant::now(), worker));
            }
        }
        assert_eq!(full, watch.is_full);
        Ok(full)
    }

    fn pick(
        &self,
        watch: &mut Watch<H::Access>,
        hunters: &[&str],
        batch: &Batch,
        width: usize,
        flight: &mut Flight,
        broken: &mut Broken,
    ) -> Result<Option<Task>> {
        let active = batch.active() + watch.workers(&watch.leaving);
        assert!(active < flight.room(self.pace.room));
        if self.is_full(watch)? {
            return Ok(None);
        }
        let settings = self.service.settings;
        if broken.0.is_some() {
            watch.recover(self.service.repo)?;
            broken.0 = None;
        }
        let steps = self.service.repo.active_steps()?;
        let checks = watch.active_checks(&steps);
        assert!(width <= self.pace.room);
        let share = settings
            .usd_per_day
            .map_or(width, |limit| self.pace.project_width(width, limit));
        let slots = flight.checks;
        let servers = [share.max(1), slots.steady.max(1), 1];
        let lends = checks < slots.short && watch.checks.lends(slots.short);
        if checks < slots.any || lends {
            let next = self.pick_check(watch, hunters, servers, (checks, slots))?;
            if next.is_some() {
                return Ok(next);
            }
        }
        if active >= self.pace.room + checks {
            return Ok(None);
        }
        let project = self.service.repo.project();
        let asking = watch.asking(&steps);
        let finding = steps.iter().filter(|(_, step)| step.uses_finding_place());
        let places = Places {
            width,
            share,
            elsewhere: 0,
            hunting: finding.count(),
            asking: asking.len(),
            turn: ordinary_turn(watch.starts),
        };
        self.control(|control| {
            let full = slots.any > 0 && checks >= slots.any;
            control.options.checks = full.then_some(false);
            control.options.rechecks = watch.checks.allows(slots.any, false);
            control.options.can_ask = places.asking < width;
            control.options.urgent_only =
                width == 0 && places.asking == 0 && self.pace.urgent_ready()?;
            if let Some(limit) = settings.usd_per_day {
                let (used, paid) =
                    symbiote_providers::budget::project_today(&settings.home, &project)?;
                flight.is_spent = used >= limit;
                flight.is_reserved = flight.is_spent && paid < limit;
                control.options.only_requested = flight.is_spent || places.is_over_share();
            }
            control.options.hunts = batch.dispatch(places);
            control.options.turn = places.turn.filter(|_| !control.options.urgent_only);
            let task = self.observed(control, watch, hunters, servers)?;
            watch.starts += u64::from(task.is_some());
            Ok(task)
        })
    }

    fn pick_check(
        &self,
        watch: &mut Watch<H::Access>,
        hunters: &[&str],
        mut servers: [usize; 3],
        (checks, slots): (usize, CheckSlots),
    ) -> Result<Option<Task>> {
        let only_proofs = checks >= slots.any;
        servers[1] = if only_proofs { slots.short } else { slots.any };
        assert!(checks < servers[1]);
        let allows = !only_proofs && watch.checks.allows(slots.any, true);
        let (stage, nth) = watch.checks.turn();
        self.control(|control| {
            control.options.check_turn(nth, stage);
            control.options.only_proofs = only_proofs;
            control.options.rechecks = allows;
            let next = self.observed(control, watch, hunters, servers)?;
            if next.is_none() && !only_proofs && !allows && watch.checks.may_fill(slots.any) {
                assert!(watch.checks.active().len() < slots.any);
                assert_eq!(control.options.checks, Some(true));
                control.options.rechecks = true;
                return self.observed(control, watch, hunters, servers);
            }
            Ok(next)
        })
    }

    fn observed(
        &self,
        control: &mut Controller<'_>,
        watch: &mut Watch<H::Access>,
        hunters: &[&str],
        servers: [usize; 3],
    ) -> Result<Option<Task>> {
        assert_eq!(servers[2], 1);
        assert!(servers.iter().all(|n| (1..=TASKS_MAX).contains(n)));
        let due_before = self.service.repo.is_check_recheck_due(now_ms()?);
        if due_before {
            self.service.shadow.latch_pressure();
        }
        let turn = control.options.turn;
        let only_proofs = control.options.only_proofs;
        control.options.servers = servers;
        control.options.flow = Some(Default::default());
        let next = control.pick(&mut watch.held, hunters)?;
        let chosen = next.as_ref().and_then(Task::resource);
        let flow = control
            .options
            .flow
            .take()
            .and_then(|cell| cell.into_inner());
        if let (Some(task), Some((slot, Resource::Checks))) = (&next, chosen) {
            let costs = flow.as_ref().map_or([1, 1], |flow| flow.costs);
            watch.checks.start(task.run, slot, costs, only_proofs);
        }
        if let Some(flow) = flow {
            let queued =
                flow.counts[Slot::Prove as usize][0] + flow.counts[Slot::Verify as usize][0];
            let picked_recheck = matches!(chosen, Some((Slot::Merge, Resource::Checks)));
            let due_recheck =
                due_before || picked_recheck || self.service.repo.is_check_recheck_due(flow.at_ms);
            self.service.shadow.publish(queued, due_recheck);
            self.service.host.report(json!({
                "event": "flow", "at_ms": flow.at_ms, "flows": flow.counts, "servers": servers,
                "rechecks": flow.rechecks, "held": flow.held, "late": flow.late,
                "turn": turn, "checks": control.options.checks, "only_proofs": only_proofs,
                "picked": next.is_some(),
                "slot": chosen.map(|(slot, _)| slot as u8),
                "pool": chosen.map(|(_, pool)| pool as u8),
            }));
        }
        Ok(next)
    }

    fn control<T>(&self, act: impl FnOnce(&mut Controller<'_>) -> Result<T>) -> Result<T> {
        let Service {
            repo,
            settings,
            host,
            ..
        } = self.service;
        assert!(settings.hunts_per_day > 0);
        assert!((1..=TASKS_MAX).contains(&self.pace.room));
        act(&mut Controller {
            repo,
            options: Options {
                servers: [1; 3],
                flow: None,
                can_ask: false,
                checks: None,
                only_proofs: false,
                rechecks: true,
                urgent_only: false,
                only_requested: false,
                pile_clock: H::PILE_CLOCK,
                turn: None,
                grants: symbiote_providers::catalog::GRANTS,
                spent: &|now, runs| {
                    symbiote_providers::budget::spent(&settings.home, &repo.project(), now, runs)
                },
                hunts: Hunts::Follow,
                hunts_per_day: settings.hunts_per_day,
                runtime: settings.runtime,
                stop: &|| self.service.stopped(),
            },
            emit: &mut |event| host.show(event),
        })
    }

    fn worker(&self, task: Task) -> Result<Done> {
        assert!(self.pace.room > 0);
        let mut team = self.service.host.workers(self.pace)?;
        let done = self.control(|control| control.work(task, &mut team))?;
        self.pace.enter(self.service.repo)?;
        Ok(done)
    }
}
