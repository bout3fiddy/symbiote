use super::*;

const OUTAGE_POLLS: u32 = 60;

pub(super) fn replay(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let before = repo.base()?.head;
    advance(&repo, case, Change::Overlap)?;
    let after = repo.base()?.head;
    let mut host = MemHost {
        main: "d".repeat(40),
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    let moving = deliver(&repo, id, &mut host, &mut probe);
    assert!(moving.is_err(), "judged by a revision it could not see");
    for head in [&after, &before, &after] {
        repo.git(&["reset", "--hard", head])?;
        host.main.clone_from(head);
        let moved = deliver(&repo, id, &mut host, &mut probe)?;
        assert_eq!(moved["pending"]["base"], *head);
        let is_new = moved["pending"]["proven_on"].is_string();
        assert_eq!(is_new, *head == after, "checked on the wrong revision");
    }
    (host.lost_writes, probe.down) = (3, OUTAGE_POLLS);
    let mut errors = 0;
    for _ in 0..OUTAGE_POLLS as usize + SETTLE_STEPS_MAX {
        let step = match deliver(&repo, id, &mut host, &mut probe) {
            Ok(step) => step,
            Err(error) => {
                errors += 1;
                let is_lost = error.to_string().contains("GitHub");
                let is_rested = waited(&repo)? == 1;
                assert_ne!(is_rested, is_lost, "tried again without a rest");
                host.lost_writes -= u32::from(is_lost);
                continue;
            }
        };
        if step["outcome"] == "landed" {
            assert_eq!(errors, OUTAGE_POLLS + 3);
            assert_eq!(host.merges, 1);
            return Ok(());
        }
        assert!(
            step["pending"].is_object(),
            "a waiting fix was lost: {step}"
        );
    }
    bail!("a waiting fix never landed")
}
