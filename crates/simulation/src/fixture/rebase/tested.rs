use super::*;
use crate::fixture::hardening::switch_on;
use crate::fixture::intent::commit;

pub(super) fn replay(case: Sample) -> Result<()> {
    beside(case).context("other work beside a re-check")?;
    outrun(case, false).context("main moved before the work began")?;
    outrun(case, true).context("a pause before the work began")?;
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..case
    };
    for (change, failures, end, paid) in [
        (Change::Disjoint, 0, "landed", 0),
        (Change::Disjoint, 2, "rejected", 0),
        (Change::Overlap, 0, "landed", 1),
    ] {
        moved(case, change, failures, (end, paid))
            .with_context(|| format!("{change:?}, {failures} failed runs"))?;
    }
    let head =
        "import { expect, test } from 'bun:test'\nimport { clampToMaximum } from './range'\n";
    let beside = format!("{head}test('theirs', () => expect(1).toBe(1))\n");
    let skipped = head.replace("test }", "test as own }") + "const test = own.skip\n";
    for (theirs, end) in [(beside, "landed"), (skipped, "stale")] {
        joined(case, [head, &theirs], end).with_context(|| format!("own test beside {theirs}"))?;
    }
    Ok(())
}

fn joined(case: Sample, [old, new]: [&str; 2], end: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let (path, title) = ("range.test.ts", "never above its limit");
    commit(&repo, path, Some(old))?;
    switch_on(&repo)?;
    crate::delivery::preflight(&repo)?;
    let own = format!("test('{title}', () => expect(clampToMaximum(20, 10)).toBe(10))\n");
    let mut edit = edits(&[[case.path, case.before, case.after], [path, "", &own]]);
    edit["test"] = json!(title);
    edit["invariant"] = json!("The lower number wins.");
    let id = redone::round(&repo, case, edit, false)?.ticket.id;
    commit(&repo, path, Some(new))?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled.0, end);
    assert_eq!(host.merges, u32::from(end == "landed"));
    assert_eq!(probe.verify_calls, 1, "never ran the test again");
    if end == "landed" {
        repo.git(&["reset", "-q", "--hard", &host.main])?;
        assert_eq!(
            replayed(&repo, case)?,
            0,
            "the project has a test of its own"
        );
        commit(&repo, path, None)?;
        assert_eq!(replayed(&repo, case)?, 1, "nobody tests the old bug");
    }
    Ok(())
}

fn replayed(repo: &Repo, case: Sample) -> Result<usize> {
    let found = repo.discover(None)?;
    let plan = repo.plan_for_target(found, case.runtime, case.path, None, None)?;
    assert_eq!(plan.target, case.path);
    Ok(plan.guards.len())
}

fn beside(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let other = queued::another(case, "other");
    queued::fill(&repo, &[other])?;
    let id = queued::propose(&repo, other)?;
    let touched = format!("export const own = 1\n{}", other.source);
    fs::write(repo.root.join(other.path), touched)?;
    repo.git(&["add", other.path])?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let models = probe.models();
    let first = controller.pick(&mut held, models)?;
    let first = first.context("nobody checks a moved fix")?;
    assert_eq!((first.run, probe.dispatches), (id, 0));
    let next = controller.pick(&mut held, models)?;
    let next = next.context("nothing goes on beside a re-check")?;
    assert_ne!(next.run, id, "one fix handed out twice");
    let checked = controller.work(first, &mut probe)?;
    let checked = checked.break_value().context("not one step a task")?;
    assert_eq!((checked.ticket.id, probe.dispatches), (id, 1));
    let again = controller.pick(&mut held, models)?;
    assert!(again.is_none_or(|again| again.run != id));
    held.remove(&id);
    controller.options.can_ask = false;
    let free = controller.pick(&mut held, models)?;
    let free = free.context("a free check waits for money")?;
    assert!(controller.work(free, &mut probe)?.is_break());
    assert_eq!((probe.dispatches, probe.verify_calls), (2, 1));
    held.remove(&id);
    let paid = controller.pick(&mut held, models)?;
    assert!(paid.is_none(), "a review without money");
    controller.options.can_ask = true;
    let paid = controller.pick(&mut held, models)?;
    assert_eq!(paid.map(|paid| paid.run), Some(id), "no review at all");
    Ok(())
}

fn outrun(case: Sample, is_paused: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Disjoint)?.ticket.id;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    let fix = repo
        .take_recheck(ANY_TIME, true, &|_| false)
        .context("nothing to check")?;
    assert!(repo.pause(is_paused)?.is_empty());
    if !is_paused {
        advance(&repo, case, Change::Disjoint)?;
        host.main = repo.base()?.head;
    }
    assert!(fix.run(&repo, &mut probe)?.is_err(), "checked another main");
    assert_eq!(probe.dispatches, 0);
    assert!(repo.pause(false)?.is_empty());
    waited(&repo)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "lost to a newer main");
    assert_eq!((probe.dispatches, host.merges), (3, 1));
    Ok(())
}

fn moved(case: Sample, change: Change, failures: u32, (end, paid): (&str, u32)) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    crate::delivery::preflight(&repo)?;
    let fix = [case.path, case.before, case.after];
    let mut edit = edits(&[fix, ["range.test.ts", "", case.probe]]);
    edit["test"] = json!("limit");
    edit["invariant"] = json!("The lower number wins.");
    let id = redone::round(&repo, case, edit, false)?.ticket.id;
    advance(&repo, case, change)?;
    let main = repo.base()?.head;
    let mut host = MemHost {
        main: main.clone(),
        failures,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, (end.to_owned(), 0));
    assert_eq!(host.merges, u32::from(end == "landed"));
    let checks = (probe.dispatches, probe.verify_calls);
    assert_eq!(checks, (paid, 0), "repeated what the project's checks run");
    let pushed_on = &repo.inspect(id, false)?["run"]["base"]["head"];
    assert_eq!(*pushed_on, main, "never moved to the newer main");
    Ok(())
}
