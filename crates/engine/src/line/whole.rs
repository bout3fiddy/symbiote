use super::basis::{fitting, shelved};
use super::documents::renew;
use super::*;
use crate::Plan;
use crate::project::Basis;
use std::collections::BTreeMap;
use symbiote_core::line::{Known, is_due};

pub(super) const WHOLE: &str = ".";
pub(super) const WORDS: &str = "The application as a whole";
const TEXT_BYTES_MAX: usize = 160 * 1024;
const CODE_BYTES_MAX: usize = 24 * 1024;
const CODE_DEPTH_MAX: usize = 8;
const SENTENCES_MAX: u32 = 4096;
const SAID: &str = "WITH said AS (
        SELECT id, words, harm,
            coalesce(body ->> '$.source', body ->> '$.formula.file') AS source
        FROM line
        WHERE kind IN ('behaviour', 'invariant') AND source IS NOT NULL
            AND coalesce(outcome, '') NOT IN ('stale', 'declined', 'disputed')
    )";
const KNOWN: &str = ", last (id) AS (
        SELECT coalesce(max(id), 0) FROM line WHERE kind = 'project' AND body ->> '$.path' = ?1
    )
    SELECT json_object(
        'open', (SELECT count(*) FROM line
            WHERE kind IN ('project', 'behaviour') AND state <> 'done'),
        'sources', count(DISTINCT source),
        'sentences', count(*),
        'fresh', count(*) FILTER (WHERE said.id > last.id)
    ) FROM said, last";
const BOOKED: &str = "SELECT json_quote(count(*)) FROM book";
const REPLACED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND state <> 'taken'";
const SENTENCES: &str = "
    SELECT json_array(id, json_object('source', iif(source = '', 'Added by hand', source),
        'words', words)) FROM said WHERE id < ?1
    ORDER BY row_number() OVER (
        PARTITION BY source ORDER BY instr('critical high medium low', harm), id
    ), source LIMIT ?2";
const _: () = assert!(CODE_BYTES_MAX < TEXT_BYTES_MAX);

impl Repo {
    pub(super) fn step_back(&self, head: &str) -> Result<()> {
        assert!(!head.is_empty());
        if self.read::<u32>(&shelved(BOOKED), [])? != [0] {
            return Ok(());
        }
        let known = self.read::<Known>(&format!("{SAID}{KNOWN}"), [WHOLE])?;
        assert!(known.len() <= 1);
        if !known.first().is_some_and(is_due) {
            return Ok(());
        }
        self.change(|db| {
            db.execute(REPLACED, [WHOLE])?;
            renew(db, WHOLE, head, Some(""), SYMBIOTE).map(drop)
        })
    }

    pub(super) fn whole(&self, plan: &Plan, row: &Row) -> Result<Option<Basis>> {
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
