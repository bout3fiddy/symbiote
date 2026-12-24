use anyhow::Result;
use symbiote_core::standing::Truth::{Open, Shown, Voted};
use symbiote_core::standing::{Fate, Seat, Standings, Tally, weight};
use symbiote_core::{Action, Outcome, model_family};
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, GLM_FLASH, KIMI, MODELS};

const VOTES: [Action; 2] = [Action::Judge, Action::Review];

pub(super) fn replay() -> Result<()> {
    unknown();
    outcomes();
    for job in VOTES {
        votes(job);
        newcomers(job);
    }
    prices();
    writers();
    Ok(())
}

fn unknown() {
    let empty = Standings::default();
    let line = empty.line(Action::Review, MODELS, &[]);
    assert_eq!(line[..3], [ERGO, GLM, KIMI], "a tie changed the order");
    assert!(!line.contains(&GLM_FLASH), "one family voted twice");
    let without = [KIMI.to_owned(), "z-ai/glm-6".to_owned()];
    let line = empty.line(Action::Judge, MODELS, &without);
    let is_out = |model: &&&str| ["kimi", "glm"].contains(&model_family(model));
    assert!(!line.iter().any(|model| is_out(&model)), "{line:?}");
    assert_eq!(line.len(), 5);
}

fn outcomes() {
    use Outcome::{Declined, Interrupted, Landed, NoRepair, Ready, Refuted, Rejected, Stale};
    let fate = |outcome| Fate {
        outcome,
        is_false: false,
        came_back: false,
    };
    for job in [Action::Judge, Action::Repair, Action::Review] {
        assert_eq!(fate(Landed).proves(job, true), Shown(true));
        let bad = Fate {
            is_false: true,
            ..fate(Landed)
        };
        assert_eq!(bad.proves(job, true), Shown(false), "a false alarm held");
        assert_eq!(fate(Refuted).proves(job, true), Voted);
        for outcome in [Declined, Interrupted, NoRepair, Ready, Stale] {
            assert_eq!(fate(outcome).proves(job, true), Open, "{outcome:?} proved");
            assert_eq!(fate(outcome).proves(job, false), Voted);
        }
        let refused = [Open, Voted][usize::from(job == Action::Repair)];
        assert_eq!(fate(Rejected).proves(job, true), refused);
        let returned = Fate {
            came_back: true,
            ..fate(Landed)
        };
        let is_real = job == Action::Judge;
        assert_eq!(returned.proves(job, true), Shown(is_real), "{job:?}");
    }
}

fn votes(job: Action) {
    let mut standings = Standings::default();
    let split = [(ERGO, Some(true)), (GLM, Some(false)), (KIMI, Some(false))];
    standings.voted(job, &split, Voted, 1.0);
    let tries = |standings: &Standings, model: &str| {
        let mut rows = standings.rows();
        let row = rows.find(|(_, known, _, _)| *known == model);
        row.map(|(_, _, tally, _)| (tally.tries, tally.right))
    };
    assert_eq!(tries(&standings, ERGO), Some(([1.0, 0.0], [0.0; 2])));
    assert_eq!(
        tries(&standings, GLM),
        Some(([1.0, 0.0], [1.0, 0.0])),
        "a vote the third confirmed doesn't count"
    );
    let decided = "the deciding vote proved itself";
    assert_eq!(tries(&standings, KIMI), None, "{decided}");
    let approved = [(ERGO, Some(false)), (GLM, Some(true)), (KIMI, Some(true))];
    standings.voted(job, &approved, Shown(false), 1.0);
    let wrong = Some(([1.0, 0.0], [0.0; 2]));
    assert_eq!(tries(&standings, KIMI), wrong, "a wrong decision is lost");
    let spoiled = [(ERGO, None), (GLM, Some(true)), (DEEPSEEK, Some(true))];
    standings.voted(job, &spoiled, Shown(true), 1.0);
    let (tried, right) = tries(&standings, ERGO).expect("a tally");
    assert_eq!((tried, right), ([2.0, 1.0], [1.0, 0.0]), "a spoiled vote");
    let agreed = Some(([0.0, 1.0], [0.0, 1.0]));
    assert_eq!(
        tries(&standings, DEEPSEEK),
        agreed,
        "an agreed vote is lost"
    );
    let labels = |standings: &Standings| {
        let of = |(_, _, tally, _): (_, _, Tally, _)| (tally.voted, tally.open);
        standings.rows().map(of).collect::<Vec<_>>()
    };
    let before = (tries(&standings, KIMI), labels(&standings));
    assert_eq!(before.1[..3], [(1.0, 0.0), (0.0, 0.0), (1.0, 0.0)]);
    standings.voted(job, &split, Open, 1.0);
    assert_eq!(tries(&standings, KIMI), before.0, "judged by an open end");
    let opened = before.1.iter().zip([1.0, 0.0, 1.0, 1.0]);
    let opened: Vec<_> = opened.map(|((voted, _), open)| (*voted, open)).collect();
    assert_eq!(labels(&standings), opened, "hid an open end");
}

fn newcomers(job: Action) {
    let mut standings = Standings::default();
    for turn in 0..40 {
        for (model, caught) in [(ERGO, 9), (DEEPSEEK, 10), (GLM, 3)] {
            standings.tried(job, model, Shown(turn % 2 == 0), true, 1.0);
            standings.tried(job, model, Voted, turn % 10 < caught, 1.0);
        }
    }
    let known = [ERGO, GLM, DEEPSEEK];
    let line = standings.line(job, &known, &[]);
    assert_eq!(line, [DEEPSEEK, ERGO, GLM], "{job:?}");
    let pool = [KIMI, ERGO, GLM, DEEPSEEK];
    let line = standings.line(job, &pool, &[]);
    assert_eq!(line, [DEEPSEEK, ERGO, GLM, KIMI], "a newcomer stood in");
    let trial = |standings: &Standings| {
        let without = [DEEPSEEK.to_owned()];
        standings.pick(job, Seat::Trial, &pool, &without)
    };
    assert_eq!(trial(&standings), Some(KIMI), "a newcomer never got a seat");
    let without = [ERGO, DEEPSEEK].map(str::to_owned);
    let line = standings.line(job, &pool, &without);
    assert_eq!(line, [GLM, KIMI], "nobody known on the first seat");
    let without = pool.map(str::to_owned);
    assert_eq!(standings.pick(job, Seat::Trial, &pool, &without), None);
    for tries in 1..=20 {
        standings.tried(job, KIMI, Voted, false, 1.0);
        assert_eq!(standings.line(job, &pool, &[])[0], DEEPSEEK, "led");
        let is_over = trial(&standings) == Some(ERGO);
        assert!(tries < 3 || is_over, "{tries} misses, still seated");
    }
    let mut flood = Standings::default();
    for turn in 0..60 {
        flood.tried(job, GLM, Shown(true), true, 1.0);
        flood.tried(job, ERGO, Shown(turn % 2 == 0), true, 1.0);
        flood.tried(job, GLM, Voted, turn % 5 == 0, 0.2);
        flood.tried(job, ERGO, Voted, true, 0.2);
    }
    let line = flood.line(job, &[GLM, ERGO], &[]);
    assert_eq!(line[0], ERGO, "approving everything looked good");
}

fn prices() {
    let job = Action::Review;
    let line = |misses: usize, age_ms: u64| {
        let mut standings = Standings::default();
        for turn in 0..50 {
            for (model, nano_usd) in [(ERGO, 100_000_000), (KIMI, 50_000_000)] {
                standings.tried(job, model, Shown(turn % 2 == 0), true, 1.0);
                standings.spent(job, model, nano_usd, 1.0);
            }
        }
        for _ in 0..misses {
            standings.tried(job, KIMI, Voted, false, weight(age_ms));
        }
        standings.line(job, &[ERGO, KIMI], &[])
    };
    assert_eq!(line(0, 0), [KIMI, ERGO], "equal work cost twice");
    assert_eq!(line(5, 0), [ERGO, KIMI], "price beat quality");
    let old = line(5, 35 * 86_400_000);
    assert_eq!(old, [KIMI, ERGO], "old misses counted forever");
    let mut standings = Standings::default();
    for turn in 0..1000 {
        for (model, nano_usd, caught) in [(KIMI, 1_000_000, 8), (ERGO, 1_500_000_000, 10)] {
            standings.tried(job, model, Shown(true), true, 1.0);
            standings.tried(job, model, Voted, turn % 10 < caught, 1.0);
            standings.spent(job, model, nano_usd, 1.0);
        }
    }
    let line = standings.line(job, &[KIMI, ERGO], &[]);
    assert_eq!(line, [ERGO, KIMI], "a low price beat surely better work");
}

fn writers() {
    let mut standings = Standings::default();
    let mut drafts = [0_usize; 3];
    let pool = [GLM, ERGO, KIMI];
    for turn in 0..90_usize {
        let next = standings.pick(Action::Repair, Seat::Trial, &pool, &[]);
        let next = next.expect("a writer");
        let seat = pool.iter().position(|model| *model == next);
        let seat = seat.expect("a known writer");
        drafts[seat] += 1;
        let is_right = [turn % 5 == 0, turn % 5 > 0, turn % 5 < 2][seat];
        standings.tried(Action::Repair, next, Shown(is_right), is_right, 1.0);
        standings.spent(Action::Repair, next, 200_000_000, 1.0);
    }
    assert!(drafts[1] > 60, "the best writer waited: {drafts:?}");
    assert!(drafts.iter().all(|n| *n > 0), "never tried: {drafts:?}");
    let hunters = standings.line(Action::Hunt, &pool, &[]);
    assert_eq!(hunters, pool, "one job's record told on another");
}
