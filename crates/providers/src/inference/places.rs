use super::context::{page, read_source};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use symbiote_core::clipped;
use symbiote_engine::{Plan, Snapshot};

const PLACES_MAX: usize = 8;
const AROUND_LINES: usize = 30;
const CITED_LINES_MAX: usize = 120;
const PLACES_BYTES_MAX: usize = 24 * 1024;

struct Place<'a> {
    path: &'a str,
    first: usize,
    last: usize,
}

pub(super) fn places<'a>(
    plan: &Plan,
    snapshot: &Snapshot,
    told: impl Iterator<Item = &'a str>,
) -> Vec<Value> {
    let page = page(&snapshot.source);
    let is_whole = page.len() == snapshot.source.len();
    let mut places = Vec::<Place<'_>>::new();
    for (path, first, last) in told.flat_map(named) {
        let Some(path) = resolved(plan, path) else {
            continue;
        };
        let is_target = path == plan.target;
        let shown = if is_target { page.lines().count() } else { 1 };
        let last = last.min(first.saturating_add(CITED_LINES_MAX - 1));
        let place = Place {
            path,
            first: first.saturating_sub(AROUND_LINES).max(shown),
            last: last.saturating_add(AROUND_LINES),
        };
        if place.first <= place.last && !(is_target && is_whole) {
            join(&mut places, place);
        }
    }
    let mut room = PLACES_BYTES_MAX;
    let shown = places.iter().take(PLACES_MAX).filter_map(|place| {
        let source = read_source(snapshot, place.path).ok()?;
        let lines = source.split_inclusive('\n').skip(place.first - 1);
        let text: String = lines.take(place.last - place.first + 1).collect();
        let text = clipped(&text, room);
        room -= text.len();
        let told = json!({"path": place.path, "first_line": place.first, "source": text});
        (!text.is_empty()).then_some(told)
    });
    let shown: Vec<_> = shown.collect();
    assert!(shown.len() <= PLACES_MAX);
    shown
}

fn join<'a>(places: &mut Vec<Place<'a>>, mut place: Place<'a>) {
    assert!(place.first > 0 && place.first <= place.last);
    let mut at = places.len();
    while let Some(near) = places.iter().position(|known| {
        known.path == place.path && known.first <= place.last && place.first <= known.last
    }) {
        let known = places.remove(near);
        place.first = place.first.min(known.first);
        place.last = place.last.max(known.last);
        at = at.min(near);
    }
    places.insert(at, place);
    assert!(at < places.len());
}

fn named(told: &str) -> impl Iterator<Item = (&str, usize, usize)> {
    let is_gap = |c: char| c.is_whitespace() || "`'\",;()<>{}|".contains(c);
    told.split(is_gap).filter_map(|word| {
        let (path, lines) = word.trim_start_matches('[').split_once(':')?;
        let path = path.trim_start_matches("./");
        let end = lines.find(|c: char| !c.is_ascii_digit());
        let (first, rest) = lines.split_at(end.unwrap_or(lines.len()));
        let first = first.parse::<u32>().ok().filter(|first| *first > 0)?;
        let last = rest.strip_prefix('-').map(|last| {
            let end = last.find(|c: char| !c.is_ascii_digit());
            last[..end.unwrap_or(last.len())].parse::<u32>()
        });
        let last = last.and_then(Result::ok).unwrap_or(first).max(first);
        assert!(last > 0);
        (!path.is_empty()).then_some((path, first as usize, last as usize))
    })
}

fn resolved<'a>(plan: &'a Plan, path: &str) -> Option<&'a str> {
    assert!(!path.is_empty());
    let is_end = |known: &&String| {
        let folder = known.strip_suffix(path);
        folder.is_some_and(|folder| folder.is_empty() || folder.ends_with('/'))
    };
    if let Some(whole) = plan.context.iter().find(|known| *known == path) {
        return Some(whole);
    }
    let mut ends = plan.context.iter().filter(is_end);
    let only = ends.next().filter(|_| ends.next().is_none())?;
    assert!(only.len() > path.len());
    Some(only)
}

pub(super) fn open_files<'a>(plan: &'a Plan, snapshot: &Snapshot) -> BTreeMap<&'a str, String> {
    let open = plan.hardening.keys();
    let open = open.filter(|path| !plan.closed.contains(*path));
    let mut folders = BTreeMap::<&str, BTreeSet<&str>>::new();
    for path in open {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        assert!(!name.is_empty() && !name.contains('/'));
        folders.entry(folder).or_default().insert(name);
    }
    let folders = folders.into_iter().map(|(folder, open)| {
        let there = fs::read_dir(snapshot.path().join(folder))
            .into_iter()
            .flatten();
        let there = there.filter_map(|file| file.ok()?.file_name().into_string().ok());
        let there: BTreeSet<_> = there.collect();
        let told = open.iter().map(|name| {
            let ending = name.find('.').map_or(*name, |at| &name[at..]);
            let is_shut =
                |other: &String| other.ends_with(ending) && !open.contains(other.as_str());
            if ending == *name || !there.contains(*name) || there.iter().any(is_shut) {
                return (*name).to_owned();
            }
            format!("*{ending}")
        });
        let told: BTreeSet<_> = told.collect();
        assert!(!told.is_empty() && told.len() <= open.len());
        (folder, told.into_iter().collect::<Vec<_>>().join(" "))
    });
    folders.collect()
}
