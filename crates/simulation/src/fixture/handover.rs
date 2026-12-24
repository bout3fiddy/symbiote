use super::*;
use symbiote_core::handover::LEASE_MS;

const TYPED: &str =
    r#"{"packageManager":"bun@1.3.5","scripts":{"typecheck":"true","test":"bun test"}}"#;
const UNTYPED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#;

pub(super) fn replay() -> Result<()> {
    for (is_merged, checks, metadata) in [(true, 2, TYPED), (false, 1, UNTYPED)] {
        let case = Sample {
            metadata,
            ..sample(Runtime::Bun)
        };
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let far = "import { test } from 'bun:test'\ntest('far from the change', () => {})\n";
        for (name, text) in [("other.ts", "export const n = 1\n"), ("other.test.ts", far)] {
            fs::write(dir.path().join(name), text)?;
            repo.git(&["add", name])?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", name])?;
        }
        allow(&repo, is_merged, &[case.path])?;
        fs::write(repo.state_dir.join("simulation.json"), "{}")?;
        fs::write(dir.path().join("draft.md"), "unsaved")?;
        assert!(!repo.clean()?, "expected unsaved work in the checkout");
        assert!(repo.next(1).is_err(), "an unknown project looks empty");
        repo.start_work()?;
        assert!(!repo.automatic()?);
        let mut controller = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        for outcome in [Outcome::Ready, Outcome::Duplicate] {
            let run = controller.round(&mut script(case)?)?;
            assert_eq!(run.context("missing run")?.outcome, outcome);
            assert_eq!(repo.state()?.waiting.len(), 1);
            allow(&repo, is_merged, &[case.path, "other.ts"])?;
            assert_eq!(plan(&repo)?.target, "other.ts", "hunted a waiting fix");
            allow(&repo, is_merged, &[case.path])?;
        }
        let fix = repo.next(1)?;
        let fix = fix.context("a finished fix was not handed out")?;
        assert_eq!(fix["id"], 1);
        check_stages(&repo, checks)?;
        assert_eq!(fix["proof"]["claim"]["probe"], case.probe);
        assert!(repo.next(LEASE_MS)?.is_none(), "handed out twice");
        let mut again = repo
            .next(1 + LEASE_MS)?
            .context("an abandoned fix is stuck")?;
        assert_eq!(
            (&fix["claim"], &again["claim"]),
            (&json!(1), &json!(1 + LEASE_MS))
        );
        again["claim"] = json!(1);
        assert_eq!(again, fix, "handed out another fix");
        let commit = fix["proposal"]["commit"].as_str();
        assert!(commit.is_some());
        moved_base(&repo, is_merged)?;
        let now = Some(1 + LEASE_MS);
        assert!(
            repo.done(1, now, commit, None).is_err(),
            "counted before it was merged"
        );
        assert!(
            repo.done(1, now, None, Some(" ")).is_err(),
            "turned down without a reason"
        );
        settle(&repo, now, commit.filter(|_| is_merged))?;
        assert!(repo.state()?.waiting.is_empty());
        assert!(repo.done(1, now, commit, None).is_err(), "answered twice");
    }
    Ok(())
}

fn allow(repo: &Repo, landing: bool, paths: &[&str]) -> Result<()> {
    let rules = repo.root.join(".git/rules.json");
    let areas = json!([{"path": "range.ts", "weight": 5}]);
    let policy = json!({"proposals_only": !landing, "include": paths, "areas": areas});
    fs::write(&rules, policy.to_string())?;
    repo.policy(Some(&rules))?;
    Ok(())
}

fn plan(repo: &Repo) -> Result<symbiote_engine::Plan> {
    repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)
}

fn moved_base(repo: &Repo, is_landing: bool) -> Result<()> {
    let moved = ["commit", "--allow-empty", "-qm", "moved"];
    repo.git(&[&["-c", "commit.gpgSign=false"], &moved[..]].concat())?;
    let refusal = repo.land_latest().expect_err("landed on a moved base");
    let why = ["proposals only", "base changed"][usize::from(is_landing)];
    assert!(refusal.to_string().contains(why), "{refusal}");
    assert_eq!(
        repo.state()?.waiting.len(),
        1,
        "lost a fix it could not land"
    );
    repo.git(&["reset", "-q", "--soft", "HEAD^"])?;
    Ok(())
}

fn check_stages(repo: &Repo, checks: usize) -> Result<()> {
    let run = repo.inspect(1, false)?;
    let stages = run["stages"].as_array().context("missing stages")?;
    let last = |action| stages.iter().rfind(|stage| stage["action"] == action);
    let verified = &last("verify").context("never verified")?["meter"]["checks"];
    let ran = verified.as_array().context("missing checks")?;
    let ran = ran.iter().filter(|check| check["phase"] == "check").count();
    assert_eq!(ran, checks, "queued without its whole suite");
    let review = &last("review").context("never reviewed")?["meter"];
    assert!(review["duration_ms"].is_u64(), "the review waited its turn");
    Ok(())
}

fn settle(repo: &Repo, claim: Option<u64>, commit: Option<&str>) -> Result<()> {
    let why = commit.is_none().then_some("The limit is a floor by design");
    if let Some(commit) = commit {
        repo.git(&["merge", "-q", "--ff-only", commit])?;
    }
    let before = repo.state()?.waiting;
    for late in [Some(1), None] {
        let answer = repo.done(1, late, commit, why);
        assert!(answer.is_err(), "an old claim answered for a newer one");
        assert_eq!(repo.state()?.waiting, before);
        assert!(repo.inspect(1, false)?["delivery"].is_null());
    }
    let record = repo.done(1, claim, commit, why)?;
    let outcome = [Outcome::Declined, Outcome::Landed][usize::from(commit.is_some())];
    assert_eq!(record.outcome, outcome);
    assert_eq!(repo.inspect(1, false)?["delivery"]["merged"], json!(commit));
    let known = fixture_text(repo.state_dir.join("simulation.json"))?;
    let landed = commit.is_some_and(|commit| known.contains(commit));
    assert_eq!(landed, commit.is_some(), "the simulator never learns of it");
    allow(repo, commit.is_some(), &["range.ts"])?;
    let plan = plan(repo)?;
    let told = plan.advice.refuted_claims.first();
    assert_eq!(told.and_then(|claim| claim.reason.as_deref()), why);
    Ok(())
}
