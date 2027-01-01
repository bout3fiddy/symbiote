use super::*;
use std::collections::BTreeSet;

pub(super) const USD: f64 = 0.125;
pub(super) const CUT_OFFS: u32 = 3;
const ATTEMPTS: u32 = 32;
const SOON_MS: u64 = 45_000;

const DAMAGES: [&str; 4] = [
    "UPDATE line SET body = json_set(body, '$.failure', 'other') WHERE kind = 'approval'",
    "UPDATE line SET body = json_set(body, '$.failure', NULL) WHERE kind = 'approval'",
    "UPDATE attempt SET record = json_set(record, '$.meter.replays[0]', 'other')
        WHERE record ->> '$.action' = 'prove'",
    "UPDATE attempt SET record = json_set(record, '$.result', 'unproven')
        WHERE record ->> '$.action' = 'prove'",
];

pub(super) fn replay(case: Sample) -> Result<()> {
    let all: [fn(Sample) -> Result<()>; 16] = [
        lost,
        killed,
        pressure_after_move,
        |case| cut_by_machine(case, "machine_out_of_memory", true),
        |case| cut_by_machine(case, "check_timed_out", true),
        |case| cut_by_machine(case, "check_not_started", false),
        |case| restarted(case, false),
        |case| restarted(case, true),
        moved_again,
        skipped,
        |case| crowded(case, "review", "stale"),
        |case| crowded(case, "prove", "landed"),
        idle_review_retry,
        clipped_lead_cause,
        |_| super::super::piles::apart_telemetry(),
        |case| abreast(&DAMAGES, |how| unread(case, how)).map(drop),
    ];
    abreast(&all, |part| part(case)).map(drop)
}

fn cut_short(root: &Path, case: Sample) -> Result<(Repo, u64, MemHost, RebaseProbe)> {
    let (repo, id) = proposed(root, case, Change::Overlap)?;
    let (host, probe) = cut_in_review(&repo, case, id, false)?;
    Ok((repo, id, host, probe))
}

fn cut_in_review(repo: &Repo, case: Sample, id: u64, old: bool) -> Result<(MemHost, RebaseProbe)> {
    advance(repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Interrupted)?;
    require_review(repo, id)?;
    for _ in 0..2 {
        deliver(repo, id, &mut host, &mut probe)?;
    }
    let cut = deliver(repo, id, &mut host, &mut probe);
    assert!(cut.is_err(), "an unknown review counted");
    assert_eq!((probe.dispatches, host.merges), (3, 0));
    let soon = symbiote_engine::now_ms()? + SOON_MS;
    assert_eq!(
        repo.due_delivery(soon, &|_| false)?,
        None,
        "looks before it may ask"
    );
    if old {
        let sql = "UPDATE line SET body = json_remove(body, '$.split') WHERE kind='approval'";
        assert_eq!(repo.write(sql, [])?, 1);
    }
    probe.inner.model.verdict = Verdict::Approve;
    assert_eq!(waited(repo)?, 1);
    Ok((host, probe))
}

pub(in crate::fixture) fn read_by_others(repo: &Repo, case: Sample, out: &[&str]) -> Result<()> {
    let [id] = &fixes(repo, false)?[..] else {
        bail!("missing single delivery");
    };
    let id = *id;
    let (mut host, mut probe) = cut_in_review(repo, case, id, false)?;
    assert!(Repo::open(&repo.root)?.recover_workers()?.is_empty());
    let settled = follow(repo, id, &mut host, &mut probe)?;
    assert_eq!(settled.0, "landed");
    assert_eq!((probe.dispatches, host.merges), (4, 1), "not read again");
    let readers = "SELECT json_group_array(DISTINCT call.value ->> '$.model')
        FROM (SELECT * FROM stage UNION ALL SELECT * FROM attempt) AS step,
            json_each(step.record, '$.meter.calls') AS call
        WHERE step.run = ?1 AND step.record ->> '$.action' = 'review'
            AND step.record ->> '$.started_ms' > (
                SELECT max(record ->> '$.started_ms') FROM stage WHERE run = ?1
                    AND record ->> '$.action' = 'repair' AND record ->> '$.result' = 'proposed')
        GROUP BY step.record ->> '$.started_ms' ORDER BY step.record ->> '$.started_ms'";
    let readers = repo.read::<Vec<String>>(readers, [id])?;
    let families = |read: &[String]| -> BTreeSet<String> {
        let read = read.iter().map(|model| symbiote_core::model_family(model));
        read.map(str::to_owned).collect()
    };
    let last = readers.last().context("nobody read the fix")?;
    assert!(families(last).len() >= 2, "one seat at the end: {last:?}");
    let own = families(
        &out.iter()
            .map(|model| (*model).to_owned())
            .collect::<Vec<_>>(),
    );
    let is_fair = |read: &Vec<String>| families(read).intersection(&own).count() <= 1;
    assert!(readers.iter().all(is_fair), "read its own fix: {readers:?}");
    Ok(())
}

fn restarted(case: Sample, old: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    let (mut host, mut probe) = cut_in_review(&repo, case, id, old)?;
    probe.inner.model.verdict = Verdict::Full;
    for _ in 0..CUT_OFFS {
        assert!(Repo::open(&repo.root)?.recover_workers()?.is_empty());
    }
    for is_paused in [true, false] {
        assert!(repo.pause(is_paused)?.is_empty());
        deliver(&repo, id, &mut host, &mut probe)?;
        let done = u32::from(!is_paused || old);
        assert_eq!(
            (probe.dispatches, host.merges),
            (3 + done * u32::from(!old), done)
        );
    }
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "a restart cost a fix");
    assert_eq!((probe.dispatches, host.merges), (4 - u32::from(old), 1));
    assert_eq!(probe.inner.model.reviews, 3 - usize::from(old));
    check_merge_seen(&repo, &[id], false)?;
    let causes = review_again(&repo)?;
    assert_eq!(causes.len(), 2 - usize::from(old));
    assert!(causes.windows(2).all(|pair| pair[0].1 < pair[1].1));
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
    let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        branch_running: true,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..3 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    assert_eq!(probe.dispatches, 2, "never checked on the newer main");
    fs::write(repo.root.join("more.ts"), "export const more = 1\n")?;
    repo.git(&["add", "more.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "more"])?;
    (host.main, host.branch_running) = (repo.base()?.head, false);
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    let went_on = (probe.dispatches, host.merges);
    assert_eq!(went_on, (2, 1), "repeated a completed check");
    check_merge_seen(&repo, &[id], false)?;
    assert!(review_again(&repo)?.is_empty());
    Ok(())
}

fn idle_review_retry(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    repo.accept(id, || Ok(&mut host))?;
    require_review(&repo, id)?;
    repo.accept(id, || Ok(&mut host))?;
    for _ in 0..2 {
        let step = repo.take_recheck(ANY_TIME, false, &|_| false);
        step.context("missing check")?.run(&repo, &mut probe)??;
    }
    assert!(review_again(&repo)?.is_empty());
    probe.down = 1;
    let first = repo.take_recheck(ANY_TIME, true, &|_| false);
    assert!(
        first
            .context("missing review")?
            .run(&repo, &mut probe)?
            .is_err()
    );
    assert_eq!(review_again(&repo)?.len(), 1);
    let future = symbiote_engine::now_ms()? + 600_000;
    let shift_verify = "UPDATE attempt SET record = json_set(record, '$.started_ms', ?1)
        WHERE run = ?2 AND record ->> '$.action' = 'verify'";
    let shift_review = "UPDATE attempt SET record = json_set(record, '$.started_ms', ?1)
        WHERE run = ?2 AND record ->> '$.action' = 'review'";
    let shift_cause = "UPDATE review_again SET at_ms = ?1 WHERE run = ?2";
    assert_eq!(repo.write(shift_verify, (future, id))?, 1);
    assert_eq!(repo.write(shift_review, (future + 1, id))?, 1);
    assert_eq!(repo.write(shift_cause, (future + 1, id))?, 1);
    waited(&repo)?;
    let retry = repo.take_recheck(ANY_TIME, true, &|_| false);
    retry.context("missing retry")?.run(&repo, &mut probe)??;
    host.refused = Some(host.candidate.clone());
    assert!(deliver(&repo, id, &mut host, &mut probe).is_err());
    check_merge_seen(&repo, &[], false)?;
    host.refused = None;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    check_merge_seen(&repo, &[id], false)?;
    let causes = review_again(&repo)?;
    assert_eq!(causes.len(), 2);
    assert_eq!((causes[0].1, causes[1].1), (future + 1, future + 2));
    Ok(())
}

fn clipped_lead_cause(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = gates::survivor(dir.path(), case, false)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    probe.twist = Some(Twist::Long('A'));
    host.branch_running = true;
    for _ in 0..3 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    let first = review_again(&repo)?;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].2["truncated"], true);
    assert_eq!(first[0].2["lead"][1].as_str().map(str::len), Some(1024));
    let second = format!("export const unrelated = 2\n{}", case.source);
    intent::commit(&repo, "range.ts", Some(&second))?;
    host.main = repo.base()?.head;
    host.branch_running = false;
    probe.twist = Some(Twist::Long('B'));
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    let causes = review_again(&repo)?;
    assert_eq!(causes.len(), 2);
    let why = &causes[1].2;
    assert_eq!(why["split"], false);
    assert_eq!(why["truncated"], true);
    assert_eq!(why["lead"][0], why["lead"][1]);
    assert_eq!(why["lead"][0].as_str().map(str::len), Some(1024));
    check_merge_seen(&repo, &[id], false)
}

fn unread(case: Sample, damage: &str) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut host, mut probe) = cut_short(dir.path(), case)?;
    assert_eq!(repo.write(damage, [])?, 1);
    let paid = cost(&repo)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("stale".to_owned(), 0), "{damage}");
    assert_eq!(follow(&repo, id, &mut host, &mut probe)?, settled);
    let went_on = (probe.dispatches, host.merges);
    assert_eq!(went_on, (3, 0), "trusted a step it can't read: {damage}");
    assert_eq!(cost(&repo)?.to_bits(), paid.to_bits());
    assert!(host.branch.is_none());
    reopened::check_reopened(&repo, id)
}

fn crowded(case: Sample, stage: &str, end: &str) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
    let sql = "INSERT INTO attempt (run, nr, record) SELECT run, ?1, record FROM stage
        WHERE record ->> '$.action' = ?2 AND run = ?3";
    for nr in 0..ATTEMPTS {
        assert_eq!(repo.write(sql, (nr, stage, id))?, 1);
    }
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, (end.to_owned(), 0), "{ATTEMPTS} times {stage}");
    let merges = u32::from(end == "landed");
    assert_eq!((probe.dispatches, host.merges), (2 * merges, merges));
    if merges > 0 {
        return Ok(());
    }
    reopened::check_reopened(&repo, id)
}

fn killed(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let mut step = || deliver(&repo, id, &mut host, &mut probe);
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
        fuse::refuel(&store, 2)?;
        assert!(step().is_err(), "outlived its last save");
        fuse::refuel(&store, SAVES_MAX)?;
        Repo::open(&repo.root)?.recover_workers()?;
    }
    assert_eq!(step()?["outcome"], "stale", "kills the service for ever");
    assert_eq!((probe.dispatches, host.merges), (CUT_OFFS, 0));
    reopened::check_reopened(&repo, id)
}

fn cut_by_machine(case: Sample, why: &'static str, is_counted: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
    advance(&repo, case, Change::Disjoint)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let candidate = &repo.inspect(id, true)?["evidence"]["candidate"];
    let rest = candidate["proof"]["rest"]
        .as_array()
        .context("missing partner")?;
    assert_eq!(rest.len(), 1);
    let partner = rest[0]["run"].as_u64().context("missing partner run")?;
    assert_ne!(id, partner);
    probe.inner.sandbox.fault = Some(why);
    for _ in 0..2 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    for cut_off in 1..=CUT_OFFS {
        let cut = deliver(&repo, id, &mut host, &mut probe);
        assert!(cut.is_err(), "{why} counted as a verdict");
        if cut_off < CUT_OFFS || !is_counted {
            let waits = deliver(&repo, id, &mut host, &mut probe)?;
            assert!(waits["pending"].is_object(), "{why}: {waits}");
            assert_eq!(waited(&repo)?, 1, "how long to wait is unknown");
        }
    }
    probe.inner.sandbox.fault = None;
    let mut last = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        last = deliver(&repo, id, &mut host, &mut probe)?;
        if last["outcome"].is_string() {
            break;
        }
    }
    let end = ["landed", "stale"][usize::from(is_counted)];
    assert_eq!(last["outcome"], end, "{why}");
    assert_eq!(host.merges, u32::from(!is_counted));
    let companion = repo.inspect(partner, false)?;
    assert_eq!(companion["outcome"] == "landed", !is_counted);
    assert!(host.branch.is_none());
    if is_counted {
        assert_eq!(probe.dispatches, CUT_OFFS);
        assert!(companion["landed_under"].is_null());
        assert_eq!(deliver(&repo, id, &mut host, &mut probe)?, last);
        assert_eq!(probe.dispatches, CUT_OFFS, "stale pair checked again");
        reopened::check_reopened(&repo, id)?;
    }
    Ok(())
}

fn lost(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    let original = repo.inspect(id, false)?;
    let initial_cost = cost(&repo)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    require_review(&repo, id)?;
    let mut probe = RebaseProbe::new(case, Verdict::Interrupted)?;
    let mut step = || deliver(&repo, id, &mut host, &mut probe);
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
    assert_eq!(probe.inner.model.reviews, 1 + CUT_OFFS as usize);
    let stopped = repo.inspect(id, false)?;
    assert_eq!(stopped["stages"], lead_share(&original)?);
    check_history(&stopped)?;
    let charged = cost(&repo)?;
    let paid = charged - initial_cost;
    assert!((paid - USD).abs() < 1e-12, "paid {paid} for one answer");
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    check_merge_seen(&repo, &[], false)?;
    let causes = review_again(&repo)?;
    assert_eq!(causes.len(), CUT_OFFS as usize);
    assert!(
        causes
            .iter()
            .all(|(run, _, why)| *run == id && why["split"] == true)
    );
    assert!(causes.windows(2).all(|pair| pair[0].1 < pair[1].1));
    reopened::check_reopened(&repo, id)
}

fn cost(repo: &Repo) -> Result<f64> {
    repo.report(repo.last_run()?)?["north_star"]["total_usd"]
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
    for (nr, review) in reviews.iter().enumerate() {
        assert_eq!(review["action"], "review");
        assert_eq!(review["result"], "error");
        let calls = review["meter"]["calls"].as_array();
        let calls = calls.context("missing calls")?;
        assert_eq!(calls.len(), 2);
        let paid = [json!(USD), Value::Null][usize::from(nr > 0)].clone();
        assert_eq!(calls[0]["reported_usd"], paid);
        assert_eq!(calls[1]["reason"], "provider_failure");
    }
    Ok(())
}

fn pressure_after_move(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    let sql = "INSERT INTO attempt (run, nr, record)
        SELECT run, ?1, json_set(record, '$.result', 'error',
            '$.meter.reason', 'machine_out_of_memory')
        FROM stage WHERE record ->> '$.action' = 'verify' AND run = ?2 ORDER BY nr LIMIT 1";
    for nr in 0..CUT_OFFS {
        assert_eq!(repo.write(sql, (nr, id))?, 1);
    }
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let reopened = Repo::open(&repo.root)?;
    let settled = follow(&reopened, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("interrupted".to_owned(), 0));
    assert_eq!(probe.verify_calls, 0);
    assert_eq!(host.merges, 0);
    Ok(())
}
