use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stop {
    Unsent,
    Unanswered,
    Unseen,
    Unsaved,
}

const CLAIMED_AND_SENT: u64 = 2;

pub(super) fn replay(case: Sample) -> Result<()> {
    for stop in [Stop::Unsent, Stop::Unanswered, Stop::Unseen, Stop::Unsaved] {
        for is_moved in [false, true] {
            merged_once(case, stop, is_moved)
                .with_context(|| format!("{stop:?}, main moved: {is_moved}"))?;
        }
    }
    Ok(())
}

fn merged_once(case: Sample, stop: Stop, is_moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    let base = repo.base()?.head;
    let is_unanswered = matches!(stop, Stop::Unanswered | Stop::Unseen);
    let mut host = MemHost {
        main: base.clone(),
        real: Some(Repo::open(&repo.root)?),
        branch_running: true,
        lost_writes: [0, MERGE_ANSWER][usize::from(is_unanswered)],
        ..Default::default()
    };
    if stop == Stop::Unsent {
        host.frail = Some(Repo::open(&repo.root)?);
    }
    let store = repo.store();
    fuse::light(&store, &crash::TABLES, Cut::AtSave)?;
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)), Some(&mut probe))?;
    }
    host.branch_running = false;
    fuse::refuel(&store, CLAIMED_AND_SENT)?;
    let cut = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)), Some(&mut probe));
    assert!(cut.is_err(), "outlived its last save");
    assert_eq!(
        repo.deliveries()?[0].approval()?.phase.sha(),
        Some(&*host.candidate)
    );
    fuse::refuel(&store, SAVES_MAX)?;
    let ours = |main: &str| {
        let since = format!("{base}..{main}");
        repo.git(&["rev-list", "--grep=^commit", &since])
    };
    let sent = ours(&host.main)?;
    assert_eq!(sent.lines().count(), usize::from(stop != Stop::Unsent));
    if stop == Stop::Unseen {
        assert!(repo.recover_workers()?.is_empty());
        let now = std::mem::replace(&mut host.main, base.clone());
        let step = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)), Some(&mut probe))?;
        assert!(step["pending"]["phase"]["checking"].is_string());
        host.main = now;
    }
    repo.git(&["reset", "-q", "--hard", &host.main])?;
    if is_moved {
        advance(&repo, case, Change::Disjoint)?;
        host.main = repo.base()?.head;
    }
    (host.frail, host.lost_writes) = (None, 0);
    let repo = Repo::open(&repo.root)?;
    assert!(repo.recover_workers()?.is_empty());
    for _ in 0..2 {
        let (outcome, errors) = follow(&repo, id, &mut host, &mut probe)?;
        assert_eq!((&*outcome, errors), ("landed", 0));
    }
    let merged = repo.inspect(id, false)?["delivery"]["merged"].clone();
    assert_eq!(json!(ours(&host.main)?), merged, "not exactly one merge");
    assert!(sent.is_empty() || json!(sent) == merged, "merged it again");
    Ok(())
}
