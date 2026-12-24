use super::exchange::Exchange;
use super::{TURNS_MAX, clean_summary, context};
use crate::catalog::MODELS;
use crate::model::ModelProvider;
use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::intent::{
    BEHAVIOURS_MAX, Behaviour, Entry, HOW_CHARS_MAX, INVARIANTS_MAX, Invariant, PLACES_MAX, Place,
    Places, brief,
};
use symbiote_core::knobs::KNOBS;
use symbiote_core::standing::Seat;
use symbiote_core::{Reply, Step};
use symbiote_engine::{Basis, Plan, Sheet, Snapshot};

type Checked = (Vec<Entry>, Vec<String>);

pub(super) fn write(
    model: &mut impl ModelProvider,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
) -> Result<Reply> {
    let job = step.action().context("nothing to write")?;
    let basis = plan.basis.as_ref().context("no row to work from")?;
    let id = plan.standings.pick(job, Seat::Trial, MODELS, &[]);
    let id = id.expect("a model for each job");
    let spares = plan.standings.line(job, MODELS, &[id.to_owned()]);
    let can_read = matches!(step, Step::Find);
    let (told, prefix) = match step {
        Step::Read => (include_str!("../../prompts/read.txt"), passage(basis)),
        Step::Derive => (include_str!("../../prompts/derive.txt"), passage(basis)),
        _ => (
            include_str!("../../prompts/find.txt"),
            context::prefix(plan, snapshot, step)?,
        ),
    };
    assert!(!spares.contains(&id));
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
    let done = task.checked(model, &stage, sheet, None, |_, data, sheet: &mut Sheet| {
        sheet.covered = clean_summary(data["how"].as_str().map(str::to_owned));
        let (good, bad) = match step {
            Step::Read => behaviours(&data, &basis.text),
            Step::Derive => invariants(&data, &basis.text),
            _ => places(&data, plan),
        };
        kept = good;
        Ok(if bad.is_empty() {
            Ok(())
        } else {
            Err(bad.join("\n"))
        })
    })?;
    if let Err(why) = done {
        ensure!(!kept.is_empty(), "invalid row: {why}");
    }
    sheet.thread = None;
    assert!(kept.len() <= INVARIANTS_MAX);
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
    let entries = all.iter().take(count_max);
    let read = |entry: &Value| T::deserialize(entry).map_err(|why| why.to_string());
    let entries: Vec<_> = entries.map(read).collect();
    assert!(entries.len() <= count_max);
    entries
}

fn sorted<T>(checked: impl Iterator<Item = Result<T, String>>) -> (Vec<T>, Vec<String>) {
    let (mut good, mut bad) = (vec![], vec![]);
    for (at, entry) in checked.enumerate() {
        match entry {
            Ok(entry) => good.push(entry),
            Err(why) => bad.push(format!("entry {}: {why}", at + 1)),
        }
    }
    (good, bad)
}

fn behaviours(data: &Value, text: &str) -> Checked {
    let all = list::<Behaviour>(data, "behaviours", BEHAVIOURS_MAX).into_iter();
    let checked = all.map(|entry| entry?.checked(text).map(Entry::Behaviour));
    sorted(checked)
}

fn invariants(data: &Value, text: &str) -> Checked {
    let all = list::<Invariant>(data, "invariants", INVARIANTS_MAX).into_iter();
    let checked = all.map(|entry| entry?.checked(text).map(Entry::Invariant));
    sorted(checked)
}

fn places(data: &Value, plan: &Plan) -> Checked {
    let is_known = |path: &str| plan.context.iter().any(|known| known == path);
    let all = list::<Place>(data, "files", PLACES_MAX).into_iter();
    let (mut files, mut bad) = sorted(all.map(|entry| entry?.checked(is_known)));
    let mut seen = BTreeSet::new();
    files.retain(|file| seen.insert(file.path.clone()));
    if files.is_empty() {
        return (vec![], bad);
    }
    let how = brief(data["how"].as_str().unwrap_or_default(), HOW_CHARS_MAX);
    if !files
        .iter()
        .any(|file| plan.editable.contains_key(&file.path))
    {
        bad.push("none of these files can be repaired here, name production code".into());
        return (vec![], bad);
    }
    match how {
        Ok(how) => (vec![Entry::Files(Places { how, files })], bad),
        Err(why) => {
            bad.push(format!("how {why}"));
            (vec![], bad)
        }
    }
}
