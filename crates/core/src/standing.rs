use crate::{Action, bug::NANO_USD_MAX, model_family};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
const PRIOR: f64 = 0.5;
const DOUBT: f64 = 0.25;

const _: () = {
    assert!(HALF_LIFE_MS > 0.0);
    assert!(PRIOR > 0.0 && PRIOR < 1.0);
    assert!(DOUBT > 0.0 && DOUBT < PRIOR);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Tally {
    pub tries: [f64; 2],
    pub right: [f64; 2],
    pub open: f64,
    pub usd: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Truth {
    Open,
    Shown(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fate {
    pub is_real: bool,
    pub is_landed: bool,
    pub is_false: bool,
    pub is_broken: bool,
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
        assert!(self.is_real || !self.is_landed);
        let [has_held, has_failed] = match job {
            Action::Hunt | Action::Judge => [self.is_real, self.is_false],
            Action::Repair | Action::Review if !is_approved => [false; 2],
            Action::Repair | Action::Review => [self.is_landed, self.is_false || self.is_broken],
            _ => unreachable!("a job without a fate"),
        };
        if has_failed || has_held {
            Truth::Shown(!has_failed)
        } else {
            Truth::Open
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

    fn tried(&self) -> f64 {
        assert!(self.open.is_finite());
        assert!(self.open >= 0.0);
        self.count() + self.open
    }

    fn add(self, other: &Self) -> Self {
        let sum = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
        assert!(self.usd >= 0.0 && other.usd >= 0.0);
        Self {
            tries: sum(self.tries, other.tries),
            right: sum(self.right, other.right),
            open: self.open + other.open,
            usd: self.usd + other.usd,
        }
    }

    fn shares(&self) -> [[f64; 2]; 2] {
        let [stopped, passed] = self.right;
        assert!(stopped <= self.tries[0]);
        assert!(passed <= self.tries[1]);
        [
            [stopped + passed, self.tries[0] + passed],
            [passed, self.tries[1]],
        ]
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
        let kind = usize::from(truth == Truth::Shown(true));
        let tally = self.tally(job, model);
        if truth == Truth::Open {
            tally.open += weight;
            return;
        }
        tally.tries[kind] += weight;
        tally.right[kind] += if right { weight } else { 0.0 };
        assert!(tally.right[kind] <= tally.tries[kind]);
        assert!(tally.count() >= tally.right[kind]);
    }

    pub fn voted(
        &mut self,
        job: Action,
        votes: &[(&str, Option<bool>)],
        truth: Truth,
        weight: f64,
    ) {
        assert_ne!(job, Action::Hunt);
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

    fn own(&self, job: Action, model: &str) -> Tally {
        assert!(!model.is_empty());
        let own = self.0.get(&job).and_then(|models| models.get(model));
        let own = own.copied().unwrap_or_default();
        assert!(own.tried() >= own.count());
        own
    }

    fn worth(&self, job: Action, model: &str) -> (f64, f64) {
        let own = self.own(job, model);
        let all = self.0.get(&job).into_iter().flat_map(BTreeMap::values);
        let all = all.fold(Tally::default(), Tally::add);
        let share = |[right, tries]: [f64; 2], usual: f64| (right + usual) / (tries + 1.0);
        let usual = all.shares().map(|all| share(all, PRIOR));
        assert!(usual.iter().all(|usual| *usual > 0.0 && *usual < 1.0));
        let quality = own.shares().into_iter().zip(usual);
        let quality: f64 = quality.map(|(own, usual)| share(own, usual)).sum();
        let usual_usd = all.usd / (all.tried() + 1.0);
        let usd = (own.usd + usual_usd) / (own.tried() + 1.0);
        let doubt = DOUBT * ((all.count() + 2.0).ln() / (own.count() + 1.0)).sqrt();
        let price = (usd * 1e9 / NANO_USD_MAX as f64).min(doubt);
        assert!(doubt > 0.0);
        assert!((0.0..=doubt).contains(&price));
        (quality - price, doubt)
    }

    pub fn pick<'a>(
        &self,
        job: Action,
        seat: Seat,
        pool: &[&'a str],
        without: &[String],
    ) -> Option<&'a str> {
        assert!(!pool.is_empty());
        let is_once = |model: &&str| pool.iter().filter(|other| *other == model).count() == 1;
        assert!(pool.iter().all(is_once), "a model is twice in the pool");
        let score = |model: &str| {
            let (worth, doubt) = self.worth(job, model);
            assert!(worth.is_finite());
            worth - doubt
        };
        let is_out = |model: &&str| {
            let family = model_family(model);
            without.iter().any(|other| model_family(other) == family)
        };
        let left = pool.iter().copied().filter(|model| !is_out(model));
        if seat == Seat::Trial {
            let tried = |model: &str| self.own(job, model).tried();
            let tries = pool.iter().map(|model| tried(model)).sum::<f64>();
            let is_proven = pool.iter().any(|model| self.own(job, model).count() > 0.0);
            let few = [f64::INFINITY, (tries + 2.0).ln()][usize::from(is_proven)];
            let new = left.clone().min_by(|a, b| tried(a).total_cmp(&tried(b)));
            if let Some(new) = new.filter(|model| tried(model) < few) {
                return Some(new);
            }
        }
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
