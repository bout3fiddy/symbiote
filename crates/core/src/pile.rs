use crate::{Candidate, Edit, FileEdit, Proof, Reply, Severity, Step};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

pub const LISTED_MAX: usize = 8;
const MINUTE_MS: u64 = 60_000;
const _: () = assert!(LISTED_MAX > 1);

pub const fn room(one: usize, bugs: usize) -> usize {
    assert!(one > 0);
    assert!(bugs > 0 && bugs <= LISTED_MAX);
    one * bugs
}

const HIGH_WAIT_MS: u64 = 5 * MINUTE_MS;
const ORDINARY_WAIT_MS: u64 = 60 * MINUTE_MS;
const _: () = assert!(Severity::High.wait_ms() > 0);
const _: () = assert!(Severity::High.wait_ms() < Severity::Medium.wait_ms());

impl Severity {
    pub const fn wait_ms(self) -> u64 {
        const {
            assert!(HIGH_WAIT_MS > 0);
            assert!(HIGH_WAIT_MS < ORDINARY_WAIT_MS);
        }
        match self {
            Self::Low | Self::Medium => ORDINARY_WAIT_MS,
            Self::High => HIGH_WAIT_MS,
            Self::Critical => 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    pub run: u64,
    pub target: String,
    pub proof: Proof,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub pieces: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariant: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Collected {
    pub bug: u64,
    pub run: u64,
    pub scope: String,
    pub target: String,
    pub rule: Option<u64>,
    pub harm: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest_until_ms: Option<u64>,
    pub since_ms: u64,
    pub is_urgent: bool,
    #[serde(default)]
    pub is_asked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplied: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Urgent,
    Full,
    Asked,
    Due,
    Early,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Left {
    pub why: Why,
    pub waited: Vec<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Tie {
    Alone,
    File,
    Rule,
    Folder,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Pile {
    pub tie: Tie,
    pub rule: Option<u64>,
    pub why: Why,
    pub leaves_ms: u64,
    pub bugs: Vec<Collected>,
}

impl Collected {
    fn order(&self) -> (Reverse<Severity>, bool) {
        self.harm.repair_order(self.rest_until_ms)
    }

    fn leaves_ms(&self) -> u64 {
        assert!(self.run > 0);
        assert!(!self.target.is_empty());
        self.since_ms.saturating_add(self.harm.wait_ms())
    }

    fn tie(&self, other: &Self) -> Tie {
        assert!(self.run > 0);
        assert!(other.run > 0);
        let is_apart = self.run == other.run || self.scope != other.scope;
        if is_apart || self.goes_alone() || other.goes_alone() {
            return Tie::Alone;
        }
        match () {
            () if self.target == other.target => Tie::File,
            () if self.rule.is_some() && self.rule == other.rule => Tie::Rule,
            () if self.folder() == other.folder() => Tie::Folder,
            () => Tie::Alone,
        }
    }

    fn goes_alone(&self) -> bool {
        assert!(self.run > 0);
        assert!(self.bug > 0);
        self.supplied.is_some() || self.is_urgent || self.harm == Severity::Critical
    }

    fn folder(&self) -> Option<&str> {
        let folder = self.target.rsplit_once('/').map(|(folder, _)| folder);
        assert!(!self.target.is_empty());
        assert!(folder.is_none_or(|folder| folder.len() < self.target.len()));
        folder
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "tie", content = "key", rename_all = "snake_case")]
pub enum PileKey {
    Alone(String),
    File(String),
    Rule(u64),
    Folder(String),
}

impl PileKey {
    pub fn includes(&self, row: &Collected) -> bool {
        assert!(row.run > 0);
        assert!(row.bug > 0);
        let is_same = match self {
            Self::Alone(_) => false,
            Self::File(path) => *path == row.target,
            Self::Rule(id) => Some(*id) == row.rule,
            Self::Folder(path) => *path == row.folder().unwrap_or("."),
        };
        is_same && !row.goes_alone()
    }
}

impl Pile {
    pub fn key(&self) -> PileKey {
        let first = &self.bugs[0];
        assert!(!first.target.is_empty());
        assert!(self.tie != Tie::Alone || self.bugs.len() == 1);
        match self.tie {
            Tie::Alone => PileKey::Alone(first.target.clone()),
            Tie::File => PileKey::File(first.target.clone()),
            Tie::Rule => PileKey::Rule(self.rule.expect("a common rule")),
            Tie::Folder => PileKey::Folder(first.folder().unwrap_or(".").into()),
        }
    }

    pub fn repair_due_ms(&self) -> u64 {
        assert!(!self.bugs.is_empty());
        let lead = &self.bugs[0];
        assert!(lead.run > 0);
        if self.why != Why::Early || lead.supplied.is_some() {
            return 0;
        }
        if self.bugs.len() == 1 && lead.harm != Severity::High {
            return u64::MAX;
        }
        self.leaves_ms
    }

    pub fn all(rows: Vec<Collected>, now_ms: u64) -> Vec<Self> {
        let mut firsts: Vec<_> = rows
            .iter()
            .map(|row| (row.order(), row.leaves_ms(), row.run))
            .collect();
        firsts.sort_unstable();
        let count = rows.len();
        let mut rows: BTreeMap<_, _> = rows.into_iter().map(|row| (row.run, row)).collect();
        let mut piles = vec![];
        for (_, _, first) in firsts {
            let Some(lead) = rows.remove(&first) else {
                continue;
            };
            let rest = tied(&lead, rows.values());
            let mut bugs = vec![lead];
            bugs.extend(
                rest.into_iter()
                    .map(|run| rows.remove(&run).expect("a waiting bug")),
            );
            let tie = bugs
                .iter()
                .map(|bug| bugs[0].tie(bug))
                .max()
                .expect("a lead");
            let different = bugs.iter().any(|bug| bug.rule != bugs[0].rule);
            let tie = if different && tie == Tie::Rule {
                Tie::Folder
            } else {
                tie
            };
            let rule = bugs[0].rule.filter(|_| tie != Tie::Folder);
            let why = Why::of(&bugs, now_ms);
            let leaves_ms = match why {
                Why::Early => bugs.iter().map(Collected::leaves_ms).min().expect("a lead"),
                _ => now_ms,
            };
            piles.push(Self {
                tie,
                rule,
                why,
                leaves_ms,
                bugs,
            });
        }
        assert!(rows.is_empty());
        assert_eq!(
            piles.iter().map(|pile| pile.bugs.len()).sum::<usize>(),
            count
        );
        piles
    }
}

fn tied<'a>(own: &Collected, rows: impl Iterator<Item = &'a Collected>) -> Vec<u64> {
    let mut files = BTreeMap::new();
    let mut others = vec![];
    for row in rows {
        let tie = own.tie(row);
        if tie != Tie::Alone {
            let rank = (tie, row.order(), row.since_ms, row.run);
            let best = files.entry(&row.target).or_insert(rank);
            *best = rank.min(*best);
            others.push((rank, row));
        }
    }
    assert!(files.len() <= others.len());
    others.sort_unstable_by_key(|(rank, row)| (rank.0, files[&row.target], *rank));
    assert!(others.iter().all(|(rank, _)| rank.3 != own.run));
    others.into_iter().map(|(rank, _)| rank.3).collect()
}

pub fn chunk(rows: &[Collected], first: u64) -> Vec<u64> {
    assert!(first > 0);
    let Some(own) = rows.iter().find(|row| row.run == first) else {
        return vec![first];
    };
    let rest = tied(own, rows.iter());
    let runs = [first].into_iter().chain(rest).take(LISTED_MAX);
    let runs = Vec::from_iter(runs);
    assert!(runs.len() <= LISTED_MAX);
    assert!(runs[1..].iter().all(|run| *run != first));
    assert_eq!(runs[0], first);
    runs
}

pub fn chunks(rows: Vec<Collected>, now_ms: u64) -> Vec<Vec<u64>> {
    let count = rows.len();
    let mut chunks = vec![];
    for pile in Pile::all(rows, now_ms) {
        let mut left = pile.bugs;
        while let Some(first) = left.first() {
            let runs = chunk(&left, first.run);
            left.retain(|row| !runs.contains(&row.run));
            chunks.push(runs);
        }
    }
    assert!(chunks.iter().all(|runs| !runs.is_empty()));
    assert_eq!(chunks.iter().map(Vec::len).sum::<usize>(), count);
    chunks
}

impl Why {
    fn of(own: &[Collected], now_ms: u64) -> Self {
        assert!(!own.is_empty());
        assert!(now_ms > 0);
        match () {
            () if own.len() == 1 && (own[0].is_urgent || own[0].harm == Severity::Critical) => {
                Why::Urgent
            }
            () if own.iter().any(Collected::goes_alone) => Why::Early,
            () if own.len() == 1 => {
                if own[0].harm == Severity::High && now_ms >= own[0].leaves_ms() {
                    Why::Due
                } else {
                    Why::Early
                }
            }
            () if own.len() >= LISTED_MAX => Why::Full,
            () if own.iter().any(|row| row.is_asked) => Why::Asked,
            () if own.iter().any(|row| now_ms >= row.leaves_ms()) => Why::Due,
            () => Why::Early,
        }
    }
}

pub fn is_failed_verify(step: &Step, reply: &Reply) -> bool {
    let failed = matches!(
        (step, reply),
        (Step::Verify(_), Reply::Verify { .. }) if reply.repair_failed()
    );
    assert!(!failed || matches!(step, Step::Verify(_)));
    assert!(!failed || reply.repair_failed());
    failed
}

pub fn refreshes_proof(failed_verify: bool, next: &Step, is_urgent: bool) -> bool {
    assert!(!failed_verify || !next.is_front());
    let Step::Repair(proof) = next else {
        return false;
    };
    let harm = proof.claim.severity.unwrap_or_default();
    let refresh = failed_verify
        && !is_urgent
        && proof.update.is_none()
        && harm == Severity::High
        && proof.rest.is_empty();
    assert!(!refresh || next.severity() == Severity::High);
    refresh
}

impl Left {
    pub fn of(rows: &[Collected], runs: &[u64], now_ms: u64) -> Self {
        let own: Vec<_> = rows
            .iter()
            .filter(|row| runs.contains(&row.run))
            .cloned()
            .collect();
        assert!(!own.is_empty() && own.len() <= LISTED_MAX);
        assert_eq!(own.len(), runs.len());
        let why = Why::of(&own, now_ms);
        let waited = own.iter();
        let waited = waited.map(|row| (row.run, now_ms.saturating_sub(row.since_ms)));
        Self {
            why,
            waited: waited.collect(),
        }
    }
}

fn blocks(edit: &FileEdit, tests: &[&String]) -> Option<Vec<FileEdit>> {
    let body = edit.after.strip_suffix(&*edit.before)?;
    let start = |test: &&String| {
        let at = body.find(test.as_str())?;
        Some(body[..at].rfind("\n\n").map_or(0, |at| at + 2))
    };
    let starts: Vec<_> = tests.iter().map(start).collect::<Option<_>>()?;
    if starts.is_empty() || !starts.is_sorted_by(|one, next| one < next) {
        return None;
    }
    let ends = starts[1..].iter().copied().chain([body.len()]);
    let spans = [(0, starts[0])]
        .into_iter()
        .chain(starts.iter().copied().zip(ends));
    let edits = spans.map(|(from, to)| FileEdit {
        path: edit.path.clone(),
        before: edit.before.clone(),
        after: format!("{}{}", &body[from..to], edit.before),
    });
    let edits: Vec<_> = edits.collect();
    assert_eq!(edits.len(), tests.len() + 1);
    Some(edits)
}

impl Proof {
    pub fn is_plain(&self) -> bool {
        assert!(!self.failure.is_empty());
        assert!(self.rest.len() < LISTED_MAX);
        self.update.is_none() && self.claim.existing.is_none()
    }

    pub fn alone(&self) -> Self {
        assert!(!self.failure.is_empty());
        let own = Self {
            rest: vec![],
            ..self.clone()
        };
        assert_eq!(own.claim, self.claim);
        own
    }

    pub fn without(&self, refused: &[usize]) -> Option<Self> {
        assert!(refused.iter().all(|nr| *nr <= self.rest.len()));
        let is_kept = |nr: usize| !refused.contains(&nr);
        let rest = self.rest.iter().zip(1..).filter(|(_, nr)| is_kept(*nr));
        let mut rest = rest.map(|(one, _)| one.clone());
        let mut left = match is_kept(0) {
            true => self.alone(),
            false => rest.next()?.proof,
        };
        assert!(left.rest.is_empty());
        left.rest = rest.collect();
        Some(left)
    }
}

impl Edit {
    pub fn bugs(&self) -> usize {
        let bugs = self.parts.len().max(1);
        assert!(bugs <= LISTED_MAX);
        bugs
    }

    pub fn lead(&mut self) {
        assert!((1..=LISTED_MAX).contains(&self.parts.len()));
        let first = &self.parts[0];
        self.test.clone_from(&first.test);
        self.invariant.clone_from(&first.invariant);
        if self.parts.len() == 1 {
            self.parts.clear();
        }
        assert!(self.parts.len() != 1);
    }

    pub fn is_split(&self, bugs: usize) -> bool {
        assert!((1..=LISTED_MAX).contains(&bugs));
        let pieces = self.parts.iter().flat_map(|part| &part.pieces);
        let pieces: BTreeSet<_> = pieces.copied().collect();
        let is_whole = pieces.into_iter().eq(0..self.edits.len());
        let has_piece = |part: &Part| !part.pieces.is_empty();
        assert!(!is_whole || !self.edits.is_empty());
        self.parts.len() == bugs && is_whole && self.parts.iter().all(has_piece)
    }

    pub fn is_tested(&self) -> bool {
        let tests = self.tests();
        assert!(!tests.is_empty());
        assert_eq!(tests.len(), self.bugs());
        tests.iter().all(|test| !test.is_empty())
    }

    pub fn tests(&self) -> Vec<&str> {
        let name = |test: &Option<String>| test.is_some();
        let own = self.parts.iter().map(|part| &part.test);
        let tests: Vec<_> = match self.parts.is_empty() {
            true => vec![&self.test],
            false => own.collect(),
        };
        assert!(!tests.is_empty());
        assert!(tests[0] == &self.test || !name(&self.test));
        let tests = tests.into_iter();
        tests.map(|test| test.as_deref().unwrap_or("")).collect()
    }

    pub fn by_test(mut self) -> Self {
        let count = self.edits.len();
        for at in (0..count).rev() {
            let sharing = self.parts.iter().filter(|part| part.pieces.contains(&at));
            let mut tests: Vec<_> = sharing.filter_map(|part| part.test.clone()).collect();
            let place = |test: &String| self.edits[at].after.find(test.as_str());
            tests.sort_by_key(place);
            let shared =
                (tests.len() > 1).then(|| blocks(&self.edits[at], &Vec::from_iter(&tests)));
            let Some(new) = shared.flatten() else {
                continue;
            };
            let more = new.len() - 1;
            self.edits.splice(at..=at, new);
            for part in &mut self.parts {
                let own = tests
                    .iter()
                    .position(|test| part.test.as_ref() == Some(test));
                for piece in &mut part.pieces {
                    *piece = match (*piece).cmp(&at) {
                        std::cmp::Ordering::Less => *piece,
                        std::cmp::Ordering::Equal => at + own.map_or(0, |own| own + 1),
                        std::cmp::Ordering::Greater => *piece + more,
                    };
                }
            }
        }
        let is_blank = |edit: &FileEdit| edit.after.trim() == edit.before.trim();
        assert!(self.edits.len() >= count);
        for at in (0..self.edits.len()).rev() {
            let is_used = |part: &Part| part.pieces.contains(&at);
            if is_blank(&self.edits[at]) && !self.parts.iter().any(is_used) {
                self.drop_piece(at);
            }
        }
        assert!(!self.edits.is_empty());
        self
    }

    fn drop_piece(&mut self, at: usize) {
        assert!(at < self.edits.len());
        self.edits.remove(at);
        for part in &mut self.parts {
            part.pieces.retain(|piece| *piece != at);
            for piece in part.pieces.iter_mut().filter(|piece| **piece > at) {
                *piece -= 1;
            }
        }
        let mut pieces = self.parts.iter().flat_map(|part| &part.pieces);
        assert!(pieces.all(|piece| *piece < self.edits.len()));
    }

    pub fn shares_piece(&self, refused: &[usize]) -> bool {
        assert!(!refused.is_empty());
        assert!(refused.iter().all(|nr| *nr < self.parts.len()));
        let gone = refused.iter().flat_map(|nr| &self.parts[*nr].pieces);
        let gone = BTreeSet::from_iter(gone.copied());
        let kept = self
            .parts
            .iter()
            .enumerate()
            .filter(|(nr, _)| !refused.contains(nr));
        kept.flat_map(|(_, part)| &part.pieces)
            .any(|p| gone.contains(p))
    }

    fn without(&self, refused: &[usize]) -> Option<Self> {
        let (gone, kept): (Vec<_>, Vec<_>) =
            (0..self.parts.len()).partition(|nr| refused.contains(nr));
        let pieces = |nrs: &[usize]| -> BTreeSet<usize> {
            let parts = nrs.iter().map(|nr| &self.parts[*nr]);
            parts.flat_map(|part| &part.pieces).copied().collect()
        };
        let (gone, own) = (pieces(&gone), pieces(&kept));
        if own.is_empty() {
            return None;
        }
        let gone: Vec<_> = gone.difference(&own).copied().collect();
        let mut left = self.clone();
        left.parts = kept.iter().map(|nr| self.parts[*nr].clone()).collect();
        gone.iter().rev().for_each(|at| left.drop_piece(*at));
        left.lead();
        assert_eq!(left.edits.len() + gone.len(), self.edits.len());
        assert!(!left.edits.is_empty());
        Some(left)
    }
}

impl Candidate {
    pub fn part(&self, refused: &[usize]) -> Option<Self> {
        assert!(!refused.is_empty());
        let proof = self.proof.without(refused)?;
        assert!(proof.rest.len() < self.proof.rest.len());
        Some(Self {
            proof,
            edit: self.edit.without(refused)?,
        })
    }

    pub(crate) fn without(&self, refused: &[usize], fits: bool) -> Step {
        assert!(!self.proof.rest.is_empty());
        let part = self.part(refused).filter(|_| fits);
        let proof = self.proof.without(refused).map(Step::Repair);
        assert!(part.is_none() || proof.is_some());
        let next = part.map(Step::Verify).or(proof);
        next.unwrap_or(Step::Stop(crate::Outcome::Rejected))
    }

    pub fn of(&self, nr: usize) -> Self {
        let others: Vec<_> = (0..=self.proof.rest.len()).filter(|at| *at != nr).collect();
        assert_eq!(others.len(), self.proof.rest.len());
        let proof = self.proof.without(&others).expect("a bug of this list");
        let edit = self.edit.without(&others).unwrap_or_else(|| {
            let mut edit = self.edit.clone();
            edit.parts = edit.parts.into_iter().skip(nr).take(1).collect();
            if !edit.parts.is_empty() {
                edit.lead();
            }
            edit
        });
        assert!(edit.parts.is_empty());
        Self { proof, edit }
    }
}
