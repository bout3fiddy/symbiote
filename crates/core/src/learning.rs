use crate::Outcome;
use serde::{Deserialize, Serialize};

pub const FILE_HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
pub const HUNTER_HALF_LIFE_MS: f64 = 86_400_000.0;
pub const HARNESS_EPOCH: u32 = 2;
const FREE_MISSES_MAX: usize = 2;
const UCB_STALE_EPOCH_DISCOUNT: f64 = 0.25;
const UCB_PRIOR_BUGS: f64 = 0.2;
const UCB_CELL_EXPLORE: f64 = 0.5;
const UCB_MODEL_EXPLORE: f64 = 0.5;

const _: () = {
    assert!(HUNTER_HALF_LIFE_MS > 0.0);
    assert!(HUNTER_HALF_LIFE_MS < FILE_HALF_LIFE_MS);
    assert!(UCB_STALE_EPOCH_DISCOUNT > 0.0);
    assert!(UCB_STALE_EPOCH_DISCOUNT < 1.0);
    assert!(UCB_PRIOR_BUGS > 0.0);
    assert!(UCB_PRIOR_BUGS < 1.0);
    assert!(UCB_MODEL_EXPLORE > 0.0);
    assert!(UCB_CELL_EXPLORE > 0.0);
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Lens {
    #[default]
    Break,
    Guards,
}

impl Lens {
    pub fn other(self) -> Self {
        let other = match self {
            Self::Break => Self::Guards,
            Self::Guards => Self::Break,
        };
        assert_ne!(self, other);
        other
    }
}

#[derive(Clone, Debug)]
pub struct BanditTarget {
    pub target: String,
    pub weight: f64,
    pub changed: bool,
    pub changed_break: bool,
    pub interrupted: bool,
}

#[derive(Clone, Debug)]
pub struct BanditRun {
    pub target: String,
    pub lens: Lens,
    pub model: String,
    pub confirmed: bool,
    pub is_open: bool,
    pub ended_ms: Option<u64>,
    pub in_flight: bool,
    pub epoch: u32,
    pub missed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BanditChoice {
    pub target: String,
    pub lens: Lens,
    pub model: String,
}

fn decay(run: &BanditRun, now_ms: u64, half_life_ms: f64) -> f64 {
    let time_w = if run.in_flight {
        1.0
    } else if let Some(ended) = run.ended_ms
        && now_ms > ended
    {
        0.5_f64.powf((now_ms - ended) as f64 / half_life_ms)
    } else {
        1.0
    };
    assert!((0.0..=1.0).contains(&time_w));
    if run.epoch < HARNESS_EPOCH {
        time_w * UCB_STALE_EPOCH_DISCOUNT
    } else {
        time_w
    }
}

fn hunts<'a>(
    runs: impl Iterator<Item = &'a BanditRun>,
    now_ms: u64,
    half_life_ms: f64,
) -> (f64, f64) {
    let (mut n, mut bugs) = (0.0, 0.0);
    for run in runs {
        let w = decay(run, now_ms, half_life_ms);
        n += w;
        if run.confirmed {
            bugs += w;
        }
    }
    assert!(bugs <= n);
    let bugs_per_hunt = (bugs + UCB_PRIOR_BUGS) / (n + 1.0);
    assert!(bugs_per_hunt > 0.0 && bugs_per_hunt < 1.0);
    (n, bugs_per_hunt)
}

pub fn is_free_miss(earlier: usize) -> bool {
    const { assert!(FREE_MISSES_MAX > 0) };
    let is_free = earlier < FREE_MISSES_MAX;
    assert!(is_free || earlier > 0);
    is_free
}

pub fn pick_model(
    target: &str,
    lens: Lens,
    runs: &[BanditRun],
    pool: &[&str],
    now_ms: u64,
) -> Option<String> {
    let of = |model: Option<&str>, target: Option<&str>| {
        let counted = runs.iter().filter(|r| {
            r.lens == lens
                && !r.is_open
                && r.epoch >= HARNESS_EPOCH
                && model.is_none_or(|m| r.model == m)
                && target.is_none_or(|t| r.target == t)
        });
        hunts(counted, now_ms, HUNTER_HALF_LIFE_MS)
    };
    let explore = |all: f64, own: f64| {
        assert!(own <= all);
        UCB_MODEL_EXPLORE * ((all + 2.0).ln() / (own + 1.0)).sqrt()
    };
    let (in_lens, _) = of(None, None);
    let (in_cell, _) = of(None, Some(target));
    let mut best: Option<(&str, f64)> = None;
    for &model in pool {
        let (by_model, bugs_per_hunt) = of(Some(model), None);
        let (by_cell, _) = of(Some(model), Some(target));
        let score = bugs_per_hunt + explore(in_lens, by_model) + explore(in_cell, by_cell);
        assert!(score.is_finite());
        assert!(by_cell <= by_model);
        if best.is_none_or(|(_, top)| score > top + 1e-12) {
            best = Some((model, score));
        }
    }
    assert!(best.is_some() || pool.is_empty());
    best.map(|(model, _)| model.to_owned())
}

pub fn pick_ucb(
    targets: &[BanditTarget],
    runs: &[BanditRun],
    pool: &[&str],
    now_ms: u64,
) -> Option<BanditChoice> {
    if targets.is_empty() {
        return None;
    }
    let looks = || runs.iter().filter(|r| !r.missed);
    assert!(runs.iter().all(|r| !(r.missed && r.confirmed)));
    let total_n = (hunts(looks(), now_ms, FILE_HALF_LIFE_MS).0 + 1.0).max(2.0);
    let log_total = total_n.ln();
    assert!(log_total.is_finite());
    assert!(log_total > 0.0);
    let lenses = [Lens::Break, Lens::Guards].map(|lens| {
        let hunted = looks().filter(|r| r.lens == lens);
        (lens, hunts(hunted, now_ms, FILE_HALF_LIFE_MS).1)
    });
    let has_interrupted = targets.iter().any(|t| t.interrupted);
    let has_changed = targets.iter().any(|t| t.changed || t.changed_break);
    let mut best: Option<(BanditChoice, f64)> = None;
    for item in targets {
        if has_interrupted && !item.interrupted {
            continue;
        }
        for (lens, yielded) in lenses {
            let lens_changed = match lens {
                Lens::Guards => item.changed,
                Lens::Break => item.changed_break,
            };
            if !has_interrupted && has_changed && !lens_changed {
                continue;
            }
            let cell = looks().filter(|r| r.target == item.target && r.lens == lens);
            let (cell_n, bugs_per_hunt) = hunts(cell, now_ms, FILE_HALF_LIFE_MS);
            assert!(cell_n <= total_n);
            let worth = if lens == Lens::Guards { 2.0 } else { 1.0 };
            let pw = item.weight.max(0.25) * worth * yielded / UCB_PRIOR_BUGS;
            let score =
                bugs_per_hunt + UCB_CELL_EXPLORE * ((pw * log_total) / (cell_n + 1.0)).sqrt();
            if best.as_ref().is_some_and(|(_, s)| score <= *s + 1e-12) {
                continue;
            }
            let model = pick_model(&item.target, lens, runs, pool, now_ms).unwrap_or_default();
            assert!(pool.is_empty() || pool.contains(&model.as_str()));
            assert!(!has_interrupted || item.interrupted);
            assert!(has_interrupted || !has_changed || lens_changed);
            best = Some((
                BanditChoice {
                    target: item.target.clone(),
                    lens,
                    model,
                },
                score,
            ));
        }
    }
    best.map(|(choice, _)| choice)
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Feedback {
    Useful,
    FalsePositive,
    Regressed,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Signals {
    pub prior_fixes: u32,
    pub visits: u32,
    pub visited_here: u32,
    pub landed: u32,
    pub refuted: u32,
    pub regressions: u32,
    pub useful: u32,
    pub false_positives: u32,
    pub failed_repairs: u32,
}

impl Signals {
    pub fn record(&mut self, here: bool, outcome: Outcome, feedback: Option<Feedback>) {
        if matches!(outcome, Outcome::Interrupted | Outcome::Stale) {
            return;
        }
        let visited_before = self.visited_here;
        self.visits += 1;
        self.visited_here += u32::from(here);
        match outcome {
            Outcome::Landed => self.landed += 1,
            Outcome::Refuted | Outcome::Unproven => self.refuted += 1,
            Outcome::Regression | Outcome::Rejected | Outcome::NoRepair => self.failed_repairs += 1,
            _ => {}
        }
        assert_eq!(self.visited_here > visited_before, here);
        assert!(self.visited_here <= self.visits);
        assert!(self.landed <= self.visits);
        assert!(self.failed_repairs <= self.visits - self.landed);
        match feedback {
            Some(Feedback::Useful) => self.useful += 1,
            Some(Feedback::FalsePositive) => self.false_positives += 1,
            Some(Feedback::Regressed) => self.regressions += 1,
            None => {}
        }
    }

    pub fn priority(&self, changed: bool) -> i32 {
        let weight = |n: u32| n.min(8) as i32;
        i32::from(changed) * 12
            + weight(self.prior_fixes) * 2
            + weight(self.landed) * 3
            + weight(self.useful) * 4
            + weight(self.regressions) * 16
            + weight(self.failed_repairs)
            - weight(self.refuted) * 2
            - weight(self.false_positives) * 12
    }
}
