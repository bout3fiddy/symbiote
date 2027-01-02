use super::value::{Books, Episode, Mean};
use crate::{
    Hunt, Lens, Severity,
    knobs::{Effort, LEVELS},
    model_family,
    pile::LISTED_MAX,
    standing,
};
use std::collections::{BTreeMap, BTreeSet};

pub type Arm<'a> = (&'a str, Effort);
type Key = (String, Option<usize>, Option<Effort>, Option<Effort>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    pub round: usize,
    pub load: Option<u8>,
}

impl From<usize> for Spot {
    fn from(round: usize) -> Self {
        Self { round, load: None }
    }
}

pub fn load(members: usize) -> Option<u8> {
    assert!(members <= LISTED_MAX);
    let load = members.checked_ilog2().map(|band| band as u8);
    assert!(load.is_none_or(|band| 1_usize << band <= members));
    load
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Economy {
    pub books: Books,
    writers: BTreeMap<Key, Mean>,
    loads: BTreeMap<(String, usize, u8), Mean>,
    wins: BTreeMap<String, [[f64; 2]; 3]>,
    gains: Vec<(f64, f64)>,
    seed: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    Chance,
    Value,
    Fresh,
}

pub fn refusal_draw(bug: u64) -> (bool, f64) {
    const SHARE: f64 = 0.5;
    const SALT: u64 = 0x7265_7363_7565_2121;
    assert!(bug > 0);
    let drawn = chance(SALT, bug);
    assert!((0.0..=1.0).contains(&drawn));
    let by_chance = drawn < SHARE;
    (by_chance, if by_chance { SHARE } else { 1.0 - SHARE })
}

pub fn routing_draw(bug: u64) -> bool {
    const KEPT_ONE_IN: f64 = 4.0;
    const SALT: u64 = 0x726f_7574_655f_3438;
    assert!(bug > 0);
    let drawn = chance(SALT, bug);
    assert!((0.0..=1.0).contains(&drawn));
    drawn * KEPT_ONE_IN < 1.0
}

impl Lens {
    pub fn choose(seed: u64, hunts: impl Iterator<Item = Hunt>) -> Self {
        let mut spent = [0.0; 2];
        let mut gains = [luck(seed, 0), luck(seed, 1)];
        let mut hits = 0.0;
        for hunt in hunts {
            assert!(hunt.run > 0);
            assert!((0.0..=1.0).contains(&hunt.weight));
            let at = match hunt.lens {
                Self::Break => 0,
                Self::Property => 1,
                Self::Guards => continue,
            };
            let found = f64::from(hunt.serious) * hunt.weight;
            spent[at] += hunt.nano_usd as f64 * hunt.weight;
            hits += found;
            gains[at] += found * luck(seed, hunt.run + 1);
        }
        let prior = (spent[0] + spent[1]).max(1.0) / hits.max(1.0);
        let rates = [0, 1].map(|i| gains[i] / (spent[i] + prior));
        assert!(rates.iter().all(|rate| rate.is_finite() && *rate > 0.0));
        if rates[1] > rates[0] {
            Self::Property
        } else {
            Self::Break
        }
    }
}

impl Economy {
    pub fn new(
        mut runs: Vec<Episode>,
        starts: &BTreeMap<String, [u8; 2]>,
        seed: Option<u64>,
        harm: Severity,
    ) -> Self {
        runs.sort_by_key(|run| run.id);
        runs.dedup_by_key(|run| run.id);
        assert!(runs.is_sorted_by(|a, b| a.id < b.id));
        let mut economy = Self {
            books: Books::new(&runs, harm),
            seed,
            ..Self::default()
        };
        let mut mass = 0.0;
        for run in &runs {
            assert!((0.0..=1.0).contains(&run.weight));
            let weight = run.weight * seed.map_or(1.0, |seed| luck(seed, run.id));
            for (at, round, turn) in run.rounds() {
                assert!(!turn.writer.is_empty());
                if !run.is_waiting(at) {
                    let won = run.points > 0 && at + 1 == run.turns.len();
                    let [first, retry, serious] =
                        economy.wins.entry(turn.writer.clone()).or_default();
                    let record = |tally: &mut [f64; 2]| {
                        tally[0] += f64::from(won) * run.weight;
                        tally[1] += run.weight;
                    };
                    if round == 0 {
                        record(first);
                    } else {
                        record(retry);
                        if turn.harm >= Severity::High {
                            record(serious);
                        }
                    }
                }
                let gain = economy.books.left(run, at) - economy.books.usual(round, turn.load);
                let arm = (turn.writer.as_str(), turn.effort);
                economy.credit(arm, (round, turn.word), gain, weight);
                if let Some(load) = turn.load {
                    economy
                        .loads
                        .entry((turn.writer.clone(), round, load))
                        .or_default()
                        .add(gain, weight);
                }
                mass += weight;
                economy.gains.push((mass, gain));
            }
        }
        for (model, [right, tries]) in starts {
            assert!(right <= tries);
            let own = seed.map(|seed| spelled(seed, model));
            for at in 0..*tries {
                let gain = economy.books.start(at < *right) - economy.books.value(0);
                let weight = own.map_or(1.0, |own| luck(own, u64::from(at)));
                economy.credit((model, Effort::High), (0, None), gain, weight);
            }
        }
        economy
    }

    fn credit(
        &mut self,
        (model, level): Arm<'_>,
        (round, word): (usize, Option<Effort>),
        gain: f64,
        weight: f64,
    ) {
        assert!(!model.is_empty());
        assert!(gain.is_finite());
        for key in keys(model, round, Some(level), word) {
            self.writers.entry(key).or_default().add(gain, weight);
        }
    }

    fn usual(&self, at: f64) -> f64 {
        assert!(at > 0.0 && at < 1.0);
        assert!(self.gains.is_sorted_by(|a, b| a.0 <= b.0));
        let mass = self.gains.last().map_or(0.0, |last| last.0);
        let at = self.gains.partition_point(|(end, _)| *end < mass * at);
        self.gains.get(at).map_or(0.0, |(_, gain)| *gain)
    }

    pub fn gain(
        &self,
        model: &str,
        round: usize,
        level: Option<Effort>,
        word: Option<Effort>,
    ) -> f64 {
        assert!(!model.is_empty());
        let seed = self.seed.map(|seed| spelled(seed, model));
        let mut gain = 0.0;
        for (nr, key) in (0..).step_by(3).zip(keys(model, round, level, word)) {
            let seed = seed.map(|seed| key.2.map_or(seed, |level| mix(seed, level as u64)));
            let draw = |nr| seed.map_or(0.0, |seed| self.usual(chance(seed, u64::MAX - nr)));
            gain += match (key.1, key.2) {
                (None, _) => draw(nr),
                (Some(_), None) => 0.0,
                (Some(_), Some(_)) => draw(nr) - draw(nr + 1),
            };
            let mut own = self.writers.get(&key).copied().unwrap_or_default();
            own.add(gain, seed.map_or(1.0, |seed| luck(seed, u64::MAX - 2 - nr)));
            gain = own.value;
        }
        assert!(gain.is_finite());
        gain
    }

    pub fn gain_at(&self, model: &str, round: usize, load: Option<u8>) -> f64 {
        let base = self.gain(model, round, None, None);
        let Some(load) = load else {
            return base;
        };
        assert!(usize::from(load) < usize::BITS as usize && (1_usize << load) <= LISTED_MAX);
        let seed = self
            .seed
            .map(|seed| mix(spelled(seed, model), u64::from(load)));
        let omega = seed.map_or(1.0, |seed| luck(seed, u64::MAX - 12));
        let own = self
            .loads
            .get(&(model.into(), round, load))
            .copied()
            .unwrap_or_default();
        let value = own.prior(base, omega);
        assert!(value.is_finite());
        value
    }

    pub fn arms(&self) -> impl Iterator<Item = (Arm<'_>, usize, Option<Effort>)> {
        assert!(self.writers.is_empty() || self.writers.len() >= 2);
        assert!(
            self.writers
                .keys()
                .all(|key| key.2.is_some() || key.3.is_none())
        );
        self.writers
            .keys()
            .filter_map(|(model, round, level, word)| {
                Some(((model.as_str(), (*level)?), (*round)?, *word))
            })
    }

    pub fn level(&self, model: &str, round: usize, word: Option<Effort>) -> Effort {
        assert!(!model.is_empty());
        assert!(word.is_none_or(|word| LEVELS.contains(&word)));
        let seed = self.seed.filter(|_| !self.gains.is_empty());
        let seed = seed.map(|seed| spelled(seed, model));
        let mut levels = LEVELS.map(|level| {
            let tie = seed.map_or(0, |seed| mix(seed, level as u64));
            (self.gain(model, round, Some(level), word), tie, level)
        });
        levels.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        levels[0].2
    }

    pub fn next<'a>(
        &self,
        pool: &[&'a str],
        turns: &[String],
        without: &[String],
        spot: impl Into<Spot>,
    ) -> Option<&'a str> {
        let last = turns.last().cloned().into_iter();
        let last: Vec<_> = last.chain(without.iter().cloned()).collect();
        let again = self.line(pool, &last, spot);
        let excluded = |model: &&str| {
            last.iter()
                .any(|out| model_family(out) == model_family(model))
        };
        assert!(!again.iter().any(excluded));
        assert!(again.len() <= pool.len());
        again.first().copied()
    }

    pub fn finisher<'a>(
        &self,
        pool: &[&'a str],
        last: &str,
        without: &[String],
        spot: impl Into<Spot>,
    ) -> &'a str {
        assert!(!without.iter().any(|model| model == last));
        let own = pool.iter().copied().find(|model| *model == last);
        let own = own.expect("a writer from the pool");
        let others = pool.iter().copied().filter(|model| *model != last);
        let pool: Vec<_> = std::iter::once(own).chain(others).collect();
        let next = self
            .line(&pool, without, spot)
            .first()
            .copied()
            .unwrap_or(own);
        assert!(!without.iter().any(|model| model == next));
        next
    }

    pub fn line<'a>(
        &self,
        pool: &[&'a str],
        without: &[String],
        spot: impl Into<Spot>,
    ) -> Vec<&'a str> {
        let spot = spot.into();
        self.ranked(pool, without, |model| {
            self.gain_at(model, spot.round, spot.load)
        })
    }

    pub fn rescue<'a>(&self, pool: &[&'a str], without: &[String]) -> Vec<&'a str> {
        self.ranked(pool, without, |model| {
            let [first, retry, serious] = self.wins.get(model).copied().unwrap_or_default();
            assert!(serious[1] <= retry[1]);
            assert!(serious[0] <= retry[0]);
            let [prior, _] = standing::chance(first, standing::PRIOR);
            let [usual, _] = standing::chance(retry, prior);
            let [win, variance] = standing::chance(serious, usual);
            assert!(variance >= 0.0);
            self.seed.map_or(win, |seed| {
                standing::draw(seed, model, win, variance.sqrt())
            })
        })
    }

    fn ranked<'a>(
        &self,
        pool: &[&'a str],
        without: &[String],
        score: impl Fn(&str) -> f64,
    ) -> Vec<&'a str> {
        assert!(!pool.is_empty());
        let mut seen: BTreeSet<_> = without.iter().map(|model| model_family(model)).collect();
        let seed = self.seed.filter(|_| !self.gains.is_empty());
        let rank = |model| {
            let tie = seed.map_or(0, |seed| spelled(seed, model));
            (score(model), tie, model)
        };
        let mut line: Vec<_> = pool.iter().copied().map(rank).collect();
        line.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        line.retain(|(.., model)| seen.insert(model_family(model)));
        assert!(line.len() <= seen.len());
        line.into_iter().map(|(.., model)| model).collect()
    }
}

fn keys(
    model: &str,
    round: usize,
    level: Option<Effort>,
    word: Option<Effort>,
) -> impl Iterator<Item = Key> {
    let path = [
        (None, None, None),
        (Some(round), None, None),
        (Some(round), level, None),
        (Some(round), level, word),
    ];
    let depth = 2 + usize::from(level.is_some()) + usize::from(word.is_some());
    assert!(word.is_none() || level.is_some());
    assert!(level.is_none_or(|e| LEVELS.contains(&e)));
    path.into_iter()
        .take(depth)
        .map(move |(round, level, word)| (model.into(), round, level, word))
}

fn spelled(seed: u64, model: &str) -> u64 {
    assert!(!model.is_empty());
    model.bytes().map(u64::from).fold(seed, mix)
}

fn mix(seed: u64, next: u64) -> u64 {
    let mut bits = seed.wrapping_add(next.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    bits ^ (bits >> 31)
}

fn chance(seed: u64, next: u64) -> f64 {
    let chance = ((mix(seed, next) >> 12) as f64 + 0.5) / (1_u64 << 52) as f64;
    assert!(chance > 0.0 && chance < 1.0);
    chance
}

fn luck(seed: u64, next: u64) -> f64 {
    let luck = -chance(seed, next).ln();
    assert!(luck.is_finite() && luck > 0.0);
    luck
}
