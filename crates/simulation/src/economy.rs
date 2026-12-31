use super::Stream;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::economy::{Books, Economy, Episode, Turn};
use symbiote_core::knobs::{
    Effort::{High, Low},
    LEVELS,
};
use symbiote_core::{Severity::Low as UNIT, model_family};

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
                end: Some(need(word) == Low || effort == High),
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
                book.finisher(&ARMS, &last.writer, &[])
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
