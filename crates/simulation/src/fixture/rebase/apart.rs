use super::queued::{another, propose};
use super::*;

struct Overtaken<'a> {
    repo: &'a Repo,
    probe: RebaseProbe,
    next: (u64, MemHost),
    is_red: bool,
}

impl Workers for Overtaken<'_> {
    fn need(&self) -> f64 {
        self.probe.need()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        let (id, host) = &mut self.next;
        if matches!(step, Step::Review(_)) && !self.is_red {
            assert_eq!(host.merges, 0, "checked twice for one move");
            for _ in 0..SETTLE_STEPS_MAX {
                if host.merges == 0 {
                    self.repo
                        .accept_with(*id, ANY_TIME, || Ok(Some(&mut *host)))?;
                }
            }
            assert_eq!(host.merges, 1, "waited for another fix's re-check");
            self.repo.git(&["reset", "--hard", &host.main])?;
        }
        self.probe.execute(step, plan, snapshot, sheet)
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let lives = [
        (Verdict::Approve, false, "landed"),
        (Verdict::Reject, false, "rejected"),
        (Verdict::Reject, true, "rejected"),
    ];
    abreast(&lives, |&(verdict, is_red, end)| {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let other = another(case, "other");
        let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
        fs::write(repo.root.join(other.path), other.source)?;
        repo.git(&["add", other.path])?;
        advance(&repo, case, Change::Overlap)?;
        let next = propose(&repo, other)?;
        let host = || {
            Ok::<_, anyhow::Error>(MemHost {
                main: repo.base()?.head,
                ..Default::default()
            })
        };
        let mut own = host()?;
        own.red = is_red;
        let mut team = Overtaken {
            repo: &repo,
            probe: RebaseProbe::new(case, verdict)?,
            next: (next, host()?),
            is_red,
        };
        let mut told = Value::Null;
        for _ in 0..SETTLE_STEPS_MAX {
            if let Some(fix) = repo.take_recheck(ANY_TIME, true, &|_| false) {
                fix.run(&repo, &mut team)??;
                own.main.clone_from(&team.next.1.main);
            } else if told["outcome"].is_null() {
                told = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut own)))?;
            }
        }
        assert_eq!(told["outcome"], end, "lost what the re-check said");
        assert_eq!(team.next.1.merges, u32::from(!is_red));
        assert_eq!(own.merges, u32::from(end == "landed"));
        Ok(())
    })
    .map(drop)
}
