use super::queued::{Burst, another, fill, propose};
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Pass,
    MainMoves,
    LeadConflicts,
    LeadGone,
    RiderGone,
    BadProof,
    FailTwice,
    FailAlone,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for event in [
        Event::Pass,
        Event::MainMoves,
        Event::LeadConflicts,
        Event::LeadGone,
        Event::RiderGone,
        Event::BadProof,
        Event::FailTwice,
        Event::FailAlone,
    ] {
        ride(case, event).with_context(|| format!("shared round, {event:?}"))?;
    }
    apart(case).context("fixes that touch the same file")
}

fn start(dir: &Path, case: Sample, more: &[Sample]) -> Result<(Burst, Vec<u64>)> {
    let repo = init(dir, case)?;
    let ready = fill(&repo, more)?;
    fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":2}"#)?;
    let mut ids = vec![];
    for sample in more.iter().chain([&case]) {
        ids.push(propose(&repo, *sample, &ready)?);
    }
    let run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            real: Some(Repo::open(dir)?),
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    assert_eq!(run.repo.state()?.queue.len(), more.len());
    Ok((run, ids))
}

fn settle(run: &mut Burst) -> Result<()> {
    for _ in 0..4 * SETTLE_STEPS_MAX {
        run.repo = Repo::open(&run.repo.root)?;
        assert!(run.repo.recover_workers()?.is_empty());
        let next = run.repo.state()?.deliveries().next().map(|job| job.id);
        let Some(id) = next else {
            return Ok(());
        };
        run.step(id)?;
        if run.repo.base()?.head != run.host.main {
            run.repo.git(&["reset", "--hard", &run.host.main])?;
        }
    }
    bail!("a shared round never settled")
}

fn ride(case: Sample, event: Event) -> Result<()> {
    let dir = tempdir()?;
    let other = another(case, "other");
    let (mut run, ids) = start(dir.path(), case, &[other])?;
    let (lead, rider) = (ids[0], ids[1]);
    let refuse = run.repo.state_dir.join("reject-verify");
    match event {
        Event::LeadGone => move_main(&mut run, other.path, &sound(other))?,
        Event::RiderGone => move_main(&mut run, case.path, &sound(case))?,
        Event::BadProof => fs::write(&refuse, "1")?,
        Event::FailTwice => run.host.failures = 2,
        Event::FailAlone => run.host.failures = 4,
        Event::Pass | Event::MainMoves | Event::LeadConflicts => {}
    }
    for _ in 0..=usize::from(matches!(event, Event::LeadGone | Event::RiderGone)) {
        run.step(lead)?;
    }
    let state = run.repo.state()?;
    assert_eq!(run.host.published.len(), 1, "one push for both");
    assert!(state.queue.is_empty(), "left behind");
    let aboard: Vec<u64> = state.open_fixes().map(|job| job.id).collect();
    assert_eq!(aboard, [rider, lead]);
    match event {
        Event::MainMoves => move_main(&mut run, "notes.md", "someone else was here\n")?,
        Event::LeadConflicts => move_main(&mut run, other.path, "export const gone = 1\n")?,
        Event::BadProof => {
            run.step(lead)?;
            fs::remove_file(refuse)?;
        }
        _ => {}
    }
    settle(&mut run)?;
    let (merges, pushes, checks, blamed) = match event {
        Event::Pass => (1, 1, 1, None),
        Event::MainMoves => (1, 2, 1, None),
        Event::LeadConflicts | Event::LeadGone => (1, 2, 1, Some(lead)),
        Event::RiderGone => (1, 2, 1, Some(rider)),
        Event::BadProof => (2, 3, 3, None),
        Event::FailTwice => (2, 3, 2, None),
        Event::FailAlone => (1, 3, 1, Some(lead)),
    };
    assert_eq!(run.host.merges, merges);
    assert_eq!(run.host.published.len(), pushes);
    assert_eq!(verifier_calls(&run.repo)?, checks);
    let trees = fixture_text(run.repo.state_dir.join("verify-count"))?;
    let landed = run.repo.git(&["rev-parse", "HEAD^{tree}"])?;
    assert_eq!(
        trees.lines().last(),
        Some(landed.as_str()),
        "checked another tree"
    );
    let state = run.repo.state()?;
    state.idle()?;
    let reopened: Vec<u64> = state.proven.iter().map(|bug| bug.id).collect();
    assert_eq!(reopened, Vec::from_iter(blamed));
    for (id, sample) in [(lead, other), (rider, case)] {
        if blamed != Some(id) {
            check_landed(&run, id, sample)?;
        }
    }
    Ok(())
}

fn sound(case: Sample) -> String {
    let name = case.source.trim_start_matches("export const ");
    let name = name.split(' ').next().unwrap_or_default();
    let old = case.source.replace(name, "old");
    assert_ne!(old, case.source);
    format!("{old}export const {name} = (n: number, limit: number) => Math.min(n, limit)\n")
}

fn move_main(run: &mut Burst, path: &str, text: &str) -> Result<()> {
    fs::write(run.repo.root.join(path), text)?;
    run.repo.git(&["add", path])?;
    run.repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "another change",
    ])?;
    assert_ne!(run.host.main, run.repo.base()?.head);
    run.host.main = run.repo.base()?.head;
    Ok(())
}

fn check_landed(run: &Burst, id: u64, sample: Sample) -> Result<()> {
    let trace = run.repo.inspect(id, false)?;
    assert_eq!(trace["delivery"]["outcome"], "landed");
    let merged = trace["delivery"]["merged"].as_str().context("no commit")?;
    let shown = run
        .repo
        .git(&["show", "--format=", "--name-only", merged])?;
    assert_eq!(shown, sample.path, "a commit with another fix in it");
    run.repo
        .git(&["merge-base", "--is-ancestor", merged, &run.host.main])?;
    let text = fixture_text(run.repo.root.join(sample.path))?;
    assert!(text.contains(sample.after), "a later fix undid this one");
    Ok(())
}

fn apart(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let more = [another(case, "other"), another(case, "third")];
    let (mut run, ids) = start(dir.path(), case, &more)?;
    run.step(ids[0])?;
    let state = run.repo.state()?;
    let aboard: Vec<u64> = state
        .deliveries()
        .flat_map(|job| job.members())
        .map(|job| job.id)
        .collect();
    assert_eq!(
        aboard,
        [ids[2], ids[0]],
        "a fix rode with one it depends on"
    );
    assert_eq!(state.queue.len(), 1);
    settle(&mut run)?;
    assert_eq!(run.host.merges, 2);
    for (id, sample) in ids.into_iter().zip(more.into_iter().chain([case])) {
        check_landed(&run, id, sample)?;
    }
    Ok(())
}
