use super::*;
use symbiote_providers::catalog::MODELS;

const TWO: &str = "export const clampToMaximum = (n: number, limit: number) => Math.max(n, limit)\n\
    \n\n\n\n\n\nexport const raiseToMinimum = (n: number, limit: number) => Math.min(limit, n)\n";
const PROBE: &str = "import { test, expect } from 'bun:test'\n\
    import { raiseToMinimum } from './range'\n\
    test('floor', () => expect(raiseToMinimum(3, 9)).toBe(9))\n";

pub(super) fn replay(case: Sample) -> Result<()> {
    rider(case)?;
    let first = Sample {
        source: TWO,
        before: "Math.max(n, limit)",
        after: "Math.min(n, limit)",
        ..case
    };
    let second = Sample {
        probe: PROBE,
        before: "Math.min(limit, n)",
        after: "Math.max(limit, n)",
        ..first
    };
    abreast(&["lower", "upper", "overlap"], |title| {
        together(first, second, title)
    })?;
    watched(first, second)
}

fn watched(first: Sample, second: Sample) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), first)?;
    origin.git(&["config", "receive.denyCurrentBranch", "ignore"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    repo.git(&["config", "user.name", "Host"])?;
    repo.git(&["config", "user.email", "host@localhost"])?;
    let id = proposal(repo, first, Change::Overlap)?.ticket.id;
    let old = repo.base()?.head;
    let words = "a number below the limit comes back";
    report(repo, words, Some(second.path), Some(PROBE.to_owned()))?;
    wait_for_main(repo, second)?;
    report(repo, pair::FLOOR, Some(second.path), Some(floor_probe()))?;
    wait_for_main(repo, second)?;
    let mut host = MemHost {
        main: old.clone(),
        real: Some(Repo::open(&repo.root)?),
        main_running: true,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(first, Verdict::Approve)?;
    for _ in 0..SETTLE_STEPS_MAX {
        if host.merges > 0 {
            break;
        }
        deliver(repo, id, &mut host, &mut probe)?;
    }
    assert_eq!((host.merges, repo.base()?.head), (1, old.clone()));
    let new = host.main.clone();
    repo.git(&["push", "-q", "origin", &format!("{new}:refs/heads/main")])?;
    let before = repo.discover(None)?;
    let watched = deliver(repo, id, &mut host, &mut probe)?;
    assert_eq!(watched["pending"]["phase"]["monitoring"], new);
    let chosen = repo.first(before, MODELS)?.1;
    assert!(
        chosen.is_none(),
        "chose a freed file on the main before the fix"
    );
    let plan = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(plan, Runtime::Bun)?;
    let known = &plan.advice.open_findings;
    assert_eq!(
        *known,
        [pair::FLOOR, words],
        "a merged fix still counts as open"
    );
    let next = renewed(repo, second)?;
    assert_eq!(
        next.ticket.base.head, new,
        "built on the main before the fix"
    );
    host.told.insert(old, Gate::Passed);
    turns_red(repo, (id, next.ticket.id), &mut host, &mut probe)?;
    repo.git(&["merge", "-q", "--ff-only", &host.main])?;
    repo.git(&["revert", "--no-edit", &new])?;
    let source = fixture_text(repo.root.join(first.path))?;
    assert_eq!(source, TWO.replace(second.before, second.after));
    guarded_pair(repo, first, next.ticket.id)
}

fn guarded_pair(repo: &Repo, first: Sample, lead: u64) -> Result<()> {
    let inv = repo.discover(Some(first.runtime))?;
    let plan = repo.plan_for_target(inv, first.runtime, first.path, None, None)?;
    assert_eq!(plan.guards.len(), 2);
    let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.landed_under' = ?1";
    let peers = repo.read::<u64>(sql, [lead])?;
    assert_eq!(peers.len(), 1);
    let mut guarded = plan.guards.iter().map(|guard| guard.0).collect::<Vec<_>>();
    guarded.sort_unstable();
    let mut expected = [lead, peers[0]];
    expected.sort_unstable();
    assert_eq!(guarded, expected);
    Ok(())
}

fn renewed(repo: &Repo, second: Sample) -> Result<Record> {
    let ended = again(repo, second, 2)?.context("kept a proof from before the fix")?;
    assert_eq!(ended.outcome, Outcome::Stale);
    let other = again(repo, second, 2)?.context("kept the second proof")?;
    assert_eq!(other.outcome, Outcome::Stale);
    assert_ne!(other.ticket.id, ended.ticket.id);
    let next = again(repo, second, 2)?.context("waited for main's checks")?;
    assert_eq!(next.outcome, Outcome::Ready);
    Ok(next)
}

fn rider(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let mut pair = shared::pair(dir.path(), case)?;
    let probe = case
        .probe
        .replace("12, 9", "15, 9")
        .replace("limit", "another");
    let repo = &pair.run.repo;
    report(repo, "a larger input escapes", Some(case.path), Some(probe))?;
    wait_for_main(repo, case)?;
    let id = repo.last_run()?;
    let probe = case.probe.replace("12, 9", "18, 9");
    report(repo, "a second input escapes", Some(case.path), Some(probe))?;
    wait_for_main(repo, case)?;
    let partner = repo.last_run()?;
    assert_ne!(id, partner);
    let tip = pair.push()?;
    pair.run.host.main_running = true;
    pair.run.step(pair.ids[0])?;
    let repo = &pair.run.repo;
    assert_eq!(pair.run.host.main, tip);
    let parent = repo.git(&["rev-parse", &format!("{tip}^")])?;
    assert_ne!(parent, repo.base()?.head);
    assert_ne!(repo.base()?.head, tip);
    let open = "SELECT json_quote(run) FROM line WHERE kind = 'proof' AND state = 'waiting'
        AND run IN (?1, ?2) ORDER BY run";
    assert_eq!(repo.read::<u64>(open, [id, partner])?, [id, partner]);
    let target = "UPDATE run SET record = json_set(record, '$.run.target', ?3)
        WHERE id IN (?1, ?2)";
    let offered = || {
        repo.offered(ANY_TIME)
            .map(|rows| rows.iter().any(|r| r.run == Some(id)))
    };
    assert!(!offered()?, "started a repair on the rider");
    assert_eq!(repo.write(target, (id, partner, "third.ts"))?, 2);
    assert!(offered()?);
    let group = "UPDATE line SET body = json_set(body, '$.step.repair.rest',
        json_array(json_object('target', ?2, 'run', ?3, 'proof', body -> '$.step.repair')))
        WHERE run = ?1 AND state = 'waiting'";
    assert_eq!(repo.write(group, (id, case.path, pair.ids[1]))?, 1);
    assert!(!offered()?, "offered an assembled repair on the rider");
    let undo = "UPDATE line SET body = json_remove(body, '$.step.repair.rest')
        WHERE run = ?1 AND state = 'waiting'";
    assert_eq!(repo.write(undo, [id])?, 1);
    assert_eq!(repo.write(target, (id, partner, case.path))?, 2);
    pair.run.host.main_running = false;
    let done = pair.run.step(pair.ids[0])?;
    assert_eq!(done["outcome"], "landed");
    let repo = &pair.run.repo;
    assert!(repo.approvals()?.is_empty());
    assert!(
        repo.offered(ANY_TIME)?.iter().any(|r| r.run == Some(id)),
        "finished approval still holds the rider"
    );
    repo.git(&["merge", "-q", "--ff-only", &tip])?;
    let stale = again(repo, case, 2)?.context("still holding the rider")?;
    assert_eq!(stale.outcome, Outcome::Stale);
    Ok(())
}

fn wait_for_main(repo: &Repo, second: Sample) -> Result<()> {
    let mut team = script(second)?;
    team.model.calls = 1;
    let mut emit = |_| {};
    let mut ctl = intent::controller(repo, &mut emit);
    for action in [Action::Prove, Action::Judge] {
        let task = ctl
            .pick(&mut Held::new(), MODELS)?
            .context("missing proof")?;
        assert_eq!(repo.working()?[0].action, action);
        assert!(ctl.work(task, &mut team)?.is_continue());
    }
    Ok(())
}

fn again(repo: &Repo, case: Sample, calls: usize) -> Result<Option<Record>> {
    let mut team = script(case)?;
    team.model.calls = calls;
    let mut ctl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    ctl.round(&mut team)
}

fn turns_red(
    repo: &Repo,
    (first, second): (u64, u64),
    host: &mut MemHost,
    probe: &mut RebaseProbe,
) -> Result<()> {
    (host.main_running, host.red) = (false, true);
    host.failed_twice(host.main.clone());
    let waits = |host: &mut MemHost, probe: &mut RebaseProbe| -> Result<()> {
        for _ in 0..SETTLE_STEPS_MAX {
            let step = deliver(repo, second, host, probe)?;
            assert_eq!(step["pending"]["tries"], 0, "blamed for a red main: {step}");
        }
        assert_eq!(host.merges, 1, "merged on a red main");
        Ok(())
    };
    waits(host, probe)?;
    let (settled, _) = follow(repo, first, host, probe)?;
    assert_eq!(settled, "landed");
    let receipt = repo.inspect(first, false)?["delivery"].clone();
    assert_eq!([&receipt["gate"], &receipt["own"]], ["failed", "failed"]);
    let told = &repo.report(200)?["north_star"]["came_back"];
    assert_eq!(*told, 2, "nobody hears of the red main");
    waits(host, probe)?;
    host.red = false;
    let (settled, _) = follow(repo, second, host, probe)?;
    assert_eq!((&*settled, host.merges), ("landed", 2));
    assert_eq!(probe.verify_calls, 0, "proved again on the same main");
    Ok(())
}

fn floor_probe() -> String {
    PROBE
        .replace("3, 9", "13, 9")
        .replace("toBe(9)", "toBe(13)")
        .replace("'floor'", "'above floor'")
}

fn together(first: Sample, second: Sample, title: &str) -> Result<()> {
    let dir = tempdir()?;
    let first = tested::with_tests(first);
    let repo = init(dir.path(), first)?;
    let path = "range.test.ts";
    let header = "import { test, expect } from 'bun:test'\nimport * as range from './range'\n";
    intent::commit(&repo, path, Some(header))?;
    hardening::switch_on(&repo)?;
    crate::delivery::preflight(&repo)?;
    let edit = |case: Sample, name: &str, call: &str| {
        let test = format!("test('{name}', () => expect(range.{call}).toBe(9))\n");
        let mut edit = edits(&[[case.path, case.before, case.after], [path, "", &test]]);
        edit["test"] = json!(name);
        edit["invariant"] = json!("Respect the limit.");
        edit
    };
    let upper = edit(first, "upper", "clampToMaximum(12, 9)");
    pair::waiting(&repo, first)?;
    let partner = repo.last_run()?;
    let mut team = Team {
        sandbox: Disposable::new(first)?,
        model: gates::Limited(redone::model(first, upper, false), false),
    };
    let mut emit = |_| {};
    let mut ctl = intent::controller(&repo, &mut emit);
    repo.add_row(&resume::found(first, None)?.draft())?;
    for action in [Action::Prove, Action::Judge, Action::Repair, Action::Verify] {
        let task = ctl
            .pick(&mut Held::new(), MODELS)?
            .context("missing work")?;
        assert_eq!(repo.working()?[0].action, action);
        assert!(ctl.work(task, &mut team)?.is_continue());
    }
    queued::pause(&repo, partner)?;
    let review = ctl.pick(&mut Held::new(), MODELS)?.context("no review")?;
    assert_eq!(repo.working()?[0].action, Action::Review);
    let one = review.run;
    let mut bug = resume::found(second, None)?;
    bug.claim.as_mut().context("missing claim")?.severity = Some(symbiote_core::Severity::High);
    pair::floor(&repo, second, &floor_probe())?;
    repo.add_row(&bug.draft())?;
    let mut lower = edit(second, title, "raiseToMinimum(3, 9)");
    if title == "overlap" {
        let line = TWO.split_inclusive('\n').next().context("first line")?;
        let added = format!("export const digits = 1\n{line}");
        let extra = json!({"path":first.path,"before":line,"after":added});
        lower["edits"].as_array_mut().context("edits")?.push(extra);
    }
    let mut lower_team = Team {
        sandbox: Disposable::new(second)?,
        model: gates::Limited(redone::model(second, lower, false), false),
    };
    let two = ctl.round(&mut lower_team)?.context("no lower draft")?;
    assert_eq!(two.outcome, Outcome::Ready);
    assert_ne!(one, two.ticket.id);
    assert_eq!(repo.working()?[0].id, one);
    assert!(ctl.work(review, &mut team)?.is_break());
    if title != "lower" {
        let mut host = MemHost::at(repo.base()?.head);
        let sent = repo.accept(one, || Ok(&mut host))?;
        assert!(sent["pending"]["phase"]["checking"].is_string());
        assert!(sent["pending"]["group"].is_null(), "{title} rode together");
        assert_eq!(repo.approvals()?.len(), 2);
        return Ok(());
    }
    check_pair(&repo, first, [one, two.ticket.id])
}

fn check_pair(repo: &Repo, first: Sample, [one, id]: [u64; 2]) -> Result<()> {
    let mut probe = RebaseProbe::new(first, Verdict::Approve)?;
    let mut host = MemHost::at(repo.base()?.head);
    host.real = Some(repo.clone());
    assert_eq!(
        follow(repo, one, &mut host, &mut probe)?,
        ("landed".into(), 0)
    );
    assert_eq!(repo.inspect(id, false)?["delivery"]["shared"], true);
    repo.git(&["merge", "-q", "--ff-only", &host.main])?;
    assert_eq!((probe.dispatches, host.merges), (0, 1));
    let source = fixture_text(repo.root.join(first.path))?;
    assert!(source.contains(first.after));
    assert!(source.contains("Math.max(limit, n)"));
    let tests = fixture_text(repo.root.join("range.test.ts"))?;
    for name in ["upper", "lower"] {
        assert_eq!(tests.matches(name).count(), 1);
    }
    Ok(())
}
