use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};
use symbiote_core::pace::DAY_MS;
use symbiote_engine::process;

const PACK_BYTES_MIN: usize = 1024;
const PACK_BYTES_MORE: usize = 64;
const PLAIN_BYTES_MAX: usize = 4 * 1024 * 1024;
const PACK_SECS: u64 = 10;
const LISTED_MAX: usize = 64;
const WEIGHT_MAX: f32 = 1.0;
const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const _: () = {
    assert!(PACK_BYTES_MIN < PLAIN_BYTES_MAX);
    assert!(DAY_MS == 86_400_000);
};

type Bytes = Cow<'static, [u8]>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coding {
    Gzip,
    Identity,
}

pub struct Pack {
    name: u64,
    is_worth: bool,
    plain: OnceLock<Option<Bytes>>,
    small: OnceLock<Option<Bytes>>,
    start: OnceLock<Arc<Self>>,
}

fn gzip(flag: &str, bytes: &[u8], most: usize) -> Option<Bytes> {
    assert!(flag.starts_with('-'));
    assert!(!bytes.is_empty());
    let gzip = process::tool("gzip", |cmd| cmd.args([flag, "-n"]));
    let made = process::run(gzip, bytes.to_vec(), most, PACK_SECS).ok()?;
    (!made.is_empty()).then_some(Cow::Owned(made))
}

impl Pack {
    fn of(bytes: Bytes, is_packed: bool) -> Self {
        assert!(!bytes.is_empty());
        let mut name = DefaultHasher::new();
        bytes.hash(&mut name);
        let is_worth = is_packed || bytes.len() >= PACK_BYTES_MIN;
        let (plain, small) = match is_packed {
            true => (OnceLock::new(), OnceLock::from(Some(bytes))),
            false => (OnceLock::from(Some(bytes)), OnceLock::new()),
        };
        assert!(plain.get().is_some() != small.get().is_some());
        Self {
            name: name.finish(),
            is_worth,
            plain,
            small,
            start: OnceLock::new(),
        }
    }

    pub fn new(body: Vec<u8>) -> Self {
        Self::of(Cow::Owned(body), false)
    }

    pub fn kept(bytes: &'static [u8], is_packed: bool) -> Self {
        Self::of(Cow::Borrowed(bytes), is_packed)
    }

    pub fn start(&self, wrap: impl FnOnce(&[u8]) -> Vec<u8>) -> Arc<Self> {
        let start = self.start.get_or_init(|| {
            let plain = self.bytes(Coding::Identity).unwrap_or_default();
            Arc::new(Self::new(wrap(plain)))
        });
        assert!(start.start.get().is_none());
        assert!(start.plain.get().is_some());
        Arc::clone(start)
    }

    pub fn tag(&self, coding: Coding) -> String {
        let end = match coding {
            Coding::Gzip => "gz",
            Coding::Identity => "id",
        };
        let tag = format!("{:016x}-{end}", self.name);
        assert_eq!(tag.len(), 19);
        assert!(!tag.contains('"'));
        tag
    }

    pub fn bytes(&self, coding: Coding) -> Option<&[u8]> {
        assert!(self.plain.get().is_some() || self.small.get().is_some());
        let (own, other) = match coding {
            Coding::Gzip => (&self.small, &self.plain),
            Coding::Identity => (&self.plain, &self.small),
        };
        let made = own.get_or_init(|| {
            let from = other.get()?.as_deref()?;
            match coding {
                Coding::Gzip => gzip("-c6", from, from.len() + PACK_BYTES_MORE),
                Coding::Identity => gzip("-dc", from, PLAIN_BYTES_MAX),
            }
        });
        assert!(made.as_ref().is_none_or(|made| !made.is_empty()));
        made.as_deref()
    }

    pub fn codings(&self, takes: &str) -> [Option<Coding>; 2] {
        let plain = weight(takes, "identity");
        let small = weight(takes, "gzip").unwrap_or(0);
        let plain_first = plain > Some(small) || plain != Some(0) && !self.is_worth;
        let gzip = (small > 0).then_some(Coding::Gzip);
        let identity = (plain != Some(0)).then_some(Coding::Identity);
        assert!(small > 0 || gzip.is_none());
        assert!(!plain_first || identity.is_some());
        match plain_first {
            true => [identity, gzip],
            false => [gzip, identity],
        }
    }
}

fn weight(takes: &str, name: &str) -> Option<u16> {
    assert!(!name.is_empty());
    assert!(!name.contains([',', ';']));
    let of = |wanted: &str| {
        takes.split(',').take(LISTED_MAX).find_map(|each| {
            let mut parts = each.split(';').map(str::trim);
            let coding = parts.next()?;
            let is_same = coding.eq_ignore_ascii_case(wanted);
            let said = parts.find_map(|part| {
                let (key, value) = part.split_once('=')?;
                key.trim().eq_ignore_ascii_case("q").then(|| value.trim())
            });
            let share = said.map_or(Ok(WEIGHT_MAX), str::parse).unwrap_or(0.0);
            let is_sound = (0.0..=WEIGHT_MAX).contains(&share);
            let thousandths = if is_sound { share * 1000.0 } else { 0.0 };
            is_same.then_some(thousandths as u16)
        })
    };
    of(name).or_else(|| of("*"))
}

pub fn is_known(list: &str, tag: &str) -> bool {
    assert!(!tag.is_empty());
    assert!(!tag.contains('"'));
    if list.trim() == "*" {
        return true;
    }
    let mut left = list;
    for _ in 0..LISTED_MAX {
        left = left.trim_start_matches([' ', '\t', ',']);
        let quoted = left.strip_prefix("W/").unwrap_or(left);
        let Some((each, rest)) = quoted
            .strip_prefix('"')
            .and_then(|inside| inside.split_once('"'))
        else {
            return false;
        };
        if each == tag {
            return true;
        }
        left = rest;
    }
    false
}

pub fn date(ms: u64) -> String {
    let (days, secs) = (ms / DAY_MS, ms % DAY_MS / 1000);
    let shifted = days + 719_468;
    let (era, day) = (shifted / 146_097, shifted % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    let year = era * 400 + year + next;
    assert!((1..=31).contains(&date));
    assert!(year >= 1970);
    let (weekday, month) = (WEEKDAYS[(days % 7) as usize], MONTHS[month as usize]);
    let (hour, minute, second) = (secs / 3600, secs / 60 % 60, secs % 60);
    format!("{weekday}, {date:02} {month} {year:04} {hour:02}:{minute:02}:{second:02} GMT")
}
