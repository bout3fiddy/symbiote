use super::*;

#[cfg(unix)]
pub(super) fn consultation() -> Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let agent = repo.state_dir.join("agent");
    fs::create_dir_all(&repo.state_dir)?;
    let template = include_str!("../../../../examples/hold");
    let mut replies = 0;
    for (decision, expected) in [
        ("hold", Outcome::Ready),
        ("decline", Outcome::Declined),
        ("land", Outcome::Landed),
    ] {
        if replies > 0 {
            repo.git(&[
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "next revision",
            ])?;
        }
        let adapter = template.replace("\"hold\"", &format!("\"{decision}\""));
        fs::write(&agent, adapter)?;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
        let mut events = vec![];
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                agent: Some(&agent),
                day: 7,
                rounds_per_day: 4,
                auto_land: true,
                ..options()
            },
            emit: &mut |event| {
                if let Event::Dispatch { action, .. } = event {
                    events.push(action);
                }
            },
        };
        let record = controller
            .round(&mut script(case)?)?
            .context("expected a proposal")?;
        assert!(record.outcome == expected, "incorrect agent decision");
        assert!(events.contains(&Action::Consult), "agent skipped");
        assert!(
            !events.contains(&Action::Baseline),
            "unexpected upfront baseline"
        );
        let commit = record.ticket.proposal.context("missing proposal")?.commit;
        assert!(
            (repo.base()?.head == commit) == (expected == Outcome::Landed),
            "unexpected merge"
        );
        if replies == 0 {
            check_duplicate(&repo, case, &commit)?;
        }
        replies += 1;
    }
    Ok(replies)
}

#[cfg(unix)]
fn check_duplicate(repo: &Repo, case: Sample, commit: &str) -> Result<()> {
    let mut other = script(case)?;
    let mut duplicate = Controller {
        repo,
        options: Options {
            day: 7,
            rounds_per_day: 4,
            auto_land: true,
            ..options()
        },
        emit: &mut |_| {},
    };
    let replay = duplicate.round(&mut other)?.context("missing duplicate")?;
    assert!(replay.outcome == Outcome::Duplicate);
    assert!(other.model.calls == 1);
    assert!(
        repo.base()?.head != commit,
        "duplicate proposal bypassed hold"
    );
    assert!(
        repo.inbox(8)?["items"]
            .as_array()
            .is_some_and(|v| v.len() == 1),
        "lost held proposal"
    );

    Ok(())
}

pub(super) fn own_code() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    for manifest in ["", "crates/engine", "crates/providers"] {
        let owner = dir.path().join(manifest);
        fs::create_dir_all(&owner)?;
        fs::write(owner.join("Cargo.toml"), "symbiote-engine = {}\n")?;
    }
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "own code"])?;
    let mut workers = script(case)?;
    let mut round = |auto_land| {
        let options = Options {
            runtime: Some(Runtime::Python),
            auto_land,
            ..options()
        };
        let mut controller = Controller {
            repo: &repo,
            options,
            emit: &mut |_| {},
        };
        controller.round(&mut workers)
    };
    assert!(round(true).is_err(), "allowed to land its own code");
    let record = round(false)?.context("refused its own code")?;
    assert_eq!(record.outcome, Outcome::Ready);
    let landed = repo.land_run(record.ticket.id);
    assert!(landed.is_err(), "landed its own code");
    assert_eq!(repo.base()?, record.ticket.base);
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
            rounds_per_day: 2,
            auto_land: true,
            ..options()
        },
        emit: &mut emit,
    };
    let cut = ctl.round(&mut Cut)?.context("missing interrupted record")?;
    assert!(cut.outcome == Outcome::Interrupted);
    assert!(
        repo.state()?.active.is_none(),
        "worker failure stranded intent"
    );
    assert!(repo.acknowledge(1).is_err(), "repeated acknowledgement");
    fs::write(root.join(".env"), "fixture")?;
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
    fs::remove_file(root.join(".env"))?;
    repo.git(&["switch", "-qc", "other"])?;
    assert!(repo.land_run(2).is_err());
    assert!(repo.base()?.head == base.head, "stale landing");
    assert!(
        repo.state()?.active.is_none(),
        "stale decision blocked the queue"
    );
    repo.git(&["switch", "-q", "main"])?;

    Ok(actions)
}

pub(super) fn check_handoff(case: Sample) -> Result<()> {
    let queued = tempdir()?;
    let checkout = init(queued.path(), case)?;
    let mut automatic = Controller {
        repo: &checkout,
        options: Options {
            github: Some(crate::delivery::preflight(&checkout)?),
            rounds_per_day: 1,
            ..options()
        },
        emit: &mut |_| {},
    };
    automatic.round(&mut script(case)?)?;
    let recovered = Repo::open(queued.path())?;
    assert!(recovered.state()?.delivery.is_some_and(|d| d.id == 1));
    assert!(recovered.land_run(1).is_err(), "lost automatic handoff");
    recovered.withdraw(1)?;

    Ok(())
}

pub(super) fn confirm_landing(repo: &Repo, case: Sample) -> Result<()> {
    let root = &repo.root;
    let landed = repo.land_run(2)?;
    assert!(landed.outcome == Outcome::Landed);
    assert!(repo.clean()?, "landing failed");
    assert!(
        fixture_text(root.join(case.path))? == case.source.replace(case.before, case.after),
        "bad patch"
    );
    assert!(repo.land_run(2).is_err(), "duplicate landing");
    assert!(repo.inspect(1, false)?["stages"][0]["result"] == "error");
    assert!(
        repo.report(2)?["worker_errors"] == 1,
        "lost interruption detail"
    );

    Ok(())
}
