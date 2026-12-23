use super::*;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    for is_merged in [true, false] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let rules = dir.path().join("rules.json");
        fs::write(&rules, json!({"proposals_only": !is_merged}).to_string())?;
        repo.policy(Some(&rules))?;
        assert!(!repo.clean()?, "expected unsaved work in the checkout");
        assert!(repo.next().is_err(), "an unknown project looks empty");
        let options = Options {
            github: Some(repo.work_base()?),
            ..options()
        };
        let mut controller = Controller {
            repo: &repo,
            options,
            emit: &mut |_| {},
        };
        for outcome in [Outcome::Ready, Outcome::Duplicate] {
            let run = controller.round(&mut script(case)?)?;
            assert_eq!(run.context("missing run")?.outcome, outcome);
            assert_eq!(repo.state()?.waiting.len(), 1);
        }
        let fix = repo.next()?.context("a finished fix was not handed out")?;
        assert_eq!(fix["id"], 1);
        assert_eq!(fix["proof"]["claim"]["probe"], case.probe);
        assert!(repo.next()?.is_none(), "handed out twice");
        let mut state = repo.state()?;
        assert!(state.waiting.insert(1, 1) > Some(1));
        repo.save(&state)?;
        assert_eq!(repo.next()?, Some(fix.clone()), "an abandoned fix is stuck");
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
