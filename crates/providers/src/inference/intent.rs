use super::exchange::{Exchange, Limits};
use super::panel::quoted;
use super::{SUMMARY_CHARS_MAX, clean_summary, context, next, speaker};
use crate::catalog::MODELS;
use crate::machine::{Machine, digest};
use crate::model::ModelProvider;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::intent::{
    BEHAVIOURS_MAX, Behaviour, Entry, Filing, HOW_CHARS_MAX, Hint, INVARIANTS_MAX, Invariant,
    NewBook, PLACES_MAX, Place, Places, Reason, Said, Skipped, WAYS_MAX, squeezed,
};
use symbiote_core::knobs::KNOBS;
use symbiote_core::standing::Seat;
use symbiote_core::{Action, Reply, Severity, Step};
use symbiote_engine::line::{Body, Row};
use symbiote_engine::{Basis, Meter, Plan, Sheet, Snapshot};

const UNREAD: &str = "no entry in rules has this row as a number. Read what it needs and \
    give it one, or leave it out again: a guess does harm";
const ACTION_RULES_MAX: usize = 4;
const EVENT_CHARS_MAX: usize = 600;
const GAP_CHARS_MAX: usize = 300;
const ACTION_FILES_BYTES_MAX: usize = 224 * 1024;
const CUT: &str = "[left out]\n";
const COVERED: &str = include_str!("../../prompts/derive_covered.txt");
const ACTION: &str = include_str!("../../prompts/derive_action.txt");
const ACTIONS: &str = include_str!("../../prompts/read_actions.txt");
const WHOLE: &str = include_str!("../../prompts/derive_whole.txt");
const BOOKS: &str = include_str!("../../prompts/books.txt");
const _: () = {
    assert!(ACTION_RULES_MAX <= INVARIANTS_MAX);
    assert!(ACTION_FILES_BYTES_MAX <= symbiote_engine::SOURCE_BYTES_MAX);
};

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
    let stand_in =
        |tried: &[String], meter: &Meter| next(job, (&[], &without, 0.into()), (tried, meter));
    let prefix = match step {
        _ if has_code(step, basis) => context::prefix(plan, snapshot, &Step::Find, false, &[])?,
        Step::Derive if basis.request["action"].is_string() => evidence(plan, snapshot, basis)?,
        _ => passage(basis),
    };
    let origin = sheet.origin.clone();
    let task = Exchange {
        id,
        who: &speaker(step)?,
        limits: Limits::ORDINARY,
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
    let mut kept = collect(model, task, sheet, step, basis)?;
    if let Some(books) = basis.request["catalogue"].as_array() {
        assert_eq!(*step, Step::Derive);
        let rules = kept.get_mut(&basis.rows[0].id).expect("checked action");
        if !rules.is_empty() && has_rules(books) {
            review(model, task, sheet, books, rules)?;
        }
    }
    Ok(Reply::Rows(kept.into_iter().collect()))
}

fn collect(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    sheet: &mut Sheet,
    step: &Step,
    basis: &Basis,
) -> Result<BTreeMap<u64, Vec<Entry>>> {
    assert!(step.is_front());
    let stage = json!({"instructions": told(step, basis), "request": basis.request});
    let is_action = basis.request["catalogue"].is_array();
    let mut writer = None;
    let mut kept = BTreeMap::new();
    let mut is_told = false;
    let mut check = |data: &Value, sheet: &mut Sheet| {
        let (mut wrong, mut notes) = (vec![], vec![]);
        for (row, (good, bad, note)) in answers(data, basis, (step, task.plan, task.snapshot)) {
            if bad.is_empty() || !good.is_empty() {
                kept.insert(row, good);
                if is_action {
                    writer.clone_from(&sheet.meter.model);
                }
            }
            wrong.extend(bad);
            notes.extend(note);
        }
        let refused = (!wrong.is_empty()).then(|| format!("Refused: {}.", wrong.join("; ")));
        let notes: Vec<_> = refused.into_iter().chain(notes).collect();
        sheet.covered = clean_summary(Some(notes.join(" ")));
        let is_done = wrong.is_empty() || is_told && !kept.is_empty();
        let failed = is_action && is_told && !is_done;
        is_told = true;
        ensure!(!failed, "invalid action answer: {}", wrong.join("\n"));
        Ok(is_done.then_some(()).ok_or_else(|| wrong.join("\n")))
    };
    for (author, draft) in task.refused()? {
        sheet.meter.model = Some(author);
        let _ = check(&draft, sheet)?;
    }
    let done = task.checked(model, &stage, sheet, |data, sheet, _, _| {
        check(&data, sheet)
    })?;
    let why = done.err().filter(|_| kept.is_empty());
    ensure!(why.is_none(), "invalid row: {}", why.unwrap_or_default());
    if writer.is_some() {
        sheet.meter.model = writer;
    }
    assert!(kept.len() <= basis.rows.len());
    Ok(kept)
}

fn evidence(plan: &Plan, snapshot: &Snapshot, basis: &Basis) -> Result<String> {
    let mut used = 0;
    let mut companions = vec![];
    let starts = basis.request["starts"].as_array();
    let starts = || starts.into_iter().flatten();
    for (at, path) in basis.action_paths.iter().enumerate() {
        if used == ACTION_FILES_BYTES_MAX {
            break;
        }
        if !plan.editable.contains_key(path) {
            continue;
        }
        let source = context::read_source(snapshot, path)?;
        let left = ACTION_FILES_BYTES_MAX - used;
        let own = starts().filter(|said| said["source"] == **path);
        let own: Vec<_> = own.filter_map(|said| said["words"].as_str()).collect();
        let share = left / (basis.action_paths.len() - at);
        let part = match &own[..] {
            _ if source.len() <= [share, left][usize::from(own.is_empty())] => source.clone(),
            [] => continue,
            own => around(&source, own, share),
        };
        used += part.len();
        companions.push(json!({"path":path,"size":source.len(),"source":part}));
    }
    assert!(companions.len() <= plan.editable.len());
    assert!(used <= ACTION_FILES_BYTES_MAX);
    Ok(json!({"companions":companions}).to_string())
}

fn told(step: &Step, basis: &Basis) -> String {
    assert!(step.is_front());
    assert!(!basis.rows.is_empty());
    let books = ["", BOOKS][usize::from(basis.request["books"].is_array())];
    let told = match step {
        Step::Read if has_code(step, basis) => ACTIONS,
        Step::Read => include_str!("../../prompts/read.txt"),
        Step::Derive if basis.request["action"].is_string() => ACTION,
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
        Step::Read if has_code(step, basis) => {
            let mut seen = BTreeSet::new();
            let mut is_line = |said: &Said| {
                let line = (said.source.clone(), squeezed(&said.words));
                is_line(said, (plan, snapshot)) && seen.insert(line)
            };
            behaviours(data, |action| action.started(&mut is_line))
        }
        Step::Read => behaviours(data, |promise| promise.checked(&basis.text)),
        Step::Derive if basis.request["action"].is_string() => {
            missing(data, &basis.request["catalogue"])
        }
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
    let read = |entry: &Value| {
        let mut entry = entry.clone();
        readable(&mut entry);
        T::deserialize(&entry).map_err(|why| why.to_string())
    };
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

fn has_code(step: &Step, basis: &Basis) -> bool {
    assert!(step.is_front());
    assert!(!basis.rows.is_empty());
    match step {
        Step::Read => basis.source.is_none(),
        _ => matches!(step, Step::Find),
    }
}

fn line_of(text: &str, words: &str) -> Option<usize> {
    let words = squeezed(words);
    let is_code = words.contains(char::is_alphabetic);
    let at = text
        .lines()
        .position(|line| is_code && squeezed(line) == words);
    assert!(at.is_none() || is_code);
    assert!(at.is_none_or(|at| at < text.len()));
    at
}

fn around(source: &str, starts: &[&str], bytes_max: usize) -> String {
    assert!(!starts.is_empty());
    let lines: Vec<_> = source.split_inclusive('\n').collect();
    let share = (bytes_max / starts.len()).saturating_sub(CUT.len());
    let mut kept = BTreeSet::new();
    for at in starts.iter().filter_map(|words| line_of(source, words)) {
        let near = (0..lines.len()).flat_map(|far| [at.checked_sub(far), Some(at + far)]);
        let mut used = 0;
        for line in near.flatten().filter(|line| *line < lines.len()) {
            used += lines[line].len() * usize::from(!kept.contains(&line));
            if used > share {
                break;
            }
            kept.insert(line);
        }
    }
    let mut part = String::new();
    for line in &kept {
        let is_cut = *line > 0 && !kept.contains(&(line - 1));
        part += ["", CUT][usize::from(is_cut)];
        part += lines[*line];
    }
    assert!(part.len() <= bytes_max);
    part
}

fn is_line(said: &Said, (plan, snapshot): (&Plan, &Snapshot)) -> bool {
    let path = &said.source;
    if !plan.editable.contains_key(path) || plan.recipe.is_test(path) {
        return false;
    }
    assert!(!path.is_empty());
    assert!(!path.starts_with('/'));
    context::read_source(snapshot, path).is_ok_and(|text| line_of(&text, &said.words).is_some())
}

fn behaviours(
    data: &Value,
    mut check: impl FnMut(Behaviour) -> Result<Behaviour, String>,
) -> Checked {
    let key = ["behaviours", "behaviors"][usize::from(data["behaviors"].is_array())];
    let all = list::<Behaviour>(data, key, BEHAVIOURS_MAX).into_iter();
    let (good, bad) = sorted(all.map(|entry| check(entry?).map(Entry::Behaviour)));
    assert!(good.len() <= BEHAVIOURS_MAX);
    assert!(good.iter().all(|one| matches!(one, Entry::Behaviour(_))));
    let why = reason(data, good.is_empty() && bad.is_empty());
    (good, bad, why)
}

fn is_rule(books: &[Value], number: u64) -> bool {
    let named = number.to_string();
    books.iter().any(|book| book["rules"][&named].is_string())
}

fn has_rules(books: &[Value]) -> bool {
    assert!(books.iter().all(|book| book["rules"].is_object()));
    let mut rules = books.iter().filter_map(|book| book["rules"].as_object());
    let has_rules = rules.any(|rules| !rules.is_empty());
    assert!(!has_rules || !books.is_empty());
    has_rules
}

fn filed(named: Filing, basis: &Basis) -> Option<Filing> {
    let books = basis.request["books"].as_array()?;
    let is_book = |named: u64| books.iter().any(|book| book["book"] == named);
    let filed = named.checked(|number| is_rule(books, number), is_book);
    assert!(filed.iter().all(|filed| *filed != Filing::default()));
    assert!(filed.iter().all(|one| one.book.is_none_or(is_book)));
    filed
}

fn readable(entry: &mut Value) {
    let Some(entry) = entry.as_object_mut() else {
        return;
    };
    entry.retain(|key, value| match key.as_str() {
        "covered_by" | "book" => value.is_u64(),
        "new_book" => NewBook::deserialize(&*value).is_ok(),
        "name" | "wide" => value.is_string(),
        _ => true,
    });
    assert!(entry.get("book").is_none_or(Value::is_u64));
    assert!(entry.get("name").is_none_or(Value::is_string));
}

fn invariants(data: &Value, basis: &Basis) -> Checked {
    let checks = &basis.checks[..];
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

#[derive(Deserialize)]
struct Missing {
    #[serde(default)]
    nearest: Option<u64>,
    #[serde(flatten)]
    hint: Hint,
    #[serde(flatten)]
    rule: Invariant,
}

fn missing(data: &Value, catalogue: &Value) -> Checked {
    let books = catalogue.as_array().expect("action catalogue");
    let all = list::<Missing>(data, "invariants", ACTION_RULES_MAX).into_iter();
    let (good, mut bad) = sorted(all.map(|entry| {
        let entry = entry?;
        let (hint, nearest) = (entry.hint, entry.nearest);
        for (key, text, limit) in [
            ("event", &hint.event, EVENT_CHARS_MAX),
            ("leaves_open", &hint.leaves_open, GAP_CHARS_MAX),
        ] {
            if text.trim().is_empty() || text.chars().count() > limit {
                return Err(format!("{key} needs 1 to {limit} characters"));
            }
        }
        if has_rules(books) && !nearest.is_some_and(|nearest| is_rule(books, nearest)) {
            return Err("nearest is no rule in request.catalogue".into());
        }
        let rule = entry.rule.checked(&[])?;
        if rule.harm < Severity::High {
            return Err("give only critical or high rules".into());
        }
        Ok(Entry::Invariant(Invariant {
            hint: Some(hint),
            spans: BTreeSet::new(),
            filing: Filing::default(),
            name: None,
            ..rule
        }))
    }));
    assert!(good.len() <= ACTION_RULES_MAX);
    let why = data["why"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if good.is_empty() && bad.is_empty() && why.is_none() {
        bad.push("say why there are no missing rules".into());
    }
    let note = why
        .filter(|_| good.is_empty() && bad.is_empty())
        .map(str::to_owned);
    assert!(note.is_none() || good.is_empty());
    (good, bad, note)
}

fn review(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    sheet: &mut Sheet,
    books: &[Value],
    entries: &mut [Entry],
) -> Result<()> {
    assert!((1..=ACTION_RULES_MAX).contains(&entries.len()));
    let mut without = sheet.exclude_models.clone();
    let writer = sheet.meter.model.as_ref().context("missing writer")?;
    without.push(writer.clone());
    let standings = &task.plan.standings;
    let job = (task.plan, Action::Derive, None, task.effort);
    let id = standings.pick(Action::Derive, Seat::Known, MODELS, &without);
    let id = id.context("no independent reader")?;
    assert_ne!(id, writer.as_str());
    let new: Vec<_> = entries
        .iter()
        .map(|entry| {
            let Entry::Invariant(rule) = entry else {
                unreachable!()
            };
            let hint = rule.hint.as_ref().expect("action rule");
            json!({"words":rule.words, "event":hint.event})
        })
        .collect();
    let stage = json!({"instructions":COVERED, "request":{"catalogue":books,"new":new}});
    let who = coverage_name(task, &stage["request"], &without)?;
    let task = Exchange {
        id,
        who: &who,
        prefix: "{}",
        stand_in: &|tried, meter| next(job, (&[], &without, 0.into()), (tried, meter)),
        without: &without,
        ..task
    };
    let mut local = Sheet::default();
    let mut is_told = !task.refused()?.is_empty();
    let answer = task.checked(model, &stage, &mut local, |data, _, _, _| {
        let answer = coverage(&data, books, entries.len());
        if is_told {
            return answer.map(Ok);
        }
        is_told = true;
        Ok(answer)
    });
    let calls = local.meter.calls;
    let allowed = |call: &Meter| call.model.as_ref().is_some_and(|id| !without.contains(id));
    assert!(calls.iter().all(allowed));
    sheet.meter.calls.extend(calls);
    sheet.over.extend(local.over);
    for (entry, covered) in entries.iter_mut().zip(answer??) {
        let Entry::Invariant(rule) = entry else {
            unreachable!()
        };
        rule.filing.covered_by = covered;
    }
    Ok(())
}

fn coverage_name(task: Exchange<'_>, request: &Value, without: &[String]) -> Result<String> {
    assert!(request["new"].is_array());
    assert!(!without.is_empty());
    let name = |instructions: &str| {
        let stage = json!({"instructions":instructions, "request":request});
        format!("covered {}", digest(&json!([stage, without])))
    };
    let current = name(COVERED);
    if let Some(origin) = task.origin {
        for who in origin.begun()? {
            if who == current {
                return Ok(current);
            }
            if who.starts_with("covered ")
                && let Some((true, chat)) = origin.talk(&who)?
                && let Some(text) = chat["messages"][2]["User"].as_str()
                && let Ok(old) = serde_json::from_str::<Value>(text)
                && let Some(told) = old["instructions"].as_str()
                && name(told) == who
            {
                return Ok(who);
            }
        }
    }
    Ok(current)
}

fn coverage(data: &Value, books: &[Value], count: usize) -> Result<Vec<Option<u64>>> {
    assert!((1..=ACTION_RULES_MAX).contains(&count));
    let answers = data["answers"]
        .as_array()
        .context("give a list named answers")?;
    ensure!(
        answers.len() == count,
        "give one answer per at, 0 to {}",
        count - 1
    );
    let mut covered = Vec::with_capacity(count);
    for at in 0..count {
        let answer = answers.iter().find(|one| one["at"] == at);
        let answer = answer.with_context(|| format!("missing at {at}, use each at once"))?;
        let numbers = answer["covered_by"].as_array().into_iter().flatten();
        let rule = numbers
            .filter_map(Value::as_u64)
            .find(|n| is_rule(books, *n));
        let open = answer["open"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
        ensure!(
            rule.is_some() || open,
            "at {at} needs a catalogue rule in covered_by or open"
        );
        covered.push(rule);
    }
    assert_eq!(covered.len(), count);
    Ok(covered)
}

fn rules(data: &Value, basis: &Basis) -> Checked {
    let said = &basis.sentences;
    let source = |number| said.get(&number).map(|said| &*said.source);
    let all = list::<Invariant>(data, "invariants", INVARIANTS_MAX).into_iter();
    let (good, bad) = sorted(all.map(|entry| entry?.spanning(source)));
    let none = reason(data, good.len() + bad.len() == 0);
    let none = none.map_or_else(String::new, |none| format!(" {none}"));
    let (shown, all) = (said.len(), &basis.request["sentences"]);
    let note = format!("{shown} of {all} sentences read together.{none}");
    let entries: Vec<_> = good.into_iter().map(Entry::Invariant).collect();
    assert!(entries.len() <= INVARIANTS_MAX);
    assert!(!said.is_empty());
    (entries, bad, Some(note))
}

fn found(data: &Value, basis: &Basis, from: (&Plan, &Snapshot)) -> Vec<(u64, Checked)> {
    let rules = &basis.rows[..];
    let all = data["rules"].as_array().map_or(&[][..], Vec::as_slice);
    assert!((1..=SUMMARY_CHARS_MAX).contains(&rules.len()));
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
    let from = (from.0, from.1, from.0.basis.as_ref());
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
