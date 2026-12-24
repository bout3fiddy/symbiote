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
    late_answer(case, false)?;
    late_answer(case, true)?;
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

struct Killed;

impl Workers for Killed {
    fn execute(&mut self, _: &Step, _: &Plan, _: &Snapshot, _: &mut Sheet) -> Result<Reply> {
        panic!("killed during verification")
    }
}

struct Late<'a> {
    is_killed: bool,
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
    fn ask_on(
        &mut self,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
        asked: &mut Questions,
    ) -> Result<()> {
        let moved = self.moved()?;
        assert_eq!(moved["pending"]["base"], self.host.main);
        for _ in 0..if self.is_killed { SETTLE_STEPS_MAX } else { 0 } {
            let host = &mut self.host;
            self.repo.accept_with(1, || Ok(host), Some(&mut Killed))?;
        }
        self.team.ask_on(plan, snapshot, sheet, asked)?;
        assert!(!sheet.meter.calls.is_empty());
        Ok(())
    }
}

fn round(repo: &Repo, workers: &mut impl Workers) -> Result<Option<Outcome>> {
    crate::delivery::preflight(repo)?;
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    Ok(controller.round(workers)?.map(|run| run.outcome))
}

fn late_answer(case: Sample, is_killed: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut team = Late {
        is_killed,
        repo: &repo,
        case,
        team: Team {
            model: resume::AnyStage(case, "supported"),
            sandbox: Disposable::new(case)?,
        },
        host: MemHost::default(),
    };
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| round(&repo, &mut team)));
    assert_eq!(first.is_err(), is_killed);
    if let Ok(run) = first {
        assert_eq!(run?, Some(Outcome::Ready));
    }
    let base = &repo.inspect(1, false)?["run"]["base"]["head"];
    assert_eq!(*base, team.host.main, "a late answer moved a fix back");
    let mut lost = json!([]);
    if is_killed {
        let tries = "SELECT json_quote(cut_offs) FROM next";
        assert_eq!(repo.read::<u32>(tries, [])?, [0]);
        assert_eq!(repo.recover_workers()?, [1]);
        assert_eq!(repo.read::<u32>(tries, [])?, [1]);
        lost = json!([["hunt", "interrupted"], ["prove", "interrupted"]]);
        assert_eq!(
            resume::told(&repo.inspect(1, false)?["prior_attempts"]),
            lost
        );
    }
    reopened::settle(&repo, 1, case, &mut team.host)?;
    if is_killed {
        assert_eq!(round(&repo, &mut team.team)?, Some(Outcome::Landed));
    }
    let run = repo.inspect(1, false)?;
    let late = resume::told(&run["prior_attempts"]);
    let late = late.as_array().context("no attempts")?;
    let known = lost.as_array().context("no attempts")?;
    assert!(known.iter().all(|stage| late.contains(stage)), "{late:?}");
    let asked = late
        .iter()
        .filter(|stage| **stage == json!(["hunt", "no_finding"]));
    assert_eq!(asked.count(), 1, "{late:?}");
    assert!(repo.state()?.asks.is_empty());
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
