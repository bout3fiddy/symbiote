use anyhow::{Result, anyhow, ensure};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{Builder, Scope, available_parallelism, scope};

const THREADS_MIN: usize = 4;
const THREADS_MAX: usize = 32;
const GROUP_MAX: usize = 8;
const GROUPS_MAX: usize = 3;
const JOBS_MAX: usize = 4096;

static HIRED: AtomicUsize = AtomicUsize::new(0);

struct Jobs<'a, T, R, F> {
    all: &'a [T],
    next: AtomicUsize,
    threads: usize,
    groups: usize,
    hired: &'a AtomicUsize,
    play: F,
    told: SyncSender<Result<R>>,
}

impl<T: Sync, R: Send, F: Fn(&T) -> Result<R> + Sync> Jobs<'_, T, R, F> {
    fn work<'scope>(&'scope self, scope: &'scope Scope<'scope, '_>) {
        for _ in 0..=self.all.len() {
            let nr = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = self.all.get(nr) else {
                return;
            };
            let next = nr + 1;
            if next < self.all.len() && (next < GROUPS_MAX || next >= self.groups) {
                self.hire(scope);
            }
            let ended = catch_unwind(AssertUnwindSafe(|| (self.play)(job)));
            let ended = ended.unwrap_or_else(|_| Err(anyhow!("panicked")));
            assert!(self.told.try_send(ended).is_ok(), "no room for an end");
        }
    }

    fn hire<'scope>(&'scope self, scope: &'scope Scope<'scope, '_>) {
        assert!(self.threads >= THREADS_MIN);
        let is_free = |hired| (hired < self.threads).then_some(hired + 1);
        let place = self
            .hired
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, is_free);
        if place.is_err() {
            return;
        }
        let leave = || assert!(self.hired.fetch_sub(1, Ordering::Relaxed) > 0);
        let hired = Builder::new().spawn_scoped(scope, move || {
            self.work(scope);
            leave();
        });
        if hired.is_err() {
            leave();
        }
    }
}

pub(crate) fn abreast<T: Sync, R: Send>(
    all: &[T],
    play: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let threads = available_parallelism()?.get();
    run(
        all,
        play,
        &HIRED,
        threads.clamp(THREADS_MIN, THREADS_MAX),
        0,
    )
}

pub(crate) fn independent<T: Sync, R: Send>(
    all: &[T],
    play: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    grouped(all, play, 0)
}

pub(crate) fn grouped<T: Sync, R: Send>(
    all: &[T],
    play: impl Fn(&T) -> Result<R> + Sync,
    groups: usize,
) -> Result<Vec<R>> {
    assert!(groups <= all.len());
    let extra = available_parallelism()?.get().saturating_sub(1);
    let hired = AtomicUsize::new(0);
    let result = run(
        all,
        play,
        &hired,
        extra.clamp(THREADS_MIN, GROUP_MAX - 1),
        groups,
    );
    assert_eq!(hired.into_inner(), 0);
    result
}

fn run<T: Sync, R: Send>(
    all: &[T],
    play: impl Fn(&T) -> Result<R> + Sync,
    hired: &AtomicUsize,
    threads: usize,
    groups: usize,
) -> Result<Vec<R>> {
    assert!((THREADS_MIN..=THREADS_MAX).contains(&threads));
    assert!((1..=JOBS_MAX).contains(&all.len()));
    let (told, ends) = sync_channel(all.len());
    let jobs = Jobs {
        all,
        next: AtomicUsize::new(0),
        threads,
        groups,
        hired,
        play,
        told,
    };
    scope(|scope| jobs.work(scope));
    drop(jobs);
    let (mut done, mut failed) = (vec![], vec![]);
    for end in ends {
        match end {
            Ok(end) => done.push(end),
            Err(why) => failed.push(format!("{why:#}")),
        }
    }
    assert_eq!(done.len() + failed.len(), all.len());
    ensure!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(done)
}

pub(crate) fn parts(all: &[fn() -> Result<()>]) -> Result<()> {
    assert!(all.len() > 1);
    abreast(all, |part| part()).map(drop)
}
