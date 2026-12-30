use super::*;
use symbiote_core::pile::Listed;
use symbiote_core::{Candidate, Claim, Lens, Proof, REPLAYS};
use symbiote_engine::{GUARDS_ALL_MAX, Sheet};
use symbiote_providers::check_sandbox;

type Answer = (u8, &'static str);

const PASSED: Answer = (0, "SYMBIOTE_PASS");
const BROKEN: Answer = (1, "AssertionError: 12 != 9");
const WORSE: Answer = (1, "AssertionError: 12 != 7");
const SILENT: Answer = (124, "");

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    verdicts(&repo, case)?;
    let mut team = script(case)?;
    let fixed = round(&repo, &mut team)?;
    let older = "UPDATE run SET record = json_set(record, '$.harness_epoch', 2)";
    assert!(repo.write(older, [])? > 0);
    let landed = land(&repo, fixed)?;
    assert_eq!(landed.outcome, Outcome::Landed);
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    assert_eq!(plan.guards.len(), 1, "the test of an older run is lost");
    beside(&repo, case)?;
    let ranked = plan.standings.rows().next();
    assert!(ranked.is_none(), "an older run is ranked: {ranked:?}");
    came_back(&repo, case, team.model.first)?;
    fell_silent(&repo, case)
}

fn verdicts(repo: &Repo, case: Sample) -> Result<()> {
    let runtime = Some(case.runtime);
    let mut plan = repo.plan_at("HEAD", case.path, Lens::Break, "fixture", runtime)?;
    let claim = |title: &str| Claim {
        title: title.into(),
        probe: case.probe.into(),
        ..Claim::default()
    };
    plan.guards = vec![(1, claim("first")), (2, claim("second"))];
    let snapshot = repo.snapshot(&plan)?;
    let look = |step: &Step, answers: &[Answer], before: &[Answer]| {
        look((&plan, &snapshot), step, (answers, before))
    };
    let unready = look(&Step::Baseline, &[], &[]);
    assert!(unready.is_err(), "judged main without running a test");
    let fix = Step::Verify(Candidate {
        proof: Proof {
            claim: claim("third"),
            failure: "12 != 9".into(),
            judge_reasons: vec![],
            update: None,
            rest: vec![],
        },
        edit: whole(snapshot.path(), case.fix())?,
        is_read: false,
    });
    for (answers, back, blamed) in [
        ([PASSED, PASSED], None, None),
        ([PASSED, SILENT], None, Some("second")),
        ([SILENT, SILENT], None, Some("first")),
        ([BROKEN, SILENT], Some("first"), Some("first")),
        ([SILENT, BROKEN], Some("second"), Some("second")),
    ] {
        let known = back.map_or(Reply::Baseline, |title| Reply::Recurrence(claim(title)));
        let (reply, sheet) = look(&Step::Baseline, &[], &answers)?;
        assert_eq!(reply, known, "{answers:?}");
        let words = answers.map(|answer| match answer {
            PASSED => "pass",
            BROKEN => "failed",
            _ => "invalid",
        });
        assert!(sheet.meter.guards.values().eq(words), "{answers:?}");
        let (reply, sheet) = look(&fix, &answers, &[PASSED; 2])?;
        assert_eq!(reply.repair_failed(), blamed.is_some(), "{answers:?}");
        let told = sheet.correction.map(|told| told["failed_guard"].clone());
        let answer = answers.iter().find(|answer| **answer == BROKEN);
        let output = answer.map_or("", |answer| answer.1);
        let (at, run) = (&plan.recipe.probe_path, plan.recipe.probe_command.join(" "));
        let test = case.probe;
        let guard =
            |title| json!({"title":title,"test":test,"path":at,"command":run,"output":output});
        assert_eq!(told, blamed.map(guard), "{answers:?}");
    }
    outlived((&plan, &snapshot), &fix)
}

type Checkout<'a> = (&'a Plan, &'a Snapshot);

fn look(
    (plan, snapshot): Checkout<'_>,
    step: &Step,
    (answers, before): (&[Answer], &[Answer]),
) -> Result<(Reply, Sheet)> {
    let mut sandbox = Stored(answers.to_vec(), before.to_vec());
    let mut sheet = Sheet::default();
    let reply = check_sandbox(&mut sandbox, step, plan, snapshot, &mut sheet)?;
    Ok((reply, sheet))
}

fn outlived(at: Checkout<'_>, fix: &Step) -> Result<()> {
    for (answers, before, words, blamed) in [
        ([PASSED, BROKEN], [PASSED, BROKEN], ["pass", "stale"], None),
        ([BROKEN, BROKEN], [BROKEN, BROKEN], ["stale", "stale"], None),
        (
            [SILENT, BROKEN],
            [SILENT, BROKEN],
            ["invalid", "stale"],
            Some("first"),
        ),
        (
            [SILENT, BROKEN],
            [BROKEN, SILENT],
            ["invalid", "failed"],
            Some("second"),
        ),
        (
            [BROKEN, WORSE],
            [BROKEN, BROKEN],
            ["stale", "failed"],
            Some("second"),
        ),
        (
            [BROKEN, BROKEN],
            [BROKEN, PASSED],
            ["stale", "failed"],
            Some("second"),
        ),
        ([PASSED, PASSED], [BROKEN, BROKEN], ["pass", "pass"], None),
    ] {
        let (reply, sheet) = look(at, fix, (&answers, &before))?;
        let failed = reply.repair_failed();
        assert_eq!(failed, blamed.is_some(), "{answers:?} after {before:?}");
        assert_eq!(sheet.meter.has_held(), !failed);
        assert!(sheet.meter.guards.values().eq(words), "{answers:?}");
        let told = sheet.correction.map(|mut told| told["failed_guard"].take());
        let told = told.map(|mut told| told["title"].take());
        assert_eq!(told, blamed.map(|title| json!(title)));
    }
    let halved = look(at, fix, (&[BROKEN; 2], &[BROKEN]));
    assert!(halved.is_err(), "a test before the fix is missing");
    Ok(())
}

fn beside(source: &Repo, case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = rebase::duplicate(&source.root, dir.path())?;
    intent::commit(&repo, "limit.py", Some(case.source))?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":2}"#)?;
    repo.policy(Some(&policy))?;
    let found = repo.discover(None)?;
    let plan = repo.plan_for_target(found, case.runtime, "limit.py", None, None)?;
    assert!(plan.guards.is_empty(), "a test of another file");
    let snapshot = repo.snapshot(&plan)?;
    let own = ["limit.py", case.before, case.after];
    let other = [case.path, case.after, case.before];
    let fix = |changes: &[[&str; 3]]| {
        let proof = Proof {
            claim: Claim {
                title: "second".into(),
                probe: case.probe.into(),
                ..Claim::default()
            },
            failure: "12 != 9".into(),
            judge_reasons: vec![],
            update: None,
            rest: vec![],
        };
        Ok::<_, anyhow::Error>(Step::Verify(Candidate {
            proof,
            edit: whole(snapshot.path(), edits(changes))?,
            is_read: false,
        }))
    };
    let (alone, both) = (fix(&[own])?, fix(&[own, other])?);
    let at = (&plan, &snapshot);
    assert!(look(at, &alone, (&[PASSED], &[PASSED])).is_err());
    for (answer, is_back) in [(PASSED, false), (BROKEN, true)] {
        let (reply, sheet) = look(at, &both, (&[answer], &[PASSED]))?;
        assert_eq!(reply.repair_failed(), is_back, "{answer:?}");
        assert_eq!(sheet.meter.guards.len(), 1);
    }
    let mut list = alone.clone();
    if let Step::Verify(fix) = &mut list {
        let proof = fix.proof.clone();
        fix.proof.rest.push(Listed {
            run: 1,
            target: case.path.into(),
            proof,
        });
    }
    let landed = look(at, &list, (&[PASSED], &[PASSED]))?.1.meter.guards;
    let mut full = plan.clone();
    let Step::Verify(fix) = &alone else {
        bail!("another step")
    };
    full.guards = (1000..1024)
        .map(|run| (run, fix.proof.claim.clone()))
        .collect();
    let answers = [PASSED; 25];
    let guards = look((&full, &snapshot), &list, (&answers, &answers))?
        .1
        .meter
        .guards;
    assert_eq!(guards.len(), 25, "its own tests gave way");
    let is_there = landed.keys().all(|run| guards.contains_key(run));
    assert!(is_there, "pushed out");
    crowded(at, &alone, &fix.proof.claim)
}

fn crowded((plan, snapshot): Checkout<'_>, alone: &Step, claim: &Claim) -> Result<()> {
    let guards = (1000..).take(GUARDS_ALL_MAX);
    let mut plan = plan.clone();
    plan.guards = guards.map(|run| (run, claim.clone())).collect();
    let answers = [PASSED; GUARDS_ALL_MAX];
    let all = look((&plan, snapshot), alone, (&answers, &answers))?
        .1
        .meter;
    assert_eq!((all.guards.len(), all.checks.len()), (48, 49));
    Ok(())
}

fn came_back(repo: &Repo, case: Sample, finder: String) -> Result<()> {
    fs::write(repo.root.join(case.path), case.source)?;
    repo.git(&["add", case.path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "back"])?;
    let mut team = script(case)?;
    (team.model.calls, team.model.first) = (2, finder);
    let fixed = round(repo, &mut team)?;
    land(repo, fixed)?;
    Ok(())
}

fn fell_silent(repo: &Repo, case: Sample) -> Result<()> {
    let count = || {
        let plan = repo.plan(repo.discover(None)?, case.runtime)?;
        Ok::<_, anyhow::Error>(plan.guards.len())
    };
    assert_eq!(count()?, 1);
    for (answer, is_kept) in [
        (SILENT, true),
        (PASSED, true),
        (SILENT, true),
        (SILENT, false),
    ] {
        look_again(repo)?;
        let run = round(repo, &mut Quiet(Stored(vec![], vec![answer])))?;
        let run = run.context("missing round")?;
        assert_eq!(run.outcome, Outcome::NoFinding, "stopped by {answer:?}");
        assert_eq!(count()?, usize::from(is_kept), "after {answer:?}");
    }
    retold(repo, count)?;
    look_again(repo)?;
    let run = round(repo, &mut Quiet(Stored(vec![], vec![])))?;
    let run = repo.inspect(run.context("missing round")?.ticket.id, false)?;
    assert_eq!(run["stages"][0]["action"], "hunt", "asked a silent test");
    Ok(())
}

fn retold(repo: &Repo, count: impl Fn() -> Result<usize>) -> Result<()> {
    let last = repo.last_run()?;
    for (action, label, is_earlier, kept) in [
        ("baseline", "failed", false, 1),
        ("verify", "invalid", false, 1),
        ("verify", "stale", false, 1),
        ("verify", "pass", false, 1),
        ("baseline", "invalid", true, 0),
    ] {
        for id in [last - 1, last] {
            let mut run = repo.inspect(id, false)?;
            let (mut first, hunt) = (run["stages"][0].take(), run["stages"][1].take());
            first["action"] = action.into();
            let told = first["meter"]["guards"].as_object_mut();
            for told in told.context("missing replays")?.values_mut() {
                *told = label.into();
            }
            let (earlier, stages) = if is_earlier {
                (vec![first], vec![hunt])
            } else {
                (vec![], vec![first, hunt])
            };
            (run["prior_attempts"], run["stages"]) = (json!(earlier), json!(stages));
            keep(repo, &run)?;
        }
        assert_eq!(count()?, kept, "{action} {label}");
    }
    Ok(())
}

fn round(repo: &Repo, team: &mut impl Workers) -> Result<Option<symbiote_engine::Record>> {
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    controller.round(team)
}

struct Quiet(Stored);

impl Workers for Quiet {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        match step {
            Step::Baseline => check_sandbox(&mut self.0, step, plan, snapshot, sheet),
            Step::Hunt => Ok(Reply::Hunt(None)),
            _ => bail!("unexpected step"),
        }
    }
}

struct Stored(Vec<Answer>, Vec<Answer>);

impl Sandbox for Stored {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, root: &Path) -> Result<Vec<u8>> {
        let is_suite = fixture_text(root.join(RUNNER))?.contains(r#"\"suite\":true"#);
        let answers = if is_suite { &self.0 } else { &self.1 };
        let tell = |(code, output): &Answer| json!({"code": code, "output": output});
        let timed = |(phase, at)| json!({"phase": phase, "index": at, "code": 0, "duration_ms": 1});
        let guards = (0..answers.len()).map(|at| ("guard", at));
        let checks = is_suite.then_some(("check", 0)).into_iter().chain(guards);
        let result = json!({
            "checks": !answers.is_empty(),
            "probes": vec![tell(&PASSED); if is_suite { REPLAYS } else { 0 }],
            "timings": checks.map(timed).collect::<Vec<_>>(),
            "guards": answers.iter().map(tell).collect::<Vec<_>>(),
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}
