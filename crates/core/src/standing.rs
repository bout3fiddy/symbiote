use crate::{Action, Outcome, bug::NANO_USD_MAX, model_family};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
const PRIOR: f64 = 0.5;
const EXPLORE: f64 = 0.25;

const _: () = {
    assert!(HALF_LIFE_MS > 0.0);
    assert!(PRIOR > 0.0 && PRIOR < 1.0);
    assert!(EXPLORE > 0.0 && EXPLORE < PRIOR);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Tally {
    pub tries: [f64; 2],
    pub right: [f64; 2],
    pub voted: f64,
    pub open: f64,
    pub usd: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Truth {
    Open,
    Voted,
    Shown(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fate {
    pub outcome: Outcome,
    pub is_false: bool,
    pub came_back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seat {
    Known,
    Trial,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standings(BTreeMap<Action, BTreeMap<String, Tally>>);

pub fn weight(age_ms: u64) -> f64 {
    let weight = 0.5_f64.powf(age_ms as f64 / HALF_LIFE_MS);
    assert!(weight.is_finite());
    assert!((0.0..=1.0).contains(&weight));
    weight
}

impl Fate {
    pub fn proves(self, job: Action, is_approved: bool) -> Truth {
        use Outcome::{Duplicate, Landed, Refuted, Rejected, Unproven};
        assert!(matches!(
            job,
            Action::Judge | Action::Repair | Action::Review
        ));
        let held = !self.is_false && (!self.came_back || job == Action::Judge);
        match self.outcome {
            _ if !is_approved => Truth::Voted,
            Landed => Truth::Shown(held),
            Refuted | Unproven | Duplicate => Truth::Voted,
            Rejected if job == Action::Repair => Truth::Voted,
            _ => Truth::Open,
        }
    }
}

impl Tally {
    fn count(&self) -> f64 {
        let count = self.tries[0] + self.tries[1];
        assert!(count.is_finite());
        assert!(count >= 0.0);
        count
    }

    fn add(self, other: &Self) -> Self {
        let sum = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
        Self {
            tries: sum(self.tries, other.tries),
            right: sum(self.right, other.right),
            voted: self.voted + other.voted,
            open: self.open + other.open,
            usd: self.usd + other.usd,
        }
    }
}

impl Standings {
    fn tally(&mut self, job: Action, model: &str) -> &mut Tally {
        assert!(!model.is_empty());
        let models = self.0.entry(job).or_default();
        models.entry(model.to_owned()).or_default()
    }

    pub fn spent(&mut self, job: Action, model: &str, nano_usd: u64, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let tally = self.tally(job, model);
        tally.usd += nano_usd as f64 / 1e9 * weight;
        assert!(tally.usd.is_finite());
    }

    pub fn tried(&mut self, job: Action, model: &str, truth: Truth, right: bool, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let is_vote = matches!(job, Action::Judge | Action::Review);
        let kind = usize::from(!is_vote || truth == Truth::Shown(true));
        let tally = self.tally(job, model);
        if truth == Truth::Open {
            tally.open += weight;
            return;
        }
        tally.tries[kind] += weight;
        tally.right[kind] += if right { weight } else { 0.0 };
        tally.voted += if truth == Truth::Voted { weight } else { 0.0 };
        assert!(tally.right[kind] <= tally.tries[kind]);
        assert!(tally.voted <= tally.count());
    }

    pub fn voted(
        &mut self,
        job: Action,
        votes: &[(&str, Option<bool>)],
        truth: Truth,
        weight: f64,
    ) {
        assert!(matches!(job, Action::Judge | Action::Review));
        let mut heard = [0_usize; 2];
        for (model, vote) in votes {
            let is_right = *vote == Some(truth == Truth::Shown(true));
            let has_decided = heard == [1, 1] && is_right;
            if !has_decided || truth == Truth::Open {
                self.tried(job, model, truth, is_right, weight);
            }
            if let Some(vote) = vote {
                heard[usize::from(*vote)] += 1;
            }
        }
        assert!(heard[0] + heard[1] <= votes.len());
    }

    fn worth(&self, job: Action, model: &str) -> (f64, f64) {
        let models = self.0.get(&job);
        let own = models.and_then(|models| models.get(model));
        let own = own.copied().unwrap_or_default();
        let all = models.into_iter().flat_map(BTreeMap::values);
        let all = all.fold(Tally::default(), Tally::add);
        let share = |kind: usize| {
            let usual = (all.right[kind] + PRIOR) / (all.tries[kind] + 1.0);
            assert!(usual > 0.0 && usual < 1.0);
            (own.right[kind] + usual) / (own.tries[kind] + 1.0)
        };
        let is_open = all.count() == 0.0;
        let tries = [all, own].map(|tally| if is_open { tally.open } else { tally.count() });
        let usual_usd = all.usd / (tries[0] + 1.0);
        let usd = (own.usd + usual_usd) / (tries[1] + 1.0);
        let doubt = EXPLORE * ((tries[0] + 2.0).ln() / (tries[1] + 1.0)).sqrt();
        let price = (usd * 1e9 / NANO_USD_MAX as f64).min(doubt);
        assert!(doubt > 0.0);
        assert!((0.0..=doubt).contains(&price));
        (share(0) + share(1) - price, doubt)
    }

    pub fn pick<'a>(
        &self,
        job: Action,
        seat: Seat,
        pool: &[&'a str],
        without: &[String],
    ) -> Option<&'a str> {
        assert!(!pool.is_empty());
        let score = |model: &str| {
            let (worth, doubt) = self.worth(job, model);
            assert!(worth.is_finite());
            match seat {
                Seat::Known => worth - doubt,
                Seat::Trial => worth + doubt,
            }
        };
        let is_out = |model: &&str| {
            let family = model_family(model);
            without.iter().any(|other| model_family(other) == family)
        };
        let left = pool.iter().copied().filter(|model| !is_out(model));
        left.reduce(|best, next| {
            if score(next) > score(best) {
                next
            } else {
                best
            }
        })
    }

    pub fn line<'a>(&self, job: Action, pool: &[&'a str], without: &[String]) -> Vec<&'a str> {
        let mut without = without.to_vec();
        let mut line = Vec::with_capacity(pool.len());
        while let Some(best) = self.pick(job, Seat::Known, pool, &without) {
            assert!(line.len() < pool.len());
            assert!(!line.contains(&best));
            without.push(best.to_owned());
            line.push(best);
        }
        line
    }

    pub fn rows(&self) -> impl Iterator<Item = (Action, &str, Tally, f64)> {
        let known: BTreeSet<&String> = self.0.values().flat_map(BTreeMap::keys).collect();
        self.0.iter().flat_map(move |(job, models)| {
            known.clone().into_iter().map(move |model| {
                let tally = models.get(model).copied().unwrap_or_default();
                (*job, model.as_str(), tally, self.worth(*job, model).0)
            })
        })
    }
}
