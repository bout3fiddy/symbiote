use serde::{Deserialize, Serialize};

const DEVICE_SECONDS_MAX: u64 = 900;
const SLOW_DOWN_SECONDS: u64 = 5;
const RENEW_EARLY_SECONDS: u64 = 120;
const ACCESS_SECONDS_MAX: u64 = 8 * 3600;
const REFRESH_SECONDS_MAX: u64 = 184 * 86400;
const TOKEN_BYTES_MAX: usize = 1024;

const _: () = {
    assert!(SLOW_DOWN_SECONDS < DEVICE_SECONDS_MAX);
    assert!(RENEW_EARLY_SECONDS < ACCESS_SECONDS_MAX);
    assert!(ACCESS_SECONDS_MAX <= REFRESH_SECONDS_MAX);
    assert!(TOKEN_BYTES_MAX > "ghr_".len());
};

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    Expired,
    Denied,
    Disabled,
    Reauthorize,
    Unexpected,
}

#[derive(Clone, Copy)]
pub struct Waiting {
    lifetime: u64,
    interval: u64,
}

impl Waiting {
    pub fn new(lifetime: u64, interval: u64) -> Result<Self, Failure> {
        if !(1..=DEVICE_SECONDS_MAX).contains(&lifetime) || !(1..lifetime).contains(&interval) {
            return Err(Failure::Invalid);
        }
        Ok(Self { lifetime, interval })
    }

    pub fn delay(&self, elapsed: u64) -> Result<u64, Failure> {
        assert!(self.interval > 0);
        assert!(self.lifetime <= DEVICE_SECONDS_MAX);
        if elapsed.saturating_add(self.interval) >= self.lifetime {
            return Err(Failure::Expired);
        }
        assert!(self.interval < self.lifetime - elapsed);
        Ok(self.interval)
    }

    pub fn advance(&mut self, error: &str) -> Result<(), Failure> {
        match error {
            "authorization_pending" => Ok(()),
            "slow_down" => {
                self.interval = self.interval.saturating_add(SLOW_DOWN_SECONDS);
                Ok(())
            }
            "access_denied" => Err(Failure::Denied),
            "expired_token" => Err(Failure::Expired),
            "device_flow_disabled" => Err(Failure::Disabled),
            _ => Err(Failure::Unexpected),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub refresh_token_expires_in: u64,
    pub token_type: String,
}

#[derive(Serialize, Deserialize)]
pub enum Session {
    Active { issued: u64, grant: Grant },
    Refreshing,
}

#[derive(PartialEq, Eq)]
pub enum Action<'a> {
    SignIn,
    Access(&'a str),
    Refresh(&'a str),
}

#[derive(Clone, Copy)]
pub struct AccessWindow {
    issued: u64,
    renew: u64,
    revision: u64,
}

impl AccessWindow {
    pub fn reusable(&self, now: u64, revision: u64) -> bool {
        assert!(self.issued < self.renew);
        assert!(self.renew - self.issued <= ACCESS_SECONDS_MAX - RENEW_EARLY_SECONDS);
        self.revision == revision && (self.issued..self.renew).contains(&now)
    }
}

fn valid(token: &str, prefix: &str) -> bool {
    token.starts_with(prefix)
        && (prefix.len() + 1..=TOKEN_BYTES_MAX).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_graphic())
}

impl Session {
    pub fn window(&self, now: u64, revision: u64) -> Result<AccessWindow, Failure> {
        let Self::Active { issued, grant } = self else {
            return Err(Failure::Reauthorize);
        };
        if !matches!(self.action(now)?, Action::Access(_)) {
            return Err(Failure::Reauthorize);
        }
        let renew = issued
            .checked_add(grant.expires_in - RENEW_EARLY_SECONDS)
            .ok_or(Failure::Invalid)?;
        assert!(renew > now);
        assert!(renew - *issued < grant.refresh_token_expires_in);
        Ok(AccessWindow {
            issued: *issued,
            renew,
            revision,
        })
    }

    pub fn action(&self, now: u64) -> Result<Action<'_>, Failure> {
        let Self::Active { issued, grant } = self else {
            return Ok(Action::SignIn);
        };
        let age = now.checked_sub(*issued).ok_or(Failure::Invalid)?;
        if !valid(&grant.access_token, "ghu_")
            || !valid(&grant.refresh_token, "ghr_")
            || !grant.token_type.eq_ignore_ascii_case("bearer")
            || !(RENEW_EARLY_SECONDS + 1..=ACCESS_SECONDS_MAX).contains(&grant.expires_in)
            || !(grant.expires_in..=REFRESH_SECONDS_MAX).contains(&grant.refresh_token_expires_in)
        {
            return Err(Failure::Invalid);
        }
        if age < grant.expires_in - RENEW_EARLY_SECONDS {
            assert!(age < grant.refresh_token_expires_in);
            assert!(grant.expires_in - age > RENEW_EARLY_SECONDS);
            Ok(Action::Access(&grant.access_token))
        } else if age < grant.refresh_token_expires_in {
            assert!(grant.expires_in.saturating_sub(age) <= RENEW_EARLY_SECONDS);
            Ok(Action::Refresh(&grant.refresh_token))
        } else {
            Ok(Action::SignIn)
        }
    }
}
