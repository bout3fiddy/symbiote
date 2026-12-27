use super::value::{Books, Episode, Mean};
use crate::model_family;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, PartialEq)]
pub struct Economy {
    pub books: Books,
    writers: BTreeMap<(String, usize), Mean>,
    gains: Vec<(f64, f64)>,
    seed: Option<u64>,
}

impl Economy {
    pub fn new(
        mut runs: Vec<Episode>,
        starts: &BTreeMap<String, [u8; 2]>,
        seed: Option<u64>,
    ) -> Self {
        runs.sort_by_key(|run| run.id);
        runs.dedup_by_key(|run| run.id);
        for run in &mut runs {
            assert!((0.0..=1.0).contains(&run.weight));
            run.weight *= seed.map_or(1.0, |seed| luck(seed, run.id));
        }
        assert!(runs.is_sorted_by(|a, b| a.id < b.id));
        let mut economy = Self {
            books: Books::new(&runs),
            seed,
            ..Self::default()
        };
        let mut mass = 0.0;
        for run in &runs {
            for (round, turn) in run.turns.iter().enumerate() {
                let gain = economy.books.left(run, round) - economy.books.value(round);
                economy.credit((&turn.writer, round), gain, run.weight);
                mass += run.weight;
                economy.gains.push((mass, gain));
            }
        }
        for (model, [right, tries]) in starts {
            assert!(right <= tries);
            let own = seed.map(|seed| spelled(seed, model));
            for at in 0..*tries {
                let gain = f64::from(at < *right) - economy.books.value(0);
                let weight = own.map_or(1.0, |own| luck(own, u64::from(at)));
                economy.credit((model, 0), gain, weight);
            }
        }
        economy
    }

    fn credit(&mut self, (writer, round): (&str, usize), gain: f64, weight: f64) {
        assert!(!writer.is_empty());
        assert!(gain.is_finite());
        let writer = self.writers.entry((writer.to_owned(), round));
        writer.or_default().add(gain, weight);
    }

    fn usual(&self, at: f64) -> f64 {
        assert!(at > 0.0 && at < 1.0);
        assert!(self.gains.is_sorted_by(|a, b| a.0 <= b.0));
        let mass = self.gains.last().map_or(0.0, |last| last.0);
        let at = self.gains.partition_point(|(end, _)| *end < mass * at);
        self.gains.get(at).map_or(0.0, |(_, gain)| *gain)
    }

    pub fn gain(&self, model: &str, round: usize) -> f64 {
        assert!(!model.is_empty());
        let seed = self.seed.map(|seed| spelled(seed, model));
        let usual = seed.map_or(0.0, |seed| self.usual(chance(seed, u64::MAX)));
        let own = self.writers.get(&(model.to_owned(), round));
        let mut own = own.copied().unwrap_or_default();
        own.add(usual, seed.map_or(1.0, |seed| luck(seed, u64::MAX - 1)));
        assert!(own.value.is_finite());
        own.value
    }

    pub fn next<'a>(
        &self,
        pool: &[&'a str],
        turns: &[String],
        without: &[String],
    ) -> Option<&'a str> {
        let round = turns.len();
        let last = turns.last().cloned().into_iter();
        let last: Vec<_> = last.chain(without.iter().cloned()).collect();
        let fresh = self.line(pool, &[turns, without].concat(), round);
        let again = self.line(pool, &last, round);
        assert!(fresh.len() <= again.len());
        assert!(
            !again
                .iter()
                .any(|model| last.iter().any(|out| out == model))
        );
        fresh.first().or(again.first()).copied()
    }

    pub fn line<'a>(&self, pool: &[&'a str], without: &[String], round: usize) -> Vec<&'a str> {
        assert!(!pool.is_empty());
        let mut seen: BTreeSet<_> = without.iter().map(|model| model_family(model)).collect();
        let seed = self.seed.filter(|_| !self.gains.is_empty());
        let rank = |model| {
            let tie = seed.map_or(0, |seed| spelled(seed, model));
            (self.gain(model, round), tie, model)
        };
        let mut line: Vec<_> = pool.iter().copied().map(rank).collect();
        line.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        line.retain(|(.., model)| seen.insert(model_family(model)));
        assert!(line.len() <= seen.len());
        line.into_iter().map(|(.., model)| model).collect()
    }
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
