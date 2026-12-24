use super::*;
use std::time::Duration;
use symbiote_engine::{Questions, Sheet};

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
    late_answer(case)
}

struct Late<'a> {
    repo: &'a Repo,
    case: Sample,
    team: Team<resume::AnyStage, Disposable>,
    host: MemHost,
}

impl Late<'_> {
    fn moved(&mut self) -> Result<Value> {
        advance(self.repo, self.case, Change::Disjoint)?;
        self.host.main = self.repo.base()?.head;
        let mut idle = RebaseProbe::new(self.case, Verdict::Approve)?;
        let host = &mut self.host;
        self.repo.accept_with(1, || Ok(host), Some(&mut idle))
    }
}

impl Workers for Late<'_> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        self.team.execute(step, plan, snapshot, sheet)
    }
    fn ask_on(&mut self, plan: &Plan, snapshot: &Snapshot, sheet: &mut Sheet, asked: Questions) {
        let moved = self.moved().expect("a fix on the new main");
        assert_eq!(moved["pending"]["base"], self.host.main);
        self.team.ask_on(plan, snapshot, sheet, asked);
        assert!(!sheet.meter.calls.is_empty());
    }
}

fn late_answer(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut team = Late {
        repo: &repo,
        case,
        team: Team {
            model: resume::AnyStage(case, "supported"),
            sandbox: Disposable::new(case)?,
        },
        host: MemHost::default(),
    };
    let run = Controller {
        repo: &repo,
        options: Options {
            delivery: Some(crate::delivery::preflight(&repo)?),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?;
    assert_eq!(run.map(|run| run.outcome), Some(Outcome::Ready));
    let base = &repo.inspect(1, false)?["run"]["base"]["head"];
    assert_eq!(*base, team.host.main, "a late answer moved a fix back");
    reopened::settle(&repo, 1, case, &mut team.host)?;
    Ok(())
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
    }
    drop(repo.lock()?);
    Ok(())
}
