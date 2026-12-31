use super::*;

pub(super) fn own_code() -> Result<()> {
    let dir = tempdir()?;
    let case = Sample {
        path: "clamp/__init__.py",
        manifest: "__init__.py",
        metadata: "",
        ..sample(Runtime::Python)
    };
    let repo = init(dir.path(), case)?;
    for manifest in ["", "crates/engine", "crates/providers"] {
        let owner = dir.path().join(manifest);
        fs::create_dir_all(&owner)?;
        fs::write(owner.join("Cargo.toml"), "symbiote-engine = {}\n")?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "own code"])?;
    pair::waiting(&repo, case)?;
    let mut workers = script(case)?;
    let options = Options {
        runtime: Some(Runtime::Python),
        ..options()
    };
    let mut controller = Controller {
        repo: &repo,
        options,
        emit: &mut |_| {},
    };
    let record = controller.round(&mut workers)?;
    let record = record.context("refused its own code")?;
    assert_eq!(record.outcome, Outcome::Ready);
    assert_eq!(record.ticket.target, case.path);
    let landed = repo.land_run(record.ticket.id);
    assert!(landed.is_err(), "landed its own code");
    assert_eq!(repo.base()?, record.ticket.base);
    intent::commit(
        &repo,
        "tests/test_clamp.py",
        Some("def test_limit(): pass\n"),
    )?;
    let plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    assert_eq!(plan.targets, 1);
    assert_eq!(plan.target, case.path);
    Ok(())
}

pub(super) fn propose_dirty(repo: &Repo, case: Sample) -> Result<Vec<Action>> {
    let root = &repo.root;
    let base = repo.base()?;
    let mut actions = vec![];
    let mut emit = |event| {
        if let Event::Dispatch { action, .. } = event {
            actions.push(action)
        }
    };
    let mut ctl = Controller {
        repo,
        options: Options {
            hunts_per_day: 2,
            ..options()
        },
        emit: &mut emit,
    };
    let cut = ctl.round(&mut Cut)?.context("missing interrupted record")?;
    assert!(cut.outcome == Outcome::Interrupted);
    assert!(repo.working()?.is_empty(), "a failed worker stays");
    assert!(repo.unfinished()?.is_empty(), "a failed hunt goes on");
    fs::write(root.join(".env"), "fixture")?;
    pair::waiting(repo, case)?;
    let mut workers = script(case)?;
    let record = ctl.round(&mut workers)?.context("missing round")?;
    assert!(
        record.outcome == Outcome::Ready,
        "expected a branch, got {:?}",
        record.outcome
    );
    assert!(ctl.round(&mut workers)?.is_none(), "budget overflow");
    assert!(repo.base()? == base);
    assert!(workers.model.calls == 5, "dirty checkout modified");
    let id = record.ticket.id;
    assert!(repo.land_run(id).is_err(), "landed over unsaved work");
    fs::remove_file(root.join(".env"))?;
    repo.git(&["switch", "-qc", "other"])?;
    assert!(repo.land_run(id).is_err());
    assert!(repo.base()?.head == base.head, "stale landing");
    assert_eq!(repo.approvals()?[0].run, Some(id), "lost a waiting fix");
    repo.git(&["switch", "-q", "main"])?;

    Ok(actions)
}

pub(super) fn check_handoff(case: Sample) -> Result<()> {
    let queued = tempdir()?;
    let checkout = init(queued.path(), case)?;
    crate::delivery::preflight(&checkout)?;
    let mut automatic = Controller {
        repo: &checkout,
        options: Options {
            hunts_per_day: 1,
            ..options()
        },
        emit: &mut |_| {},
    };
    pair::waiting(&checkout, case)?;
    automatic.round(&mut script(case)?)?;
    let recovered = Repo::open(queued.path())?;
    let [id] = fixes(&recovered, false)?[..] else {
        bail!("not one fix")
    };
    assert!(recovered.land_run(id).is_err(), "lost automatic handoff");
    let fix = recovered.approvals()?[0].id;
    assert_eq!(
        refuse(&recovered, fix, "It is too wide.", false)?.outcome,
        Some(Outcome::Rejected)
    );

    Ok(())
}

pub(super) fn confirm_landing(repo: &Repo, case: Sample) -> Result<()> {
    let root = &repo.root;
    let id = repo.last_run()?;
    let landed = repo.land_run(id)?;
    assert!(landed.outcome == Outcome::Landed);
    assert!(repo.clean()?, "landing failed");
    assert!(
        fixture_text(root.join(case.path))? == case.source.replace(case.before, case.after),
        "bad patch"
    );
    assert!(repo.land_run(id).is_err(), "duplicate landing");
    assert!(repo.inspect(1, false)?["stages"][0]["result"] == "error");
    assert!(
        repo.report(4)?["worker_errors"] == 1,
        "lost interruption detail"
    );

    Ok(())
}
