use crate::{Severity, bug::NANO_USD_MAX, knobs::Effort, pace};

pub const EPISODES_MAX: usize = 4096;
const TURNS_MAX: usize = 64;
pub const UNTRIED: f64 = Severity::Medium.quarters() as f64 * 1e9 / NANO_USD_MAX as f64;
const PLACE_USD_HOUR: f64 = pace::USD_HOUR / pace::AT_ONCE as f64;

#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub effort: Effort,
    pub word: Option<Effort>,
    pub writer: String,
    pub harm: Severity,
    pub cost: f64,
    pub stands_in: bool,
}

#[derive(Clone, Debug)]
pub struct Episode {
    pub id: u64,
    pub weight: f64,
    pub points: u64,
    pub is_landed: bool,
    pub spent: f64,
    pub turns: Vec<Turn>,
}

impl Episode {
    pub(super) fn rounds(&self) -> impl Iterator<Item = (usize, usize, &Turn)> {
        assert!(self.turns.len() <= TURNS_MAX);
        assert!(self.turns.first().is_none_or(|first| !first.stands_in));
        let mut refused = 0;
        self.turns.iter().enumerate().map(move |(at, turn)| {
            refused += usize::from(at > 0 && !turn.stands_in);
            (at, refused, turn)
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Mean {
    pub(super) value: f64,
    pub(super) weight: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Books {
    pub lambda: f64,
    pub harm: Severity,
    rounds: Vec<Mean>,
}

impl Default for Books {
    fn default() -> Self {
        Self::new(&[], Severity::default())
    }
}

pub fn score(chance: f64, harm: Severity, lambda: f64, cost: f64) -> f64 {
    assert!((0.0..=1.0).contains(&chance));
    assert!(lambda.is_finite() && lambda > 0.0);
    assert!(cost.is_finite() && cost >= 0.0);
    chance * harm.quarters() as f64 - lambda * cost
}

pub fn price(usd: f64, minutes: f64) -> f64 {
    assert!(usd >= 0.0 && minutes >= 0.0);
    let price = usd + minutes * PLACE_USD_HOUR / 60.0;
    assert!(price >= usd);
    price
}

impl Mean {
    pub(super) fn add(&mut self, value: f64, weight: f64) {
        assert!(value.is_finite());
        assert!(weight.is_finite() && weight >= 0.0);
        self.weight += weight;
        if weight > 0.0 {
            self.value += (value - self.value) * (weight / self.weight);
        }
    }
}

impl Books {
    pub fn new(runs: &[Episode], harm: Severity) -> Self {
        assert!(runs.len() <= EPISODES_MAX);
        let (mut landed, mut spent) = (0.0, 0.0);
        for run in runs {
            assert!(run.turns.len() <= TURNS_MAX);
            assert!((0.0..=1.0).contains(&run.weight));
            landed += run.weight * run.points as f64;
            spent += run.weight * run.spent;
        }
        assert!(landed >= 0.0 && spent >= 0.0);
        let mut books = Self {
            harm,
            lambda: if landed > 0.0 && spent > 0.0 {
                landed / spent
            } else {
                UNTRIED
            },
            rounds: Vec::new(),
        };
        for run in runs {
            for (at, round, _) in run.rounds() {
                let rounds = books.rounds.len().max(round + 1);
                books.rounds.resize(rounds, Mean::default());
                let left = books.left(run, at);
                books.rounds[round].add(left, run.weight);
            }
        }
        assert!(books.lambda.is_finite() && books.lambda > 0.0);
        books
    }

    pub fn value(&self, round: usize) -> f64 {
        assert!(round <= TURNS_MAX);
        let value = self.rounds.get(round).map_or(0.0, |mean| mean.value);
        assert!(value <= self.harm.quarters() as f64);
        value
    }

    pub fn left(&self, run: &Episode, at: usize) -> f64 {
        assert!(at < run.turns.len());
        let cost: f64 = run.turns[at..].iter().map(|turn| turn.cost).sum();
        assert!(cost >= 0.0);
        score(f64::from(run.is_landed), self.harm, self.lambda, cost)
    }
}
