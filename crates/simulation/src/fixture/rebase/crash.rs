use super::*;
use early::{Checks, Fault};
use resume::{AnyStage, told};
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_engine::{Questions, Sheet, Work, acceptance::Policy};

const SAVES_MAX: u64 = 1_000;
const THREADS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Way {
    Moved,
    Plain,
    Handed,
}

struct Life {
    end: Value,
    saves: u64,
    work: u32,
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
    let most = match way {
        Way::Moved => 3,
        _ => u32::from(!is_frail),
    };
    let again = cut.work - whole.work;
    assert!(again <= most, "{way:?} {saves} {is_frail}: {again} again");
    Ok(())
}

fn live(way: Way, saves: u64, is_frail: bool) -> Result<Life> {
    let dir = tempdir()?;
    let mut scene = Scene::new(dir.path(), way, saves, is_frail)?;
    for _ in 0..2 * SETTLE_STEPS_MAX {
        let step = scene.step();
        let left = left(&scene.repo)?;
        if step.is_err() && left == 0 {
            scene
                .repo
                .write("UPDATE fuse SET saves = ?1", [SAVES_MAX])?;
            scene.repo.recover_workers()?;
            continue;
        }
        step?;
        if scene.is_over()? {
            return Ok(Life {
                end: scene.end()?,
                saves: SAVES_MAX - left,
                work: scene.team.work,
            });
        }
    }
    bail!("never settled")
}

fn light(repo: &Repo, saves: u64) -> Result<()> {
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
                team: Team {
                    model: AnyStage(case, "supported"),
                    sandbox: Checks::new(case, Fault::None),
                },
                is_plain: way == Way::Plain,
                frail: frail()?,
                work: 0,
            },
            is_moved: way != Way::Moved,
            repo,
        })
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
        let next = "SELECT json_quote(run) FROM next";
        assert!(self.repo.read::<u64>(next, [])?.is_empty());
        Ok(json!({
            "runs":state.sequence,
            "stages":told(&run["stages"]),
            "receipt":[receipt["outcome"], receipt["gate"], receipt["own"]],
            "bugs":bugs,
            "merges":self.host.merges,
            "commits":self.repo.git(&["rev-list", "--count", "HEAD"])?,
        }))
    }
}

struct Mortal {
    team: Team<AnyStage, Checks>,
    is_plain: bool,
    frail: Option<Repo>,
    work: u32,
}

impl Mortal {
    fn begin(&mut self) -> Result<()> {
        self.frail.as_ref().map_or(Ok(()), lives)?;
        self.work += 1;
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
        self.begin()?;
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
        match self.begin() {
            Ok(()) => self.team.execute_both(plan, now, next),
            Err(killed) => (Err(killed), None),
        }
    }
    fn ask_on(&mut self, plan: &Plan, snapshot: &Snapshot, sheet: &mut Sheet, asked: Questions) {
        self.team.ask_on(plan, snapshot, sheet, asked);
    }
}
