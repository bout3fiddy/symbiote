use super::alone::move_main;
use super::queued::another;
use super::shared::{Pair, queue};
use super::*;
use crate::fuse::{self, Cut, SAVES_MAX};

const STEPS_MAX: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Kept,
    BothRefused,
    Muted,
    Rewound,
    PartRewound,
    CutRewound,
    Unchecked,
    Returned,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let landed = "landed";
    let lives = [
        (Event::Kept, &[landed; 2][..]),
        (Event::BothRefused, &["rejected"; 2]),
        (Event::Muted, &[landed; 2]),
        (Event::Rewound, &["stale"; 2]),
        (Event::PartRewound, &["stale", landed, landed]),
        (Event::CutRewound, &["stale"; 2]),
        (Event::Unchecked, &[landed; 3]),
        (Event::Returned, &[landed; 2]),
    ];
    abreast(&lives, |&(event, outcomes)| {
        take_apart(case, event, outcomes).with_context(|| format!("{event:?}"))
    })
    .map(drop)
}

fn take_apart(case: Sample, event: Event, outcomes: &[&str]) -> Result<()> {
    let dir = tempdir()?;
    let mut samples = vec![another(case, "other"), another(case, "third"), case];
    samples.drain(1..=samples.len() - outcomes.len());
    let (run, ids) = queue(dir.path(), &samples)?;
    let mut pair = Pair { run, ids };
    if event == Event::Unchecked {
        blame_no_earlier(&mut pair)?;
    } else {
        strike(&mut pair, event)?;
    }
    pair.settle()?;
    for (nr, outcome) in outcomes.iter().enumerate() {
        let told = pair.delivery(nr)?;
        assert_eq!(told["outcome"], *outcome, "{event:?} {nr} {told}");
    }
    if event == Event::PartRewound {
        assert_eq!(pair.delivery(2)?["gate"], "failed", "passed by another");
    }
    assert!(pair.run.host.branch.is_none(), "{event:?} left a branch");
    let came_back = &pair.run.repo.report(200)?["north_star"]["came_back"];
    assert_eq!(*came_back, 0, "{event:?}: blamed without proof");
    Ok(())
}

fn strike(pair: &mut Pair, event: Event) -> Result<()> {
    let lead = pair.ids[0];
    let tip = pair.push()?;
    let lost = match event {
        Event::Rewound => Some(0),
        Event::PartRewound => Some(MERGE_ANSWER),
        Event::CutRewound => Some(OUTAGE),
        _ => None,
    };
    if let Some(lost) = lost {
        return rewind(pair, &tip, lost);
    }
    if event == Event::Returned {
        let before = pair.run.host.main.clone();
        move_main(&mut pair.run, "notes.md", "someone else\n")?;
        pair.step(lead)?;
        pair.run.repo.git(&["reset", "-q", "--hard", &before])?;
        pair.run.host.main = before;
        return Ok(());
    }
    pair.run.host.told.insert(tip, Gate::Failed);
    pair.run.host.kept = match event {
        Event::Kept => 2,
        Event::BothRefused => 1,
        _ => 0,
    };
    assert_eq!(pair.step(lead)?["rerun"], true);
    if event == Event::BothRefused {
        assert!(pair.run.host.branch.is_some(), "deleted at once");
        pair.refuse(1)?;
        return pair.refuse(0);
    }
    if event == Event::Kept {
        let kept = pair.step(lead).err().context("pushed over the old one")?;
        assert!(kept.to_string().contains("kept the branch"), "{kept:#}");
        return pair.step(lead).map(drop);
    }
    let alone = pair.push()?;
    pair.run.host.told.insert(alone, Gate::Failed);
    pair.run.host.lost_writes = LOG;
    assert!(pair.step(lead).is_err(), "judged by a log it never saw");
    assert_eq!(pair.blamed()?, 0, "a lost log counts as a try");
    pair.run.host.lost_writes = 0;
    Ok(())
}

fn rewind(pair: &mut Pair, tip: &str, lost: u32) -> Result<()> {
    let (store, is_part) = (pair.run.repo.store(), lost == MERGE_ANSWER);
    fuse::light(&store, &crash::TABLES, Cut::AtSave)?;
    fuse::refuel(&store, SAVES_MAX)?;
    pair.run.host.lost_writes = lost;
    merge(pair, pair.ids[0], 1)?;
    assert_eq!(fuse::left(&store)? == 0, lost == OUTAGE);
    pair.run.host.lost_writes = 0;
    fuse::refuel(&store, SAVES_MAX)?;
    assert!(pair.run.repo.recover_workers()?.is_empty());
    let before = format!("{tip}~{}", [2, 1][usize::from(is_part)]);
    let before = pair.run.repo.git(&["rev-parse", &before])?;
    if !is_part {
        pair.run.repo.git(&["reset", "-q", "--hard", &before])?;
        return move_main(&mut pair.run, "notes.md", "someone else\n");
    }
    let told = pair.step(pair.ids[0])?;
    assert!(told["pending"]["phase"]["monitoring"].is_string(), "{told}");
    pair.run.host.told.insert(tip.to_owned(), Gate::Missing);
    pair.run.host.told.insert(before.clone(), Gate::Failed);
    pair.run.host.main = before;
    Ok(())
}

fn blame_no_earlier(pair: &mut Pair) -> Result<()> {
    let alone = "UPDATE line SET body = json_set(body, '$.refused', format('%040x', 1))
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(pair.run.repo.write(alone, [pair.ids[0]])?, 1);
    pair.run.host.denied = true;
    let tip = pair.push()?;
    merge(pair, pair.ids[0], 1)?;
    assert_eq!(pair.run.host.merged, [tip.as_str()], "not alone");
    pair.run.host.told.insert(tip, Gate::Missing);
    merge(pair, pair.ids[1], 2)?;
    assert_eq!(pair.run.host.merged.len(), 3, "not together");
    let main = pair.run.host.main.clone();
    pair.run.host.told.insert(main, Gate::Failed);
    Ok(())
}

fn merge(pair: &mut Pair, id: u64, count: u32) -> Result<()> {
    for _ in 0..STEPS_MAX {
        let told = pair.step(id);
        if pair.run.host.merges == count {
            return Ok(());
        }
        told?;
    }
    bail!("never merged")
}
