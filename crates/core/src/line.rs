use crate::bug::{is_miss, is_real};
use crate::{Outcome, Severity};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

pub const OPEN_MAX: u32 = 65_536;
const FRESH_SHARE: u32 = 4;
pub const LOOKS_MAX: u32 = 3;
const RESTS_MS: [u64; 2] = [600_000, 2_400_000];
const SEATS: [(Kind, usize, usize); 8] = [
    (Kind::Approval, 1, usize::MAX),
    (Kind::Fix, 2, usize::MAX),
    (Kind::Proof, 4, usize::MAX),
    (Kind::Bug, usize::MAX, usize::MAX),
    (Kind::Behaviour, 2, 1000),
    (Kind::Project, 4, 200),
    (Kind::Files, 4, usize::MAX),
    (Kind::Invariant, 2, 12),
];
const _: () = {
    assert!(OPEN_MAX > 10_000);
    assert!(LOOKS_MAX as usize == RESTS_MS.len() + 1);
    assert!(RESTS_MS[0] < RESTS_MS[1]);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Project,
    Behaviour,
    Invariant,
    Files,
    Bug,
    Proof,
    Fix,
    Approval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Waiting {
    pub id: u64,
    pub kind: Kind,
    pub run: Option<u64>,
    pub tries: u32,
    pub is_reported: bool,
    pub is_wide: bool,
    pub harm: Option<Severity>,
}

pub fn due_again(tries: u32, now_ms: u64) -> Option<u64> {
    let rest = RESTS_MS.get(tries.saturating_sub(1) as usize);
    let due = rest.map(|rest| now_ms.saturating_add(*rest));
    assert!(due.is_none_or(|due| due >= now_ms));
    assert_eq!(due.is_none(), tries as usize > RESTS_MS.len());
    due
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Known {
    pub open: u32,
    pub sources: u32,
    pub sentences: u32,
    pub fresh: u32,
}

pub fn is_due(known: &Known) -> bool {
    assert!(known.sources <= known.sentences);
    assert!(known.fresh <= known.sentences);
    let is_new = known.fresh.saturating_mul(FRESH_SHARE) >= known.sentences;
    known.open == 0 && known.sources > 1 && is_new
}

pub fn is_refused(end: Outcome, is_claimed: bool) -> bool {
    let is_refused = end == Outcome::Duplicate || is_claimed && is_miss(end);
    assert!(!is_refused || !is_real(end));
    is_refused
}

pub fn looked(end: Outcome, is_claimed: bool, tries: u32) -> Option<Outcome> {
    assert!(tries > 0);
    assert_ne!(end, Outcome::Ready);
    assert!(is_claimed || !is_real(end) && end != Outcome::Interrupted);
    if is_refused(end, is_claimed) {
        let is_withdrawn = end == Outcome::NoFinding;
        let end = if is_withdrawn { Outcome::Unproven } else { end };
        return (tries >= LOOKS_MAX).then_some(end);
    }
    let answer = if is_real(end) { Outcome::Written } else { end };
    assert!(answer != Outcome::NoFinding || !is_claimed);
    assert!(answer != Outcome::Written || end != Outcome::Interrupted);
    Some(answer)
}

pub fn line_up(mut waiting: Vec<Waiting>, taken: &[Kind]) -> Vec<Waiting> {
    let count = |rows: &[Waiting], place: usize| {
        let rows = rows.iter().filter(|row| row.kind as usize == place);
        rows.count()
    };
    let open = SEATS.iter().map(|(kind, seats, rest)| {
        let busy = taken.iter().filter(|busy| *busy == kind).count();
        busy < *seats && count(&waiting, *kind as usize + 1) < *rest
    });
    let open: Vec<_> = open.collect();
    let place = |row: &Waiting| SEATS.iter().position(|seat| seat.0 == row.kind);
    waiting.retain(|row| place(row).is_some_and(|place| open[place]));
    waiting.sort_unstable_by_key(|row| {
        let is_tried = row.tries > 0;
        let harm = (row.harm.is_some(), Reverse(row.harm));
        let order = (harm, is_tried, !row.is_wide, row.id);
        (place(row), !row.is_reported, order)
    });
    assert!(waiting.iter().all(|row| row.id > 0));
    assert!(waiting.is_sorted_by_key(place));
    waiting
}
