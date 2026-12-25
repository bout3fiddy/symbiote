use super::exchange::Exchange;
use super::panel::quoted;
use super::{TURNS_MAX, clean_summary, context};
use crate::catalog::MODELS;
use crate::model::ModelProvider;
use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::intent::{
    BEHAVIOURS_MAX, Behaviour, Entry, Gone, HOW_CHARS_MAX, INVARIANTS_MAX, Invariant, PLACES_MAX,
    Place, Places, Reason, Skipped, WAYS_MAX, squeezed,
};
use symbiote_core::knobs::KNOBS;
use symbiote_core::standing::Seat;
use symbiote_core::{Reply, Step};
use symbiote_engine::{Basis, Plan, Sheet, Snapshot};

const WHOLE: &str = include_str!("../../prompts/derive_whole.txt");

type Checked = (Vec<Entry>, Vec<String>, Option<String>);

pub(super) fn write(
    model: &mut impl ModelProvider,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
) -> Result<Reply> {
    let job = step.action().context("nothing to write")?;
    let basis = plan.basis.as_ref().context("no row to work from")?;
    let checks = basis.request["checks"].as_array();
    if checks.is_some_and(Vec::is_empty) {
        sheet.covered = Some("Every checked name has its rule already.".into());
        return Ok(Reply::Rows(vec![]));
    }
    let id = plan
        .standings
        .pick(job, Seat::Trial, MODELS, &sheet.exclude_models);
    let id = id.expect("a model for each job");
    let without = [&sheet.exclude_models[..], &[id.to_owned()]].concat();
    let spares = plan.standings.line(job, MODELS, &without);
    let can_read = matches!(step, Step::Find);
    let is_whole = !basis.sentences.is_empty();
    let (told, prefix) = match step {
        Step::Read => (include_str!("../../prompts/read.txt"), passage(basis)),
        Step::Derive if is_whole => (WHOLE, passage(basis)),
        Step::Derive => (include_str!("../../prompts/derive.txt"), passage(basis)),
        _ => (
            include_str!("../../prompts/find.txt"),
            context::prefix(plan, snapshot, step)?,
        ),
    };
    assert!(!spares.contains(&id));
    assert!(!basis.words.is_empty());
    let origin = sheet.origin.clone();
    let task = Exchange {
        id,
        prefix: &prefix,
        max_turns: TURNS_MAX,
        can_read,
        effort: KNOBS.hunt,
        spares: &spares,
        plan,
        snapshot,
        origin: origin.as_ref(),
    };
    sheet.meter.model = Some(id.to_owned());
    let stage = json!({"instructions": told, "request": basis.request});
    let mut kept = vec![];
    let mut is_told = false;
    let done = task.checked(model, &stage, sheet, None, |_, data, sheet: &mut Sheet| {
        let (good, bad, note) = match step {
            Step::Read => behaviours(&data, &basis.text),
            Step::Derive if is_whole => rules(&data, basis),
            Step::Derive => invariants(&data, &basis.checks),
            _ => differs(&data, (plan, snapshot)).unwrap_or_else(|| ways(&data, plan)),
        };
        let refused = (!bad.is_empty()).then(|| format!("Refused: {}.", bad.join("; ")));
        let notes: Vec<_> = refused.into_iter().chain(note).collect();
        sheet.covered = clean_summary(Some(notes.join(" ")));
        kept = good;
        let is_done = bad.is_empty() || is_told && !kept.is_empty();
        is_told = true;
        Ok(is_done.then_some(()).ok_or_else(|| bad.join("\n")))
    })?;
    if let Err(why) = done {
        bail!("invalid row: {why}");
    }
    sheet.thread = None;
    assert!(kept.len() <= 2 * INVARIANTS_MAX);
    Ok(Reply::Rows(kept))
}

fn passage(basis: &Basis) -> String {
    let passage = json!({"document": basis.source, "text": basis.text}).to_string();
    assert!(passage.len() > basis.text.len());
    passage
}

fn list<T: DeserializeOwned>(data: &Value, key: &str, count_max: usize) -> Vec<Result<T, String>> {
    assert!(count_max > 0);
    let Some(all) = data[key].as_array() else {
        return vec![Err(format!("the answer needs a list named {key}"))];
    };
    let (count, entries) = (all.len(), all.iter().take(count_max));
    let read = |entry: &Value| T::deserialize(entry).map_err(|why| why.to_string());
    let mut entries: Vec<_> = entries.map(read).collect();
    if count > count_max {
        let why = format!("{count} in {key}, at most {count_max} are allowed");
        entries.push(Err(why));
    }
    assert!(entries.len() <= count_max + 1);
    entries
}

fn sorted<T>(checked: impl ExactSizeIterator<Item = Result<T, String>>) -> (Vec<T>, Vec<String>) {
    let count = checked.len();
    let (mut good, mut bad) = (vec![], vec![]);
    for (at, entry) in checked.enumerate() {
        match entry {
            Ok(entry) => good.push(entry),
            Err(why) => bad.push(format!("entry {}: {why}", at + 1)),
        }
    }
    assert_eq!(good.len() + bad.len(), count);
    assert!(bad.iter().all(|why| !why.is_empty()));
    (good, bad)
}

fn reason(data: &Value, is_empty: bool) -> Option<String> {
    let why = data["why"].as_str().map(str::trim);
    let why = why.filter(|why| !why.is_empty());
    let why = is_empty.then(|| why.unwrap_or("Nothing written, no reason given."));
    why.map(str::to_owned)
}

fn behaviours(data: &Value, text: &str) -> Checked {
    let key = ["behaviours", "behaviors"][usize::from(data["behaviors"].is_array())];
    let all = list::<Behaviour>(data, key, BEHAVIOURS_MAX).into_iter();
    let (good, bad) = sorted(all.map(|entry| entry?.checked(text).map(Entry::Behaviour)));
    assert!(good.len() <= BEHAVIOURS_MAX);
    assert!(good.iter().all(|one| matches!(one, Entry::Behaviour(_))));
    let why = reason(data, good.is_empty() && bad.is_empty());
    (good, bad, why)
}

fn invariants(data: &Value, checks: &[String]) -> Checked {
    let all = list::<Invariant>(data, "invariants", INVARIANTS_MAX).into_iter();
    let (good, mut bad) = sorted(all.map(|entry| entry?.checked(checks)));
    if checks.is_empty() {
        let why = reason(data, good.is_empty() && bad.is_empty());
        return (good.into_iter().map(Entry::Invariant).collect(), bad, why);
    }
    let left_out = !data["left_out"].is_null();
    let all = left_out.then(|| list::<Skipped>(data, "left_out", checks.len()));
    let all = all.unwrap_or_default().into_iter();
    let (skipped, wrong) = sorted(all.map(|entry| entry?.checked(checks)));
    bad.extend(wrong.iter().map(|why| format!("left_out, {why}")));
    let count = |name: &String| {
        let rules = good
            .iter()
            .filter(|rule| rule.formula.as_ref() == Some(name));
        rules.count() + skipped.iter().filter(|one| one.name == *name).count()
    };
    let unclear = checks.iter().filter_map(|name| match count(name) {
        0 => Some(format!("{name} is neither in invariants nor in left_out")),
        1 => None,
        count => Some(format!("{name} has {count} entries, give it exactly one")),
    });
    let unclear: Vec<_> = unclear.collect();
    let kept = if unclear.is_empty() { good } else { vec![] };
    bad.extend(unclear);
    assert!(kept.len() <= checks.len());
    assert!(skipped.len() <= checks.len());
    let why = skipped.iter().map(|one| match one.why {
        Reason::Types => format!(" Left out {}: it only checks types.", one.name),
    });
    let why: String = why.collect();
    let (written, all) = (kept.len(), checks.len());
    let note = format!("{written} of {all} checked names written down.{why}");
    (
        kept.into_iter().map(Entry::Invariant).collect(),
        bad,
        Some(note),
    )
}

fn rules(data: &Value, basis: &Basis) -> Checked {
    let said = &basis.sentences;
    let source = |number| said.get(&number).map(|said| &*said.source);
    let all = list::<Invariant>(data, "invariants", INVARIANTS_MAX).into_iter();
    let (good, mut bad) = sorted(all.map(|entry| entry?.spanning(source)));
    let is_told = !data["gone"].is_null();
    let all = is_told.then(|| list::<Gone>(data, "gone", INVARIANTS_MAX));
    let all = all.unwrap_or_default().into_iter();
    let (gone, wrong) = sorted(all.map(|entry| entry?.checked(&basis.checks)));
    bad.extend(wrong.iter().map(|why| format!("gone, {why}")));
    let known = basis.request["known"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let why = gone.iter().map(|one| {
        let rule = known.iter().find(|rule| rule["name"] == *one.name);
        let words = rule.and_then(|rule| rule["words"].as_str());
        format!(
            " No longer true: {} {}.",
            words.unwrap_or(&one.name),
            one.why
        )
    });
    let why: String = why.collect();
    let none = reason(data, good.len() + gone.len() + bad.len() == 0);
    let none = none.map_or_else(String::new, |none| format!(" {none}"));
    let (shown, all) = (said.len(), &basis.request["sentences"]);
    let note = format!("{shown} of {all} sentences read together.{why}{none}");
    let gone = gone.iter().filter_map(|one| one.name.parse().ok());
    let entries = good.into_iter().map(Entry::Invariant);
    let entries: Vec<_> = entries.chain(gone.map(Entry::Gone)).collect();
    assert!(entries.len() <= 2 * INVARIANTS_MAX);
    assert!(!said.is_empty());
    (entries, bad, Some(note))
}

fn differs(data: &Value, from: (&Plan, &Snapshot)) -> Option<Checked> {
    let has_files = ["files", "places"]
        .iter()
        .any(|key| data[key][0].is_object());
    let request = &from.0.basis.as_ref()?.request;
    let is_told = request["formula"].is_string() && !has_files;
    let why = data["differs"].as_str().filter(|_| is_told)?;
    let why = match quoted(from, &data["quotes"], (false, why)) {
        Ok(why) => clean_summary(Some(why))?,
        Err(why) => return Some((vec![], vec![why.into()], None)),
    };
    assert!(!why.is_empty());
    assert!(!why.contains('\n'));
    Some((vec![Entry::Wrong(why.clone())], vec![], Some(why)))
}

fn ways(data: &Value, plan: &Plan) -> Checked {
    let Some(all) = data["places"].as_array().filter(|all| !all.is_empty()) else {
        return places(data, plan);
    };
    let (mut good, mut bad, mut notes) = (vec![], vec![], vec![]);
    let mut seen = BTreeSet::new();
    for (at, place) in (1..).zip(all.iter().take(WAYS_MAX)) {
        let (found, wrong, how) = places(place, plan);
        bad.extend(wrong.iter().map(|why| format!("place {at}, {why}")));
        notes.extend(how);
        for entry in found {
            let Entry::Files(place) = &entry else {
                continue;
            };
            let paths: BTreeSet<_> = place.files.iter().map(|file| file.path.clone()).collect();
            if seen.insert(paths) {
                good.push(entry);
            } else {
                bad.push(format!(
                    "place {at} has the files of an earlier one, join them"
                ));
            }
        }
    }
    if all.len() > WAYS_MAX {
        bad.push(format!(
            "{} places, at most {WAYS_MAX} are allowed",
            all.len()
        ));
    }
    assert_eq!(good.len(), seen.len());
    assert!(good.len() <= WAYS_MAX);
    (good, bad, Some(notes.join(" ")))
}

fn places(data: &Value, plan: &Plan) -> Checked {
    let is_known = |path: &str| plan.editable.contains_key(path);
    let all = list::<Place>(data, "files", PLACES_MAX).into_iter();
    let (mut files, mut bad) = sorted(all.map(|entry| entry?.checked(is_known)));
    let mut seen = BTreeSet::new();
    files.retain(|file| seen.insert(file.path.clone()));
    assert_eq!(files.len(), seen.len());
    assert!(files.len() <= PLACES_MAX);
    let how = squeezed(data["how"].as_str().unwrap_or_default());
    let how: String = how.chars().take(HOW_CHARS_MAX).collect();
    if how.is_empty() {
        bad.push("the answer needs a text named how".into());
        return (vec![], bad, None);
    }
    if files.is_empty() {
        return (vec![], bad, Some(how));
    }
    (vec![Entry::Files(Places { how, files })], bad, None)
}
