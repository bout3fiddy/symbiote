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
    pair::waiting(&repo, case)?;
    let mut team = script(case)?;
    let fixed = round(&repo, &mut team)?;
    let older = "UPDATE run SET record = json_set(record, '$.harness_epoch', 2)";
    assert!(repo.write(older, [])? > 0);
    let landed = land(&repo, fixed)?;
    assert_eq!(landed.outcome, Outcome::Landed);
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    assert_eq!(plan.guards.len(), 2, "the test of an older run is lost");
    learning::derived(&mut intent::controller(&repo, &mut |_| {}), case)?;
    stale_delivery(&repo, case, landed.ticket.id)?;
    packages(&repo, case)?;
    project_checks()?;
    beside(&repo, case)?;
    let ranked = plan.standings.rows().next();
    assert!(ranked.is_none(), "an older run is ranked: {ranked:?}");
    came_back(&repo, case, team.model.first)?;
    fell_silent(&repo, case)
}

fn stale_delivery(source: &Repo, case: Sample, guard: u64) -> Result<()> {
    let dir = tempdir()?;
    let repo = rebase::duplicate(&source.root, dir.path())?;
    let changed = "def clamp(n, limit):
    if n == 12:
        __import__('time').sleep(5)
    return max(n, limit)
";
    intent::commit(&repo, case.path, Some(changed))?;
    let case = Sample {
        probe: "from clamp import clamp\nassert clamp(20, 10) == 10, 'too large'",
        ..case
    };
    pair::waiting(&repo, case)?;
    let mut upper = resume::found(case, None)?;
    upper.runtime = Some(case.runtime);
    repo.add_row(&upper.draft())?;
    let mut team = script(case)?;
    team.model.calls = 1;
    let mut team = Team {
        model: team.model,
        sandbox: Short(team.sandbox),
    };
    let fixed = round(&repo, &mut team)?;
    let landed = land(&repo, fixed)?;
    assert_eq!(landed.outcome, Outcome::Landed);
    let trace = repo.inspect(landed.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("missing stages")?;
    let verify = stages
        .iter()
        .rfind(|s| s["action"] == "verify")
        .context("no check")?;
    assert_eq!(verify["meter"]["guards"][guard.to_string()], "stale");
    Ok(())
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
            ways: vec![],
            update: None,
            rest: vec![],
        },
        edit: whole(snapshot.path(), case.fix())?,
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
    endless_guards(case, &plan, &snapshot, &fix)?;
    outlived((&plan, &snapshot), &fix)
}

struct Short(Disposable);

impl Sandbox for Short {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        let path = root.join(RUNNER);
        let runner = fixture_text(&path)?;
        assert!(runner.contains("PROBE_SECS = 300"));
        fs::write(path, runner.replace("PROBE_SECS = 300", "PROBE_SECS = 1"))?;
        self.0.run(plan, root)
    }
}

fn endless_guards(case: Sample, plan: &Plan, snapshot: &Snapshot, fix: &Step) -> Result<()> {
    let mut plan = plan.clone();
    let service = "sleep 8 & echo $! > service";
    plan.recipe
        .checks
        .push(["sh", "-c", service].map(String::from).into());
    plan.guards[0].1.probe = r#"import subprocess, time
from pathlib import Path
worker = subprocess.Popen(["sleep", "10"], start_new_session=True)
Path("worker").write_text(str(worker.pid))
time.sleep(5)
assert False"#
        .into();
    plan.guards[1].1.probe = r#"from pathlib import Path
from clamp import clamp
if clamp(12, 9) == 9:
    service = Path("/proc") / Path("service").read_text().strip()
    assert service.exists()
assert not (Path("/proc") / Path("worker").read_text()).exists()"#
        .into();
    let mut sandbox = Short(Disposable::new(case)?);
    let mut check = |step| {
        let mut sheet = Sheet::default();
        let reply = check_sandbox(&mut sandbox, step, &plan, snapshot, &mut sheet)?;
        Ok::<_, anyhow::Error>((reply, sheet))
    };
    let (reply, sheet) = check(&Step::Baseline)?;
    assert_eq!(reply, Reply::Baseline);
    assert!(sheet.meter.guards.values().eq(["timed_out", "pass"]));
    let (reply, sheet) = check(fix)?;
    assert!(!reply.repair_failed(), "{:?}", sheet.correction);
    assert!(sheet.meter.guards.values().eq(["stale", "pass"]));
    assert!(sheet.correction.is_none());
    let proof = Step::Prove(plan.guards[0].1.clone());
    let (reply, sheet) = check(&proof)?;
    assert!(matches!(reply, Reply::Prove(_)));
    assert_eq!(sheet.meter.checks.len(), 1);
    let told = sheet.correction.context("no explanation")?;
    let why = told["probe"].as_str().context("missing probe")?;
    assert!(why.contains("did not end") && why.contains("own time limit"));
    assert_eq!(why.matches('.').count(), 1);
    Ok(())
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
        let failed_checks = sheet.meter.checks.iter().filter(|c| c.code != 0);
        assert!(
            failed_checks
                .map(|c| words[c.index])
                .all(|label| label != "stale")
        );
        let told = sheet.correction.map(|mut told| told["failed_guard"].take());
        let told = told.map(|mut told| told["title"].take());
        assert_eq!(told, blamed.map(|title| json!(title)));
    }
    let halved = look(at, fix, (&[BROKEN; 2], &[BROKEN]));
    assert!(halved.is_err(), "a test before the fix is missing");
    Ok(())
}

fn pair(target: &str) -> Proof {
    let proof = |value| Proof {
        claim: Claim {
            title: format!("was {value}"),
            probe: "from clamp import value\nassert value == 1, value".into(),
            ..Claim::default()
        },
        failure: format!("AssertionError: {value}"),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let mut lead = proof(2);
    lead.rest.push(Listed {
        run: 2,
        target: target.into(),
        proof: proof(3),
    });
    assert_eq!(lead.rest.len(), 1);
    assert_ne!(lead.failure, lead.rest[0].proof.failure);
    lead
}

fn survivor(mut pair: Candidate, inner: &str) -> Result<Step> {
    let mut refused = pair.proof.rest[0].clone();
    refused.run += 1;
    refused.target = inner.into();
    pair.proof.rest.insert(0, refused);
    let mut part = pair.edit.parts[0].clone();
    part.pieces = vec![pair.edit.edits.len()];
    pair.edit.parts.insert(1, part);
    let mut piece = pair.edit.edits[0].clone();
    piece.before = "limit = 4".into();
    piece.after = "limit = 5".into();
    pair.edit.edits.push(piece);
    assert!(pair.edit.is_split(3));
    let saved = serde_json::to_string(&pair.part(&[1]).context("no survivor")?)?;
    let left: Candidate = serde_json::from_str(&saved)?;
    assert!(left.edit.is_split(2));
    assert_eq!(left.proof.rest[0].run, 2);
    Ok(Step::Verify(left))
}

fn packages(source: &Repo, case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = rebase::duplicate(&source.root, dir.path())?;
    let inner = "inner/clamp.py";
    intent::commit(&repo, inner, Some("value = 2\nlimit = 4\n"))?;
    let fixed = case.source.replace(case.before, case.after);
    intent::commit(&repo, case.path, Some(&(fixed + "value = 3\n")))?;
    let check = |value, breaks, proves_again| -> Result<_> {
        let repo = Repo::open(&repo.root)?;
        let found = repo.discover(None)?;
        let plan = repo.plan_for_target(found, case.runtime, inner, None, None)?;
        let snapshot = repo.snapshot(&plan)?;
        let mut changes = vec![
            [inner, "value = 2", "value = 1"],
            [case.path, "value = 3", value],
        ];
        if breaks {
            changes.push([case.path, case.after, case.before]);
        }
        let mut edit = whole(snapshot.path(), edits(&changes))?;
        edit.parts = vec![vec![0], (1..changes.len()).collect()]
            .into_iter()
            .map(|pieces| symbiote_core::pile::Part {
                pieces,
                test: None,
                invariant: None,
            })
            .collect();
        let fix = Candidate {
            proof: pair(case.path),
            edit,
        };
        let step = match proves_again {
            true => survivor(fix, inner)?,
            false => Step::Verify(fix),
        };
        if proves_again {
            endless_list(case, &plan, &snapshot, &step)?;
        }
        let mut sheet = Sheet {
            proves_again,
            ..Sheet::default()
        };
        let mut sandbox = Disposable::new(case)?;
        let seen = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        Ok((seen.repair_failed(), sheet))
    };
    let (missed, wrong) = check("value = 4", false, false)?;
    let (broke, back) = check("value = 1", true, false)?;
    assert!(missed, "accepted wrong import");
    assert!(broke, "accepted regression");
    assert!(
        wrong.correction.context("no failure")?["check_diagnostic"]
            .as_str()
            .context("no diagnosis")?
            .contains("bug 1")
    );
    let guard = &back.correction.context("no regression")?["failed_guard"];
    assert_eq!(guard["path"], "clamp_symbiote.py");
    assert_eq!(guard["command"], "python3 ./clamp_symbiote.py");
    assert!(back.meter.guards.values().eq(["failed"; 2]));
    intent::commit(&repo, "NOTICE", Some("moved"))?;
    let (failed, good) = check("value = 1", false, true)?;
    assert!(!failed, "{:?}", good.correction);
    assert!(good.refused.is_empty());
    assert!(good.meter.guards.values().eq(["pass"; 2]));
    assert_eq!(good.passed.len(), 1);
    Ok(())
}

fn endless_list(case: Sample, plan: &Plan, snapshot: &Snapshot, step: &Step) -> Result<()> {
    for value in [1, 3] {
        let mut slow = step.clone();
        let Step::Verify(fix) = &mut slow else {
            bail!("missing draft")
        };
        let probe = &mut fix.proof.rest[0].proof.claim.probe;
        let delay = format!(
            r#"from pathlib import Path
if value == {value}:
    marker = Path("replay")
    if marker.exists():
        __import__('time').sleep(5)
    marker.touch()
    assert False, 'first replay'
assert"#
        );
        *probe = probe.replace("assert", &delay);
        let mut sandbox = Short(Disposable::new(case)?);
        let mut sheet = Sheet {
            proves_again: true,
            ..Sheet::default()
        };
        let reply = check_sandbox(&mut sandbox, &slow, plan, snapshot, &mut sheet)?;
        assert!(reply.repair_failed() && sheet.proves_again && !sheet.is_gone);
        assert_eq!(sheet.refused.len(), 1);
        assert_eq!(sheet.refused[0].0, 1);
        if value == 3 {
            assert!(sheet.refused[0].2.contains("did not end on main"));
        } else {
            assert_eq!(sandbox.0.trips, 1, "ran another check");
            assert_eq!(sheet.meter.checks.len(), 2, "repeated a stopped test");
            let told = sheet.correction.context("no correction")?;
            let why = told["check_diagnostic"].as_str().context("no diagnosis")?;
            assert!(
                why.contains("bug 1") && why.contains("did not end"),
                "{why}"
            );
        }
    }
    Ok(())
}

fn project_checks() -> Result<()> {
    let dir = tempdir()?;
    let zig = sample(Runtime::Zig);
    let case = Sample {
        path: "left.zig",
        manifest: "inner/right.zig",
        metadata: zig.source,
        ..zig
    };
    fs::create_dir(dir.path().join("inner"))?;
    let repo = init(dir.path(), case)?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":2}"#)?;
    repo.policy(Some(&policy))?;
    let mut sandbox = Disposable::new(case)?;
    let bin = sandbox.cache.path().join("bin");
    fs::create_dir(&bin)?;
    std::os::unix::fs::symlink("/usr/bin/true", bin.join("zig"))?;
    let pass = "1/1 test.symbiote_probe...OK\nAll 1 tests passed.\n";
    for (fast, shared) in [(false, false), (true, false), (true, true)] {
        if shared {
            intent::commit(&repo, "build.zig", Some(""))?;
            intent::commit(&repo, "left_test.zig", Some(zig.source))?;
        }
        let found = repo.discover(Some(case.runtime))?;
        let mut plan = repo.plan_for_target(found, case.runtime, case.path, None, None)?;
        let snapshot = repo.snapshot(&plan)?;
        let changes = [case.path, case.manifest].map(|path| [path, case.before, case.after]);
        let mut proof = pair(case.manifest).alone();
        proof.claim.probe = case.probe.into();
        let step = Step::Verify(Candidate {
            proof,
            edit: whole(snapshot.path(), edits(&changes))?,
        });
        plan.recipe.probe_command = vec!["printf".into(), pass.into()];
        let mut sheet = Sheet {
            fast,
            ..Sheet::default()
        };
        let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        assert!(!reply.repair_failed(), "{:?}", sheet.correction);
        let due = match shared {
            true => &["zig test ./left_test.zig"][..],
            false => &["zig test ./left.zig", "zig test ./inner/right.zig"],
        };
        assert_eq!(sheet.passed, due);
        let checks = sheet.meter.checks.iter().filter(|one| one.phase == "check");
        assert!(checks.map(|one| one.index).eq(0..due.len()));
    }
    Ok(())
}

fn beside(source: &Repo, case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = rebase::duplicate(&source.root, dir.path())?;
    intent::commit(&repo, "limit.py", Some(case.source))?;
    intent::commit(&repo, "clamp_symbiote.py", Some(case.source))?;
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
            ways: vec![],
            update: None,
            rest: vec![],
        };
        Ok::<_, anyhow::Error>(Step::Verify(Candidate {
            proof,
            edit: whole(snapshot.path(), edits(changes))?,
        }))
    };
    let (alone, both) = (fix(&[own])?, fix(&[own, other])?);
    let at = (&plan, &snapshot);
    assert!(look(at, &alone, (&[PASSED], &[PASSED])).is_err());
    for (answer, is_back) in [(PASSED, false), (BROKEN, true)] {
        let (reply, sheet) = look(at, &both, (&[answer; 2], &[PASSED; 2]))?;
        assert_eq!(reply.repair_failed(), is_back, "{answer:?}");
        assert_eq!(sheet.meter.guards.len(), 2);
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
    let landed = look(at, &list, (&[PASSED; 2], &[PASSED; 2]))?
        .1
        .meter
        .guards;
    let mut full = plan.clone();
    let Step::Verify(fix) = &alone else {
        bail!("another step")
    };
    full.guards = (1000..1024)
        .map(|run| (run, fix.proof.claim.clone()))
        .collect();
    let answers = [PASSED; 26];
    let guards = look((&full, &snapshot), &list, (&answers, &answers))?
        .1
        .meter
        .guards;
    assert_eq!(guards.len(), 26, "its own tests gave way");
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
    pair::waiting(repo, case)?;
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
    assert_eq!(count()?, 2);
    for (answer, is_kept) in [
        (SILENT, true),
        (PASSED, true),
        (SILENT, true),
        (SILENT, false),
    ] {
        look_again(repo)?;
        let run = round(repo, &mut Quiet(Stored(vec![], vec![answer; 2])))?;
        let run = run.context("missing round")?;
        assert_eq!(run.outcome, Outcome::NoFinding, "stopped by {answer:?}");
        assert_eq!(count()?, 2 * usize::from(is_kept), "after {answer:?}");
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
        ("baseline", "timed_out", false, 1),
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
        assert_eq!(count()?, 2 * kept, "{action} {label}");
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
        let timed = |(phase, at): (&str, usize)| {
            let code = if phase == "guard" { answers[at].0 } else { 0 };
            json!({"phase": phase, "index": at, "code": code, "duration_ms": 1})
        };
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
