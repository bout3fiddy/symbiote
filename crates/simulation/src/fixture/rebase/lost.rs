use super::queued::pending;
use super::*;

const TAKE_OFF: usize = 3;

pub(super) fn replay(case: Sample) -> Result<()> {
    blocked(case).context("a repair behind three failures on main")?;
    unstarted(case, true).context("a required check stays missing")?;
    unstarted(case, false).context("a check that never started")
}

fn blocked(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third, repair]) = pending(dir.path(), case)?;
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let mut hosts = [first, second, third].map(|_| MemHost::default());
    for (host, id) in hosts.iter_mut().zip([first, second, third]) {
        host.main = repo.base()?.head;
        (host.red, host.denied) = (true, true);
        deliver(&repo, id, host, &mut probe)?;
        let held = deliver(&repo, id, host, &mut probe)?;
        assert_eq!(held["pending"]["tries"], 0);
        assert_eq!(held["gate"], "failed");
    }
    let repo = Repo::open(dir.path())?;
    let now = symbiote_engine::now_ms()?;
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(repair));
    let age = "UPDATE line SET body = json_set(body, '$.blocked_ms', 1)
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(age, [first])?, 1);
    let expired = deliver(&repo, first, &mut hosts[0], &mut probe)?;
    assert_eq!(expired["outcome"], "stale");
    assert!(hosts[0].branch.is_none());
    hosts[1].red = false;
    hosts[1].failures = 1;
    let awake = deliver(&repo, second, &mut hosts[1], &mut probe)?;
    assert_eq!(awake["pending"]["tries"], 1, "missed recovery");
    let mut host = MemHost::at(repo.base()?.head);
    for _ in 0..2 {
        deliver(&repo, repair, &mut host, &mut probe)?;
    }
    assert_eq!(host.merges, 1);
    repo.git(&["reset", "--hard", &host.main])?;
    hosts[2].main = host.main;
    let moved = deliver(&repo, third, &mut hosts[2], &mut probe)?;
    assert_eq!(moved["pending"]["base"], hosts[2].main);
    assert_eq!(moved["pending"]["tries"], 0);
    Ok(())
}

fn unstarted(case: Sample, missing: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [id, _]) = pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let sent = "UPDATE line SET body = json_set(body, '$.sent_ms', 1)
        WHERE kind = 'approval' AND run = ?1";
    host.real = Some(Repo::open(&repo.root)?);
    for attempt in 0..=1 {
        let sent_out = deliver(&repo, id, &mut host, &mut probe)?;
        assert_eq!(sent_out["pending"]["tries"], 0, "blamed for a lost check");
        assert_eq!(host.published.len(), attempt + 1);
        if attempt == 1 && !missing {
            deliver(&repo, id, &mut host, &mut probe)?;
            assert_eq!(host.merges, 1);
            return Ok(());
        }
        host.told.insert(host.candidate.clone(), Gate::Missing);
        for _ in 0..TAKE_OFF {
            let wait = deliver(&repo, id, &mut host, &mut probe)?;
            assert!(wait["pending"]["phase"]["checking"].is_string());
        }
        assert_eq!(repo.write(sent, [id])?, 1);
        let late = deliver(&repo, id, &mut host, &mut probe)?;
        if attempt == 1 {
            assert_eq!(late["outcome"], "stale");
            assert!(host.branch.is_none());
        }
    }
    assert_eq!(host.merges, 0);
    Ok(())
}
