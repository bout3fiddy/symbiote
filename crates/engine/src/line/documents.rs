use super::whole::{ACTIONS, LISTED, WHOLE, WORDS};
use super::*;
use crate::project::{CONFIGURATION, Inventory, SPEC};
use crate::{Plan, Sheet};
use std::collections::BTreeMap;
use symbiote_core::intent::{Entry, checked_names, definition, is_defined, says};
use symbiote_core::{Reply, clipped};

const PART_BYTES_MAX: usize = 8 * 1024;
const REPLACED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND body ->> '$.oid' <> ?2
        AND body ->> '$.action' IS NULL
        AND outcome IS NOT 'stale'
        AND (state = 'waiting' OR state = 'done' AND NOT EXISTS (
            SELECT 1 FROM line WHERE state = 'taken' AND kind IN ('behaviour', 'invariant')))";
pub(super) const RESTING: &str = "SELECT record FROM line
    WHERE kind IN ('behaviour', 'invariant')
        AND ?1 IN (body ->> '$.source', body ->> '$.formula.file')";
const LOST: &str = "WITH RECURSIVE below (id) AS (
        SELECT value FROM json_each(?1)
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE line.kind <> 'bug'
    )
    UPDATE line SET state = 'done', outcome = 'stale'
    WHERE id IN (SELECT id FROM below) AND (
        state = 'waiting'
        OR state = 'done' AND kind IN ('behaviour', 'invariant') AND outcome <> 'declined'
    )";
const VERSIONS: &str = "SELECT DISTINCT json_array(body ->> '$.path', body ->> '$.oid') FROM line
    WHERE kind = 'project' AND coalesce(outcome, '') <> 'stale'
        AND body ->> '$.path' NOT IN (?1, ?2)";
const RENAMED: &str = "UPDATE OR IGNORE line
    SET body = json_replace(body, '$.path', ?2, '$.source', ?2, '$.formula.file', ?2),
        words = iif(kind = 'project', ?2 || substr(words, length(?1) + 1), words),
        same = CASE kind
            WHEN 'project' THEN json_replace(same, '$[0]', ?2)
            ELSE json_replace(same, '$[1][0]', ?2)
        END
    WHERE kind IN ('project', 'behaviour', 'invariant')
        AND ?1 IN (body ->> '$.path', body ->> '$.source', body ->> '$.formula.file')";
pub(super) const READ_AGAIN: &str = "UPDATE line
    SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND state = 'done' AND outcome <> 'stale'";
const _: () = assert!(PART_BYTES_MAX * 2 < crate::SOURCE_BYTES_MAX);

pub(crate) fn parts(text: &str) -> Vec<&str> {
    let (mut rest, mut parts) = (text, vec![]);
    while rest.len() > PART_BYTES_MAX {
        let page = clipped(rest, PART_BYTES_MAX);
        let half = clipped(page, PART_BYTES_MAX / 2).len();
        let cut = |mark: &str| page[half..].rfind(mark).map(|at| half + at + 1);
        let end = cut("\n#").or(cut("\n\n")).or(cut("\n"));
        let (part, left) = rest.split_at(end.unwrap_or(page.len()));
        assert!(!part.is_empty());
        parts.push(part);
        rest = left;
    }
    parts.push(rest);
    assert_eq!(parts.concat(), text);
    parts
}

fn is_checked(text: &str, name: &String, earlier: &str) -> bool {
    let (module, by) = text.rsplit_once(CONFIGURATION).unwrap_or((text, ""));
    assert!(!name.is_empty());
    checked_names(by).contains(name) && is_defined(module, name, earlier)
}

impl Row {
    pub(super) fn is_said(&self, text: &str) -> bool {
        assert!(!self.words.is_empty());
        match &self.body {
            Body::Behaviour(told) => told.quote.is_empty() || says(text, &told.quote),
            Body::Invariant(told) => told
                .formula
                .as_ref()
                .is_none_or(|formula| is_checked(text, &formula.name, &formula.definition)),
            _ => true,
        }
    }
}

impl Repo {
    pub(crate) fn study(&self, inventory: &Inventory) -> Result<bool> {
        self.look_again(inventory)?;
        let documents = inventory.documents();
        self.rename(&documents)?;
        let known = self.versions()?;
        let mut found = documents.clone();
        let gone = known.iter().filter(|(path, _)| !found.contains_key(path));
        let gone: Vec<_> = gone
            .map(|(path, _)| (path.clone(), String::new()))
            .collect();
        found.retain(|path, version| {
            let known = known.iter().filter(|(one, _)| one == path);
            !known.map(|(_, version)| version).eq([&*version])
        });
        let mut changed = Vec::with_capacity(gone.len() + found.len());
        for (path, version) in gone.into_iter().chain(found) {
            let is_gone = version.is_empty();
            let text = (!is_gone).then(|| self.document(&version)).transpose()?;
            changed.push((path, version, text));
        }
        changed.sort_by_key(|(path, ..)| !path.ends_with(SPEC));
        assert!(changed.is_sorted_by_key(|(path, ..)| !path.ends_with(SPEC)));
        assert!(changed.iter().all(|(path, ..)| !path.is_empty()));
        if changed.is_empty() {
            return self.step_back(inventory).map(|()| true);
        }
        let again = self.said_elsewhere(&changed, &documents)?;
        self.change(|db| {
            for (path, version, text) in &changed {
                renew(db, path, version, text.as_deref(), SYMBIOTE)?;
            }
            let mut again = again.iter();
            again.try_for_each(|path| Ok(db.execute(READ_AGAIN, [path]).map(drop)?))
        })?;
        Ok(self.versions()? == known)
    }

    fn versions(&self) -> Result<BTreeSet<(String, String)>> {
        let known: BTreeSet<(String, String)> =
            self.read(VERSIONS, [WHOLE, ACTIONS])?.into_iter().collect();
        assert!(known.iter().all(|(path, _)| !path.is_empty()));
        assert!(known.iter().all(|(_, version)| !version.is_empty()));
        Ok(known)
    }

    fn rename(&self, documents: &BTreeMap<String, String>) -> Result<()> {
        let known = self.versions()?;
        let is_new = |path: &str| known.iter().all(|(one, _)| one != path);
        let gone = known
            .iter()
            .filter(|(path, _)| !documents.contains_key(path));
        let renamed = gone.filter_map(|(from, version)| {
            let mut same = documents.iter().filter(|(_, now)| *now == version);
            same.find(|(to, _)| is_new(to)).map(|(to, _)| (to, from))
        });
        let renamed: BTreeMap<_, _> = renamed.collect();
        assert!(renamed.len() <= known.len());
        if renamed.is_empty() {
            return Ok(());
        }
        self.change(|db| {
            let mut renamed = renamed.iter();
            renamed.try_for_each(|(to, from)| Ok(db.execute(RENAMED, (from, to)).map(drop)?))
        })
    }

    fn said_elsewhere(
        &self,
        changed: &[(String, String, Option<String>)],
        documents: &BTreeMap<String, String>,
    ) -> Result<Vec<String>> {
        let mut lost = vec![];
        assert!(!changed.is_empty());
        for (path, _, text) in changed {
            let is_lost = |row: &Row| {
                let is_open = !matches!(row.outcome, Some(Outcome::Stale | Outcome::Declined));
                let is_promise = matches!(row.body, Body::Behaviour(_));
                is_promise && is_open && !row.is_said(text.as_deref().unwrap_or_default())
            };
            lost.extend(self.read(RESTING, [path])?.into_iter().filter(is_lost));
        }
        let mut again = vec![];
        for (path, version) in documents {
            if lost.is_empty() {
                break;
            }
            let text = self.document(version)?;
            if lost.extract_if(.., |row| row.is_said(&text)).count() > 0 {
                again.push(path.clone());
            }
        }
        Ok(again)
    }
}

pub(super) fn unruled(rows: &[Row], text: &str) -> Vec<String> {
    let by = text.rsplit_once(CONFIGURATION).map_or("", |(_, by)| by);
    let mut names = checked_names(by);
    let count = names.len();
    let mut refused = BTreeSet::new();
    for row in rows.iter().filter(|row| row.is_said(text)) {
        if let Body::Invariant(Invariant {
            formula: Some(rule),
            wrong,
            is_source_wrong,
            ..
        }) = &row.body
        {
            let is_over = match wrong {
                Some(_) => *is_source_wrong || !refused.insert(&rule.name),
                None => row.outcome != Some(Outcome::Stale),
            };
            names.retain(|name| !is_over || *name != rule.name);
        }
    }
    assert!(names.len() <= count);
    assert!(names.iter().all(|name| !name.is_empty()));
    names
}

impl Repo {
    pub(crate) fn recheck(&self, plan: &Plan, reply: &mut Reply, sheet: &mut Sheet) -> Result<()> {
        let (Reply::Rows(answers), Some(basis)) = (reply, &plan.basis) else {
            return Ok(());
        };
        let Some(source) = &basis.source else {
            return Ok(());
        };
        assert!(!source.is_empty());
        let mut now = self.discover(None)?.documents();
        let version = plan.documents.get(source);
        if now.values().any(|one| Some(one) == version) {
            return Ok(());
        }
        let text = now.remove(source).map(|now| self.document(&now));
        let text = text.transpose()?;
        let text = text.unwrap_or_default();
        let is_checked = |name: &String| is_checked(&text, name, &definition(&basis.text, name));
        let (mut count, mut lost) = (0, 0);
        for (row, entries) in answers {
            let is_said = self.above(*row)?.iter().all(|row| row.is_said(&text));
            count += entries.len();
            lost += entries.len();
            entries.retain(|entry| {
                is_said
                    && match entry {
                        Entry::Behaviour(told) => says(&text, &told.quote),
                        Entry::Invariant(told) => told.formula.as_ref().is_none_or(is_checked),
                        Entry::Files(_) | Entry::Filed(_) | Entry::Wrong(_) => true,
                    }
            });
            lost -= entries.len();
        }
        let covered = sheet.covered.take().unwrap_or_default();
        let note = format!("{covered} {source} changed meanwhile, {lost} of {count} left out.");
        assert!(lost <= count);
        sheet.covered = Some(note.trim_start().to_owned());
        Ok(())
    }
}

pub(crate) fn lose(db: &Saving<'_>, rows: &[u64]) -> Result<()> {
    assert!(rows.iter().all(|row| *row > 0));
    let lost = db.execute(LOST, [json!(rows).to_string()])?;
    assert!(lost == 0 || !rows.is_empty());
    Ok(())
}

pub(super) fn renew(
    db: &Saving<'_>,
    path: &str,
    version: &str,
    text: Option<&str>,
    added_by: &str,
) -> Result<Option<u64>> {
    assert_eq!(version.is_empty(), text.is_none());
    assert!(!path.is_empty());
    let replaced = db.execute(REPLACED, (path, version))?;
    let resting = rows::<Row>(db, RESTING, [path])?.into_iter();
    let is_said = |row: &Row| row.is_said(text.unwrap_or_default());
    let (said, left): (Vec<_>, Vec<_>) = resting.partition(is_said);
    let ids = |rows: Vec<Row>| rows.iter().map(|row| row.id).collect::<Vec<_>>();
    lose(db, &ids(left))?;
    if replaced > 0 {
        reopen(db, &ids(said))?;
    }
    let parts = match text {
        Some(text) if path.ends_with(SPEC) => vec![text],
        Some(text) => parts(text),
        None => vec![],
    };
    assert_eq!(parts.is_empty(), text.is_none());
    let mut first = None;
    for part in 0..parts.len() {
        let words = match parts.len() {
            1 if path == WHOLE => WORDS.to_owned(),
            1 if path == ACTIONS => LISTED.to_owned(),
            1 => path.to_owned(),
            _ => format!("{path}, part {}", part + 1),
        };
        let document = Document {
            path: path.to_owned(),
            oid: version.to_owned(),
            part: u32::try_from(part)?,
            action: None,
            seen: None,
        };
        let draft = Draft {
            parent: None,
            words,
            body: Body::Project(document),
            added_by: added_by.into(),
            run: None,
        };
        let id = add(db, &draft)?;
        first = first.or(Some(id));
    }
    Ok(first)
}
