use anyhow::{Result, bail, ensure};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;
use symbiote_core::advisory::AdvisoryRecord;
use symbiote_engine::advisory::{AdvisorySource, Due, Revision, Wanted, due, record, revision};
use symbiote_engine::{Repo, Runtime, now_ms};

pub const LOOK_AGAIN_MS: u64 = 60 * 1000;
pub const LOOK_RETRY_MS: u64 = 60 * 60 * 1000;
pub const INVENTORY_MS_MAX: u64 = 5 * 60 * 1000;
pub const FETCH_MS_MAX: u64 = 10 * 60 * 1000;
const LOOK_TICK: Duration = Duration::from_millis(100);

const _: () = {
    assert!(LOOK_TICK.as_millis() < LOOK_AGAIN_MS as u128);
    assert!(LOOK_AGAIN_MS < LOOK_RETRY_MS);
    assert!(INVENTORY_MS_MAX < FETCH_MS_MAX);
    assert!(FETCH_MS_MAX < LOOK_RETRY_MS);
};

type Answer = Receiver<Result<Vec<AdvisoryRecord>>>;

struct Pending {
    name: &'static str,
    wanted: Wanted,
    asked_ms: u64,
    answer: Answer,
}

#[derive(Default)]
pub struct Look {
    pub runtime: Option<Runtime>,
    pending: Option<Pending>,
    fetching: Option<JoinHandle<()>>,
    seen: Option<(Revision, u64)>,
    after_ms: u64,
}

impl Look {
    pub fn is_looking(&self) -> bool {
        self.pending.is_some()
    }

    pub fn turn<S: AdvisorySource + Send + 'static>(
        &mut self,
        repo: &Repo,
        source: impl FnOnce() -> S,
        clock: &dyn Fn() -> u64,
        is_over: &dyn Fn() -> bool,
    ) -> Result<bool> {
        let turned = if self.is_looking() {
            self.hear(repo, clock, is_over)
        } else {
            self.start(repo, source, clock, is_over)
        };
        if turned.is_err() {
            assert!(!self.is_looking());
            let after_ms = clock().saturating_add(LOOK_RETRY_MS);
            (self.seen, self.after_ms) = (None, after_ms);
        }
        assert!(turned.is_ok() || self.seen.is_none());
        turned
    }

    fn hear(
        &mut self,
        repo: &Repo,
        clock: &dyn Fn() -> u64,
        is_over: &dyn Fn() -> bool,
    ) -> Result<bool> {
        let Some(pending) = self.pending.take() else {
            return Ok(false);
        };
        assert!(!pending.name.is_empty());
        let now_ms = clock();
        match pending.answer.try_recv() {
            Ok(records) => {
                self.join()?;
                let check = checked(clock, is_over);
                let wanted = (pending.wanted, records?);
                let source = (pending.name, self.runtime);
                let next = record(repo, source, wanted, now_ms, &check)?;
                self.seen = None;
                if let Some(next) = next {
                    self.after_ms = self.after_ms.min(next.at_ms);
                    return Ok(next.has_work);
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.join()?;
                bail!("the source stopped without an answer")
            }
            Err(TryRecvError::Empty) => {
                let waited_ms = now_ms.saturating_sub(pending.asked_ms);
                ensure!(waited_ms < FETCH_MS_MAX, "the source never answered");
                self.pending = Some(pending);
            }
        }
        assert!(self.pending.is_none() || now_ms < u64::MAX);
        Ok(false)
    }

    fn join(&mut self) -> Result<()> {
        assert!(self.pending.is_none());
        let fetch = self.fetching.take();
        assert!(self.fetching.is_none());
        let ended = fetch.map(JoinHandle::join).transpose();
        ensure!(ended.is_ok(), "the source panicked");
        Ok(())
    }

    fn start<S: AdvisorySource + Send + 'static>(
        &mut self,
        repo: &Repo,
        source: impl FnOnce() -> S,
        clock: &dyn Fn() -> u64,
        is_over: &dyn Fn() -> bool,
    ) -> Result<bool> {
        assert!(self.pending.is_none());
        let now_ms = clock();
        if self.after_ms > now_ms.saturating_add(LOOK_RETRY_MS) {
            (self.seen, self.after_ms) = (None, now_ms);
        }
        if now_ms < self.after_ms {
            return Ok(false);
        }
        self.after_ms = now_ms.saturating_add(LOOK_AGAIN_MS);
        let is_busy = |fetch: &JoinHandle<()>| !fetch.is_finished();
        if self.fetching.as_ref().is_some_and(is_busy) {
            return Ok(false);
        }
        let current = revision(repo)?;
        if let Some((seen, at_ms)) = &self.seen
            && *seen == current
            && now_ms < *at_ms
        {
            self.after_ms = self.after_ms.min(*at_ms);
            return Ok(false);
        }
        let mut source = source();
        let name = source.name();
        match due(repo, (name, self.runtime), now_ms, &checked(clock, is_over))? {
            Due::At(next) => {
                self.seen = (!next.has_work).then_some((current, next.at_ms));
                self.after_ms = self.after_ms.min(next.at_ms);
                return Ok(next.has_work);
            }
            Due::Now(wanted) => {
                let (sender, answer) = sync_channel(1);
                let packages = wanted.packages().to_vec();
                self.fetching = Some(std::thread::spawn(move || {
                    let _ = sender.send(source.fetch(&packages));
                }));
                let asked_ms = clock();
                self.pending = Some(Pending {
                    name,
                    wanted,
                    asked_ms,
                    answer,
                });
            }
        }
        assert!(self.after_ms >= now_ms);
        Ok(false)
    }
}

fn checked<'a>(
    clock: &'a dyn Fn() -> u64,
    is_over: &'a dyn Fn() -> bool,
) -> impl Fn() -> Result<()> + 'a {
    let began_ms = clock();
    let check = move || {
        ensure!(!is_over(), "stopped");
        let spent_ms = clock().saturating_sub(began_ms);
        ensure!(spent_ms < INVENTORY_MS_MAX, "the inventory took too long");
        Ok(())
    };
    assert!(began_ms > 0);
    check
}

pub fn look_out<S: AdvisorySource + Send + 'static>(
    (repo, runtime): (&Repo, Option<Runtime>),
    source: impl Fn() -> S,
    wake: impl Fn(),
    is_ready: impl Fn() -> bool,
    is_over: impl Fn() -> bool,
) {
    assert!(repo.root.is_absolute());
    assert!(repo.state_dir.is_absolute());
    let mut look = Look {
        runtime,
        ..Look::default()
    };
    let clock = || now_ms().unwrap_or(u64::MAX);
    while !is_over() {
        if is_ready() {
            match look.turn(repo, &source, &clock, &is_over) {
                Ok(true) => wake(),
                Err(error) if !is_over() => eprintln!("Left the look for known holes: {error:#}"),
                _ => {}
            }
        }
        std::thread::sleep(LOOK_TICK);
    }
}
