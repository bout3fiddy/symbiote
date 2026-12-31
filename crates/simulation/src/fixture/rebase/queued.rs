use super::*;
use symbiote_core::accept::TRIES_MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Main {
    Passes,
    PassesLate,
    Fails,
    FailsLate,
    Cancelled,
    Overtaken,
    Earlier,
    Blames,
    RedTwice,
    RedThrice,
    RedRuns,
}

pub(super) struct Burst {
    pub(super) repo: Repo,
    pub(super) host: MemHost,
    pub(super) probe: RebaseProbe,
}

impl Burst {
    pub(super) fn step(&mut self, id: u64) -> Result<Value> {
        deliver(&self.repo, id, &mut self.host, &mut self.probe)
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let ways = [
        Main::Passes,
        Main::PassesLate,
        Main::Fails,
        Main::FailsLate,
        Main::Cancelled,
        Main::Overtaken,
        Main::Earlier,
        Main::Blames,
        Main::RedTwice,
        Main::RedThrice,
        Main::RedRuns,
    ];

    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fill(&repo, &[another(case, "other")])?;
    let first = propose(&repo, another(case, "other"))?;
    let mut run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    run.step(first)?;
    let second = propose(&run.repo, case)?;
    run.step(first)?;
    assert_eq!(run.host.merges, 1);
    (run.host.main_running, run.host.branch_running) = (true, true);
    run.repo.git(&["reset", "--hard", &run.host.main])?;
    run.repo = Repo::open(&run.repo.root)?;
    assert!(run.repo.recover_workers()?.is_empty());
    assert_eq!(fixes(&run.repo, true)?, [first]);
    assert_eq!(fixes(&run.repo, false)?, [second]);

    assert_eq!(run.probe.dispatches, 0);
    assert!(run.host.real.is_none());
    abreast(&ways, |main| {
        let copy = tempdir()?;
        let private = Burst {
            repo: duplicate(dir.path(), copy.path())?,
            host: run.host.clone(),
            probe: RebaseProbe::new(case, Verdict::Approve)?,
        };
        burst(private, first, second, *main)
            .with_context(|| format!("second fix while main {main:?}"))
    })
    .map(drop)
}

fn burst(mut run: Burst, first: u64, second: u64, main: Main) -> Result<()> {
    let rebuilt = run.step(second)?;
    assert_eq!(rebuilt["pending"]["base"], run.host.main);
    for _ in 0..2 {
        let waiting = run.step(second)?;
        assert!(waiting["pending"]["phase"]["checking"].is_string());
        assert!(run.host.branch.is_some(), "not pushed beside main");
        let held = run.step(first)?;
        assert_eq!(held["pending"]["phase"]["monitoring"], run.host.main);
    }
    assert_eq!(run.probe.verify_calls, 1, "left the re-check for later");
    match main {
        Main::Passes => passes(run, first, second),
        Main::Fails => fails(run, first, second),
        Main::Cancelled => cancelled(run, first),
        Main::Overtaken | Main::Earlier => later(run, first, second, main),
        Main::Blames => blames(run, second),
        Main::RedTwice => confirms(run, (first, second), &[104, 106], None),
        Main::RedThrice => confirms(run, (first, second), &[104, 106, 108], None),
        Main::RedRuns => confirms(run, (first, second), &[105, 106, 108], Some(104)),
        _ => overtakes(run, (first, second), main == Main::FailsLate),
    }
}

fn later(mut run: Burst, first: u64, second: u64, main: Main) -> Result<()> {
    let earlier = run.host.main.clone();
    run.host.branch_running = false;
    run.step(second)?;
    assert_eq!(run.host.merges, 2);
    let own = if main == Main::Earlier {
        run.host.told.insert(earlier, Gate::Passed);
        run.step(second)?;
        assert_eq!(fixes(&run.repo, true)?, [second], "ignored a late pass");
        "passed"
    } else {
        run.host.main = "c".repeat(40);
        let merged = std::mem::take(&mut run.host.merged);
        run.host.told.insert(run.host.main.clone(), Gate::Passed);
        run.step(second)?;
        assert_eq!(fixes(&run.repo, true)?, [first, second], "unrelated pass");
        run.host.told.insert(earlier, Gate::Passed);
        run.step(second)?;
        assert_eq!(
            fixes(&run.repo, true)?,
            [first, second],
            "lost an earlier merge"
        );
        run.host.merged = merged;
        run.host.main = "d".repeat(40);
        "running"
    };
    run.host.told.insert(run.host.main.clone(), Gate::Passed);
    run.step(second)?;
    assert!(run.repo.approvals()?.is_empty(), "waited past a green main");
    for id in [first, second] {
        let receipt = &run.repo.inspect(id, false)?["delivery"];
        assert_eq!(receipt["outcome"], "landed");
        let expected = if id == first { "passed" } else { own };
        assert_eq!([&receipt["own"], &receipt["gate"]], [expected, "passed"]);
    }
    Ok(())
}

fn crowd(run: &mut Burst, first: u64) -> Result<()> {
    let repo = &run.repo;
    let shas = (101..=108_u64).map(|id| format!("{id:040x}"));
    run.host.merged.extend(shas);
    let newest = "UPDATE line SET body = json_set(body, '$.merged_nr', 9)
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(newest, [first])?, 1);
    let runs = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < 8)
        INSERT INTO run (id, record, proof, written)
        SELECT 100 + n, json_set(record, '$.run.id', 100 + n), proof, 100 + n
        FROM nr, run WHERE id = ?1";
    assert_eq!(repo.write(runs, [first])?, 8);
    let earlier = "INSERT INTO line (kind, same, words, added_by, run, body)
        SELECT kind, run.id, words, added_by, run.id, json_set(body, '$.merged_nr', run.id - 100,
            '$.phase.monitoring', format('%040x', run.id), '$.left.id', run.id,
            '$.branch', format('symbiote/%d-%.12s', run.id, body ->> '$.commit'))
        FROM line, run WHERE kind = 'approval' AND line.run = ?1 AND run.id > 100";
    assert_eq!(repo.write(earlier, [first])?, 8);
    Ok(())
}

fn overtakes(mut run: Burst, (first, second): (u64, u64), fails: bool) -> Result<()> {
    run.host.branch_running = false;
    crowd(&mut run, first)?;
    let earlier = run.host.main.clone();
    run.step(second)?;
    assert_eq!(run.host.merges, 2, "waited for main to finish");
    assert_eq!(fixes(&run.repo, true)?.len(), 10);
    assert!(run.step(first).is_err(), "looked at an earlier merge");
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..9 {
        run.host.checked.clear();
        let waiting = run.step(second)?;
        assert_eq!(waiting["pending"]["phase"]["monitoring"], run.host.main);
        assert_eq!(run.host.checked.len(), 2, "read the whole queue");
        assert_eq!(run.host.checked[0], run.host.main);
        assert!(
            seen.insert(run.host.checked[1].clone()),
            "skipped an earlier merge"
        );
    }
    run.host.main_running = false;
    let red = fails.then(|| (run.host.main.clone(), Gate::Failed));
    run.host.told.extend(red);
    run.step(second)?;
    let left = fixes(&run.repo, true)?;
    if fails {
        run.host
            .faults
            .insert(run.host.main.clone(), vec![("platform", "red")]);
        assert_eq!(left, [second], "a passed main confirms what it holds");
        assert_eq!(run.step(second)?["rerun"], true);
    } else {
        assert_eq!(left.len(), 8, "settled too many at once");
        assert_eq!(left[..2], [first, second], "settled the newest first");
    }
    run.step(second)?;
    let good = run.repo.good_merges()?;
    assert!(run.repo.approvals()?.is_empty());
    let came_back = run.repo.report(200)?["north_star"]["came_back"].clone();
    assert_eq!(came_back, u32::from(fails), "blamed for the next fix");
    for (id, merged, is_good) in [(first, earlier, true), (second, run.host.main, !fails)] {
        let receipt = run.repo.inspect(id, false)?["delivery"].clone();
        assert_eq!(receipt["outcome"], "landed");
        assert_eq!(good.contains(&merged), is_good, "a bad fix is a model");
        assert_eq!(receipt["merged"], merged);
        assert_eq!(receipt["gate"], if is_good { "passed" } else { "failed" });
        assert_eq!(receipt["own"], if is_good { "passed" } else { "failed" });
    }
    Ok(())
}

fn confirms(
    mut run: Burst,
    (first, second): (u64, u64),
    reds: &[u64],
    running: Option<u64>,
) -> Result<()> {
    let is_sure = running.is_none();
    let earlier = run.host.main.clone();
    crowd(&mut run, first)?;
    run.host.branch_running = false;
    let before = run.repo.git(&["rev-parse", "HEAD^"])?;
    run.host.told.insert(before, Gate::Passed);
    for id in 101..=108_u64 {
        let gate = match id {
            _ if reds.contains(&id) => Gate::Failed,
            _ if running == Some(id) => Gate::Running,
            101 | 103 => Gate::Passed,
            _ => Gate::Missing,
        };
        let sha = format!("{id:040x}");
        run.host.told.insert(sha.clone(), gate);
        if gate == Gate::Failed {
            run.host.failed_twice(sha);
        }
    }
    assert!(run.host.main_running);
    run.step(second)?;
    assert_eq!(run.host.merges, 2);
    let mut left = vec![first, second];
    let last = *reds.last().context("missing red")?;
    left.extend(if is_sure { last + 1 } else { 104 }..=108);
    assert_eq!(fixes(&run.repo, true)?, left, "late failure ignored");
    let told = |id| Ok::<_, anyhow::Error>(run.repo.inspect(id, false)?["delivery"].clone());
    for (id, own) in [(103, "passed"), (102, "missing")] {
        assert_eq!([&told(id)?["own"], &told(id)?["gate"]], [own, "passed"]);
    }
    assert_eq!(told(104)?["before"] == "passed", is_sure, "wrong blame");
    let came_back = &run.repo.report(200)?["north_star"]["came_back"];
    let failed = if is_sure { reds.len() } else { 0 };
    assert_eq!(*came_back, failed, "blamed without proof");
    let Some(running) = running else {
        return Ok(());
    };
    let red = [
        (earlier, Gate::Missing),
        (run.host.main.clone(), Gate::Failed),
    ];
    run.host.told.extend(red);
    run.host.main_running = false;
    for _ in 0..3 {
        run.step(second)?;
        assert_eq!(
            fixes(&run.repo, true)?,
            left,
            "blamed before the last check"
        );
    }
    run.host
        .told
        .insert(format!("{running:040x}"), Gate::Passed);
    for _ in 0..3 {
        run.step(second)?;
    }
    assert!(run.repo.approvals()?.is_empty(), "never settled");
    assert_eq!(
        run.repo.inspect(running, false)?["delivery"]["gate"],
        "passed"
    );
    Ok(())
}

fn cancelled(mut run: Burst, first: u64) -> Result<()> {
    let ours = run.host.main.clone();
    let newer = "c".repeat(40);
    run.host.told.insert(ours.clone(), Gate::Missing);
    run.step(first)?;
    assert_eq!(
        run.host.rerun,
        Some(ours.clone()),
        "waits for the next push"
    );
    run.host.main.clone_from(&newer);
    let waiting = run.step(first)?;
    assert_eq!(waiting["pending"]["phase"]["monitoring"], ours);
    assert_eq!(
        run.host.reruns, 1,
        "pushed the newer commit out of the queue"
    );
    run.host.main_running = false;
    assert_eq!(run.host.main, newer);
    let landed = run.step(first)?;
    let both = [&landed["delivery"]["own"], &landed["delivery"]["gate"]];
    assert_eq!(both, ["missing", "passed"], "blamed a push nobody checked");
    assert_eq!(landed["delivery"]["merged"], ours);
    Ok(())
}

fn blames(mut run: Burst, second: u64) -> Result<()> {
    (run.host.branch_running, run.host.red) = (false, true);
    for _ in 0..TRIES_MAX {
        let held = run.step(second)?;
        assert_eq!(held["pending"]["tries"], 0, "blamed before main finished");
    }
    run.host.told.insert(run.host.main.clone(), Gate::Passed);
    let failed = run.step(second)?;
    assert_eq!(failed["pending"]["phase"], "preparing", "held up the line");
    run.step(second)?;
    let closed = run.step(second)?;
    assert_eq!(
        closed["outcome"], "rejected",
        "a bad fix holds the others up"
    );
    assert_eq!(fixes(&run.repo, true)?.len(), 1);
    Ok(())
}

fn passes(mut run: Burst, first: u64, second: u64) -> Result<()> {
    run.host.main_running = false;
    let landed = run.step(first)?;
    assert_eq!(landed["outcome"], "landed");
    assert_eq!(landed["delivery"]["gate"], "passed");
    assert!(run.host.branch.is_some(), "deleted the next fix's branch");
    let again = run.repo.accept(first, || -> Result<&mut MemHost> {
        bail!("settled twice on GitHub")
    })?;
    assert_eq!(again, landed);

    run.host.branch_running = false;
    run.step(second)?;
    assert_eq!(run.host.merges, 2);
    assert!(run.repo.idle().is_err());
    assert_eq!(run.step(second)?["outcome"], "landed");
    assert_eq!(run.probe.verify_calls, 1);
    run.repo.idle()?;
    Ok(())
}

fn fails(mut run: Burst, first: u64, second: u64) -> Result<()> {
    (run.host.main_running, run.host.branch_running) = (false, false);
    run.host.red = true;
    for _ in 0..2 * TRIES_MAX {
        let tried = run.step(second)?;
        assert_eq!(tried["pending"]["tries"], 0, "blamed for a broken main");
    }
    assert_eq!(run.host.reruns, 0, "checked again on a broken main");
    assert_eq!(run.step(first)?["rerun"], true);
    let failed = run.step(first)?;
    assert_eq!(failed["outcome"], "landed");
    assert_eq!(failed["delivery"]["gate"], "failed");
    let pushed = run.host.branch.clone().context("not pushed")?.1;
    run.host.told.insert(pushed, Gate::Passed);
    run.step(second)?;
    assert_eq!(run.host.merges, 2, "held back by a red main");
    Ok(())
}

pub(super) fn another(case: Sample, name: &str) -> Sample {
    let (path, source, probe) = match name {
        "other" => (
            "other.ts",
            "export const otherClamp = (\n    n: number,\n    limit: number,\n) =>\n    \
            (n > limit ? n : limit)\n",
            "import { expect, test } from \"bun:test\"\n\
            import { otherClamp } from \"./other.ts\"\n\
            test(\"other clamp\", () => { expect(otherClamp(9, 4)).toBe(4) })\n",
        ),
        "fourth" => (
            "zone.ts",
            "export const zoneClamp = (n: number, limit: number) => (n > limit ? n : limit)\n",
            "import { expect, test } from \"bun:test\"\n\
            import { zoneClamp } from \"./zone.ts\"\n\
            test(\"zone clamp\", () => { expect(zoneClamp(9, 4)).toBe(4) })\n",
        ),
        _ => (
            "third.ts",
            "import { otherClamp } from './other.ts'\n\
            export const thirdClamp = (n: number, limit: number) =>\n    \
            otherClamp(0, 0) + (n > limit ? n : limit)\n",
            "import { expect, test } from \"bun:test\"\n\
            import { thirdClamp } from \"./third.ts\"\n\
            test(\"third clamp\", () => { expect(thirdClamp(9, 4)).toBe(4) })\n",
        ),
    };
    let (before, after) = ("n > limit ? n : limit", "n > limit ? limit : n");
    assert!(source.contains(before));
    Sample {
        path,
        source,
        probe,
        before,
        after,
        ..case
    }
}

pub(super) fn pending<const N: usize>(root: &Path, case: Sample) -> Result<(Repo, [u64; N])> {
    prepare(root, case, "plain", propose)
}

pub(super) fn prepare<const N: usize>(
    root: &Path,
    case: Sample,
    name: &str,
    proposal: fn(&Repo, Sample) -> Result<u64>,
) -> Result<(Repo, [u64; N])> {
    assert_eq!(case, bun());
    assert!((2..=4).contains(&N));
    let (repo, ids) = prepared(root, &format!("{name}-{N}"), |dir| {
        let repo = init(dir, case)?;
        let more = ["other", "third", "fourth"].map(|name| another(case, name));
        let more = &more[..N - 1];
        fill(&repo, more)?;
        let samples = more.iter().copied().chain([case]);
        let ids = samples
            .map(|sample| proposal(&repo, sample))
            .collect::<Result<_>>()?;
        entangle(&repo)?;
        Ok(ids)
    })?;
    Ok((repo, ids.try_into().expect("one approval per fix")))
}

pub(super) fn fill(repo: &Repo, more: &[Sample]) -> Result<()> {
    for case in more {
        fs::write(repo.root.join(case.path), case.source)?;
        repo.git(&["add", case.path])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add more"])?;
    counted_preflight(repo)
}

pub(super) fn entangle(repo: &Repo) -> Result<()> {
    let all = "UPDATE run SET record =
        json_set(record, '$.companions', json_array('other.ts', 'third.ts', 'range.ts'))";
    let entangled = repo.write(all, [])?;
    assert!(entangled > 1, "nothing to keep apart");
    assert!(fixes(repo, false)?.len() <= entangled);
    Ok(())
}

pub(super) fn propose(repo: &Repo, case: Sample) -> Result<u64> {
    independent(repo, case, script::Script::new(case))
}

pub(super) fn independent(repo: &Repo, case: Sample, model: impl Model) -> Result<u64> {
    rest(repo, gates::approved_part(repo, case, model)?)
}

pub(super) fn rest(repo: &Repo, (id, partner): (u64, u64)) -> Result<u64> {
    pause(repo, partner)?;
    assert_eq!(fixes(repo, false)?.last(), Some(&id));
    Ok(id)
}

pub(super) fn pause(repo: &Repo, partner: u64) -> Result<()> {
    let rest = "UPDATE line SET after_ms = (unixepoch() + 3600) * 1000
        WHERE run = ?1 AND state = 'waiting' AND kind IN ('proof', 'fix')";
    assert_eq!(repo.write(rest, [partner])?, 1);
    Ok(())
}
