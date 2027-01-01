use anyhow::Result;
use symbiote_core::standing::Truth::{Open, Shown};
use symbiote_core::standing::{Fate, Seat, Standings, weight};
use symbiote_core::{Action, Severity, model_family};
use symbiote_providers::catalog::{DEEPSEEK, ERGO, GLM, GLM_FLASH, KIMI, MODELS};

const VOTES: [Action; 2] = [Action::Judge, Action::Review];

pub(super) fn replay() -> Result<()> {
    unknown();
    fates();
    for job in VOTES {
        votes(job);
        unproven(job);
        newcomers(job);
        dead_calls(job);
    }
    turns(Action::Derive);
    prices();
    scarcity();
    times();
    starts();
    refusals();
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
    for turn in 0..20 {
        standings.tried(job, ERGO, Shown(turn % 2 == 0), true, 1.0);
    }
    let proven = lead(&standings);
    assert!(proven > 0.2, "work that held counted for little: {proven}");
}

fn turns(job: Action) {
    let mut standings = Standings::default();
    let pool = [KIMI, ERGO, GLM, DEEPSEEK];
    let seat = |standings: &mut Standings| {
        let next = standings.pick(job, Seat::Trial, &pool, &[]);
        let next = next.expect("a model for the job");
        let known = standings.pick(job, Seat::Known, &pool, &[]);
        assert_eq!(standings.pick(job, Seat::Alone, &pool, &[]), known);
        let nano_usd = [900_000_000, 1_000_000][usize::from(next == DEEPSEEK)];
        standings.spent(job, next, nano_usd, 1.0);
        standings.tried(job, next, Open, false, 1.0);
        next
    };
    for turn in 0..40 {
        let next = seat(&mut standings);
        assert_eq!(next, pool[turn % 4], "unproven work went by its price");
    }
    standings.tried(job, DEEPSEEK, Shown(true), true, 1.0);
    let seats: Vec<_> = (0..40).map(|_| seat(&mut standings)).collect();
    let cheap = seats.iter().filter(|model| **model == DEEPSEEK).count();
    assert!(cheap > 20, "the first proof changed nothing: {seats:?}");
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
    let without = [ERGO, DEEPSEEK].map(str::to_owned);
    let line = standings.line(job, &pool, &without);
    assert_eq!(line, [GLM, KIMI], "nobody known on the first seat");
    let without = pool.map(str::to_owned);
    assert_eq!(standings.pick(job, Seat::Trial, &pool, &without), None);
    let seats = |standings: &mut Standings| {
        let without = [DEEPSEEK.to_owned()];
        let next = (0..100).filter(|_| {
            let next = standings.pick(job, Seat::Trial, &pool, &without);
            let next = next.expect("a second voter");
            let alone = standings.pick(job, Seat::Alone, &pool, &without);
            assert_ne!(alone, Some(KIMI), "a newcomer decided alone");
            standings.tried(job, next, Open, true, 1.0);
            next == KIMI
        });
        next.count()
    };
    let new = seats(&mut standings);
    assert!((5..60).contains(&new), "a newcomer sat {new} times");
    for _ in 0..20 {
        standings.tried(job, KIMI, Shown(false), false, 1.0);
        assert_eq!(standings.line(job, &pool, &[])[0], DEEPSEEK, "led");
    }
    let new = seats(&mut standings);
    assert!(new < 3, "20 misses, still seated {new} times");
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

fn dead_calls(job: Action) {
    let mut standings = Standings::default();
    for turn in 0..40 {
        for model in [ERGO, GLM] {
            standings.tried(job, model, Shown(turn % 2 == 0), turn % 10 < 7, 1.0);
            standings.spent(job, model, 50_000_000, 1.0);
        }
    }
    for _ in 0..20 {
        standings.unanswered(job, GLM, 1.0, 1.0, true);
    }
    let line = standings.line(job, &[GLM, ERGO], &[]);
    assert_eq!(line, [ERGO, GLM], "{job:?}: dead calls kept Known");
    let count_picks =
        |mut state: Standings, pool: &[&str], out: &[String], target: &str, rounds: usize| {
            (0..rounds)
                .filter(|_| {
                    let next = state
                        .pick(job, Seat::Trial, pool, out)
                        .expect("a trial pick");
                    state.tried(job, next, Open, true, 1.0);
                    next == target
                })
                .count()
        };
    let dead_picks = count_picks(standings.clone(), &[ERGO, GLM], &[], GLM, 100);
    assert!(dead_picks < 5, "{job:?}: 20 dead calls sat {dead_picks}");
    let mut healthy = Standings::default();
    for turn in 0..40 {
        for (model, caught, passed) in [(ERGO, 9, 9), (GLM, 3, 7)] {
            healthy.tried(job, model, Shown(true), turn % 10 < passed, 1.0);
            healthy.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
            healthy.spent(job, model, 50_000_000, 1.0);
        }
    }
    let out = [ERGO.to_owned()];
    let fresh_picks = count_picks(healthy.clone(), &[ERGO, GLM, KIMI], &out, KIMI, 100);
    assert!(fresh_picks >= 5, "{job:?}: newcomer sat {fresh_picks}");
    healthy.unanswered(job, KIMI, 1.0, 1.0, true);
    let one_stall = count_picks(healthy, &[ERGO, GLM, KIMI], &out, KIMI, 200);
    assert!(one_stall > 0, "{job:?}: 1-stall newcomer locked out");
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
    for (dear, line) in [(150_000_000, [ERGO, KIMI]), (1_500_000_000, [KIMI, ERGO])] {
        let mut standings = Standings::default();
        for turn in 0..1000 {
            for (model, nano_usd, caught) in [(KIMI, 1_000_000, 8), (ERGO, dear, 10)] {
                standings.tried(job, model, Shown(true), true, 1.0);
                standings.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
                standings.spent(job, model, nano_usd, 1.0);
            }
        }
        let known = standings.line(job, &[KIMI, ERGO], &[]);
        assert_eq!(known, line, "a tenth more caught for {dear}");
    }
    for job in [Action::Find, Action::Hunt, Action::Judge, Action::Review] {
        let mut standings = Standings::default();
        for turn in 0..1000 {
            for (model, nano_usd, caught) in [(KIMI, 7_000_000, 8), (ERGO, 100_000_000, 10)] {
                standings.tried(job, model, Shown(true), true, 1.0);
                standings.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
                standings.spent(job, model, nano_usd, 1.0);
            }
        }
        let mut first = |fixes_per_usd, need| {
            standings.priced(fixes_per_usd * 2.0, Default::default());
            standings.pressed(need);
            standings.line(job, &[KIMI, ERGO], &[])[0]
        };
        let prices = [0.01, 0.2, 1.0, 4.0, 10.0].map(|price| first(price, 0.0));
        assert_eq!(prices, [ERGO, ERGO, ERGO, KIMI, KIMI], "{job:?}");
        let plenty = [1.0, 4.0].map(|price| first(price, -1.0));
        assert_eq!(plenty, [ERGO; 2], "{job:?}: saved what was to be used");
        assert_eq!(first(1.0, 1.0), KIMI, "{job:?}: dear with little left");
        let choice = if job == Action::Review { ERGO } else { KIMI };
        assert_eq!(first(1.5, 0.0), choice, "{job:?}");
    }
}

fn scarcity() {
    let mut standings = Standings::default();
    let job = Action::Review;
    for turn in 0..500 {
        for (model, nano_usd, caught) in [(KIMI, 20_000_000, 6), (ERGO, 100_000_000, 9)] {
            standings.tried(job, model, Shown(true), true, 1.0);
            standings.spent(job, model, nano_usd, 1.0);
            standings.tried(job, model, Shown(false), turn % 10 < caught, 1.0);
            standings.spent(job, model, nano_usd, 1.0);
        }
    }
    let picks = |standings: &mut Standings| {
        [-1.0, 0.0, 1.0].map(|need| {
            standings.pressed(need);
            standings.line(job, &[KIMI, ERGO], &[])[0]
        })
    };
    standings.priced(3.0, Severity::Medium);
    assert_eq!(picks(&mut standings), [ERGO, ERGO, KIMI]);
    standings.graded(Severity::High);
    assert_eq!(picks(&mut standings), [ERGO, ERGO, ERGO]);
}

fn times() {
    let mut standings = Standings::default();
    for _ in 0..20 {
        for (model, minutes) in [(ERGO, 30.0), (KIMI, 5.0)] {
            standings.tried(Action::Repair, model, Shown(true), true, 1.0);
            standings.spent(Action::Repair, model, 50_000_000, 1.0);
            standings.took(Action::Repair, model, minutes, 1.0);
        }
    }
    let line = |standings: &Standings| standings.line(Action::Repair, &[ERGO, KIMI], &[]);
    assert_eq!(
        line(&standings),
        [KIMI, ERGO],
        "equal work took six times as long"
    );
    let cost: Vec<_> = standings.rows().map(|row| row.2.usd).collect();
    assert_eq!(cost[0], cost[1], "minutes on the bill");
    for _ in 0..10 {
        standings.tried(Action::Repair, KIMI, Shown(false), false, 1.0);
    }
    assert_eq!(line(&standings), [ERGO, KIMI], "speed beat quality");
}

fn starts() {
    for job in [Action::Hunt, Action::Judge, Action::Repair, Action::Review] {
        let mut standings = Standings::default();
        standings.starts(job, KIMI, [8, 10]);
        let line = |standings: &Standings| standings.line(job, &[ERGO, KIMI], &[])[0];
        assert_eq!(
            line(&standings),
            KIMI,
            "{job:?}: a start counted for nothing"
        );
        for turn in 0..60 {
            standings.tried(job, ERGO, Shown(turn % 2 == 0), true, 1.0);
            standings.tried(job, KIMI, Shown(turn % 2 == 0), turn % 4 == 0, 1.0);
        }
        assert_eq!(
            line(&standings),
            ERGO,
            "{job:?}: a start outlived its proof"
        );
    }
}

fn refusals() {
    let mut standings = Standings::default();
    for turn in 0..60 {
        let is_faulty = turn % 3 == 0;
        let votes = [
            (ERGO, Some(!is_faulty)),
            (KIMI, Some(true)),
            (GLM, Some(!is_faulty)),
        ];
        let votes = &votes[..if is_faulty { 3 } else { 2 }];
        standings.voted(Action::Review, votes, Shown(!is_faulty), 1.0);
    }
    let line = standings.line(Action::Review, &[KIMI, ERGO], &[]);
    assert_eq!(line, [ERGO, KIMI], "waving everything through paid");
    let mut rows = standings.rows();
    let sleepy = rows.find(|row| row.1 == KIMI).expect("a reviewer").2;
    assert_eq!((sleepy.right, sleepy.tries), ([0.0, 40.0], [20.0, 40.0]));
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
