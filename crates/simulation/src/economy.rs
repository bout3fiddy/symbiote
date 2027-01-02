use super::Stream;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::economy::{Books, Economy, Episode, Turn};
use symbiote_core::knobs::{
    Effort::{High, Low},
    LEVELS,
};
use symbiote_core::standing::{Seat, Standings, Truth::Shown};
use symbiote_core::{Action, Severity, Severity::Low as UNIT, model_family};

const ROUNDS: usize = 3;
const POLICIES: usize = 1 << ROUNDS;
const PATHS: u64 = 4_u64.pow(ROUNDS as u32);
const TOLERANCE: f64 = 1e-12;
const COPIES: u64 = 64;
const WRITERS: [&str; 4] = ["oak", "ash", "oak-small", "elm"];

#[derive(Clone, Copy)]
struct Choice {
    cost: u64,
    land: u64,
    retry: u64,
}

struct Table {
    before: u64,
    rounds: [[Choice; 2]; ROUNDS],
}

pub(super) fn replay(seed: u64) {
    let mut random = Stream(seed);
    for _ in 0..128 {
        let mut choice = |round: usize| {
            let retry = u64::from(round + 1 < ROUNDS) * (1 + random.next() % 3);
            Choice {
                cost: 1 + random.next() % 8,
                land: random.next() % (5 - retry),
                retry,
            }
        };
        let rounds = std::array::from_fn(|round| [choice(round), choice(round)]);
        let before = random.next() % 8;
        let table = Table { before, rounds };
        let mut runs = Vec::new();
        let ends = std::array::from_fn(|policy| play(&table, policy, &mut runs));
        balanced(&runs);
        exact(&table, &runs, ends);
        chosen(&runs, &mut random);
    }
    selection();
    newcomers();
    rescued();
    dear();
    untried();
    effort(&mut random);
    split_runs();
    last_round();
    last_round_bounds();
    finisher_round();
    debt_properties(&mut random);
    debt_turns();
    scarce_votes(&mut random);
    provisional();
    rescue_class_swap();
    routed();
    rework();
}

fn play(table: &Table, policy: usize, runs: &mut Vec<Episode>) -> [u64; 2] {
    assert!(policy < POLICIES);
    let (mut alive, mut fixed, mut spent) = (PATHS, 0, PATHS * table.before);
    let (mut turns, mut paid) = (Vec::new(), table.before);
    for (round, choices) in table.rounds.iter().enumerate() {
        let writer = (policy >> round) & 1;
        let Choice { cost, land, retry } = choices[writer];
        turns.push(Turn {
            writer: WRITERS[writer].to_owned(),
            cost: cost as f64,
            ..Turn::default()
        });
        spent += alive * cost;
        paid += cost;
        alive /= 4;
        fixed += alive * land;
        for (is_landed, ways) in [(true, land), (false, 4 - land - retry)] {
            runs.extend((ways > 0).then(|| Episode {
                id: runs.len() as u64 + 1,
                weight: (alive * ways) as f64 / PATHS as f64,
                points: u64::from(is_landed),
                end: Some(is_landed),
                cost: paid as f64,
                debt: 0.0,
                refused: 0,
                turns: turns.clone(),
            }));
        }
        alive *= retry;
    }
    assert_eq!(alive, 0);
    assert!(fixed <= PATHS && spent >= PATHS);
    [fixed, spent]
}

fn mean(runs: &[Episode], round: usize, worth: impl Fn(&Episode) -> Option<f64>) -> f64 {
    assert!(round < ROUNDS);
    let (mut sum, mut weight) = (0.0, 0.0);
    for run in runs.iter().filter(|run| run.turns.len() > round) {
        if let Some(worth) = worth(run) {
            sum += run.weight * worth;
            weight += run.weight;
        }
    }
    assert!(weight > 0.0);
    sum / weight
}

fn balanced(runs: &[Episode]) {
    let books = Books::new(runs, UNIT);
    let balance: f64 = runs
        .iter()
        .map(|run| run.weight * (run.points as f64 - books.lambda * run.cost))
        .sum();
    if runs.iter().any(|run| run.weight * run.points as f64 > 0.0) {
        assert!(runs.iter().any(|run| run.weight * run.cost > 0.0));
        assert!(balance.abs() < 1e-9, "unbalanced price: {balance}");
    }
    let whole = mean(runs, 0, |run| {
        assert!(run.turns.iter().all(|turn| !turn.stands_in));
        let cost: f64 = run.turns.iter().map(|turn| turn.cost).sum();
        Some(f64::from(run.end.expect("settled")) - books.lambda * cost)
    });
    assert!((books.value(0) - whole).abs() < TOLERANCE);
}

fn exact(table: &Table, runs: &[Episode], ends: [[u64; 2]; POLICIES]) {
    let books = Books::new(runs, UNIT);
    let [fixed, spent] = ends.iter().fold([0, 0], |[r, c], [a, b]| [r + a, c + b]);
    let balance = (fixed as f64 - books.lambda * spent as f64) / PATHS as f64;
    assert!(balance.abs() < TOLERANCE, "the books do not balance");
    let mut greedy = 0;
    for round in 0..ROUNDS {
        let next = |run: &Episode| match run.turns.len() > round + 1 {
            true => books.value(round + 1),
            false => f64::from(run.end.expect("settled")),
        };
        let step = |run: &Episode| Some(next(run) - books.lambda * run.turns[round].cost);
        let usual = mean(runs, round, step);
        assert!((books.value(round) - usual).abs() < TOLERANCE, "Bellman");
        let scores = [0, 1].map(|at| {
            let is_own = |run: &Episode| run.turns[round].writer == WRITERS[at];
            mean(runs, round, |run| {
                is_own(run).then(|| books.left(run, round))
            })
        });
        greedy |= usize::from(scores[1] > scores[0]) << round;
    }
    let copies = (0..COPIES).flat_map(|nr| {
        let own = move |run: &Episode| Episode {
            id: nr * runs.len() as u64 + run.id,
            ..run.clone()
        };
        runs.iter().map(own)
    });
    let economy = Economy::new(copies.collect(), &BTreeMap::new(), None, UNIT);
    let mut learned = 0;
    for round in 0..ROUNDS {
        let line = economy.line(&WRITERS[..2], &[], round);
        learned |= usize::from(line[0] == WRITERS[1]) << round;
    }
    for (choice, most) in [(greedy, 100), (learned, 101)] {
        let [landed, paid] = ends[choice];
        let is_worse = landed * spent * most < fixed * paid * 100;
        assert!(!is_worse, "the best choices lost fixes per dollar");
    }
    let compare = |a: &usize, b: &usize| {
        let [[r, c], [s, d]] = [ends[*a], ends[*b]];
        (r * d).cmp(&(s * c))
    };
    let best = (0..POLICIES).max_by(compare).expect("a policy");
    let mut runs = Vec::new();
    play(table, best, &mut runs);
    let lambda = Books::new(&runs, UNIT).lambda;
    let left = ends.map(|[r, c]| (r as f64 - lambda * c as f64) / PATHS as f64);
    let most = left.into_iter().fold(f64::NEG_INFINITY, f64::max);
    assert!(most.abs() < TOLERANCE, "something beats the best");
    for run in &mut runs {
        let books = Books::new(std::slice::from_ref(run), UNIT);
        let dear = books.left(run, 0);
        run.turns[0].cost -= 1.0;
        assert!(books.left(run, 0) >= dear, "cheaper is worse");
    }
}

fn chosen(runs: &[Episode], random: &mut Stream) {
    let seed = random.next();
    let book = |runs: Vec<Episode>| Economy::new(runs, &BTreeMap::new(), Some(seed), UNIT);
    let economy = book(runs.to_vec());
    let mut again = [runs, &runs[..runs.len() / 2]].concat();
    for at in 1..again.len() {
        again.swap(at, random.next() as usize % (at + 1));
    }
    assert_eq!(book(again), economy, "evidence counted twice");
    let mut dearer = runs.to_vec();
    for run in &mut dearer {
        run.cost *= 8.0;
        run.turns.iter_mut().for_each(|turn| turn.cost *= 8.0);
    }
    let dearer = book(dearer);
    assert_eq!(dearer.books.lambda * 8.0, economy.books.lambda);
    let out = WRITERS[random.next() as usize % WRITERS.len()];
    let without = [out.to_owned()];
    let line = economy.line(&WRITERS, &without, 0);
    assert_eq!(dearer.line(&WRITERS, &without, 0), line, "another currency");
    let mut seen = BTreeSet::from([model_family(out)]);
    assert!(line.iter().all(|model| seen.insert(model_family(model))));
    assert_eq!(seen.len(), 3, "a family is missing");
    let (one, two) = (["oak".to_owned()], WRITERS.map(str::to_owned));
    assert_eq!(economy.next(&WRITERS, &[], &without, 0), Some(line[0]));
    let after = economy.line(&WRITERS, &one, 0);
    assert_eq!(economy.next(&WRITERS, &one, &[], 0), Some(after[0]));
    let again = economy.line(&WRITERS, &two[3..], 0);
    assert_eq!(economy.next(&WRITERS, &two, &[], 0), Some(again[0]));
    assert_eq!(economy.next(&WRITERS, &one, &two, 0), None);
    for (round, last) in two.iter().enumerate() {
        let turns = &two[..=round];
        let next = economy
            .next(&WRITERS, turns, &[], round)
            .expect("other family");
        assert_ne!(model_family(next), model_family(last));
        let eligible = economy.line(&WRITERS, std::slice::from_ref(last), round);
        assert_eq!(next, eligible[0]);
    }
    let gains = line.iter().map(|model| economy.gain(model, 0, None, None));
    assert!(gains.is_sorted_by(|a, b| a >= b));
}

fn newcomers() {
    let starts = BTreeMap::from([("ash".to_owned(), [9, 10])]);
    let empty = Economy::new(vec![], &starts, None, UNIT);
    assert_eq!(empty.line(&WRITERS, &[], 0)[0], "ash", "a starting point");
    let runs = [("ash", true), ("ash", true), ("fir", false), ("fir", false)];
    let runs = (1..).zip(runs).map(|(id, (writer, is_landed))| Episode {
        id,
        weight: 1.0,
        points: u64::from(is_landed),
        end: Some(is_landed),
        cost: 2.0,
        debt: 0.0,
        refused: 0,
        turns: vec![Turn {
            writer: writer.to_owned(),
            cost: 1.0,
            ..Turn::default()
        }],
    });
    let runs: Vec<_> = runs.collect();
    let mut same = BTreeSet::new();
    let mut firsts = BTreeMap::<_, usize>::new();
    for seed in 0..512 {
        let economy = Economy::new(runs.clone(), &BTreeMap::new(), Some(seed), UNIT);
        let first = economy.line(&["fir", "ash", "elm"], &[], 0)[0];
        *firsts.entry(first).or_default() += 1;
        let failed = Economy::new(runs[2..].to_vec(), &BTreeMap::new(), Some(seed), UNIT);
        same.insert(failed.line(&["fir", "ash", "elm"], &[], 0)[0]);
    }
    assert_eq!(same.len(), 3, "failures alone froze the choice");
    assert!(firsts["ash"] > firsts["elm"], "{firsts:?}");
    assert!(firsts["elm"] > firsts["fir"], "{firsts:?}");
    assert!(firsts["fir"] > 0, "never tried again: {firsts:?}");
}

fn rescued() {
    let turn = |(writer, cost): (&str, f64)| Turn {
        writer: writer.to_owned(),
        cost,
        ..Turn::default()
    };
    let runs = [
        ([("oak", 1.0), ("ash", 1.0)], false),
        ([("ash", 2.0), ("oak", 1.0)], true),
    ];
    let runs = (1..).zip(runs).map(|(id, (turns, is_landed))| Episode {
        id,
        weight: 1.0,
        points: u64::from(is_landed),
        end: Some(is_landed),
        cost: turns.iter().map(|turn| turn.1).sum(),
        debt: 0.0,
        refused: 0,
        turns: turns.map(turn).into(),
    });
    let runs: Vec<_> = runs.collect();
    let books = Books::new(&runs, UNIT);
    assert!(books.left(&runs[1], 0) < books.left(&runs[0], 0));
    let book = Economy::new(runs.clone(), &BTreeMap::new(), None, UNIT);
    let line = book.line(&WRITERS[..2], &[], 0);
    assert_eq!(
        line,
        ["oak", "ash"],
        "rescue credited to the refused writer"
    );
    rescue_credit(&runs);
    let mut later = runs;
    later[0].weight = 0.0;
    assert_eq!(
        Books::new(&later, UNIT).lambda,
        1.0 / 3.0,
        "the price of last week"
    );
}

fn rescue_credit(runs: &[Episode]) {
    let books = Books::new(runs, UNIT);
    let mut changed = runs.to_vec();
    for run in &mut changed {
        run.end = run.end.map(|landed| !landed);
        run.points = 1 - run.points;
    }
    let swapped = Books::new(&changed, UNIT);
    assert!((books.value(1) - swapped.value(1)).abs() < TOLERANCE);
    for (before, after) in runs.iter().zip(&changed) {
        assert!((books.left(before, 0) - swapped.left(after, 0)).abs() < TOLERANCE);
        assert_ne!(books.left(before, 1), swapped.left(after, 1));
    }
    let mut refused = runs[0].clone();
    refused.id = 3;
    refused.turns.truncate(1);
    refused.cost = refused.turns[0].cost;
    for end in [None, Some(false)] {
        refused.end = end;
        for later in runs {
            let pair = [refused.clone(), later.clone()];
            let books = Books::new(&pair, UNIT);
            let next = books.left(&refused, 0) + books.lambda * refused.cost;
            let expected = if end.is_some() { 0.0 } else { books.value(1) };
            assert!((next - expected).abs() < TOLERANCE);
        }
    }
    changed[0].turns[1].stands_in = true;
    let books = Books::new(&changed, UNIT);
    assert_eq!(books.value(1), books.left(&changed[1], 1));
    assert_eq!(books.left(&changed[0], 0), 1.0 - books.lambda * 2.0);
    assert!(books.value(0).abs() < TOLERANCE);
    assert_eq!(books.start(true), 1.0 - books.lambda * 1.5);
    assert_eq!(books.start(false), books.value(1) - books.lambda * 1.5);
}

fn dear() {
    let turn = |(writer, cost): (&str, f64)| Turn {
        writer: writer.to_owned(),
        cost,
        ..Turn::default()
    };
    let runs = (1..=16).map(|id| Episode {
        id,
        weight: 1.0,
        points: u64::from(id % 4 > 0),
        end: Some(id % 4 > 0),
        cost: if id < 3 { 8.0 } else { 1.0 },
        debt: 0.0,
        refused: 0,
        turns: match id {
            1 | 2 => vec![turn(("ash", 8.0))],
            _ => vec![turn(("oak", 1.0))],
        },
    });
    let runs: Vec<_> = runs.collect();
    let rankings = |runs: &[Episode]| {
        let rank = |seed| {
            let book = Economy::new(runs.to_vec(), &BTreeMap::new(), Some(seed), UNIT);
            book.line(&WRITERS[..2], &[], 0)
        };
        (0..512).map(rank).collect::<Vec<_>>()
    };
    let usual = rankings(&runs);
    let tried = usual.iter().any(|line| line[0] == "ash");
    assert!(tried, "two prices shut a writer out");
    let lambda = Books::new(&runs, UNIT).lambda;
    for need in [-2.0, 0.0, 2.0] {
        let pressure = symbiote_core::standing::pressure(need);
        let mut priced = runs.clone();
        for run in &mut priced {
            run.cost *= pressure;
            run.turns[0].cost *= pressure;
        }
        assert_eq!(Books::new(&priced, UNIT).lambda * pressure, lambda);
        assert_eq!(rankings(&priced), usual);
    }
}

fn untried() {
    let lost = Episode {
        id: 1,
        weight: 1.0,
        points: 0,
        end: Some(false),
        cost: 3.0,
        debt: 0.0,
        refused: 0,
        turns: vec![Turn {
            writer: "ash".to_owned(),
            cost: 3.0,
            ..Turn::default()
        }],
    };
    let books = Books::new(std::slice::from_ref(&lost), UNIT);
    assert!(books.left(&lost, 0) < 0.0, "money was free before a fix");
    assert_eq!(Books::default().lambda, books.lambda);
}

fn effort(random: &mut Stream) {
    let old = serde_json::to_value(symbiote_engine::Meter::default()).expect("old bill");
    assert!(old.get("effort").is_none());
    let bill: symbiote_engine::Meter = serde_json::from_value(old).expect("old record");
    assert_eq!(bill.level(), High);
    let (mut hits, mut found) = (0, 0);
    for world in 0..64 {
        let need = |word| match (world % 2, word) {
            (0, word) => word,
            (_, Low) => High,
            _ => Low,
        };
        let mut runs = Vec::new();
        for id in 1..=128 {
            let word = LEVELS[id as usize % 2];
            let draw = Some(random.next());
            let book = Economy::new(runs.clone(), &BTreeMap::new(), draw, UNIT);
            let effort = book.level("oak", 0, Some(word));
            hits += usize::from(id > 96 && effort == need(word));
            runs.push(Episode {
                id,
                weight: 1.0,
                points: u64::from(need(word) == Low || effort == High),
                cost: if effort == Low { 2.0 } else { 3.0 },
                debt: 0.0,
                end: Some(need(word) == Low || effort == High),
                refused: 0,
                turns: vec![Turn {
                    writer: "oak".into(),
                    effort,
                    word: Some(word),
                    cost: if effort == Low { 1.0 } else { 2.0 },
                    ..Turn::default()
                }],
            });
        }
        let book = Economy::new(runs.clone(), &BTreeMap::new(), None, UNIT);
        for run in &mut runs {
            run.cost *= 8.0;
            run.turns[0].cost *= 8.0;
        }
        let scaled = Economy::new(runs, &BTreeMap::new(), None, UNIT);
        for word in LEVELS {
            let best = book.level("oak", 0, Some(word));
            found += usize::from(best == need(word));
            assert_eq!(scaled.level("oak", 0, Some(word)), best);
        }
    }
    assert!(
        found * 20 >= 19 * 128,
        "found the level {found} times of 128"
    );
    assert!(hits * 10 >= 8 * 32 * 64, "right {hits} times of 2048");
}

const ARMS: [&str; 4] = ["a", "b", "c", "d"];
const SEEDS: usize = 200;
const PICKS: usize = 200;
const HISTORY: usize = 20;
const REVIEW_USD: f64 = 0.06;

fn selection() {
    let totals = [-2.0, 0.0, 2.0].map(|need| {
        let pressure = symbiote_core::standing::pressure(need);
        let mut totals = [0; 4];
        for seed in 0..SEEDS {
            let counts = picks(&mut Stream(seed as u64), pressure);
            for (total, count) in totals.iter_mut().zip(counts) {
                *total += count;
            }
        }
        assert_eq!(totals.iter().sum::<usize>(), SEEDS * PICKS);
        totals
    });
    assert!(
        totals.iter().all(|counts| *counts == totals[0]),
        "{totals:?}"
    );
    for [_, b, c, _] in totals {
        assert!(b * 10 < SEEDS * PICKS, "arm b: {totals:?}");
        assert!(c * 10 < SEEDS * PICKS, "arm c: {totals:?}");
    }
    equal_arms();
}

fn draft(arm: usize, random: &mut Stream) -> (f64, Option<bool>) {
    let (approved, failed, usd) = [
        (56, 9, 0.019),
        (13, 23, 0.057),
        (14, 57, 0.018),
        (48, 9, 0.077),
    ][arm];
    assert!(approved + failed <= 100);
    assert!(usd > 0.0);
    let draw = random.next() % 100;
    if draw < failed {
        (usd, None)
    } else {
        (usd + REVIEW_USD, Some(draw < failed + approved))
    }
}

fn finished(runs: &mut Vec<Episode>, turns: Vec<Turn>, is_landed: bool) {
    assert!(!turns.is_empty());
    assert!(turns.len() <= ROUNDS);
    runs.push(Episode {
        id: runs.len() as u64 + 1,
        weight: 1.0,
        points: u64::from(is_landed),
        end: Some(is_landed),
        cost: turns.iter().map(|turn| turn.cost).sum(),
        debt: 0.0,
        refused: 0,
        turns,
    });
}

fn picks(random: &mut Stream, pressure: f64) -> [usize; 4] {
    let mut runs = Vec::new();
    for _ in 0..HISTORY {
        for (arm, writer) in ARMS.iter().enumerate() {
            let (usd, result) = draft(arm, random);
            let turn = Turn {
                writer: (*writer).into(),
                cost: usd * pressure,
                ..Turn::default()
            };
            finished(&mut runs, vec![turn], result == Some(true));
        }
    }
    assert_eq!(runs.len(), HISTORY * ARMS.len());
    let mut counts = [0; 4];
    let mut turns = Vec::<Turn>::new();
    let mut attempts = 0;
    for _ in 0..PICKS {
        let book = Economy::new(runs.clone(), &BTreeMap::new(), Some(random.next()), UNIT);
        let id = runs.len() as u64 + 1;
        let next = match turns.last() {
            None => book.next(&ARMS, &[], &[], 0).expect("writer"),
            Some(last) if symbiote_core::may_change_hands(Some(id), turns.len()) => {
                book.finisher(&ARMS, &last.writer, &[], turns.len())
            }
            Some(last) => &last.writer,
        };
        let arm = ARMS.iter().position(|name| *name == next).expect("arm");
        counts[arm] += 1;
        let mut turn = Turn {
            writer: next.into(),
            ..Turn::default()
        };
        let mut landed = false;
        let remaining = attempts + 1..=ROUNDS;
        for attempt in remaining {
            attempts = attempt;
            let (usd, result) = draft(arm, random);
            turn.cost += usd * pressure;
            if let Some(ok) = result {
                landed = ok;
                break;
            }
        }
        turns.push(turn);
        if landed || attempts == ROUNDS {
            finished(&mut runs, std::mem::take(&mut turns), landed);
            attempts = 0;
        }
    }
    counts
}

fn equal_arms() {
    let mut runs = Vec::new();
    for at in 0..HISTORY {
        for writer in &ARMS[..2] {
            let turn = Turn {
                writer: (*writer).into(),
                cost: REVIEW_USD + 0.019,
                ..Turn::default()
            };
            finished(&mut runs, vec![turn], at % 2 == 0);
        }
    }
    let mut counts = [0; 2];
    for seed in 0..SEEDS {
        let mut random = Stream(seed as u64);
        let mut tried = false;
        for _ in 0..40 {
            let book = Economy::new(runs.clone(), &BTreeMap::new(), Some(random.next()), UNIT);
            let first = book.next(&ARMS[..2], &[], &[], 0).expect("writer");
            counts[usize::from(first == ARMS[1])] += 1;
            tried |= book.next(&ARMS[..3], &[], &[], 0) == Some(ARMS[2]);
        }
        assert!(tried, "new writer ignored at seed {seed}");
    }
    assert!(
        counts.iter().all(|n| n * 10 >= 3 * SEEDS * 40),
        "{counts:?}"
    );
}

fn split_runs() {
    let make = |(writer, cost, stands_in): (&str, f64, bool)| Turn {
        writer: writer.into(),
        cost,
        stands_in,
        ..Turn::default()
    };
    let turns = [
        ("oak", 1.2, false),
        ("ash", 0.4, true),
        ("ash", 1.5, false),
        ("elm", 2.1, false),
        ("oak", 1.7, false),
        ("ash", 1.3, false),
    ]
    .map(make);
    let whole = Episode {
        id: 1,
        weight: 0.75,
        points: 1,
        end: Some(true),
        cost: turns.iter().map(|turn| turn.cost).sum(),
        debt: 0.0,
        refused: 0,
        turns: turns.into(),
    };
    let other = Episode {
        id: 9,
        weight: 0.5,
        points: 0,
        end: Some(false),
        cost: 3.0,
        debt: 0.0,
        refused: 0,
        turns: vec![make(("ash", 1.0, false)), make(("oak", 2.0, false))],
    };
    let uncut = Books::new(&[whole.clone(), other.clone()], UNIT);
    assert_eq!(uncut.last_round(), 3);
    for cut in (1..whole.turns.len()).filter(|&cut| !whole.turns[cut].stands_in) {
        let prior = whole.turns[..cut].iter().filter(|t| !t.stands_in).count();
        let spent: f64 = whole.turns[..cut].iter().map(|t| t.cost).sum();
        let first = Episode {
            points: 0,
            end: None,
            cost: spent,
            turns: whole.turns[..cut].to_vec(),
            ..whole.clone()
        };
        let second = Episode {
            id: 2,
            cost: whole.cost - spent,
            refused: prior,
            turns: whole.turns[cut..].to_vec(),
            ..whole.clone()
        };
        let split = Books::new(&[first, second, other.clone()], UNIT);
        assert_eq!(split.last_round(), uncut.last_round());
        assert!((split.lambda - uncut.lambda).abs() < TOLERANCE);
        assert!((split.start(true) - uncut.start(true)).abs() < TOLERANCE);
        assert!((split.start(false) - uncut.start(false)).abs() < TOLERANCE);
        for round in 0..=uncut.last_round() {
            assert!((split.value(round) - uncut.value(round)).abs() < TOLERANCE);
        }
    }
}

fn last_round() {
    let ep = |id, weight, end: Option<bool>, refused, turns: &[(&str, f64)]| Episode {
        id,
        weight,
        points: u64::from(end == Some(true)),
        end,
        cost: turns.iter().map(|turn| turn.1).sum(),
        debt: 0.0,
        refused,
        turns: turns
            .iter()
            .map(|&(writer, cost)| Turn {
                writer: writer.into(),
                cost,
                ..Turn::default()
            })
            .collect(),
    };
    let runs = [
        ep(1, 1.0, Some(true), 0, &[("oak", 1.0)]),
        ep(2, 0.8, Some(true), 3, &[("oak", 1.0), ("ash", 2.0)]),
        ep(3, 0.8, Some(false), 4, &[("ash", 1.5), ("oak", 2.0)]),
        ep(4, 0.5, None, 19, &[("elm", 1.0)]),
    ];
    let books = Books::new(&runs, UNIT);
    assert_eq!(books.last_round(), 3);
    let (mut sum, mut mass) = (0.0, 0.0);
    for run in &runs[1..] {
        for at in 0..run.turns.len() {
            sum += run.weight * books.left(run, at);
            mass += run.weight;
        }
    }
    assert!((books.value(3) - sum / mass).abs() < TOLERANCE);
    let mut changed = runs.clone();
    (changed[1].end, changed[1].points) = (Some(false), 0);
    (changed[2].end, changed[2].points) = (Some(true), 1);
    let swapped = Books::new(&changed, UNIT);
    assert!((books.value(3) - swapped.value(3)).abs() < TOLERANCE);
    assert!((books.left(&runs[1], 0) - swapped.left(&changed[1], 0)).abs() < TOLERANCE);
    assert!((books.left(&runs[2], 0) - swapped.left(&changed[2], 0)).abs() < TOLERANCE);
    assert_ne!(books.left(&runs[1], 1), swapped.left(&changed[1], 1));
    let empty = ep(5, 1.0, None, 19, &[]);
    assert_eq!(Books::new(&[runs[0].clone(), empty], UNIT).last_round(), 0);
    assert!(Books::new(&runs[3..], UNIT).value(3).is_finite());
}

fn last_round_bounds() {
    let make = |writer: &str, cost| Turn {
        writer: writer.into(),
        cost,
        ..Turn::default()
    };
    let harm = symbiote_core::Severity::High;
    let zero_cost = [
        Episode {
            id: 1,
            weight: 0.1,
            points: harm.quarters(),
            end: Some(true),
            cost: 0.0,
            debt: 0.0,
            refused: 3,
            turns: vec![make("oak", 0.0)],
        },
        Episode {
            id: 2,
            weight: 0.2,
            points: 0,
            end: None,
            cost: 0.0,
            debt: 0.0,
            refused: 3,
            turns: vec![make("ash", 0.0)],
        },
    ];
    let books = Books::new(&zero_cost, harm);
    assert_eq!(books.value(3), harm.quarters() as f64);
    assert!(books.left(&zero_cost[1], 0).is_finite());
    for tiny in [1e-12, f64::MIN_POSITIVE * 0.5] {
        let pair = |cost| {
            vec![
                Episode {
                    id: 1,
                    weight: tiny,
                    points: 0,
                    end: Some(false),
                    cost,
                    debt: 0.0,
                    refused: 3,
                    turns: vec![make("oak", cost)],
                },
                Episode {
                    id: 2,
                    weight: 1.0,
                    points: 0,
                    end: None,
                    cost,
                    debt: 0.0,
                    refused: 3,
                    turns: vec![make("ash", cost)],
                },
            ]
        };
        let paid = Economy::new(pair(1.0), &BTreeMap::new(), None, UNIT);
        assert!(paid.books.value(3).is_finite());
        assert!(paid.books.value(3) >= -64.0 * paid.books.lambda - TOLERANCE);
        assert!(paid.gain("oak", 3, None, None).is_finite());
        let free = Books::new(&pair(0.0), UNIT);
        assert_eq!(free.value(3), 0.0);
    }
}

fn finisher_round() {
    let mut runs = Vec::new();
    let mut push = |refused, writer: &str, landed| {
        runs.push(Episode {
            id: runs.len() as u64 + 1,
            weight: 1.0,
            points: u64::from(landed),
            end: Some(landed),
            cost: 1.0,
            debt: 0.0,
            refused,
            turns: vec![Turn {
                writer: writer.into(),
                cost: 1.0,
                ..Turn::default()
            }],
        });
    };
    for _ in 0..8 {
        push(0, "oak", true);
        for writer in ["oak", "ash", "elm"] {
            push(1, writer, writer == "ash");
            push(3, writer, writer == "elm");
        }
    }
    let economy = Economy::new(runs, &BTreeMap::new(), None, UNIT);
    assert_eq!(economy.books.last_round(), 3);
    let pool = ["oak", "ash", "elm"];
    assert_eq!(economy.finisher(&pool, "oak", &[], 1), "ash");
    assert_eq!(economy.finisher(&pool, "oak", &[], 3), "elm");
    let empty = Economy::new(vec![], &BTreeMap::new(), None, UNIT);
    assert_eq!(empty.finisher(&pool, "oak", &[], 1), "oak");
}

fn debt_properties(random: &mut Stream) {
    let mut base = Vec::new();
    for id in 1..=24u64 {
        let writer = WRITERS[id as usize % 2];
        let landed = id % 3 == 0;
        let cost = 1.0 + (random.next() % 5) as f64;
        base.push(Episode {
            id,
            weight: 0.25 + (random.next() % 4) as f64 * 0.25,
            points: u64::from(landed),
            end: Some(landed),
            cost,
            debt: 0.0,
            refused: 0,
            turns: vec![Turn {
                writer: writer.into(),
                cost,
                ..Turn::default()
            }],
        });
    }
    let books_zero = Books::new(&base, UNIT);
    let econ_zero = Economy::new(base.clone(), &BTreeMap::new(), None, UNIT);
    let mut with_debt = base.clone();
    let target = with_debt
        .iter_mut()
        .find(|run| run.end == Some(false) && run.turns[0].writer == "oak")
        .expect("failed oak run");
    let delta = 2.5;
    target.debt = delta;
    let id = target.id;
    let books_debt = Books::new(&with_debt, UNIT);
    assert_eq!(books_debt.lambda, books_zero.lambda);
    let before = books_zero.left(&base[(id - 1) as usize], 0);
    let after = books_debt.left(&with_debt[(id - 1) as usize], 0);
    assert!(((before - after) - books_zero.lambda * delta).abs() < TOLERANCE);
    let econ_debt = Economy::new(with_debt.clone(), &BTreeMap::new(), None, UNIT);
    assert!(econ_debt.gain("oak", 0, None, None) < econ_zero.gain("oak", 0, None, None));
    assert!(econ_debt.gain("oak", 0, None, None).is_finite());
    for run in &mut with_debt {
        if run.end == Some(false) {
            run.debt += 1.0 + (random.next() % 4) as f64;
        }
    }
    let books_all = Books::new(&with_debt, UNIT);
    assert_eq!(books_all.lambda, books_zero.lambda);
    for (a, b) in base.iter().zip(&with_debt) {
        let diff = books_zero.left(a, 0) - books_all.left(b, 0);
        assert!((diff - books_zero.lambda * b.debt).abs() < TOLERANCE);
    }
}

fn debt_turns() {
    let harm = symbiote_core::Severity::High;
    let ep = |id, end: Option<bool>, debt, refused, turns: &[(&str, f64, bool)]| Episode {
        id,
        weight: 1.0,
        points: u64::from(end == Some(true)) * harm.quarters(),
        end,
        cost: turns.iter().map(|t| t.1).sum(),
        debt,
        refused,
        turns: turns
            .iter()
            .map(|&(writer, cost, stands_in)| Turn {
                writer: writer.into(),
                cost,
                stands_in,
                ..Turn::default()
            })
            .collect(),
    };
    let landed = ep(1, Some(true), 0.0, 0, &[("oak", 2.0, false)]);
    let multi = ep(
        2,
        Some(false),
        4.0,
        0,
        &[("oak", 1.0, false), ("ash", 1.5, false)],
    );
    let stand_in = ep(
        3,
        Some(false),
        3.0,
        0,
        &[("oak", 1.0, false), ("ash", 0.5, true)],
    );
    let late_lost = ep(4, Some(false), 5.0, 3, &[("elm", 1.0, false)]);
    let late_open = ep(5, None, 0.0, 3, &[("oak", 1.0, false)]);
    let runs = [
        landed,
        multi.clone(),
        stand_in.clone(),
        late_lost.clone(),
        late_open,
    ];
    let books = Books::new(&runs, harm);
    assert!((books.left(&multi, 0) - (books.value(1) - books.lambda * 1.0)).abs() < TOLERANCE);
    assert!((books.left(&multi, 1) - (-books.lambda * 5.5)).abs() < TOLERANCE);
    assert!((books.left(&stand_in, 0) - (-books.lambda * 4.5)).abs() < TOLERANCE);
    assert!((books.left(&late_lost, 0) - (-books.lambda * 6.0)).abs() < TOLERANCE);
    assert!(books.value(3).is_finite() && books.value(3) <= harm.quarters() as f64);
    let mut no_debt = runs.clone();
    no_debt[3].debt = 0.0;
    let plain = Books::new(&no_debt, harm);
    assert_eq!(books.lambda, plain.lambda);
    let diff = plain.left(&no_debt[3], 0) - books.left(&late_lost, 0);
    assert!((diff - books.lambda * 5.0).abs() < TOLERANCE);
}

fn scarce_votes(random: &mut Stream) {
    let pool = ["oak", "ash", "elm", "fir"];
    let harms = [
        Severity::Low,
        Severity::Medium,
        Severity::High,
        Severity::Critical,
    ];
    let mut dropped = 0_usize;
    for _ in 0..200 {
        let mut standings = Standings::default();
        let answers = 2 + (random.next() % 20) as usize;
        let mut prices = [0_u64; 4];
        for (at, &model) in pool.iter().enumerate() {
            let nano_usd = (1 + random.next() % 500) * 1_000_000;
            prices[at] = nano_usd;
            let catch_pct = random.next() % 101;
            let pass_pct = random.next() % 101;
            for turn in 0..answers {
                let is_good = turn % 2 == 0;
                let pct = if is_good { pass_pct } else { catch_pct };
                let right = (random.next() % 100) < pct;
                standings.tried(Action::Review, model, Shown(is_good), right, 1.0);
                standings.spent(Action::Review, model, nano_usd, 1.0);
            }
        }
        let rate = 0.5 + (random.next() % 200) as f64 * 0.1;
        let harm = harms[random.next() as usize % harms.len()];
        standings.priced(rate, harm);
        let mut prev = u64::MAX;
        let mut first = 0;
        for need in [-2.0, -1.0, 0.0, 1.0, 2.0] {
            standings.pressed(need);
            let picked = standings
                .pick(Action::Review, Seat::Known, &pool, &[])
                .expect("a reviewer");
            let idx = pool.iter().position(|&m| m == picked).expect("known");
            let usd = prices[idx];
            if prev == u64::MAX {
                first = usd;
            }
            assert!(usd <= prev, "dearer pick at need {need}: {usd} > {prev}");
            prev = usd;
        }
        dropped += usize::from(prev < first);
    }
    assert!(dropped > 0, "scarcity never shifted a reviewer");
}

fn provisional() {
    let ep = |id, end: Option<bool>, cost, turns: Vec<Turn>| Episode {
        id,
        weight: 1.0,
        points: u64::from(end == Some(true)),
        end,
        cost,
        debt: 0.0,
        refused: 0,
        turns,
    };
    let make = |writer: &str, cost, waiting, was_approved| Turn {
        writer: writer.into(),
        cost,
        waiting,
        was_approved,
        ..Turn::default()
    };
    let base = vec![
        ep(1, Some(true), 2.0, vec![make("oak", 2.0, false, true)]),
        ep(2, Some(false), 2.0, vec![make("oak", 2.0, false, true)]),
        ep(3, Some(false), 2.0, vec![make("ash", 2.0, false, false)]),
    ];
    let books = Books::new(&base, UNIT);
    assert!((books.kept() - 0.5).abs() < TOLERANCE, "survivorship bias");
    let refused = ep(4, None, 0.0, vec![make("elm", 1.0, false, false)]);
    let mut with_refusal = base.clone();
    with_refusal.push(refused.clone());
    let books_ref = Books::new(&with_refusal, UNIT);
    assert_eq!(books_ref.lambda, books.lambda);
    let econ_ref = Economy::new(with_refusal, &BTreeMap::new(), None, UNIT);
    assert!(econ_ref.gain("elm", 0, None, None) < 0.0);
    let wait = ep(5, None, 0.0, vec![make("ash", 1.0, true, true)]);
    let mut with_wait = base.clone();
    with_wait.push(wait.clone());
    let books_wait = Books::new(&with_wait, UNIT);
    assert_eq!(books_wait.lambda, books.lambda);
    let wait_left = books_wait.left(&wait, 0);
    let expected_wait = books_wait.kept() - books_wait.lambda * 1.0;
    assert!((wait_left - expected_wait).abs() < TOLERANCE);
    assert!(wait_left > -books_wait.lambda && wait_left < 1.0 - books_wait.lambda);
    provisional_waiting_chain();
    provisional_round_three();
}

fn waiting_base() -> Vec<Episode> {
    let one = |(id, weight, won, writer, cost): (u64, f64, bool, &str, f64)| Episode {
        id,
        weight,
        points: u64::from(won),
        end: Some(won),
        cost,
        debt: 0.0,
        refused: 0,
        turns: vec![Turn {
            writer: writer.into(),
            cost,
            was_approved: true,
            ..Turn::default()
        }],
    };
    let rows = [
        (1, 1.0, true, "oak", 2.0),
        (2, 1.0, false, "oak", 2.0),
        (3, 1.0, true, "elm", 1.0),
        (4, 1.0, true, "birch", 1.0),
        (5, 0.5, true, "pine", 1.0),
    ];
    let base: Vec<_> = rows.into_iter().map(one).collect();
    assert_eq!(base.len(), 5);
    base
}

fn provisional_waiting_chain() {
    let base = waiting_base();
    let mut chain = Episode {
        id: 6,
        weight: 1.0,
        points: 0,
        end: None,
        cost: 0.0,
        debt: 0.0,
        refused: 0,
        turns: vec![
            Turn {
                writer: "elm".into(),
                cost: 0.5,
                ..Turn::default()
            },
            Turn {
                writer: "birch".into(),
                cost: 0.5,
                stands_in: true,
                waiting: true,
                was_approved: true,
                ..Turn::default()
            },
        ],
    };
    let mut with_chain = base.clone();
    with_chain.push(chain.clone());
    let econ_chain = Economy::new(with_chain, &BTreeMap::new(), None, UNIT);
    assert_eq!(econ_chain.rescue(&["pine", "elm"], &[]), ["elm", "pine"]);
    assert_eq!(
        econ_chain.rescue(&["pine", "birch"], &[]),
        ["birch", "pine"]
    );
    let (kept, lam) = (econ_chain.books.kept(), econ_chain.books.lambda);
    assert!((econ_chain.books.left(&chain, 0) - (kept - lam * 1.0)).abs() < TOLERANCE);
    assert!((econ_chain.books.left(&chain, 1) - (kept - lam * 0.5)).abs() < TOLERANCE);
    let mut lost = chain.clone();
    lost.turns[1].waiting = false;
    let mut with_lost = base.clone();
    with_lost.push(lost);
    let econ_lost = Economy::new(with_lost, &BTreeMap::new(), None, UNIT);
    assert_eq!(econ_lost.rescue(&["pine", "elm"], &[]), ["pine", "elm"]);
    assert_eq!(econ_lost.rescue(&["pine", "birch"], &[]), ["pine", "birch"]);
    assert!(econ_chain.gain("elm", 0, None, None) > econ_lost.gain("elm", 0, None, None));
    assert!(econ_chain.gain("birch", 0, None, None) > econ_lost.gain("birch", 0, None, None));
    (chain.end, chain.points, chain.cost, chain.turns[1].waiting) = (Some(true), 1, 1.0, false);
    let settled = Books::new(&[base[0].clone(), chain.clone()], UNIT);
    assert!((settled.left(&chain, 0) - (1.0 - settled.lambda * 1.0)).abs() < TOLERANCE);
}

fn provisional_round_three() {
    let make = |writer: &str, cost, waiting, was_approved| Turn {
        writer: writer.into(),
        cost,
        waiting,
        was_approved,
        ..Turn::default()
    };
    let runs = [
        Episode {
            id: 1,
            weight: 1.0,
            points: 1,
            end: Some(true),
            cost: 2.0,
            debt: 0.0,
            refused: 3,
            turns: vec![make("oak", 1.0, false, true)],
        },
        Episode {
            id: 2,
            weight: 1.0,
            points: 0,
            end: None,
            cost: 0.0,
            debt: 0.0,
            refused: 3,
            turns: vec![make("ash", 1.0, true, true)],
        },
    ];
    let books = Books::new(&runs, UNIT);
    let expected = (1.0 + books.kept() - books.lambda * 2.0) / 2.0;
    assert!((books.value(3) - expected).abs() < TOLERANCE);
    assert!(books.value(3) < 1.0 - books.lambda);
}

fn rescue_class_swap() {
    let turn = |writer: &str, cost, worse, stands_in, draft| Turn {
        writer: writer.into(),
        cost,
        worse,
        stands_in,
        draft,
        ..Turn::default()
    };
    let runs = [
        Episode {
            id: 1,
            weight: 1.0,
            points: 0,
            end: Some(false),
            cost: 2.0,
            debt: 0.0,
            refused: 0,
            turns: vec![
                turn("oak", 1.0, Some(true), false, None),
                turn("ash", 1.0, None, false, None),
            ],
        },
        Episode {
            id: 2,
            weight: 1.0,
            points: 1,
            end: Some(true),
            cost: 3.0,
            debt: 0.0,
            refused: 0,
            turns: vec![
                turn("ash", 2.0, Some(false), false, None),
                turn("oak", 1.0, None, false, None),
            ],
        },
    ];
    let books = Books::new(&runs, UNIT);
    let mut swapped = runs.clone();
    for run in &mut swapped {
        run.end = run.end.map(|won| !won);
        run.points = 1 - run.points;
    }
    let after = Books::new(&swapped, UNIT);
    for (before, changed) in runs.iter().zip(&swapped) {
        assert!((books.left(before, 0) - after.left(changed, 0)).abs() < TOLERANCE);
        assert_ne!(books.left(before, 1), after.left(changed, 1));
    }
    rescue_shared();
    rescue_same_ms_unrelated();
    rescue_stand_in();
}

fn rescue_shared() {
    let turn = |writer: &str, cost, worse, draft| Turn {
        writer: writer.into(),
        cost,
        worse,
        draft,
        ..Turn::default()
    };
    let ep = |id, won: bool, turns| Episode {
        id,
        weight: 1.0,
        points: u64::from(won),
        end: Some(won),
        cost: 2.0,
        debt: 0.0,
        refused: 0,
        turns,
    };
    let shared = [
        ep(
            1,
            false,
            vec![
                turn("oak", 1.0, Some(true), Some((1, 999))),
                turn("ash", 1.0, None, Some((1, 1001))),
            ],
        ),
        ep(
            2,
            false,
            vec![
                turn("oak", 1.0, Some(true), Some((1, 999))),
                turn("ash", 1.0, None, Some((2, 1001))),
            ],
        ),
        ep(
            3,
            true,
            vec![
                turn("elm", 1.0, Some(true), Some((3, 555))),
                turn("ash", 1.0, None, Some((3, 556))),
            ],
        ),
    ];
    let mut flipped = shared.clone();
    for run in &mut flipped[..2] {
        run.end = Some(true);
        run.points = 1;
    }
    let books = Books::new(&shared, UNIT);
    let flipped_books = Books::new(&flipped, UNIT);
    let diff = (books.left(&shared[0], 0) + books.lambda)
        - (flipped_books.left(&flipped[0], 0) + flipped_books.lambda);
    let expected = (books.value(1) + books.left(&shared[2], 1)) / 2.0
        - (flipped_books.value(1) + flipped_books.left(&flipped[2], 1)) / 2.0;
    assert!((diff - expected).abs() < TOLERANCE);
    assert!(books.left(&shared[0], 0) > books.value(1) - books.lambda);
}

fn rescue_same_ms_unrelated() {
    let turn = |writer: &str, cost, worse, draft| Turn {
        writer: writer.into(),
        cost,
        worse,
        draft,
        ..Turn::default()
    };
    let ep = |id, won: bool, turns| Episode {
        id,
        weight: 1.0,
        points: u64::from(won),
        end: Some(won),
        cost: 2.0,
        debt: 0.0,
        refused: 0,
        turns,
    };
    let runs = [
        ep(
            1,
            false,
            vec![
                turn("oak", 1.0, Some(true), Some((1, 999))),
                turn("ash", 1.0, None, Some((1, 1001))),
            ],
        ),
        ep(
            2,
            false,
            vec![
                turn("elm", 1.0, Some(true), Some((2, 999))),
                turn("ash", 1.0, None, Some((2, 1001))),
            ],
        ),
        ep(
            3,
            true,
            vec![
                turn("pine", 1.0, Some(true), Some((3, 555))),
                turn("ash", 1.0, None, Some((3, 556))),
            ],
        ),
    ];
    let books = Books::new(&runs, UNIT);
    let c1 = books.left(&runs[0], 0) + books.lambda;
    let want = (books.value(1) + books.left(&runs[1], 1) + books.left(&runs[2], 1)) / 3.0;
    assert!((c1 - want).abs() < TOLERANCE);
    let mut flipped = runs.clone();
    flipped[1].end = Some(true);
    flipped[1].points = 1;
    let after = Books::new(&flipped, UNIT);
    let c1_after = after.left(&flipped[0], 0) + after.lambda;
    let want_after =
        (after.value(1) + after.left(&flipped[1], 1) + after.left(&flipped[2], 1)) / 3.0;
    assert!((c1_after - want_after).abs() < TOLERANCE);
    assert!(c1_after > c1 + 0.1);
}

fn rescue_stand_in() {
    let turn = |writer: &str, cost, worse, stands_in, draft| Turn {
        writer: writer.into(),
        cost,
        worse,
        stands_in,
        draft,
        ..Turn::default()
    };
    let ep = |id, end: Option<bool>, refused, turns| Episode {
        id,
        weight: 1.0,
        points: u64::from(end == Some(true)),
        end,
        cost: if end.is_some() { 2.0 } else { 0.0 },
        debt: 0.0,
        refused,
        turns,
    };
    let with_stand_in = [
        ep(
            10,
            Some(true),
            0,
            vec![
                turn("oak", 0.5, None, false, Some((10, 10))),
                turn("elm", 0.5, Some(true), true, Some((10, 10))),
                turn("ash", 1.0, None, false, Some((10, 20))),
            ],
        ),
        ep(
            11,
            None,
            0,
            vec![turn("oak", 1.0, Some(true), false, Some((11, 30)))],
        ),
        ep(
            12,
            None,
            3,
            vec![turn("oak", 1.0, Some(true), false, Some((12, 40)))],
        ),
        ep(
            13,
            Some(true),
            3,
            vec![turn("ash", 1.0, Some(false), false, Some((13, 50)))],
        ),
    ];
    let books = Books::new(&with_stand_in, UNIT);
    let c0 = books.left(&with_stand_in[1], 0) + books.lambda;
    let want = (books.value(1) + books.left(&with_stand_in[0], 2)) / 2.0;
    assert!((c0 - want).abs() < TOLERANCE);
    let r3 = books.left(&with_stand_in[2], 0) + books.lambda;
    assert!((r3 - books.value(3)).abs() < TOLERANCE);
}

fn routed() {
    use symbiote_core::economy::{Spot, load};
    assert_eq!(load(0), None);
    assert_eq!(load(1), Some(0));
    assert_eq!(load(2), Some(1));
    assert_eq!(load(3), Some(1));
    assert_eq!(load(4), Some(2));
    assert_eq!(load(7), Some(2));
    assert_eq!(load(8), Some(3));
    let mut runs = Vec::new();
    let mut push = |writer: &str, band: u8, won: bool| {
        runs.push(Episode {
            id: runs.len() as u64 + 1,
            weight: 1.0,
            points: u64::from(won),
            end: Some(won),
            cost: 1.0,
            debt: 0.0,
            refused: 0,
            turns: vec![Turn {
                writer: writer.into(),
                cost: 1.0,
                load: Some(band),
                was_approved: won,
                ..Turn::default()
            }],
        });
    };
    for _ in 0..12 {
        push("oak", 0, true);
        push("oak", 3, false);
        push("ash", 0, false);
        push("ash", 3, true);
    }
    let economy = Economy::new(runs, &BTreeMap::new(), None, UNIT);
    let solo = Spot {
        round: 0,
        load: Some(0),
    };
    let wide = Spot {
        round: 0,
        load: Some(3),
    };
    let unseen = Spot {
        round: 0,
        load: Some(2),
    };
    assert_eq!(economy.line(&["oak", "ash"], &[], solo)[0], "oak");
    assert_eq!(economy.line(&["oak", "ash"], &[], wide)[0], "ash");
    assert!((economy.books.usual(0, None) - economy.books.value(0)).abs() < TOLERANCE);
    assert!((economy.books.usual(0, Some(2)) - economy.books.value(0)).abs() < TOLERANCE);
    assert!(
        (economy.gain_at("oak", 0, unseen.load) - economy.gain("oak", 0, None, None)).abs()
            < TOLERANCE
    );
    asymmetric_occupancy();
}

fn asymmetric_occupancy() {
    let mut runs = Vec::new();
    let mut push = |writer: &str, band: u8, won: bool| {
        runs.push(Episode {
            id: runs.len() as u64 + 1,
            weight: 1.0,
            points: u64::from(won),
            end: Some(won),
            cost: 1.0,
            debt: 0.0,
            refused: 0,
            turns: vec![Turn {
                writer: writer.into(),
                cost: 1.0,
                load: Some(band),
                was_approved: won,
                ..Turn::default()
            }],
        });
    };
    for _ in 0..8 {
        push("oak", 0, true);
        push("ash", 3, false);
    }
    for _ in 0..2 {
        push("oak", 3, false);
        push("ash", 0, true);
    }
    let economy = Economy::new(runs, &BTreeMap::new(), None, UNIT);
    assert!(economy.books.usual(0, Some(0)) > economy.books.usual(0, Some(3)));
    let diff = (economy.gain("oak", 0, None, None) - economy.gain("ash", 0, None, None)).abs();
    assert!(diff < 0.25, "hard work unfairly blamed on writer: {diff}");
}

fn rework() {
    use symbiote_core::economy::routing_draw;
    let turn = |writer: &str, cost, worse| Turn {
        writer: writer.into(),
        cost,
        worse,
        ..Turn::default()
    };
    let mut runs = Vec::new();
    for id in 1..=16_u64 {
        let is_reg = id <= 8;
        let won = !is_reg;
        runs.push(Episode {
            id,
            weight: 1.0,
            points: u64::from(won),
            end: Some(won),
            cost: 2.0,
            debt: 0.0,
            refused: 0,
            turns: vec![turn("oak", 1.0, Some(is_reg)), turn("ash", 1.0, None)],
        });
    }
    let reg = Episode {
        id: 100,
        weight: 1.0,
        points: 0,
        end: None,
        cost: 0.0,
        debt: 0.0,
        refused: 0,
        turns: vec![turn("elm", 1.0, Some(true))],
    };
    let other = Episode {
        id: 101,
        turns: vec![turn("elm", 1.0, Some(false))],
        ..reg.clone()
    };
    runs.push(reg.clone());
    runs.push(other.clone());
    let books = Books::new(&runs, UNIT);
    assert!(books.left(&reg, 0) < books.left(&other, 0));
    let mut held = [0_usize; 2];
    for bug in 1..=4000_u64 {
        if routing_draw(bug) {
            held[(bug % 2) as usize] += 1;
        }
    }
    assert!((900..=1100).contains(&(held[0] + held[1])), "{held:?}");
    assert!((420..=580).contains(&held[0]) && (420..=580).contains(&held[1]));
}
