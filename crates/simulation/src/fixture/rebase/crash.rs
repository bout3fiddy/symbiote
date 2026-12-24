use super::*;
use charges::{Paid, Tally};
use early::{Checks, Fault};
use resume::told;
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_engine::{Questions, Sheet, Work, acceptance::Policy};

pub(super) const TABLES: [&str; 4] = ["state", "run", "bug", "next"];
const THREADS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Way {
    Moved,
    Plain,
    Handed,
}

#[derive(Clone, Copy, Debug)]
struct Death {
    saves: u64,
    charges: u64,
    is_frail: bool,
}

struct Life {
    end: Value,
    saves: u64,
    charges: u64,
    tally: Tally,
    work: Vec<Action>,
    lost: Vec<Action>,
}

impl Death {
    const NEVER: Self = Self {
        saves: SAVES_MAX,
        charges: SAVES_MAX,
        is_frail: false,
    };

    fn nth(nr: u64, whole: &Life) -> Option<Self> {
        let (after, is_frail) = (nr / 2, nr % 2 == 1);
        let death = Self {
            is_frail,
            ..Self::NEVER
        };
        let Some(charges) = after.checked_sub(whole.saves) else {
            return Some(Self {
                saves: after,
                ..death
            });
        };
        (charges < whole.charges).then_some(Self { charges, ..death })
    }
}

pub(super) fn replay() -> Result<()> {
    for way in [Way::Moved, Way::Plain, Way::Handed] {
        let whole = live(way, Death::NEVER)?;
        assert_eq!(whole.end["merges"], u32::from(way != Way::Handed));
        assert_eq!(whole.tally.lost, 0, "a charge no run tells of");
        assert!(whole.tally.asked > 0, "never asked on");
        assert!(whole.saves < SAVES_MAX && whole.charges < SAVES_MAX);
        assert!(whole.saves > 0 && whole.charges > 0);
        let next = AtomicU64::new(0);
        let cut = || -> Result<()> {
            while let Some(death) = Death::nth(next.fetch_add(1, Ordering::Relaxed), &whole) {
                check(way, &whole, death).with_context(|| format!("{way:?} {death:?}"))?;
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let cuts: Vec<_> = (0..THREADS).map(|_| scope.spawn(cut)).collect();
            let mut cuts = cuts.into_iter().map(|cut| cut.join());
            cuts.try_for_each(|cut| cut.expect("a cut ended the scenario"))
        })?;
    }
    Ok(())
}

fn check(way: Way, whole: &Life, death: Death) -> Result<()> {
    let cut = live(way, death)?;
    assert_eq!(cut.end, whole.end, "{way:?} {death:?}");
    assert!(cut.lost.len() <= 1, "one death cost two attempts");
    let mut again = cut.work.clone();
    for action in &whole.work {
        let place = again.iter().position(|other| other == action);
        again.remove(place.context("skipped a step")?);
    }
    let is_between = death.is_frail && death.saves < SAVES_MAX;
    ensure!(
        again.is_empty() || !is_between && again == cut.lost,
        "{again:?}"
    );
    Ok(())
}

fn live(way: Way, death: Death) -> Result<Life> {
    let dir = tempdir()?;
    let mut scene = Scene::new(dir.path(), way, death)?;
    for _ in 0..2 * SETTLE_STEPS_MAX {
        let step = scene.step();
        let left = fuse::left(&scene.repo.store())?;
        if step.is_err() && left == 0 {
            scene.restart()?;
            continue;
        }
        step?;
        if scene.is_over()? {
            let paid = &scene.team.team.model;
            return Ok(Life {
                saves: SAVES_MAX - left,
                charges: SAVES_MAX - fuse::left(&paid.books())?,
                tally: paid.tally(&scene.repo)?,
                end: scene.end()?,
                lost: scene.lost()?,
                work: scene.team.work,
            });
        }
    }
    bail!("never settled")
}

pub(super) fn lives(repo: &Repo) -> Result<()> {
    ensure!(fuse::left(&repo.store())? > 0, "killed");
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
    fn new(root: &Path, way: Way, death: Death) -> Result<Self> {
        let case = sample(Runtime::Python);
        let repo = init(root, case)?;
        let is_merged = way != Way::Handed;
        let policy = is_merged.then(|| crate::delivery::preflight(&repo));
        let policy = policy.transpose()?;
        fs::create_dir_all(&repo.state_dir)?;
        fuse::light(&repo.store(), &TABLES, Cut::AtSave)?;
        let model = Paid::new(case, &repo, death.is_frail)?;
        fuse::refuel(&repo.store(), death.saves)?;
        fuse::refuel(&model.books(), death.charges)?;
        let frail = || death.is_frail.then(|| Repo::open(root)).transpose();
        Ok(Self {
            case,
            policy,
            host: MemHost {
                main: repo.base()?.head,
                frail: frail()?,
                ..Default::default()
            },
            team: Mortal {
                team: team(case, model),
                is_plain: way == Way::Plain,
                frail: frail()?,
                work: vec![],
            },
            is_moved: way != Way::Moved,
            repo,
        })
    }

    fn restart(&mut self) -> Result<()> {
        fuse::refuel(&self.repo.store(), SAVES_MAX)?;
        self.repo = Repo::open(&self.repo.root)?;
        let paid = &mut self.team.team.model;
        fuse::refuel(&paid.books(), SAVES_MAX)?;
        paid.recover(&self.repo)?;
        self.team.team.sandbox = Checks::new(self.case, Fault::None);
        self.repo.recover_workers()?;
        self.team.team.model.enter(&self.repo)
    }

    fn lost(&self) -> Result<Vec<Action>> {
        let run = self.repo.inspect(1, false)?;
        let tries = run["prior_attempts"].as_array().into_iter().flatten();
        let cut = tries.filter(|stage| stage["result"] == "interrupted");
        cut.map(|stage| Ok(serde_json::from_value(stage["action"].clone())?))
            .collect()
    }

    fn step(&mut self) -> Result<()> {
        self.work()?;
        self.team.team.model.enter(&self.repo)
    }

    fn work(&mut self) -> Result<()> {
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
        let is_landed = outcome.flatten() == Some(Outcome::Landed);
        Ok(is_landed && self.repo.state()?.asks.is_empty())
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
        let is_kept = |stage: &&Value| stage["result"] != "interrupted";
        let late = run["prior_attempts"].as_array().into_iter().flatten();
        let mut late: Vec<_> = late.filter(is_kept).cloned().collect();
        late.sort_by_key(|stage| stage["action"].to_string());
        let next = "SELECT json_quote(run) FROM next";
        assert!(self.repo.read::<u64>(next, [])?.is_empty());
        Ok(json!({
            "runs":state.sequence,
            "stages":told(&run["stages"]),
            "late":told(&json!(late)),
            "receipt":[receipt["outcome"], receipt["gate"], receipt["own"]],
            "bugs":bugs,
            "kept":self.team.team.model.tally(&self.repo)?.kept,
            "merges":self.host.merges,
            "commits":self.repo.git(&["rev-list", "--count", "HEAD"])?,
        }))
    }
}

fn team(case: Sample, model: Paid) -> Team<Paid, Checks> {
    let sandbox = Checks::new(case, Fault::None);
    Team { model, sandbox }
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
            sheet.verified = None;
            let reviewed = sheet.reviewed.take();
            sheet.discard(Sheet {
                reviewed,
                ..Sheet::default()
            });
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
    fn ask_on(
        &mut self,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
        asked: &mut Questions,
    ) -> Result<()> {
        self.begin(&Step::Hunt)?;
        self.team.ask_on(plan, snapshot, sheet, asked)
    }
}
