use super::*;
use database::rows;
use rusqlite::Connection;
use std::cmp::Reverse;
use symbiote_core::clipped;

pub(super) const SAVED: &str = "SELECT value FROM line, json_each(body, '$.reading')
    WHERE line.id IN (SELECT value FROM json_each(?1)) AND value -> '$.item.file' IS NOT NULL";
const KEEP: &str = "UPDATE line SET body = CASE WHEN id = ?1
        THEN json_set(body, '$.reading', json(?2)) ELSE json_remove(body, '$.reading') END
    WHERE id IN (SELECT value FROM json_each(?3))
        AND (id = ?1 OR body -> '$.reading' IS NOT NULL)";
const COPY: &str =
    "UPDATE line SET body = json_set(line.body, '$.reading', host.body -> '$.reading')
    FROM line AS host WHERE host.id = ?1 AND line.id = ?2 AND host.body -> '$.reading' IS NOT NULL";

#[derive(Default, Serialize)]
pub(crate) struct Reading(Vec<Entry>);

#[derive(Serialize, Deserialize)]
struct Entry {
    at: u64,
    uses: u64,
    item: Item,
}

#[derive(Serialize, Deserialize)]
struct Item {
    file: Excerpt,
}

#[derive(Serialize, Deserialize)]
struct Excerpt {
    path: String,
    oid: String,
    test: bool,
    bytes: usize,
    excerpt: String,
}

impl Reading {
    pub(super) fn load(
        db: &Connection,
        bugs: &[u64],
        plan: &Plan,
        sheet: &mut Sheet,
    ) -> Result<Self> {
        assert!(!bugs.is_empty());
        let mut own = Self(rows(db, SAVED, [json!(bugs).to_string()])?);
        own.0.retain(|entry| {
            let file = &entry.item.file;
            plan.undo.is_none()
                && plan.context.contains(&file.path)
                && plan.oid(&file.path) == Some(&file.oid)
        });
        own.fit();
        sheet.reading = own.0.iter().map(|e| json!(e.item)).collect();
        assert_eq!(sheet.reading.len(), own.0.len());
        Ok(own)
    }

    fn fit(&mut self) {
        self.0.sort_by_key(|e| Reverse((e.at, e.uses)));
        let mut room = PAGE_BYTES - 2;
        let mut seen = BTreeSet::new();
        self.0.retain_mut(|entry| {
            if !seen.insert(entry.item.file.path.clone()) {
                return false;
            }
            let mut bytes = json!(entry).to_string().len() + 1;
            if bytes > room {
                let excerpt = &mut entry.item.file.excerpt;
                let left = excerpt.len().saturating_sub(bytes - room);
                excerpt.truncate(clipped(excerpt, left).len());
                bytes = json!(entry).to_string().len() + 1;
            }
            let Some(left) = room.checked_sub(bytes) else {
                return false;
            };
            room = left;
            true
        });
        assert!(room < PAGE_BYTES);
        assert!(self.0.is_sorted_by_key(|entry| Reverse(entry.at)));
    }

    pub(crate) fn observe(&mut self, plan: &Plan, snapshot: &Snapshot, sheet: &Sheet) {
        if sheet.cases.is_empty() {
            return;
        }
        let Some(origin) = &sheet.origin else { return };
        let at = origin.attempt;
        let mut paths = BTreeMap::<&String, u64>::new();
        for path in sheet.meter.calls.iter().flat_map(|call| &call.reads) {
            *paths.entry(path).or_default() += 1;
        }
        let mut paths = Vec::from_iter(paths);
        paths.sort_by_key(|(_, uses)| Reverse(*uses));
        let mut room = PAGE_BYTES;
        for (path, uses) in paths {
            if room == 0 || plan.undo.is_some() {
                break;
            }
            let known = self.0.iter_mut().find(|e| e.item.file.path == *path);
            if let Some(known) = known {
                known.uses = known.uses.saturating_add(uses);
                known.at = at;
            } else if let Some(file) = file(plan, snapshot, path, &mut room) {
                let item = Item { file };
                self.0.push(Entry { at, uses, item });
            }
        }
        self.fit();
        assert!(self.0.iter().all(|e| e.uses > 0));
        assert!(self.0.iter().all(|e| e.at > 0));
    }

    pub(crate) fn save(&self, db: &Saving<'_>, sheet: &Sheet) -> Result<()> {
        if self.0.is_empty() || sheet.cases.is_empty() {
            return Ok(());
        }
        let bugs = &sheet.cases[0]["chunk"];
        let lead = bugs[0].as_u64().context("missing lead bug")?;
        assert_eq!(bugs.as_array().map(Vec::len), Some(sheet.cases.len()));
        let saved = database::record(self, PAGE_BYTES)?;
        let changed = db.execute(KEEP, (lead, saved, bugs.to_string()))?;
        assert!(changed <= sheet.cases.len());
        Ok(())
    }

    pub(crate) fn copy(db: &Saving<'_>, host: &Trace, run: &Trace) -> Result<()> {
        assert_ne!(host.run.id, run.run.id);
        let copied = db.execute(COPY, (host.run.bug, run.run.bug))?;
        assert!(copied <= 1);
        Ok(())
    }
}

fn file(plan: &Plan, snapshot: &Snapshot, path: &str, room: &mut usize) -> Option<Excerpt> {
    if path.is_empty() || !plan.context.iter().any(|name| name == path) {
        return None;
    }
    let oid = plan.oid(path)?.to_owned();
    let test = plan.recipe.is_test(path);
    let source = if path == plan.target {
        snapshot.source.clone()
    } else {
        project::snapshot_source(snapshot.path(), path).ok()?
    };
    let excerpt = clipped(&source, *room).to_owned();
    *room -= excerpt.len();
    assert!(excerpt.len() <= PAGE_BYTES);
    assert!(source.starts_with(&excerpt));
    Some(Excerpt {
        path: path.into(),
        oid,
        test,
        bytes: source.len(),
        excerpt,
    })
}
