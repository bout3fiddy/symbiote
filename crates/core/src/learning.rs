use crate::Outcome;
use serde::{Deserialize, Serialize};

pub const UCB_HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
pub const UCB_VIRTUAL_LOSS_USD: f64 = 0.25;
pub const UCB_PROBE_WINDOW_MS: u64 = 86_400_000;
pub const UCB_PROBE_INTERVAL: usize = 24;
pub const UCB_PROBATION_RUNS: usize = 3;
pub const HARNESS_EPOCH: u32 = 2;
const UCB_STALE_EPOCH_DISCOUNT: f64 = 0.25;
const UCB_DEFAULT_USD: f64 = 0.25;
const UCB_MIN_USD: f64 = 0.05;
const UCB_PRIOR_BUGS: f64 = 0.5;
const UCB_PRIOR_USD: f64 = 0.5;
const UCB_CELL_EXPLORE: f64 = 1.5;
const UCB_MODEL_EXPLORE: f64 = 1.5;

const _: () = {
    assert!(UCB_HALF_LIFE_MS > UCB_PROBE_WINDOW_MS as f64);
    assert!(UCB_PROBATION_RUNS > 0);
    assert!(UCB_PROBATION_RUNS < UCB_PROBE_INTERVAL);
    assert!(UCB_STALE_EPOCH_DISCOUNT > 0.0);
    assert!(UCB_STALE_EPOCH_DISCOUNT < 1.0);
    assert!(UCB_MIN_USD > 0.0);
    assert!(UCB_MIN_USD <= UCB_DEFAULT_USD);
    assert!(UCB_VIRTUAL_LOSS_USD >= UCB_MIN_USD);
    assert!(UCB_PRIOR_USD > 0.0);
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
    pub epoch: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BanditChoice {
    pub target: String,
    pub lens: Lens,
    pub model: String,
}

fn decay(run: &BanditRun, now_ms: u64, active_epoch: u32) -> f64 {
    let time_w = if run.in_flight {
        1.0
    } else if let Some(ended) = run.ended_ms
        && now_ms > ended
    {
        0.5_f64.powf((now_ms - ended) as f64 / UCB_HALF_LIFE_MS)
    } else {
        1.0
    };
    assert!((0.0..=1.0).contains(&time_w));
    if run.epoch < active_epoch {
        time_w * UCB_STALE_EPOCH_DISCOUNT
    } else {
        time_w
    }
}

fn cell_stats<'a>(
    runs: impl Iterator<Item = &'a BanditRun>,
    now_ms: u64,
    active_epoch: u32,
) -> (f64, f64) {
    let mut n = 0.0;
    let mut bugs = 0.0;
    let mut usd = 0.0;
    for run in runs {
        let w = decay(run, now_ms, active_epoch);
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
    assert!(bugs <= n);
    assert!(usd >= 0.0);
    let yield_per_usd = (bugs + UCB_PRIOR_BUGS) / (usd + UCB_PRIOR_USD);
    assert!(yield_per_usd.is_finite());
    (n, yield_per_usd)
}

fn probation_candidate<'a>(
    lens: Lens,
    runs: &[BanditRun],
    pool: &[&'a str],
    now_ms: u64,
    active_epoch: u32,
) -> Option<&'a str> {
    let completed: Vec<&BanditRun> = runs
        .iter()
        .filter(|r| r.lens == lens && !r.in_flight)
        .collect();
    if completed.len() < UCB_PROBE_INTERVAL {
        return None;
    }
    let mut chosen: Option<(&'a str, u64, usize)> = None;
    for &model in pool {
        if runs
            .iter()
            .any(|r| r.lens == lens && r.model == model && r.in_flight)
        {
            continue;
        }
        let (cur_epoch_runs, stale_epoch_runs, last_ended) =
            model_history(&completed, model, active_epoch);
        let epoch_probation =
            active_epoch > 0 && stale_epoch_runs > 0 && cur_epoch_runs < UCB_PROBATION_RUNS;
        let since_other = completed
            .iter()
            .filter(|r| r.model != model && r.ended_ms.is_some_and(|e| e > last_ended))
            .count();
        let periodic_probe = now_ms.saturating_sub(last_ended) >= UCB_PROBE_WINDOW_MS
            && since_other >= UCB_PROBE_INTERVAL;
        if !epoch_probation && !periodic_probe {
            continue;
        }
        let replace = match chosen {
            None => true,
            Some((_, best_ended, best_cur)) => {
                (cur_epoch_runs, last_ended) < (best_cur, best_ended)
            }
        };
        if replace {
            chosen = Some((model, last_ended, cur_epoch_runs));
        }
    }
    if let Some((model, ended, current)) = chosen {
        assert!(pool.contains(&model));
        assert!(current <= completed.len());
        assert!(
            !runs
                .iter()
                .any(|r| r.lens == lens && r.model == model && r.in_flight)
        );
        assert!(
            current < UCB_PROBATION_RUNS || now_ms.saturating_sub(ended) >= UCB_PROBE_WINDOW_MS
        );
    }
    chosen.map(|(m, _, _)| m)
}

fn model_history(completed: &[&BanditRun], model: &str, active_epoch: u32) -> (usize, usize, u64) {
    let mut current = 0;
    let mut stale = 0;
    let mut last_ended = 0;
    for run in completed.iter().filter(|run| run.model == model) {
        assert!(!run.in_flight);
        if run.epoch >= active_epoch {
            current += 1;
        } else {
            stale += 1;
        }
        last_ended = last_ended.max(run.ended_ms.unwrap_or_default());
    }
    assert!(current + stale <= completed.len());
    (current, stale, last_ended)
}

fn pick_model(
    target: &str,
    lens: Lens,
    runs: &[BanditRun],
    pool: &[&str],
    cell_n: f64,
    now_ms: u64,
    active_epoch: u32,
) -> Option<String> {
    if pool.is_empty() {
        return None;
    }
    if let Some(probe) = probation_candidate(lens, runs, pool, now_ms, active_epoch) {
        return Some(probe.to_owned());
    }
    let mut lens_n = 0.0;
    let mut max_yield = 1.0_f64;
    let mut stats = Vec::with_capacity(pool.len());
    for &model in pool {
        let (model_n, model_yield) = cell_stats(
            runs.iter().filter(|r| r.lens == lens && r.model == model),
            now_ms,
            active_epoch,
        );
        lens_n += model_n;
        max_yield = max_yield.max(model_yield);
        stats.push((model, model_n, model_yield));
    }
    assert_eq!(stats.len(), pool.len());
    assert!(max_yield.is_finite());
    let lens_log = (lens_n + 2.0).max(2.0).ln();
    let cell_log = (cell_n + 2.0).max(2.0).ln();
    let explore_scale = max_yield.clamp(1.0, 4.0);
    let mut best: Option<(&str, f64, usize)> = None;
    for (model, by_model_n, by_lens_yield) in stats {
        let (by_cell_n, _) = cell_stats(
            runs.iter()
                .filter(|r| r.target == target && r.lens == lens && r.model == model),
            now_ms,
            active_epoch,
        );
        let lens_bonus =
            (UCB_MODEL_EXPLORE * 0.5 * explore_scale) * (lens_log / (by_model_n + 1.0)).sqrt();
        let cell_bonus = (UCB_MODEL_EXPLORE * 0.5) * (cell_log / (by_cell_n + 1.0)).sqrt();
        assert!(by_cell_n <= cell_n);
        assert!(by_cell_n <= by_model_n);
        let score = by_lens_yield + lens_bonus + cell_bonus;
        assert!(score.is_finite());
        assert!(score >= by_lens_yield);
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
    assert!(best.is_some());
    best.map(|(m, _, _)| m.to_owned())
}

pub fn pick_ucb(
    targets: &[BanditTarget],
    runs: &[BanditRun],
    hunters_break: &[&str],
    hunters_guards: &[&str],
    now_ms: u64,
) -> Option<BanditChoice> {
    let active_epoch = runs.iter().map(|r| r.epoch).max().unwrap_or(0);
    pick_ucb_epoch(
        targets,
        runs,
        hunters_break,
        hunters_guards,
        now_ms,
        active_epoch,
    )
}

pub fn pick_ucb_epoch(
    targets: &[BanditTarget],
    runs: &[BanditRun],
    hunters_break: &[&str],
    hunters_guards: &[&str],
    now_ms: u64,
    active_epoch: u32,
) -> Option<BanditChoice> {
    if targets.is_empty() {
        return None;
    }
    let total_n = (runs
        .iter()
        .map(|r| decay(r, now_ms, active_epoch))
        .sum::<f64>()
        + 1.0)
        .max(2.0);
    let log_total = total_n.ln();
    assert!(log_total.is_finite());
    assert!(log_total > 0.0);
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
                active_epoch,
            );
            assert!(cell_n <= total_n);
            let lens_weight = if lens == Lens::Guards { 2.0 } else { 1.0 };
            let pw = item.weight.max(0.25) * lens_weight;
            let score = cell_yield + UCB_CELL_EXPLORE * ((pw * log_total) / (cell_n + 1.0)).sqrt();
            if best.as_ref().is_some_and(|(_, s)| score <= *s + 1e-12) {
                continue;
            }
            let model = pick_model(&item.target, lens, runs, pool, cell_n, now_ms, active_epoch)
                .unwrap_or_default();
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
        if matches!(
            outcome,
            Outcome::Interrupted | Outcome::BaselineFailed | Outcome::Stale
        ) {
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
