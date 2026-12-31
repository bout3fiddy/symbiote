use crate::machine::{self, Machine};
use crate::sandbox::{Sandbox, Unavailable};
use crate::verification::observed;
use anyhow::{Result, anyhow};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use symbiote_core::{Claim, Observation, REPLAYS, reproduced};
use symbiote_engine::replay::{Due, Key, Seen, Truth};
use symbiote_engine::{Patch, Plan, Repo};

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

pub struct Work {
    due: Due,
    draft: Option<Vec<Patch>>,
    landed: Option<Vec<Patch>>,
    seen: Seen,
}

impl Work {
    fn new(due: Due) -> Self {
        assert!(due.run > 0);
        assert!(!due.test.is_empty());
        Self {
            due,
            draft: None,
            landed: None,
            seen: Seen::default(),
        }
    }

    pub fn key(&self) -> Key {
        assert!(self.due.run > 0);
        assert!(self.due.at_ms > 0);
        self.due.key()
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
    key: Key,
    landed_run: u64,
    is_ended: Arc<AtomicBool>,
    worker: Option<JoinHandle<Outcome>>,
}

pub fn start(machine: &'static dyn Machine, repo: &Repo, skip: &[Key]) -> Result<Option<Replay>> {
    assert!(repo.state_dir.is_absolute());
    let Some(due) = repo.replay_due(skip)? else {
        return Ok(None);
    };
    assert!(due.run > 0);
    Ok(Some(resume(machine, Work::new(due))))
}

pub fn resume(machine: &'static dyn Machine, work: Work) -> Replay {
    assert!(work.due.run > 0);
    let name = machine::passing();
    assert!(name.starts_with("temp-"));
    let key = work.key();
    let landed_run = work.due.landed_run;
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
        key,
        landed_run,
        is_ended,
        worker: Some(worker),
    }
}

impl Replay {
    pub fn key(&self) -> Key {
        assert!(self.key.0 > 0);
        assert!(self.key.1 > 0);
        self.key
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
            repo.replay_open(self.key, self.landed_run, "error")?;
            return Err(anyhow!("it panicked"));
        };
        match outcome {
            Outcome::Done(work) => {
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

fn run_work(mut work: Work, mut spare: Spare) -> Outcome {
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
                    return Outcome::Done(work);
                }
            }
            Err(StepError::Wait(err)) => return Outcome::Wait(work, err),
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
                    return Outcome::Done(work);
                }
            }
            Err(StepError::Wait(err)) => return Outcome::Wait(work, err),
            Err(StepError::Settled(why)) => return open(work, 1, why),
        }
    }
    assert_eq!(work.seen.refused, Some(Truth::Fail));
    assert_eq!(work.seen.landed, Some(Truth::Pass));
    match run_tree(&mut spare, &work.due, vec![]) {
        Ok((truth, why)) => {
            work.seen.base = Some(truth);
            work.seen.why = why;
            Outcome::Done(work)
        }
        Err(StepError::Wait(err)) => Outcome::Wait(work, err),
        Err(StepError::Settled(why)) => open(work, 2, why),
    }
}

fn open(mut work: Work, slot: u8, why: &'static str) -> Outcome {
    assert!(slot <= 2);
    assert!(!why.is_empty());
    match slot {
        0 => work.seen.refused = Some(Truth::Open),
        1 => work.seen.landed = Some(Truth::Open),
        _ => work.seen.base = Some(Truth::Open),
    }
    work.seen.why = Some(why);
    Outcome::Done(work)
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
