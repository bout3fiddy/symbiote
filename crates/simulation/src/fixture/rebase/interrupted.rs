use super::*;

pub(super) const USD: f64 = 0.125;
pub(super) const CUT_OFFS: u32 = 3;
const ATTEMPTS: u32 = 22;

const DAMAGES: [&str; 12] = [
    "UPDATE next SET record = json_set(record, '$.more', 1)",
    "UPDATE next SET record = json_set(record, '$.step', 'hunt')",
    "UPDATE next SET record = json_set(record, '$.step',
        json_object('repair', record -> '$.step.review.proof'))",
    "UPDATE next SET record = json_set(record, '$.step',
        json_object('prove', record -> '$.step.review.proof.claim'))",
    "UPDATE next SET record = json_set(record, '$.step',
        json_object('publish', record -> '$.step.review'))",
    "UPDATE next SET record = json_set(record, '$.step', json_object('stop', 'ready'))",
    "UPDATE next SET record = json_set(record, '$.hunter', 'other')",
    "UPDATE next SET record = json_set(record, '$.step.review.edit.invariant', 'other')",
    "UPDATE next SET record = json_set(record, '$.step.review.proof.failure', 'other')",
    "UPDATE next SET record = json_set(record, '$.step.review.proof.claim.title', 'other')",
    "DELETE FROM next",
    "UPDATE attempt SET record = json_set(record, '$.meter.replays[0]', 'other')
        WHERE record ->> '$.action' = 'prove'",
];

pub(super) fn replay(case: Sample) -> Result<()> {
    lost(case)?;
    killed(case)?;
    restarted(case)?;
    moved_again(case)?;
    skipped(case)?;
    crowded(case)?;
    std::thread::scope(|scope| {
        let reads = DAMAGES.map(|how| scope.spawn(move || unread(case, how)));
        let mut reads = reads.into_iter().map(|read| read.join());
        reads.try_for_each(|read| read.expect("a scene stopped"))
    })
}

fn cut_short(root: &Path, case: Sample) -> Result<(Repo, u64, MemHost, RebaseProbe)> {
    let repo = init(root, case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Interrupted)?;
    for _ in 0..2 {
        repo.accept_with(id, || Ok(&mut host), Some(&mut probe))?;
    }
    let cut = repo.accept_with(id, || Ok(&mut host), Some(&mut probe));
    assert!(cut.is_err(), "an unknown review counted");
    assert_eq!((probe.dispatches, host.merges), (3, 0));
    probe.inner.model.verdict = Verdict::Approve;
    assert_eq!(waited(&repo)?, 1);
    Ok((repo, id, host, probe))
}

fn restarted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host, mut probe) = cut_short(dir.path(), case)?;
    for _ in 0..CUT_OFFS {
        assert!(Repo::open(&repo.root)?.recover_workers()?.is_empty());
    }
    for is_paused in [true, false] {
        assert!(repo.pause(is_paused)?.is_empty());
        repo.accept_with(id, || Ok(&mut host), Some(&mut probe))?;
        let done = u32::from(!is_paused);
        assert_eq!((probe.dispatches, host.merges), (3 + done, done));
    }
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "a restart cost a fix");
    assert_eq!((probe.dispatches, host.merges), (4, 1));
    Ok(())
}

fn moved_again(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host, mut probe) = cut_short(dir.path(), case)?;
    advance(&repo, case, Change::Disjoint)?;
    host.main = repo.base()?.head;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    assert_eq!((probe.dispatches, host.merges), (6, 1));
    Ok(())
}

fn skipped(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        branch_running: true,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..3 {
        repo.accept_with(id, || Ok(&mut host), Some(&mut probe))?;
    }
    assert_eq!(probe.dispatches, 2, "never checked on the newer main");
    fs::write(repo.root.join("more.ts"), "export const more = 1\n")?;
    repo.git(&["add", "more.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "more"])?;
    (host.main, host.branch_running) = (repo.base()?.head, false);
    repo.accept_with(id, || Ok(&mut host), Some(&mut probe))?;
    let ahead = "UPDATE next SET record = json_set(record, '$.step', json_object('publish',
        (SELECT proof -> '$.candidate' FROM run))) WHERE record -> '$.step.prove' IS NOT NULL";
    assert_eq!(repo.write(ahead, [])?, 1);
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("stale".to_owned(), 0), "took an older check");
    assert_eq!((probe.dispatches, host.merges), (2, 0));
    reopened::check_reopened(&repo, id)
}

fn unread(case: Sample, damage: &str) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host, mut probe) = cut_short(dir.path(), case)?;
    assert_eq!(repo.write(damage, [])?, 1);
    let kept = || repo.read::<Value>("SELECT record FROM next", []);
    let (saved, paid) = (kept()?, cost(&repo)?);
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("stale".to_owned(), 0), "{damage}");
    assert_eq!(follow(&repo, id, &mut host, &mut probe)?, settled);
    let went_on = (probe.dispatches, host.merges);
    assert_eq!(went_on, (3, 0), "trusted a step it can't read: {damage}");
    assert_eq!(cost(&repo)?.to_bits(), paid.to_bits());
    assert_eq!(kept()?, saved, "lost what it can't read");
    assert!(host.branch.is_none());
    reopened::check_reopened(&repo, id)
}

fn crowded(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    let sql =
        "INSERT INTO attempt (run, nr, record) SELECT run, ?1, record FROM stage WHERE nr = 0";
    for nr in 0..ATTEMPTS {
        repo.write(sql, [nr])?;
    }
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("stale".to_owned(), 0), "no room for a re-check");
    assert_eq!((probe.dispatches, host.merges), (0, 0));
    reopened::check_reopened(&repo, id)
}

fn killed(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let mut step = || repo.accept_with(id, || Ok(&mut host), Some(&mut probe));
    for _ in 0..2 {
        step()?;
    }
    assert!(
        repo.unfinished()?.is_empty(),
        "took a fix for a cut-off run"
    );
    let store = repo.store();
    fuse::light(&store, &crash::TABLES, Cut::AtSave)?;
    for _ in 0..CUT_OFFS {
        fuse::refuel(&store, 1)?;
        assert!(step().is_err(), "outlived its last save");
        fuse::refuel(&store, SAVES_MAX)?;
        Repo::open(&repo.root)?.recover_workers()?;
    }
    assert_eq!(step()?["outcome"], "stale", "kills the service for ever");
    assert_eq!((probe.dispatches, host.merges), (CUT_OFFS, 0));
    reopened::check_reopened(&repo, id)
}

fn lost(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let original = repo.inspect(id, false)?;
    let initial_cost = cost(&repo)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Interrupted)?;
    let mut step = || repo.accept_with(id, || Ok(&mut host), Some(&mut probe));
    for _ in 0..2 {
        step()?;
    }
    for cut_off in 1..=CUT_OFFS {
        assert!(step().is_err(), "an unknown review counted");
        if cut_off < CUT_OFFS {
            assert!(step()?["pending"].is_object(), "did not wait");
            assert_eq!(waited(&repo)?, 1, "how long to wait is unknown");
        }
    }
    let closed = step()?;
    assert_eq!(closed["outcome"], "stale", "waits for ever");
    assert_eq!(step()?, closed, "a closed fix was reviewed again");
    assert_eq!(
        probe.dispatches,
        2 + CUT_OFFS,
        "a finished step was repeated"
    );
    assert_eq!(probe.verify_fast, Some(true));
    assert_eq!(probe.inner.model.reviews, 2 * CUT_OFFS as usize);
    let stopped = repo.inspect(id, false)?;
    assert_eq!(stopped["stages"], original["stages"]);
    check_history(&stopped)?;
    let charged = cost(&repo)?;
    let paid = charged - initial_cost;
    assert!((paid - USD * f64::from(CUT_OFFS)).abs() < 1e-12);
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    reopened::check_reopened(&repo, id)
}

fn cost(repo: &Repo) -> Result<f64> {
    repo.report(1)?["north_star"]["total_usd"]
        .as_f64()
        .context("missing total spend")
}

fn check_history(trace: &Value) -> Result<()> {
    let history = trace["prior_attempts"]
        .as_array()
        .context("missing attempts")?;
    let (done, reviews) = history.split_at(2);
    assert_eq!(
        resume::told(&json!(done)),
        json!([["prove", "reproduced"], ["verify", "passed"]])
    );
    assert_eq!(reviews.len(), CUT_OFFS as usize);
    for review in reviews {
        assert_eq!(review["action"], "review");
        assert_eq!(review["result"], "error");
        let calls = review["meter"]["calls"].as_array();
        let calls = calls.context("missing calls")?;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["reported_usd"], USD);
        assert_eq!(calls[1]["reason"], "provider_failure");
    }
    Ok(())
}
