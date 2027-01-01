use super::alone::move_main;
use super::queued::{Burst, pending};
use super::*;
use symbiote_core::accept::Phase;
use symbiote_engine::now_ms;

const SOON_MS: u64 = 6_000;
const LATER_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Before {
    Passes,
    Runs,
    Cancelled,
    Ours,
    Failed,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let all = [
        |case| by_hand(case).context("a fix approved by hand"),
        |case| at_once(case).context("two fixes at once"),
        |case| failed(case, false).context("a fix that fails its check"),
        |case| failed(case, true).context("a fix that fails its check again"),
        |case| outrun(case, Before::Passes).context("fails while main moves"),
        |case| outrun(case, Before::Runs).context("fails while main runs"),
        |case| outrun(case, Before::Cancelled).context("fails while main is cancelled"),
        |case| outrun(case, Before::Ours).context("fails while main moves with its own fix"),
        |case| outrun(case, Before::Failed).context("fails with main while main moves"),
        |case| resting(case).context("a fix that rests"),
        |case| away(case).context("a fix that can't go on"),
        |case| paused(case).context("a fix that waits for the end of a pause"),
        |case| red_main(case).context("fixes on a red main"),
    ];
    let all: [fn(Sample) -> Result<()>; 13] = all;
    abreast(&all, |part| part(case)).map(drop)
}

pub(super) fn two(root: &Path, case: Sample) -> Result<(Burst, [u64; 2])> {
    burst(pending(root, case)?, case)
}

pub(super) fn grouped(root: &Path, case: Sample) -> Result<(Burst, [u64; 2])> {
    burst(grouped_queue(root, case)?, case)
}

pub(super) fn grouped_queue<const N: usize>(root: &Path, case: Sample) -> Result<(Repo, [u64; N])> {
    queued::prepare(root, case, "grouped", |repo, sample| {
        pair::waiting(repo, sample)?;
        let run = intent::controller(repo, &mut |_| {}).round(&mut script(sample)?)?;
        let run = run.context("missing candidate")?;
        assert_eq!(run.outcome, Outcome::Ready);
        assert_eq!(fixes(repo, false)?.last(), Some(&run.ticket.id));
        Ok(run.ticket.id)
    })
}

fn burst((repo, [first, second]): (Repo, [u64; 2]), case: Sample) -> Result<(Burst, [u64; 2])> {
    let run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    assert_eq!(fixes(&run.repo, false)?, [first, second]);
    Ok((run, [first, second]))
}

fn due(repo: &Repo, wait_ms: u64) -> Result<Option<u64>> {
    repo.due_delivery(now_ms()? + wait_ms, &|_| false)
}

impl Burst {
    pub(super) fn due(&self) -> Result<Option<u64>> {
        due(&self.repo, LATER_MS)
    }
}

fn by_hand(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    counted_preflight(&repo)?;
    let policy = repo.state_dir.join("github.json");
    let kept = fixture_text(&policy)?;
    fs::remove_file(&policy)?;
    pair::waiting(&repo, case)?;
    let run = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    }
    .round(&mut script(case)?)?
    .context("missing candidate")?;
    let id = run.ticket.id;
    let given = repo.next(now_ms()?)?.context("nothing to hand out")?;
    fs::write(&policy, kept)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let early = repo.accept(id, || Ok(&mut host));
    assert!(
        early.is_err() && repo.deliveries()?.is_empty(),
        "taken from an agent"
    );
    let expired = "UPDATE line SET after_ms = 1 WHERE kind = 'approval'";
    assert_eq!(repo.write(expired, [])?, 1);
    let mut told = repo.accept(id, || Ok(&mut host))?;
    let claim = given["claim"].as_u64().context("missing claim")?;
    let late = repo.done(id, Some(claim.try_into()?), None, Some("no"));
    assert!(late.is_err(), "an agent ended a fix on its way to GitHub");
    assert_eq!(fixes(&repo, false)?, [id]);
    for _ in 0..2 {
        assert!(told["pending"].is_object());
        told = repo.accept(id, || Ok(&mut host))?;
    }
    assert_eq!(told["outcome"], "landed");
    assert_eq!((host.merges, host.published.len()), (1, 1));
    let ended = "SELECT json_array(state, outcome) FROM line WHERE kind = 'approval'";
    let ended = repo.read::<Value>(ended, [])?;
    assert_eq!(ended, [json!(["done", "landed"])]);
    Ok(())
}

fn at_once(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    let (repo, host) = (&run.repo, &mut run.host);
    repo.accept(first, || {
        let other = repo.accept(first, || -> Result<&mut MemHost> {
            bail!("asked GitHub about one fix twice at once")
        });
        let refused = other.err().context("one fix twice at once")?;
        assert!(!format!("{refused:#}").contains("asked"), "{refused:#}");
        Ok(host)
    })?;
    assert_eq!(due(&run.repo, 0)?, Some(second), "no turn beside the first");
    assert_eq!(due(&run.repo, SOON_MS)?, Some(first));
    both_land(&mut run, [first, second])
}

fn both_land(run: &mut Burst, ids: [u64; 2]) -> Result<()> {
    for _ in 0..4 * SETTLE_STEPS_MAX {
        let Some(id) = run.due()? else {
            break;
        };
        run.step(id)?;
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    }
    assert!(run.repo.approvals()?.is_empty(), "left a fix behind");
    assert_eq!(run.host.merges, 2);
    for id in ids {
        assert_eq!(run.repo.inspect(id, false)?["outcome"], "landed");
    }
    Ok(())
}

fn failed(case: Sample, again: bool) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    run.step(first)?;
    run.host.failures = 1;
    fuse::light(&run.repo.store(), &crash::TABLES, Cut::AtSave)?;
    fuse::refuel(&run.repo.store(), 1)?;
    assert!(run.step(first).is_err(), "outlived its last save");
    assert!(run.host.branch.is_some(), "lost its branch too early");
    fuse::refuel(&run.repo.store(), SAVES_MAX)?;
    assert!(run.repo.recover_workers()?.is_empty());
    assert_eq!(run.step(first)?["pending"]["tries"], 1);
    assert!(run.host.branch.is_none(), "left its branch behind");
    assert_eq!(due(&run.repo, 0)?, Some(second), "held up the line");
    assert_eq!(
        due(&run.repo, LATER_MS)?,
        Some(second),
        "a retry went under an untouched fix"
    );
    run.host.failures = 0;
    run.step(second)?;
    if again {
        fails_unnamed(&mut run, [first, second])?;
    }
    both_land(&mut run, [first, second])?;
    let flaky = run.repo.flaky()?;
    assert!(flaky.is_empty(), "what another fix mended is called flaky");
    Ok(())
}

fn outrun(case: Sample, before: Before) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    let shared = vec![("integration", "(fail) short lines")];
    run.host.main_running = matches!(before, Before::Runs | Before::Ours);
    if before == Before::Failed {
        run.host.red = true;
        run.host
            .faults
            .insert(run.host.main.clone(), shared.clone());
    }
    while before == Before::Ours && run.host.merges == 0 {
        run.step(second)?;
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    }
    fuse::light(&run.repo.store(), &crash::TABLES, Cut::AtSave)?;
    let (mut last, mut moves) = (Value::Null, 0);
    for _ in 0..SETTLE_STEPS_MAX {
        last = run.step(first)?;
        if last.get("outcome").is_some() {
            break;
        }
        let Some(head) = last["pending"]["phase"]["checking"].as_str() else {
            continue;
        };
        run.host.told.insert(head.to_owned(), Gate::Failed);
        if before == Before::Failed {
            run.host.faults.insert(head.to_owned(), shared.clone());
        }
        if moves == 3 {
            continue;
        }
        moves += 1;
        move_main(&mut run, "notes.txt", &format!("note {moves}"))?;
        if before == Before::Cancelled {
            run.host.told.insert(run.host.main.clone(), Gate::Missing);
        } else if before == Before::Failed {
            run.host
                .faults
                .insert(run.host.main.clone(), shared.clone());
        }
        if before == Before::Passes && moves == 2 {
            fuse::refuel(&run.repo.store(), 1)?;
            assert!(run.step(first).is_err(), "outlived its last save");
            assert!(run.host.branch.is_some(), "lost its branch too early");
            fuse::refuel(&run.repo.store(), SAVES_MAX)?;
            assert!(run.repo.recover_workers()?.is_empty());
        }
    }
    let (ends, checks) = match before {
        Before::Passes | Before::Cancelled | Before::Runs => (None, (2, 2)),
        Before::Ours => (None, (2, 3)),
        Before::Failed => (Some(0), (3, 4)),
    };
    assert_eq!((moves, run.host.published.len()), checks, "{last}");
    if let Some(tries) = ends {
        assert_eq!(last["pending"]["tries"], tries, "{last}");
    } else {
        assert_eq!(last["outcome"], "rejected");
        assert!(run.host.branch.is_none(), "left its branch behind");
        assert_eq!(open_bugs(&run.repo, true)?.len(), 1, "gave the bug up");
    }
    let flaky = run.repo.flaky()?;
    assert!(flaky.is_empty(), "never passed and called flaky");
    Ok(())
}

fn fails_unnamed(run: &mut Burst, [first, second]: [u64; 2]) -> Result<()> {
    run.step(second)?;
    run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    assert_eq!(run.host.merges, 1);
    run.host.real = Some(Repo::open(&run.repo.root)?);
    run.host.lost_writes = 2;
    let mut head = None;
    for _ in 0..SETTLE_STEPS_MAX {
        let Ok(next) = run.step(first) else {
            run.host.lost_writes = 0;
            waited(&run.repo)?;
            continue;
        };
        head = next["pending"]["phase"]["checking"]
            .as_str()
            .map(str::to_owned);
        if head.is_some() {
            break;
        }
    }
    assert_eq!(run.host.lost_writes, 0, "never lost its branch");
    let head = head.context("never checked on the new base")?;
    run.host.told.insert(head, Gate::Failed);
    run.host.naming = Naming::Nothing;
    assert_eq!(run.step(first)?["pending"]["tries"], 2);
    Ok(())
}

fn resting(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    assert_eq!(due(&run.repo, 0)?, Some(first));
    let policy = run.repo.state_dir.join("policy.json");
    fs::write(&policy, "{")?;
    assert!(run.step(first).is_err());
    fs::remove_file(policy)?;
    assert_eq!(due(&run.repo, 0)?, Some(second), "held up by a fix at rest");
    run.step(second)?;
    assert_eq!(due(&run.repo, SOON_MS)?, Some(second));
    assert_eq!(due(&run.repo, LATER_MS)?, Some(second), "two at once");
    run.step(second)?;
    assert_eq!(
        (run.host.merges, fixes(&run.repo, true)?),
        (1, vec![second])
    );
    assert_eq!(due(&run.repo, 0)?, None);
    run.repo.wake_deliveries()?;
    assert_eq!(due(&run.repo, 0)?, Some(second));
    Ok(())
}

fn away(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    run.step(first)?;
    assert_eq!(due(&run.repo, 0)?, Some(second), "no turn beside the first");
    let seen = std::mem::replace(&mut run.host.main, "d".repeat(40));
    assert!(run.step(first).is_err(), "built on a main it can't see");
    let phase = &run.repo.deliveries()?[0].approval()?.phase.clone();
    assert_eq!(*phase, Phase::Preparing, "in flight without its branch");
    assert_eq!(due(&run.repo, 0)?, Some(second), "held up by a rebase");
    run.host.main = seen;
    run.step(second)?;
    let policy = run.repo.state_dir.join("policy.json");
    fs::write(&policy, "{")?;
    assert!(run.step(second).is_err());
    fs::remove_file(policy)?;
    assert_eq!(due(&run.repo, SOON_MS)?, None);
    let rested = "UPDATE line SET after_ms = 0 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(run.repo.write(rested, [first])?, 1);
    assert_eq!(due(&run.repo, 0)?, Some(first), "held up by an error");
    assert_eq!(due(&run.repo, LATER_MS)?, Some(second), "two at once");
    Ok(())
}

fn paused(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    move_main(&mut run, "notes.md", "someone else was here\n")?;
    run.step(first)?;
    let tried = run.repo.inspect(second, false)?;
    assert_eq!(tried["run"]["base"]["head"], run.host.main);
    assert_eq!(
        resume::told(&tried["prior_attempts"]),
        json!([["prove", "reproduced"], ["verify", "passed"]])
    );
    assert_eq!(run.probe.dispatches, 2);
    assert!(run.repo.pause(true)?.is_empty());
    for _ in 0..2 {
        run.step(first)?;
    }
    assert_eq!(due(&run.repo, 0)?, Some(second), "held up by a pause");
    assert_eq!((run.probe.dispatches, run.host.merges), (2, 0));
    assert!(run.repo.pause(false)?.is_empty());
    run.step(first)?;
    assert_eq!((run.probe.dispatches, run.host.merges), (4, 1));
    Ok(())
}

fn red_main(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    run.step(first)?;
    (run.host.red, run.host.denied) = (true, true);
    let held = run.step(first)?;
    assert_eq!(
        (&held["gate"], &held["pending"]["tries"]),
        (&json!("failed"), &json!(0))
    );
    assert_eq!(
        due(&run.repo, SOON_MS)?,
        Some(second),
        "held up by a red main"
    );
    run.host.branch = None;
    run.repo
        .accept_with(second, now_ms()?, || Ok(Some(&mut run.host)))?;
    let mends = run
        .host
        .branch
        .clone()
        .context("not pushed on a red main")?;
    run.host.told.insert(mends.1, Gate::Passed);
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "a red main held back what mends it");
    run.host.red = false;
    run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    for id in [second, first, first, first, first] {
        run.step(id)?;
    }
    for id in [first, second] {
        assert_eq!(run.repo.inspect(id, false)?["outcome"], "landed");
    }
    assert_eq!(run.host.merges, 2);
    Ok(())
}
