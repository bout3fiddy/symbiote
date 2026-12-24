use super::queued::{Burst, another, fill, propose};
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Pass,
    MainMoves,
    Fails,
    Gone,
    Refused,
    Forged,
    Crash,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for event in [Event::Pass, Event::MainMoves, Event::Fails] {
        waiting(case, event, 0).with_context(|| format!("one fix a push, {event:?}"))?;
    }
    for event in [Event::Gone, Event::Refused, Event::Forged, Event::Crash] {
        for index in 0..2 {
            waiting(case, event, index).with_context(|| format!("{event:?} at {index}"))?;
        }
    }
    Ok(())
}

fn waiting(case: Sample, event: Event, index: usize) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let samples = [another(case, "other"), another(case, "third"), case];
    let ready = fill(&repo, &samples[..2])?;
    let mut fixes = vec![];
    for sample in samples {
        fixes.push((propose(&repo, sample, &ready)?, sample));
    }
    let mut run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            real: Some(Repo::open(dir.path())?),
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    let (id, sample) = fixes[index];
    settle(&mut run, Some(id))?;
    strike(&mut run, event, id, sample)?;
    settle(&mut run, None)?;
    if !matches!(event, Event::Pass | Event::MainMoves) {
        fixes.remove(index);
        let trace = run.repo.inspect(id, false)?;
        assert_ne!(trace["delivery"]["outcome"], "landed");
    }
    assert_eq!(run.host.merges as usize, fixes.len(), "held another fix up");
    let state = run.repo.state()?;
    state.idle()?;
    let reopened = open_bugs(&run.repo, true)?;
    let hit = &run.repo.inspect(id, false)?["run"]["bug"];
    assert_eq!(reopened.len(), samples.len() - fixes.len());
    assert!(reopened.iter().all(|bug| *hit == bug.id));
    let landed = fixes
        .iter()
        .map(|(id, sample)| check_landed(&run, *id, *sample));
    let landed = landed.collect::<Result<std::collections::BTreeSet<_>>>()?;
    assert_eq!(landed.len(), fixes.len(), "two fixes in one push");
    Ok(())
}

fn settle(run: &mut Burst, until: Option<u64>) -> Result<()> {
    for _ in 0..4 * SETTLE_STEPS_MAX {
        run.repo = Repo::open(&run.repo.root)?;
        assert!(run.repo.recover_workers()?.is_empty());
        let state = run.repo.state()?;
        let Some(next) = state.deliveries().next() else {
            assert_eq!(until, None);
            return Ok(());
        };
        if until.is_some() && state.delivery.as_ref().map(|job| job.id) == until {
            return Ok(());
        }
        run.step(next.id)?;
        if run.repo.base()?.head != run.host.main {
            run.repo.git(&["reset", "--hard", &run.host.main])?;
        }
    }
    bail!("the waiting fixes never settled")
}

fn strike(run: &mut Burst, event: Event, id: u64, sample: Sample) -> Result<()> {
    match event {
        Event::Pass => {}
        Event::MainMoves => move_main(run, "notes.md", "someone else was here\n")?,
        Event::Fails => run.host.failures = 2,
        Event::Gone => move_main(run, sample.path, &sound(sample))?,
        Event::Refused => {
            let refuse = run.repo.state_dir.join("reject-verify");
            fs::write(&refuse, "1")?;
            while run.repo.state()?.delivery.is_some_and(|job| job.id == id) {
                run.step(id)?;
            }
            fs::remove_file(refuse)?;
        }
        Event::Forged => {
            let policy = run.repo.state_dir.join("policy.json");
            fs::write(&policy, "{")?;
            assert!(run.step(id).is_err());
            fs::remove_file(policy)?;
            let front = run.repo.state()?.delivery.map(|job| job.id);
            assert_eq!(front, Some(id), "blamed the fix for a broken policy");
            let mut found = run.repo.inspect(id, true)?;
            found["evidence"]["candidate"]["proof"]["failure"] = json!("another failure");
            keep(&run.repo, &found)?;
        }
        Event::Crash => {
            move_main(run, "notes.md", "someone else was here\n")?;
            let before = run.repo.state()?;
            run.step(id)?;
            run.repo.save(&before)?;
            run.host.branch = None;
        }
    }
    Ok(())
}

fn sound(case: Sample) -> String {
    let name = case
        .source
        .split("export const ")
        .last()
        .unwrap_or_default();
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

fn check_landed(run: &Burst, id: u64, sample: Sample) -> Result<String> {
    let trace = run.repo.inspect(id, false)?;
    assert_eq!(trace["delivery"]["outcome"], "landed");
    let merged = trace["delivery"]["merged"].as_str().context("no commit")?;
    let shown = ["show", "--format=", "--name-only", merged];
    let shown = run.repo.git(&shown)?;
    assert_eq!(shown, sample.path, "a commit with another fix in it");
    let back = ["merge-base", "--is-ancestor", merged, &run.host.main];
    run.repo.git(&back)?;
    let text = fixture_text(run.repo.root.join(sample.path))?;
    assert!(text.contains(sample.after), "a later fix undid this one");
    Ok(merged.to_owned())
}
