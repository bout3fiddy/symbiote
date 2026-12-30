use crate::inference::shown;
use crate::machine::{Copy, Limits, Machine, base, names, passing};
use crate::sandbox::Unavailable;
use anyhow::{Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use symbiote_engine::callback::Answer;
use symbiote_engine::line::Find;
use symbiote_engine::process::{KILLED, TIMED_OUT};
use symbiote_engine::{Repo, Runtime};

const DEADLINE: Duration = Duration::from_secs(240);
const TICK: Duration = Duration::from_millis(200);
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

pub fn keep(
    machine: &'static dyn Machine,
    (repo, runtime): (&Repo, Option<Runtime>),
    is_over: impl Fn() -> bool,
) {
    let (mut idle, mut after, mut said) = (None::<Idle>, Instant::now(), String::new());
    while !is_over() {
        let turn = (|| -> Result<()> {
            if repo.is_paused()? {
                idle = None;
            } else if let Some(run) = &mut idle {
                if run.hear(repo)? {
                    idle = None;
                }
            } else if Instant::now() >= after {
                let last = repo.state_dir.join(LAST);
                let due = !last.try_exists()?
                    || last.metadata()?.modified()?.elapsed().unwrap_or(HOUR) >= HOUR;
                idle = start(machine, repo, runtime, due)?;
                after = Instant::now() + [RETRY, Duration::ZERO][usize::from(idle.is_some())];
            }
            Ok(())
        })();
        if let Err(error) = turn {
            (idle, after) = (None, Instant::now() + RETRY);
            let is_busy = error
                .downcast_ref()
                .is_some_and(|why| [Unavailable::BUSY, Unavailable::FULL].contains(why));
            let why = format!("{error:#}");
            if !is_busy && why != said {
                eprintln!("Left the idle command: {why}");
                said = why;
            }
        }
        thread::sleep(TICK);
    }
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

impl Drop for Idle {
    fn drop(&mut self) {
        assert!(self.name.starts_with("temp-"));
        let worker = self.worker.take();
        if worker.is_none_or(|worker| worker.is_finished()) {
            return;
        }
        self.is_ended.store(true, Ordering::SeqCst);
        let (machine, name) = (self.machine, self.name.clone());
        thread::spawn(move || Copy::known(machine, name).drop());
    }
}
