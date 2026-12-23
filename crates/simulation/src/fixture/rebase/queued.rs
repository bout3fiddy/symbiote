use super::*;
use symbiote_core::accept::Phase;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Main {
    Passes,
    Fails,
    OldState,
}

struct Burst {
    repo: Repo,
    host: MemHost,
    probe: RebaseProbe,
}

impl Burst {
    fn step(&mut self, id: u64) -> Result<Value> {
        self.repo
            .accept_with(id, || Ok(&mut self.host), Some(&mut self.probe))
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for main in [Main::Passes, Main::Fails, Main::OldState] {
        burst(case, main).with_context(|| format!("second fix while main {main:?}"))?;
    }
    Ok(())
}

fn burst(case: Sample, main: Main) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let (first, second) = proposals(&repo, case)?;
    let mut run = Burst {
        host: MemHost {
            main: repo.base()?.head,
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    run.step(first)?;
    run.step(first)?;
    assert_eq!(run.host.merges, 1);
    run.host.main_running = true;
    run.repo.git(&["reset", "--hard", &run.host.main])?;
    if main == Main::OldState {
        return old_state(run, first, second);
    }
    run.repo = Repo::open(&run.repo.root)?;
    assert!(run.repo.recover_workers()?.is_empty());
    let state = run.repo.state()?;
    assert_eq!(state.landing.map(|job| job.id), Some(first));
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
        job.phase = Phase::Merging(run.host.candidate.clone());
    }
    assert!(run.repo.save(&state).is_err(), "saved two unsettled merges");
    run.host.main_running = false;
    run.step(second)?;
    assert_eq!(run.host.merges, 1, "merged before the last one settled");
    if main == Main::Fails {
        return fails(run, first, second);
    }
    passes(run, first, second)
}

fn passes(mut run: Burst, first: u64, second: u64) -> Result<()> {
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

    run.step(second)?;
    assert_eq!(run.host.merges, 2);
    assert!(run.repo.state()?.idle().is_err());
    assert_eq!(run.step(second)?["outcome"], "landed");
    assert_eq!(run.probe.verify_calls, 1);
    run.repo.state()?.idle()?;
    let saved = fixture_text(run.repo.state_dir.join("state.json"))?;
    assert!(!saved.contains("\"landing\""));
    Ok(())
}

fn fails(mut run: Burst, first: u64, second: u64) -> Result<()> {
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

fn old_state(mut run: Burst, first: u64, second: u64) -> Result<()> {
    let path = run.repo.state_dir.join("state.json");
    let mut saved: Value = serde_json::from_slice(&fixture_bytes(&path)?)?;
    let fields = saved.as_object_mut().context("invalid state")?;
    let merged = fields.remove("landing").context("missing landing")?;
    let waiting = fields.insert("delivery".into(), merged);
    fields.insert("queue".into(), json!([waiting]));
    fs::write(&path, serde_json::to_vec(&saved)?)?;
    let held = run.step(first)?;
    assert_eq!(held["pending"]["phase"]["monitoring"], run.host.main);
    run.host.main_running = false;
    assert_eq!(run.step(first)?["outcome"], "landed");
    let state = run.repo.state()?;
    assert_eq!(state.delivery.map(|job| job.id), Some(second));
    assert!(state.landing.is_none());
    Ok(())
}

fn proposals(repo: &Repo, case: Sample) -> Result<(u64, u64)> {
    let other = Sample {
        path: "other.ts",
        source: "export const otherClamp = (n: number, limit: number) => (n > limit ? n : limit)\n",
        before: "n > limit ? n : limit",
        after: "n > limit ? limit : n",
        probe: "import { expect, test } from \"bun:test\"\n\
            import { otherClamp } from \"./other.ts\"\n\
            test(\"other clamp\", () => { expect(otherClamp(9, 4)).toBe(4) })\n",
        ..case
    };
    fs::write(repo.root.join(other.path), other.source)?;
    repo.git(&["add", other.path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add other"])?;
    let mut ctl = Controller {
        repo,
        options: Options {
            github: Some(counted_preflight(repo)?),
            ..options()
        },
        emit: &mut |_| {},
    };
    let first = ctl
        .round(&mut script(other)?)?
        .context("missing first candidate")?;
    let second = ctl
        .round(&mut script(case)?)?
        .context("missing second candidate")?;
    assert_eq!(first.outcome, Outcome::Ready);
    assert_eq!(second.outcome, Outcome::Ready);
    let state = repo.state()?;
    assert_eq!(
        state.delivery.context("missing active delivery")?.id,
        first.ticket.id
    );
    assert_eq!(state.queue.len(), 1);
    assert_eq!(state.queue[0].id, second.ticket.id);
    Ok((first.ticket.id, second.ticket.id))
}
