use super::*;
use std::time::Duration;

const HOLD: Duration = Duration::from_millis(300);
const KEY: &str = "worker:Bun";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Meanwhile {
    Worker,
    Withdraw,
    Suspend,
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
        meter: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
        let guard = self.repo.lock().context("state stayed locked")?;
        if matches!(step, Step::Verify(_)) {
            let mut state = self.repo.state()?;
            match self.event {
                Meanwhile::Worker => state.record_baseline(KEY.into(), vec![], false),
                Meanwhile::Suspend => state.suspended = Some(self.id),
                Meanwhile::Policy => {
                    fs::remove_file(self.repo.state_dir.join("github.json"))?;
                }
                Meanwhile::Crash => panic!("killed during verification"),
                Meanwhile::Withdraw => {
                    drop(guard);
                    self.repo.withdraw(self.id)?;
                    return self.inner.execute(step, plan, snapshot, meter);
                }
            }
            self.repo.save(&state)?;
        }
        drop(guard);
        self.inner.execute(step, plan, snapshot, meter)
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for event in [
        Meanwhile::Worker,
        Meanwhile::Withdraw,
        Meanwhile::Suspend,
        Meanwhile::Policy,
        Meanwhile::Crash,
    ] {
        check(case, event).with_context(|| format!("{event:?} during a re-check"))?;
    }
    Ok(())
}

fn check(case: Sample, event: Meanwhile) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    let base = repo.base()?.head;
    let branches = repo.git(&["branch", "--list", "symbiote/*"])?;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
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
    assert!(host.branch.is_none());
    let state = repo.state()?;
    if event == Meanwhile::Worker {
        let reply = result.map_err(|_| anyhow::anyhow!("panic"))??;
        assert_eq!(reply["pending"]["base"], host.main);
        assert!(state.baseline_entry(KEY).is_some(), "worker state lost");
        return Ok(());
    }
    assert!(!matches!(result, Ok(Ok(_))), "stale re-check was kept");
    assert_eq!(repo.git(&["branch", "--list", "symbiote/*"])?, branches);
    assert_eq!(state.delivery.is_none(), event == Meanwhile::Withdraw);
    assert!(state.delivery.is_none_or(|job| job.base() == base));
    drop(repo.lock()?);
    Ok(())
}
