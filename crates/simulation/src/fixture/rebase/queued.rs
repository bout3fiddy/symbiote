use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Main {
    Passes,
    PassesLate,
    Fails,
    FailsLate,
    Cancelled,
    Blames,
}

pub(super) struct Burst {
    pub(super) repo: Repo,
    pub(super) host: MemHost,
    pub(super) probe: RebaseProbe,
}

impl Burst {
    pub(super) fn step(&mut self, id: u64) -> Result<Value> {
        self.repo.accept_with(
            id,
            ANY_TIME,
            || Ok(Some(&mut self.host)),
            Some(&mut self.probe),
        )
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for main in [
        Main::Passes,
        Main::PassesLate,
        Main::Fails,
        Main::FailsLate,
        Main::Cancelled,
        Main::Blames,
    ] {
        burst(case, main).with_context(|| format!("second fix while main {main:?}"))?;
    }
    Ok(())
}

fn burst(case: Sample, main: Main) -> Result<()> {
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
        Main::Blames => blames(run, second),
        _ => overtakes(run, (first, second), main == Main::FailsLate),
    }
}

fn crowd(repo: &Repo, first: u64) -> Result<()> {
    let newest = "UPDATE line SET body = json_set(body, '$.merged_nr', 8)
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(newest, [first])?, 1);
    let runs = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < 7)
        INSERT INTO run (id, record, proof, written)
        SELECT 100 + n, json_set(record, '$.run.id', 100 + n), proof, 100 + n
        FROM nr, run WHERE id = ?1";
    assert_eq!(repo.write(runs, [first])?, 7);
    let earlier = "INSERT INTO line (kind, same, words, added_by, run, body)
        SELECT kind, run.id, words, added_by, run.id, json_set(body, '$.merged_nr', run.id - 100,
            '$.phase.monitoring', format('%040x', run.id), '$.left.id', run.id,
            '$.branch', format('symbiote/%d-%.12s', run.id, body ->> '$.commit'))
        FROM line, run WHERE kind = 'approval' AND line.run = ?1 AND run.id > 100";
    assert_eq!(repo.write(earlier, [first])?, 7);
    Ok(())
}

fn thin(repo: &Repo, left: u64) -> Result<()> {
    assert!(left < 7);
    for sql in [
        "DELETE FROM line WHERE kind = 'approval' AND run > ?1",
        "DELETE FROM run WHERE id > ?1",
    ] {
        repo.write(sql, [100 + left])?;
    }
    Ok(())
}

fn overtakes(mut run: Burst, (first, second): (u64, u64), fails: bool) -> Result<()> {
    run.host.branch_running = false;
    crowd(&run.repo, first)?;
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "too many fixes left unchecked");
    thin(&run.repo, 1)?;
    (run.host.main_running, run.host.failures) = (false, 1);
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "merged on a main that failed");
    (run.host.main_running, run.host.failures) = (true, 0);
    let earlier = run.host.main.clone();
    run.step(second)?;
    assert_eq!(run.host.merges, 2, "waited for main to finish");
    assert_eq!(fixes(&run.repo, true)?, [first, second, 101]);
    thin(&run.repo, 0)?;
    assert!(run.step(first).is_err(), "looked at an earlier merge");
    let waiting = run.step(second)?;
    assert_eq!(waiting["pending"]["phase"]["monitoring"], run.host.main);
    run.host.main_running = false;
    let red = fails.then(|| (run.host.main.clone(), Gate::Failed));
    run.host.told.extend(red);
    for _ in 0..=u32::from(fails) {
        run.step(second)?;
    }
    let good = run.repo.good_merges()?;
    assert_eq!(run.repo.red_main()?, fails.then_some(second));
    assert!(run.repo.approvals()?.is_empty());
    let came_back = run.repo.report(200)?["north_star"]["came_back"].clone();
    assert_eq!(came_back, u32::from(fails), "blamed for the next fix");
    for (id, merged, is_good) in [(first, earlier, true), (second, run.host.main, !fails)] {
        let receipt = run.repo.inspect(id, false)?["delivery"].clone();
        assert_eq!(receipt["outcome"], "landed");
        assert_eq!(good.contains(&merged), is_good, "a bad fix is a model");
        assert_eq!(receipt["merged"], merged);
        assert_eq!(receipt["gate"], if fails { "failed" } else { "passed" });
        assert_eq!(receipt["own"], if is_good { "passed" } else { "failed" });
    }
    Ok(())
}

fn cancelled(mut run: Burst, first: u64) -> Result<()> {
    let ours = run.host.main.clone();
    let newer = "c".repeat(40);
    run.host.told.insert(ours.clone(), Gate::Failed);
    run.host.main.clone_from(&newer);
    let waiting = run.step(first)?;
    assert_eq!(waiting["pending"]["phase"]["monitoring"], ours);
    assert_eq!(
        run.host.reruns, 0,
        "pushed the newer commit out of the queue"
    );
    (run.host.main_running, run.host.failures) = (false, 1);
    assert_eq!(run.step(first)?["rerun"], true);
    assert_eq!(run.host.rerun, Some(newer));
    let landed = run.step(first)?;
    let both = [&landed["delivery"]["own"], &landed["delivery"]["gate"]];
    assert_eq!(both, ["failed", "passed"], "hid a failed push");
    assert_eq!(landed["delivery"]["merged"], ours);
    assert!(run.repo.red_main()?.is_none());
    Ok(())
}

fn blames(mut run: Burst, second: u64) -> Result<()> {
    (run.host.branch_running, run.host.red) = (false, true);
    assert_eq!(run.step(second)?["rerun"], true);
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
    for _ in 0..3 {
        let tried = run.step(second)?;
        assert!(tried["pending"].is_object(), "blamed for a broken main");
    }
    assert_eq!(run.host.reruns, 2, "left the next fix waiting for main");
    assert_eq!(run.step(first)?["rerun"], true);
    let failed = run.step(first)?;
    assert_eq!(failed["outcome"], "landed");
    assert_eq!(failed["delivery"]["gate"], "failed");
    assert_eq!(run.repo.red_main()?, Some(first));
    let held = run.step(second)?;
    assert_eq!(held["pending"]["phase"], "preparing", "built on a red main");
    run.host.red = false;
    for _ in 0..3 {
        let checked = run.step(second)?;
        assert!(checked["pending"]["phase"]["checking"].is_string());
        assert_eq!(run.host.merges, 1, "merged before main was known to pass");
    }
    assert_eq!(run.repo.resume(|| Ok(&mut run.host))?, Some(first));
    run.step(second)?;
    assert_eq!(run.host.merges, 2);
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

pub(super) fn fill(repo: &Repo, more: &[Sample]) -> Result<()> {
    for case in more {
        fs::write(repo.root.join(case.path), case.source)?;
        repo.git(&["add", case.path])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add more"])?;
    counted_preflight(repo)
}

pub(super) fn propose(repo: &Repo, case: Sample) -> Result<u64> {
    let mut ctl = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl
        .round(&mut script(case)?)?
        .context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert_eq!(fixes(repo, false)?.last(), Some(&run.ticket.id));
    Ok(run.ticket.id)
}
