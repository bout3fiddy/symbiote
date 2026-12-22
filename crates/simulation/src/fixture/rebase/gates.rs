use super::*;

pub(super) fn replay(case: Sample) -> Result<()> {
    beside_main(case)
}

fn beside_main(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let mut host = MemHost {
        main: repo.base()?.head,
        main_running: true,
        ..Default::default()
    };
    for _ in 0..2 {
        let step = repo.accept_with(id, || Ok(&mut host), None)?;
        assert!(step["pending"]["phase"]["checking"].is_string());
        assert!(host.branch.is_some(), "waited for main before publishing");
        assert_eq!(host.merges, 0, "merged before main passed");
    }
    host.main_running = false;
    repo.accept_with(id, || Ok(&mut host), None)?;
    assert_eq!(host.merges, 1);
    Ok(())
}
