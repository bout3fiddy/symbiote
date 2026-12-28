use crate::request::{CALL_MS_MAX, Charge, HOLD_NANO_USD, OPEN_MAX, Sent};
use serde::{Deserialize, Serialize};

pub const HOUR_MS: u64 = 3_600_000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
pub const USD_HOUR: f64 = 3.0;
pub const USD_DAY: f64 = USD_HOUR * 24.0;
pub const USD_DAY_MAX: f64 = 240.0;
pub const HUNT_USD: f64 = 0.25;
pub const RUN_USD: f64 = 0.5;
const CAP_HOURS: f64 = 4.0;
const FALLBACK_MS: u64 = 58 * 60_000;
const OVER_PACE: f64 = 1.25;
const STARTUP_MS: u64 = 120_000;
pub const MAX_PERIOD_MS: u64 = 31 * DAY_MS;
const RETRY_SECS_MAX: u64 = DAY_MS / 1000;
const MAX_DEBIT_USD: f64 = 2_000.0;

const _: () = {
    assert!(HUNT_USD * 1e9 == HOLD_NANO_USD as f64);
    assert!(HUNT_USD <= RUN_USD);
    assert!(RUN_USD <= USD_HOUR);
    assert!(CAP_HOURS >= 1.0);
    assert!(CAP_HOURS <= 24.0);
    assert!(USD_DAY <= USD_DAY_MAX);
    assert!(USD_DAY_MAX < MAX_DEBIT_USD);
    assert!(STARTUP_MS < FALLBACK_MS);
    assert!(FALLBACK_MS < HOUR_MS);
    assert!(OVER_PACE > 1.0);
    assert!(RETRY_SECS_MAX * 1000 <= DAY_MS);
    assert!(FLIGHTS_START > 0);
    assert!(FLIGHTS_START <= FLIGHTS_MAX);
    assert!(COOLDOWN_MS <= HOUR_MS);
    assert!(OPEN_MAX as f64 * HUNT_USD <= USD_DAY);
    assert!(OPEN_MAX > FLIGHTS_MAX as usize);
    assert!(CALL_MS_MAX < HOUR_MS);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateHints {
    pub concurrency_cap: Option<u32>,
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
    pub cooldown_ms: u64,
    pub jar: Jar,
    pub today: Daily,
    pub resting: bool,
    pub retry_ms: u64,
    pub sandbox_resume_ms: u64,
    pub last_refusal: Option<Refusal>,
    #[serde(skip, default = "full_day")]
    pub day_usd: f64,
}

const FLIGHTS_START: u32 = 5;
const FLIGHTS_MAX: u32 = 32;
const COOLDOWN_MS: u64 = 60_000;
pub fn full_day() -> f64 {
    USD_DAY
}

impl Account {
    pub fn limit(&mut self, day_usd: f64) {
        assert!((RUN_USD..=USD_DAY_MAX).contains(&day_usd));
        self.day_usd = day_usd;
        self.jar.widen(USD_HOUR.max(day_usd / 24.0));
        assert!(self.jar.hour_usd >= USD_HOUR);
    }

    pub fn width(&self) -> usize {
        let width = (1..=self.flights)
            .take_while(|runs| self.can_spend(f64::from(*runs) * RUN_USD))
            .count();
        assert!(width <= self.flights as usize);
        assert!(width as f64 * RUN_USD <= self.jar.left_usd.max(0.0));
        assert!(width as f64 * RUN_USD <= self.day_left_usd().max(0.0));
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
        self.debit(None, now);
        assert!(self.today.unconfirmed_calls > 0);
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

    pub fn settle(&mut self, sent: &Sent, charge: &Charge, now: u64) {
        self.advance(now);
        assert!(self.today.unconfirmed_calls > 0);
        self.today.unconfirmed_calls -= 1;
        let is_reset = self.last_refusal == Some(Refusal::Allowance);
        if !is_reset || self.today.refusals == sent.refusals {
            self.jar.left_usd = (self.jar.left_usd + HUNT_USD).min(self.jar.cap_usd);
        }
        assert!(self.jar.left_usd <= self.jar.cap_usd);
        self.advance(now);
        if *charge != Charge::Refused {
            self.debit(Some(charge.booked_nano_usd() as f64 / 1e9), now);
        }
    }

    pub fn ramp(&mut self, before: Self, now: u64) {
        let _ = self.ramp_progress(before, now);
    }

    pub fn ramp_progress(&mut self, before: Self, now: u64) -> bool {
        if now >= self.cooldown_ms
            && self.today.concurrency_refusals == before.today.concurrency_refusals
            && self
                .today
                .metered_calls
                .saturating_sub(before.today.metered_calls)
                >= self.flights
            && self.flights < FLIGHTS_MAX
        {
            self.flights += 1;
            assert!(self.flights <= FLIGHTS_MAX);
            assert!(now >= self.cooldown_ms);
            assert!(self.today.metered_calls >= self.flights - 1);
            return true;
        }
        false
    }

    pub fn observe_limits(&mut self, hints: RateHints, now: u64) {
        self.advance(now);
        let old_width = self.flights;
        let old_retry = self.retry_ms;
        if let Some(cap) = hints.concurrency_cap {
            self.flights = self.flights.min(cap.clamp(1, FLIGHTS_MAX));
        }
        if hints.min_remaining.is_some_and(|r| r <= 1)
            && let Some(t) = hints.reset_secs
            && t > 0
        {
            let wait = t.clamp(1, 60) * 1000;
            self.retry_ms = self.retry_ms.max(self.jar.at_ms.saturating_add(wait));
        }
        assert!(self.retry_ms >= old_retry);
        assert!(self.flights <= old_width);
    }

    pub fn new(now: u64) -> Self {
        let account = Self {
            flights: FLIGHTS_START,
            cooldown_ms: 0,
            jar: Jar::new(now, USD_HOUR),
            today: Daily::default(),
            resting: false,
            retry_ms: 0,
            sandbox_resume_ms: 0,
            last_refusal: None,
            day_usd: USD_DAY,
        };
        assert!(account.valid());
        assert!(account.width() > 0);
        assert_eq!(account.call_wait_ms(now), 0);
        account
    }

    pub fn valid(&self) -> bool {
        (1..=FLIGHTS_MAX).contains(&self.flights)
            && (USD_HOUR..=USD_DAY_MAX / 24.0).contains(&self.jar.hour_usd)
            && (self.jar.hour_usd..=self.jar.hour_usd * CAP_HOURS).contains(&self.jar.cap_usd)
            && (-MAX_DEBIT_USD..=self.jar.cap_usd).contains(&self.jar.left_usd)
            && (0.0..=MAX_DEBIT_USD).contains(&self.today.estimated_usd)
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
        self.resting = !self.can_spend(RUN_USD);
        assert_eq!(self.resting, self.width() == 0);
    }

    pub fn call_wait_ms(&self, now: u64) -> u64 {
        self.wait_ms(HUNT_USD, now)
    }

    fn wait_ms(&self, usd: f64, now: u64) -> u64 {
        assert!(usd > 0.0);
        let mut until = self.retry_ms.max(self.jar.at_ms);
        if self.day_left_usd() < usd {
            until = until.max(self.jar.at_ms.saturating_add(DAY_MS) / DAY_MS * DAY_MS);
        }
        until.saturating_sub(now)
    }

    pub fn inference_wait_ms(&self, now: u64) -> u64 {
        let delay = self.wait_ms(RUN_USD, now).max(self.jar.refill_ms(RUN_USD));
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

    pub fn debit(&mut self, estimate: Option<f64>, now: u64) {
        assert!(estimate.is_none_or(|usd| usd.is_finite() && usd >= 0.0));
        let sent = self.jar.left_usd;
        self.advance(now);
        let reserved = self.today.unconfirmed_calls;
        let metered = self.today.metered_calls;
        if let Some(usd) = estimate {
            self.today.estimated_usd += usd;
            self.today.metered_calls = self.today.metered_calls.saturating_add(1);
        } else {
            self.today.unconfirmed_calls += 1;
        }
        assert_eq!(self.today.unconfirmed_calls > reserved, estimate.is_none());
        if estimate.is_none() {
            assert_eq!(self.today.metered_calls, metered);
        }
        self.jar.spend(
            estimate.unwrap_or(HUNT_USD),
            now,
            if estimate.is_some() { sent } else { 0.0 },
        );
        self.advance(now);
    }

    pub fn refused(&mut self, kind: Refusal, seconds: u64, now: u64) {
        let seconds = seconds.min(RETRY_SECS_MAX);
        self.advance(now);
        let width = self.flights;
        self.last_refusal = Some(kind);
        self.today.refusals = self.today.refusals.saturating_add(1);
        if kind == Refusal::Concurrency {
            self.today.concurrency_refusals = self.today.concurrency_refusals.saturating_add(1);
            if now >= self.cooldown_ms {
                self.flights = (self.flights / 2).max(1);
                self.cooldown_ms = now.saturating_add(COOLDOWN_MS);
            }
        }
        if kind == Refusal::Allowance {
            self.jar.refused(seconds, now);
        }
        let retry_ms = self.jar.at_ms.saturating_add(seconds.max(1) * 1000);
        self.retry_ms = self.retry_ms.max(retry_ms);
        assert!(self.flights <= width);
        assert!(self.flights > 0);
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
