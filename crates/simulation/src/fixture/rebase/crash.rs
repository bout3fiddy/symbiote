use super::*;
use charges::{Paid, Tally, Told};
use resume::AnyStage;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_core::request::HOLD_NANO_USD;
use symbiote_engine::{BudgetStop, Origin, Sheet};

pub(in crate::fixture) const TABLES: [&str; 3] = ["run", "line", "next"];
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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Answer {
    InTheAir,
    Unsaved,
}

type Seen = (Option<(Action, Answer)>, Vec<Value>);

struct Life {
    requests: usize,
    unsaved: usize,
    cut_at: Option<(Action, Answer)>,
    done: Vec<Value>,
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
        assert!(whole.saves < SAVES_MAX && whole.charges < SAVES_MAX);
        assert!(whole.saves > 0 && whole.charges > 0);
        let next = AtomicU64::new(0);
        let cut = || -> Result<(u64, Vec<Seen>)> {
            let (mut stops, mut seen) = (0, vec![]);
            while let Some(death) = Death::nth(next.fetch_add(1, Ordering::Relaxed), &whole) {
                let is_stopped = live(way, death).and_then(|cut| {
                    seen.push((cut.cut_at, cut.done.clone()));
                    check(&whole, &cut)
                });
                let is_stopped = is_stopped.with_context(|| format!("{way:?} {death:?}"))?;
                stops += u64::from(is_stopped);
            }
            Ok((stops, seen))
        };
        let (stops, seen): (Vec<_>, Vec<_>) = std::thread::scope(|scope| {
            let cuts: Vec<_> = (0..THREADS).map(|_| scope.spawn(cut)).collect();
            let cuts = cuts.into_iter().map(|cut| cut.join());
            let cuts = cuts.map(|cut| cut.expect("a cut ended the scenario"));
            cuts.collect::<Result<_>>()
        })?;
        let (seen, done): (Vec<_>, Vec<_>) = seen.into_iter().flatten().unzip();
        saved_alone(&all.stages, &done);
        let steps = [Action::Hunt, Action::Judge, Action::Repair, Action::Review];
        let cuts = steps.iter().flat_map(|step| {
            let answers = [Answer::InTheAir, Answer::Unsaved];
            answers.map(|answer| (*step, answer))
        });
        let seen: BTreeSet<_> = seen.into_iter().flatten().collect();
        assert!(seen.into_iter().eq(cuts), "a paid step was never cut");
        let requests = all.questions().count();
        let stops: u64 = stops.iter().sum();
        assert_eq!(stops, requests as u64, "one stop each");
    }
    Ok(())
}

fn saved_alone(steps: &[Value], done: &[Vec<Value>]) {
    let steps: Vec<_> = steps.iter().map(|step| step[0].clone()).collect();
    assert!(steps.ends_with(&[json!(Action::Review), json!(Action::Publish)]));
    for nr in 0..=steps.len() {
        let is_cut = done.iter().any(|done| *done == steps[..nr]);
        assert!(is_cut, "{:?} saved with another step", &steps[..nr]);
    }
}

fn check(whole: &Life, cut: &Life) -> Result<bool> {
    let [all] = &whole.tally.runs[..] else {
        bail!("not one run");
    };
    ensure!(cut.lost.len() <= 1, "one death cost {:?}", cut.lost);
    let known: Vec<_> = all.questions().collect();
    let (asked, unpriced): (Vec<_>, Vec<_>) =
        cut.tally.lost.iter().partition(|text| !text.is_null());
    ensure!(asked.iter().all(|text| known.contains(text)), "asked anew");
    ensure!(unpriced.len() == cut.stopped.len(), "lost {unpriced:?}");
    let mut end = whole.end.clone();
    let (runs, tries) = match (&cut.stopped[..], &cut.lost[..]) {
        ([], _) => (vec![all.clone()], 1),
        ([_], [at]) if cut.tally.runs[0].stages.len() < all.stages.len() => all.stopped(*at)?,
        ([_], [at]) => {
            let (runs, tries) = all.stopped_late(*at, &whole.end["patch"])?;
            if tries == 2 {
                let (tree, fix) = (&whole.end["published"][0][1], &whole.end["approved"][0]);
                let above = &fix[3];
                end["published"] = json!([[false, tree], [true, tree]]);
                end["approved"] = json!([[false, "done", "stale", above], fix]);
            }
            (runs, tries)
        }
        other => bail!("stopped at {other:?}"),
    };
    ensure!(cut.tally.runs == runs, "{:?}, not {runs:?}", cut.tally.runs);
    ensure!(cut.end == end, "ended as {}, not {end}", cut.end);
    ensure!(cut.bugs == json!([[tries, "landed"]]), "{}", cut.bugs);
    let asked = runs.iter().flat_map(Told::questions);
    let asked = asked.filter(|text| !text.is_null()).count();
    ensure!(!cut.stopped.is_empty() || asked == whole.requests);
    let paid = [cut.requests + cut.tally.reused, asked + cut.unsaved];
    ensure!(
        paid[0] == paid[1],
        "a saved answer was asked for again: {paid:?}"
    );
    Ok(!cut.stopped.is_empty())
}

fn live(way: Way, death: Death) -> Result<Life> {
    let dir = tempdir()?;
    let mut scene = Scene::new(dir.path(), way, death)?;
    let (mut cut_at, mut unsaved, mut done) = (None, 0, vec![]);
    for _ in 0..3 * SETTLE_STEPS_MAX {
        let step = scene.step();
        scene.saved_steps()?;
        let left = fuse::left(&scene.repo.store())?;
        let is_cut = step.is_err() && left == 0;
        if is_cut {
            (cut_at, unsaved) = scene.lost_answers()?;
            done = scene.done()?;
            scene.restart()?;
        }
        let [bills, told] = scene.bills()?;
        ensure!(bills == told, "paid {bills:?}, told of {told:?}");
        let paid = &scene.team.team.model;
        match step {
            Err(_) if is_cut => {}
            Err(error) if error.downcast_ref() == Some(&BudgetStop::UNPRICED) => {
                assert_eq!(paid.stopped()?.len(), 1, "stopped for no reason");
            }
            step => step?,
        }
        if scene.landed()?.is_some() {
            return Ok(Life {
                requests: bills.len(),
                unsaved,
                cut_at,
                done,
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
        learn(&repo)?;
        let one = "UPDATE line SET state = 'done', outcome = 'no_finding'
            WHERE id = (SELECT max(id) FROM line WHERE kind = 'files')";
        assert_eq!(repo.write(one, [])?, 1);
        fuse::light(&repo.store(), &TABLES, Cut::AtSave)?;
        fuse::guard(&repo.store(), "talk")?;
        let model = AnyStage(case, "supported");
        let model = Paid::new(model, &repo, death.is_frail)?;
        fuse::refuel(&repo.store(), death.saves)?;
        fuse::refuel(&model.books(), death.charges)?;
        Ok(Self {
            case,
            host: MemHost {
                main: repo.base()?.head,
                frail: death.is_frail.then(|| Repo::open(root)).transpose()?,
                ..Default::default()
            },
            team: Mortal {
                team: team(case, model),
                repo: Repo::open(root)?,
                is_frail: death.is_frail,
                work: vec![],
            },
            is_moved: way != Way::Moved,
            repo,
        })
    }

    fn bills(&self) -> Result<[Vec<(u64, u64)>; 2]> {
        let paid = "SELECT json_array(id, coalesce(nano_usd, ?1)) FROM request ORDER BY id";
        let told = "SELECT json_array(value -> '$.request', value -> '$.estimated_nano_usd')
            FROM (SELECT record FROM stage UNION ALL SELECT record FROM attempt) AS step,
                json_each(step.record, '$.meter.calls')
            WHERE value ->> '$.request' IS NOT NULL ORDER BY value ->> '$.request'";
        let paid = self.team.team.model.books().read(paid, [HOLD_NANO_USD])?;
        Ok([paid, self.repo.read(told, [])?])
    }

    fn saved_steps(&self) -> Result<()> {
        let steps = "SELECT record FROM next UNION ALL
            SELECT body FROM line WHERE kind IN ('proof', 'fix') AND state <> 'done'";
        for step in self.repo.read::<Value>(steps, [])? {
            let parts = step.as_object().context("no step")?.keys();
            ensure!(parts.eq(["attempts", "hunter", "step"]), "{step}");
            let is_holding = step.to_string().contains(r#""request":"#);
            ensure!(!is_holding, "an answer waits in a saved step: {step}");
            let is_early = step["step"]["review"].is_null();
            let passed = &step["attempts"]["passed"];
            ensure!(!is_early || passed.is_null(), "kept too long: {passed}");
        }
        let kept = "SELECT id FROM line
            WHERE state = 'done' AND body ->> '$.attempts.passed' IS NOT NULL";
        ensure!(self.repo.read::<u64>(kept, [])?.is_empty(), "kept for good");
        Ok(())
    }

    fn lost_answers(&self) -> Result<(Option<(Action, Answer)>, usize)> {
        let [paid, told] = self.bills()?;
        let unsaved = paid.len() - told.len();
        let open = "SELECT json_quote(count(*)) FROM request WHERE charge IS NULL";
        let open = self.team.team.model.books().read::<u64>(open, ())?;
        let answer = [Answer::Unsaved, Answer::InTheAir][usize::from(open != [0])];
        let working = self.repo.working()?;
        let cut_at = working.first().filter(|_| unsaved > 0);
        Ok((cut_at.map(|run| (run.action, answer)), unsaved))
    }

    fn done(&self) -> Result<Vec<Value>> {
        let sql = "SELECT record -> '$.action' FROM stage
            WHERE record ->> '$.duration_ms' IS NOT NULL
                AND run NOT IN (SELECT run FROM attempt)
            ORDER BY run, nr";
        self.repo.read(sql, [])
    }

    fn restart(&mut self) -> Result<()> {
        fuse::refuel(&self.repo.store(), SAVES_MAX)?;
        self.repo = Repo::open(&self.repo.root)?;
        let paid = &mut self.team.team.model;
        fuse::refuel(&paid.books(), SAVES_MAX)?;
        paid.recover(&self.repo)?;
        self.team.team.sandbox = Checks(self.case);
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
        if !self.is_moved && !fixes(&self.repo, false)?.is_empty() {
            let source = format!("unrelated = 1\n{}", self.case.source);
            fs::write(self.repo.root.join(self.case.path), source)?;
            let commit = ["-c", "commit.gpgSign=false", "commit", "-qam", "moved"];
            self.repo.git(&commit)?;
            self.host.main = self.repo.base()?.head;
            self.is_moved = true;
        }
        if let Some(fix) = self.repo.take_recheck(ANY_TIME, true, &|_| false) {
            return fix.run(&self.repo, &mut self.team)?;
        }
        if let Some(fix) = self.repo.due_delivery(ANY_TIME, &|_| false)? {
            let step = self
                .repo
                .accept_with(fix, ANY_TIME, || Ok(Some(&mut self.host)));
            return step.map(|_| ());
        }
        if !self.repo.approvals()?.is_empty() {
            return self.repo.land_latest().map(|_| ());
        }
        let rested = "UPDATE line SET after_ms = 0 WHERE kind = 'files' AND after_ms > 0";
        self.repo.write(rested, [])?;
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

    fn end(&self) -> Result<Value> {
        let open = self.repo.working()?.len() + self.repo.approvals()?.len();
        ensure!(open == 0, "left work behind");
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
        let trees = |commit: &str| {
            let [new, old] = ["", "^"].map(|up| format!("{commit}{up}^{{tree}}"));
            self.repo.git(&["rev-parse", &new, &old])
        };
        let published = self.host.published.iter().map(|name| {
            let name = name.strip_prefix("symbiote/").context("another branch")?;
            let (run, commit) = name.split_once('-').context("another branch")?;
            Ok(json!([run.parse::<u64>()? == id, trees(commit)?]))
        });
        let merged = receipt["merged"].as_str();
        assert_eq!(merged, merged.map(|_| &*self.host.main), "merged another");
        let next = "SELECT json_quote(run) FROM next WHERE run = ?1";
        assert!(self.repo.read::<u64>(next, [id])?.is_empty());
        let left = "SELECT json_array(kind, run, tries) FROM line WHERE state <> 'done'";
        let left = self.repo.read::<Value>(left, [])?;
        let is_later = |row: &Value| *row == json!(["files", null, 0]);
        ensure!(!left.is_empty(), "no look after the fix");
        ensure!(left.iter().all(is_later), "left behind: {left:?}");
        let approved = "SELECT json_array(json(iif(run = ?1, 'true', 'false')), state, outcome,
            (SELECT kind FROM line AS above WHERE above.id = line.parent))
            FROM line WHERE kind = 'approval' ORDER BY id";
        let approved = self.repo.read::<Value>(approved, [id])?;
        assert_eq!(
            approved.last(),
            Some(&json!([true, "done", "landed", "fix"]))
        );
        Ok(json!({
            "published":published.collect::<Result<Vec<_>>>()?,
            "approved":approved,
            "fix":trees(ends[1])?,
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
    let sandbox = Checks(case);
    Team { model, sandbox }
}

struct Mortal {
    team: Team<Paid, Checks>,
    repo: Repo,
    is_frail: bool,
    work: Vec<(u64, u64)>,
}

impl Mortal {
    fn begin(&mut self, step: &Step, sheet: &Sheet) -> Result<()> {
        if self.is_frail {
            lives(&self.repo)?;
        }
        let open = "SELECT record -> '$.action'
            FROM (SELECT record FROM stage UNION ALL SELECT record FROM attempt)
            WHERE record ->> '$.duration_ms' IS NULL";
        let open: Vec<Action> = self.repo.read(open, [])?;
        assert_eq!(
            open.first(),
            step.action().as_ref(),
            "worked in another step"
        );
        assert_eq!(open.len(), 1, "went on before a step was written: {open:?}");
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
        self.begin(step, sheet)?;
        self.team.execute(step, plan, snapshot, sheet)
    }
}
