use super::*;
use charges::{Paid, Tally};
use early::{Checks, Fault};
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_engine::{BudgetStop, Origin, Questions, Sheet, Work};

pub(super) const TABLES: [&str; 4] = ["state", "run", "line", "next"];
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
    bugs: Value,
    saves: u64,
    charges: u64,
    tally: Tally,
    lost: Vec<Action>,
    stopped: Vec<u64>,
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
        assert!(whole.stopped.is_empty() && whole.lost.is_empty());
        assert!(whole.tally.lost.is_empty(), "a charge no run tells of");
        let [all] = &whole.tally.runs[..] else {
            bail!("not one run");
        };
        let asked = json!(all.late).to_string();
        assert!(
            asked.contains("That finding is recorded."),
            "never asked on"
        );
        assert_eq!(whole.tally.seconds.len(), usize::from(way == Way::Plain));
        assert!(whole.saves < SAVES_MAX && whole.charges < SAVES_MAX);
        assert!(whole.saves > 0 && whole.charges > 0);
        let (next, stops) = (AtomicU64::new(0), AtomicU64::new(0));
        let cut = || -> Result<()> {
            while let Some(death) = Death::nth(next.fetch_add(1, Ordering::Relaxed), &whole) {
                let is_stopped = live(way, death).and_then(|cut| check(&whole, &cut));
                let is_stopped = is_stopped.with_context(|| format!("{way:?} {death:?}"))?;
                stops.fetch_add(u64::from(is_stopped), Ordering::Relaxed);
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let cuts: Vec<_> = (0..THREADS).map(|_| scope.spawn(cut)).collect();
            let mut cuts = cuts.into_iter().map(|cut| cut.join());
            cuts.try_for_each(|cut| cut.expect("a cut ended the scenario"))
        })?;
        let requests = all.questions().chain(&whole.tally.seconds).count();
        assert_eq!(stops.into_inner(), requests as u64, "one stop each");
    }
    Ok(())
}

fn check(whole: &Life, cut: &Life) -> Result<bool> {
    let [all] = &whole.tally.runs[..] else {
        bail!("not one run");
    };
    ensure!(cut.end == whole.end, "another end: {}", cut.end);
    ensure!(cut.lost.len() <= 1, "one death cost {:?}", cut.lost);
    let seconds = [&cut.tally.seconds, &whole.tally.seconds].map(Vec::len);
    ensure!(seconds[0] == seconds[1], "second kinds: {seconds:?}");
    let known: Vec<_> = all.questions().chain(&whole.tally.seconds).collect();
    let (asked, unpriced): (Vec<_>, Vec<_>) =
        cut.tally.lost.iter().partition(|text| !text.is_null());
    ensure!(asked.iter().all(|text| known.contains(text)), "asked anew");
    ensure!(unpriced.len() == cut.stopped.len(), "lost {unpriced:?}");
    let (runs, tries) = match (&cut.stopped[..], &cut.lost[..]) {
        ([], _) => (vec![all.clone()], 1),
        ([1], [at]) if cut.tally.runs[0].stages.len() < all.stages.len() => all.stopped(*at)?,
        ([1], [at]) => all.stopped_late(*at, &whole.end["patch"])?,
        other => bail!("stopped at {other:?}"),
    };
    ensure!(cut.tally.runs == runs, "{:?}, not {runs:?}", cut.tally.runs);
    ensure!(cut.bugs == json!([[tries, "landed"]]), "{}", cut.bugs);
    Ok(!cut.stopped.is_empty())
}

fn live(way: Way, death: Death) -> Result<Life> {
    let dir = tempdir()?;
    let mut scene = Scene::new(dir.path(), way, death)?;
    for _ in 0..3 * SETTLE_STEPS_MAX {
        let step = scene.step();
        let left = fuse::left(&scene.repo.store())?;
        if step.is_err() && left == 0 {
            scene.restart()?;
            continue;
        }
        let paid = &scene.team.team.model;
        match step {
            Err(error) if error.downcast_ref() == Some(&BudgetStop::UNPRICED) => {
                assert_eq!(paid.stopped()?.len(), 1, "stopped for no reason");
            }
            step => step?,
        }
        if scene.is_over()? {
            return Ok(Life {
                saves: SAVES_MAX - left,
                charges: SAVES_MAX - fuse::left(&paid.books())?,
                tally: paid.tally(&scene.repo)?,
                stopped: paid.stopped()?,
                end: scene.end()?,
                bugs: scene.bugs()?,
                lost: scene.lost()?,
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
    host: MemHost,
    team: Mortal,
    is_moved: bool,
}

impl Scene {
    fn new(root: &Path, way: Way, death: Death) -> Result<Self> {
        let case = sample(Runtime::Python);
        let repo = init(root, case)?;
        if way != Way::Handed {
            crate::delivery::preflight(&repo)?;
        }
        fs::create_dir_all(&repo.state_dir)?;
        if way == Way::Plain {
            let mut state = repo.state()?;
            state.changes = vec![case.path.to_owned()];
            state.changes_break.clone_from(&state.changes);
            repo.save(&state)?;
        }
        fuse::light(&repo.store(), &TABLES, Cut::AtSave)?;
        let model = Paid::new(case, &repo, death.is_frail)?;
        fuse::refuel(&repo.store(), death.saves)?;
        fuse::refuel(&model.books(), death.charges)?;
        let frail = || death.is_frail.then(|| Repo::open(root)).transpose();
        Ok(Self {
            case,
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
        let sql = "SELECT json_array(run, record -> '$.started_ms') FROM (
            SELECT run, record FROM stage UNION ALL SELECT run, record FROM attempt)";
        let told: Vec<(u64, u64)> = self.repo.read(sql, [])?;
        let work = &self.team.work;
        assert!(work.iter().all(|step| told.contains(step)), "work untold");
        let is_new = |(nr, step)| !work[..nr].contains(step);
        assert!(work.iter().enumerate().all(is_new), "one attempt twice");
        let sql = "SELECT record -> '$.action' FROM attempt
            WHERE record ->> '$.result' = 'interrupted'";
        self.repo.read(sql, [])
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
            options: options(),
            emit: &mut |_| {},
        };
        controller.round(&mut self.team).map(|_| ())
    }

    fn landed(&self) -> Result<Option<u64>> {
        let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.outcome' = 'landed'";
        let landed = self.repo.read::<u64>(sql, [])?;
        assert!(landed.len() <= 1, "one bug landed twice: {landed:?}");
        Ok(landed.first().copied())
    }

    fn is_over(&self) -> Result<bool> {
        let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.also.lens' = 'break'
            OR record ->> '$.lens' = 'break' AND record ->> '$.outcome' = 'no_finding'";
        let is_looked = !self.team.is_plain || !self.repo.read::<u64>(sql, [])?.is_empty();
        let is_settled = self.landed()?.is_some() && self.repo.state()?.asks.is_empty();
        Ok(is_settled && is_looked)
    }

    fn end(&self) -> Result<Value> {
        let state = self.repo.state()?;
        let open = self.repo.working()?.len() + state.waiting.len() + state.open_fixes().count();
        ensure!(open == 0, "left work behind: {}", json!(state));
        ensure!(self.host.branch.is_none(), "left a branch behind");
        let id = self.landed()?.context("nothing landed")?;
        let run = self.repo.inspect(id, false)?;
        let receipt = &run["delivery"];
        let (base, fix) = (
            &run["run"]["base"]["head"],
            &run["run"]["proposal"]["commit"],
        );
        let ends = [base, fix].map(|commit| commit.as_str().unwrap_or_default());
        let patch = self.repo.git(&["diff", ends[0], ends[1]])?;
        let next = "SELECT json_quote(run) FROM next WHERE run = ?1";
        assert!(self.repo.read::<u64>(next, [id])?.is_empty());
        let left = "SELECT record FROM line WHERE state <> 'done'";
        let left = self.repo.read::<Value>(left, [])?;
        ensure!(left.is_empty(), "left rows behind: {left:?}");
        Ok(json!({
            "receipt":[receipt["outcome"], receipt["gate"], receipt["own"]],
            "merges":self.host.merges,
            "patch":format!("{patch}\n"),
            "commits":self.repo.git(&["rev-list", "--count", "HEAD"])?,
        }))
    }

    fn bugs(&self) -> Result<Value> {
        let sql = "SELECT json_array(tries, outcome) FROM line WHERE kind = 'bug'";
        self.repo.read::<Value>(sql, []).map(Value::Array)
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
    work: Vec<(u64, u64)>,
}

impl Mortal {
    fn begin(&mut self, sheet: &Sheet) -> Result<()> {
        self.frail.as_ref().map_or(Ok(()), lives)?;
        let origin: &Origin = sheet.origin.as_ref().context("work of no attempt")?;
        self.work.push((origin.run, origin.attempt));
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
        self.begin(sheet)?;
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
        match self.begin(now.2) {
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
        self.begin(sheet)?;
        self.team.ask_on(plan, snapshot, sheet, asked)
    }
}
