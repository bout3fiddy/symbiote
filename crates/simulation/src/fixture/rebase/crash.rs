use super::*;
use early::{Checks, Fault};
use resume::{AnyStage, told};
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_engine::{Questions, Sheet, Work, acceptance::Policy};

pub(super) const SAVES_MAX: u64 = 1_000;
const THREADS: usize = 8;
const CALLS_MAX: u64 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Way {
    Moved,
    Plain,
    Handed,
}

struct Life {
    end: Value,
    saves: u64,
    work: Vec<Action>,
    paid: u64,
    lost: Vec<Action>,
}

pub(super) fn replay() -> Result<()> {
    for way in [Way::Moved, Way::Plain, Way::Handed] {
        let whole = live(way, SAVES_MAX, false)?;
        assert_eq!(whole.end["merges"], u32::from(way != Way::Handed));
        assert!(whole.saves < SAVES_MAX);
        let next = AtomicU64::new(0);
        let cut = || -> Result<()> {
            loop {
                let nr = next.fetch_add(1, Ordering::Relaxed);
                let (saves, is_frail) = (nr / 2, nr % 2 == 1);
                if saves >= whole.saves {
                    return Ok(());
                }
                check(way, &whole, saves, is_frail)
                    .with_context(|| format!("{way:?} dies after {saves} saves, {is_frail}"))?;
            }
        };
        std::thread::scope(|scope| {
            let cuts: Vec<_> = (0..THREADS).map(|_| scope.spawn(cut)).collect();
            let mut cuts = cuts.into_iter().map(|cut| cut.join());
            cuts.try_for_each(|cut| cut.expect("a cut ended the scenario"))
        })?;
    }
    Ok(())
}

fn check(way: Way, whole: &Life, saves: u64, is_frail: bool) -> Result<()> {
    let cut = live(way, saves, is_frail)?;
    assert_eq!(cut.end, whole.end, "{way:?} {saves} {is_frail}");
    assert!(cut.lost.len() <= 1, "one death cost two attempts");
    let mut again = cut.work.clone();
    for action in &whole.work {
        let place = again.iter().position(|other| other == action);
        again.remove(place.context("skipped a step")?);
    }
    let is_paid_again = cut.paid > whole.paid;
    ensure!(
        again.is_empty() || !is_frail && again == cut.lost,
        "{again:?}"
    );
    ensure!(!is_paid_again || again.len() == 1, "paid without a reason");
    ensure!(cut.paid <= whole.paid + CALLS_MAX, "paid for two steps");
    Ok(())
}

fn live(way: Way, saves: u64, is_frail: bool) -> Result<Life> {
    let dir = tempdir()?;
    let mut scene = Scene::new(dir.path(), way, saves, is_frail)?;
    for _ in 0..2 * SETTLE_STEPS_MAX {
        let step = scene.step();
        let left = left(&scene.repo)?;
        if step.is_err() && left == 0 {
            refuel(&scene.repo, SAVES_MAX)?;
            scene.restart()?;
            continue;
        }
        step?;
        if scene.is_over()? {
            return Ok(Life {
                end: scene.end()?,
                saves: SAVES_MAX - left,
                lost: scene.lost()?,
                paid: scene.team.team.model.paid,
                work: scene.team.work,
            });
        }
    }
    bail!("never settled")
}

pub(super) fn refuel(repo: &Repo, saves: u64) -> Result<()> {
    assert!(saves <= SAVES_MAX);
    repo.write("UPDATE fuse SET saves = ?1", [saves])?;
    Ok(())
}

pub(super) fn light(repo: &Repo, saves: u64) -> Result<()> {
    assert!(saves <= SAVES_MAX);
    fs::create_dir_all(&repo.state_dir)?;
    repo.write("CREATE TABLE fuse (saves INTEGER NOT NULL)", [])?;
    repo.write("INSERT INTO fuse VALUES (?1)", [saves])?;
    for (table, write) in [
        ("state", "INSERT"),
        ("run", "INSERT"),
        ("run", "UPDATE"),
        ("bug", "INSERT"),
        ("bug", "UPDATE"),
        ("next", "INSERT"),
        ("next", "UPDATE"),
    ] {
        let sql = format!(
            "CREATE TRIGGER {table}_{write} BEFORE {write} ON {table}
            WHEN total_changes() = 0 BEGIN
              SELECT raise(ABORT, 'killed') FROM fuse WHERE saves = 0;
              UPDATE fuse SET saves = saves - 1;
            END"
        );
        repo.write(&sql, [])?;
    }
    Ok(())
}

fn left(repo: &Repo) -> Result<u64> {
    let left = repo.read("SELECT json_quote(saves) FROM fuse", [])?.pop();
    left.context("missing fuse")
}

pub(super) fn lives(repo: &Repo) -> Result<()> {
    ensure!(left(repo)? > 0, "killed");
    Ok(())
}

struct Scene {
    repo: Repo,
    case: Sample,
    policy: Option<Policy>,
    host: MemHost,
    team: Mortal,
    is_moved: bool,
}

impl Scene {
    fn new(root: &Path, way: Way, saves: u64, is_frail: bool) -> Result<Self> {
        let case = sample(Runtime::Python);
        let repo = init(root, case)?;
        let is_merged = way != Way::Handed;
        let policy = is_merged.then(|| crate::delivery::preflight(&repo));
        let policy = policy.transpose()?;
        light(&repo, saves)?;
        let frail = || is_frail.then(|| Repo::open(root)).transpose();
        Ok(Self {
            case,
            policy,
            host: MemHost {
                main: repo.base()?.head,
                frail: frail()?,
                ..Default::default()
            },
            team: Mortal {
                team: team(case, 0),
                is_plain: way == Way::Plain,
                frail: frail()?,
                work: vec![],
            },
            is_moved: way != Way::Moved,
            repo,
        })
    }

    fn restart(&mut self) -> Result<()> {
        self.repo = Repo::open(&self.repo.root)?;
        self.team.team = team(self.case, self.team.team.model.paid);
        self.repo.recover_workers().map(|_| ())
    }

    fn lost(&self) -> Result<Vec<Action>> {
        let run = self.repo.inspect(1, false)?;
        let tries = run["prior_attempts"].as_array().into_iter().flatten();
        let cut = tries.filter(|stage| stage["result"] == "interrupted");
        cut.map(|stage| Ok(serde_json::from_value(stage["action"].clone())?))
            .collect()
    }

    fn step(&mut self) -> Result<()> {
        let state = self.repo.state()?;
        if state.delivery.is_some() && !self.is_moved {
            let source = format!("unrelated = 1\n{}", self.case.source);
            fs::write(self.repo.root.join(self.case.path), source)?;
            let commit = ["-c", "commit.gpgSign=false", "commit", "-qam", "moved"];
            self.repo.git(&commit)?;
            self.host.main = self.repo.base()?.head;
            self.is_moved = true;
        }
        if let Some(fix) = state.landing.first().or(state.delivery.as_ref()) {
            let (host, team) = (&mut self.host, &mut self.team);
            let step = self.repo.accept_with(fix.id, || Ok(host), Some(team));
            return step.map(|_| ());
        }
        if !state.waiting.is_empty() {
            return self.repo.land_latest().map(|_| ());
        }
        let mut controller = Controller {
            repo: &self.repo,
            options: Options {
                delivery: self.policy.clone(),
                ..options()
            },
            emit: &mut |_| {},
        };
        controller.round(&mut self.team).map(|_| ())
    }

    fn is_over(&self) -> Result<bool> {
        let sql = "SELECT record -> '$.outcome' FROM run WHERE id = 1";
        let outcome = self.repo.read::<Option<Outcome>>(sql, [])?.pop();
        Ok(outcome.flatten() == Some(Outcome::Landed))
    }

    fn end(&self) -> Result<Value> {
        let state = self.repo.state()?;
        assert!(state.jobs.is_empty() && state.queue.is_empty());
        assert!(state.waiting.is_empty() && state.delivery.is_none());
        assert!(state.landing.is_empty());
        assert!(self.host.branch.is_none(), "left a branch behind");
        let run = self.repo.inspect(1, false)?;
        let receipt = &run["delivery"];
        let sql = "SELECT json_array(tries, is_held, closed) FROM bugs";
        let bugs = self.repo.read::<Value>(sql, [])?;
        let tries = ["stages", "prior_attempts"].map(|list| run[list].as_array());
        let tries = tries.into_iter().flatten().flatten();
        let is_vote =
            |stage: &Value, call: &&Value| stage["action"] != "judge" || call["reason"].is_string();
        let calls = |stage: &Value| {
            let calls = stage["meter"]["calls"].as_array().into_iter().flatten();
            calls.filter(|call| is_vote(stage, call)).count()
        };
        let next = "SELECT json_quote(run) FROM next";
        assert!(self.repo.read::<u64>(next, [])?.is_empty());
        Ok(json!({
            "runs":state.sequence,
            "stages":told(&run["stages"]),
            "receipt":[receipt["outcome"], receipt["gate"], receipt["own"]],
            "bugs":bugs,
            "calls":tries.map(calls).sum::<usize>(),
            "merges":self.host.merges,
            "commits":self.repo.git(&["rev-list", "--count", "HEAD"])?,
        }))
    }
}

struct Paid {
    model: AnyStage,
    paid: u64,
}

impl Model for Paid {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        self.paid += 1;
        self.model.complete(request)
    }
}

fn team(case: Sample, paid: u64) -> Team<Paid, Checks> {
    let model = AnyStage(case, "supported");
    Team {
        model: Paid { model, paid },
        sandbox: Checks::new(case, Fault::None),
    }
}

struct Mortal {
    team: Team<Paid, Checks>,
    is_plain: bool,
    frail: Option<Repo>,
    work: Vec<Action>,
}

impl Mortal {
    fn begin(&mut self, step: &Step) -> Result<()> {
        self.frail.as_ref().map_or(Ok(()), lives)?;
        self.work.push(step.action().context("nothing to do")?);
        Ok(())
    }
}

impl Workers for Mortal {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        self.begin(step)?;
        let reply = self.team.execute(step, plan, snapshot, sheet);
        if self.is_plain {
            (sheet.verified, sheet.reviewed) = (None, None);
        }
        reply
    }
    fn execute_both(
        &mut self,
        plan: &Plan,
        now: Work<'_>,
        next: Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        if self.is_plain {
            return (self.execute(now.0, plan, now.1, now.2), None);
        }
        match self.begin(now.0) {
            Ok(()) => self.team.execute_both(plan, now, next),
            Err(killed) => (Err(killed), None),
        }
    }
    fn ask_on(&mut self, plan: &Plan, snapshot: &Snapshot, sheet: &mut Sheet, asked: Questions) {
        self.team.ask_on(plan, snapshot, sheet, asked);
    }
}
