use crate::map::Area;
use std::collections::{BTreeMap, BTreeSet};

const WORDS_MAX: usize = 4;
const LETTERS_LEAST: usize = 3;
const PLAIN: [&str; 10] = [
    "index", "main", "mod", "lib", "init", "the", "src", "crates", "packages", "source",
];
const LETTERS: [&str; 5] = ["api", "cli", "gui", "sdk", "url"];
const UNNOTED: f64 = 0.35;
const LONE: f64 = 0.3;
const _: () = {
    assert!(WORDS_MAX > 1);
    assert!(LETTERS_LEAST > 1);
    assert!(UNNOTED > 0.0);
};

type Words = BTreeSet<String>;

fn words(text: &str) -> Words {
    let mut spaced = String::with_capacity(text.len() * 2);
    let mut small = false;
    for c in text.chars() {
        if c.is_ascii_uppercase() && small {
            spaced.push(' ');
        }
        small = c.is_ascii_lowercase();
        spaced.push(c.to_ascii_lowercase());
    }
    let one = |word: &str| {
        let long = word.len() > LETTERS_LEAST + 1;
        let many = word.strip_suffix('s').filter(|w| long && !w.ends_with('s'));
        let ies = word.strip_suffix("ies").filter(|_| long);
        ies.map(|stem| format!("{stem}y"))
            .unwrap_or_else(|| many.unwrap_or(word).to_owned())
    };
    let out: Words = spaced
        .split(|c: char| !c.is_ascii_lowercase())
        .filter(|word| word.len() >= LETTERS_LEAST && !PLAIN.contains(word))
        .map(one)
        .collect();
    assert!(out.len() <= spaced.len());
    assert!(out.iter().all(|word| !word.is_empty()));
    out
}

fn words_of(path: &str) -> [Words; 2] {
    assert!(!path.is_empty());
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let own = words(name.split('.').next().unwrap_or(name));
    let mut around = words(folder);
    around.retain(|word| !own.contains(word));
    assert!(own.is_disjoint(&around));
    [own, around]
}

fn counts<'a>(all: impl Iterator<Item = &'a Words>) -> BTreeMap<&'a str, f64> {
    let mut out: BTreeMap<&str, f64> = BTreeMap::new();
    let mut seen = 0;
    for word in all.flatten() {
        *out.entry(word).or_default() += 1.0;
        seen += 1;
    }
    assert!(out.len() <= seen);
    assert!(out.values().all(|count| *count >= 1.0));
    out
}

fn shown(word: &str) -> String {
    assert!(!word.is_empty());
    let vowels = word.contains(['a', 'e', 'i', 'o', 'u', 'y']);
    let spoken = vowels && !LETTERS.contains(&word);
    let out = if spoken {
        let (first, rest) = word.split_at(1);
        first.to_ascii_uppercase() + rest
    } else {
        word.to_ascii_uppercase()
    };
    assert_eq!(out.len(), word.len());
    out
}

struct Tally<'a> {
    own: BTreeMap<&'a str, f64>,
    around: BTreeMap<&'a str, f64>,
    said: BTreeMap<&'a str, f64>,
}

fn share(word: &str, here: &BTreeMap<&str, f64>, all: &BTreeMap<&str, f64>, of: usize) -> f64 {
    let count = here.get(word).copied().unwrap_or(0.0);
    let whole = all.get(word).copied().unwrap_or(1.0);
    assert!(count <= whole);
    let lone = if count > 1.0 { 1.0 } else { LONE };
    let out = lone * count * count / whole / (of.max(1) as f64).sqrt();
    assert!(out.is_finite());
    out
}

fn ranked<'a>(here: &Tally<'a>, all: &Tally<'a>, files: usize, noted: usize) -> Vec<&'a str> {
    let score = |word: &str| {
        let told = share(word, &here.said, &all.said, noted);
        let own = share(word, &here.own, &all.own, files) * (UNNOTED + told);
        let count = here.around.get(word).copied().unwrap_or(0.0);
        let only = count / all.around.get(word).copied().unwrap_or(1.0);
        own + share(word, &here.around, &all.around, files) * only * UNNOTED
    };
    let words: BTreeSet<&str> = here.own.keys().chain(here.around.keys()).copied().collect();
    let mut out: Vec<(&str, f64)> = words.into_iter().map(|word| (word, score(word))).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    assert!(out.len() <= here.own.len() + here.around.len());
    assert!(out.iter().all(|(_, score)| score.is_finite()));
    out.into_iter().map(|(word, _)| word).collect()
}

pub fn named(
    paths: &[&str],
    held: &[Vec<usize>],
    notes: &BTreeMap<usize, Vec<String>>,
) -> Vec<Area> {
    let each: Vec<[Words; 2]> = paths.iter().map(|path| words_of(path)).collect();
    let said: BTreeMap<usize, Words> = notes
        .iter()
        .map(|(file, notes)| (*file, words(&notes.join(" "))))
        .collect();
    let all = Tally {
        own: counts(each.iter().map(|[own, _]| own)),
        around: counts(each.iter().map(|[_, around]| around)),
        said: counts(said.values()),
    };
    let mut taken = Words::new();
    let mut out = vec![];
    for files in held {
        let noted: Vec<&Words> = files.iter().filter_map(|file| said.get(file)).collect();
        let here = Tally {
            own: counts(files.iter().map(|file| &each[*file][0])),
            around: counts(files.iter().map(|file| &each[*file][1])),
            said: counts(noted.iter().copied()),
        };
        let mut words = ranked(&here, &all, files.len(), noted.len());
        let first = words.iter().position(|word| !taken.contains(*word));
        let name = first.map_or("other", |at| words.remove(at));
        taken.insert(name.to_owned());
        out.push(Area {
            name: shown(name),
            words: words
                .into_iter()
                .take(WORDS_MAX)
                .map(str::to_owned)
                .collect(),
        });
    }
    assert_eq!(out.len(), held.len());
    assert!(each.len() == paths.len());
    out
}
