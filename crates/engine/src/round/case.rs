use super::*;
use crate::Shown;
use database::rows;
use rusqlite::Connection;
use std::collections::BTreeMap;
use symbiote_core::{Edit, FileEdit, clipped};

const TRIED_MAX: usize = 8;
const SHOWN_BYTES_MAX: usize = 32 * 1024;
const TESTS_BYTES_MAX: usize = 8 * 1024;
const PATCH_BYTES_MAX: usize = 8 * 1024;
const SAVED: &str = "SELECT body -> '$.attempts.failures' FROM line
    WHERE run = ?1 AND kind IN ('proof', 'fix')
        AND json_array_length(body, '$.attempts.failures') > 0
    ORDER BY id DESC LIMIT 1";
const KEEP: &str = "UPDATE line SET body = json_set(body, '$.attempts.failures', json(?2))
    WHERE id = (SELECT max(id) FROM line WHERE run = ?1 AND kind IN ('proof', 'fix'))";
const OVER: &str = "UPDATE line SET body = json_remove(body, '$.attempts.failures')
    WHERE kind IN ('proof', 'fix') AND body -> '$.attempts.failures' IS NOT NULL
        AND run IN (SELECT id FROM run WHERE record ->> '$.run.bug' = ?1)";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(into = "Vec<String>")]
pub(crate) struct Case(Vec<Tried>);

#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "Saved", into = "Saved")]
struct Tried {
    why: String,
    shown: Shown,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Why(String),
    Shown {
        why: String,
        #[serde(flatten)]
        shown: Shown,
    },
}

const CASE: &str = "Case evidence\n";

impl From<Case> for Vec<String> {
    fn from(case: Case) -> Self {
        assert!(case.0.len() <= TRIED_MAX);
        let write = |one: Tried| match Saved::from(one) {
            Saved::Why(why) => why,
            rich => format!("{CASE}{}", json!(rich)),
        };
        let saved: Vec<_> = case.0.into_iter().map(write).collect();
        assert!(saved.iter().all(|text| !text.is_empty()));
        saved
    }
}

impl From<Saved> for Tried {
    fn from(saved: Saved) -> Self {
        let (why, shown) = match saved {
            Saved::Why(why) => {
                let rich = why
                    .strip_prefix(CASE)
                    .and_then(|s| serde_json::from_str(s).ok());
                match rich {
                    Some(Saved::Shown { why, shown }) if !why.is_empty() => (why, shown),
                    _ => (why, Shown::default()),
                }
            }
            Saved::Shown { why, shown } => (why, shown),
        };
        assert!(!why.is_empty());
        Self { why, shown }
    }
}

impl From<Tried> for Saved {
    fn from(Tried { why, shown }: Tried) -> Self {
        assert!(!why.is_empty());
        if shown == Shown::default() {
            return Self::Why(why);
        }
        Self::Shown { why, shown }
    }
}

impl Case {
    pub(super) fn is_empty(&self) -> bool {
        assert!(self.0.len() <= TRIED_MAX);
        assert!(self.0.iter().all(|one| !one.why.is_empty()));
        self.0.is_empty()
    }

    pub(super) fn remember(&mut self, why: &str, shown: Shown) -> String {
        let why = clipped(why, state::REASON_BYTES_MAX).to_owned();
        if why.is_empty() {
            return why;
        }
        let bare = Shown::default();
        let is_known = |one: &Tried| one.why == why && [&shown, &bare].contains(&&one.shown);
        let is_told = |one: &Tried| one.why == why && shown == bare;
        let known = self.0.iter().rposition(|one| is_known(one) || is_told(one));
        let known = known.map(|at| self.0.remove(at).shown);
        self.0.push(Tried {
            why: why.clone(),
            shown: known.filter(|_| shown == bare).unwrap_or(shown),
        });
        let excess = self.0.len().saturating_sub(TRIED_MAX);
        self.0.drain(..excess);
        let mut room = SHOWN_BYTES_MAX;
        for one in self.0.iter_mut().rev() {
            one.shown.fit(&mut room);
        }
        assert!(excess <= 1);
        assert!(room <= SHOWN_BYTES_MAX);
        assert!(self.0.len() <= TRIED_MAX);
        why
    }

    pub(super) fn told(&self) -> Value {
        assert!(self.0.len() <= TRIED_MAX);
        assert!(self.0.iter().all(|one| !one.why.is_empty()));
        json!(self.0)
    }

    pub(super) fn tell(&self, correction: &mut Value) {
        assert!(correction.is_object());
        assert!(!self.0.is_empty());
        let mut told = self.0.clone();
        if let Some(last) = told.last_mut()
            && let Ok(edit) = Edit::deserialize(&correction["prior"]["replace_patch"])
            && last.shown.patch == patch(&edit)
        {
            last.shown.patch.clear();
        }
        correction["earlier_failures"] = json!(told);
        assert!(correction["earlier_failures"].is_array());
    }

    pub(crate) fn tests(&self) -> Vec<String> {
        let mut told = vec![];
        self.add_tests(&mut told);
        assert!(told.iter().all(|test| !test.is_empty()));
        assert!(told.iter().map(String::len).sum::<usize>() <= TESTS_BYTES_MAX);
        told
    }

    pub(super) fn add_tests(&self, told: &mut Vec<String>) {
        assert!(self.0.len() <= TRIED_MAX);
        let start = told.len();
        let used = told.iter().map(String::len).sum::<usize>();
        assert!(used <= TESTS_BYTES_MAX);
        let mut room = TESTS_BYTES_MAX - used;
        for test in self.0.iter().rev().flat_map(|one| &one.shown.tests) {
            if test.len() <= room && !told.contains(test) {
                assert!(!test.is_empty());
                room -= test.len();
                told.push(test.clone());
            }
        }
        told[start..].reverse();
        assert_eq!(
            told.iter().map(String::len).sum::<usize>() + room,
            TESTS_BYTES_MAX
        );
    }

    pub(crate) fn saved(db: &Connection, run: u64) -> Result<Option<Self>> {
        assert!(run > 0);
        let own = rows::<Self>(db, SAVED, [run])?.pop();
        assert!(own.as_ref().is_none_or(|own| !own.0.is_empty()));
        assert!(own.as_ref().is_none_or(|own| own.0.len() <= TRIED_MAX));
        Ok(own)
    }

    pub(crate) fn keep(
        db: &Saving<'_>,
        step: &Step,
        told: &[(u64, usize, String)],
        shown: &mut BTreeMap<usize, Shown>,
    ) -> Result<()> {
        assert!(told.iter().all(|(run, ..)| *run > 0));
        assert!(told.iter().all(|(_, nr, _)| *nr <= step.rest().len()));
        for (run, nr, why) in told {
            let mut own = shown.remove(nr).unwrap_or_default();
            own.patch = match step {
                Step::Verify(fix) | Step::Review(fix) if step.rest().is_empty() => patch(&fix.edit),
                Step::Verify(fix) | Step::Review(fix) => patch(&fix.of(*nr).edit),
                _ => String::new(),
            };
            let mut case = Self::saved(db, *run)?.unwrap_or_default();
            case.remember(why, own);
            db.execute(KEEP, (run, json!(case).to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn end(db: &Saving<'_>, bug: u64) -> Result<()> {
        assert!(bug > 0);
        db.execute(OVER, [bug])?;
        Ok(())
    }
}

pub fn omit_known<'a>(next: &mut Value, seen: impl Iterator<Item = &'a Value>) {
    let complete = |correction: &Value| {
        let mut all = correction["earlier_failures"].as_array()?.clone();
        if let Some(last) = all.last_mut()
            && last["patch"].is_null()
            && let Ok(edit) = Edit::deserialize(&correction["prior"]["replace_patch"])
        {
            if let Value::String(why) = last {
                *last = json!({"why": why});
            }
            if let Some(fields) = last.as_object_mut() {
                fields.insert("patch".into(), patch(&edit).into());
            }
        }
        Some(all)
    };
    if let Some(entries) = complete(next)
        && let Value::Array(all) = &mut next["earlier_failures"]
    {
        let known: Vec<_> = seen.filter_map(complete).flatten().collect();
        let before = all.len();
        assert_eq!(before, entries.len());
        let pairs = std::mem::take(all).into_iter().zip(entries);
        all.extend(pairs.filter_map(|(one, key)| (!known.contains(&key)).then_some(one)));
        assert!(all.len() <= before);
    }
}

pub(crate) fn patch(edit: &Edit) -> String {
    let mut room = PATCH_BYTES_MAX / 2;
    let told = edit
        .edits
        .iter()
        .map(|one| changed(one, &mut room))
        .collect::<String>();
    assert_eq!(told.is_empty(), edit.edits.is_empty());
    let told = clipped(&told, PATCH_BYTES_MAX);
    assert!(told.len() <= PATCH_BYTES_MAX);
    told.to_owned()
}

fn changed(edit: &FileEdit, room: &mut usize) -> String {
    let [before, after] = [&edit.before, &edit.after].map(|text| Vec::from_iter(text.lines()));
    let is_same = |(one, other): &(&&str, &&str)| one == other;
    let head = before.iter().zip(&after).take_while(is_same).count();
    let left = before.len().min(after.len()) - head;
    let ends = before.iter().rev().zip(after.iter().rev()).take(left);
    let tail = ends.take_while(is_same).count();
    assert!(head + tail <= before.len());
    assert!(head + tail <= after.len());
    let cut = |mark: char, lines: &[&str]| {
        let own = lines[head..lines.len() - tail].iter();
        own.map(|line| format!("{mark}{line}\n"))
            .collect::<String>()
    };
    let removed = cut('-', &before);
    let shown = clipped(&removed, *room);
    *room -= shown.len();
    let newline = if shown.len() < removed.len() {
        "\n"
    } else {
        ""
    };
    format!("{}\n{shown}{newline}{}", edit.path, cut('+', &after))
}
