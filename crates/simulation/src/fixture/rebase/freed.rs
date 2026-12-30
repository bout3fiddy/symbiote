use super::*;
use symbiote_providers::catalog::MODELS;

const TWO: &str = "export const clampToMaximum = (n: number, limit: number) => Math.max(n, limit)\n\
    \n\n\n\n\n\nexport const raiseToMinimum = (n: number, limit: number) => Math.min(limit, n)\n";
const PROBE: &str = "import { test, expect } from 'bun:test'\n\
    import { raiseToMinimum } from './range'\n\
    test('floor', () => expect(raiseToMinimum(3, 9)).toBe(9))\n";

pub(super) fn replay(case: Sample) -> Result<()> {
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
    together(first, second, false)?;
    let clash = Sample {
        after: "Math.max(limit, clampToMaximum(n, limit))",
        ..second
    };
    together(first, clash, true)?;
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
    assert_eq!(*known, [words], "a merged fix still counts as open");
    let ended = again(repo, second, 2)?.context("kept a proof from before the fix")?;
    assert_eq!(ended.outcome, Outcome::Stale);
    let next = again(repo, second, 2)?.context("waited for main's checks")?;
    assert_eq!(next.outcome, Outcome::Ready);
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
    let inv = repo.discover(Some(first.runtime))?;
    let plan = repo.plan_for_target(inv, first.runtime, first.path, None, None)?;
    assert_eq!(plan.guards.len(), 1);
    assert_eq!(plan.guards[0].0, next.ticket.id);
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
    assert_eq!(*told, 1, "nobody hears of the red main");
    waits(host, probe)?;
    host.red = false;
    let (settled, _) = follow(repo, second, host, probe)?;
    assert_eq!((&*settled, host.merges), ("landed", 2));
    assert_eq!(probe.verify_calls, 0, "proved again on the same main");
    Ok(())
}

fn together(first: Sample, second: Sample, clash: bool) -> Result<()> {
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
    let mut team = redone::team(first, upper, false)?;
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
    let review = ctl.pick(&mut Held::new(), MODELS)?.context("no review")?;
    assert_eq!(repo.working()?[0].action, Action::Review);
    let one = review.run;
    let mut bug = resume::found(second, None)?;
    bug.claim.as_mut().context("missing claim")?.severity = Some(symbiote_core::Severity::High);
    repo.add_row(&bug.draft())?;
    let lower = edit(second, "lower", "raiseToMinimum(3, 9)");
    let two = redone::round(&repo, second, lower, false)?;
    assert_eq!(two.outcome, Outcome::Ready);
    assert_ne!(one, two.ticket.id);
    assert_eq!(repo.working()?[0].id, one);
    assert!(ctl.work(review, &mut team)?.is_break());
    check_pair(&repo, first, [one, two.ticket.id], clash)
}

fn check_pair(repo: &Repo, first: Sample, [one, id]: [u64; 2], clash: bool) -> Result<()> {
    let mut probe = RebaseProbe::new(first, Verdict::Together(clash))?;
    let mut host = MemHost::at(repo.base()?.head);
    assert_eq!(
        follow(repo, one, &mut host, &mut probe)?,
        ("landed".into(), 0)
    );
    repo.git(&["merge", "-q", "--ff-only", &host.main])?;
    intent::commit(repo, "elsewhere.ts", Some("export const unrelated = 1\n"))?;
    host.main = repo.base()?.head;
    let end = follow(repo, id, &mut host, &mut probe)?;
    assert_eq!(
        repo.inspect(id, false)?["run"]["base"]["head"],
        repo.base()?.head
    );
    assert_eq!((probe.dispatches, probe.verify_calls), (3, 1));
    assert_eq!(probe.inner.model.reviews, 2 + usize::from(clash));
    if clash {
        assert_eq!(end, ("rejected".into(), 0));
        assert_eq!(host.merges, 1);
        let sql = "SELECT body -> '$.attempts.failures' FROM line WHERE run=?1 AND kind='fix'";
        assert!(
            repo.read::<Value>(sql, [id])?
                .iter()
                .any(|case| case.to_string().contains(WHY))
        );
        return Ok(());
    }
    assert_eq!(end, ("landed".into(), 0));
    assert_eq!(host.merges, 2);
    repo.git(&["merge", "-q", "--ff-only", &host.main])?;
    let tests = fixture_text(repo.root.join("range.test.ts"))?;
    for name in ["upper", "lower"] {
        assert_eq!(tests.matches(name).count(), 1);
    }
    Ok(())
}

const WHY: &str = "range.ts:8 now calls line 1. raiseToMinimum(12, 9) returns 9 instead of 12.";

pub(super) fn vote(payload: Value, nr: usize, clash: bool) -> Result<Value> {
    let told = payload["instructions"]
        .as_str()
        .context("missing question")?;
    assert!(told.contains("approved on an earlier main"));
    assert!(told.contains("The checks that ran passed."));
    assert!(!told.contains("CLAIM CHECK") && !told.contains("ADVERSARIAL"));
    let diff = payload["landed"].as_str().context("missing difference")?;
    assert!(diff.contains("-export const clampToMaximum"));
    assert!(diff.contains("+export const clampToMaximum"));
    assert!(diff.contains("+test('upper'"));
    assert!(!diff.contains("elsewhere.ts") && !diff.contains("test('lower'"));
    assert_eq!(payload["dispute"].is_object(), nr == 3);
    if clash && nr > 1 {
        Ok(response(
            json!({"approve":false,"reason":"regression","summary":WHY}),
        ))
    } else {
        Ok(response(json!({"approve":true,"reason":"supported"})))
    }
}
