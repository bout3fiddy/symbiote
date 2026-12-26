use crate::budget::Pace;
use crate::inference::shown;
use crate::machine::{Copy, Limits, Machine, passing};
use anyhow::{Result, anyhow};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use symbiote_core::pace::RUN_USD;
use symbiote_engine::callback::Answer;
use symbiote_engine::line::Find;
use symbiote_engine::process::TIMED_OUT;
use symbiote_engine::{Repo, Runtime};

const SECS: u64 = 120;
const WAIT_MS: u64 = 150_000;
const PAUSE: Duration = Duration::from_millis(200);
const ENDING_MAX: Duration = Duration::from_secs(5);
const SAID_BYTES_MAX: usize = 16 * 1024;
const TEXT_BYTES_MAX: usize = 2000;
const _: () = {
    assert!(SECS * 1000 < WAIT_MS);
    assert!(3 * TEXT_BYTES_MAX < SAID_BYTES_MAX);
};

pub struct Idle {
    machine: &'static dyn Machine,
    name: String,
    command: Vec<String>,
    commit: String,
    worker: Option<JoinHandle<Result<Answer>>>,
}

pub fn start(
    machine: &'static dyn Machine,
    (repo, runtime, hunts_per_day): (&Repo, Option<Runtime>, u32),
    (pace, wait_ms): (&Pace, u64),
) -> Result<Option<Idle>> {
    let refill_ms = pace.account_snapshot().jar.refill_ms(RUN_USD);
    assert!(wait_ms <= pace.wait_ms);
    if refill_ms < pace.wait_ms || wait_ms < WAIT_MS {
        return Ok(None);
    }
    let Some((command, plan)) = repo.errand(runtime, hunts_per_day)? else {
        return Ok(None);
    };
    let (name, commit) = (passing(), plan.base.head.clone());
    let (own, first) = (name.clone(), shown(&command));
    let worker = thread::spawn(move || {
        let answer = |command: &str| answer(Copy::of(machine, &plan, own.clone())?, command);
        let told = answer(&first)?;
        let Answer::Found(find) = told else {
            return Ok(told);
        };
        Ok(match answer(&find.replay)? {
            Answer::Found(again) if again.key == find.key => Answer::Found(find),
            Answer::Found(_) => Answer::Passed,
            other => other,
        })
    });
    assert!(!commit.is_empty());
    Ok(Some(Idle {
        machine,
        name,
        command,
        commit,
        worker: Some(worker),
    }))
}

fn answer(mut copy: Copy<'_>, command: &str) -> Result<Answer> {
    copy.verb = "idle";
    let limits = Limits {
        kept: [0, SAID_BYTES_MAX],
        secs: SECS,
        is_online: false,
    };
    let ran = copy.run(command, vec![], limits);
    copy.drop()?;
    let ran = ran?;
    assert!(ran.head.is_empty());
    assert!(ran.tail.len() <= SAID_BYTES_MAX);
    Ok(match (ran.code, find(&ran.tail)) {
        (0, _) => Answer::Passed,
        (1..TIMED_OUT, Some(find)) => Answer::Found(find),
        (code, _) => {
            let said = String::from_utf8_lossy(&ran.tail).into_owned();
            Answer::Broken { code, said }
        }
    })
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
    pub fn hear(&mut self, repo: &Repo) -> Result<()> {
        assert!(!self.commit.is_empty());
        assert!(repo.state_dir.is_absolute());
        let done = self.worker.take_if(|worker| worker.is_finished());
        let Some(worker) = done else {
            return Ok(());
        };
        let answer = worker.join().map_err(|_| anyhow!("it panicked"))??;
        repo.heard((&self.command, &self.commit), answer)
    }

    pub fn end(&mut self) {
        let started = Instant::now();
        let is_done = || self.worker.as_ref().is_none_or(JoinHandle::is_finished);
        assert!(self.name.starts_with("temp-"));
        while !is_done() && started.elapsed() < ENDING_MAX {
            if Copy::known(self.machine, self.name.clone()).drop().is_ok() {
                break;
            }
            thread::sleep(PAUSE);
        }
        self.worker = None;
    }
}

impl Drop for Idle {
    fn drop(&mut self) {
        self.end();
    }
}
