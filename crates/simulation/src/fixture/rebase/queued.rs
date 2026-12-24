use super::*;
use symbiote_core::accept::Phase;
use symbiote_engine::acceptance::Policy;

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
        self.repo
            .accept_with(id, || Ok(&mut self.host), Some(&mut self.probe))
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
    let ready = fill(&repo, &[another(case, "other")])?;
    let first = propose(&repo, another(case, "other"), &ready)?;
    let mut run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    run.step(first)?;
    let second = propose(&run.repo, case, &ready)?;
    run.step(first)?;
    assert_eq!(run.host.merges, 1);
    (run.host.main_running, run.host.branch_running) = (true, true);
    run.repo.git(&["reset", "--hard", &run.host.main])?;
    run.repo = Repo::open(&run.repo.root)?;
    assert!(run.repo.recover_workers()?.is_empty());
    let state = run.repo.state()?;
    let landing: Vec<u64> = state.landing.iter().map(|job| job.id).collect();
    assert_eq!(landing, [first]);
    assert_eq!(state.delivery.map(|job| job.id), Some(second));
    assert!(state.queue.is_empty());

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
    let mut state = run.repo.state()?;
    if let Some(job) = &mut state.delivery {
        job.phase = Phase::Monitoring(run.host.candidate.clone());
    }
    assert!(run.repo.save(&state).is_err(), "saved two landings");
    match main {
        Main::Passes => passes(run, first, second),
        Main::Fails => fails(run, first, second),
        Main::Cancelled => cancelled(run, first),
        Main::Blames => blames(run, second),
        _ => overtakes(run, (first, second), main == Main::FailsLate),
    }
}

fn twin(job: &Value, id: u64) -> Value {
    let mut other = job.clone();
    let commit = job["commit"].as_str().unwrap_or_default();
    other["branch"] = json!(format!("symbiote/{id}-{}", &commit[..12]));
    other["id"] = json!(id);
    other["phase"] = json!({"monitoring": format!("{id:040x}")});
    other
}

fn overtakes(mut run: Burst, (first, second): (u64, u64), fails: bool) -> Result<()> {
    run.host.branch_running = false;
    let state = run.repo.state()?;
    let mut full: Value = serde_json::to_value(&state)?;
    let merged = full["landing"][0].clone();
    let landing = full["landing"].as_array_mut().context("nothing landing")?;
    landing.extend((100..107).map(|id| twin(&merged, id)));
    full["sequence"] = json!(200);
    run.repo.save(&serde_json::from_value(full.clone())?)?;
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "too many fixes left unchecked");
    let landing = full["landing"].as_array_mut();
    landing.context("nothing landing")?.truncate(2);
    run.repo.save(&serde_json::from_value(full)?)?;
    (run.host.main_running, run.host.failures) = (false, 1);
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "merged on a main that failed");
    (run.host.main_running, run.host.failures) = (true, 0);
    let earlier = run.host.main.clone();
    run.step(second)?;
    assert_eq!(run.host.merges, 2, "waited for main to finish");
    let mut state = run.repo.state()?;
    let landing: Vec<u64> = state.landing.iter().map(|job| job.id).collect();
    assert_eq!(landing, [second, first, 100]);
    state.landing.truncate(2);
    run.repo.save(&state)?;
    for (id, merged) in [(first, &earlier), (second, &run.host.main.clone())] {
        let waiting = run.step(id)?;
        assert_eq!(waiting["pending"]["phase"]["monitoring"], *merged);
    }
    run.host.main_running = false;
    run.host.cancelled = fails.then(|| run.host.main.clone());
    let ledger = run.repo.state_dir.join("simulation.json");
    fs::write(&ledger, "{}")?;
    for _ in 0..=u32::from(fails) {
        run.step(second)?;
    }
    let ledger = fixture_text(ledger)?;
    let state = run.repo.state()?;
    assert_eq!(state.suspended, fails.then_some(second));
    assert!(state.deliveries().next().is_none());
    let came_back = run.repo.report(200)?["north_star"]["came_back"].clone();
    assert_eq!(came_back, u32::from(fails), "blamed for the next fix");
    for (id, merged, is_good) in [(first, earlier, true), (second, run.host.main, !fails)] {
        let receipt = run.repo.inspect(id, false)?["delivery"].clone();
        assert_eq!(receipt["outcome"], "landed");
        assert_eq!(ledger.contains(&merged), is_good, "a bad fix is a model");
        assert_eq!(receipt["merged"], merged);
        assert_eq!(receipt["gate"], if fails { "failed" } else { "passed" });
        assert_eq!(receipt["own"], if is_good { "passed" } else { "failed" });
    }
    Ok(())
}

fn cancelled(mut run: Burst, first: u64) -> Result<()> {
    let ours = run.host.main.clone();
    let newer = "c".repeat(40);
    (run.host.cancelled, run.host.main) = (Some(ours.clone()), newer.clone());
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
    assert!(run.repo.state()?.suspended.is_none());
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
    assert_eq!(run.repo.state()?.landing.len(), 1);
    Ok(())
}

fn passes(mut run: Burst, first: u64, second: u64) -> Result<()> {
    run.host.main_running = false;
    let before = run.repo.state()?;
    let landed = run.step(first)?;
    assert_eq!(landed["outcome"], "landed");
    assert_eq!(landed["delivery"]["gate"], "passed");
    assert!(run.host.branch.is_some(), "deleted the next fix's branch");
    run.repo.save(&before)?;
    let again = run.repo.accept(first, || -> Result<&mut MemHost> {
        bail!("settled twice on GitHub")
    })?;
    assert_eq!(again, landed);

    run.host.branch_running = false;
    run.step(second)?;
    assert_eq!(run.host.merges, 2);
    assert!(run.repo.state()?.idle().is_err());
    assert_eq!(run.step(second)?["outcome"], "landed");
    assert_eq!(run.probe.verify_calls, 1);
    run.repo.state()?.idle()?;
    assert!(json!(run.repo.state()?).get("landing").is_none());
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
    assert_eq!(run.repo.state()?.suspended, Some(first));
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

pub(super) fn fill(repo: &Repo, more: &[Sample]) -> Result<Policy> {
    for case in more {
        fs::write(repo.root.join(case.path), case.source)?;
        repo.git(&["add", case.path])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add more"])?;
    counted_preflight(repo)
}

pub(super) fn propose(repo: &Repo, case: Sample, ready: &Policy) -> Result<u64> {
    let mut ctl = Controller {
        repo,
        options: Options {
            delivery: Some(ready.clone()),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = ctl
        .round(&mut script(case)?)?
        .context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let state = repo.state()?;
    let last = state.queue.last().or(state.delivery.as_ref());
    assert_eq!(last.map(|job| job.id), Some(run.ticket.id));
    Ok(run.ticket.id)
}
