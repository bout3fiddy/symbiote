use crate::{Severity, bug::NANO_USD_MAX, knobs::Effort, pace, pile::LISTED_MAX};
use std::collections::BTreeMap;

pub const EPISODES_MAX: usize = 4096;
pub const TURNS_MAX: usize = 64;
const ROUND_LAST: usize = Severity::High.rounds() as usize - 1;
pub const UNTRIED: f64 = Severity::Medium.quarters() as f64 * 1e9 / NANO_USD_MAX as f64;
const PLACE_USD_HOUR: f64 = pace::USD_HOUR / pace::AT_ONCE as f64;
const LOO_MIN_WEIGHT: f64 = 1e-12;

const _: () = assert!(ROUND_LAST > 0 && ROUND_LAST < TURNS_MAX);

#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub effort: Effort,
    pub word: Option<Effort>,
    pub writer: String,
    pub harm: Severity,
    pub cost: f64,
    pub stands_in: bool,
    pub load: Option<u8>,
    pub worse: Option<bool>,
    pub waiting: bool,
    pub was_approved: bool,
    pub draft: Option<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct Episode {
    pub id: u64,
    pub weight: f64,
    pub points: u64,
    pub end: Option<bool>,
    pub cost: f64,
    pub debt: f64,
    pub refused: usize,
    pub turns: Vec<Turn>,
}

impl Episode {
    pub(super) fn rounds(&self) -> impl Iterator<Item = (usize, usize, &Turn)> {
        assert!(self.turns.len() <= TURNS_MAX);
        assert!(self.turns.first().is_none_or(|first| !first.stands_in));
        let mut refused = self.refused;
        self.turns.iter().enumerate().map(move |(at, turn)| {
            refused += usize::from(at > 0 && !turn.stands_in);
            (at, refused.min(ROUND_LAST), turn)
        })
    }

    fn step(&self, at: usize) -> (f64, Option<bool>, usize) {
        assert!(at < self.turns.len());
        let later = &self.turns[at + 1..];
        let end = at + 1 + later.iter().take_while(|turn| turn.stands_in).count();
        let cost: f64 = self.turns[at..end].iter().map(|turn| turn.cost).sum();
        assert!(end <= self.turns.len() && cost >= 0.0);
        (cost, self.end.filter(|_| end == self.turns.len()), end)
    }

    pub(super) fn is_waiting(&self, at: usize) -> bool {
        assert!(at < self.turns.len());
        let (_, settled, end) = self.step(at);
        let waiting = settled.is_none() && end == self.turns.len() && self.turns[end - 1].waiting;
        assert!(!waiting || self.end.is_none());
        waiting
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Mean {
    pub(super) value: f64,
    pub(super) weight: f64,
}

type DraftKey = (u64, u64);
type RunShare = (Option<DraftKey>, f64, f64);

#[derive(Clone, Debug, Default, PartialEq)]
struct After {
    sum: f64,
    weight: f64,
    by_run: BTreeMap<u64, RunShare>,
    by_draft: BTreeMap<DraftKey, (f64, f64)>,
}

impl After {
    fn add(&mut self, run: u64, draft: Option<(u64, u64)>, value: f64, weight: f64) {
        assert!(value.is_finite());
        assert!(weight.is_finite() && weight >= 0.0);
        if weight == 0.0 {
            return;
        }
        let weighted = value * weight;
        self.sum += weighted;
        self.weight += weight;
        let prior = self.by_run.insert(run, (draft, weighted, weight));
        assert!(prior.is_none());
        if let Some(key) = draft {
            assert!(key.0 > 0 && key.1 > 0);
            let entry = self.by_draft.entry(key).or_default();
            entry.0 += weighted;
            entry.1 += weight;
        }
    }

    fn without(&self, run: u64, draft: Option<(u64, u64)>, prior: f64, ceiling: f64) -> f64 {
        assert!(prior.is_finite() && ceiling.is_finite());
        let (mut sum, mut weight) = (self.sum, self.weight);
        if let Some(key) = draft
            && let Some(&(sub_sum, sub_w)) = self.by_draft.get(&key)
        {
            sum -= sub_sum;
            weight -= sub_w;
        }
        if let Some(&(own_draft, own_sum, own_w)) = self.by_run.get(&run)
            && (draft.is_none() || own_draft != draft)
        {
            sum -= own_sum;
            weight -= own_w;
        }
        let value = if weight > LOO_MIN_WEIGHT {
            ((prior + sum) / (1.0 + weight)).min(ceiling)
        } else {
            prior
        };
        assert!(value.is_finite() && value <= ceiling);
        value
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Books {
    pub lambda: f64,
    pub harm: Severity,
    rounds: Vec<Mean>,
    loads: BTreeMap<(usize, u8), Mean>,
    after: BTreeMap<(usize, bool), After>,
    kept: Mean,
    first_cost: Mean,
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

    pub(super) fn prior(self, prior: f64, weight: f64) -> f64 {
        assert!(prior.is_finite());
        assert!(weight.is_finite() && weight > 0.0);
        (prior * weight + self.value * self.weight) / (weight + self.weight)
    }
}

impl Books {
    pub fn new(runs: &[Episode], harm: Severity) -> Self {
        assert!(runs.len() <= EPISODES_MAX);
        let (mut landed, mut cost, mut rounds) = (0.0, 0.0, 0);
        let mut kept = Mean::default();
        for run in runs {
            assert!(run.turns.len() <= TURNS_MAX);
            assert!((0.0..=1.0).contains(&run.weight));
            assert!(run.cost.is_finite() && run.cost >= 0.0);
            assert!(run.debt.is_finite() && run.debt >= 0.0);
            assert!(run.end.is_none() || run.turns.iter().all(|turn| !turn.waiting));
            landed += run.weight * run.points as f64;
            cost += run.weight * run.cost;
            if let Some(won) = run.end
                && run.turns.iter().any(|turn| turn.was_approved)
            {
                kept.add(f64::from(won), run.weight);
            }
            if let Some((_, last, _)) = run.rounds().last() {
                rounds = rounds.max(last + 1);
            }
        }
        assert!(landed >= 0.0 && cost >= 0.0);
        let mut books = Self {
            harm,
            lambda: if landed > 0.0 && cost > 0.0 {
                landed / cost
            } else {
                UNTRIED
            },
            rounds: vec![Mean::default(); rounds],
            loads: BTreeMap::new(),
            after: BTreeMap::new(),
            kept,
            first_cost: Mean::default(),
        };
        for round in (0..rounds).rev() {
            if round < ROUND_LAST {
                books.collect_after(runs, round);
            }
            books.fill_round(runs, round);
        }
        books.fill_loads(runs);
        assert!(books.lambda.is_finite() && books.lambda > 0.0);
        books
    }

    fn collect_after(&mut self, runs: &[Episode], round: usize) {
        assert!(round < ROUND_LAST);
        for run in runs {
            for (at, current, turn) in run.rounds() {
                if turn.stands_in || current != round {
                    continue;
                }
                let (_, settled, end) = run.step(at);
                if settled.is_some() || run.is_waiting(at) || end == run.turns.len() {
                    continue;
                }
                assert!(!run.turns[end].stands_in);
                let Some(worse) = run.turns[at..end].iter().rev().find_map(|t| t.worse) else {
                    continue;
                };
                let draft = run.turns[end - 1].draft;
                let next_left = self.left(run, end);
                self.after
                    .entry((round, worse))
                    .or_default()
                    .add(run.id, draft, next_left, run.weight);
            }
        }
    }

    fn fill_round(&mut self, runs: &[Episode], round: usize) {
        assert!(round < self.rounds.len());
        let (mut mean, mut ended) = (Mean::default(), 0.0);
        for run in runs {
            for (at, current, turn) in run.rounds() {
                if turn.stands_in || current != round {
                    continue;
                }
                if round == 0 {
                    self.first_cost.add(turn.cost, run.weight);
                }
                mean.add(self.left(run, at), run.weight);
                if run.step(at).1.is_some() || run.is_waiting(at) {
                    ended += run.weight;
                }
            }
        }
        if round == ROUND_LAST && ended > 0.0 {
            let scale = (mean.weight / ended).min(TURNS_MAX as f64);
            mean.value = (mean.value * scale).min(self.harm.quarters() as f64);
        }
        assert!(mean.value.is_finite() && mean.value <= self.harm.quarters() as f64);
        self.rounds[round] = mean;
    }

    fn fill_loads(&mut self, runs: &[Episode]) {
        assert!(self.loads.is_empty());
        for run in runs {
            for (at, round, turn) in run.rounds() {
                if turn.stands_in {
                    continue;
                }
                let Some(load) = turn.load else { continue };
                assert!(
                    usize::from(load) < usize::BITS as usize && (1_usize << load) <= LISTED_MAX
                );
                let left = self.left(run, at);
                self.loads
                    .entry((round, load))
                    .or_default()
                    .add(left, run.weight);
            }
        }
    }

    pub fn last_round(&self) -> usize {
        let last = self.rounds.len().saturating_sub(1);
        assert!(last < TURNS_MAX);
        assert!(self.rounds.is_empty() || last + 1 == self.rounds.len());
        last
    }

    pub fn value(&self, round: usize) -> f64 {
        assert!(round <= TURNS_MAX);
        let value = self.rounds.get(round).map_or(0.0, |mean| mean.value);
        assert!(value <= self.harm.quarters() as f64);
        value
    }

    pub fn usual(&self, round: usize, load: Option<u8>) -> f64 {
        let prior = self.value(round);
        let Some(load) = load else {
            return prior;
        };
        assert!(usize::from(load) < usize::BITS as usize && (1_usize << load) <= LISTED_MAX);
        let value = self
            .loads
            .get(&(round, load))
            .copied()
            .unwrap_or_default()
            .prior(prior, 1.0)
            .min(self.harm.quarters() as f64);
        assert!(value.is_finite() && value <= self.harm.quarters() as f64);
        value
    }

    pub fn kept(&self) -> f64 {
        let kept = self.kept.prior(0.5, 1.0);
        assert!(kept.is_finite());
        assert!((0.0..=1.0).contains(&kept));
        kept
    }

    pub fn start(&self, is_right: bool) -> f64 {
        let next = if is_right {
            self.harm.quarters() as f64
        } else {
            self.value(1)
        };
        assert!(self.first_cost.value >= 0.0);
        assert!(next.is_finite());
        next - self.lambda * self.first_cost.value
    }

    fn continuation(
        &self,
        round: usize,
        worse: Option<bool>,
        run: u64,
        draft: Option<(u64, u64)>,
    ) -> f64 {
        assert!(round <= ROUND_LAST);
        let prior = self.value((round + 1).min(ROUND_LAST));
        let Some(worse) = worse.filter(|_| round < ROUND_LAST) else {
            return prior;
        };
        let ceiling = self.harm.quarters() as f64;
        let value = self
            .after
            .get(&(round, worse))
            .map_or(prior, |after| after.without(run, draft, prior, ceiling));
        assert!(value.is_finite() && value <= ceiling);
        value
    }

    pub fn left(&self, run: &Episode, at: usize) -> f64 {
        let (cost, settled, end) = run.step(at);
        let (_, round, _) = run.rounds().nth(at).expect("turn in episode");
        assert!(round <= ROUND_LAST);
        let debt = settled.map_or(0.0, |_| run.debt);
        assert!(debt.is_finite() && debt >= 0.0);
        assert!(debt == 0.0 || settled == Some(false));
        let next = match settled {
            Some(landed) => f64::from(landed) * self.harm.quarters() as f64,
            None if run.is_waiting(at) => self.kept() * self.harm.quarters() as f64,
            None => {
                let worse = run.turns[at..end].iter().rev().find_map(|turn| turn.worse);
                let draft = run.turns[end - 1].draft;
                self.continuation(round, worse, run.id, draft)
            }
        };
        assert!(cost >= 0.0 && next.is_finite());
        next - self.lambda * (cost + debt)
    }
}
