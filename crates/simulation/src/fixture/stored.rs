use super::*;
use symbiote_core::{Candidate, Claim, Lens, Proof, REPLAYS};
use symbiote_engine::Sheet;
use symbiote_providers::check_sandbox;

type Answer = (u8, &'static str);

const PASSED: Answer = (0, "SYMBIOTE_PASS");
const BROKEN: Answer = (1, "AssertionError: 12 != 9");
const SILENT: Answer = (124, "");

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    verdicts(&repo, case)?;
    let mut team = script(case)?;
    let landed = land(&repo, round(&repo, &mut team)?)?;
    assert_eq!(landed.outcome, Outcome::Landed);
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
    let look = |step: &Step, answers: &[Answer]| {
        let (mut sandbox, mut sheet) = (Stored(answers.to_vec()), Sheet::default());
        let reply = check_sandbox(&mut sandbox, step, &plan, &snapshot, &mut sheet);
        Ok::<_, anyhow::Error>((reply?, sheet))
    };
    let unready = look(&Step::Baseline, &[]);
    assert!(unready.is_err(), "judged main without running a test");
    let fix = Step::Verify(Candidate {
        proof: Proof {
            claim: claim("third"),
            failure: "12 != 9".into(),
            judge_reasons: vec![],
        },
        edit: serde_json::from_value(case.fix())?,
    });
    for (answers, back, blamed) in [
        ([PASSED, PASSED], None, None),
        ([PASSED, SILENT], None, Some("second")),
        ([SILENT, SILENT], None, Some("first")),
        ([BROKEN, SILENT], Some("first"), Some("first")),
        ([SILENT, BROKEN], Some("second"), Some("second")),
    ] {
        let known = back.map_or(Reply::Baseline, |title| Reply::Recurrence(claim(title)));
        let (reply, sheet) = look(&Step::Baseline, &answers)?;
        assert_eq!(reply, known, "{answers:?}");
        let words = answers.map(|answer| match answer {
            PASSED => "pass",
            BROKEN => "failed",
            _ => "invalid",
        });
        assert!(sheet.meter.guards.values().eq(words), "{answers:?}");
        let (reply, sheet) = look(&fix, &answers)?;
        assert_eq!(reply.repair_failed(), blamed.is_some(), "{answers:?}");
        let told = sheet.correction.map(|told| told["failed_guard"].clone());
        assert_eq!(told, blamed.map(|title| json!(title)), "{answers:?}");
    }
    Ok(())
}

fn came_back(repo: &Repo, case: Sample, finder: String) -> Result<()> {
    fs::write(repo.root.join(case.path), case.source)?;
    repo.git(&["add", case.path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "back"])?;
    let mut team = script(case)?;
    (team.model.calls, team.model.first) = (1, finder);
    let fixed = round(repo, &mut team)?;
    let again = round(repo, &mut Quiet(Stored(vec![BROKEN])))?;
    let again = again.context("missing round")?;
    assert_eq!(again.outcome, Outcome::Duplicate, "took one bug twice");
    let run = repo.inspect(again.ticket.id, false)?;
    assert_eq!(run["stages"][0]["meter"]["reason"], "open_bug");
    land(repo, fixed)?;
    Ok(())
}

fn fell_silent(repo: &Repo, case: Sample) -> Result<()> {
    let count = || {
        let plan = repo.plan(repo.discover(None)?, case.runtime, "", 0)?;
        Ok::<_, anyhow::Error>(plan.guards.len())
    };
    assert_eq!(count()?, 1);
    for (answer, is_kept) in [
        (SILENT, true),
        (PASSED, true),
        (SILENT, true),
        (SILENT, false),
    ] {
        let run = round(repo, &mut Quiet(Stored(vec![answer])))?;
        let run = run.context("missing round")?;
        assert_eq!(run.outcome, Outcome::NoFinding, "stopped by {answer:?}");
        assert_eq!(count()?, usize::from(is_kept), "after {answer:?}");
    }
    retold(repo, count)?;
    let run = round(repo, &mut Quiet(Stored(vec![])))?;
    let run = repo.inspect(run.context("missing round")?.ticket.id, false)?;
    assert_eq!(run["stages"][0]["action"], "hunt", "asked a silent test");
    Ok(())
}

fn retold(repo: &Repo, count: impl Fn() -> Result<usize>) -> Result<()> {
    let last = repo.state()?.sequence;
    for (action, label, is_earlier, kept) in [
        ("baseline", "failed", false, 1),
        ("verify", "invalid", false, 1),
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

struct Stored(Vec<Answer>);

impl Sandbox for Stored {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        let is_suite = fixture_text(root.join(RUNNER))?.contains(r#"\"suite\":true"#);
        let tell = |(code, output): &Answer| json!({"code": code, "output": output});
        let check = json!({"phase": "check", "index": 0, "code": 0, "duration_ms": 1});
        let result = json!({
            "checks": !self.0.is_empty(),
            "probes": vec![tell(&PASSED); if is_suite { REPLAYS } else { 0 }],
            "timings": vec![check; usize::from(is_suite)],
            "guards": self.0.iter().map(tell).collect::<Vec<_>>(),
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}
