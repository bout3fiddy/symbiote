use super::*;
use std::time::Duration;
use symbiote_engine::{Sheet, line::Progress};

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
                    let fix = self.repo.approvals()?[0].id;
                    let (mut host, why) = (MemHost::default(), "It is too wide.");
                    self.repo.refuse(fix, (why, false), || Ok(&mut host))?;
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
    overtaken(case).context("a re-check whose claim was lost")?;
    for is_merged in [false, true] {
        late_step(case, is_merged).context("a delivery step whose claim was lost")?;
    }
    for is_merged in [false, true] {
        renewed(case, is_merged).context("a policy that changes under a fix")?;
    }
    turned_down(case).context("a fix that a person refuses")?;
    new_policy(case)
}

fn renewed(case: Sample, is_merged: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host) = pushed(dir.path(), case, None)?;
    (host.branch_running, host.main_running) = (!is_merged, true);
    repo.accept(id, || Ok(&mut host))?;
    assert_eq!((host.merges, verifier_calls(&repo)?), (is_merged.into(), 1));
    let file = repo.state_dir.join("github.json");
    let text = fixture_text(&file)?;
    fs::write(&file, text.replace("tests", "all tests"))?;
    let known = repo.accept(id, || Ok(&mut host))?["pending"]["policy"].clone();
    let is_new = known["checks"] == json!(["all tests"]);
    assert_eq!(is_new, !is_merged, "judged by another policy");
    assert_eq!(verifier_calls(&repo)?, 1 + usize::from(is_new));
    (host.branch_running, host.main_running) = (false, false);
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, id, &mut host, &mut idle)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "held by its old policy");
    Ok(())
}

fn overtake(
    repo: &Repo,
    saves: u64,
    id: u64,
    host: &mut MemHost,
    probe: &mut RebaseProbe,
) -> Result<Value> {
    let store = repo.store();
    assert!(repo.recover_workers()?.is_empty());
    fuse::light(&store, &crash::TABLES, Cut::AtSave)?;
    fuse::refuel(&store, saves)?;
    let next = deliver(repo, id, host, probe);
    assert!(next.is_err(), "outlived its last save");
    fuse::refuel(&store, SAVES_MAX)?;
    assert_eq!(repo.approvals()?[0].state, Progress::Taken);
    known(repo, id)
}

fn known(repo: &Repo, id: u64) -> Result<Value> {
    let fixes = repo.approvals()?;
    assert_eq!(fixes.len(), 1);
    Ok(json!([fixes, repo.inspect(id, true)?, repo.state()?]))
}

struct Overtaken<'a> {
    repo: &'a Repo,
    id: u64,
    host: MemHost,
    probes: [RebaseProbe; 2],
    seen: Option<Value>,
}

impl Workers for Overtaken<'_> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let [own, next] = &mut self.probes;
        let reply = own.execute(step, plan, snapshot, sheet)?;
        assert!(self.seen.is_none(), "went on without its claim");
        self.seen = Some(overtake(self.repo, 2, self.id, &mut self.host, next)?);
        assert_eq!(next.dispatches, 1);
        Ok(reply)
    }
}

fn pushed(root: &Path, case: Sample, mode: Option<Change>) -> Result<(Repo, u64, MemHost)> {
    let repo = init(root, case)?;
    let id = proposal(&repo, case, mode.unwrap_or(Change::Disjoint))?
        .ticket
        .id;
    if let Some(mode) = mode {
        advance(&repo, case, mode)?;
    }
    let mut host = MemHost {
        main: repo.base()?.head,
        branch_running: true,
        ..Default::default()
    };
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        deliver(&repo, id, &mut host, &mut idle)?;
    }
    assert_eq!((idle.dispatches, host.published.len()), (0, 1));
    Ok((repo, id, host))
}

fn turned_down(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host) = pushed(dir.path(), case, None)?;
    let fix = repo.approvals()?.remove(0);
    let why = "It is too wide.";
    assert!(refuse(&repo, fix.id, why, false).is_err(), "left it open");
    assert_eq!(repo.approvals()?, std::slice::from_ref(&fix));
    let ended = repo.refuse(fix.id, (why, false), || {
        let looked = "UPDATE line SET takes = takes + 1 WHERE kind = 'approval'";
        assert_eq!(repo.write(looked, [])?, 1);
        Ok(&mut host)
    })?;
    assert_eq!(ended.outcome, Some(Outcome::Rejected));
    assert_eq!((host.branch, host.merges, host.deletes), (None, 0, 1));
    reopened::check_reopened(&repo, id)
}

fn overtaken(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host) = pushed(dir.path(), case, Some(Change::Disjoint))?;
    let mut seen = Value::Null;
    let begun = repo.accept_with(id, ANY_TIME, || {
        assert!(repo.recover_workers()?.is_empty());
        seen = known(&repo, id)?;
        Ok(Some(&mut host))
    });
    assert!(begun.is_err(), "began without a claim");
    assert_eq!(known(&repo, id)?, seen, "began without a claim");
    let mut late = Overtaken {
        repo: &repo,
        id,
        host: MemHost {
            main: host.main.clone(),
            branch: host.branch.clone(),
            branch_running: true,
            ..Default::default()
        },
        probes: [
            RebaseProbe::new(case, Verdict::Approve)?,
            RebaseProbe::new(case, Verdict::Approve)?,
        ],
        seen: None,
    };
    let answer = deliver(&repo, id, &mut host, &mut late);
    assert!(answer.is_err(), "a late answer counted");
    let seen = late.seen.context("never overtaken")?;
    assert_eq!(
        known(&repo, id)?,
        seen,
        "a late answer left something behind"
    );
    host.branch_running = false;
    assert!(repo.recover_workers()?.is_empty());
    let settled = follow(&repo, id, &mut host, &mut late.probes[0])?;
    assert_eq!((settled.0.as_str(), host.merges), ("landed", 1));
    Ok(())
}

fn late_step(case: Sample, is_merged: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host) = pushed(dir.path(), case, None)?;
    host.branch_running = false;
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    let failed = "UPDATE line SET body = json_set(body, '$.tries', 1,
        '$.failed', json_array('slow')) WHERE kind = 'approval'";
    assert_eq!(repo.write(failed, [])?, 1);
    if is_merged {
        repo.accept(id, || Ok(&mut host))?;
        assert_eq!(repo.flaky()?, ["slow"]);
    }
    let merges = u32::from(is_merged);
    let mut seen = Value::Null;
    let answer = repo.accept_with(id, ANY_TIME, || {
        seen = overtake(&repo, 1, id, &mut host, &mut idle)?;
        Ok(Some(&mut host))
    });
    assert!(answer.is_err(), "a late step counted");
    assert_eq!(known(&repo, id)?, seen, "a late step left something behind");
    assert_eq!(
        (host.merges, host.published.len()),
        (merges, 1),
        "a late write"
    );
    assert_eq!(repo.flaky()?.len(), usize::from(is_merged));
    assert!(repo.good_merges()?.is_empty(), "learnt from a lost claim");
    assert!(repo.recover_workers()?.is_empty());
    let settled = follow(&repo, id, &mut host, &mut idle)?;
    assert_eq!((settled.0.as_str(), host.merges), ("landed", 1));
    assert_eq!(repo.flaky()?, ["slow"]);
    assert_eq!(repo.good_merges()?, [host.main]);
    Ok(())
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
    let fix = json!(repo.deliveries()?);
    assert_eq!(
        fix[0]["body"]["policy"], policy,
        "opened a fix under an old policy"
    );
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    reopened::settle(&repo, run.ticket.id, case, &mut host).map(drop)
}

fn check(case: Sample, event: Meanwhile) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host) = pushed(dir.path(), case, Some(Change::Disjoint))?;
    let mut team = Open {
        repo: &repo,
        inner: RebaseProbe::new(case, Verdict::Approve)?,
        event,
    };
    let held = repo.lock()?;
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(HOLD);
            drop(held);
        });
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            deliver(&repo, id, &mut host, &mut team)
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
    assert_eq!(repo.deliveries()?.is_empty(), event == Meanwhile::Withdraw);
    if event == Meanwhile::Withdraw {
        let told = resume::told(&repo.inspect(id, false)?["prior_attempts"]);
        assert!(
            !told.to_string().contains("pending"),
            "forgot what it paid for"
        );
    }
    if event == Meanwhile::Crash {
        host.branch_running = false;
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
