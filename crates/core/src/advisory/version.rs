use serde::Deserialize;
use std::cmp::Ordering;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Introduced(String),
    Fixed(String),
    LastAffected(String),
    Limit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Affected {
    Range(Vec<Event>),
    Versions(Vec<String>),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

type Semantic = (Vec<u64>, bool, Vec<Part>);
type Pep440 = (u64, Vec<u64>, (u8, u64), Option<u64>, (bool, u64));

pub fn order(ecosystem: &str, left: &str, right: &str) -> Ordering {
    let result = match ecosystem {
        "PyPI" => pep440(left).cmp(&pep440(right)),
        _ => semantic(left).cmp(&semantic(right)),
    };
    assert!(!ecosystem.is_empty());
    assert!(left != right || result.is_eq());
    result
}

pub fn compatible(ecosystem: &str, from: &str, to: &str) -> bool {
    let release = |version: &str| {
        let parts = plain(version)
            .split('.')
            .map(|part| part.parse::<u64>().ok());
        parts.collect::<Option<Vec<_>>>()
    };
    let (Some(was), Some(is)) = (release(from), release(to)) else {
        return false;
    };
    let held = was.iter().position(|part| *part > 0);
    let held = held.map_or(was.len(), |at| at + 1);
    assert!(held <= was.len());
    assert!(!ecosystem.is_empty());
    order(ecosystem, from, to).is_lt() && is.get(..held) == was.get(..held)
}

fn semantic(version: &str) -> Semantic {
    let text = plain(version);
    let (release, before) = text
        .split_once('-')
        .map_or((text, None), |(release, before)| (release, Some(before)));
    let parts = before.into_iter().flat_map(|before| before.split('.'));
    let part = |part: &str| {
        let number = part.parse().map(Part::Number);
        number.unwrap_or_else(|_| Part::Word(part.into()))
    };
    let parts: Vec<_> = parts.map(part).collect();
    assert!(!release.contains('-'));
    assert_eq!(parts.is_empty(), before.is_none());
    (numbers(release), before.is_none() && version != "0", parts)
}

fn pep440(version: &str) -> Pep440 {
    let text = plain(version).to_ascii_lowercase();
    let (epoch, text) = text.split_once('!').unwrap_or(("0", &text));
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.');
    let (release, rest) = text.split_at(end.unwrap_or(text.len()));
    let pieces = pieces(rest);
    let number = |at: usize| pieces.get(at)?.parse::<u64>().ok();
    let (mut before, mut after, mut dev) = (None, None, None);
    for (at, piece) in pieces.iter().enumerate() {
        let count = number(at + 1).unwrap_or(0);
        match *piece {
            "a" | "alpha" => before = Some((1, count)),
            "b" | "beta" => before = Some((2, count)),
            "c" | "rc" | "pre" | "preview" => before = Some((3, count)),
            "post" | "rev" | "r" => after = Some(count),
            "dev" => dev = Some(count),
            _ if at == 0 && rest.starts_with('-') => after = number(at),
            _ => {}
        }
    }
    let is_first = version == "0" || before.or(after.map(|_| (4, 0))).is_none() && dev.is_some();
    let before = before.unwrap_or((if is_first { 0 } else { 4 }, 0));
    let dev = (dev.is_none() && version != "0", dev.unwrap_or(0));
    assert!(before.0 <= 4);
    assert!(!is_first || !dev.0);
    (
        epoch.parse().unwrap_or(0),
        numbers(release),
        before,
        after,
        dev,
    )
}

fn plain(version: &str) -> &str {
    let text = version.trim().trim_start_matches('v');
    let text = text.split_once('+').map_or(text, |(text, _build)| text);
    assert!(!text.contains('+'));
    assert!(text.len() <= version.len());
    text
}

fn numbers(release: &str) -> Vec<u64> {
    let parts = release.split('.');
    let mut numbers: Vec<u64> = parts.map(|part| part.parse().unwrap_or(0)).collect();
    while numbers.last() == Some(&0) {
        numbers.pop();
    }
    assert!(numbers.last() != Some(&0));
    assert!(numbers.len() <= release.len());
    numbers
}

fn pieces(text: &str) -> Vec<&str> {
    let is_alike = |a: &u8, b: &u8| a.is_ascii_digit() == b.is_ascii_digit();
    let words = text.split(|c: char| !c.is_ascii_alphanumeric());
    let found: Vec<_> = words
        .flat_map(|word| word.as_bytes().chunk_by(is_alike))
        .filter_map(|piece| std::str::from_utf8(piece).ok())
        .collect();
    assert!(found.len() <= text.len());
    assert!(found.iter().all(|piece| !piece.is_empty()));
    found
}

pub fn first_fixed(ecosystem: &str, affected: &[Affected], version: &str) -> Option<String> {
    let order = |left: &str, right: &str| order(ecosystem, left, right);
    let events = affected.iter().flat_map(|affected| match affected {
        Affected::Range(events) => &events[..],
        Affected::Versions(_) => &[],
    });
    let fixes = events.filter_map(|event| match event {
        Event::Fixed(at) => Some(at.clone()),
        Event::Introduced(_) | Event::LastAffected(_) | Event::Limit(_) => None,
    });
    let found = fixes
        .filter(|at| order(at, version).is_gt())
        .filter(|at| {
            !affected
                .iter()
                .any(|affected| holds(ecosystem, affected, at))
        })
        .min_by(|left, right| order(left, right));
    assert!(found.is_none() || !affected.is_empty());
    assert!(
        found
            .as_ref()
            .is_none_or(|fixed| order(fixed, version).is_gt())
    );
    found
}

fn holds(ecosystem: &str, affected: &Affected, version: &str) -> bool {
    let order = |left: &str, right: &str| order(ecosystem, left, right);
    let events = match affected {
        Affected::Versions(all) => return all.iter().any(|at| order(at, version).is_eq()),
        Affected::Range(events) => events,
    };
    let mut limits = events.iter().filter_map(|event| match event {
        Event::Limit(at) => Some(at),
        _ => None,
    });
    let is_limited = limits.clone().next().is_some();
    if is_limited && !limits.any(|at| at == "*" || order(at, version).is_gt()) {
        return false;
    }
    let reached = events.iter().filter_map(|event| {
        let (at, is_reached) = match event {
            Event::Introduced(at) | Event::Fixed(at) => (at, order(at, version).is_le()),
            Event::LastAffected(at) => (at, order(at, version).is_lt()),
            Event::Limit(_) => return None,
        };
        is_reached.then_some((at, event))
    });
    let last = reached.max_by(|left, right| order(left.0, right.0));
    assert!(last.is_none() || !events.is_empty());
    assert!(!version.is_empty());
    last.is_some_and(|(_, event)| matches!(event, Event::Introduced(_)))
}
