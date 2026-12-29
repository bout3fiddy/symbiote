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
    let mut host = MemHost {
        main: old.clone(),
        real: Some(Repo::open(&repo.root)?),
        main_running: true,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(first, Verdict::Approve)?;
    for _ in 0..SETTLE_STEPS_MAX {
        let next = again(repo, second, 1)?;
        assert!(next.is_none(), "worked on a file whose fix isn't on main");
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
    turns_red(repo, (id, next.ticket.id), &mut host, &mut probe)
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
