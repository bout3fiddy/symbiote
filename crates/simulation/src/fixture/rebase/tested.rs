use super::*;
use crate::fixture::hardening::switch_on;
use crate::fixture::intent::commit;
use symbiote_core::Stage;
use symbiote_core::schedule::{Batch, Places};

pub(super) fn replay(case: Sample) -> Result<()> {
    assert_eq!(case.runtime, Runtime::Bun);
    assert_eq!(case.path, "range.ts");
    beside(case).context("other work beside a re-check")?;
    check_seats(case).context("a re-check shares seats with new checks")?;
    in_turn(case).context("an ordinary turn beside a re-check")?;
    pools(case).context("check pool eligibility")?;
    lane_first(case).context("finish a published check before preparing another")?;
    outrun(case, false).context("main moved before the work began")?;
    outrun(case, true).context("a pause before the work began")?;
    let case = with_tests(case);
    mended(case).context("mended")?;
    for (change, failures, end, paid) in [
        (Change::Disjoint, 0, "landed", 0),
        (Change::Disjoint, 2, "rejected", 0),
        (Change::Overlap, 0, "landed", 1),
    ] {
        moved(case, change, failures, (end, paid))
            .with_context(|| format!("{change:?}, {failures} failed runs"))?;
    }
    for (change, is_elsewhere, is_renewed) in [
        (Change::Disjoint, false, true),
        (Change::Overlap, false, true),
        (Change::Overlap, true, false),
        (Change::Conflict, false, true),
    ] {
        overtaken(case, change, is_elsewhere, is_renewed)
            .with_context(|| format!("{change:?} before the check, {is_elsewhere}"))?;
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

fn mended(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let other = Sample {
        probe: "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\n\
            test('limit', () => expect(clampToMaximum(20, 10)).toBe(10))\n",
        ..case
    };
    let (repo, mut team) = drafted(case, dir.path(), own_test(other))?;
    let source = case
        .source
        .replace("Math.max", "limit === 9 ? Math.min(n, limit) : Math.max");
    commit(&repo, case.path, Some(&source))?;
    let run = finished(&repo, &mut team)?;
    assert_eq!(run.outcome, Outcome::Stale, "credited a different failure");
    assert_eq!(run.ticket.base, repo.base()?);
    let shown = repo.inspect(run.ticket.id, false)?;
    let stages = shown["stages"].as_array().context("missing stages")?;
    assert_eq!(stages.last().context("missing check")?["action"], "verify");
    let mut ctl = controller(&repo);
    ctl.options.can_ask = false;
    let end = ctl.round(&mut team)?.context("missing final proof")?;
    assert_eq!(end.ticket.bug, run.ticket.bug);
    assert_eq!(end.outcome, Outcome::Unproven);
    let partner = ctl.round(&mut team)?.context("missing partner proof")?;
    assert_ne!(partner.ticket.bug, run.ticket.bug);
    assert_eq!(partner.outcome, Outcome::Unproven);
    assert!(open_bugs(&repo, true)?.is_empty());
    assert!(repo.deliveries()?.is_empty());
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
    pair::waiting(&repo, case)?;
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
    let after_split = u32::from(end == "stale");
    assert_eq!(probe.verify_calls, 1 + after_split, "missed a test recheck");
    if end == "landed" {
        repo.git(&["reset", "-q", "--hard", &host.main])?;
        let guarded = replayed(&repo, case)?;
        assert!(guarded.is_empty(), "the project has tests of its own");
        commit(&repo, path, None)?;
        let guards = replayed(&repo, case)?;
        assert_eq!(guards.len(), 2, "both bugs need their saved probes");
        assert!(guards.iter().any(|probe| probe == case.probe));
        assert!(
            guards
                .iter()
                .any(|probe| probe.contains("negative balance"))
        );
    }
    Ok(())
}

fn replayed(repo: &Repo, case: Sample) -> Result<Vec<String>> {
    let found = repo.discover(None)?;
    let plan = repo.plan_for_target(found, case.runtime, case.path, None, None)?;
    assert_eq!(plan.target, case.path);
    Ok(plan
        .guards
        .into_iter()
        .map(|(_, claim)| claim.probe)
        .collect())
}

fn unproven(root: &Path, case: Sample) -> Result<(Repo, u64, RebaseProbe)> {
    let repo = init(root, case)?;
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
    Ok((repo, id, probe))
}

fn check_seats(case: Sample) -> Result<()> {
    let turns = symbiote_engine::check_turns()?;
    let dir = tempdir()?;
    let (repo, _, mut probe) = unproven(dir.path(), case)?;
    let bug = resume::found(case, None)?;
    let waiting = repo.add_row(&bug.clone().draft())?;
    let offered =
        || -> Result<bool> { Ok(repo.offered(ANY_TIME)?.iter().any(|row| row.id == waiting)) };
    let hold = |nr, step| -> Result<u64> {
        let mut bug = bug.clone();
        bug.target = Some(format!("source{nr}.ts"));
        let id = repo.add_row(&bug.draft())?;
        intent::hold(&repo, id, step)?;
        Ok(id)
    };
    for nr in 0..turns {
        hold(nr, Action::Verify)?;
    }
    for nr in 0..2 {
        let extra = hold(turns + nr, Action::Prove)?;
        assert!(
            !repo.is_recheck_due(ANY_TIME),
            "a re-check skipped the line"
        );
        let end = "UPDATE stage SET record = json_set(record, '$.duration_ms', 1)
            WHERE run = (SELECT run FROM line WHERE id = ?1)";
        assert_eq!(repo.write(end, [extra])?, 1);
        assert!(offered()?);
        let fix = repo.take_recheck(ANY_TIME, false, &|_| false);
        let fix = fix.context("the last seat went unused")?;
        assert!(!offered()?, "a claimed re-check left its seat empty");
        fix.run(&repo, &mut probe)??;
        assert!(offered()?, "a re-check kept its seat");
    }
    hold(turns + 2, Action::Prove)?;
    assert_eq!((probe.dispatches, probe.verify_calls), (2, 1));
    assert!(!repo.is_recheck_due(ANY_TIME));
    Ok(())
}

fn pools(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, probe) = unproven(dir.path(), case)?;
    for checks in [None, Some(true)] {
        let mut control = controller(&repo);
        control.options.can_ask = false;
        control.options.checks = checks;
        control.options.rechecks = false;
        let next = control.pick(&mut Held::new(), probe.models())?;
        assert!(next.is_none_or(|task| task.run != id));
        assert!(repo.is_recheck_due(ANY_TIME));
    }
    let bug = resume::found(case, None)?;
    repo.add_row(&bug.draft())?;
    let mut control = controller(&repo);
    control.options.can_ask = false;
    control.options.check_turn(3, Stage::Find);
    assert_eq!(control.options.turn, Some(Stage::Find));
    let next = control.pick(&mut Held::new(), probe.models())?;
    assert_eq!(next.map(|task| task.run), Some(id));
    let dir = tempdir()?;
    let (repo, [older, newer]) = competing(dir.path(), case, 0)?;
    assert_eq!(repo.write(shared::RATE, (newer, "critical", 2))?, 1);
    let mut control = controller(&repo);
    control.options.can_ask = false;
    control.options.check_turn(3, Stage::Find);
    let mut held = Held::new();
    let urgent = control.pick(&mut held, probe.models())?;
    assert_eq!(urgent.map(|task| task.run), Some(newer));
    let ordinary = control.pick(&mut held, probe.models())?;
    assert_eq!(ordinary.map(|task| task.run), Some(older));
    Ok(())
}

fn competing_burst(root: &Path, case: Sample, pushed: usize) -> Result<(queued::Burst, [u64; 2])> {
    let (mut run, ids) = approved::two(root, case)?;
    let repo = &run.repo;
    advance(repo, case, Change::Overlap)?;
    run.host.main = repo.base()?.head;
    let id = ids[pushed];
    assert_eq!(repo.write(shared::RATE, (id, "critical", 1))?, 1);
    for _ in 0..2 {
        repo.accept(id, || Ok(&mut run.host))?;
    }
    let open = repo.deliveries()?;
    assert_eq!(open.len(), 2);
    let checking = open[pushed].approval()?;
    assert!(checking.phase.sha().is_some());
    assert!(json!(checking)["proven_on"].is_string());
    assert!(open[1 - pushed].approval()?.phase.sha().is_none());
    for (nr, id) in ids.into_iter().enumerate() {
        assert_eq!(repo.write(shared::RATE, (id, "medium", nr + 1))?, 1);
    }
    Ok((run, ids))
}

fn competing(root: &Path, case: Sample, pushed: usize) -> Result<(Repo, [u64; 2])> {
    let (run, ids) = competing_burst(root, case, pushed)?;
    assert!(ids[0] > 0 && ids[1] > 0);
    assert_ne!(ids[0], ids[1]);
    Ok((run.repo, ids))
}

fn lane_first(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [older, newer]) = competing(dir.path(), case, 1)?;
    let mut control = controller(&repo);
    control.options.can_ask = false;
    control.options.check_turn(0, Stage::Fix);
    let mut held = Held::new();
    let first = control.pick(&mut held, &[])?;
    assert_eq!(first.map(|task| task.run), Some(newer));
    let second = control.pick(&mut held, &[])?;
    assert_eq!(second.map(|task| task.run), Some(older));
    Ok(())
}

pub(super) fn side_by_side(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = competing_burst(dir.path(), case, 0)?;
    let main = run.repo.base()?.head;
    let mut control = controller(&run.repo);
    control.options.can_ask = false;
    control.options.check_turn(0, Stage::Fix);
    let mut held = Held::new();
    let one = control.pick(&mut held, &[])?.context("first recheck")?;
    let two = control.pick(&mut held, &[])?.context("second recheck")?;
    assert_eq!((one.run, two.run), (first, second));
    let repo = &run.repo;
    let (r1, r2) = std::thread::scope(|scope| -> Result<_> {
        let mut p1 = RebaseProbe::new(case, Verdict::Approve)?;
        let mut p2 = RebaseProbe::new(case, Verdict::Approve)?;
        let work = |repo: &Repo, task, probe: &mut RebaseProbe| -> Result<_> {
            let mut ctl = Controller {
                repo,
                options: options(),
                emit: &mut |_| {},
            };
            let done = ctl.work(task, probe)?;
            let record = done.break_value().context("not one step a task")?;
            Ok((record, probe.dispatches))
        };
        let t1 = scope.spawn(move || work(repo, one, &mut p1));
        let t2 = scope.spawn(move || work(repo, two, &mut p2));
        let a = t1.join().expect("first thread")?;
        let b = t2.join().expect("second thread")?;
        Ok((a, b))
    })?;
    assert_eq!(
        (r1.0.ticket.id, r1.0.outcome, r1.1),
        (first, Outcome::Ready, 1)
    );
    assert_eq!(
        (r2.0.ticket.id, r2.0.outcome, r2.1),
        (second, Outcome::Ready, 1)
    );
    for id in [first, second] {
        let tried = run.repo.inspect(id, false)?;
        assert_eq!(tried["run"]["base"]["head"], main);
        assert_eq!(
            resume::told(&tried["prior_attempts"]),
            json!([["prove", "reproduced"]])
        );
    }
    for _ in 0..4 * SETTLE_STEPS_MAX {
        let Some(id) = run.due()? else {
            break;
        };
        run.step(id)?;
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    }
    assert!(run.repo.approvals()?.is_empty(), "left a fix behind");
    assert_eq!(run.host.merges, 2);
    for id in [first, second] {
        assert_eq!(run.repo.inspect(id, false)?["outcome"], "landed");
    }
    moved_after_claim(case)?;
    both_moved_after_claim(case)
}

fn moved_after_claim(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = competing(dir.path(), case, 0)?;
    let main = repo.base()?.head;
    let mut control = controller(&repo);
    control.options.can_ask = false;
    control.options.check_turn(0, Stage::Fix);
    let mut held = Held::new();
    let pushed = control.pick(&mut held, &[])?.context("pushed recheck")?;
    let waiting = control.pick(&mut held, &[])?.context("waiting recheck")?;
    assert_eq!((pushed.run, waiting.run), (first, second));
    let mut p1 = RebaseProbe::new(case, Verdict::Approve)?;
    let done = controller(&repo)
        .work(pushed, &mut p1)?
        .break_value()
        .context("pushed step")?;
    assert_eq!(
        (done.ticket.id, done.outcome, p1.dispatches),
        (first, Outcome::Ready, 1)
    );
    advance(&repo, case, Change::Disjoint)?;
    let mut p2 = RebaseProbe::new(case, Verdict::Approve)?;
    let done = controller(&repo)
        .work(waiting, &mut p2)?
        .break_value()
        .context("waiting step")?;
    assert_eq!(
        (done.ticket.id, done.outcome, p2.dispatches),
        (second, Outcome::Interrupted, 0)
    );
    let kept = repo.inspect(first, false)?;
    assert_eq!(kept["run"]["base"]["head"], main);
    assert_eq!(
        resume::told(&kept["prior_attempts"]),
        json!([["prove", "reproduced"]])
    );
    let open = repo.deliveries()?;
    let rested = open
        .iter()
        .find(|row| row.run == Some(second))
        .context("missing waiting approval")?;
    assert_eq!(rested.state, symbiote_engine::line::Progress::Waiting);
    let left = &json!(rested.approval()?)["left"];
    assert_eq!(left["cut_offs"], 0);
    assert!(left["after_ms"].as_u64().unwrap_or(0) > 0);
    let skipped = repo.inspect(second, false)?;
    assert!(skipped["prior_attempts"].is_null());
    Ok(())
}

fn both_moved_after_claim(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = competing(dir.path(), case, 0)?;
    let mut control = controller(&repo);
    control.options.can_ask = false;
    control.options.check_turn(0, Stage::Fix);
    let mut held = Held::new();
    let pushed = control.pick(&mut held, &[])?.context("pushed recheck")?;
    let waiting = control.pick(&mut held, &[])?.context("waiting recheck")?;
    assert_eq!((pushed.run, waiting.run), (first, second));
    advance(&repo, case, Change::Disjoint)?;
    for (task, expected) in [(pushed, first), (waiting, second)] {
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        let done = controller(&repo)
            .work(task, &mut probe)?
            .break_value()
            .context("recheck step")?;
        assert_eq!(
            (done.ticket.id, done.outcome, probe.dispatches),
            (expected, Outcome::Interrupted, 0)
        );
    }
    let open = repo.deliveries()?;
    assert_eq!(open.len(), 2);
    for row in &open {
        assert_eq!(row.state, symbiote_engine::line::Progress::Waiting);
        let left = &json!(row.approval()?)["left"];
        assert_eq!(left["cut_offs"], 0);
        assert!(left["after_ms"].as_u64().unwrap_or(0) > 0);
    }
    Ok(())
}

pub(super) fn retries_last(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [older, newer, pushed]) = queued::pending::<3>(dir.path(), case)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    assert_eq!(repo.write(shared::RATE, (pushed, "critical", 1))?, 1);
    for _ in 0..2 {
        repo.accept(pushed, || Ok(&mut host))?;
    }
    for (nr, id) in [older, newer, pushed].into_iter().enumerate() {
        assert_eq!(repo.write(shared::RATE, (id, "medium", nr + 1))?, 1);
    }
    let mark = [
        "UPDATE line SET body = json_set(body, '$.batch', id)
            WHERE kind = 'approval' AND run = ?1",
        "UPDATE line SET body = json_set(json_remove(body, '$.batch'), '$.tries', 1)
            WHERE kind = 'approval' AND run = ?1",
    ];
    for sql in mark {
        assert_eq!(repo.write(sql, [older])?, 1);
        let mut control = controller(&repo);
        control.options.can_ask = false;
        control.options.check_turn(0, Stage::Fix);
        let mut held = Held::new();
        let first = control.pick(&mut held, &[])?;
        assert_eq!(first.map(|task| task.run), Some(pushed));
        let second = control.pick(&mut held, &[])?;
        assert_eq!(second.map(|task| task.run), Some(newer));
        assert!(repo.recover(&|run| *run == newer)?.is_empty());
        let third = control.pick(&mut held, &[])?;
        assert_eq!(third.map(|task| task.run), Some(older));
        assert!(repo.recover(&|_| false)?.is_empty());
    }
    Ok(())
}

fn in_turn(case: Sample) -> Result<()> {
    let played = abreast(&[1, 2, 3], |&width| {
        let dir = tempdir()?;
        let (repo, id, probe) = unproven(dir.path(), case)?;
        let mut controller = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        let places = Places {
            width,
            share: width,
            elsewhere: width - 1,
            hunting: 0,
            asking: 0,
            turn: Some(Stage::Find),
        };
        controller.options.hunts = Batch::default().hunts(places);
        controller.options.turn = places.turn;
        let hunt = controller.pick(&mut held, probe.models())?;
        let hunt = hunt.context("nothing takes the ordinary turn")?;
        assert_ne!(hunt.run, id, "no hunt at {width} places");
        assert_eq!(repo.working()?[0].action.stage(), Stage::Find);
        controller.options.turn = None;
        let next = controller.pick(&mut held, probe.models())?;
        assert_eq!(next.map(|next| next.run), Some(id), "lost a re-check");
        Ok(())
    });
    played.map(drop)
}

fn beside(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id, mut probe) = unproven(dir.path(), case)?;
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
    assert!(!repo.is_recheck_due(ANY_TIME));
    Ok(())
}

fn outrun(case: Sample, is_paused: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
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
    assert_eq!((probe.dispatches, host.merges), (2, 1));
    Ok(())
}

fn overtaken(case: Sample, change: Change, is_elsewhere: bool, is_renewed: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, mut team) = written(case, dir.path())?;
    told::approve(&repo, &json!(repo.rows(Some(Kind::Fix), None)?[0]))?;
    if is_elsewhere {
        repo.git(&["switch", "-qc", "elsewhere"])?;
    }
    let before = repo.base()?.head;
    advance(&repo, case, change)?;
    let main = repo.base()?.head;
    let run = if change == Change::Conflict {
        let moved = Sample {
            before: "n > limit",
            after: "n < limit",
            ..case
        };
        let mut writer = redone::team(moved, own_test(moved), false)?;
        let task = replacement(&repo, &writer)?;
        assert_eq!(repo.working()?[0].action, Action::Repair);
        let proof = repo.rows(Some(Kind::Proof), None)?.remove(0);
        let saved = json!(proof)["body"]["attempts"].clone();
        assert_eq!(saved["retries"]["repairs"], 0);
        assert!(saved["correction"]["patch_error"].is_string());
        assert!(controller(&repo).work(task, &mut writer)?.is_continue());
        finished(&repo, &mut writer)?
    } else {
        finished(&repo, &mut team)?
    };
    assert_eq!(run.outcome, Outcome::Ready);
    let base = [&before, &main][usize::from(is_renewed)];
    assert_eq!(&run.ticket.base.head, base, "checked on the wrong version");
    let shown = repo.inspect(run.ticket.id, true)?;
    assert_eq!(shown["evidence"]["run"]["base"], shown["run"]["base"]);
    let given = repo.rows(Some(Kind::Approval), None)?.pop();
    let is_stale = given.is_some_and(|row| row.outcome == Some(Outcome::Stale));
    assert_eq!(is_stale, is_renewed, "approved another version");
    if !is_renewed {
        return Ok(());
    }
    let mut host = MemHost {
        main,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let settled = follow(&repo, run.ticket.id, &mut host, &mut probe)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    assert_eq!((host.merges, probe.dispatches), (1, 0), "checked twice");
    Ok(())
}

pub(super) fn with_tests(case: Sample) -> Sample {
    Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..case
    }
}

fn replacement(repo: &Repo, writer: &impl Workers) -> Result<symbiote_engine::Task> {
    let mut ctl = controller(repo);
    let mut held = Held::new();
    if let Some(task) = ctl.pick(&mut held, writer.models())? {
        return Ok(task);
    }
    let pending = repo.piles()?;
    assert_eq!(pending.piles.len(), 1);
    assert_eq!(pending.piles[0].bugs.len(), 2);
    ctl.pick(&mut held, writer.models())?
        .context("no replacement")
}

fn spent(case: Sample, paid: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = written(case, dir.path())?;
    let moved = Sample {
        before: "n > limit",
        after: "n < limit",
        ..case
    };
    let limit = if paid { 2 } else { symbiote_core::REPAIRS_MAX };
    let mut ctl = controller(&repo);
    for conflict in 1..=limit {
        let now = if conflict % 2 == 1 {
            advance(&repo, case, Change::Conflict)?;
            moved
        } else {
            commit(&repo, case.path, Some(case.source))?;
            case
        };
        let mut writer = redone::team(now, own_test(now), false)?;
        let task = replacement(&repo, &writer)?;
        if conflict == limit {
            assert!(repo.working()?.is_empty(), "another writer after the limit");
            let end = ctl
                .work(task, &mut writer)?
                .break_value()
                .context("still writing")?;
            assert_eq!(end.outcome, Outcome::NoRepair);
            assert!(repo.deliveries()?.is_empty());
            if paid {
                assert!(open_bugs(&repo, true)?.is_empty());
            }
            return Ok(());
        }
        let id = task.run;
        assert_eq!(repo.working()?[0].action, Action::Repair);
        assert!(ctl.work(task, &mut writer)?.is_continue());
        if paid {
            exhaust(&repo, id)?;
        }
    }
    bail!("kept replacing drafts")
}

fn unpaid(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, team) = written(case, dir.path())?;
    let before = repo.base()?.head;
    advance(&repo, case, Change::Conflict)?;
    let mut ctl = controller(&repo);
    ctl.options.can_ask = false;
    let task = ctl.pick(&mut Held::new(), team.models())?;
    let id = task.context("a free check waits for money")?.run;
    assert_eq!(repo.working()?[0].action, Action::Verify);
    assert_eq!(repo.inspect(id, false)?["run"]["base"]["head"], before);
    Ok(())
}

pub(super) fn exhaust(repo: &Repo, id: u64) -> Result<()> {
    let cost = symbiote_core::Severity::Critical.limit_nano_usd();
    let bill = "UPDATE stage SET record = json_set(record, '$.meter.estimated_nano_usd', ?1)
        WHERE run = ?2 AND record ->> '$.action' = 'prove'";
    assert_eq!(repo.write(bill, [cost, id])?, 1);
    Ok(())
}

pub(super) fn cut_off() -> Result<()> {
    let dir = tempdir()?;
    let case = with_tests(bun());
    parts(&[
        || spent(with_tests(bun()), true),
        || spent(with_tests(bun()), false),
        || unpaid(with_tests(bun())),
    ])?;
    let (repo, team) = written(case, dir.path())?;
    let fix = repo.rows(Some(Kind::Fix), None)?.remove(0);
    let id = fix.run.context("no waiting round")?;
    for attempt in 1..=3 {
        if attempt == 3 {
            advance(&repo, case, Change::Overlap)?;
        }
        let task = controller(&repo).pick(&mut Held::new(), team.models())?;
        assert_eq!(task.context("no verification")?.run, id);
        assert_eq!(repo.recover(&|_| false)?, [id]);
    }
    let run = repo.inspect(id, false)?;
    assert_eq!(run["run"]["base"]["head"], repo.base()?.head);
    assert_eq!(run["outcome"], "interrupted", "renewal reset the limit");
    Ok(())
}

pub(super) fn unreadable() -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempdir()?;
    let case = with_tests(bun());
    let (repo, team) = written(case, dir.path())?;
    let before = repo.base()?.head;
    let fix = repo.rows(Some(Kind::Fix), None)?.remove(0);
    let id = fix.run.context("no waiting round")?;
    fs::write(dir.path().join(OsStr::from_bytes(b"other-\xff")), "extra")?;
    repo.git(&["add", "-A"])?;
    advance(&repo, case, Change::Disjoint)?;
    let diff = ["diff", "--name-only", "--no-renames", "-z", &before, "HEAD"];
    assert!(repo.git(&diff).is_err(), "expected an unreadable path");
    let task = controller(&repo).pick(&mut Held::new(), team.models())?;
    assert_eq!(task.context("diff error stopped verification")?.run, id);
    assert_eq!(repo.working()?[0].action, Action::Verify);
    assert_eq!(repo.inspect(id, false)?["run"]["base"]["head"], before);
    Ok(())
}

pub(super) fn unkept() -> Result<()> {
    let dir = tempdir()?;
    let case = with_tests(bun());
    let wider = json!({"retain_regression":true,"max_files":2});
    let named = json!({"hardening_paths":["range.test.ts"],"max_files":2});
    approved(case, wider, Outcome::Ready)?;
    approved(case, named, Outcome::Interrupted)?;
    let (repo, mut team) = written(case, dir.path())?;
    advance(&repo, case, Change::Overlap)?;
    let mut controller = controller(&repo);
    let task = controller.pick(&mut Held::new(), team.models())?;
    let task = task.context("no work")?;
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    probe.twist = Some(Twist::Late);
    assert!(controller.work(task, &mut probe)?.is_continue());
    let proof = repo.rows(Some(Kind::Proof), None)?.remove(0);
    assert_eq!(proof.state, symbiote_engine::line::Progress::Waiting);
    let policy = dir.path().join(".git/policy.json");
    let id = proof.run.context("no proof")?;
    fs::write(
        &policy,
        r#"{"retain_regression":true,"exclude":["range.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let run = finished(&repo, &mut team)?;
    assert_eq!((run.ticket.id, run.outcome), (id, Outcome::Interrupted));
    let task = controller.pick(&mut Held::new(), team.models())?;
    let next = task.context("lost the bug")?.run;
    assert_ne!(id, next);
    assert_eq!(repo.working()?[0].action, Action::Prove);
    assert_eq!(
        repo.inspect(next, false)?["run"]["bug"],
        json!(run.ticket.bug)
    );
    Ok(())
}

fn approved(case: Sample, rules: Value, end: Outcome) -> Result<()> {
    let dir = tempdir()?;
    let (repo, mut team) = written(case, dir.path())?;
    commit(&repo, "range.test.ts", Some("export const prior = 1\n"))?;
    for action in [Action::Verify, Action::Review] {
        let mut controller = controller(&repo);
        let task = controller.pick(&mut Held::new(), team.models())?;
        let task = task.context("missing step")?;
        assert_eq!(repo.working()?[0].action, action);
        controller.options.stop = &|| true;
        assert!(controller.work(task, &mut team)?.is_continue());
    }
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, rules.to_string())?;
    repo.policy(Some(&policy))?;
    if end == Outcome::Ready {
        let unsaved = "UPDATE run SET record = json_remove(record, '$.knobs.file_rules')";
        assert!(repo.write(unsaved, [])? > 0);
    }
    let run = finished(&repo, &mut team)?;
    assert_eq!(run.outcome, end, "lost approval or allowed another repair");
    Ok(())
}

fn controller(repo: &Repo) -> Controller<'_> {
    Controller {
        repo,
        options: options(),
        emit: Box::leak(Box::new(|_| {})),
    }
}

fn finished(repo: &Repo, team: &mut impl Workers) -> Result<Record> {
    let mut ctl = controller(repo);
    if let Some(run) = ctl.round(team)? {
        return Ok(run);
    }
    ctl.round(team)?.context("missing round after regrouping")
}

fn written(case: Sample, root: &Path) -> Result<(Repo, impl Workers + use<>)> {
    drafted(case, root, own_test(case))
}

fn drafted(case: Sample, root: &Path, edit: Value) -> Result<(Repo, impl Workers + use<>)> {
    let repo = init(root, case)?;
    switch_on(&repo)?;
    crate::delivery::preflight(&repo)?;
    pair::waiting(&repo, case)?;
    let mut team = redone::team(case, edit, false)?;
    for _ in 0..STEPS_MAX {
        if !repo.rows(Some(Kind::Fix), None)?.is_empty() {
            return Ok((repo, team));
        }
        let mut controller = controller(&repo);
        let task = controller.pick(&mut Held::new(), team.models())?;
        let task = task.context("no work")?;
        drop(controller.work(task, &mut OneFind(&mut team))?);
    }
    bail!("no fix written in {STEPS_MAX} steps")
}

fn own_test(case: Sample) -> Value {
    let fix = [case.path, case.before, case.after];
    let mut edit = edits(&[fix, ["range.test.ts", "", case.probe]]);
    edit["test"] = json!("limit");
    edit["invariant"] = json!("The lower number wins.");
    edit
}

fn moved(case: Sample, change: Change, failures: u32, (end, paid): (&str, u32)) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    switch_on(&repo)?;
    crate::delivery::preflight(&repo)?;
    pair::waiting(&repo, case)?;
    let id = redone::round(&repo, case, own_test(case), false)?.ticket.id;
    advance(&repo, case, change)?;
    let main = repo.base()?.head;
    let mut host = MemHost {
        main: main.clone(),
        failures,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    if change == Change::Overlap {
        for _ in 0..2 {
            deliver(&repo, id, &mut host, &mut probe)?;
        }
        let approved = "INSERT INTO attempt SELECT run, 0,
            json_set(record, '$.started_ms', (SELECT max(record ->> '$.started_ms') + 1
                FROM stage WHERE run = ?1))
            FROM stage WHERE run = ?1 AND record ->> '$.action' = 'review'";
        assert_eq!(repo.write(approved, [id])?, 1);
        assert_eq!(probe.dispatches, 0);
    }
    let repo = Repo::open(&repo.root)?;
    if failures > 0 {
        assert_eq!(change, Change::Disjoint);
        for _ in 0..SETTLE_STEPS_MAX {
            if repo.is_recheck_due(ANY_TIME) {
                break;
            }
            deliver(&repo, id, &mut host, &mut probe)?;
        }
        assert_eq!((probe.dispatches, probe.verify_calls), (0, 0));
        assert_eq!(host.merges, 0);
        assert!(repo.is_recheck_due(ANY_TIME));
    }
    let settled = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled, (end.to_owned(), 0));
    assert_eq!(host.merges, u32::from(end == "landed"));
    let checks = (probe.dispatches, probe.verify_calls);
    let split = u32::from(failures > 0);
    assert_eq!(checks, (2 * paid + 3 * split, paid + split));
    assert_eq!(probe.inner.model.reviews, 2 * split as usize);
    let pushed_on = &repo.inspect(id, false)?["run"]["base"]["head"];
    assert_eq!(*pushed_on, main, "never moved to the newer main");
    Ok(())
}
