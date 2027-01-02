use crate::code::Code;
use crate::groups::{Pairs, groups};
use crate::names::named;
use crate::runs::Run;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const FIRST_USES: u8 = 1;
pub const SECOND_USES: u8 = 2;
const AREAS_MAX: usize = 9;
const LINKS_MAX: usize = 16 * 1024;
const EDITS_LEAST: u32 = 2;
const IMPORT_REST: f64 = 4.0;
const EDIT_WEIGHT: f64 = 6.0;
const TRACE_WEIGHT: f64 = 0.6;
const TRACES_MAX: u32 = 3;
const _: () = {
    assert!(AREAS_MAX > 1);
    assert!(FIRST_USES & SECOND_USES == 0);
    assert!(EDITS_LEAST > 1);
    assert!(LINKS_MAX > AREAS_MAX);
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Tie {
    pub imports: u8,
    pub edits: u32,
    pub closeness: f64,
}

pub type Ties = BTreeMap<(usize, usize), Tie>;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Area {
    pub name: String,
    pub words: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Map {
    pub areas: Vec<Area>,
    pub of: Vec<usize>,
    pub links: Vec<[u32; 5]>,
    pub noted: usize,
}

pub fn pair(a: usize, b: usize) -> (usize, usize) {
    assert!(a != b);
    let pair = (a.min(b), a.max(b));
    assert!(pair.0 < pair.1);
    pair
}

struct Learned {
    traced: BTreeMap<(usize, usize), u32>,
    notes: BTreeMap<usize, Vec<String>>,
}

fn mentioned<'a>(note: &'a str, by_name: &BTreeMap<&str, Vec<&'a str>>) -> BTreeSet<&'a str> {
    let odd = |c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | '/' | '-');
    let found: BTreeSet<&str> = note
        .split(odd)
        .map(|word| word.trim_matches(['.', '/']))
        .filter_map(|word| {
            let name = word.rsplit('/').next()?;
            let mut fits = by_name.get(name)?.iter().filter(|path| {
                path.strip_suffix(word)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            });
            fits.next().filter(|_| fits.next().is_none()).copied()
        })
        .collect();
    assert!(found.len() <= note.len());
    assert!(found.iter().all(|path| !path.is_empty()));
    found
}

fn learned<'a>(paths: &BTreeMap<&'a str, usize>, runs: impl Iterator<Item = &'a Run>) -> Learned {
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in paths.keys() {
        let name = path.rsplit('/').next().unwrap_or(path);
        by_name.entry(name).or_default().push(path);
    }
    let mut out = Learned {
        traced: BTreeMap::new(),
        notes: BTreeMap::new(),
    };
    for run in runs {
        let Some(from) = paths.get(run.file.as_str()) else {
            continue;
        };
        let note = run.note.as_deref().unwrap_or_default();
        let mut near = mentioned(note, &by_name);
        near.extend(run.near.iter().map(String::as_str));
        for to in near.iter().filter_map(|path| paths.get(path)) {
            if to != from {
                *out.traced.entry(pair(*from, *to)).or_default() += 1;
            }
        }
        if !note.is_empty() {
            out.notes.entry(*from).or_default().push(note.to_owned());
        }
    }
    assert!(out.notes.len() <= paths.len());
    assert!(out.traced.keys().all(|(a, b)| a < b));
    out
}

fn pulls(count: usize, ties: &Ties, learned: &Learned) -> Pairs {
    let mut imported = vec![0.0f64; count];
    let mut edited = vec![0.0f64; count];
    for ((a, b), tie) in ties {
        for end in [*a, *b] {
            imported[end] += f64::from(u8::from(tie.imports > 0));
            edited[end] += tie.closeness;
        }
    }
    let mut out = Pairs::new();
    for ((a, b), tie) in ties {
        let busiest = imported[*a].max(imported[*b]);
        let mut pull = f64::from(u8::from(tie.imports > 0)) / (1.0 + busiest / IMPORT_REST).sqrt();
        if tie.closeness > 0.0 {
            pull += EDIT_WEIGHT * tie.closeness / (edited[*a] * edited[*b]).sqrt();
        }
        if pull > 0.0 {
            out.insert((*a, *b), pull);
        }
    }
    for (ends, times) in &learned.traced {
        *out.entry(*ends).or_default() += TRACE_WEIGHT * f64::from(*times.min(&TRACES_MAX));
    }
    assert!(out.values().all(|pull| pull.is_finite() && *pull > 0.0));
    assert!(out.keys().all(|(a, b)| a < b && *b < count));
    out
}

pub fn draw<'a>(code: &'a Code, runs: impl Iterator<Item = &'a Run>) -> Map {
    let count = code.files.len();
    let files = code.files.iter().enumerate();
    let paths: BTreeMap<&str, usize> = files.map(|(at, f)| (f.path.as_str(), at)).collect();
    assert_eq!(paths.len(), count);
    let learned = learned(&paths, runs);
    let sizes: Vec<u64> = code.files.iter().map(|f| u64::from(f.lines)).collect();
    let held = groups(&sizes, &pulls(count, &code.ties, &learned), AREAS_MAX);
    let mut of = vec![0; count];
    for (area, files) in held.iter().enumerate() {
        for file in files {
            of[*file] = area;
        }
    }
    let mut ends: BTreeSet<(usize, usize)> = learned.traced.keys().copied().collect();
    let shown = |tie: &Tie| tie.imports > 0 || tie.edits >= EDITS_LEAST;
    ends.extend(
        code.ties
            .iter()
            .filter(|(_, tie)| shown(tie))
            .map(|(ends, _)| *ends),
    );
    let small = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let links: Vec<[u32; 5]> = ends
        .into_iter()
        .take(LINKS_MAX)
        .map(|(a, b)| {
            let tie = code.ties.get(&(a, b)).copied().unwrap_or_default();
            let traced = learned.traced.get(&(a, b)).copied().unwrap_or(0);
            let imports = u32::from(tie.imports);
            [small(a), small(b), imports, tie.edits, traced]
        })
        .collect();
    assert!(held.len() <= AREAS_MAX);
    let every: Vec<&str> = code.files.iter().map(|f| f.path.as_str()).collect();
    Map {
        areas: named(&every, &held, &learned.notes),
        of,
        links,
        noted: learned.notes.len(),
    }
}
