use super::queued::{Burst, another, pending};
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Pass,
    MainMoves,
    Fails,
    Gone,
    Refused,
    Forged,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let ways = [
        (Event::Pass, 0),
        (Event::MainMoves, 0),
        (Event::Fails, 0),
        (Event::Gone, 0),
        (Event::Gone, 1),
        (Event::Refused, 0),
        (Event::Refused, 1),
        (Event::Forged, 0),
        (Event::Forged, 1),
    ];
    abreast(&ways, |&(event, index)| {
        waiting(case, event, index).with_context(|| format!("one fix a push, {event:?} at {index}"))
    })
    .map(drop)
}

fn waiting(case: Sample, event: Event, index: usize) -> Result<()> {
    let dir = tempdir()?;
    let (repo, ids) = pending::<3>(dir.path(), case)?;
    let samples = [another(case, "other"), another(case, "third"), case];
    let mut fixes: Vec<_> = ids.into_iter().zip(samples).collect();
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
    run.repo.idle()?;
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
        let Some(next) = run.due()? else {
            assert_eq!(until, None);
            return Ok(());
        };
        if until.is_some() && fixes(&run.repo, false)?.first().copied() == until {
            return Ok(());
        }
        run.step(next)?;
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
            let old = "UPDATE line SET body = json_set(body, '$.verified_tree', NULL)
                WHERE kind = 'approval' AND run = ?1";
            assert_eq!(run.repo.write(old, [id])?, 1);
            let refuse = run.repo.state_dir.join("reject-verify");
            fs::write(&refuse, "1")?;
            while fixes(&run.repo, false)?.first() == Some(&id) {
                run.step(id)?;
            }
            fs::remove_file(refuse)?;
        }
        Event::Forged => {
            let policy = run.repo.state_dir.join("policy.json");
            fs::write(&policy, "{")?;
            assert!(run.step(id).is_err());
            fs::remove_file(policy)?;
            let front = fixes(&run.repo, false)?;
            assert_eq!(
                front.first(),
                Some(&id),
                "blamed the fix for a broken policy"
            );
            let mut found = run.repo.inspect(id, true)?;
            found["evidence"]["candidate"]["proof"]["failure"] = json!("another failure");
            keep(&run.repo, &found)?;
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

pub(super) fn move_main(run: &mut Burst, path: &str, text: &str) -> Result<()> {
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
