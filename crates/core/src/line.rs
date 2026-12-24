use crate::Severity;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

pub const TRIES_MAX: u32 = 3;
const FILES_MAX: usize = 40;
const SEATS: [(Kind, usize); 8] = [
    (Kind::Approval, usize::MAX),
    (Kind::Fix, usize::MAX),
    (Kind::Proof, usize::MAX),
    (Kind::Bug, usize::MAX),
    (Kind::Invariant, 2),
    (Kind::Behaviour, 2),
    (Kind::Project, 2),
    (Kind::Files, usize::MAX),
];
const _: () = {
    assert!(TRIES_MAX > 1);
    assert!(FILES_MAX > crate::schedule::WORKERS_MAX);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    pub tries: u32,
    pub is_reported: bool,
    pub harm: Option<Severity>,
}

pub fn line_up(mut waiting: Vec<Waiting>, taken: &[Kind]) -> Vec<Waiting> {
    let files = waiting.iter().filter(|row| row.kind == Kind::Files);
    let is_full = files.count() >= FILES_MAX;
    let place = |kind| SEATS.iter().position(|seat| seat.0 == kind);
    let is_free = |kind| {
        let busy = taken.iter().filter(|busy| **busy == kind).count();
        let has_seat = place(kind).is_some_and(|place| busy < SEATS[place].1);
        has_seat && !(is_full && kind == Kind::Invariant)
    };
    waiting.retain(|row| is_free(row.kind));
    waiting.sort_unstable_by_key(|row| {
        let is_tried = row.tries > 0;
        let step = (place(row.kind), !row.is_reported);
        (step, Reverse(row.harm), is_tried, row.id)
    });
    assert!(waiting.iter().all(|row| row.id > 0));
    assert!(waiting.is_sorted_by_key(|row| place(row.kind)));
    waiting
}
