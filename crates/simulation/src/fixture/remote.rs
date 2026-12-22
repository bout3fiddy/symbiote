use super::*;

pub(super) fn remote_scenario() -> Result<bool> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let origin = init(dir.path(), case)?;
    fs::write(origin.root.join("other.zig"), sample(Runtime::Zig).source)?;
    origin.git(&["add", "-f", "other.zig"])?;
    origin.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "mixed"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    let base = origin.base()?;

    select_runtime(repo, case)?;
    assert!(origin.base()? == base);
    assert!(
        origin.git(&["branch", "--list", "symbiote/*"])?.is_empty(),
        "changed remote"
    );
    origin.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "advance",
    ])?;
    assert!(repo.land_run(1).is_err());
    assert!(repo.base()? == base, "upstream moved");
    fs::write(repo.root.join("pending"), "local")?;
    assert!(repo.refresh().is_err());
    assert!(repo.base()? == base, "dirty refresh");
    fs::remove_file(repo.root.join("pending"))?;
    repo.refresh()?;
    assert!(repo.base()? == origin.base()?);
    assert!(repo.land_run(1).is_err(), "refresh or stale guard");
    let checkout = repo.root.clone();
    drop(connected);
    assert!(!checkout.exists(), "temporary clone retained");
    Ok(true)
}

fn select_runtime(repo: &Repo, case: Sample) -> Result<()> {
    let inventory = repo.discover(None)?;
    assert!(
        inventory.selection(&repo.state()?).is_none(),
        "ambiguous runtime"
    );
    let mut invalid = script(sample(Runtime::Go))?;
    assert!(
        invalid
            .choose(&inventory.choices, &mut Default::default())
            .is_err(),
        "unexpected runtime accepted"
    );
    let mut events = vec![];
    let mut ctl = Controller {
        repo,
        options: Options {
            rounds_per_day: 1,
            ..options()
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                events.push(action)
            }
        },
    };
    let record = ctl
        .round(&mut script(case)?)?
        .context("expected remote round")?;
    assert!(record.outcome == Outcome::Ready);
    assert!(
        events.first() == Some(&Action::Discover),
        "selection failed"
    );
    assert!(
        inventory.selection(&repo.state()?) == Some(Runtime::Python),
        "selection cache"
    );

    Ok(())
}
