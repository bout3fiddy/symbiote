use crate::acceptance::sha as is_commit;
use crate::journal::WINDOW_MAX;
use crate::replay::{SKIP_MAX, Truth, is_transient};
use crate::{Base, Plan, Repo, Runtime, SOURCE_BYTES_MAX, Snapshot, now_ms};
use anyhow::Result;
use rusqlite::Connection;
use std::cmp::Reverse;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use symbiote_core::Claim;

const FIXES_MAX: usize = 3;
const DUE_TRY_MAX: usize = 32;
const _: () = {
    assert!(FIXES_MAX > 0);
    assert!(DUE_TRY_MAX > 0);
};

pub type Key = (u64, u64);

pub struct Blame {
    pub bug: u64,
    pub fix: u64,
    pub claim: Claim,
    pub plan: Plan,
    pub snapshot: Snapshot,
}

impl Blame {
    pub fn key(&self) -> Key {
        assert!(self.bug > 0);
        assert!(self.fix > 0);
        (self.bug, self.fix)
    }
}

struct BugRow {
    id: u64,
    target: String,
    base: Option<String>,
    runtime: Option<String>,
    claim: Option<String>,
}

struct FixRow {
    id: u64,
    sha: String,
}

struct LandedFix {
    id: u64,
    sha: String,
    branch: String,
    finished_ms: u64,
    target: Option<String>,
    is_primary: bool,
}

struct FixIndex {
    fixes: Vec<LandedFix>,
    by_file: BTreeMap<String, Vec<usize>>,
}

struct CommitGroup<'a> {
    sha: &'a str,
    commit_ms: u64,
    commit_id: u64,
    rank: (bool, bool, u64),
    fix_id: u64,
}

enum Prepared {
    Ready(Box<Blame>),
    Open(&'static str),
}

const BUGS_SQL: &str = "SELECT
        b.id,
        b.added_ms,
        r.record ->> '$.run.target',
        r.record ->> '$.run.base.branch',
        r.record -> '$.run.base',
        r.record -> '$.runtime',
        coalesce(
            l.body -> '$.step.repair.claim',
            l.body -> '$.step.verify.proof.claim',
            l.body -> '$.step.review.proof.claim'
        )
    FROM line l
    JOIN run r ON r.id = l.run
    JOIN line b ON b.id = r.record ->> '$.run.bug'
    WHERE l.state IN ('waiting', 'taken')
      AND (
          (l.kind = 'proof' AND json_type(l.body, '$.step.repair') IS NOT NULL)
          OR (l.kind = 'fix' AND l.run IS NOT NULL)
      )
      AND b.kind = 'bug'
      AND b.body ->> '$.update' IS NULL
      AND b.body ->> '$.undo' IS NULL
      AND r.record ->> '$.run.undo' IS NULL
      AND r.record ->> '$.run.target' IS NOT NULL
      AND r.record ->> '$.run.base.branch' IS NOT NULL
      AND coalesce(
          l.body ->> '$.step.repair.update',
          l.body ->> '$.step.verify.proof.update',
          l.body ->> '$.step.review.proof.update'
      ) IS NULL
      AND b.body ->> '$.claim.existing' IS NULL
      AND coalesce(
          l.body ->> '$.step.repair.claim.existing',
          l.body ->> '$.step.verify.proof.claim.existing',
          l.body ->> '$.step.review.proof.claim.existing'
      ) IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM blame bl WHERE bl.bug = b.id AND bl.seen = 'pass'
      )
    ORDER BY CASE coalesce(b.harm, 'medium')
            WHEN 'critical' THEN 0
            WHEN 'high' THEN 1
            WHEN 'medium' THEN 2
            ELSE 3
        END ASC,
        b.added_ms ASC,
        b.id ASC,
        l.id DESC";

const FIXES_SQL: &str = "SELECT
        id,
        coalesce(record ->> '$.delivery.merged', record ->> '$.run.proposal.commit'),
        record ->> '$.finished_ms',
        record ->> '$.run.base.branch',
        record ->> '$.run.target',
        record ->> '$.landed_under' IS NULL,
        record -> '$.changed'
    FROM run
    WHERE id > (SELECT coalesce(max(id), 0) - ?1 FROM run)
      AND record ->> '$.version' = 1
      AND record ->> '$.outcome' = 'landed'
      AND record ->> '$.run.undo' IS NULL
      AND coalesce(record ->> '$.feedback', '') <> 'false-positive'
      AND json_type(record, '$.finished_ms') = 'integer'
      AND json_type(record, '$.run.base.branch') = 'text'
      AND coalesce(
          record ->> '$.delivery.merged', record ->> '$.run.proposal.commit'
      ) IS NOT NULL
      AND json_type(record, '$.changed') = 'array'";

fn load_fixes(db: &Connection) -> Result<FixIndex> {
    assert!(db.is_autocommit());
    let mut query = db.prepare(FIXES_SQL)?;
    let mut rows = query.query([WINDOW_MAX])?;
    let mut fixes = Vec::new();
    let mut by_file = BTreeMap::<String, Vec<usize>>::new();
    while let Some(row) = rows.next()? {
        let id: u64 = row.get(0)?;
        assert!(id > 0);
        let changed_json: String = row.get(6)?;
        let changed: Vec<String> = serde_json::from_str(&changed_json).unwrap_or_default();
        if changed.is_empty() {
            continue;
        }
        let idx = fixes.len();
        fixes.push(LandedFix {
            id,
            sha: row.get(1)?,
            finished_ms: row.get(2)?,
            branch: row.get(3)?,
            target: row.get(4)?,
            is_primary: row.get(5)?,
        });
        let paths: BTreeSet<String> = changed.into_iter().collect();
        for path in paths {
            by_file.entry(path).or_default().push(idx);
        }
    }
    assert!(fixes.len() as u64 <= WINDOW_MAX);
    Ok(FixIndex { fixes, by_file })
}

fn load_tried(db: &Connection, min_fix: u64) -> Result<BTreeSet<Key>> {
    assert!(db.is_autocommit());
    assert!(min_fix > 0);
    let mut query = db.prepare("SELECT bug, fix FROM blame WHERE fix >= ?1")?;
    let mut rows = query.query([min_fix])?;
    let mut tried = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let key = (row.get::<_, u64>(0)?, row.get::<_, u64>(1)?);
        assert!(key.0 > 0 && key.1 >= min_fix);
        tried.insert(key);
    }
    Ok(tried)
}

fn match_fixes(
    (bug_id, added_ms, target, branch): (u64, u64, &str, &str),
    index: &FixIndex,
    tried: &BTreeSet<Key>,
    skip: &[Key],
) -> Vec<FixRow> {
    assert!(bug_id > 0 && !target.is_empty());
    let Some(ids) = index.by_file.get(target) else {
        return Vec::new();
    };
    let mut by_sha = BTreeMap::<&str, CommitGroup<'_>>::new();
    for &idx in ids {
        let fix = &index.fixes[idx];
        if fix.branch != branch || fix.finished_ms >= added_ms {
            continue;
        }
        let rank = (
            fix.target.as_deref() == Some(target),
            fix.is_primary,
            fix.id,
        );
        match by_sha.entry(fix.sha.as_str()) {
            Entry::Vacant(slot) => {
                slot.insert(CommitGroup {
                    sha: fix.sha.as_str(),
                    commit_ms: fix.finished_ms,
                    commit_id: fix.id,
                    rank,
                    fix_id: fix.id,
                });
            }
            Entry::Occupied(mut slot) => {
                let group = slot.get_mut();
                group.commit_ms = group.commit_ms.max(fix.finished_ms);
                group.commit_id = group.commit_id.max(fix.id);
                if rank > group.rank {
                    group.rank = rank;
                    group.fix_id = fix.id;
                }
            }
        }
    }
    let mut groups: Vec<_> = by_sha.into_values().collect();
    groups.sort_by_key(|group| Reverse((group.commit_ms, group.commit_id)));
    groups.truncate(FIXES_MAX);
    let due: Vec<FixRow> = groups
        .into_iter()
        .filter(|group| {
            !tried.contains(&(bug_id, group.fix_id)) && !skip.contains(&(bug_id, group.fix_id))
        })
        .map(|group| FixRow {
            id: group.fix_id,
            sha: group.sha.to_owned(),
        })
        .collect();
    assert!(due.len() <= FIXES_MAX);
    due
}

fn due_candidates(db: &Connection, skip: &[Key]) -> Result<Vec<(BugRow, Vec<FixRow>)>> {
    assert!(db.is_autocommit());
    assert!(skip.len() <= SKIP_MAX);
    let index = load_fixes(db)?;
    let Some(min_fix) = index.fixes.iter().map(|fix| fix.id).min() else {
        return Ok(Vec::new());
    };
    let tried = load_tried(db, min_fix)?;
    let mut query = db.prepare(BUGS_SQL)?;
    let mut rows = query.query([])?;
    let mut seen_bugs = BTreeSet::new();
    let mut due = Vec::new();
    let mut total_pairs = 0usize;
    while let Some(row) = rows.next()? {
        let bug_id: u64 = row.get(0)?;
        if !seen_bugs.insert(bug_id) {
            continue;
        }
        let added_ms: u64 = row.get(1)?;
        let target: String = row.get(2)?;
        let branch: String = row.get(3)?;
        let mut matched = match_fixes((bug_id, added_ms, &target, &branch), &index, &tried, skip);
        if matched.is_empty() {
            continue;
        }
        matched.truncate(DUE_TRY_MAX - total_pairs);
        total_pairs += matched.len();
        due.push((
            BugRow {
                id: bug_id,
                target,
                base: row.get(4)?,
                runtime: row.get(5)?,
                claim: row.get(6)?,
            },
            matched,
        ));
        if total_pairs >= DUE_TRY_MAX {
            break;
        }
    }
    assert!(total_pairs <= DUE_TRY_MAX);
    Ok(due)
}

fn parse_bug(bug: &BugRow) -> Option<(Base, Runtime, Claim)> {
    assert!(bug.id > 0);
    assert!(!bug.target.is_empty());
    let base: Base = serde_json::from_str(bug.base.as_deref()?).ok()?;
    let runtime: Runtime = serde_json::from_str(bug.runtime.as_deref()?).ok()?;
    let claim: Claim = serde_json::from_str(bug.claim.as_deref()?).ok()?;
    if claim.probe.trim().is_empty() || claim.existing.is_some() {
        return None;
    }
    Some((base, runtime, claim))
}

impl Repo {
    pub fn blame_due(&self, skip: &[Key]) -> Result<Option<Blame>> {
        assert!(self.state_dir.is_absolute());
        assert!(skip.len() <= SKIP_MAX);
        let Some(db) = self.store().saved()? else {
            return Ok(None);
        };
        let due = due_candidates(&db, skip)?;
        drop(db);
        let mut tried = 0usize;
        for (bug, fixes) in due {
            for fix in fixes {
                tried += 1;
                assert!(tried <= DUE_TRY_MAX);
                match self.prepare_blame(&bug, &fix)? {
                    Prepared::Ready(blame) => return Ok(Some(*blame)),
                    Prepared::Open(why) => self.blamed_open((bug.id, fix.id), why)?,
                }
            }
        }
        Ok(None)
    }

    fn prepare_blame(&self, bug: &BugRow, fix: &FixRow) -> Result<Prepared> {
        assert!(bug.id > 0 && fix.id > 0);
        let Some((base, runtime, claim)) = parse_bug(bug) else {
            return Ok(Prepared::Open("gone"));
        };
        if !is_commit(&base.head) || !is_commit(&fix.sha) || !self.has(&fix.sha, &base.head) {
            return Ok(Prepared::Open("apart"));
        }
        let built = (|| -> Result<(Plan, Snapshot)> {
            let found = self.discover_base(base.clone(), Some(runtime))?;
            let plan = self.plan_for_target(found, runtime, &bug.target, None, None)?;
            let snapshot = self.snapshot(&plan)?;
            Ok((plan, snapshot))
        })();
        let (plan, snapshot) = match built {
            Ok(built) => built,
            Err(error) if is_transient(&error) => return Err(error),
            Err(_) => return Ok(Prepared::Open("plan")),
        };
        assert_eq!(plan.base, base);
        assert_eq!(plan.target, bug.target);
        let touched = self.touched(&fix.sha);
        let sources: Vec<&str> = touched
            .split_terminator('\0')
            .filter(|path| !path.is_empty() && !plan.recipe.is_test(path))
            .collect();
        if sources.is_empty() {
            return Ok(Prepared::Open("tests"));
        }
        let commits = (plan.base.head.as_str(), fix.sha.as_str());
        let reverted = self.undo(snapshot.path(), commits, &sources);
        if !reverted || !snapshot.path().join(&plan.target).is_file() {
            return Ok(Prepared::Open("moved"));
        }
        Ok(Prepared::Ready(Box::new(Blame {
            bug: bug.id,
            fix: fix.id,
            claim,
            plan,
            snapshot,
        })))
    }

    fn undo(&self, root: &Path, (head, fix): (&str, &str), sources: &[&str]) -> bool {
        assert!(is_commit(head));
        assert!(is_commit(fix));
        assert!(!sources.is_empty());
        if crate::simulator::revert(self, root, fix, sources) {
            return true;
        }
        let parent = format!("{fix}^");
        let merge = |path: &&str| {
            if !root.join(path).is_file() {
                return None;
            }
            let sides = [head, fix, parent.as_str()];
            let [ours, base, theirs] = sides.map(|at| format!("{at}:{path}"));
            let args = ["merge-file", "-p", "--object-id", &ours, &base, &theirs];
            self.bytes(&args, vec![], SOURCE_BYTES_MAX).ok()
        };
        let merged: Option<Vec<_>> = sources.iter().map(merge).collect();
        merged.is_some_and(|files| {
            let mut pairs = sources.iter().zip(files);
            pairs.all(|(path, body)| std::fs::write(root.join(path), body).is_ok())
        })
    }

    pub fn blamed(&self, blame: &Blame, seen: Truth, why: Option<&'static str>) -> Result<()> {
        assert!(blame.bug > 0 && blame.fix > 0);
        assert_eq!(seen == Truth::Open, why.is_some());
        self.settle_blame(blame.key(), seen, why)
    }

    pub fn blamed_open(&self, key: Key, why: &'static str) -> Result<()> {
        assert!(key.0 > 0 && key.1 > 0);
        assert!(!why.is_empty() && why.is_ascii());
        self.settle_blame(key, Truth::Open, Some(why))
    }

    fn settle_blame(&self, (bug, fix): Key, seen: Truth, why: Option<&'static str>) -> Result<()> {
        assert!(bug > 0 && fix > 0);
        assert_eq!(seen == Truth::Open, why.is_some());
        let done_ms = now_ms()?;
        assert!(done_ms > 0);
        self.change(|db| {
            let changed = db.execute(
                "INSERT OR IGNORE INTO blame (bug, fix, seen, why, done_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                (bug, fix, seen.as_str(), why, done_ms),
            )?;
            assert!(changed <= 1);
            Ok(())
        })
    }
}
