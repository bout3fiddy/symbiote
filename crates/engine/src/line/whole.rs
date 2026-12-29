use super::basis::{KNOWN_BYTES_MAX, KNOWN_MAX, fitting, shelved};
use super::documents::renew;
use super::*;
use crate::Plan;
use crate::project::{Basis, FILES_MAX, Inventory};
use std::collections::BTreeMap;
use symbiote_core::line::{Known, enough_new, is_due};

pub(super) const WHOLE: &str = ".";
pub(super) const WORDS: &str = "The application as a whole";
pub(super) const ACTIONS: &str = "./";
pub(super) const LISTED: &str = "What people do here";
const TEXT_BYTES_MAX: usize = 160 * 1024;
const ACTION_CATALOGUE_BYTES_MAX: usize = 160 * 1024;
const ACTION_ITEMS_MAX: u32 = 16_384;
const CODE_BYTES_MAX: usize = 24 * 1024;
const CODE_DEPTH_MAX: usize = 8;
const SOON_MS: u64 = 60 * 60 * 1000;
const SENTENCES_MAX: u32 = 4096;
const SAID: &str = "WITH said AS (
        SELECT id, words, harm,
            coalesce(body ->> '$.source', body ->> '$.formula.file') AS source
        FROM line
        WHERE kind IN ('behaviour', 'invariant') AND source IS NOT NULL
            AND body ->> '$.starts' IS NULL
            AND coalesce(outcome, '') NOT IN ('stale', 'declined', 'disputed')
    )";
const KNOWN: &str = ", last (id) AS (
        SELECT coalesce(max(id), 0) FROM line WHERE kind = 'project' AND body ->> '$.path' = ?1
            AND body ->> '$.action' IS NULL
    )
    SELECT json_object(
        'open', (SELECT count(*) FROM line
            WHERE kind IN ('project', 'behaviour') AND state <> 'done'),
        'sources', count(DISTINCT source),
        'sentences', count(*),
        'fresh', count(*) FILTER (WHERE said.id > last.id)
    ) FROM said, last";
const UNLISTED: &str = "SELECT json_quote(NOT EXISTS (SELECT 1 FROM line
    WHERE kind IN ('project', 'behaviour') AND state <> 'done'
        OR kind = 'project' AND body ->> '$.path' = ?1 AND outcome IS NOT 'stale'))";
const BOOKED: &str = "SELECT json_array(count(*), count(action)) FROM book";
const PATHS: &str = "SELECT json_quote(value ->> '$.path')
    FROM book JOIN ruled ON ruled.book = book.id JOIN place ON place.parent = ruled.id,
        json_each(place.body, '$.files')
    WHERE book.action = ?1 AND coalesce(place.outcome, '') NOT IN ('stale', 'declined', 'disputed')
    GROUP BY value ->> '$.path' ORDER BY count(*) DESC, value ->> '$.path' LIMIT ?2";
const READING: &str = "SELECT EXISTS (SELECT 1 FROM line
    WHERE kind IN ('project', 'behaviour') AND state <> 'done' AND body ->> '$.action' IS NULL
        AND body ->> '$.starts' IS NULL AND after_ms <= ?1)";
const RETIRED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND state = 'waiting' AND body ->> '$.action' IS NOT NULL
        AND body ->> '$.action' NOT IN (SELECT action FROM book WHERE action IS NOT NULL)";
const ACTED: &str = "last AS MATERIALIZED (
        SELECT id, state, body ->> '$.action' AS action, body ->> '$.seen' AS seen FROM line
        WHERE kind = 'project' AND outcome IS NOT 'stale' AND action IS NOT NULL
    ), item (book, id) AS (
        SELECT id, NULL FROM book UNION ALL SELECT book, id FROM ruled
    )
    SELECT json_array(book.action, last.id, count(item.id),
        count(item.id) FILTER (WHERE up.body ->> '$.action' IS NOT book.action), last.seen)
    FROM item JOIN book ON book.id = item.book LEFT JOIN last USING (action)
    LEFT JOIN line AS rule ON rule.id = item.id
    LEFT JOIN line AS up ON up.id = rule.parent
    WHERE book.action IS NOT NULL AND (last.id IS NULL OR last.state = 'done')
    GROUP BY book.action ORDER BY last.id, book.action LIMIT ?1";
const REPLACED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND state <> 'taken'
        AND body ->> '$.action' IS NULL";
const SENTENCES: &str = "
    SELECT json_array(id, json_object('source', iif(source = '', 'Added by hand', source),
        'words', words)) FROM said WHERE id < ?1
    ORDER BY row_number() OVER (
        PARTITION BY source ORDER BY instr('critical high medium low', harm), id
    ), source LIMIT ?2";
const _: () = assert!(CODE_BYTES_MAX < TEXT_BYTES_MAX);

type Asked = (String, Option<u64>, u32, u32, Option<u32>);

impl Repo {
    pub(super) fn step_back(&self, inventory: &Inventory) -> Result<()> {
        let head = &inventory.base.head;
        assert!(!head.is_empty());
        let counts = self.read::<(u32, u32)>(&shelved(BOOKED), [])?;
        let (books, actions) = counts[0];
        assert!(actions <= books);
        if actions > 0 {
            return self.change(|db| ask_actions(db, head));
        }
        if books > 0 {
            return Ok(());
        }
        let known = self.read::<Known>(&format!("{SAID}{KNOWN}"), [WHOLE])?;
        assert!(known.len() <= 1);
        let is_due = known.first().is_some_and(is_due);
        let is_large = || inventory.versions().len() > PLACES_MAX;
        let path = if is_due {
            WHOLE
        } else if self.read::<u8>(UNLISTED, [ACTIONS])? == [1] && is_large() {
            ACTIONS
        } else {
            return Ok(());
        };
        self.change(|db| {
            db.execute(REPLACED, [path])?;
            renew(db, path, head, Some(""), SYMBIOTE).map(drop)
        })
    }

    fn act(&self, plan: &Plan, row: &Row, action: &str) -> Result<Option<Basis>> {
        assert!(is_whole(row));
        let limits = (ACTION_ITEMS_MAX, ACTION_CATALOGUE_BYTES_MAX);
        let books = self.catalogue(None, Some(action), limits)?;
        let mut request = json!({"action":action, "catalogue":books, "code":outline(plan)});
        let action_paths = if let Body::Behaviour(told) = &row.body {
            request["starts"] = json!(told.starts);
            let paths: BTreeSet<_> = told.starts.iter().map(|said| &said.source).collect();
            paths.into_iter().cloned().collect()
        } else if books.iter().any(|book| book["own"] == true) {
            self.read(&shelved(PATHS), (action, FILES_MAX))?
        } else {
            return Ok(None);
        };
        assert!(action_paths.len() <= FILES_MAX);
        Ok(Some(Basis {
            rows: vec![row.clone()],
            action_paths,
            request,
            ..Basis::default()
        }))
    }

    fn list(&self, plan: &Plan, row: &Row) -> Result<Option<Basis>> {
        assert!(is_whole(row));
        let (books, _) = self.read::<(u32, u32)>(&shelved(BOOKED), [])?[0];
        if books > 0 {
            return Ok(None);
        }
        let known = self.known(Kind::Behaviour, None, KNOWN_BYTES_MAX[0])?;
        assert!(known.len() <= KNOWN_MAX as usize);
        Ok(Some(Basis {
            rows: vec![row.clone()],
            request: json!({"known":known, "code":outline(plan)}),
            ..Basis::default()
        }))
    }

    pub(super) fn whole(&self, plan: &Plan, row: &Row) -> Result<Option<Basis>> {
        let Body::Project(document) = &row.body else {
            return self.act(plan, row, &row.words);
        };
        if document.path == ACTIONS {
            return self.list(plan, row);
        }
        assert_eq!(document.path, WHOLE);
        if let Some(action) = &document.action {
            return self.act(plan, row, action);
        }
        let all: Vec<(u64, Said)> =
            self.read(&format!("{SAID}{SENTENCES}"), (row.id, SENTENCES_MAX))?;
        let count = all.len();
        let bytes = |(_, said): &(u64, Said)| said.words.len() + said.source.len();
        let sentences: BTreeMap<_, _> = fitting(all, TEXT_BYTES_MAX, bytes).into_iter().collect();
        let mut documents: BTreeMap<&str, String> = BTreeMap::new();
        for (number, said) in &sentences {
            let text = documents.entry(&said.source).or_default();
            *text += &format!("{number}. {}\n", said.words);
        }
        if documents.len() < 2 {
            return Ok(None);
        }
        let documents = documents.iter();
        let text = documents.map(|(source, said)| format!("{source}\n{said}\n"));
        assert!(count >= sentences.len());
        Ok(Some(Basis {
            rows: vec![row.clone()],
            source: None,
            text: text.collect(),
            request: json!({"sentences": count, "code": outline(plan)}),
            sentences,
            ..Basis::default()
        }))
    }
}

pub(super) fn is_whole(row: &Row) -> bool {
    assert!(row.id > 0);
    assert!(!row.words.is_empty());
    match &row.body {
        Body::Project(document) => [WHOLE, ACTIONS].contains(&&*document.path),
        Body::Behaviour(told) => !told.starts.is_empty(),
        _ => false,
    }
}

pub(super) fn retire_actions(db: &Saving<'_>) -> Result<()> {
    assert!(!db.is_autocommit());
    let retired = db.execute(&shelved(RETIRED), [])?;
    assert!(retired <= OPEN_MAX as usize);
    Ok(())
}

fn ask_actions(db: &Saving<'_>, head: &str) -> Result<()> {
    assert!(!head.is_empty());
    let soon = crate::now_ms()? + SOON_MS;
    if db.query_row(READING, [soon], |row| row.get::<_, bool>(0))? {
        return Ok(());
    }
    let shelves = shelves("NOT MATERIALIZED");
    let sql = format!("WITH {shelves}, {ACTED}");
    let actions = rows::<Asked>(db, &sql, [OPEN_MAX])?;
    assert!(actions.len() <= OPEN_MAX as usize);
    for (action, last, count, others, seen) in actions {
        let fresh = others.saturating_sub(seen.unwrap_or(0));
        if action.trim().is_empty() || last.is_some() && !enough_new(count, fresh) {
            continue;
        }
        if let Some(id) = last {
            let stale = "UPDATE line SET outcome = 'stale' WHERE id = ?1 AND state = 'done'";
            assert_eq!(db.execute(stale, [id])?, 1);
        }
        let document = Document {
            path: WHOLE.into(),
            oid: head.into(),
            part: 0,
            action: Some(action.clone()),
            seen: Some(others),
        };
        let draft = Draft {
            parent: None,
            words: action,
            body: Body::Project(document),
            added_by: SYMBIOTE.into(),
            run: None,
        };
        let id = add(db, &draft)?;
        assert!(last.is_none_or(|last| id > last));
    }
    Ok(())
}

fn outline(plan: &Plan) -> BTreeSet<String> {
    let folded = |depth: usize| -> BTreeSet<String> {
        let parts = |path: &String| path.split('/').take(depth).collect::<Vec<_>>().join("/");
        plan.editable.keys().map(parts).collect()
    };
    let bytes = |names: &BTreeSet<String>| names.iter().map(String::len).sum::<usize>();
    let mut outlines = (1..=CODE_DEPTH_MAX).rev().map(folded);
    let names = outlines.find(|names| bytes(names) <= CODE_BYTES_MAX);
    let names = names.unwrap_or_default();
    assert!(names.len() <= plan.editable.len());
    assert!(bytes(&names) <= CODE_BYTES_MAX);
    names
}
