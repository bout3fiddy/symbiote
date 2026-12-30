use crate::{Candidate, Edit, FileEdit, Proof, Severity, Step};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeSet;

pub const FIXES_PER_FILE_MAX: usize = 16;
pub const LISTED_MAX: usize = 3;
const MINUTE_MS: u64 = 60_000;
const _: () = assert!(LISTED_MAX > 1);
const _: () = assert!(FIXES_PER_FILE_MAX > 1);

pub const fn room(one: usize, bugs: usize) -> usize {
    assert!(one > 0);
    assert!(bugs > 0 && bugs <= LISTED_MAX);
    one * bugs
}

impl Severity {
    pub const fn wait_ms(self) -> u64 {
        match self {
            Self::Low | Self::Medium => 60 * MINUTE_MS,
            Self::High => 30 * MINUTE_MS,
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
    pub since_ms: u64,
    pub is_urgent: bool,
    pub is_asked: bool,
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

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Tie {
    Alone,
    File,
    Rule,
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
    fn leaves_ms(&self) -> u64 {
        assert!(self.run > 0);
        assert!(!self.target.is_empty());
        self.since_ms.saturating_add(self.harm.wait_ms())
    }

    pub fn matches(&self, other: &Self) -> bool {
        assert!(self.run > 0);
        assert!(other.run > 0);
        let same_rule = self.rule.is_some() && self.rule == other.rule;
        self.run != other.run
            && !other.is_urgent
            && self.scope == other.scope
            && (self.target == other.target || same_rule && self.folder() == other.folder())
    }

    pub fn waits(&self, rows: &[Self], coming: &[Self], now_ms: u64) -> bool {
        assert!(!rows.is_empty());
        assert!(self.bug > 0);
        if coming.is_empty() {
            return false;
        }
        let runs = pile(rows, self.run);
        let joins = |row: &Self| coming.iter().any(|other| row.matches(other));
        rows.iter().any(|row| runs.contains(&row.run) && joins(row))
            && Left::of(rows, &runs, now_ms).why == Why::Early
    }

    fn folder(&self) -> Option<&str> {
        let folder = self.target.rsplit_once('/').map(|(folder, _)| folder);
        assert!(!self.target.is_empty());
        assert!(folder.is_none_or(|folder| folder.len() < self.target.len()));
        folder
    }
}

impl Pile {
    fn of(bugs: Vec<Collected>, coming: &[Collected], now_ms: u64) -> Self {
        assert!(!bugs.is_empty() && bugs.len() <= LISTED_MAX);
        let runs: Vec<_> = bugs.iter().map(|bug| bug.run).collect();
        let why = Left::of(&bugs, &runs, now_ms).why;
        let waits = bugs[0].waits(&bugs, coming, now_ms);
        let due = bugs.iter().map(Collected::leaves_ms).min();
        let across = bugs.iter().find(|bug| bug.target != bugs[0].target);
        let tie = match (bugs.len(), across) {
            (1, _) => Tie::Alone,
            (_, None) => Tie::File,
            _ => Tie::Rule,
        };
        let rule = across.unwrap_or(&bugs[0]).rule;
        assert!(tie != Tie::Rule || rule.is_some());
        Self {
            tie,
            rule,
            why,
            leaves_ms: due.filter(|_| waits).unwrap_or(now_ms),
            bugs,
        }
    }

    pub fn all(mut rows: Vec<Collected>, coming: &[Collected], now_ms: u64) -> Vec<Self> {
        let mut firsts: Vec<_> = rows
            .iter()
            .map(|row| (row.waits(&rows, coming, now_ms), row.leaves_ms(), row.run))
            .collect();
        firsts.sort_unstable();
        let count = rows.len();
        let mut piles = vec![];
        for (.., first) in firsts {
            if !rows.iter().any(|row| row.run == first) {
                continue;
            }
            let own = pile(&rows, first).into_iter().filter_map(|run| {
                let at = rows.iter().position(|row| row.run == run)?;
                Some(rows.remove(at))
            });
            let own = own.collect();
            piles.push(Self::of(own, coming, now_ms));
        }
        assert!(rows.is_empty());
        assert_eq!(
            piles.iter().map(|pile| pile.bugs.len()).sum::<usize>(),
            count
        );
        piles
    }
}

pub fn pile(rows: &[Collected], first: u64) -> Vec<u64> {
    assert!(first > 0);
    let own = rows.iter().find(|row| row.run == first);
    let Some(own) = own.filter(|own| !own.is_urgent) else {
        return vec![first];
    };
    let mut others: Vec<_> = rows.iter().filter(|row| own.matches(row)).collect();
    let order = |row: &&Collected| {
        (
            row.target != own.target,
            Reverse(row.harm),
            row.since_ms,
            row.run,
        )
    };
    others.sort_by_key(order);
    if let [second] = others.as_slice() {
        let more = rows
            .iter()
            .filter(|row| row.run != first && second.matches(row));
        if let Some(third) = more.min_by_key(order) {
            assert!(!own.matches(third));
            assert_ne!(second.run, third.run);
            others.push(third);
        }
    }
    let runs = [first].into_iter().chain(others.iter().map(|row| row.run));
    let runs: Vec<_> = runs.take(LISTED_MAX).collect();
    assert!(!runs.is_empty() && runs.len() <= LISTED_MAX);
    assert_eq!(runs[0], first);
    assert!(runs[1..].iter().all(|run| *run != first));
    runs
}

impl Left {
    pub fn of(rows: &[Collected], runs: &[u64], now_ms: u64) -> Self {
        let own: Vec<_> = rows.iter().filter(|row| runs.contains(&row.run)).collect();
        assert!(!own.is_empty() && own.len() <= LISTED_MAX);
        assert_eq!(own.len(), runs.len());
        let is_due = |row: &&Collected| now_ms >= row.leaves_ms();
        let why = match () {
            () if own.iter().any(|row| row.is_urgent) => Why::Urgent,
            () if own.len() == LISTED_MAX => Why::Full,
            () if own.iter().any(|row| row.is_asked) => Why::Asked,
            () if own.iter().any(is_due) => Why::Due,
            () => Why::Early,
        };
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

    fn without(&self, refused: &[usize]) -> Option<Self> {
        let (gone, kept): (Vec<_>, Vec<_>) =
            (0..self.parts.len()).partition(|nr| refused.contains(nr));
        let pieces = |nrs: &[usize]| -> BTreeSet<usize> {
            let parts = nrs.iter().map(|nr| &self.parts[*nr]);
            parts.flat_map(|part| &part.pieces).copied().collect()
        };
        let (gone, own) = (pieces(&gone), pieces(&kept));
        if own.is_empty() || !own.is_disjoint(&gone) {
            return None;
        }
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
        let own = self.part(&others).filter(|_| !others.is_empty());
        let whole = || {
            let mut edit = self.edit.clone();
            edit.parts = edit.parts.into_iter().skip(nr).take(1).collect();
            if !edit.parts.is_empty() {
                edit.lead();
            }
            edit
        };
        let edit = own.map_or_else(whole, |own| own.edit);
        assert!(edit.parts.is_empty());
        let proof = self.proof.without(&others);
        Self {
            proof: proof.expect("a bug of this list"),
            edit,
        }
    }
}
