use crate::request::{CALL_MS_MAX, Charge, FLYING_MAX, HOLD_NANO_USD, OPEN_MAX, Sent};
use serde::{Deserialize, Serialize};

pub const HOUR_MS: u64 = 3_600_000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
pub const USD_HOUR: f64 = 3.0;
pub const USD_DAY: f64 = USD_HOUR * 24.0;
pub const USD_DAY_MAX: f64 = 240.0;
pub const HUNT_USD: f64 = 0.25;
pub const RUN_USD: f64 = 0.5;
pub const STEP_USD: f64 = 0.1;
pub const AT_ONCE: usize = 8;
const CAP_HOURS: f64 = 4.0;
const PROBE_MS: u64 = 500;
const FALLBACK_MS: u64 = 58 * 60_000;
const OVER_PACE: f64 = 1.25;
const STARTUP_MS: u64 = 120_000;
pub const MAX_PERIOD_MS: u64 = 31 * DAY_MS;
const RETRY_SECS_MAX: u64 = DAY_MS / 1000;
const MAX_DEBIT_USD: f64 = 2_000.0;

const _: () = {
    assert!(HUNT_USD * 1e9 == HOLD_NANO_USD as f64);
    assert!(HUNT_USD <= RUN_USD);
    assert!(STEP_USD > 0.0);
    assert!(STEP_USD <= RUN_USD);
    assert!(RUN_USD <= USD_HOUR);
    assert!(CAP_HOURS >= 1.0);
    assert!(CAP_HOURS <= 24.0);
    assert!(USD_DAY <= USD_DAY_MAX);
    assert!(USD_DAY_MAX < MAX_DEBIT_USD);
    assert!(PROBE_MS > 0 && PROBE_MS < 1000);
    assert!(STARTUP_MS < FALLBACK_MS);
    assert!(FALLBACK_MS < HOUR_MS);
    assert!(OVER_PACE > 1.0);
    assert!(RETRY_SECS_MAX * 1000 <= DAY_MS);
    assert!(AT_ONCE > 0);
    assert!(AT_ONCE <= FLYING_MAX);
    assert!(OPEN_MAX as f64 * HUNT_USD <= USD_DAY);
    assert!(OPEN_MAX > FLYING_MAX);
    assert!(CALL_MS_MAX < HOUR_MS);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateHints {
    pub min_remaining: Option<u32>,
    pub reset_secs: Option<u64>,
    pub window_exhausted: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Concurrency,
    Allowance,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jar {
    pub at_ms: u64,
    pub left_usd: f64,
    pub cap_usd: f64,
    #[serde(skip, default = "full_hour")]
    pub hour_usd: f64,
}

pub fn full_hour() -> f64 {
    USD_HOUR
}

impl Jar {
    pub fn new(now: u64, cap: f64) -> Self {
        let hour_usd = USD_HOUR;
        let cap_usd = cap.clamp(hour_usd, hour_usd * CAP_HOURS);
        Self {
            at_ms: now,
            cap_usd,
            left_usd: cap_usd,
            hour_usd,
        }
    }

    fn widen(&mut self, hour_usd: f64) {
        assert!(hour_usd >= USD_HOUR);
        self.hour_usd = hour_usd;
        self.cap_usd = self.cap_usd.clamp(hour_usd, hour_usd * CAP_HOURS);
        self.left_usd = self.left_usd.min(self.cap_usd);
        assert!(self.left_usd <= self.cap_usd);
    }

    pub fn refill(&mut self, now: u64) {
        let previous = self.at_ms;
        let elapsed = now.saturating_sub(self.at_ms);
        self.left_usd = self
            .cap_usd
            .min(self.left_usd + elapsed as f64 * self.hour_usd / HOUR_MS as f64);
        self.at_ms += elapsed;
        assert!(self.at_ms >= previous);
        assert!(self.at_ms >= now);
        assert!(self.left_usd <= self.cap_usd);
    }

    pub fn spend(&mut self, usd: f64, now: u64, sent_left: f64) {
        self.refill(now);
        let cap_max = self.hour_usd * CAP_HOURS;
        if sent_left < 0.0 && self.left_usd < 0.0 {
            self.cap_usd = cap_max.min(self.cap_usd - self.left_usd.max(sent_left));
            self.left_usd = -usd;
        } else {
            self.left_usd -= usd;
        }
        assert!(self.cap_usd <= cap_max);
        assert!(self.left_usd <= self.cap_usd);
    }

    pub fn refused(&mut self, seconds: u64, now: u64) {
        self.refill(now);
        self.cap_usd = self.hour_usd.max(self.cap_usd - self.left_usd.max(0.0));
        self.left_usd = -(seconds as f64) * self.hour_usd / 3600.0;
        assert!(self.left_usd <= 0.0);
        assert!(self.cap_usd >= self.hour_usd);
    }

    pub fn refill_ms(&self, usd: f64) -> u64 {
        ((usd - self.left_usd).max(0.0) * HOUR_MS as f64 / self.hour_usd).ceil() as u64
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Month {
    pub hours: f64,
    pub left: f64,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Month {
    pub fn spare(&self, now: u64) -> f64 {
        self.left
            - self.hours * self.end_ms.saturating_sub(now) as f64
                / (self.end_ms - self.start_ms) as f64
    }

    pub fn nap_ms(&self, now: u64, refill_ms: u64) -> Option<u64> {
        let remaining = self.end_ms.saturating_sub(now);
        if self.left <= 0.0 {
            return Some(remaining);
        }
        let elapsed = now.saturating_sub(self.start_ms);
        let used = self.hours - self.left;
        if elapsed == 0 || remaining == 0 || used <= 0.0 {
            return None;
        }
        let ratio = (used / elapsed as f64) * remaining as f64 / self.left;
        if ratio < 1.0 {
            return None;
        }
        let base = if refill_ms == 0 {
            FALLBACK_MS
        } else {
            refill_ms
        };
        let nap = if ratio > OVER_PACE {
            (base as f64 * ratio).round() as u64
        } else {
            base
        };
        let sleep = remaining.min(nap);
        assert!(sleep > 0);
        assert!(sleep <= self.end_ms.saturating_sub(now));
        Some(sleep)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Daily {
    pub estimated_usd: f64,
    pub unconfirmed_calls: u32,
    pub metered_calls: u32,
    pub refusals: u32,
    pub concurrency_refusals: u32,
}

impl std::ops::Add for Daily {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        assert!(other.estimated_usd >= 0.0);
        let sum = Self {
            estimated_usd: self.estimated_usd + other.estimated_usd,
            unconfirmed_calls: self.unconfirmed_calls + other.unconfirmed_calls,
            metered_calls: self.metered_calls + other.metered_calls,
            refusals: self.refusals + other.refusals,
            concurrency_refusals: self.concurrency_refusals + other.concurrency_refusals,
        };
        assert!(sum.refusals >= sum.concurrency_refusals);
        sum
    }
}

impl Daily {
    pub fn reserved_usd(&self) -> f64 {
        f64::from(self.unconfirmed_calls) * HUNT_USD
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub flights: u32,
    #[serde(rename = "cooldown_ms")]
    probe_until_ms: u64,
    pub jar: Jar,
    pub today: Daily,
    pub resting: bool,
    pub retry_ms: u64,
    pub sandbox_resume_ms: u64,
    pub last_refusal: Option<Refusal>,
    #[serde(skip, default = "full_day")]
    pub day_usd: f64,
    #[serde(skip)]
    pub provider_paced: bool,
}

pub fn full_day() -> f64 {
    USD_DAY
}

impl Account {
    pub fn limit(&mut self, day_usd: f64, at_once: usize) {
        assert!((RUN_USD..=USD_DAY_MAX).contains(&day_usd));
        assert!((1..=FLYING_MAX).contains(&at_once));
        (self.day_usd, self.flights) = (day_usd, at_once as u32);
        self.jar.widen(USD_HOUR.max(day_usd / 24.0));
        assert!(self.jar.hour_usd >= USD_HOUR);
    }

    pub fn width(&self) -> usize {
        let parallel = self.parallelism();
        if self.provider_paced {
            return parallel;
        }
        let left = self.day_left_usd();
        let fits = |runs: &usize| *runs as f64 * RUN_USD <= left;
        let width = (1..=parallel).take_while(fits).count();
        assert!(width <= parallel);
        assert!(width as f64 * RUN_USD <= left.max(0.0));
        width
    }

    fn parallelism(&self) -> usize {
        if self.provider_paced {
            return self.flights as usize;
        }
        let can_run = |runs: &u32| self.jar.left_usd >= RUN_USD.max(f64::from(*runs) * STEP_USD);
        let width = (1..=self.flights).take_while(can_run).count();
        assert!(width <= self.flights as usize);
        assert!(width as f64 * STEP_USD <= self.jar.left_usd.max(0.0));
        width
    }

    pub fn ready(&self, now: u64) -> usize {
        let ready = if self.inference_wait_ms(now) == 0 {
            self.width()
        } else {
            0
        };
        assert!(ready <= self.flights as usize);
        assert!(ready == 0 || !self.resting);
        ready
    }

    pub fn day_left_usd(&self) -> f64 {
        self.day_usd - self.today.estimated_usd - self.today.reserved_usd()
    }

    fn can_spend(&self, usd: f64) -> bool {
        self.jar.left_usd.min(self.day_left_usd()) >= usd
    }

    pub fn send(&mut self, key: &str, model: &str, now: u64) -> Sent {
        assert!(!key.is_empty() && !model.is_empty());
        self.advance(now);
        if self.last_refusal.is_some() && self.probe_until_ms == 0 && now >= self.retry_ms {
            self.probe_until_ms = now.saturating_add(PROBE_MS);
            assert!(self.probe_until_ms >= self.retry_ms);
        }
        self.today.unconfirmed_calls += 1;
        self.advance(now);
        Sent {
            id: 0,
            key: key.to_owned(),
            model: model.to_owned(),
            refusals: self.today.refusals,
            at_ms: now,
            closes_ms: now.saturating_add(CALL_MS_MAX),
            ended_ms: None,
            is_cut: false,
            charge: None,
        }
    }

    pub fn settle_request(&mut self, sent: &Sent, charge: &Charge, now: u64) {
        let until = self.probe_until_ms;
        self.settle(charge, now);
        if matches!(charge, Charge::Answered(_)) && sent.at_ms.checked_add(PROBE_MS) == Some(until)
        {
            self.probe_until_ms = sent.at_ms;
        }
        assert!(self.probe_until_ms <= until);
        assert!(self.today.unconfirmed_calls < OPEN_MAX as u32);
    }

    pub fn settle(&mut self, charge: &Charge, now: u64) {
        self.advance(now);
        assert!(self.today.unconfirmed_calls > 0);
        self.today.unconfirmed_calls -= 1;
        self.advance(now);
        if *charge != Charge::Refused {
            self.debit(charge.booked_nano_usd() as f64 / 1e9, now);
        }
    }

    pub fn observe_limits(&mut self, hints: RateHints, now: u64) {
        self.advance(now);
        let old_retry = self.retry_ms;
        if !self.provider_paced
            && hints.min_remaining.is_some_and(|r| r <= 1)
            && let Some(t) = hints.reset_secs
            && t > 0
        {
            let wait = t.clamp(1, 60) * 1000;
            self.retry_ms = self.retry_ms.max(self.jar.at_ms.saturating_add(wait));
        }
        assert!(self.retry_ms >= old_retry);
    }

    pub fn new(now: u64) -> Self {
        let account = Self {
            flights: AT_ONCE as u32,
            probe_until_ms: 0,
            jar: Jar::new(now, USD_HOUR),
            today: Daily::default(),
            resting: false,
            retry_ms: 0,
            sandbox_resume_ms: 0,
            last_refusal: None,
            day_usd: USD_DAY,
            provider_paced: false,
        };
        assert!(account.valid());
        assert!(account.width() > 0);
        assert_eq!(account.call_wait_ms(now), 0);
        account
    }

    pub fn valid(&self) -> bool {
        (1..=FLYING_MAX as u32).contains(&self.flights)
            && (USD_HOUR..=USD_DAY_MAX / 24.0).contains(&self.jar.hour_usd)
            && (self.jar.hour_usd..=self.jar.hour_usd * CAP_HOURS).contains(&self.jar.cap_usd)
            && (-MAX_DEBIT_USD..=self.jar.cap_usd).contains(&self.jar.left_usd)
            && self.today.estimated_usd.is_finite()
            && self.today.estimated_usd >= 0.0
            && self.today.reserved_usd() <= USD_DAY_MAX
            && (RUN_USD..=USD_DAY_MAX).contains(&self.day_usd)
            && self.retry_ms <= self.jar.at_ms.saturating_add(DAY_MS)
            && self.sandbox_resume_ms <= self.jar.at_ms.saturating_add(MAX_PERIOD_MS)
    }

    pub fn advance(&mut self, now: u64) {
        if now / DAY_MS > self.jar.at_ms / DAY_MS {
            self.today = Daily {
                unconfirmed_calls: self.today.unconfirmed_calls,
                ..Daily::default()
            };
        }
        self.jar.refill(now);
        self.resting = !self.provider_paced && !self.can_spend(RUN_USD);
        assert_eq!(self.resting, self.width() == 0);
    }

    pub fn call_wait_ms(&self, now: u64) -> u64 {
        self.wait_ms(HUNT_USD, now)
    }

    fn wait_ms(&self, usd: f64, now: u64) -> u64 {
        assert!(usd > 0.0);
        let mut until = self.retry_ms.max(self.jar.at_ms);
        if self.last_refusal.is_some() && self.probe_until_ms <= now.saturating_add(PROBE_MS) {
            until = until.max(self.probe_until_ms);
        }
        if !self.provider_paced && self.day_left_usd() < usd {
            let midnight = self.jar.at_ms.saturating_add(DAY_MS) / DAY_MS * DAY_MS;
            let reserved = self.day_usd - self.today.estimated_usd >= usd;
            let recheck = now.saturating_add(crate::request::LISTED_MS);
            until = until.max(if reserved {
                midnight.min(recheck)
            } else {
                midnight
            });
        }
        assert!(until >= self.retry_ms);
        assert!(until >= self.jar.at_ms);
        until.saturating_sub(now)
    }

    pub fn urgent_ready(&self, now: u64) -> bool {
        let ready = !self.provider_paced
            && self.day_left_usd() < RUN_USD
            && self.can_spend(HUNT_USD)
            && self.call_wait_ms(now) == 0
            && self.sandbox_resume_ms <= now;
        assert!(!ready || self.resting);
        assert!(!ready || self.retry_ms <= now);
        ready
    }

    pub fn inference_wait_ms(&self, now: u64) -> u64 {
        if self.provider_paced {
            return self.call_wait_ms(now);
        }
        let mut delay = self.wait_ms(RUN_USD, now).max(self.jar.refill_ms(RUN_USD));
        if delay > 0 && self.day_left_usd() < RUN_USD {
            let urgent = self.call_wait_ms(now).max(self.jar.refill_ms(HUNT_USD));
            if urgent > 0 {
                delay = delay.min(urgent);
            }
        }
        assert!(delay > 0 || !self.resting);
        assert!(now.saturating_add(delay) >= self.jar.at_ms);
        delay
    }

    pub fn hunt_wait_ms(&self, now: u64) -> u64 {
        let delay = self
            .inference_wait_ms(now)
            .max(self.sandbox_resume_ms.saturating_sub(now));
        assert!(now.saturating_add(delay) >= self.sandbox_resume_ms);
        assert!(now.saturating_add(delay) >= self.retry_ms);
        delay
    }

    pub fn debit(&mut self, usd: f64, now: u64) {
        assert!(usd.is_finite() && usd >= 0.0);
        let sent = self.jar.left_usd;
        self.advance(now);
        self.today.estimated_usd += usd;
        self.today.metered_calls = self.today.metered_calls.saturating_add(1);
        self.jar.spend(usd, now, sent);
        assert!(self.jar.left_usd <= self.jar.cap_usd);
        self.advance(now);
    }

    pub fn refused(&mut self, kind: Refusal, seconds: u64, now: u64) {
        let seconds = seconds.min(RETRY_SECS_MAX);
        self.advance(now);
        self.last_refusal = Some(kind);
        self.probe_until_ms = 0;
        self.today.refusals = self.today.refusals.saturating_add(1);
        if kind == Refusal::Concurrency {
            self.today.concurrency_refusals = self.today.concurrency_refusals.saturating_add(1);
        }
        if kind == Refusal::Allowance {
            self.jar.refused(seconds, now);
        }
        let retry_ms = self.jar.at_ms.saturating_add(seconds.max(1) * 1000);
        self.retry_ms = self.retry_ms.max(retry_ms);
        assert!(self.today.refusals >= self.today.concurrency_refusals);
        assert!(self.retry_ms >= now);
        self.advance(now);
    }

    pub fn settle_capacity(&mut self, before: Month, current: Month, started_ms: u64, now: u64) {
        if self.resting || current.left <= 0.0 {
            self.finish(current, now);
        } else if before.end_ms == current.end_ms && current.left < before.left {
            let elapsed = now.saturating_sub(started_ms);
            let used_ms = ((before.left - current.left) * HOUR_MS as f64).ceil() as u64;
            let paced = current.nap_ms(now, used_ms.max(1)).unwrap_or_default();
            self.sandbox_resume_ms = now.saturating_add(paced.saturating_sub(elapsed));
            assert!(self.sandbox_resume_ms >= now);
            assert!(self.sandbox_resume_ms <= now.max(current.end_ms));
            if elapsed >= paced {
                assert_eq!(self.sandbox_resume_ms, now);
            }
        }
    }

    pub fn finish(&mut self, month: Month, now: u64) {
        self.advance(now);
        let refill = self
            .jar
            .refill_ms(self.jar.cap_usd)
            .saturating_sub(STARTUP_MS);
        self.sandbox_resume_ms = now.saturating_add(month.nap_ms(now, refill).unwrap_or_default());
        assert!(self.sandbox_resume_ms >= now);
        assert!(self.sandbox_resume_ms <= now.max(month.end_ms));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Supply {
    pub inference_starts: usize,
    pub sandbox_starts: usize,
    pub worker_ceiling: usize,
}

impl Account {
    pub fn supply(&self, now: u64, flying: usize, unassigned: usize) -> Supply {
        assert!(unassigned <= flying);
        assert!(flying <= self.today.unconfirmed_calls as usize);
        let ready = self.ready(now);
        if ready == 0 {
            return Supply::default();
        }
        let parallel = self.parallelism();
        let free = ready.min(parallel.saturating_sub(flying));
        let assigned = flying - unassigned;
        let ceiling = (free + assigned).min(parallel.saturating_sub(unassigned));
        let sandbox = self.sandbox_resume_ms <= now;
        let supply = Supply {
            inference_starts: free,
            sandbox_starts: if sandbox { free } else { 0 },
            worker_ceiling: if sandbox { ceiling } else { 0 },
        };
        assert!(supply.sandbox_starts <= supply.worker_ceiling);
        assert!(supply.worker_ceiling <= parallel);
        assert!(supply.inference_starts <= ready);
        supply
    }
}
