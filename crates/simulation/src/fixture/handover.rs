use super::*;
use symbiote_core::handover::LEASE_MS;

pub(super) fn replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5",
            "scripts":{"typecheck":"true","test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    for is_merged in [true, false] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let far = "import { test } from 'bun:test'\ntest('far from the change', () => {})\n";
        fs::write(dir.path().join("other.test.ts"), far)?;
        repo.git(&["add", "other.test.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "suite"])?;
        let rules = dir.path().join("rules.json");
        fs::write(&rules, json!({"proposals_only": !is_merged}).to_string())?;
        repo.policy(Some(&rules))?;
        assert!(!repo.clean()?, "expected unsaved work in the checkout");
        assert!(repo.next(1).is_err(), "an unknown project looks empty");
        assert!(repo.start_work()?.is_none());
        let mut controller = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        for outcome in [Outcome::Ready, Outcome::Duplicate] {
            let run = controller.round(&mut script(case)?)?;
            assert_eq!(run.context("missing run")?.outcome, outcome);
            assert_eq!(repo.state()?.waiting.len(), 1);
        }
        let fix = repo.next(1)?;
        let fix = fix.context("a finished fix was not handed out")?;
        assert_eq!(fix["id"], 1);
        assert_eq!(suite_checks(&repo)?, 2, "queued without its whole suite");
        assert_eq!(fix["proof"]["claim"]["probe"], case.probe);
        assert!(repo.next(LEASE_MS)?.is_none(), "handed out twice");
        let again = repo.next(1 + LEASE_MS)?;
        assert_eq!(again, Some(fix.clone()), "an abandoned fix is stuck");
        let commit = fix["proposal"]["commit"].as_str();
        assert!(commit.is_some());
        assert!(
            repo.done(1, commit, None).is_err(),
            "counted before it was merged"
        );
        assert!(
            repo.done(1, None, Some(" ")).is_err(),
            "turned down without a reason"
        );
        settle(&repo, commit.filter(|_| is_merged))?;
        assert!(repo.state()?.waiting.is_empty());
        assert!(repo.done(1, commit, None).is_err(), "answered twice");
    }
    Ok(())
}

fn suite_checks(repo: &Repo) -> Result<usize> {
    let run = repo.inspect(1, false)?;
    let stages = run["stages"].as_array().context("missing stages")?;
    let verified = stages.iter().rfind(|stage| stage["action"] == "verify");
    let checks = &verified.context("never verified")?["meter"]["checks"];
    let checks = checks.as_array().context("missing checks")?;
    Ok(checks.iter().filter(|c| c["phase"] == "check").count())
}

fn settle(repo: &Repo, commit: Option<&str>) -> Result<()> {
    let why = commit.is_none().then_some("The limit is a floor by design");
    if let Some(commit) = commit {
        repo.git(&["merge", "-q", "--ff-only", commit])?;
    }
    let record = repo.done(1, commit, why)?;
    let outcome = [Outcome::Declined, Outcome::Landed][usize::from(commit.is_some())];
    assert_eq!(record.outcome, outcome);
    assert_eq!(repo.inspect(1, false)?["delivery"]["merged"], json!(commit));
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
    let told = plan.advice.refuted_claims.first();
    assert_eq!(told.and_then(|claim| claim.reason.as_deref()), why);
    Ok(())
}
