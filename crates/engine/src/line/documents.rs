use super::*;
use crate::project::{CONFIGURATION, Inventory, SPEC};
use symbiote_core::clipped;
use symbiote_core::intent::{checked_names, definition, is_same, says};

const PART_BYTES_MAX: usize = 8 * 1024;
const REPLACED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND body ->> '$.oid' <> ?2
        AND outcome IS NOT 'stale'
        AND (state = 'waiting' OR state = 'done' AND NOT EXISTS (
            SELECT 1 FROM line WHERE state = 'taken' AND kind IN ('behaviour', 'invariant')))";
const RESTING: &str = "SELECT record FROM line
    WHERE kind IN ('behaviour', 'invariant')
        AND ?1 IN (body ->> '$.source', body ->> '$.formula.file')";
const LOST: &str = "WITH RECURSIVE below (id) AS (
        SELECT value FROM json_each(?1)
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
    )
    UPDATE line SET state = 'done', outcome = 'stale'
    WHERE id IN (SELECT id FROM below) AND (
        state = 'waiting' AND kind <> 'bug'
        OR state = 'done' AND kind IN ('behaviour', 'invariant') AND outcome <> 'declined'
    )";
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

impl Row {
    pub(super) fn is_said(&self, text: &str) -> bool {
        assert!(!self.words.is_empty());
        match &self.body {
            Body::Behaviour(told) => told.quote.is_empty() || says(text, &told.quote),
            Body::Invariant(told) => told.formula.as_ref().is_none_or(|formula| {
                let (module, by) = text.rsplit_once(CONFIGURATION).unwrap_or((text, ""));
                let now = definition(module, &formula.name);
                checked_names(by).contains(&formula.name) && is_same(&now, &formula.definition)
            }),
            Body::Project(_) | Body::Files(_) | Body::Bug(_) => true,
        }
    }
}

impl Repo {
    pub(crate) fn study(&self, inventory: &Inventory) -> Result<()> {
        let sql = "SELECT DISTINCT json_array(body ->> '$.path', body ->> '$.oid') FROM line
            WHERE kind = 'project' AND coalesce(outcome, '') <> 'stale'";
        let known: BTreeSet<(String, String)> = self.read(sql, [])?.into_iter().collect();
        let mut found = inventory.documents();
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
            return Ok(());
        }
        self.change(|db| {
            let mut changed = changed.iter();
            changed.try_for_each(|(path, version, text)| renew(db, path, version, text.as_deref()))
        })
    }
}

pub(crate) fn lose(db: &Saving<'_>, rows: &[u64]) -> Result<()> {
    assert!(rows.iter().all(|row| *row > 0));
    let lost = db.execute(LOST, [json!(rows).to_string()])?;
    assert!(lost == 0 || !rows.is_empty());
    Ok(())
}

fn renew(db: &Saving<'_>, path: &str, version: &str, text: Option<&str>) -> Result<()> {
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
    for part in 0..parts.len() {
        let words = match parts.len() {
            1 => path.to_owned(),
            _ => format!("{path}, part {}", part + 1),
        };
        let document = Document {
            path: path.to_owned(),
            oid: version.to_owned(),
            part: u32::try_from(part)?,
        };
        let draft = Draft {
            parent: None,
            words,
            body: Body::Project(document),
            added_by: SYMBIOTE.into(),
        };
        add(db, &draft)?;
    }
    Ok(())
}
