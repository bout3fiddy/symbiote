use super::queued::pending;
use super::*;

const TAKE_OFF: usize = 3;

pub(super) fn replay(case: Sample) -> Result<()> {
    stuck(case).context("three overdue checks")?;
    riders(case).context("a shared check on a broken base")?;
    blocked(case).context("a repair behind three failures on main")?;
    unstarted(case).context("a check that starts at the third try")
}

pub(super) const AGE: &str = "UPDATE line SET body = json_set(body, '$.blocked_ms', 1)
    WHERE kind = 'approval' AND run = ?1";
pub(super) const SENT: &str = "UPDATE line SET body = json_set(body, '$.sent_ms', 1)
    WHERE kind = 'approval' AND run = ?1";

fn stuck(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third, repair]) = pending(dir.path(), case)?;
    let mut hosts = [first, second, third].map(|_| MemHost::default());
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for (host, id) in hosts.iter_mut().zip([first, second, third]) {
        host.main = repo.base()?.head;
        host.branch_running = true;
        deliver(&repo, id, host, &mut probe)?;
        assert_eq!(repo.write(SENT, [id])?, 1);
    }
    let now = symbiote_engine::now_ms()?;
    assert_eq!(repo.write(shared::RATE, (repair, "critical", now))?, 1);
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(repair));
    for id in [first, second, third] {
        assert_eq!(repo.write(shared::RATE, (id, "critical", 1))?, 1);
    }
    repo.wake_deliveries()?;
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(repair));
    let mut host = MemHost::at(repo.base()?.head);
    repo.accept_with(repair, now, || Ok(Some(&mut host)))?;
    deliver(&repo, repair, &mut host, &mut probe)?;
    assert_eq!(host.merges, 1);
    repo.git(&["reset", "--hard", &host.main])?;
    hosts[0].main = host.main;
    let moved = deliver(&repo, first, &mut hosts[0], &mut probe)?;
    assert_eq!(moved["pending"]["base"], hosts[0].main);
    assert!(hosts[0].branch.is_none());
    Ok(())
}

fn riders(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let mut pair = shared::pair(dir.path(), case)?;
    let lead = pair.ids[0];
    let head = pair.push()?;
    let parent = pair.run.host.main.clone();
    for sha in [&head, &parent] {
        let failed = vec![("integration", "(fail) short lines")];
        assert!(pair.run.host.faults.insert(sha.clone(), failed).is_none());
    }
    pair.run.host.red = true;
    pair.step(lead)?;
    assert_eq!(pair.run.repo.write(AGE, [lead])?, 1);
    pair.step(lead)?;
    assert!(pair.run.host.branch.is_none());
    let legacy = "UPDATE gate_failure SET jobs = json_remove(jobs, '$.passed')
        WHERE run = ?1 AND head = ?2 AND parent = ?3 AND jobs -> '$.passed' IS NOT NULL";
    assert_eq!(pair.run.repo.write(legacy, (lead, &head, &parent))?, 1);
    pair.run.repo = Repo::open(dir.path())?;
    for _ in 0..2 {
        let held = pair.step(lead)?;
        assert_eq!(held["pending"]["tries"], 0);
        assert!(pair.run.host.branch.is_none());
        assert_eq!(pair.run.repo.deliveries()?.len(), 2);
        let saved = "SELECT jobs FROM gate_failure WHERE run = ?1 AND head = ?2 AND parent = ?3";
        let jobs = pair.run.repo.read::<Value>(saved, (lead, &head, &parent))?;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["passed"], json!([]));
        assert_eq!(jobs[0]["candidate"][0]["name"], "integration");
        assert_eq!(jobs[0]["candidate"][0]["parent_status"], "failed");
        assert_eq!(jobs[0]["candidate"][0]["regression"], false);
    }
    assert!(pair.run.due()?.is_none(), "polled again within a minute");
    pair.run.host.red = false;
    pair.run.host.faults.clear();
    pair.run.repo.wake_deliveries()?;
    pair.settle()?;
    for nr in 0..2 {
        assert_eq!(pair.delivery(nr)?["outcome"], "landed");
    }
    Ok(())
}

fn blocked(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third, repair]) = pending(dir.path(), case)?;
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let mut hosts = [first, second, third].map(|_| MemHost::default());
    for (host, id) in hosts.iter_mut().zip([first, second, third]) {
        host.main = repo.base()?.head;
        host.main_running = id == third;
        (host.red, host.denied) = (true, true);
        deliver(&repo, id, host, &mut probe)?;
        let held = deliver(&repo, id, host, &mut probe)?;
        assert_eq!(held["pending"]["tries"], 0);
        assert_eq!(held["gate"], "failed");
        assert!(held["pending"]["blocked_ms"].is_number());
    }
    let repo = Repo::open(dir.path())?;
    let now = symbiote_engine::now_ms()?;
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(repair));
    assert_eq!(repo.write(shared::RATE, (repair, "critical", now))?, 1);
    repo.wake_deliveries()?;
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(repair));
    assert_eq!(repo.due_delivery(now, &|id| *id == repair)?, Some(first));
    assert_eq!(repo.write(AGE, [first])?, 1);
    let held = deliver(&repo, first, &mut hosts[0], &mut probe)?;
    assert_eq!(held["pending"]["tries"], 0);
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
    assert_eq!(moved["pending"]["tries"], 1);
    assert_eq!(moved["pending"]["failed"], json!(["short lines"]));
    Ok(())
}

fn unstarted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [id, _]) = pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    host.real = Some(Repo::open(&repo.root)?);
    for attempt in 1..=2 {
        let sent_out = deliver(&repo, id, &mut host, &mut probe)?;
        assert_eq!(sent_out["pending"]["tries"], 0, "blamed for a lost check");
        assert_eq!(host.published.len(), attempt);
        host.told.insert(host.candidate.clone(), Gate::Missing);
        for _ in 0..TAKE_OFF {
            let wait = deliver(&repo, id, &mut host, &mut probe)?;
            assert!(wait["pending"]["phase"]["checking"].is_string());
        }
        assert_eq!(repo.write(SENT, [id])?, 1);
        let late = deliver(&repo, id, &mut host, &mut probe)?;
        assert!(late["outcome"].is_null(), "ended for a lost check");
    }
    for _ in 0..2 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    assert_eq!(host.merges, 1);
    Ok(())
}
