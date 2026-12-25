use super::*;
use std::time::Duration;

const HOLD: Duration = Duration::from_millis(300);
const KEY: &str = "worker:Bun";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Meanwhile {
    Worker,
    Withdraw,
    Policy,
    Crash,
}

struct Open<'a> {
    repo: &'a Repo,
    inner: RebaseProbe,
    event: Meanwhile,
    id: u64,
}

impl Workers for Open<'_> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        let guard = self.repo.lock().context("state stayed locked")?;
        if matches!(step, Step::Verify(_)) {
            let mut state = self.repo.state()?;
            match self.event {
                Meanwhile::Worker => state.record_baseline(KEY.into(), vec![], false),
                Meanwhile::Policy => {
                    fs::remove_file(self.repo.state_dir.join("github.json"))?;
                }
                Meanwhile::Crash => panic!("killed during verification"),
                Meanwhile::Withdraw => {
                    drop(guard);
                    self.repo.withdraw(self.id)?;
                    return self.inner.execute(step, plan, snapshot, sheet);
                }
            }
            self.repo.save(&state)?;
        }
        drop(guard);
        self.inner.execute(step, plan, snapshot, sheet)
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for event in [
        Meanwhile::Worker,
        Meanwhile::Withdraw,
        Meanwhile::Policy,
        Meanwhile::Crash,
    ] {
        check(case, event).with_context(|| format!("{event:?} during a re-check"))?;
    }
    new_policy(case)
}

fn new_policy(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    let file = repo.state_dir.join("github.json");
    let old = fixture_text(&file)?;
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |event| {
            let action = Action::Review;
            if matches!(event, Event::Dispatch { action: now, .. } if now == action) {
                fs::write(&file, old.replace("tests", "all tests")).expect("no new policy");
            }
        },
    };
    let run = controller.round(&mut script(case)?)?.context("no run")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let policy = json!(repo.github_policy()?);
    assert_eq!(policy["checks"], json!(["all tests"]));
    let fix = json!(repo.state()?.delivery);
    assert_eq!(fix["policy"], policy, "opened a fix under an old policy");
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    reopened::settle(&repo, 1, case, &mut host).map(drop)
}

fn check(case: Sample, event: Meanwhile) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        main_running: true,
        ..Default::default()
    };
    for _ in 0..2 {
        let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
        repo.accept_with(id, || Ok(&mut host), Some(&mut idle))?;
        assert_eq!(idle.dispatches, 0);
    }
    let mut team = Open {
        repo: &repo,
        inner: RebaseProbe::new(case, Verdict::Approve)?,
        event,
        id,
    };
    let held = repo.lock()?;
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(HOLD);
            drop(held);
        });
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            repo.accept_with(id, || Ok(&mut host), Some(&mut team))
        }))
    });
    assert_eq!(result.is_err(), event == Meanwhile::Crash);
    assert_eq!(host.merges, 0);
    let state = repo.state()?;
    if event == Meanwhile::Worker {
        let reply = result.map_err(|_| anyhow::anyhow!("panic"))??;
        assert_eq!(reply["pending"]["base"], host.main);
        assert!(state.baseline_entry(KEY).is_some(), "worker state lost");
        return Ok(());
    }
    assert!(!matches!(result, Ok(Ok(_))), "stale re-check was kept");
    assert_eq!(state.delivery.is_none(), event == Meanwhile::Withdraw);
    if event == Meanwhile::Crash {
        host.main_running = false;
        let repo = Repo::open(&repo.root)?;
        assert!(repo.recover_workers()?.is_empty());
        reopened::settle(&repo, id, case, &mut host)?;
        return held_briefly(&repo);
    }
    repo.lock().map(drop)
}

fn held_briefly(repo: &Repo) -> Result<()> {
    let held = repo.lock()?;
    assert!(repo.lock().is_err(), "took a lock that is in use");
    let taken = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(HOLD);
            drop(held);
        });
        repo.lock().map(drop)
    });
    taken.context("gave up on a lock held for a moment")
}
