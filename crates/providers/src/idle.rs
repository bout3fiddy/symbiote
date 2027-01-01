use crate::inference::shown;
use crate::machine::{Copy, Limits, Machine, base, names, passing};
use crate::replay::{self, Heard, Key, Replay, Work};
use crate::sandbox::Unavailable;
use crate::shadow::{self, Heard as ShadowHeard, SHADOW_STOP_WAIT, Shadow, ShadowStop};
use anyhow::{Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use symbiote_engine::callback::Answer;
use symbiote_engine::line::Find;
use symbiote_engine::process::{KILLED, TIMED_OUT};
use symbiote_engine::replay::SKIP_MAX;
use symbiote_engine::shadow::ShadowSignal;
use symbiote_engine::{Repo, Runtime};

const DEADLINE: Duration = Duration::from_secs(240);
const TICK: Duration = Duration::from_millis(200);
const STOP_STEP: Duration = Duration::from_millis(20);
const LAST: &str = "idle-turn";
const HOUR: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(30);
const SAID_BYTES_MAX: usize = 16 * 1024;
const TEXT_BYTES_MAX: usize = 2000;
const _: () = {
    assert!(TICK.as_secs() < 1);
    assert!(DEADLINE.as_secs() + RETRY.as_secs() < HOUR.as_secs());
    assert!(3 * TEXT_BYTES_MAX < SAID_BYTES_MAX);
};

pub struct Idle {
    machine: &'static dyn Machine,
    hourly: Option<SystemTime>,
    name: String,
    command: Vec<String>,
    commit: String,
    is_ended: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<Answer>>>,
}

pub struct ShadowControl {
    pub signal: Arc<ShadowSignal>,
    pub stop: ShadowStop,
    pub done: Arc<AtomicBool>,
}

struct MarkDone(Option<Arc<AtomicBool>>);

impl Drop for MarkDone {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            done.store(true, Ordering::SeqCst);
            assert!(done.load(Ordering::SeqCst));
        }
        assert!(self.0.is_none());
    }
}

struct Keep {
    idle: Option<Idle>,
    replay: Option<Replay>,
    shadow: Option<Shadow>,
    held: Option<Box<Work>>,
    deferred: Vec<Key>,
    hourly_after: Instant,
    replay_after: Instant,
    shadow_after: Instant,
    spare_after: Instant,
    said: String,
    signal: Option<Arc<ShadowSignal>>,
    stop: ShadowStop,
}

impl Keep {
    fn new(signal: Option<Arc<ShadowSignal>>, stop: ShadowStop) -> Self {
        let now = Instant::now();
        let state = Self {
            idle: None,
            replay: None,
            shadow: None,
            held: None,
            deferred: vec![],
            hourly_after: now,
            replay_after: now,
            shadow_after: now,
            spare_after: now,
            said: String::new(),
            signal,
            stop,
        };
        assert!(state.active_lanes() == 0);
        assert!(state.held.is_none() && state.deferred.is_empty());
        state
    }

    fn stop_shadow(&mut self) {
        self.stop.ended.store(true, Ordering::SeqCst);
        if let Some(mut running) = self.shadow.take() {
            let _ = running.stop_and_wait(SHADOW_STOP_WAIT);
        }
        assert!(self.shadow.is_none());
        assert!(self.stop.ended.load(Ordering::SeqCst));
    }

    fn active_lanes(&self) -> usize {
        let count = usize::from(self.idle.is_some())
            + usize::from(self.replay.is_some())
            + usize::from(self.shadow.is_some());
        assert!(count <= 1);
        assert!(
            count == 0 || self.idle.is_some() || self.replay.is_some() || self.shadow.is_some()
        );
        count
    }

    fn defer(&mut self, key: Key) {
        assert!(key.is_valid());
        if !self.deferred.contains(&key) {
            if self.deferred.len() >= SKIP_MAX {
                self.deferred.remove(0);
            }
            self.deferred.push(key);
        }
        assert!(self.deferred.len() <= SKIP_MAX);
    }

    fn note(&mut self, error: &anyhow::Error) {
        let is_busy = error
            .downcast_ref()
            .is_some_and(|why| [Unavailable::BUSY, Unavailable::FULL].contains(why));
        let why = format!("{error:#}");
        assert!(!why.is_empty());
        if !is_busy && why != self.said {
            eprintln!("Left the idle command: {why}");
            self.said = why;
        }
        assert!(is_busy || !self.said.is_empty());
    }

    fn step(&mut self, machine: &'static dyn Machine, (repo, runtime): (&Repo, Option<Runtime>)) {
        assert!(self.active_lanes() <= 1);
        let paused = match repo.is_paused() {
            Ok(paused) => paused,
            Err(error) => {
                (self.idle, self.replay, self.shadow, self.held) = (None, None, None, None);
                self.deferred.clear();
                self.note(&error);
                return;
            }
        };
        if paused {
            (self.idle, self.replay, self.shadow, self.held) = (None, None, None, None);
            self.deferred.clear();
            return;
        }
        if self.poll_active(repo) {
            assert!(self.active_lanes() <= 1);
            return;
        }
        self.start_next(machine, (repo, runtime));
        assert!(self.active_lanes() <= 1);
    }

    fn poll_active(&mut self, repo: &Repo) -> bool {
        assert!(self.active_lanes() <= 1);
        if let Some(run) = &mut self.idle {
            let was_hourly = run.hourly.is_some();
            match run.hear(repo) {
                Ok(true) => self.idle = None,
                Ok(false) => {}
                Err(error) => {
                    self.idle = None;
                    let target = if was_hourly {
                        &mut self.hourly_after
                    } else {
                        &mut self.spare_after
                    };
                    *target = Instant::now() + RETRY;
                    self.note(&error);
                }
            }
            return true;
        }
        if let Some(run) = &mut self.replay {
            let key = run.key();
            match run.hear(repo) {
                Ok(Heard::Busy) => {}
                Ok(Heard::Done) => {
                    self.replay = None;
                    self.deferred.retain(|one| *one != key);
                }
                Ok(Heard::Wait(work, error)) => {
                    self.replay = None;
                    self.defer(work.key());
                    self.held = Some(work);
                    self.replay_after = Instant::now() + RETRY;
                    self.note(&error);
                }
                Err(error) => {
                    self.replay = None;
                    self.deferred.retain(|one| *one != key);
                    self.replay_after = Instant::now() + RETRY;
                    self.note(&error);
                }
            }
            return true;
        }
        if let Some(run) = &mut self.shadow {
            match run.hear() {
                Ok(ShadowHeard::Busy) => {}
                Ok(ShadowHeard::Done) => self.shadow = None,
                Ok(ShadowHeard::Idle) => {
                    self.shadow = None;
                    self.shadow_after = Instant::now() + RETRY;
                }
                Err(error) => {
                    self.shadow = None;
                    self.shadow_after = Instant::now() + RETRY;
                    self.note(&error);
                }
            }
            return true;
        }
        assert!(self.active_lanes() == 0);
        false
    }

    fn start_next(
        &mut self,
        machine: &'static dyn Machine,
        (repo, runtime): (&Repo, Option<Runtime>),
    ) {
        assert!(self.active_lanes() == 0);
        let now = Instant::now();
        if now >= self.hourly_after {
            match hourly_due(repo) {
                Ok(true) => match start(machine, repo, runtime, true) {
                    Ok(Some(run)) => {
                        self.idle = Some(run);
                        return;
                    }
                    Ok(None) => self.hourly_after = now + RETRY,
                    Err(error) => {
                        self.hourly_after = now + RETRY;
                        self.note(&error);
                    }
                },
                Ok(false) => {}
                Err(error) => {
                    self.hourly_after = now + RETRY;
                    self.note(&error);
                }
            }
        }
        if now >= self.replay_after && self.start_replay(machine, repo, now) {
            return;
        }
        if now >= self.shadow_after && self.start_shadow(machine, repo, now) {
            return;
        }
        if now >= self.spare_after {
            match start(machine, repo, runtime, false) {
                Ok(Some(run)) => self.idle = Some(run),
                Ok(None) => self.spare_after = now + RETRY,
                Err(error) => {
                    self.spare_after = now + RETRY;
                    self.note(&error);
                }
            }
        }
        assert!(self.active_lanes() <= 1);
    }

    fn start_shadow(&mut self, machine: &'static dyn Machine, repo: &Repo, now: Instant) -> bool {
        assert!(self.active_lanes() == 0);
        let Some(signal) = &self.signal else {
            return false;
        };
        match shadow::start(machine, repo, signal, self.stop.clone()) {
            Ok(Some(run)) => {
                self.shadow = Some(run);
                assert!(self.active_lanes() == 1);
                true
            }
            Ok(None) => {
                self.shadow_after = now + TICK;
                false
            }
            Err(error) => {
                self.shadow_after = now + RETRY;
                self.note(&error);
                false
            }
        }
    }

    fn start_replay(&mut self, machine: &'static dyn Machine, repo: &Repo, now: Instant) -> bool {
        assert!(self.idle.is_none() && self.replay.is_none());
        assert!(self.deferred.len() <= SKIP_MAX);
        match replay::start(machine, repo, &self.deferred) {
            Ok(Some(run)) => {
                self.replay = Some(run);
                return true;
            }
            Ok(None) => {}
            Err(error) => {
                self.replay_after = now + RETRY;
                self.note(&error);
                return false;
            }
        }
        if self.deferred.len() == 1
            && let Some(work) = self.held.take()
        {
            self.replay = Some(replay::resume(machine, *work));
            return true;
        }
        if !self.deferred.is_empty() {
            self.deferred.clear();
            self.held = None;
        }
        self.replay_after = now + RETRY;
        false
    }
}

fn hourly_due(repo: &Repo) -> Result<bool> {
    assert!(repo.state_dir.is_absolute());
    let last = repo.state_dir.join(LAST);
    assert_eq!(last.parent(), Some(repo.state_dir.as_path()));
    let due = !last.try_exists()? || last.metadata()?.modified()?.elapsed().unwrap_or(HOUR) >= HOUR;
    Ok(due)
}

pub(crate) fn has_hourly_due(repo: &Repo) -> Result<bool> {
    assert!(repo.state_dir.is_absolute());
    if !hourly_due(repo)? {
        return Ok(false);
    }
    let has_idle = repo.policy(None)?.idle.is_some();
    assert!(!has_idle || repo.state_dir.is_absolute());
    Ok(has_idle)
}

pub fn keep(
    machine: &'static dyn Machine,
    (repo, runtime): (&Repo, Option<Runtime>),
    is_over: impl Fn() -> bool,
) {
    assert!(repo.state_dir.is_absolute());
    keep_with_shadow(machine, (repo, runtime), None, is_over);
}

pub fn keep_with_shadow(
    machine: &'static dyn Machine,
    (repo, runtime): (&Repo, Option<Runtime>),
    control: Option<ShadowControl>,
    is_over: impl Fn() -> bool,
) {
    assert!(repo.state_dir.is_absolute());
    let (signal, stop, done) = match control {
        Some(control) => (Some(control.signal), control.stop, Some(control.done)),
        None => (
            None,
            ShadowStop::from_flag(Arc::new(AtomicBool::new(false))),
            None,
        ),
    };
    let _mark_done = MarkDone(done);
    let mut state = Keep::new(signal, stop.clone());
    while !is_over() && !stop.is_stopped() {
        state.step(machine, (repo, runtime));
        let mut slept = Duration::ZERO;
        while slept < TICK && !is_over() && !stop.is_stopped() {
            let step = STOP_STEP.min(TICK - slept);
            thread::sleep(step);
            slept += step;
        }
    }
    state.stop_shadow();
    assert!(is_over() || stop.is_stopped());
}

pub fn start(
    machine: &'static dyn Machine,
    repo: &Repo,
    runtime: Option<Runtime>,
    hourly: bool,
) -> Result<Option<Idle>> {
    let Some((command, plan)) = repo.errand(runtime, hourly)? else {
        return Ok(None);
    };
    let (name, commit) = (passing(), plan.base.head.clone());
    let is_ended = Arc::new(AtomicBool::new(false));
    let (own, first, ended) = (name.clone(), shown(&command), is_ended.clone());
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + DEADLINE;
        let ran = |command: &str| {
            if ended.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let mut copy = Copy::of(machine, &plan, own.clone())?;
            copy.verb = if hourly { "run" } else { "idle" };
            let secs = deadline.saturating_duration_since(Instant::now()).as_secs();
            if secs == 0 || ended.load(Ordering::SeqCst) {
                return copy.drop().map(|()| None);
            }
            let limits = Limits {
                kept: [0, SAID_BYTES_MAX],
                secs,
                is_online: false,
            };
            let ran = copy.run(command, vec![], limits);
            copy.drop()?;
            ran.map(Some)
        };
        if !names(machine)?.contains(&base(&plan)) {
            return Err(Unavailable::BUSY.into());
        }
        let Some(one) = ran(&first)? else {
            return Ok(Answer::Passed);
        };
        let (code, find) = (one.code, find(&one.tail));
        let (1, Some(find)) = (code, find) else {
            let said = String::from_utf8_lossy(&one.tail).into_owned();
            let broken = Answer::Broken { code, said };
            return Ok(if code == 0 { Answer::Passed } else { broken });
        };
        let Some(two) = ran(&find.replay)? else {
            return Ok(Answer::Passed);
        };
        let is_late = [TIMED_OUT, KILLED].contains(&two.code) && Instant::now() >= deadline;
        let again = self::find(&two.tail).filter(|_| two.code == 1);
        if again.is_some_and(|again| again.key == find.key) {
            return Ok(Answer::Found(find));
        }
        let said = String::from_utf8_lossy(&two.tail).into_owned();
        let code = two.code;
        let broken = Answer::Broken { code, said };
        let is_answer = is_late || [0, 1].contains(&code);
        Ok(if is_answer { Answer::Passed } else { broken })
    });
    assert!(!commit.is_empty());
    Ok(Some(Idle {
        machine,
        hourly: hourly.then(SystemTime::now),
        name,
        command,
        commit,
        is_ended,
        worker: Some(worker),
    }))
}

fn find(said: &[u8]) -> Option<Find> {
    let line = said.trim_ascii_end().rsplit(|byte| *byte == b'\n').next()?;
    assert!(!line.contains(&b'\n'));
    let find: Find = serde_json::from_slice(line).ok()?;
    let texts = [&find.key, &find.words, &find.replay].map(|text| text.trim().len());
    let is_fit = texts.iter().all(|len| (1..=TEXT_BYTES_MAX).contains(len));
    let is_fit = is_fit && line.starts_with(b"{") && !find.replay.contains('\0');
    assert!(!is_fit || !find.key.is_empty());
    is_fit.then_some(find)
}

impl Idle {
    pub fn hear(&mut self, repo: &Repo) -> Result<bool> {
        assert!(!self.commit.is_empty());
        assert!(repo.state_dir.is_absolute());
        let done = self.worker.take_if(|worker| worker.is_finished());
        let Some(worker) = done else {
            return Ok(self.worker.is_none());
        };
        let answer = worker.join().map_err(|_| anyhow!("it panicked"))??;
        repo.heard((&self.command, &self.commit), answer)?;
        if let Some(started) = self.hourly {
            std::fs::File::create(repo.state_dir.join(LAST))?.set_modified(started)?;
        }
        Ok(true)
    }
}

pub(crate) fn leave(machine: &'static dyn Machine, name: &str, is_ended: &AtomicBool) {
    assert!(name.starts_with("temp-"));
    assert!(!name.contains('/'));
    is_ended.store(true, Ordering::SeqCst);
    let name = name.to_owned();
    thread::spawn(move || Copy::known(machine, name).drop());
}

impl Drop for Idle {
    fn drop(&mut self) {
        assert!(self.name.starts_with("temp-"));
        let worker = self.worker.take();
        assert!(self.worker.is_none());
        if worker.is_none_or(|worker| worker.is_finished()) {
            return;
        }
        leave(self.machine, &self.name, &self.is_ended);
    }
}
