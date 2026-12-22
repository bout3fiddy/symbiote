use serde::{Deserialize, Serialize};

pub const HOUR_MS: u64 = 3_600_000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
pub const USD_HOUR: f64 = 3.0;
pub const USD_DAY: f64 = USD_HOUR * 24.0;
pub const HUNT_USD: f64 = 0.25;
const CAP_MAX: f64 = USD_HOUR * 4.0;
const FALLBACK_MS: u64 = 58 * 60_000;
const OVER_PACE: f64 = 1.25;
const STARTUP_MS: u64 = 120_000;
const MAX_PERIOD_MS: u64 = 31 * DAY_MS;
const RETRY_SECS_MAX: u64 = DAY_MS / 1000;
const MAX_DEBIT_USD: f64 = 2_000.0;

const _: () = {
    assert!(HUNT_USD > 0.0);
    assert!(HUNT_USD <= USD_HOUR);
    assert!(CAP_MAX >= USD_HOUR);
    assert!(CAP_MAX <= USD_DAY);
    assert!(USD_DAY < MAX_DEBIT_USD);
    assert!(STARTUP_MS < FALLBACK_MS);
    assert!(FALLBACK_MS < HOUR_MS);
    assert!(OVER_PACE > 1.0);
    assert!(RETRY_SECS_MAX * 1000 <= DAY_MS);
    assert!(FLIGHTS_START > 0);
    assert!(FLIGHTS_START <= FLIGHTS_MAX);
    assert!(COOLDOWN_MS <= HOUR_MS);
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateHints {
    pub concurrency_cap: Option<u32>,
    pub min_remaining: Option<u32>,
    pub reset_secs: Option<u64>,
    pub window_exhausted: bool,
}

fn header_param(item: &str, key: &str) -> Option<u64> {
    for part in item.split(';').skip(1) {
        let part = part.trim();
        if let Some(val) = part.strip_prefix(key).and_then(|s| s.strip_prefix('=')) {
            return val.trim().parse::<u64>().ok();
        }
    }
    None
}

pub fn parse_ratelimit(policy: Option<&str>, limit: Option<&str>) -> RateHints {
    let mut hints = RateHints::default();
    if let Some(p) = policy {
        for item in p.split(',') {
            let name = item
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_ascii_lowercase();
            if name == "concurrency"
                && let Some(q) = header_param(item, "q")
                && let Ok(cap) = u32::try_from(q)
                && cap > 0
            {
                hints.concurrency_cap = Some(cap);
            }
        }
    }
    if let Some(l) = limit {
        for item in l.split(',') {
            let name = item
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_ascii_lowercase();
            if let Some(r) = header_param(item, "r")
                && let Ok(rem) = u32::try_from(r)
            {
                hints.min_remaining = Some(hints.min_remaining.map_or(rem, |m| m.min(rem)));
                if rem == 0 && matches!(name.as_str(), "concurrency" | "requests" | "throughput") {
                    hints.window_exhausted = true;
                }
                if rem <= 1
                    && let Some(t) = header_param(item, "t")
                {
                    hints.reset_secs = Some(hints.reset_secs.map_or(t, |cur| cur.max(t)));
                }
            }
        }
    }
    if hints.window_exhausted {
        assert_eq!(hints.min_remaining, Some(0));
    }
    if hints.reset_secs.is_some() {
        assert!(hints.min_remaining.is_some_and(|remaining| remaining <= 1));
    }
    hints
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Concurrency,
    Allowance,
    Other,
}

pub fn refusal(seconds: u64, limited: bool, message: &str, left: f64) -> Refusal {
    let said = message.to_ascii_lowercase();
    if limited
        || ["concurren", "in-flight", "in flight", "burst"]
            .iter()
            .any(|w| said.contains(w))
        || (seconds == 1 && left > 0.5)
    {
        Refusal::Concurrency
    } else if seconds > 0 {
        Refusal::Allowance
    } else {
        Refusal::Other
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jar {
    pub at_ms: u64,
    pub left_usd: f64,
    pub cap_usd: f64,
}

impl Jar {
    pub fn new(now: u64, cap: f64) -> Self {
        let cap_usd = cap.clamp(USD_HOUR, CAP_MAX);
        Self {
            at_ms: now,
            cap_usd,
            left_usd: cap_usd,
        }
    }

    pub fn refill(&mut self, now: u64) {
        let previous = self.at_ms;
        let elapsed = now.saturating_sub(self.at_ms);
        self.left_usd = self
            .cap_usd
            .min(self.left_usd + elapsed as f64 * USD_HOUR / HOUR_MS as f64);
        self.at_ms += elapsed;
        assert!(self.at_ms >= previous);
        assert!(self.at_ms >= now);
        assert!(self.left_usd <= self.cap_usd);
    }

    pub fn spend(&mut self, usd: f64, now: u64, sent_left: f64) {
        self.refill(now);
        if sent_left < 0.0 && self.left_usd < 0.0 {
            self.cap_usd = CAP_MAX.min(self.cap_usd - self.left_usd.max(sent_left));
            self.left_usd = -usd;
        } else {
            self.left_usd -= usd;
        }
        assert!(self.cap_usd <= CAP_MAX);
        assert!(self.left_usd <= self.cap_usd);
    }

    pub fn refused(&mut self, seconds: u64, now: u64) {
        self.refill(now);
        self.cap_usd = USD_HOUR.max(self.cap_usd - self.left_usd.max(0.0));
        self.left_usd = -(seconds as f64) * USD_HOUR / 3600.0;
        assert!(self.left_usd <= 0.0);
        assert!(self.cap_usd >= USD_HOUR);
    }

    pub fn refill_ms(&self, fraction: f64) -> u64 {
        ((self.cap_usd * fraction - self.left_usd).max(0.0) * HOUR_MS as f64 / USD_HOUR).ceil()
            as u64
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Daily {
    pub estimated_usd: f64,
    pub unconfirmed_calls: u32,
    pub metered_calls: u32,
    pub refusals: u32,
    #[serde(default)]
    pub concurrency_refusals: u32,
}

impl Daily {
    pub fn reserved_usd(&self) -> f64 {
        f64::from(self.unconfirmed_calls) * HUNT_USD
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    #[serde(default = "initial_flights")]
    pub flights: u32,
    #[serde(default)]
    pub cooldown_ms: u64,
    pub jar: Jar,
    pub today: Daily,
    pub resting: bool,
    pub retry_ms: u64,
    pub boat_resume_ms: u64,
    pub last_refusal: Option<Refusal>,
}

const FLIGHTS_START: u32 = 5;
const FLIGHTS_MAX: u32 = 16;
const COOLDOWN_MS: u64 = 60_000;
fn initial_flights() -> u32 {
    FLIGHTS_START
}

impl Account {
    pub fn width(&self) -> usize {
        if self.resting {
            return 0;
        }
        let width = (self.flights as usize).min((self.jar.left_usd / HUNT_USD) as usize);
        assert!(width <= self.flights as usize);
        assert!(width as f64 * HUNT_USD <= self.jar.left_usd.max(0.0));
        width
    }

    pub fn release(&mut self, reservation: &Self, now: u64) {
        self.advance(now);
        if reservation.jar.at_ms / DAY_MS == self.jar.at_ms / DAY_MS
            && self.today.unconfirmed_calls > 0
        {
            let reserved = self.today.reserved_usd();
            self.today.unconfirmed_calls -= 1;
            assert_eq!(reserved - self.today.reserved_usd(), HUNT_USD);
            if self.today.refusals != reservation.today.refusals
                && self.last_refusal == Some(Refusal::Allowance)
            {
                return;
            }
            self.jar.left_usd = (self.jar.left_usd + HUNT_USD).min(self.jar.cap_usd);
            assert!(self.jar.left_usd <= self.jar.cap_usd);
            if !reservation.resting && self.jar.left_usd >= HUNT_USD && self.retry_ms <= now {
                self.resting = false;
            }
        }
    }

    pub fn allow_call(&self, follow_up: bool) -> bool {
        follow_up || !self.resting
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
            flights: initial_flights(),
            cooldown_ms: 0,
            jar: Jar::new(now, USD_HOUR),
            today: Daily::default(),
            resting: false,
            retry_ms: 0,
            boat_resume_ms: 0,
            last_refusal: None,
        };
        assert!(account.valid());
        assert!(account.width() > 0);
        assert_eq!(account.call_wait_ms(now), 0);
        account
    }

    pub fn valid(&self) -> bool {
        (1..=FLIGHTS_MAX).contains(&self.flights)
            && (USD_HOUR..=CAP_MAX).contains(&self.jar.cap_usd)
            && (-MAX_DEBIT_USD..=self.jar.cap_usd).contains(&self.jar.left_usd)
            && (0.0..=MAX_DEBIT_USD).contains(&self.today.estimated_usd)
            && self.today.reserved_usd() <= USD_DAY
            && self.retry_ms <= self.jar.at_ms.saturating_add(DAY_MS)
            && self.boat_resume_ms <= self.jar.at_ms.saturating_add(MAX_PERIOD_MS)
    }

    pub fn advance(&mut self, now: u64) {
        if now / DAY_MS > self.jar.at_ms / DAY_MS {
            self.today = Daily::default();
        }
        self.jar.refill(now);
        let threshold = if self.resting {
            self.jar.cap_usd * 4.0 / 5.0
        } else {
            HUNT_USD
        };
        self.resting = self.jar.left_usd < threshold;
        assert!(self.resting || self.jar.left_usd >= HUNT_USD);
        assert!(!self.resting || self.width() == 0);
    }

    pub fn call_wait_ms(&self, now: u64) -> u64 {
        let mut until = self.retry_ms.max(self.jar.at_ms);
        if self.today.estimated_usd + self.today.reserved_usd() + HUNT_USD > USD_DAY {
            until = until.max(self.jar.at_ms.saturating_add(DAY_MS) / DAY_MS * DAY_MS);
        }
        until.saturating_sub(now)
    }

    pub fn hunt_wait_ms(&self, now: u64) -> u64 {
        let rest = if self.resting {
            self.jar.refill_ms(0.8)
        } else {
            0
        };
        let delay = self
            .call_wait_ms(now)
            .max(rest)
            .max(self.boat_resume_ms.saturating_sub(now));
        assert!(now.saturating_add(delay) >= self.boat_resume_ms);
        assert!(now.saturating_add(delay) >= self.retry_ms);
        delay
    }

    pub fn debit(&mut self, estimate: Option<f64>, now: u64) {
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
        self.retry_ms = self.jar.at_ms.saturating_add(seconds.max(1) * 1000);
        assert!(self.flights <= width);
        assert!(self.flights > 0);
        assert!(self.retry_ms >= now);
        self.advance(now);
    }

    pub fn finish(&mut self, month: Month, now: u64) {
        self.advance(now);
        let refill = self.jar.refill_ms(1.0).saturating_sub(STARTUP_MS);
        self.boat_resume_ms = now.saturating_add(month.nap_ms(now, refill).unwrap_or_default());
    }
}
