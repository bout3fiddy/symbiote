use anyhow::{Result, bail};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::Duration;
use symbiote_core::advisory::AdvisoryRecord;
use symbiote_engine::advisory::{AdvisorySource, Due, Wanted, due, record};
use symbiote_engine::{Repo, now_ms};

pub const LOOK_AGAIN_MS: u64 = 60 * 1000;
pub const LOOK_RETRY_MS: u64 = 60 * 60 * 1000;
const LOOK_TICK: Duration = Duration::from_millis(100);

const _: () = {
    assert!(LOOK_TICK.as_millis() < LOOK_AGAIN_MS as u128);
    assert!(LOOK_AGAIN_MS < LOOK_RETRY_MS);
};

type Answer = Receiver<Result<Vec<AdvisoryRecord>>>;

#[derive(Default)]
pub struct Look {
    pending: Option<(&'static str, Wanted, Answer)>,
    seen: Option<(String, u64)>,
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
        now_ms: u64,
    ) -> Result<()> {
        assert!(now_ms > 0);
        let turned = if self.is_looking() {
            self.hear(repo, now_ms)
        } else {
            self.start(repo, source, now_ms)
        };
        if turned.is_err() {
            assert!(!self.is_looking());
            (self.seen, self.after_ms) = (None, now_ms.saturating_add(LOOK_RETRY_MS));
        }
        assert!(turned.is_ok() || self.after_ms > now_ms);
        turned
    }

    fn hear(&mut self, repo: &Repo, now_ms: u64) -> Result<()> {
        let Some((name, wanted, answer)) = self.pending.take() else {
            return Ok(());
        };
        assert!(!name.is_empty());
        match answer.try_recv() {
            Ok(records) => record(repo, name, wanted, records?, now_ms)?,
            Err(TryRecvError::Disconnected) => bail!("the source stopped without an answer"),
            Err(TryRecvError::Empty) => self.pending = Some((name, wanted, answer)),
        }
        assert!(now_ms > 0);
        Ok(())
    }

    fn start<S: AdvisorySource + Send + 'static>(
        &mut self,
        repo: &Repo,
        source: impl FnOnce() -> S,
        now_ms: u64,
    ) -> Result<()> {
        assert!(self.pending.is_none());
        if now_ms < self.after_ms {
            return Ok(());
        }
        self.after_ms = now_ms.saturating_add(LOOK_AGAIN_MS);
        let head = repo.base()?.head;
        let is_seen = |(seen, due_ms): &(String, u64)| *seen == head && now_ms < *due_ms;
        if self.seen.as_ref().is_some_and(is_seen) {
            return Ok(());
        }
        let mut source = source();
        let name = source.name();
        match due(repo, name, now_ms)? {
            Due::At(due_ms) => self.seen = Some((head, due_ms)),
            Due::Now(wanted) => {
                let (sender, answer) = sync_channel(1);
                let packages = wanted.packages().to_vec();
                std::thread::spawn(move || {
                    let _ = sender.send(source.fetch(&packages));
                });
                self.pending = Some((name, wanted, answer));
            }
        }
        assert!(self.after_ms > now_ms);
        Ok(())
    }
}

pub fn look_out<S: AdvisorySource + Send + 'static>(
    repo: &Repo,
    source: impl Fn() -> S,
    is_ready: impl Fn() -> bool,
    is_over: impl Fn() -> bool,
) {
    assert!(repo.root.is_absolute());
    assert!(repo.state_dir.is_absolute());
    let mut look = Look::default();
    while !is_over() {
        if is_ready() {
            let turned = now_ms().and_then(|now| look.turn(repo, &source, now));
            if let Err(error) = turned {
                eprintln!("Left the look for known holes: {error:#}");
            }
        }
        std::thread::sleep(LOOK_TICK);
    }
}
