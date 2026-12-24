use super::*;

pub(super) const USD: f64 = 0.125;
pub(super) const CUT_OFFS: u32 = 3;
const ATTEMPTS: u32 = 22;

pub(super) fn replay(case: Sample) -> Result<()> {
    lost(case)?;
    killed(case)?;
    for is_moved in [true, false] {
        started_again(case, is_moved)?;
    }
    crowded(case)
}

fn started_again(case: Sample, is_moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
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
    assert_eq!(probe.dispatches, 3);
    if is_moved {
        advance(&repo, case, Change::Disjoint)?;
        host.main = repo.base()?.head;
    } else {
        let foreign = "UPDATE next SET record = json_set(record, '$.more', 1)";
        assert_eq!(repo.write(foreign, [])?, 1);
    }
    probe.inner.model.verdict = Verdict::Approve;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    assert_eq!(probe.dispatches, 6, "trusted a step it can't read");
    assert_eq!(host.merges, 1);
    Ok(())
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
    for _ in 0..CUT_OFFS {
        assert!(step().is_err(), "an unknown review counted");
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
    assert_eq!(history.len(), 2 + CUT_OFFS as usize);
    assert_eq!(history[0]["action"], "prove");
    assert_eq!(history[0]["result"], "reproduced");
    assert_eq!(history[1]["action"], "verify");
    assert_eq!(history[1]["result"], "passed");
    for review in &history[2..] {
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
