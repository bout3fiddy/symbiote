use crate::Outcome;
use serde::{Deserialize, Serialize};

pub const UCB_HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
pub const UCB_VIRTUAL_LOSS_USD: f64 = 0.25;
const UCB_DEFAULT_USD: f64 = 0.25;
const UCB_MIN_USD: f64 = 0.05;
const UCB_PRIOR_BUGS: f64 = 0.5;
const UCB_PRIOR_USD: f64 = 0.5;
const UCB_CELL_EXPLORE: f64 = 1.5;
const UCB_MODEL_EXPLORE: f64 = 1.5;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Lens {
    #[default]
    Break,
    Guards,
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
    pub usd: f64,
    pub ended_ms: Option<u64>,
    pub in_flight: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BanditChoice {
    pub target: String,
    pub lens: Lens,
    pub model: String,
}

fn decay(run: &BanditRun, now_ms: u64) -> f64 {
    if run.in_flight {
        return 1.0;
    }
    let Some(ended) = run.ended_ms else {
        return 1.0;
    };
    if now_ms <= ended {
        return 1.0;
    }
    0.5_f64.powf((now_ms - ended) as f64 / UCB_HALF_LIFE_MS)
}

fn cell_stats<'a>(runs: impl Iterator<Item = &'a BanditRun>, now_ms: u64) -> (f64, f64) {
    let mut n = 0.0;
    let mut bugs = 0.0;
    let mut usd = 0.0;
    for run in runs {
        let w = decay(run, now_ms);
        n += w;
        if run.in_flight {
            usd += UCB_VIRTUAL_LOSS_USD;
            continue;
        }
        if run.confirmed {
            bugs += w;
        }
        let spent = if run.usd > 0.0 {
            run.usd
        } else {
            UCB_DEFAULT_USD
        };
        usd += w * spent.max(UCB_MIN_USD);
    }
    (n, (bugs + UCB_PRIOR_BUGS) / (usd + UCB_PRIOR_USD))
}

fn pick_model(
    target: &str,
    lens: Lens,
    runs: &[BanditRun],
    pool: &[&str],
    cell_n: f64,
    now_ms: u64,
) -> Option<String> {
    if pool.is_empty() {
        return None;
    }
    let cell_log = (cell_n + 2.0).max(2.0).ln();
    let mut best: Option<(&str, f64, usize)> = None;
    for &model in pool {
        let (_, by_lens_yield) = cell_stats(
            runs.iter().filter(|r| r.lens == lens && r.model == model),
            now_ms,
        );
        let (by_cell_n, _) = cell_stats(
            runs.iter()
                .filter(|r| r.target == target && r.lens == lens && r.model == model),
            now_ms,
        );
        let score = by_lens_yield + UCB_MODEL_EXPLORE * (cell_log / (by_cell_n + 1.0)).sqrt();
        let total = runs.iter().filter(|r| r.model == model).count();
        let replace = match best {
            None => true,
            Some((_, best_score, best_total)) => {
                score > best_score + 1e-12
                    || ((score - best_score).abs() <= 1e-12 && total < best_total)
            }
        };
        if replace {
            best = Some((model, score, total));
        }
    }
    best.map(|(m, _, _)| m.to_owned())
}

pub fn pick_ucb(
    targets: &[BanditTarget],
    runs: &[BanditRun],
    hunters_break: &[&str],
    hunters_guards: &[&str],
    now_ms: u64,
) -> Option<BanditChoice> {
    if targets.is_empty() {
        return None;
    }
    let total_n = (runs.iter().map(|r| decay(r, now_ms)).sum::<f64>() + 1.0).max(2.0);
    let log_total = total_n.ln();
    let lenses = [Lens::Break, Lens::Guards];
    let has_interrupted = targets.iter().any(|t| t.interrupted);
    let has_changed = targets.iter().any(|t| t.changed || t.changed_break);
    let mut best: Option<(BanditChoice, f64)> = None;
    for item in targets {
        if has_interrupted && !item.interrupted {
            continue;
        }
        for lens in lenses {
            let lens_changed = match lens {
                Lens::Guards => item.changed,
                Lens::Break => item.changed_break,
            };
            if !has_interrupted && has_changed && !lens_changed {
                continue;
            }
            let pool = match lens {
                Lens::Break => hunters_break,
                Lens::Guards => hunters_guards,
            };
            let (cell_n, cell_yield) = cell_stats(
                runs.iter()
                    .filter(|r| r.target == item.target && r.lens == lens),
                now_ms,
            );
            let lens_weight = if lens == Lens::Guards { 2.0 } else { 1.0 };
            let pw = item.weight.max(0.25) * lens_weight;
            let score = cell_yield + UCB_CELL_EXPLORE * ((pw * log_total) / (cell_n + 1.0)).sqrt();
            if best.as_ref().is_some_and(|(_, s)| score <= *s + 1e-12) {
                continue;
            }
            let model =
                pick_model(&item.target, lens, runs, pool, cell_n, now_ms).unwrap_or_default();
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
        if matches!(
            outcome,
            Outcome::Interrupted | Outcome::BaselineFailed | Outcome::Stale
        ) {
            return;
        }
        self.visits += 1;
        self.visited_here += u32::from(here);
        match outcome {
            Outcome::Landed => self.landed += 1,
            Outcome::Refuted | Outcome::Unproven => self.refuted += 1,
            Outcome::Regression | Outcome::Rejected | Outcome::NoRepair => self.failed_repairs += 1,
            _ => {}
        }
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
