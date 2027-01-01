use crate::machine::{self, Machine};
use crate::sandbox::{Sandbox, Unavailable};
use crate::verification::observed;
use anyhow::{Result, anyhow};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use symbiote_core::{Claim, Observation, REPLAYS, reproduced};
use symbiote_engine::blame::Blame;
use symbiote_engine::replay::{Due, Seen, Truth};
use symbiote_engine::{Patch, Plan, Repo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Blame(u64, u64),
    Replay(u64, u64, usize),
}

impl Key {
    pub fn is_valid(self) -> bool {
        match self {
            Self::Blame(bug, fix) => bug > 0 && fix > 0,
            Self::Replay(run, at_ms, _) => run > 0 && at_ms > 0,
        }
    }
}

struct Spare {
    machine: &'static dyn Machine,
    name: String,
    is_ended: Arc<AtomicBool>,
}

impl Sandbox for Spare {
    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(root.is_absolute());
        assert!(self.name.starts_with("temp-"));
        machine::spare(self.machine, plan, root, &self.name, &self.is_ended)
    }

    fn machine(&self) -> &dyn Machine {
        assert!(self.name.starts_with("temp-"));
        assert!(!self.name.contains('/'));
        self.machine
    }
}

struct ReplayWork {
    due: Due,
    draft: Option<Vec<Patch>>,
    landed: Option<Vec<Patch>>,
    seen: Seen,
}

struct BlameWork {
    due: Blame,
    seen: Option<(Truth, Option<&'static str>)>,
}

pub struct Work(Job);

enum Job {
    Blame(BlameWork),
    Replay(ReplayWork),
}

impl Work {
    fn blame(due: Blame) -> Self {
        assert!(due.bug > 0);
        assert!(due.fix > 0);
        Self(Job::Blame(BlameWork { due, seen: None }))
    }

    fn replay(due: Due) -> Self {
        assert!(due.run > 0);
        assert!(!due.test.is_empty());
        Self(Job::Replay(ReplayWork {
            due,
            draft: None,
            landed: None,
            seen: Seen::default(),
        }))
    }

    pub fn key(&self) -> Key {
        let key = match &self.0 {
            Job::Blame(work) => Key::Blame(work.due.bug, work.due.fix),
            Job::Replay(work) => {
                let (run, at_ms, nr) = work.due.key();
                Key::Replay(run, at_ms, nr)
            }
        };
        assert!(key.is_valid());
        key
    }

    fn target(&self) -> Target {
        let target = match &self.0 {
            Job::Blame(work) => Target::Blame(work.due.bug, work.due.fix),
            Job::Replay(work) => Target::Replay(work.due.key(), work.due.landed_run),
        };
        assert!(target.key().is_valid());
        target
    }
}

enum Target {
    Blame(u64, u64),
    Replay(symbiote_engine::replay::Key, u64),
}

impl Target {
    fn key(&self) -> Key {
        let key = match *self {
            Self::Blame(bug, fix) => Key::Blame(bug, fix),
            Self::Replay((run, at_ms, nr), _) => Key::Replay(run, at_ms, nr),
        };
        assert!(key.is_valid());
        key
    }
}

enum Outcome {
    Done(Work),
    Wait(Work, anyhow::Error),
}

enum StepError {
    Wait(anyhow::Error),
    Settled(&'static str),
}

pub enum Heard {
    Busy,
    Done,
    Wait(Box<Work>, anyhow::Error),
}

pub struct Replay {
    machine: &'static dyn Machine,
    name: String,
    target: Target,
    is_ended: Arc<AtomicBool>,
    worker: Option<JoinHandle<Outcome>>,
}

pub fn start(machine: &'static dyn Machine, repo: &Repo, skip: &[Key]) -> Result<Option<Replay>> {
    assert!(repo.state_dir.is_absolute());
    assert!(skip.iter().all(|key| key.is_valid()));
    let blame_skip: Vec<_> = skip
        .iter()
        .filter_map(|key| match *key {
            Key::Blame(bug, fix) => Some((bug, fix)),
            Key::Replay(..) => None,
        })
        .collect();
    if let Some(blame) = repo.blame_due(&blame_skip)? {
        assert!(blame.bug > 0 && blame.fix > 0);
        return Ok(Some(resume(machine, Work::blame(blame))));
    }
    let replay_skip: Vec<_> = skip
        .iter()
        .filter_map(|key| match *key {
            Key::Replay(run, at_ms, nr) => Some((run, at_ms, nr)),
            Key::Blame(..) => None,
        })
        .collect();
    let Some(due) = repo.replay_due(&replay_skip)? else {
        return Ok(None);
    };
    assert!(due.run > 0);
    Ok(Some(resume(machine, Work::replay(due))))
}

pub fn resume(machine: &'static dyn Machine, work: Work) -> Replay {
    assert!(work.key().is_valid());
    let name = machine::passing();
    assert!(name.starts_with("temp-"));
    let target = work.target();
    let is_ended = Arc::new(AtomicBool::new(false));
    let spare = Spare {
        machine,
        name: name.clone(),
        is_ended: is_ended.clone(),
    };
    let worker = thread::spawn(move || run_work(work, spare));
    Replay {
        machine,
        name,
        target,
        is_ended,
        worker: Some(worker),
    }
}

impl Replay {
    pub fn key(&self) -> Key {
        let key = self.target.key();
        assert!(key.is_valid());
        assert!(self.name.starts_with("temp-"));
        key
    }

    pub fn hear(&mut self, repo: &Repo) -> Result<Heard> {
        assert!(self.name.starts_with("temp-"));
        assert!(repo.state_dir.is_absolute());
        let done = self.worker.take_if(|worker| worker.is_finished());
        let Some(worker) = done else {
            return Ok(if self.worker.is_none() {
                Heard::Done
            } else {
                Heard::Busy
            });
        };
        let Ok(outcome) = worker.join() else {
            let is_gone = matches!(
                machine::names(self.machine),
                Ok(names) if !names.contains(&self.name)
            );
            if !is_gone {
                let _ = machine::Copy::known(self.machine, self.name.clone()).drop();
            }
            match self.target {
                Target::Blame(bug, fix) => repo.blamed_open((bug, fix), "error")?,
                Target::Replay(key, landed_run) => repo.replay_open(key, landed_run, "error")?,
            }
            return Err(anyhow!("it panicked"));
        };
        match outcome {
            Outcome::Done(Work(Job::Blame(work))) => {
                let (truth, why) = work.seen.expect("blame verdict");
                repo.blamed(&work.due, truth, why)?;
                Ok(Heard::Done)
            }
            Outcome::Done(Work(Job::Replay(work))) => {
                repo.replayed(&work.due, &work.seen)?;
                Ok(Heard::Done)
            }
            Outcome::Wait(work, error) => Ok(Heard::Wait(Box::new(work), error)),
        }
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        assert!(self.name.starts_with("temp-"));
        let worker = self.worker.take();
        assert!(self.worker.is_none());
        if worker.is_none_or(|worker| worker.is_finished()) {
            return;
        }
        crate::idle::leave(self.machine, &self.name, &self.is_ended);
    }
}

fn run_work(work: Work, spare: Spare) -> Outcome {
    assert!(work.key().is_valid());
    assert!(spare.name.starts_with("temp-"));
    match work.0 {
        Job::Blame(work) => run_blame(work, spare),
        Job::Replay(work) => run_replay(work, spare),
    }
}

fn run_blame(mut work: BlameWork, mut spare: Spare) -> Outcome {
    assert!(work.due.bug > 0 && work.due.fix > 0);
    assert!(spare.name.starts_with("temp-"));
    let tests = [(&work.due.claim, &work.due.plan.recipe)];
    match observed(
        &mut spare,
        (&work.due.plan, &work.due.snapshot),
        &tests,
        vec![],
    ) {
        Ok(seen) => {
            assert_eq!(seen.len(), 1);
            work.seen = Some(classify(&seen[0].1));
            Outcome::Done(Work(Job::Blame(work)))
        }
        Err(error) => match failure(error) {
            StepError::Wait(err) => Outcome::Wait(Work(Job::Blame(work)), err),
            StepError::Settled(why) => {
                work.seen = Some((Truth::Open, Some(why)));
                Outcome::Done(Work(Job::Blame(work)))
            }
        },
    }
}

fn run_replay(mut work: ReplayWork, mut spare: Spare) -> Outcome {
    assert!(work.due.run > 0);
    assert!(spare.name.starts_with("temp-"));
    if work.seen.refused.is_none() {
        if work.draft.is_none() {
            match work.due.snapshot.laid(&work.due.plan, &work.due.draft) {
                Ok(patches) => work.draft = Some(patches),
                Err(_) => return open(work, 0, "moved"),
            }
        }
        let patches = work.draft.clone().expect("draft patches");
        match run_tree(&mut spare, &work.due, patches) {
            Ok((truth, why)) => {
                work.seen.refused = Some(truth);
                work.seen.why = why;
                if truth != Truth::Fail {
                    return Outcome::Done(Work(Job::Replay(work)));
                }
            }
            Err(StepError::Wait(err)) => return Outcome::Wait(Work(Job::Replay(work)), err),
            Err(StepError::Settled(why)) => return open(work, 0, why),
        }
    }
    if work.seen.landed.is_none() {
        assert_eq!(work.seen.refused, Some(Truth::Fail));
        if work.landed.is_none() {
            match work.due.snapshot.laid(&work.due.plan, &work.due.landed) {
                Ok(patches) => work.landed = Some(patches),
                Err(_) => return open(work, 1, "moved"),
            }
        }
        let patches = work.landed.clone().expect("landed patches");
        match run_tree(&mut spare, &work.due, patches) {
            Ok((truth, why)) => {
                work.seen.landed = Some(truth);
                work.seen.why = why;
                if truth != Truth::Pass {
                    return Outcome::Done(Work(Job::Replay(work)));
                }
            }
            Err(StepError::Wait(err)) => return Outcome::Wait(Work(Job::Replay(work)), err),
            Err(StepError::Settled(why)) => return open(work, 1, why),
        }
    }
    assert_eq!(work.seen.refused, Some(Truth::Fail));
    assert_eq!(work.seen.landed, Some(Truth::Pass));
    match run_tree(&mut spare, &work.due, vec![]) {
        Ok((truth, why)) => {
            work.seen.base = Some(truth);
            work.seen.why = why;
            Outcome::Done(Work(Job::Replay(work)))
        }
        Err(StepError::Wait(err)) => Outcome::Wait(Work(Job::Replay(work)), err),
        Err(StepError::Settled(why)) => open(work, 2, why),
    }
}

fn open(mut work: ReplayWork, slot: u8, why: &'static str) -> Outcome {
    assert!(slot <= 2);
    assert!(!why.is_empty());
    match slot {
        0 => work.seen.refused = Some(Truth::Open),
        1 => work.seen.landed = Some(Truth::Open),
        _ => work.seen.base = Some(Truth::Open),
    }
    work.seen.why = Some(why);
    Outcome::Done(Work(Job::Replay(work)))
}

fn run_tree(
    spare: &mut Spare,
    due: &Due,
    patches: Vec<Patch>,
) -> std::result::Result<(Truth, Option<&'static str>), StepError> {
    assert!(!due.test.is_empty());
    assert!(!due.plan.base.head.is_empty());
    let claim = Claim {
        title: "replay".into(),
        probe: due.test.clone(),
        ..Claim::default()
    };
    let tests = [(&claim, &due.plan.recipe)];
    let seen = match observed(spare, (&due.plan, &due.snapshot), &tests, patches) {
        Ok(seen) => seen,
        Err(error) => return Err(failure(error)),
    };
    assert_eq!(seen.len(), 1);
    Ok(classify(&seen[0].1))
}

fn classify(obs: &[Observation; REPLAYS]) -> (Truth, Option<&'static str>) {
    assert_eq!(obs.len(), REPLAYS);
    let result = if reproduced(obs).is_some() {
        (Truth::Fail, None)
    } else if obs.iter().all(|one| *one == Observation::Pass) {
        (Truth::Pass, None)
    } else if obs.contains(&Observation::TimedOut) {
        (Truth::Open, Some("timed_out"))
    } else if obs.contains(&Observation::Other) {
        (Truth::Open, Some("broken"))
    } else {
        (Truth::Open, Some("unsteady"))
    };
    assert!((result.0 == Truth::Open) == result.1.is_some());
    result
}

fn failure(error: anyhow::Error) -> StepError {
    let found = error.downcast_ref::<Unavailable>().copied();
    assert!(found.is_none_or(|why| !why.0.is_empty()));
    let is_transient = |why: Unavailable| {
        matches!(
            why,
            Unavailable::BUSY | Unavailable::FULL | Unavailable::MACHINE
        )
    };
    let outcome = match found {
        Some(why) if why == machine::LATE => StepError::Settled("timed_out"),
        Some(why) if why == machine::CROWDED => StepError::Settled("memory"),
        Some(why) if why == machine::COPY_GONE => StepError::Settled("copy_gone"),
        Some(why) if is_transient(why) => StepError::Wait(error),
        _ => StepError::Settled("error"),
    };
    let is_wait = found.is_some_and(is_transient);
    assert_eq!(matches!(outcome, StepError::Wait(_)), is_wait);
    outcome
}
