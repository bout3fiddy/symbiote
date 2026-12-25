use super::basis::{KNOWN_BYTES_MAX, KNOWN_MAX, fitting};
use super::*;
use crate::Plan;
use crate::project::Basis;
use std::collections::BTreeMap;
use symbiote_core::line::{Known, is_due};

pub(super) const WHOLE: &str = ".";
const WORDS: &str = "The application as a whole";
const TEXT_BYTES_MAX: usize = 160 * 1024;
const CODE_BYTES_MAX: usize = 24 * 1024;
const CODE_DEPTH_MAX: usize = 8;
const SENTENCES_MAX: u32 = 4096;
const KNOWN: &str = "WITH said AS (
        SELECT id, coalesce(body ->> '$.source', body ->> '$.formula.file') AS source FROM line
        WHERE kind IN ('behaviour', 'invariant') AND source IS NOT NULL
            AND coalesce(outcome, '') NOT IN ('stale', 'declined')
    ),
    last (id) AS (
        SELECT coalesce(max(id), 0) FROM line WHERE kind = 'project' AND body ->> '$.path' = ?1
    )
    SELECT json_object(
        'open', (SELECT count(*) FROM line
            WHERE kind IN ('project', 'behaviour') AND state <> 'done'),
        'sources', count(DISTINCT source),
        'sentences', count(*),
        'fresh', count(*) FILTER (WHERE said.id > last.id)
    ) FROM said, last";
const REPLACED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'project' AND body ->> '$.path' = ?1 AND state <> 'taken'";
const SENTENCES: &str = "WITH said AS (
        SELECT id, words, harm,
            coalesce(body ->> '$.source', body ->> '$.formula.file') AS source
        FROM line
        WHERE kind IN ('behaviour', 'invariant') AND source IS NOT NULL
            AND coalesce(outcome, '') NOT IN ('stale', 'declined') AND id < ?1
    )
    SELECT json_array(id, json_object('source', source, 'words', words)) FROM said
    ORDER BY row_number() OVER (
        PARTITION BY source ORDER BY instr('critical high medium low', harm), id
    ), source LIMIT ?2";
const WIDE: &str = "SELECT json_array(json(record), iif(outcome = 'declined', iif(EXISTS (
            SELECT 1 FROM line AS files WHERE files.parent = line.id AND files.outcome = 'declined'
        ), ' (declined by two judges)', ' (declined by a person)'), '')) FROM line
    WHERE kind = 'invariant' AND body ->> '$.spans' IS NOT NULL AND outcome IS NOT 'stale'
    ORDER BY id DESC LIMIT ?1";
const _: () = assert!(CODE_BYTES_MAX < TEXT_BYTES_MAX);

impl Repo {
    pub(super) fn step_back(&self, head: &str) -> Result<()> {
        assert!(!head.is_empty());
        let known = self.read::<Known>(KNOWN, [WHOLE])?;
        assert!(known.len() <= 1);
        if !known.first().is_some_and(is_due) {
            return Ok(());
        }
        let (path, oid) = (WHOLE.to_owned(), head.to_owned());
        let draft = Draft {
            parent: None,
            words: WORDS.into(),
            body: Body::Project(Document { path, oid, part: 0 }),
            added_by: SYMBIOTE.into(),
            run: None,
        };
        self.change(|db| {
            db.execute(REPLACED, [WHOLE])?;
            add(db, &draft).map(drop)
        })
    }

    pub(super) fn whole(&self, plan: &Plan, row: &Row) -> Result<Option<Basis>> {
        let all: Vec<(u64, Said)> = self.read(SENTENCES, (row.id, SENTENCES_MAX))?;
        let count = all.len();
        let is_said = |span: &&Said| all.iter().any(|(_, said)| said.words == span.words);
        let known = self.read::<(Row, String)>(WIDE, [KNOWN_MAX])?;
        let known = known.iter().map(|(rule, mark)| {
            let Body::Invariant(Invariant { spans, harm, .. }) = &rule.body else {
                bail!("row {} is no invariant", rule.id);
            };
            let (stands, gone): (Vec<_>, Vec<_>) = spans.iter().partition(is_said);
            let words =
                |all: Vec<&Said>| all.iter().map(|one| json!(one.words)).collect::<Vec<_>>();
            Ok(json!({"name": rule.id.to_string(), "harm": harm,
                "words": format!("{}{mark}", rule.words),
                "rests_on": words(stands), "no_longer_said": words(gone)}))
        });
        let known = known.collect::<Result<Vec<_>>>()?;
        let known = fitting(known, KNOWN_BYTES_MAX[1], |rule| rule.to_string().len());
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
        let names = known.iter().filter_map(|rule| rule["name"].as_str());
        assert!(count >= sentences.len());
        Ok(Some(Basis {
            words: row.words.clone(),
            source: None,
            text: text.collect(),
            checks: names.map(str::to_owned).collect(),
            request: json!({"known": known, "sentences": count, "code": outline(plan)}),
            sentences,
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
