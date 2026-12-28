use crate::map::{FIRST_USES, SECOND_USES, Ties, pair};
use crate::measure::{Function, family, measure};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_engine::{Inventory, Repo};

const FILES_MAX: usize = 4096;
const TREE_BYTES_MAX: usize = 64 * 1024 * 1024;
const LOG_BYTES_MAX: usize = 256 * 1024 * 1024;
const DAYS_MAX: usize = 2000;
const TOGETHER_MAX: usize = 12;
const MONTH_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const EDITED_MS: u64 = 8 * 24 * 60 * 60 * 1000;
const FIXES: [&str; 7] = ["fix", "repair", "bug", "broke", "crash", "correct", "mend"];
const _: () = {
    assert!(TREE_BYTES_MAX < LOG_BYTES_MAX);
    assert!(FILES_MAX > 0);
    assert!(DAYS_MAX > 365);
};

#[derive(Clone, Debug, Default, Serialize)]
pub struct File {
    pub path: String,
    pub lines: u32,
    pub branches: u32,
    pub hardest: Option<Function>,
    pub month: u32,
    pub edits: u32,
    pub fixes: u32,
    pub edited: Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Day {
    pub day: String,
    pub code: i64,
    pub tests: i64,
    pub commits: u32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Code {
    pub head: String,
    pub files: Vec<File>,
    pub days: Vec<Day>,
    #[serde(skip)]
    pub ties: Ties,
}

struct Scope {
    files: BTreeSet<String>,
    left_out: BTreeSet<String>,
    folders: BTreeSet<String>,
}

fn folder(path: &str) -> &str {
    assert!(!path.is_empty());
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    assert!(folder.len() < path.len());
    folder
}

impl Scope {
    fn read(repo: &Repo) -> Result<Self> {
        let found = repo.discover(None)?;
        let mut files = BTreeSet::new();
        let mut left_out = BTreeSet::new();
        for choice in &found.choices {
            for (path, reason) in found.path_scope(choice.runtime) {
                if reason == "eligible" && is_source(path) && !is_test(path) {
                    files.insert(path.to_owned());
                } else {
                    left_out.insert(path.to_owned());
                }
            }
        }
        left_out.retain(|path| !files.contains(path));
        let folders = files.iter().map(|path| folder(path).to_owned()).collect();
        assert!(files.iter().all(|path| !path.is_empty()));
        assert!(files.is_disjoint(&left_out));
        Ok(Self {
            files,
            left_out,
            folders,
        })
    }

    fn counts(&self, path: &str) -> bool {
        assert!(!path.is_empty());
        assert!(self.folders.len() <= self.files.len());
        let gone = !self.files.contains(path) && !self.left_out.contains(path);
        let inside = self.folders.contains(folder(path));
        is_source(path) && inside && (gone || is_test(path) || self.files.contains(path))
    }
}

pub fn is_test(path: &str) -> bool {
    assert!(!path.is_empty());
    let name = path.rsplit('/').next().unwrap_or(path);
    assert!(!name.contains('/'));
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    name.contains(".test.")
        || name.contains(".spec.")
        || name.contains(".e2e.")
        || stem.ends_with("_test")
        || stem.starts_with("test_")
        || path.split('/').any(|part| matches!(part, "tests" | "test"))
}

pub fn is_source(path: &str) -> bool {
    assert!(!path.is_empty());
    let odd = path.ends_with(".d.ts")
        || path.contains(".min.")
        || path.split('/').any(|part| {
            matches!(
                part,
                "node_modules" | "vendor" | "dist" | "target" | "build"
            )
        });
    let kept = family(path).is_some() && !odd;
    assert!(!kept || path.contains('.'));
    kept
}

pub fn fixes_something(subject: &str) -> bool {
    let words = subject.to_ascii_lowercase();
    assert_eq!(words.len(), subject.len());
    let found = words
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|word| FIXES.iter().any(|fix| word.starts_with(fix)));
    assert!(!found || !words.is_empty());
    found
}

pub fn blobs(repo: &Repo, ids: &[String]) -> Result<Vec<Vec<u8>>> {
    ensure!(ids.len() <= FILES_MAX, "too many files to read at once");
    let input = ids.join("\n") + "\n";
    let bytes = repo.bytes(&["cat-file", "--batch"], input.into_bytes(), LOG_BYTES_MAX)?;
    let mut out = Vec::with_capacity(ids.len());
    let mut at = 0;
    for id in ids {
        let long = bytes[at..]
            .iter()
            .position(|b| *b == b'\n')
            .context("cut object list")?;
        let head = std::str::from_utf8(&bytes[at..at + long])?;
        ensure!(head.starts_with(id.as_str()), "objects out of order");
        let size: usize = head
            .rsplit(' ')
            .next()
            .context("missing object size")?
            .parse()?;
        let start = at + long + 1;
        out.push(
            bytes
                .get(start..start + size)
                .context("cut object")?
                .to_vec(),
        );
        at = start + size + 1;
    }
    assert_eq!(out.len(), ids.len());
    assert!(at <= bytes.len() + 1);
    Ok(out)
}

fn tree(repo: &Repo, head: &str, scope: &Scope) -> Result<Vec<(String, String)>> {
    assert!(!head.is_empty());
    let listed = repo.bytes(&["ls-tree", "-r", "-z", head], vec![], TREE_BYTES_MAX)?;
    let text = String::from_utf8_lossy(&listed);
    let files: Vec<(String, String)> = text
        .split('\0')
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, path)| scope.files.contains(*path))
        .filter_map(|(facts, path)| {
            let mut facts = facts.split(' ').skip(1);
            let blob = facts.next() == Some("blob");
            facts
                .next()
                .filter(|_| blob)
                .map(|id| (path.to_owned(), id.to_owned()))
        })
        .take(FILES_MAX)
        .collect();
    assert!(files.len() <= FILES_MAX);
    assert!(files.iter().all(|(_, id)| id.len() >= 40));
    Ok(files)
}

#[derive(Default)]
struct Past {
    month: u32,
    edits: u32,
    fixes: u32,
    edited: Vec<u64>,
}

impl Past {
    fn edit(&mut self, when: u64, now_ms: u64, is_fix: bool) {
        assert!(now_ms > MONTH_MS);
        self.edits += 1;
        self.month += u32::from(now_ms.saturating_sub(when) < MONTH_MS);
        self.fixes += u32::from(is_fix);
        let second = self.edited.get(1);
        if second.is_some_and(|edit| now_ms.saturating_sub(*edit) > EDITED_MS) {
            self.edited.remove(0);
        }
        self.edited.push(when);
        assert!(self.edited.len() <= self.edits as usize);
    }
}

struct Log {
    past: BTreeMap<String, Past>,
    days: Vec<Day>,
    together: Vec<Vec<String>>,
}

impl Log {
    fn day(&mut self, day: &str) -> &mut Day {
        assert!(!day.is_empty());
        if self.days.last().is_none_or(|last| last.day != day) {
            let (code, tests) = self.days.last().map_or((0, 0), |d| (d.code, d.tests));
            self.days.push(Day {
                day: day.to_owned(),
                code,
                tests,
                commits: 0,
            });
        }
        let index = self.days.len() - 1;
        assert_eq!(self.days[index].day, day);
        &mut self.days[index]
    }
}

fn log(repo: &Repo, head: &str, scope: &Scope, now_ms: u64) -> Result<Log> {
    assert!(now_ms > MONTH_MS);
    let form = "--format=%x01%ct %cd %s";
    let args = [
        "log",
        "--reverse",
        "--first-parent",
        "-m",
        "--numstat",
        "--no-renames",
        "--date=format-local:%Y-%m-%d",
        form,
        head,
    ];
    let bytes = repo.bytes(&args, vec![], LOG_BYTES_MAX)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Log {
        past: BTreeMap::new(),
        days: vec![],
        together: vec![],
    };
    let (mut when, mut day, mut fix) = (0, String::new(), false);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('\u{1}') {
            let mut parts = rest.splitn(3, ' ');
            when = parts.next().unwrap_or("0").parse::<u64>()? * 1000;
            parts.next().unwrap_or_default().clone_into(&mut day);
            fix = fixes_something(parts.next().unwrap_or_default());
            out.day(&day).commits += 1;
            out.together.push(vec![]);
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let added = parts
            .next()
            .and_then(|n| n.parse::<i64>().ok())
            .unwrap_or(0);
        let cut = parts
            .next()
            .and_then(|n| n.parse::<i64>().ok())
            .unwrap_or(0);
        let Some(path) = parts.next().filter(|p| scope.counts(p)) else {
            continue;
        };
        if is_test(path) {
            out.day(&day).tests += added - cut;
            continue;
        }
        out.day(&day).code += added - cut;
        if let Some(files) = out.together.last_mut() {
            files.push(path.to_owned());
        }
        let past = out.past.entry(path.to_owned()).or_default();
        past.edit(when, now_ms, fix);
    }
    let extra = out.days.len().saturating_sub(DAYS_MAX);
    out.days.drain(..extra);
    assert!(out.days.len() <= DAYS_MAX);
    Ok(out)
}

fn ties(files: &[(String, String)], texts: &[Vec<u8>], together: &[Vec<String>]) -> Ties {
    assert_eq!(files.len(), texts.len());
    let paths = files.iter().enumerate();
    let at: BTreeMap<&str, usize> = paths.map(|(at, (path, _))| (path.as_str(), at)).collect();
    let among: BTreeSet<&str> = at.keys().copied().collect();
    let mut out = Ties::new();
    for ((path, _), text) in files.iter().zip(texts) {
        let text = std::str::from_utf8(text).unwrap_or_default();
        for other in Inventory::imports(path, text, &among) {
            let (from, to) = (at[path.as_str()], at[other.as_str()]);
            let way = if from < to { FIRST_USES } else { SECOND_USES };
            out.entry(pair(from, to)).or_default().imports |= way;
        }
    }
    for changed in together {
        let kept: Vec<usize> = changed
            .iter()
            .filter_map(|path| at.get(path.as_str()).copied())
            .collect();
        if !(2..=TOGETHER_MAX).contains(&kept.len()) {
            continue;
        }
        let share = 1.0 / (kept.len() - 1) as f64;
        for (index, a) in kept.iter().enumerate() {
            for b in kept.iter().skip(index + 1).filter(|b| *b != a) {
                let tie = out.entry(pair(*a, *b)).or_default();
                tie.edits += 1;
                tie.closeness += share;
            }
        }
    }
    assert!(out.keys().all(|(a, b)| a < b && *b < files.len()));
    out
}

pub fn read(repo: &Repo, now_ms: u64) -> Result<Code> {
    let head = repo.git(&["rev-parse", "--verify", "HEAD^{commit}"])?;
    let scope = Scope::read(repo)?;
    let files = tree(repo, &head, &scope)?;
    let ids: Vec<String> = files.iter().map(|(_, id)| id.clone()).collect();
    let texts = blobs(repo, &ids)?;
    let mut log = log(repo, &head, &scope, now_ms)?;
    assert_eq!(texts.len(), files.len());
    let ties = ties(&files, &texts, &log.together);
    let files: Vec<File> = files
        .iter()
        .zip(&texts)
        .map(|((path, _), text)| {
            let found = measure(path, text);
            let past = log.past.remove(path).unwrap_or_default();
            let mut hardest = found.functions.into_iter().max_by_key(|f| f.branches);
            hardest.iter_mut().for_each(|f| f.forks.clear());
            File {
                path: path.clone(),
                lines: found.lines,
                branches: found.branches,
                hardest,
                month: past.month,
                edits: past.edits,
                fixes: past.fixes,
                edited: past.edited,
            }
        })
        .collect();
    assert!(files.len() <= FILES_MAX);
    Ok(Code {
        head,
        files,
        days: log.days,
        ties,
    })
}
