use super::*;

const UPDATES: usize = 60;

pub(super) fn remote_scenario() -> Result<bool> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let origin = init(dir.path(), case)?;
    fs::write(origin.root.join("other.zig"), sample(Runtime::Zig).source)?;
    fs::write(origin.root.join("more.py"), "def more():\n    return 1\n")?;
    origin.git(&["add", "-f", "other.zig", "more.py"])?;
    origin.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "mixed"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    let base = origin.base()?;

    let proposal = select_runtime(repo, case)?;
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
    assert!(repo.land_run(proposal).is_err());
    assert!(repo.base()? == base, "upstream moved");
    fs::write(repo.root.join("pending"), "local")?;
    assert!(repo.refresh().is_err());
    assert!(repo.base()? == base, "dirty refresh");
    fs::remove_file(repo.root.join("pending"))?;
    repo.refresh()?;
    assert!(repo.base()? == origin.base()?);
    assert!(repo.land_run(proposal).is_err(), "refresh or stale guard");
    updated_at_once(&origin, repo)?;
    let checkout = repo.root.clone();
    drop(connected);
    assert!(!checkout.exists(), "temporary clone retained");
    Ok(true)
}

fn updated_at_once(origin: &Repo, repo: &Repo) -> Result<()> {
    for round in 0..UPDATES {
        for file in 0..UPDATES {
            fs::write(origin.root.join(format!("{file}.md")), format!("{round}\n"))?;
        }
        origin.git(&["add", "."])?;
        origin.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "more"])?;
        std::thread::scope(|scope| {
            let two = [(); 2].map(|()| scope.spawn(|| repo.refresh()));
            let mut ends = two.into_iter().map(|one| one.join().expect("stopped"));
            ends.try_for_each(|end| end.with_context(|| format!("update {round}")))
        })?;
        assert!(repo.clean()? && repo.base()? == origin.base()?);
    }
    Ok(())
}

fn select_runtime(repo: &Repo, case: Sample) -> Result<u64> {
    let mut inventory = repo.discover(None)?;
    assert_eq!(inventory.choices.len(), 2, "missed a language");
    assert_eq!(inventory.selection(), case.runtime);
    let zig = |other: &&mut symbiote_engine::Choice| other.runtime == Runtime::Zig;
    let zig = inventory.choices.iter_mut().find(zig);
    zig.context("missed Zig")?.sources += 2;
    assert_eq!(inventory.selection(), Runtime::Zig, "took the smaller part");
    pair::waiting(repo, case)?;
    let test = Some(case.probe.to_owned());
    report(
        repo,
        "a number above the limit comes back",
        Some(case.path),
        test,
    )?;
    let mut ctl = Controller {
        repo,
        options: Options {
            hunts_per_day: 1,
            ..options()
        },
        emit: &mut |_| {},
    };
    let mut team = script(case)?;
    team.model.calls = 1;
    let record = ctl.round(&mut team)?.context("expected remote round")?;
    assert!(record.outcome == Outcome::Ready);
    Ok(record.ticket.id)
}
