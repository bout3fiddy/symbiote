use anyhow::Result;
use symbiote_core::standing::Truth::{Open, Shown};
use symbiote_core::standing::{Fate, Seat, Standings, weight};
use symbiote_core::{Action, model_family};
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, GLM_FLASH, KIMI, MODELS};

const VOTES: [Action; 2] = [Action::Judge, Action::Review];

pub(super) fn replay() -> Result<()> {
    unknown();
    fates();
    for job in VOTES {
        votes(job);
        unproven(job);
        newcomers(job);
    }
    turns(Action::Derive);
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

fn fates() {
    let landed = Fate {
        is_real: true,
        is_landed: true,
        is_false: false,
        is_broken: false,
    };
    let later = Fate {
        is_landed: false,
        ..landed
    };
    let voted = Fate {
        is_real: false,
        ..later
    };
    let with = |is_false, is_broken, fate| Fate {
        is_false,
        is_broken,
        ..fate
    };
    for job in [Action::Hunt, Action::Judge, Action::Repair, Action::Review] {
        let is_fix = matches!(job, Action::Repair | Action::Review);
        let of_find = |truth| if is_fix { Open } else { truth };
        assert_eq!(landed.proves(job, true), Shown(true));
        let refused = landed.proves(job, false);
        assert_eq!(refused, of_find(Shown(true)), "{job:?}: a refusal alone");
        let alarm = with(true, false, landed).proves(job, true);
        assert_eq!(alarm, Shown(false), "a false alarm held");
        let returned = with(false, true, landed).proves(job, true);
        assert_eq!(returned, Shown(!is_fix), "{job:?}: a fix taken back");
        let red = with(false, true, voted);
        let checked = if is_fix { Shown(false) } else { Open };
        assert_eq!(red.proves(job, true), checked, "{job:?}: red checks");
        assert_eq!(red.proves(job, false), Open, "{job:?}: never checked");
        let proven = later.proves(job, true);
        assert_eq!(proven, of_find(Shown(true)), "{job:?}: a later run");
        for is_approved in [true, false] {
            let told = voted.proves(job, is_approved);
            assert_eq!(told, Open, "{job:?}: votes alone, {is_approved}");
        }
    }
}

fn votes(job: Action) {
    let mut standings = Standings::default();
    let of = |standings: &Standings, model: &str| {
        let mut rows = standings.rows();
        let row = rows.find(|(_, known, _, _)| *known == model);
        row.map(|(_, _, tally, _)| (tally.tries, tally.right, tally.open))
    };
    let split = [(ERGO, Some(true)), (GLM, Some(false)), (KIMI, Some(false))];
    standings.voted(job, &split, Open, 1.0);
    for (model, vote) in split {
        let open = Some(([0.0; 2], [0.0; 2], 1.0));
        assert_eq!(of(&standings, model), open, "graded by votes: {vote:?}");
    }
    let approved = [(ERGO, Some(false)), (GLM, Some(true)), (KIMI, Some(true))];
    standings.voted(job, &approved, Shown(false), 1.0);
    let wrong = Some(([1.0, 0.0], [0.0; 2], 1.0));
    assert_eq!(of(&standings, KIMI), wrong, "a wrong decision is lost");
    let spoiled = [(ERGO, None), (GLM, Some(true)), (DEEPSEEK, Some(true))];
    standings.voted(job, &spoiled, Shown(true), 1.0);
    let told = Some(([1.0; 2], [1.0, 0.0], 1.0));
    assert_eq!(of(&standings, ERGO), told, "a spoiled vote");
    let agreed = Some(([0.0, 1.0], [0.0, 1.0], 0.0));
    assert_eq!(of(&standings, DEEPSEEK), agreed, "an agreed vote is lost");
    let decided = [
        (ERGO, Some(true)),
        (GLM, Some(false)),
        (DEEPSEEK, Some(true)),
    ];
    standings.voted(job, &decided, Shown(true), 1.0);
    let proved = "the deciding vote proved itself";
    assert_eq!(of(&standings, DEEPSEEK), agreed, "{proved}");
}

fn unproven(job: Action) {
    let mut standings = Standings::default();
    for (model, votes) in [(ERGO, 0), (GLM, 20)] {
        standings.tried(job, model, Shown(true), true, 1.0);
        standings.tried(job, model, Shown(false), false, 1.0);
        for turn in 0..votes {
            standings.tried(job, model, Open, turn % 4 == 0, 1.0);
        }
        standings.spent(job, model, 100_000_000 * (2 + votes), 1.0);
    }
    let lead = |standings: &Standings| {
        let worth: Vec<_> = standings.rows().map(|row| row.3).collect();
        worth[0] - worth[1]
    };
    let unproven = lead(&standings);
    assert!(unproven.abs() < 0.01, "work without proof: {unproven}");
    for _ in 0..20 {
        standings.tried(job, ERGO, Shown(true), true, 1.0);
    }
    let proven = lead(&standings);
    assert!(proven > 0.2, "work that held counted for little: {proven}");
}

fn turns(job: Action) {
    let mut standings = Standings::default();
    let pool = [KIMI, ERGO, GLM, DEEPSEEK];
    for turn in 0..40 {
        let next = standings.pick(job, Seat::Trial, &pool, &[]);
        let next = next.expect("a model for the job");
        assert_eq!(next, pool[turn % 4], "unproven work went by its price");
        let nano_usd = if next == DEEPSEEK {
            1_000_000
        } else {
            900_000_000
        };
        standings.spent(job, next, nano_usd, 1.0);
        standings.tried(job, next, Open, false, 1.0);
    }
    standings.tried(job, GLM, Shown(true), true, 1.0);
    let next = standings.pick(job, Seat::Trial, &pool, &[]);
    assert_eq!(next, Some(GLM), "the first proof changed nothing");
}

fn newcomers(job: Action) {
    let mut standings = Standings::default();
    for turn in 0..40 {
        for (model, caught) in [(ERGO, 9), (DEEPSEEK, 10), (GLM, 3)] {
            standings.tried(job, model, Shown(turn % 2 == 0), true, 1.0);
            standings.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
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
        standings.tried(job, KIMI, Shown(false), false, 1.0);
        assert_eq!(standings.line(job, &pool, &[])[0], DEEPSEEK, "led");
        let is_over = trial(&standings) == Some(ERGO);
        assert!(tries < 6 || is_over, "{tries} misses, still seated");
    }
    let mut proven = Standings::default();
    for turn in 0..40 {
        for model in [ERGO, GLM, DEEPSEEK] {
            proven.tried(job, model, Shown(true), true, 1.0);
            proven.tried(job, model, Shown(false), turn % 10 > 0, 1.0);
        }
    }
    let mut seats = vec![];
    for turn in 0..50 {
        let next = trial(&proven).expect("a second voter");
        let truth = if turn < 3 { Shown(true) } else { Open };
        proven.tried(job, next, truth, true, 1.0);
        seats.push(next);
    }
    let new = seats.iter().position(|model| *model != KIMI);
    assert!(new.is_some_and(|new| (3..10).contains(&new)), "{seats:?}");
    let rare = seats.iter().filter(|model| **model == KIMI).count();
    assert!(rare < 10, "a newcomer kept the seat: {seats:?}");
    let mut flood = Standings::default();
    for turn in 0..60 {
        flood.tried(job, GLM, Shown(true), true, 1.0);
        flood.tried(job, ERGO, Shown(turn % 2 == 0), true, 1.0);
        flood.tried(job, GLM, Shown(false), turn % 5 == 0, 0.2);
        flood.tried(job, ERGO, Shown(false), true, 0.2);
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
            standings.tried(job, KIMI, Shown(false), false, weight(age_ms));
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
            standings.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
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
