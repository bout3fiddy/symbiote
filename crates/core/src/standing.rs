use crate::{
    Action, Severity,
    ballot::MAJORITY,
    economy::{UNTRIED, price, score},
    model_family,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const HALF_LIFE_MS: f64 = 7.0 * 86_400_000.0;
pub(crate) const PRIOR: f64 = 0.5;
const DOUBT: f64 = 0.25;
const LUCK: f64 = 0.5;
const NEED: f64 = 4.0;

const _: () = {
    assert!(HALF_LIFE_MS > 0.0);
    assert!(PRIOR > 0.0 && PRIOR < 1.0);
    assert!(DOUBT > 0.0 && DOUBT < PRIOR);
    assert!(LUCK > 0.0 && LUCK <= 1.0);
    assert!(NEED > 1.0);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Tally {
    pub tries: [f64; 2],
    pub right: [f64; 2],
    pub open: f64,
    #[serde(skip)]
    pub silent: f64,
    #[serde(skip)]
    answers: f64,
    pub given: f64,
    pub usd: f64,
    pub minutes: f64,
    #[serde(skip)]
    pub results: u64,
    #[serde(skip)]
    first: u64,
    #[serde(skip)]
    has_stopped: bool,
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
    Alone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Reviews {
    asked: u32,
    stopped: u32,
    unknown: u32,
    usd: f64,
    minutes: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standings {
    reviews: BTreeMap<String, Reviews>,
    jobs: BTreeMap<Action, BTreeMap<String, Tally>>,
    points_per_usd: Option<f64>,
    harm: Severity,
    need: f64,
}

pub fn pressure(need: f64) -> f64 {
    assert!((-2.0..=2.0).contains(&need));
    let pressure = NEED.powf(need);
    assert!(pressure > 0.0);
    pressure
}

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

    fn grade(&mut self, truth: Truth, right: bool, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let kind = usize::from(truth == Truth::Shown(true));
        self.results += 1;
        if truth == Truth::Open {
            self.open += weight;
            return;
        }
        self.has_stopped |= kind == 0 && right && weight > 0.0;
        self.tries[kind] += weight;
        self.right[kind] += if right { weight } else { 0.0 };
        assert!(self.right[kind] <= self.tries[kind]);
        assert!(self.count() >= self.right[kind]);
    }

    fn add(self, other: &Self) -> Self {
        let sum = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
        assert!(self.usd >= 0.0 && other.usd >= 0.0);
        Self {
            tries: sum(self.tries, other.tries),
            right: sum(self.right, other.right),
            open: self.open + other.open,
            silent: self.silent + other.silent,
            answers: self.answers + other.answers,
            given: self.given + other.given,
            usd: self.usd + other.usd,
            minutes: self.minutes + other.minutes,
            results: self.results + other.results,
            first: self.first + other.first,
            has_stopped: self.has_stopped || other.has_stopped,
        }
    }

    fn cost(&self, need: f64) -> f64 {
        assert!(self.usd >= 0.0 && self.minutes >= 0.0);
        let cost = price(self.usd * pressure(need), self.minutes);
        assert!(cost.is_finite());
        cost
    }

    fn shares(&self, job: Action) -> [[f64; 2]; 2] {
        let [stopped, passed] = self.right;
        assert!(stopped <= self.tries[0]);
        assert!(passed <= self.tries[1]);
        let others = if job == Action::Review { 0.0 } else { passed };
        [
            [stopped + others, self.tries[0] + others],
            [passed, self.tries[1]],
        ]
    }
}

fn mix(seed: u64, next: u64) -> u64 {
    (seed ^ next).wrapping_mul(0x0100_0000_01b3)
}

pub(crate) fn draw(seed: u64, model: &str, mean: f64, spread: f64) -> f64 {
    const DRAWS: u64 = 12;
    assert!(mean.is_finite());
    assert!(spread.is_finite() && spread >= 0.0);
    assert!(!model.is_empty());
    let seed = model.bytes().map(u64::from).fold(seed, mix);
    let draws = (1..=DRAWS).map(|nr| {
        let mut bits = seed.wrapping_add(nr.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (bits ^ (bits >> 31)) as f64 / u64::MAX as f64
    });
    let luck = draws.sum::<f64>() - DRAWS as f64 / 2.0;
    assert!(luck.abs() <= DRAWS as f64 / 2.0);
    mean + LUCK * luck * spread
}

pub(crate) fn chance([right, tries]: [f64; 2], prior: f64) -> [f64; 2] {
    assert!(right <= tries);
    let p = (right + prior) / (tries + 1.0);
    assert!(p > 0.0 && p <= 1.0);
    [p, p * (1.0 - p) / (tries + 2.0)]
}

impl Standings {
    fn tally(&mut self, job: Action, model: &str) -> &mut Tally {
        assert!(!model.is_empty());
        let models = self.jobs.entry(job).or_default();
        models.entry(model.to_owned()).or_default()
    }

    pub fn priced(&mut self, lambda: f64, harm: Severity) {
        assert!(lambda.is_finite());
        assert!(lambda > 0.0);
        self.points_per_usd = Some(lambda);
        self.harm = harm;
    }

    pub fn graded(&mut self, harm: Severity) {
        assert!(self.points_per_usd.is_none_or(|p| p.is_finite() && p > 0.0));
        assert!(harm.quarters() > 0);
        self.harm = harm;
    }

    pub fn pressed(&mut self, need: f64) {
        assert!(pressure(need) <= NEED * NEED);
        self.need = need;
    }

    pub fn spent(&mut self, job: Action, model: &str, nano_usd: u64, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let tally = self.tally(job, model);
        tally.usd += nano_usd as f64 / 1e9 * weight;
        assert!(tally.usd.is_finite());
    }

    pub fn took(&mut self, job: Action, model: &str, minutes: f64, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        assert!(minutes >= 0.0);
        self.tally(job, model).minutes += minutes * weight;
    }

    pub fn starts(&mut self, job: Action, model: &str, [right, tries]: [u8; 2]) {
        assert!(right <= tries);
        let [right, tries] = [f64::from(right), f64::from(tries)];
        let tally = self.tally(job, model);
        let is_vote = matches!(job, Action::Judge | Action::Review);
        let shares = if is_vote {
            [[right / 2.0, tries / 2.0]; 2]
        } else {
            [[0.0, tries - right], [right, right]]
        };
        for (kind, [right, tries]) in shares.into_iter().enumerate() {
            tally.right[kind] += right;
            tally.tries[kind] += tries;
        }
        tally.given += tries;
        assert!(tally.count() >= tries);
    }

    pub fn tried(&mut self, job: Action, model: &str, truth: Truth, right: bool, weight: f64) {
        let tally = self.tally(job, model);
        tally.grade(truth, right, weight);
        tally.answers += weight;
        assert!(tally.answers.is_finite());
    }

    pub fn unanswered(
        &mut self,
        job: Action,
        model: &str,
        weight: f64,
        confidence: f64,
        is_dead: bool,
    ) {
        assert!((0.0..=1.0).contains(&weight));
        assert!((0.0..=1.0).contains(&confidence));
        let tally = self.tally(job, model);
        tally.grade(Truth::Open, false, weight * confidence);
        if is_dead {
            tally.silent += weight;
        }
        assert!(tally.silent.is_finite() && tally.silent >= 0.0);
    }

    pub fn voted(
        &mut self,
        job: Action,
        votes: &[(&str, Option<bool>)],
        truth: Truth,
        weight: f64,
    ) {
        self.weighted_votes(job, votes, truth, weight, 1.0);
    }

    pub fn weighted_votes(
        &mut self,
        job: Action,
        votes: &[(&str, Option<bool>)],
        truth: Truth,
        weight: f64,
        confidence: f64,
    ) {
        assert_ne!(job, Action::Hunt);
        assert!((0.0..=1.0).contains(&confidence));
        assert!((0.0..=1.0).contains(&weight));
        let mut heard = [0_usize; 2];
        for (model, vote) in votes {
            let tally = self.tally(job, model);
            let is_right = *vote == Some(truth == Truth::Shown(true));
            let has_decided = heard == [1, 1] && is_right;
            if !has_decided || truth == Truth::Open {
                tally.grade(truth, is_right, weight * confidence);
            }
            if let Some(vote) = vote {
                tally.answers += weight;
                if job == Action::Judge && heard == [0, 0] {
                    tally.first += 1;
                }
                heard[usize::from(*vote)] += 1;
            }
        }
        assert!(heard[0] + heard[1] <= votes.len());
    }

    fn own(&self, job: Action, model: &str) -> Tally {
        assert!(!model.is_empty());
        let own = self.jobs.get(&job).and_then(|models| models.get(model));
        let own = own.copied().unwrap_or_default();
        assert!(own.tried() >= own.count());
        own
    }

    fn all(&self, job: Action) -> Tally {
        let all = self.jobs.get(&job).into_iter().flat_map(BTreeMap::values);
        let all = all.fold(Tally::default(), Tally::add);
        assert!(all.silent.is_finite() && all.silent >= 0.0);
        assert!(all.count() <= all.tried());
        all
    }

    fn chances(&self, job: Action, model: &str, all: &Tally) -> [[f64; 2]; 2] {
        assert!(all.results >= self.own(job, model).results);
        let [stopped, passed] = all.shares(job).map(|all| chance(all, PRIOR)[0]);
        assert!(stopped < 1.0 && passed < 1.0);
        let own = self.own(job, model).shares(job);
        [chance(own[0], stopped), chance(own[1], passed)]
    }

    pub fn reviewed(&mut self, model: &str, stop: Option<bool>, nano_usd: u64, minutes: f64) {
        assert!(!model.is_empty());
        assert!(minutes.is_finite() && minutes >= 0.0);
        let own = self.reviews.entry(model.to_owned()).or_default();
        own.asked += 1;
        own.stopped += u32::from(stop == Some(true));
        own.unknown += u32::from(stop.is_none());
        own.usd += nano_usd as f64 / 1e9;
        own.minutes += minutes;
        assert!(own.stopped + own.unknown <= own.asked);
    }

    pub fn review_first(&self, pair: [&str; 2]) -> Option<usize> {
        assert_ne!(pair[0], pair[1]);
        const RISK: f64 = 0.05 / 2.0;
        let estimates = pair.map(|model| {
            let Some(own) = self.reviews.get(model) else {
                let tally = self.own(Action::Review, model);
                let paid = tally.answers;
                return (paid > 0.0).then(|| (PRIOR, tally.usd / paid, tally.minutes / paid));
            };
            let n = f64::from(own.asked);
            let stops = f64::from(own.stopped);
            let possible = stops + f64::from(own.unknown);
            let radius = (((n + 1.0) / RISK).ln() / (2.0 * n)).sqrt();
            let low = (stops / n - radius).max(0.0);
            let high = (possible / n + radius).min(1.0);
            assert!(low <= high);
            Some(((low + high) / 2.0, own.usd / n, own.minutes / n))
        });
        let (_, usd, minutes) = estimates.into_iter().flatten().next().unwrap_or_default();
        let [(stop_a, cost_a, time_a), (stop_b, cost_b, time_b)] = estimates.map(|estimate| {
            let (chance, usd, minutes) = estimate.unwrap_or((PRIOR, usd, minutes));
            (chance, price(usd * pressure(self.need), minutes), minutes)
        });
        let saved = [stop_a * cost_b, stop_b * cost_a];
        let first = usize::from(saved[1] > saved[0]);
        let wait = price(0.0, time_a.min(time_b));
        assert!(wait <= cost_a && wait <= cost_b);
        (wait <= saved[first]).then_some(first)
    }

    fn worth(&self, job: Action, model: &str) -> [f64; 3] {
        let own = self.own(job, model);
        let all = self.all(job);
        let [[stopped, doubtful], [passed, unsure]] = self.chances(job, model, &all);
        let (quality, spread) = (stopped + passed, doubtful + unsure);
        let usual_usd = all.cost(self.need) / (all.answers + 1.0);
        let usd = (own.cost(self.need) + usual_usd) / (own.answers + 1.0);
        let unit = self.harm.quarters() as f64 / 2.0;
        let lambda = self.points_per_usd.unwrap_or(UNTRIED);
        let all_reply = chance([all.answers, all.answers + all.silent], PRIOR)[0];
        let [reply, reply_var] = chance([own.answers, own.answers + own.silent], all_reply);
        let worth = score(quality / 2.0 * reply, self.harm, lambda, usd);
        let doubt = DOUBT * ((all.count() + 2.0).ln() / (own.count() + 1.0)).sqrt();
        let total_spread = reply * reply * spread + quality * quality * reply_var;
        assert!(worth.is_finite());
        assert!(doubt > 0.0 && total_spread > 0.0);
        [worth, unit * doubt, unit * total_spread.sqrt()]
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
        let is_out = |model: &&str| {
            let family = model_family(model);
            without.iter().any(|other| model_family(other) == family)
        };
        let left = pool.iter().copied().filter(|model| !is_out(model));
        let shown = |model: &str| self.own(job, model).has_stopped;
        let unproven = seat == Seat::Alone && !left.clone().any(shown);
        if unproven && job == Action::Judge {
            let trials = |model: &str| {
                let family = model_family(model);
                let all = self.jobs.get(&job).into_iter().flatten();
                let kin = all.filter(|(other, _)| model_family(other) == family);
                let tally = kin.map(|(_, own)| own).fold(Tally::default(), Tally::add);
                assert!(tally.first <= tally.results);
                (tally.cost(self.need), tally.first)
            };
            return left.min_by(|a, b| {
                let (paid, first) = trials(a);
                let (other, second) = trials(b);
                paid.total_cmp(&other).then(first.cmp(&second))
            });
        }
        let seat = if unproven { Seat::Known } else { seat };
        let left = left.filter(|model| seat != Seat::Alone || shown(model));
        let tried = |model: &str| self.own(job, model).tried();
        if seat == Seat::Trial && !pool.iter().any(|model| self.own(job, model).count() > 0.0) {
            return left.min_by(|a, b| tried(a).total_cmp(&tried(b)));
        }
        let all = self.jobs.get(&job).into_iter().flat_map(BTreeMap::values);
        let seed = all.fold(job as u64 + 1, |seed, now| {
            mix(seed ^ (seed >> 32), now.results)
        });
        let score = |model: &str| {
            let [worth, doubt, spread] = self.worth(job, model);
            assert!(worth.is_finite());
            match seat {
                Seat::Known => worth - doubt,
                Seat::Trial | Seat::Alone => draw(seed, model, worth, spread),
            }
        };
        let scored = left.map(|model| (model, score(model)));
        let best = scored.reduce(|best, next| if next.1 > best.1 { next } else { best });
        best.map(|(model, _)| model)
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

    pub fn has_panel(&self, job: Action, pool: &[&str], related: &[String]) -> bool {
        assert!(matches!(job, Action::Judge | Action::Review));
        assert!(related.iter().all(|model| !model.is_empty()));
        let [free, all] = [related, &[]].map(|out| self.line(job, pool, out).len());
        assert!(free <= all);
        assert!(all <= pool.len());
        free + usize::from(job == Action::Review && all > free) >= MAJORITY
    }

    pub fn rows(&self) -> impl Iterator<Item = (Action, &str, Tally, f64)> {
        let known: BTreeSet<&String> = self.jobs.values().flat_map(BTreeMap::keys).collect();
        self.jobs.iter().flat_map(move |(job, models)| {
            known.clone().into_iter().map(move |model| {
                let tally = models.get(model).copied().unwrap_or_default();
                (*job, model.as_str(), tally, self.worth(*job, model)[0])
            })
        })
    }
}
