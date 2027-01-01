use super::*;
use charges::{History, Paid, Tally};
use checkpoint::Checkpoint;
use resume::AnyStage;
use std::collections::BTreeSet;
use symbiote_core::request::LOST_NANO_USD;
use symbiote_engine::{Origin, Sheet};

pub(in crate::fixture) const TABLES: [&str; 3] = ["run", "line", "next"];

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
    unpriced: usize,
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
    abreast(&[Way::Moved, Way::Plain, Way::Handed], |way| cut_off(*way)).map(drop)
}

fn cut_off(way: Way) -> Result<()> {
    let dir = tempdir()?;
    Scene::prepare(dir.path(), way)?;
    let mut points = vec![];
    let whole = live(dir.path(), way, Death::NEVER, None, &mut points)?;
    assert_eq!(whole.end["merges"], u32::from(way != Way::Handed));
    assert!(whole.unpriced == 0 && whole.lost.is_empty());
    assert!(whole.tally.lost.is_empty(), "a charge no run tells of");
    let [all] = &whole.tally.runs[..] else {
        bail!("not one run");
    };
    assert!(whole.saves < SAVES_MAX && whole.charges < SAVES_MAX);
    assert!(whole.saves > 0 && whole.charges > 0);
    let deaths = (0..4 * SAVES_MAX).map_while(|nr| Death::nth(nr, &whole));
    let deaths: Vec<_> = deaths.collect();
    let cuts = abreast(&deaths, |death| {
        let point = points.iter().rev().find(|p| p.before(*death));
        let cut = live(dir.path(), way, *death, point, &mut vec![])
            .and_then(|cut| check(&whole, &cut).map(|()| cut));
        let cut = cut.with_context(|| format!("{way:?} {death:?}"))?;
        Ok((cut.unpriced, (cut.cut_at, cut.done)))
    })?;
    let (unpriced, seen): (Vec<_>, Vec<_>) = cuts.into_iter().unzip();
    let (seen, done): (Vec<_>, Vec<_>) = seen.into_iter().unzip();
    saved_alone(&all.stages, &done);
    let steps = [Action::Hunt, Action::Judge, Action::Repair, Action::Review];
    let cuts = steps.iter().flat_map(|step| {
        let answers = [Answer::InTheAir, Answer::Unsaved];
        answers.map(|answer| (*step, answer))
    });
    let seen: BTreeSet<_> = seen.into_iter().flatten().collect();
    assert!(seen.into_iter().eq(cuts), "a paid step was never cut");
    let unpriced: usize = unpriced.iter().sum();
    assert_eq!(unpriced, all.questions().count(), "one lost answer each");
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

fn check(whole: &Life, cut: &Life) -> Result<()> {
    let [all] = &whole.tally.runs[..] else {
        bail!("not one run");
    };
    ensure!(cut.lost.len() <= 1, "one death cost {:?}", cut.lost);
    let known: Vec<_> = all.questions().collect();
    let (asked, unheard): (Vec<_>, Vec<_>) =
        cut.tally.lost.iter().partition(|text| !text.is_null());
    ensure!(asked.iter().all(|text| known.contains(text)), "asked anew");
    ensure!(unheard.len() == cut.unpriced, "lost {unheard:?}");
    let runs = &cut.tally.runs;
    ensure!(*runs == whole.tally.runs, "{runs:?}, not {all:?}");
    ensure!(cut.end == whole.end, "{}, not {}", cut.end, whole.end);
    ensure!(
        cut.bugs == json!([[1, "landed"], [1, "landed"]]),
        "{}",
        cut.bugs
    );
    let paid = [
        cut.requests + cut.tally.reused,
        whole.requests + cut.unsaved,
    ];
    ensure!(
        paid[0] == paid[1],
        "a saved answer was asked for again: {paid:?}"
    );
    Ok(())
}

struct Point {
    saved: Checkpoint,
    history: History,
    work: Vec<(u64, u64)>,
    host: MemHost,
    is_moved: bool,
    saves: u64,
    charges: u64,
    step: usize,
}

impl Point {
    fn before(&self, death: Death) -> bool {
        self.saves < death.saves && self.charges < death.charges
    }

    fn save(
        team: &Mortal,
        host: &MemHost,
        is_moved: bool,
        step: usize,
        round: Option<(usize, &Held)>,
    ) -> Result<Self> {
        let paid = &team.team.model;
        let repo = &team.repo;
        assert!(!team.is_frail && host.frail.is_none());
        assert!(host.real.is_none());
        let empty = Held::new();
        let (nr, held) = round.unwrap_or((0, &empty));
        Ok(Self {
            saved: Checkpoint::save(repo, nr, held)?,
            history: paid.history(repo),
            work: team.work.clone(),
            host: host.clone(),
            is_moved,
            saves: SAVES_MAX - fuse::left(&repo.store())?,
            charges: SAVES_MAX - fuse::left(&paid.books())?,
            step,
        })
    }
}

fn live(
    source: &Path,
    way: Way,
    death: Death,
    point: Option<&Point>,
    points: &mut Vec<Point>,
) -> Result<Life> {
    let dir = tempdir()?;
    let (repo, mut round) = if let Some(point) = point {
        let (repo, round) = point.saved.open(dir.path())?;
        (repo, (round.0 > 0).then_some(round))
    } else {
        (duplicate(source, dir.path())?, None)
    };
    let mut scene = Scene::new(repo, way, death, point)?;
    let recording = death.saves == SAVES_MAX && death.charges == SAVES_MAX;
    let mut restarted = false;
    let (mut cut_at, mut unsaved, mut done) = (None, 0, vec![]);
    for nr in point.map_or(0, |p| p.step)..3 * SETTLE_STEPS_MAX {
        if recording && nr > 0 {
            points.push(Point::save(
                &scene.team,
                &scene.host,
                scene.is_moved,
                nr,
                None,
            )?);
        }
        let step = scene.step(round.take(), nr, recording.then_some(&mut *points));
        scene.saved_steps()?;
        let left = fuse::left(&scene.repo.store())?;
        let is_cut = step.is_err() && left == 0;
        if is_cut {
            assert!(!recording && !restarted);
            restarted = true;
            (cut_at, unsaved) = scene.lost_answers()?;
            done = scene.done()?;
            scene.restart()?;
        }
        let [bills, told] = scene.bills()?;
        ensure!(bills == told, "paid {bills:?}, told of {told:?}");
        let paid = &scene.team.team.model;
        if !is_cut {
            step?;
        }
        if scene.landed()?.is_some() {
            assert!(recording || restarted, "missed {death:?}");
            return Ok(Life {
                requests: bills.len(),
                unsaved,
                cut_at,
                done,
                saves: SAVES_MAX - left,
                charges: SAVES_MAX - fuse::left(&paid.books())?,
                tally: paid.tally(&scene.repo)?,
                unpriced: paid.unpriced()?,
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
    fn prepare(root: &Path, way: Way) -> Result<()> {
        let case = sample(Runtime::Python);
        let repo = init(root, case)?;
        if way != Way::Handed {
            crate::delivery::preflight(&repo)?;
        }
        learn(&repo)?;
        let one = "UPDATE line SET state = 'done', outcome = 'no_finding'
            WHERE id = (SELECT max(id) FROM line WHERE kind = 'files')";
        assert_eq!(repo.write(one, [])?, 1);
        pair::waiting(&repo, case)?;
        fuse::light(&repo.store(), &TABLES, Cut::AtSave)?;
        fuse::guard(&repo.store(), "talk")
    }

    fn new(repo: Repo, way: Way, death: Death, point: Option<&Point>) -> Result<Self> {
        let case = sample(Runtime::Python);
        let model = AnyStage(case, "supported");
        let (model, mut host, is_moved, work) = if let Some(p) = point {
            assert!(p.before(death));
            let model = Paid::restore(model, &repo, death.is_frail, &p.history)?;
            (model, p.host.clone(), p.is_moved, p.work.clone())
        } else {
            let model = Paid::new(model, &repo, death.is_frail)?;
            (
                model,
                MemHost::at(repo.base()?.head),
                way != Way::Moved,
                vec![],
            )
        };
        let saves = death.saves - point.map_or(0, |p| p.saves);
        let charges = death.charges - point.map_or(0, |p| p.charges);
        assert!(saves > 0 || charges > 0);
        fuse::refuel(&repo.store(), saves)?;
        fuse::refuel(&model.books(), charges)?;
        host.frail = death.is_frail.then(|| repo.clone());
        Ok(Self {
            case,
            host,
            team: Mortal {
                team: team(case, model),
                repo: repo.clone(),
                is_frail: death.is_frail,
                work,
            },
            is_moved,
            repo,
        })
    }

    fn bills(&self) -> Result<[Vec<(u64, u64)>; 2]> {
        let paid = "SELECT json_array(id, coalesce(nano_usd, ?1)) FROM request ORDER BY id";
        let told = "WITH calls AS (
            SELECT coalesce(run.record ->> '$.landed_under', step.run) AS owner,
                step.record ->> '$.started_ms' AS at, step.record ->> '$.action' AS action,
                key, value ->> '$.estimated_nano_usd' AS cost, value ->> '$.request' AS bill
            FROM (SELECT run, record FROM stage UNION ALL SELECT run, record FROM attempt) step
            JOIN run ON run.id = step.run, json_each(step.record, '$.meter.calls'))
            SELECT json_array(max(bill), sum(cost)) FROM calls
            GROUP BY owner, at, action, key HAVING count(bill) > 0 ORDER BY max(bill)";
        let paid = self.team.team.model.books().read(paid, [LOST_NANO_USD])?;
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
            WHERE run <> (SELECT min(run) FROM line WHERE kind = 'bug')
                AND record ->> '$.duration_ms' IS NOT NULL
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

    fn step(
        &mut self,
        round: Option<(usize, Held)>,
        nr: usize,
        points: Option<&mut Vec<Point>>,
    ) -> Result<()> {
        if let Some(start) = round {
            self.round(start, nr, None)?;
        } else {
            self.work(nr, points)?;
        }
        self.team.team.model.enter(&self.repo)
    }

    fn work(&mut self, nr: usize, points: Option<&mut Vec<Point>>) -> Result<()> {
        if !self.is_moved && !fixes(&self.repo, false)?.is_empty() {
            let source = format!("unrelated = 1\n{}", self.case.source);
            fs::write(self.repo.root.join(self.case.path), source)?;
            let commit = ["-c", "commit.gpgSign=false", "commit", "-qam", "moved"];
            let date = self.repo.git(&["show", "-s", "--format=%cI", "HEAD"])?;
            let moved = std::process::Command::new("git")
                .current_dir(&self.repo.root)
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date)
                .args(commit)
                .status()?;
            ensure!(moved.success(), "main did not move");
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
        self.round((0, Held::new()), nr, points)
    }

    fn round(
        &mut self,
        start: (usize, Held),
        nr: usize,
        mut points: Option<&mut Vec<Point>>,
    ) -> Result<()> {
        let mut controller = Controller {
            repo: &self.repo,
            options: options(),
            emit: &mut |_| {},
        };
        controller
            .continue_round(&mut self.team, start, |team, index, held| {
                if index > 0
                    && let Some(points) = &mut points
                {
                    points.push(Point::save(
                        team,
                        &self.host,
                        self.is_moved,
                        nr,
                        Some((index, held)),
                    )?);
                }
                Ok(())
            })
            .map(drop)
    }

    fn landed(&self) -> Result<Option<u64>> {
        let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.outcome' = 'landed'
            ORDER BY record ->> '$.landed_under' IS NOT NULL";
        let landed = self.repo.read::<u64>(sql, [])?;
        if landed.is_empty() {
            return Ok(None);
        }
        assert_eq!(landed.len(), 2, "wrong chunk: {landed:?}");
        let linked = "SELECT record -> '$.landed_under' FROM run WHERE id = ?1";
        assert_eq!(self.repo.read::<u64>(linked, [landed[1]])?, [landed[0]]);
        Ok(Some(landed[0]))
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
        let left = "SELECT json_array(kind, run, tries) FROM line
            WHERE state <> 'done' ORDER BY kind, run";
        let left = self.repo.read::<Value>(left, [])?;
        let member = "SELECT json_quote(id) FROM run WHERE record ->> '$.landed_under' = ?1";
        let peers = self.repo.read::<u64>(member, [id])?;
        let [peer] = &peers[..] else {
            bail!("expected a single landed partner")
        };
        let expected = [
            json!(["behaviour", peer, 0]),
            json!(["behaviour", id, 0]),
            json!(["files", null, 0]),
        ];
        ensure!(left == expected, "left behind: {left:?}");
        let approved = "SELECT json_array(json(iif(run = ?1, 'true', 'false')), state, outcome,
            (SELECT kind FROM line AS above WHERE above.id = line.parent))
            FROM line WHERE kind = 'approval' ORDER BY id";
        let approved = self.repo.read::<Value>(approved, [id])?;
        assert_eq!(
            approved.last(),
            Some(&json!([true, "done", "landed", "fix"]))
        );
        let expected = if self.host.merges == 0 {
            &[][..]
        } else {
            &[id][..]
        };
        check_merge_seen(&self.repo, expected, false)?;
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
