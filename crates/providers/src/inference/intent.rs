use super::exchange::Exchange;
use super::panel::quoted;
use super::{SUMMARY_CHARS_MAX, clean_summary, context, next, speaker};
use crate::catalog::MODELS;
use crate::machine::Machine;
use crate::model::ModelProvider;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::intent::{
    BEHAVIOURS_MAX, Behaviour, Entry, Filing, Gone, HOW_CHARS_MAX, INVARIANTS_MAX, Invariant,
    NewBook, PLACES_MAX, Place, Places, Reason, Skipped, WAYS_MAX, squeezed,
};
use symbiote_core::knobs::KNOBS;
use symbiote_core::standing::Seat;
use symbiote_core::{Reply, Step};
use symbiote_engine::line::{Body, Row};
use symbiote_engine::{Basis, Meter, Plan, Sheet, Snapshot};

const UNREAD: &str = "no entry in rules has this row as a number. Read what it needs and \
    give it one, or leave it out again: a guess does harm";
const WHOLE: &str = include_str!("../../prompts/derive_whole.txt");
const BOOKS: &str = include_str!("../../prompts/books.txt");

type Checked = (Vec<Entry>, Vec<String>, Option<String>);

pub(super) fn write(
    model: &mut impl ModelProvider,
    step: &Step,
    (plan, snapshot, machine): (&Plan, &Snapshot, &dyn Machine),
    sheet: &mut Sheet,
) -> Result<Reply> {
    let job = step.action().context("nothing to write")?;
    let basis = plan.basis.as_ref().context("no row to work from")?;
    let checks = basis.request["checks"].as_array();
    if checks.is_some_and(Vec::is_empty) {
        sheet.covered = Some("Every checked name has its rule already.".into());
        return Ok(Reply::Rows(vec![(basis.rows[0].id, vec![])]));
    }
    let without = sheet.exclude_models.clone();
    let id = plan.standings.pick(job, Seat::Trial, MODELS, &without);
    let id = id.expect("a model for each job");
    assert!(!without.iter().any(|model| model == id));
    let job = (plan, job, None, KNOBS.hunt);
    let stand_in = |tried: &[String], meter: &Meter| next(job, (&[], &without), (tried, meter));
    let prefix = match step {
        Step::Find => context::prefix(plan, snapshot, step, false)?,
        _ => passage(basis),
    };
    let origin = sheet.origin.clone();
    let task = Exchange {
        id,
        who: &speaker(step)?,
        prefix: &prefix,
        effort: KNOBS.hunt,
        stand_in: &stand_in,
        without: &[],
        plan,
        snapshot,
        origin: origin.as_ref(),
        machine,
        files: &BTreeMap::new(),
        draft: None,
    };
    sheet.meter.model = Some(id.to_owned());
    let stage = json!({"instructions": told(step, basis), "request": basis.request});
    let mut kept = BTreeMap::new();
    let mut is_told = false;
    let mut check = |data: &Value, sheet: &mut Sheet| {
        let (mut wrong, mut notes) = (vec![], vec![]);
        for (row, (good, bad, note)) in answers(data, basis, (step, plan, snapshot)) {
            if bad.is_empty() || !good.is_empty() {
                kept.insert(row, good);
            }
            wrong.extend(bad);
            notes.extend(note);
        }
        let refused = (!wrong.is_empty()).then(|| format!("Refused: {}.", wrong.join("; ")));
        let notes: Vec<_> = refused.into_iter().chain(notes).collect();
        sheet.covered = clean_summary(Some(notes.join(" ")));
        let is_done = wrong.is_empty() || is_told && !kept.is_empty();
        is_told = true;
        is_done.then_some(()).ok_or_else(|| wrong.join("\n"))
    };
    for draft in task.refused()? {
        let _ = check(&draft, sheet);
    }
    let done = task.checked(model, &stage, sheet, |data, sheet, _| {
        Ok(check(&data, sheet))
    })?;
    let why = done.err().filter(|_| kept.is_empty());
    ensure!(why.is_none(), "invalid row: {}", why.unwrap_or_default());
    assert!(kept.len() <= basis.rows.len());
    Ok(Reply::Rows(kept.into_iter().collect()))
}

fn told(step: &Step, basis: &Basis) -> String {
    assert!(step.is_front());
    assert!(!basis.rows.is_empty());
    let books = ["", BOOKS][usize::from(basis.request["books"].is_array())];
    let told = match step {
        Step::Read => include_str!("../../prompts/read.txt"),
        Step::Derive if !basis.sentences.is_empty() => WHOLE,
        Step::Derive => include_str!("../../prompts/derive.txt"),
        _ => include_str!("../../prompts/find.txt"),
    };
    format!("{told}{books}")
}

fn answers(
    data: &Value,
    basis: &Basis,
    (step, plan, snapshot): (&Step, &Plan, &Snapshot),
) -> Vec<(u64, Checked)> {
    assert!(step.is_front());
    assert!(!basis.rows.is_empty());
    let own = match step {
        Step::Read => behaviours(data, &basis.text),
        Step::Derive if !basis.sentences.is_empty() => rules(data, basis),
        Step::Derive => invariants(data, basis),
        _ => return found(data, basis, (plan, snapshot)),
    };
    vec![(basis.rows[0].id, own)]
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

fn filed(named: Filing, basis: &Basis) -> Option<Filing> {
    let books = basis.request["books"].as_array()?;
    let is_book = |named: u64| books.iter().any(|book| book["book"] == named);
    let is_rule = |named: u64| {
        let named = named.to_string();
        books.iter().any(|book| !book["rules"][&named].is_null())
    };
    let filed = named.checked(is_rule, is_book);
    assert!(filed.iter().all(|filed| *filed != Filing::default()));
    assert!(filed.iter().all(|one| one.book.is_none_or(is_book)));
    filed
}

fn readable(entry: &mut Value) {
    let Some(entry) = entry.as_object_mut() else {
        return;
    };
    entry.retain(|key, value| match key.as_str() {
        "example_of" | "book" => value.is_u64(),
        "new_book" => NewBook::deserialize(&*value).is_ok(),
        "name" => value.is_string(),
        _ => true,
    });
    assert!(entry.get("book").is_none_or(Value::is_u64));
    assert!(entry.get("name").is_none_or(Value::is_string));
}

fn all_readable(data: &Value) -> Value {
    let mut kept = data.clone();
    let rules = kept.get_mut("invariants").and_then(Value::as_array_mut);
    let count = rules.as_ref().map_or(0, |rules| rules.len());
    rules.into_iter().flatten().for_each(readable);
    assert!(kept["invariants"].as_array().map_or(0, Vec::len) == count);
    assert_eq!(kept.is_object(), data.is_object());
    kept
}

fn invariants(data: &Value, basis: &Basis) -> Checked {
    let checks = &basis.checks[..];
    let data = &all_readable(data);
    let all = list::<Invariant>(data, "invariants", INVARIANTS_MAX).into_iter();
    let (mut good, mut bad) = sorted(all.map(|entry| entry?.checked(checks)));
    for rule in &mut good {
        rule.filing = filed(std::mem::take(&mut rule.filing), basis).unwrap_or_default();
    }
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
    let data = &all_readable(data);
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

fn found(data: &Value, basis: &Basis, from: (&Plan, &Snapshot)) -> Vec<(u64, Checked)> {
    let rules = &basis.rows[..];
    let all = data["rules"].as_array().map_or(&[][..], Vec::as_slice);
    let share = SUMMARY_CHARS_MAX / rules.len();
    let answers = rules.iter().map(|rule| {
        let own: Vec<_> = all.iter().filter(|one| one["row"] == rule.id).collect();
        let (mut good, bad, note) =
            differs(&own, rule, from).unwrap_or_else(|| ways(&own, basis, from.0));
        let is_narrow = matches!(&rule.body, Body::Invariant(told) if told.spans.is_empty());
        let books = good.extract_if(.., |entry| matches!(entry, Entry::Filed(_)));
        let mut books: Vec<_> = books.collect();
        books.dedup();
        let is_kept = bad.is_empty() || !good.is_empty();
        if let [book] = &books[..]
            && is_narrow
            && is_kept
        {
            good.push(book.clone());
        }
        let row = [String::new(), format!("row {}: ", rule.id)];
        let named = |why: String| format!("{}{why}", row[usize::from(rules.len() > 1)]);
        let bad = bad.into_iter().map(named).collect();
        let note = note.map(|why| named(why).chars().take(share).collect());
        (rule.id, (good, bad, note))
    });
    let answers: Vec<_> = answers.collect();
    assert_eq!(answers.len(), rules.len());
    assert!(!answers.is_empty());
    answers
}

fn differs(own: &[&Value], rule: &Row, from: (&Plan, &Snapshot)) -> Option<Checked> {
    let has_formula = matches!(&rule.body, Body::Invariant(rule) if rule.formula.is_some());
    let has_files = own.iter().any(|one| one["files"][0].is_object());
    let said = own.iter().find(|one| one["differs"].is_string());
    let said = said.filter(|_| has_formula && !has_files)?;
    let quotes = (&*rule.words, &said["quotes"]);
    let why = match quoted(from, quotes, (false, said["differs"].as_str()?)) {
        Ok(why) => clean_summary(Some(why))?,
        Err(why) => return Some((vec![], vec![why.into()], None)),
    };
    assert!(!why.is_empty());
    assert!(!why.contains('\n'));
    Some((vec![Entry::Wrong(why.clone())], vec![], Some(why)))
}

fn ways(own: &[&Value], basis: &Basis, plan: &Plan) -> Checked {
    match own {
        [] => return (vec![], vec![UNREAD.into()], None),
        [one] => return places(one, basis, plan),
        _ => {}
    }
    let (mut good, mut bad, mut notes) = (vec![], vec![], vec![]);
    let mut seen = BTreeSet::new();
    for (at, place) in (1..).zip(own.iter().take(WAYS_MAX)) {
        let (found, wrong, how) = places(place, basis, plan);
        bad.extend(wrong.iter().map(|why| format!("way {at}, {why}")));
        notes.extend(how);
        let paths = found.iter().find_map(|entry| match entry {
            Entry::Files(place) => Some(place.files.iter().map(|file| file.path.clone())),
            _ => None,
        });
        let paths = paths.map(BTreeSet::from_iter);
        if paths.is_none_or(|paths: BTreeSet<_>| seen.insert(paths)) {
            good.extend(found);
        } else {
            bad.push(format!(
                "way {at} has the files of an earlier one, join them"
            ));
        }
    }
    if own.len() > WAYS_MAX {
        let count = own.len();
        bad.push(format!("{count} entries, at most {WAYS_MAX} are allowed"));
    }
    assert!(good.len() >= seen.len());
    assert!(seen.len() <= WAYS_MAX);
    let note = (!notes.is_empty()).then(|| notes.join(" "));
    (good, bad, note)
}

fn places(data: &Value, basis: &Basis, plan: &Plan) -> Checked {
    let mut named = data.clone();
    readable(&mut named);
    let named = Filing::deserialize(&named).ok();
    let filing = named.and_then(|named| filed(named, basis));
    let filing = filing.map(Entry::Filed);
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
        let filing = filing.filter(|_| bad.is_empty());
        return (Vec::from_iter(filing), bad, Some(how));
    }
    let entries = [Entry::Files(Places { how, files })]
        .into_iter()
        .chain(filing);
    (entries.collect(), bad, None)
}
