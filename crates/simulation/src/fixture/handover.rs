use super::*;
use crate::fuse::{self, Cut, SAVES_MAX};
use std::path::PathBuf;
use symbiote_core::accept::LEASE_MS;
use symbiote_engine::{line::Progress, now_ms};

const TYPED: &str =
    r#"{"packageManager":"bun@1.3.5","scripts":{"typecheck":"true","test":"bun test"}}"#;
const UNTYPED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#;

pub(super) fn replay() -> Result<()> {
    let lives = [(true, 2, TYPED), (false, 1, UNTYPED)];
    abreast(&lives, |&(is_merged, checks, metadata)| {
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
        pair::waiting(&repo, case)?;
        let mut team = Team {
            model: rebase::gates::Limited(script::Script::new(case), false),
            sandbox: Disposable::new(case)?,
        };
        let run = controller.round(&mut team)?;
        let run = run.context("missing run")?;
        assert_eq!(run.outcome, Outcome::Ready);
        let id = run.ticket.id;
        let again = controller.round(&mut script(case)?)?;
        assert!(again.is_none(), "hunted in a file whose fix waits");
        assert_eq!(repo.approvals()?.len(), 1);
        let fix = repo.next(1)?;
        let fix = fix.context("a finished fix was not handed out")?;
        assert_eq!(fix["id"], id);
        check_stages(&repo, id, checks)?;
        assert_eq!(fix["proof"]["claim"]["probe"], case.probe);
        assert!(repo.next(LEASE_MS)?.is_none(), "handed out twice");
        let mut again = repo
            .next(1 + LEASE_MS)?
            .context("an abandoned fix is stuck")?;
        assert_eq!((&fix["claim"], &again["claim"]), (&json!(1), &json!(2)));
        again["claim"] = json!(1);
        assert_eq!(again, fix, "handed out another fix");
        let commit = fix["proposal"]["commit"].as_str();
        assert!(commit.is_some());
        moved_base(&repo, is_merged)?;
        let now = Some(2);
        assert!(
            repo.done(id, now, commit, None).is_err(),
            "counted before it was merged"
        );
        assert!(
            repo.done(id, now, None, Some(" ")).is_err(),
            "turned down without a reason"
        );
        settle(&repo, id, now, commit.filter(|_| is_merged))?;
        assert!(repo.approvals()?.is_empty());
        assert!(repo.done(id, now, commit, None).is_err(), "answered twice");
        Ok(())
    })?;
    local()
}

fn local() -> Result<()> {
    landed_once()?;
    for during in ["clean", "smudge"] {
        raced(during).with_context(|| format!("a decline during {during}"))?;
    }
    for is_moved in [false, true] {
        cut_short(is_moved).with_context(|| format!("cut short, moved: {is_moved}"))?;
    }
    Ok(())
}

fn proposed(root: &Path) -> Result<(Repo, u64, String)> {
    let case = sample(Runtime::Python);
    let repo = init(root, case)?;
    pair::waiting(&repo, case)?;
    let run = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    }
    .round(&mut Team {
        model: rebase::gates::Limited(script::Script::new(case), false),
        sandbox: Disposable::new(case)?,
    })?
    .context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let fix = run.ticket.proposal.context("missing proposal")?;
    Ok((repo, run.ticket.id, fix.commit))
}

fn raced(during: &str) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, commit) = proposed(dir.path())?;
    let (root, base) = (repo.root.display(), repo.base()?.head);
    let answer = repo.state_dir.join("answer");
    let running = PathBuf::from(format!("/proc/{}/exe", std::process::id()));
    let symbiote = if running.exists() {
        running
    } else {
        std::env::current_exe()?
    };
    let decline = format!(
        "('{}' done {id} '{root}' --declined no >/dev/null </dev/null && echo declined) \
            >>'{}' 2>&1; cat",
        symbiote.display(),
        answer.display()
    );
    repo.git(&["config", &format!("filter.meanwhile.{during}"), &decline])?;
    let source = repo.root.join(sample(Runtime::Python).path);
    fs::create_dir(repo.root.join(".git/info"))?;
    fs::write(
        repo.root.join(".git/info/attributes"),
        "* filter=meanwhile\n",
    )?;
    fs::write(&source, fixture_text(&source)?)?;
    let landed = repo.land_run(id);
    let first = fixture_text(&answer)?;
    let is_declined = first.starts_with("declined");
    assert!(is_declined || first.contains("is not waiting"), "{first}");
    assert_eq!(landed.is_err(), is_declined, "both won");
    assert_eq!(is_declined, during == "clean");
    let (head, outcome) = if is_declined {
        (base, "declined")
    } else {
        (commit, "landed")
    };
    assert_eq!(repo.base()?.head, head, "a lost handover moved the branch");
    assert_eq!(repo.inspect(id, false)?["outcome"], outcome);
    assert!(repo.clean()? && repo.approvals()?.is_empty());
    Ok(())
}

fn cut_short(is_moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, commit) = proposed(dir.path())?;
    let (store, base) = (repo.store(), repo.base()?.head);
    let taken = repo.root.join(".git/index.lock");
    if !is_moved {
        fs::write(&taken, "")?;
        assert!(repo.land_run(id).is_err());
        assert_eq!(repo.approvals()?[0].state, Progress::Waiting);
    }
    fuse::light(&store, &["run", "line"], Cut::AtSave)?;
    fuse::refuel(&store, 1)?;
    assert!(repo.land_run(id).is_err(), "outlived its last save");
    fuse::refuel(&store, SAVES_MAX)?;
    let head = [&base, &commit][usize::from(is_moved)];
    assert_eq!(repo.base()?.head, *head);
    assert_eq!(repo.approvals()?[0].state, Progress::Taken);
    assert!(repo.next(now_ms()?)?.is_none(), "handed out a taken fix");
    assert!(repo.done(id, None, None, Some("no")).is_err());
    assert!(repo.recover_workers()?.is_empty());
    if !is_moved {
        assert_eq!(repo.inspect(id, false)?["outcome"], "ready");
        fs::remove_file(&taken)?;
        repo.land_run(id)?;
    }
    assert_eq!(repo.base()?.head, commit);
    assert_eq!(repo.inspect(id, false)?["outcome"], "landed");
    assert!(repo.clean()? && repo.approvals()?.is_empty());
    Ok(())
}

fn landed_once() -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, commit) = proposed(dir.path())?;
    repo.git(&["merge", "-q", "--ff-only", &commit])?;
    let landed = std::thread::scope(|scope| {
        let both = [0, 1].map(|_| scope.spawn(|| repo.land_run(id).is_ok()));
        both.map(|one| one.join().expect("landed twice"))
    });
    assert_ne!(landed[0], landed[1], "one fix lands once");
    assert!(repo.approvals()?.is_empty());
    assert_eq!(repo.inspect(id, false)?["outcome"], "landed");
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

fn moved_base(repo: &Repo, is_landing: bool) -> Result<()> {
    let moved = ["commit", "--allow-empty", "-qm", "moved"];
    repo.git(&[&["-c", "commit.gpgSign=false"], &moved[..]].concat())?;
    let refusal = repo.land_latest().expect_err("landed on a moved base");
    let why = ["proposals only", "base changed"][usize::from(is_landing)];
    assert!(refusal.to_string().contains(why), "{refusal}");
    assert_eq!(repo.approvals()?.len(), 1, "lost a fix it could not land");
    repo.git(&["reset", "-q", "--soft", "HEAD^"])?;
    Ok(())
}

fn check_stages(repo: &Repo, id: u64, checks: usize) -> Result<()> {
    let run = repo.inspect(id, false)?;
    let stages = run["stages"].as_array().context("missing stages")?;
    let last = |action| stages.iter().rfind(|stage| stage["action"] == action);
    let verified = &last("verify").context("never verified")?["meter"]["checks"];
    let ran = verified.as_array().context("missing checks")?;
    let ran = ran.iter().filter(|check| check["phase"] == "check").count();
    assert_eq!(ran, checks, "queued without its whole suite");
    last("review").context("never reviewed")?;
    Ok(())
}

fn settle(repo: &Repo, id: u64, claim: Option<u32>, commit: Option<&str>) -> Result<()> {
    let why = commit.is_none().then_some("The limit is a floor by design");
    if let Some(commit) = commit {
        repo.git(&["merge", "-q", "--ff-only", commit])?;
    }
    let before = repo.approvals()?;
    for late in [Some(1), None] {
        let answer = repo.done(id, late, commit, why);
        assert!(answer.is_err(), "an old claim answered for a newer one");
        assert_eq!(repo.approvals()?, before);
        assert!(repo.inspect(id, false)?["delivery"].is_null());
    }
    let record = repo.done(id, claim, commit, why)?;
    let outcome = [Outcome::Declined, Outcome::Landed][usize::from(commit.is_some())];
    assert_eq!(record.outcome, outcome);
    assert_eq!(
        repo.inspect(id, false)?["delivery"]["merged"],
        json!(commit)
    );
    let merged: Vec<_> = commit.map(str::to_owned).into_iter().collect();
    assert_eq!(
        repo.good_merges()?,
        merged,
        "the simulator never learns of it"
    );
    allow(repo, commit.is_some(), &["range.ts"])?;
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
    let told = plan.advice.refuted_claims.first();
    assert_eq!(told.and_then(|claim| claim.reason.as_deref()), why);
    let known = wrong(repo)?;
    refuse(repo, before[0].id, "It breaks the floor.", false)?;
    let [repair, review] = wrong(repo)?;
    let is_new = [repair - known[0], review - known[1]];
    assert_eq!((known, is_new), ([1.0, 0.0], [1.0, 2.0]), "a person's word");
    Ok(())
}

fn wrong(repo: &Repo) -> Result<[f64; 2]> {
    let jobs = &repo.report(8)?["standings"];
    let tries = |job: &str| {
        let models = jobs[job].as_object().into_iter().flatten();
        let tries = models.filter_map(|(_, tally)| tally["unsound"]["tries"].as_f64());
        tries.sum::<f64>().round()
    };
    assert!(jobs.is_object());
    Ok(["repair", "review"].map(tries))
}
