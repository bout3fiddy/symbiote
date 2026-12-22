use super::*;
use symbiote_core::accept::Phase;

pub(super) fn replay(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let (active, queued) = proposals(&repo, case)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    assert!(repo.pre_rebase_next(&mut probe)?.is_none());
    assert_eq!(probe.verify_calls, 0);
    repo.accept_with(active, || Ok(&mut host), Some(&mut probe))?;
    repo.accept_with(active, || Ok(&mut host), Some(&mut probe))?;
    let job = repo.state()?.delivery.context("missing active job")?;
    let Phase::Monitoring(merged) = job.phase else {
        bail!("missing monitoring phase");
    };
    assert_eq!(job.id, active);
    assert_eq!(merged, host.main);
    repo.git(&["reset", "--hard", &merged])?;
    let result = repo
        .pre_rebase_next(&mut probe)?
        .context("missing queued rebase")?;
    assert_eq!(result["pre_rebased"], queued);
    assert_eq!(result["base"], merged);
    assert_eq!(probe.verify_calls, 1);
    assert_eq!(probe.verify_fast, Some(true));
    assert_eq!(probe.inner.model.reviews, 0);
    assert!(repo.pre_rebase_next(&mut probe)?.is_none());
    let state = repo.state()?;
    let pending = state
        .queue
        .first()
        .context("missing pre-rebased proposal")?;
    assert_eq!(pending.id, queued);
    assert_eq!(pending.base(), merged);
    assert!(pending.verified_tree().is_some());
    let calls = verifier_calls(&repo)?;
    let landed = repo.accept_with(active, || Ok(&mut host), Some(&mut probe))?;
    assert_eq!(landed["outcome"], "landed");
    let published = repo.accept_with(queued, || Ok(&mut host), Some(&mut probe))?;
    assert!(published["pending"]["phase"]["checking"].is_string());
    assert_eq!(probe.verify_calls, 1);
    assert_eq!(verifier_calls(&repo)?, calls);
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
