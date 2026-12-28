use super::documents::{READ_AGAIN, RESTING, lose, parts, unruled};
use super::looks::{conclude, ending, fixes, refusals, refuse, tries};
use super::rule::resting;
use super::whole::WHOLE;
use super::*;
use crate::project::{Basis, CONFIGURATION, SPEC, Source};
use crate::{Plan, Ticket, bugs};
use serde_json::{Map, Value};
use symbiote_core::intent::{Entry, Filing, INVARIANTS_MAX, NewBook, definition, plain, says};
use symbiote_core::line::{LOOKS_MAX, STANDING, due_again};
use symbiote_core::{Lens, Outcome::Disputed, Step, clipped};

pub(super) const KNOWN_BYTES_MAX: [usize; 2] = [24 * 1024, 48 * 1024];
pub(super) const KNOWN_MAX: u32 = 1024;
const RULES_MAX: u32 = 4;
const SIBLINGS_MAX: u32 = 64;
const KNOWN: &str = "SELECT json_quote(line.words
        || coalesce(' (' || (line.body ->> '$.formula.name') || ' in '
            || (line.body ->> '$.formula.file') || ')', '')
        || iif(line.outcome = 'declined', ' (declined'
            || coalesce(': ' || (line.body ->> '$.wrong'), ' by a person') || ')', ''))
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    WHERE line.kind = ?1 AND line.added_by <> 'symbiote'
        AND coalesce(line.outcome, '') <> 'stale' AND (line.body ->> '$.spans' IS NULL
            OR line.outcome = 'declined' AND line.body ->> '$.book' IS NOT NULL)
    ORDER BY line.outcome IS NOT 'declined', ?2 IS NOT coalesce(line.body ->> '$.source',
        line.body ->> '$.formula.file', up.body ->> '$.source'), line.id DESC
    LIMIT ?3";
const HEAD: &str = "SELECT json_quote(head) FROM cases WHERE example = ?1";
const ALONG: &str = "SELECT json_array(json(near.record), head)
    FROM line JOIN line AS near ON near.parent = line.parent
        AND near.kind = line.kind AND near.state = line.state AND near.added_by = line.added_by
    LEFT JOIN cases ON example = near.id
    WHERE line.id = ?1 AND near.id <> ?1 AND line.kind = 'invariant'
        AND near.body ->> '$.spans' IS NULL AND iif(line.state = 'taken', near.run = line.run,
            line.tries + near.tries = 0 AND near.after_ms <= ?2)
    ORDER BY near.id LIMIT ?3";
const HELD: &str = "SELECT record FROM line WHERE run = ?1 AND state = 'taken' ORDER BY id";
const LET_GO: &str = "UPDATE line SET state = 'waiting', tries = 0, after_ms = ?3
    WHERE run = ?1 AND id <> ?2 AND state = 'taken' AND kind = 'invariant'";
const SIBLINGS: &str = "SELECT json_quote(near.body ->> '$.quote')
    FROM line JOIN line AS near ON near.parent = line.parent
    WHERE line.id = ?1 AND near.id <> ?1 AND near.kind = 'behaviour'
        AND near.outcome IS NOT 'stale' AND near.body ->> '$.quote' <> ''
    ORDER BY near.id LIMIT ?2";
const WIDER: &str = "SELECT json_object('words', ruled.words, 'book', book.words,
        'spans', json(ruled.spans))
    FROM ruled JOIN book ON book.id = ruled.book WHERE ruled.id = ?1";
const WIDER_WORDS_BYTES_MAX: usize = 2 * 1024;
const WIDER_SPANS_BYTES_MAX: usize = 4 * 1024;
const SHELF: &str = "SELECT json_array(id, coalesce(name, words)) FROM book
    ORDER BY id LIMIT ?1";
const SHELVED: &str = "SELECT json_array(book, id, words) FROM ruled
    ORDER BY row_number() OVER (PARTITION BY book ORDER BY id), book LIMIT ?1";
const NAME_BYTES_MAX: usize = 160;
const TITLES: &str = "SELECT json_array(id, coalesce(name, words), words) FROM book ORDER BY id";
const FILABLE: &str = "SELECT json_array(
        coalesce(line.body ->> '$.formula.file', up.body ->> '$.source', ''),
        coalesce(nullif(line.body ->> '$.formula.definition', ''),
            nullif(up.body ->> '$.quote', '')), line.harm)
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    WHERE line.id = ?1 AND line.kind = 'invariant' AND line.body ->> '$.spans' IS NULL
        AND line.added_by NOT IN (SELECT value FROM json_each(?2))
        AND coalesce(line.outcome, '') NOT IN ('stale', 'declined', 'disputed')
        AND line.id NOT IN (SELECT example FROM cases)";
const AS_EXAMPLE: &str = "UPDATE line
    SET body = json_set(json_remove(body, '$.book'), '$.case_of', ?2)
    WHERE id = ?1 AND ?2 IN (SELECT id FROM ruled)";
const AS_RULE: &str = "UPDATE line
    SET body = json_set(json_remove(body, '$.case_of'), '$.book', ?2,
        '$.spans', json_array(json(?3)))
    WHERE id = ?1 AND ?2 IN (SELECT id FROM book)";
const STATED: &str = "SELECT json_quote(id) FROM line
    WHERE kind = 'invariant' AND same = ?1
        AND (state <> 'done' OR kind NOT IN ('bug', 'files') AND outcome <> 'stale')";
const OPENED: &str = "UPDATE line SET state = 'done', outcome = 'written'
    WHERE id = ?1 AND state = 'waiting' AND body ->> '$.book' IS NULL
        AND body ->> '$.case_of' IS NULL";
const PUT_OFF: &str = "UPDATE line SET misses = ?2, after_ms = ?3
    WHERE id = ?1 AND state = 'waiting'";
const IS_BUG: &str = "SELECT kind = 'bug' FROM line WHERE id = ?1";
const UNTRIED: &str = "UPDATE line SET tries = tries - 1
    WHERE id = ?1 AND state = 'taken' AND run = ?2
        AND NOT EXISTS (SELECT 1 FROM line WHERE kind = 'bug' AND body ->> '$.hunt' = ?2)";
const _: () = assert!(KNOWN_BYTES_MAX[0] < KNOWN_BYTES_MAX[1]);

type Filable = (String, Option<String>, Severity);

#[derive(Deserialize)]
struct Wider {
    words: String,
    book: String,
    spans: Vec<Said>,
}

impl Row {
    pub(crate) fn step(&self) -> Option<Step> {
        assert!(self.id > 0);
        assert!(!self.words.is_empty());
        Some(match &self.body {
            Body::Project(document) if document.path.ends_with(SPEC) => Step::Derive,
            Body::Project(document) if document.path == WHOLE => Step::Derive,
            Body::Project(_) => Step::Read,
            Body::Behaviour(_) => Step::Derive,
            Body::Invariant(_) => Step::Find,
            Body::Files(_) => Step::Hunt,
            Body::Bug(bug) if bug.claim.is_none() => Step::Find,
            _ => return None,
        })
    }

    fn tell(&self, told: &mut Map<String, Value>) {
        assert!(!self.words.is_empty());
        let is_learnt = told.contains_key("behaviour");
        let mut tell = |key: &str, value: Value| {
            if !value.is_null() {
                told.entry(key).or_insert(value);
            }
        };
        match &self.body {
            Body::Project(document) if document.path == WHOLE => {}
            Body::Project(document) => tell("source", json!(document.path)),
            Body::Behaviour(behaviour) => {
                tell("behaviour", json!(self.words));
                let quote = Some(&behaviour.quote).filter(|quote| !quote.is_empty());
                tell("quote", json!(quote));
                let source = Some(&behaviour.source).filter(|source| !source.is_empty());
                tell("source", json!(source));
            }
            Body::Invariant(invariant) => {
                tell("invariant", json!(self.words));
                tell("harm", json!(invariant.harm));
                let spans = Some(&invariant.spans).filter(|spans| !spans.is_empty());
                tell("spans", json!(spans));
                let formula = invariant.formula.as_ref();
                tell("formula", json!(formula.map(|formula| &formula.name)));
                tell("source", json!(formula.map(|formula| &formula.file)));
                tell(
                    "definition",
                    json!(formula.map(|formula| &formula.definition)),
                );
            }
            Body::Files(place) => {
                let file = |file: &Place| json!({"path": file.path, "why": file.why});
                tell("invariant", json!(self.words));
                tell("how", json!(place.how));
                tell("files", place.files.iter().map(file).collect());
            }
            Body::Bug(bug) if is_learnt => {
                let claim = bug.claim.as_ref().and_then(|claim| claim.claim.as_ref());
                let said = claim.map_or(String::new(), |claim| format!("\n{claim}"));
                tell("fixed", json!(format!("{}{said}", self.words)));
            }
            Body::Bug(bug) => {
                let report = self.report();
                tell("report", json!(report));
                tell("named", json!(report.and(bug.target.as_ref())));
            }
            _ => {}
        }
    }
}

fn told(rows: &[Row]) -> Map<String, Value> {
    let mut told = Map::new();
    assert!(rows.len() <= ABOVE_MAX);
    rows.iter().for_each(|row| row.tell(&mut told));
    if told.contains_key("report") {
        told.remove("invariant");
    }
    assert!(told.values().all(|value| !value.is_null()));
    told
}

pub(super) fn fitting<T>(all: Vec<T>, bytes_max: usize, bytes: impl Fn(&T) -> usize) -> Vec<T> {
    let (count, mut used) = (all.len(), 0);
    let fits = |one: &T| {
        used += bytes(one);
        used <= bytes_max
    };
    let all: Vec<_> = all.into_iter().take_while(fits).collect();
    assert!(all.len() <= count);
    assert!(all.iter().map(&bytes).sum::<usize>() <= bytes_max);
    all
}

fn person(rows: &[Row]) -> &str {
    assert!(rows.len() <= ABOVE_MAX);
    let mut below = rows.iter().take_while(|row| row.step().is_none());
    let bug = below.find(|row| row.bug().is_ok_and(|bug| bug.undo.is_none()));
    let heard = bug.filter(|bug| bug.added_by == AGENT);
    assert!(heard.is_none_or(|bug| !bug.words.is_empty()));
    heard.map_or("", |bug| &bug.words)
}

fn passage(row: &Row, text: String) -> String {
    assert!(row.step().is_some());
    assert!(!row.words.is_empty());
    match &row.body {
        Body::Project(document) if row.step() == Some(Step::Read) => {
            let part = parts(&text).get(document.part as usize).copied();
            part.unwrap_or_default().to_owned()
        }
        Body::Behaviour(told) => {
            let parts = parts(&text);
            let pairs = parts.windows(2).map(|two| two.concat());
            let mut parts = parts.iter().map(|part| (*part).to_owned()).chain(pairs);
            let held = parts.find(|part| says(part, &told.quote));
            held.unwrap_or_else(|| format!("{}\n{}", row.words, told.quote))
        }
        _ => text,
    }
}

pub(crate) fn standing(rows: &[Row]) -> Option<Lens> {
    let rows = resting(rows);
    let is_said = |words: &str| rows.iter().any(|row| row.words == words);
    let mut said = STANDING.iter().filter(|(_, words)| is_said(words));
    let lens = said.next().map(|(lens, _)| *lens);
    assert!(said.next().is_none());
    assert!(rows.len() <= ABOVE_MAX);
    lens
}

fn others(place: &Files, plan: &Plan) -> Vec<Source> {
    let paths = place.files.iter().map(|file| &file.path);
    let paths = paths.filter(|path| **path != plan.target);
    let known = paths.filter_map(|path| plan.editable.get_key_value(path));
    let others = known.map(|(path, mode)| Source {
        path: path.clone(),
        mode: mode.clone(),
    });
    let others: Vec<_> = others.collect();
    assert!(others.len() <= place.files.len());
    assert!(others.iter().all(|other| other.path != plan.target));
    others
}

impl Plan {
    fn turn_to(&mut self, source: Option<String>) {
        assert!(self.basis.is_none());
        self.target = source.unwrap_or_else(|| WHOLE.into());
        self.hunter_model = None;
        self.companions.clear();
        assert!(!self.target.is_empty());
    }
}

impl Repo {
    pub(crate) fn rest_on(&self, plan: &mut Plan, rows: &[Row]) -> Result<bool> {
        assert!(plan.basis.is_none());
        if standing(rows).is_some() {
            return Ok(true);
        }
        let (all, rows) = (rows, resting(rows));
        self.overrule(plan, all)?;
        let Some((row, step)) = rows.first().and_then(|row| Some((row, row.step()?))) else {
            let request = self.told_of(all, all)?;
            plan.basis = (!request.is_empty()).then(|| Basis {
                request: Value::Object(request),
                ..Basis::default()
            });
            return Ok(true);
        };
        if matches!(&row.body, Body::Project(document) if document.path == WHOLE) {
            let Some(basis) = self.whole(plan, row)? else {
                return Ok(false);
            };
            plan.turn_to(None);
            plan.basis = Some(basis);
            return Ok(true);
        }
        let request = json!(self.told_of(&rows[usize::from(step == Step::Find)..], all)?);
        let source = request["source"].as_str().map(str::to_owned);
        let source = source.filter(|path| plan.documents.contains_key(path));
        let version = source.as_ref().map(|path| plan.documents[path].as_str());
        let text = version.map(|version| self.document(version)).transpose()?;
        let is_now = |one: &Row| match (&one.body, &text) {
            (Body::Project(document), _) => one.id != row.id || version == Some(&document.oid),
            (_, Some(text)) => one.is_said(text),
            (_, None) => true,
        };
        if !rows.iter().all(is_now) {
            return Ok(false);
        }
        let text = text.unwrap_or_default();
        let mut basis = Basis {
            rows: vec![row.clone()],
            source,
            request,
            ..Basis::default()
        };
        if basis.request["report"].is_string() || basis.request["automated"].is_object() {
            plan.advice.open_findings.clear();
        }
        if let Body::Files(place) = &row.body {
            let is_said = |row: &&Row| matches!(row.body, Body::Behaviour(_));
            let said = rows.iter().find(is_said);
            basis.text = said.map_or_else(String::new, |said| passage(said, text));
            let looks = self.looks(row.id)?;
            let more = [
                ("passage", json!(basis.text)),
                ("person", json!(person(all))),
                ("refused", json!(refusals(&looks))),
                ("repaired", json!(fixes(&looks))),
            ];
            let is_told = |(_, told): &(&str, Value)| *told != json!("") && *told != json!([]);
            let more = more.into_iter().filter(is_told);
            more.for_each(|(key, told)| basis.request[key] = told);
            plan.companions = others(place, plan);
        } else {
            basis.text = passage(row, text);
            self.asks(step, &mut basis)?;
            plan.turn_to(basis.source.clone());
        }
        plan.basis = Some(basis);
        assert!(!plan.target.is_empty());
        Ok(true)
    }

    fn told_of(&self, rows: &[Row], all: &[Row]) -> Result<Map<String, Value>> {
        assert!(rows.len() <= all.len());
        assert!(all.len() <= ABOVE_MAX);
        let mut told = told(rows);
        if let Some(automated) = self.automated(all)? {
            told.insert("automated".into(), automated);
        }
        if told.contains_key("invariant")
            && let Some(rule) = self.widened(rows)?
        {
            told.insert("rule".into(), rule);
        }
        Ok(told)
    }

    fn widened(&self, rows: &[Row]) -> Result<Option<Value>> {
        assert!(rows.len() <= ABOVE_MAX);
        let named = |row: &Row| match &row.body {
            Body::Invariant(invariant) => invariant.case_of,
            _ => None,
        };
        let tried = rows.iter().find_map(named);
        let Some(rule) = tried.filter(|rule| rule % 2 == 1) else {
            return Ok(None);
        };
        let wider = self.read::<Wider>(&shelved(WIDER), [rule])?.pop();
        Ok(wider.map(|wider| {
            let bytes = |said: &Said| said.source.len() + said.words.len();
            let spans = fitting(wider.spans, WIDER_SPANS_BYTES_MAX, bytes);
            let words = clipped(&wider.words, WIDER_WORDS_BYTES_MAX);
            let book = clipped(&wider.book, WIDER_WORDS_BYTES_MAX);
            assert!(!words.is_empty());
            json!({"words": words, "book": book, "spans": spans})
        }))
    }

    fn asks(&self, step: Step, basis: &mut Basis) -> Result<()> {
        assert!(step.is_front());
        assert_eq!(basis.rows.len(), 1);
        let (row, source) = (&basis.rows[0], basis.source.as_deref());
        let (text, request) = (&basis.text, &mut basis.request);
        match step {
            Step::Read => {
                let known = self.known(Kind::Behaviour, source, KNOWN_BYTES_MAX[0])?;
                request["known"] = json!(known);
            }
            Step::Derive if matches!(row.body, Body::Project(_)) => {
                if text.contains(CONFIGURATION) {
                    basis.checks = unruled(&self.read(RESTING, [source])?, text);
                    request["checks"] = json!(basis.checks);
                    let source = source.unwrap_or_default();
                    let refused = self.misread(source, text, &basis.checks)?;
                    if !refused.is_empty() {
                        request["refused"] = json!(refused);
                    }
                }
            }
            Step::Derive => {
                let known = self.known(Kind::Invariant, source, KNOWN_BYTES_MAX[1])?;
                request["known"] = json!(known);
                let others = self.read::<String>(SIBLINGS, (row.id, SIBLINGS_MAX))?;
                request["others"] = json!(others);
            }
            _ => {
                let along = self.along(row.id, text)?;
                basis.rows.extend(along);
                let rules = basis.rows.iter().map(|rule| {
                    let alone = std::slice::from_ref(rule);
                    let mut told = told(alone);
                    if let Some(wider) = self.widened(alone)? {
                        told.insert("rule".into(), wider);
                    }
                    let refused = refusals(&self.looks(rule.id)?);
                    told.extend([
                        ("row".into(), json!(rule.id)),
                        ("refused".into(), json!(refused)),
                    ]);
                    Ok(Value::Object(told))
                });
                request["rules"] = rules.collect::<Result<_>>()?;
            }
        }
        assert!(basis.checks.is_empty() || step == Step::Derive);
        assert!(basis.rows.len() <= RULES_MAX as usize);
        if step == Step::Read {
            return Ok(());
        }
        let mut is_unfiled = step == Step::Derive;
        if step == Step::Find {
            for row in &basis.rows {
                let asked = (row.id, json!(NO_MODELS).to_string());
                let filable = self.read::<Filable>(&shelved(FILABLE), asked)?;
                is_unfiled |= !filable.is_empty();
            }
        }
        if is_unfiled {
            basis.request["books"] = json!(self.catalogue()?);
        }
        Ok(())
    }

    fn catalogue(&self) -> Result<Vec<Value>> {
        let bytes_max = KNOWN_BYTES_MAX[1];
        let books = self.read::<(u64, String)>(&shelved(SHELF), [KNOWN_MAX])?;
        let books = books.into_iter().map(|(book, name)| {
            let name = clipped(&name, NAME_BYTES_MAX);
            json!({"book": book, "name": name, "rules": {}})
        });
        let bytes = |book: &Value| book.to_string().len() + 1;
        let mut books = fitting(books.collect(), bytes_max - 1, bytes);
        let mut used = json!(books).to_string().len();
        let rules = self.read::<(u64, u64, String)>(&shelved(SHELVED), [KNOWN_MAX])?;
        for (book, rule, words) in rules {
            let rule = rule.to_string();
            let more = rule.len() + json!(words).to_string().len() + 4;
            let of = books.iter_mut().find(|one| one["book"] == book);
            if let Some(of) = of.filter(|_| used + more <= bytes_max) {
                of["rules"][rule] = json!(words);
                used += more;
            }
        }
        assert!(json!(books).to_string().len() <= used);
        assert!(used <= bytes_max);
        Ok(books)
    }

    fn along(&self, row: u64, text: &str) -> Result<Vec<Row>> {
        assert!(row > 0);
        let heads = self.read::<u64>(&shelved(HEAD), [row])?;
        let mut heads: BTreeSet<u64> = heads.into_iter().collect();
        let along = (row, crate::now_ms()?, SIBLINGS_MAX);
        let along = self.read::<(Row, Option<u64>)>(&shelved(ALONG), along)?;
        let is_alone = |(near, head): &(Row, Option<u64>)| {
            near.is_said(text) && head.is_none_or(|head| heads.insert(head))
        };
        let along = along.into_iter().filter(is_alone).map(|(near, _)| near);
        let along: Vec<_> = along.take(RULES_MAX as usize - 1).collect();
        assert!(along.len() < RULES_MAX as usize);
        Ok(along)
    }

    fn known(&self, kind: Kind, source: Option<&str>, bytes_max: usize) -> Result<Vec<String>> {
        assert!(bytes_max <= KNOWN_BYTES_MAX[1]);
        let kind = json!(kind);
        let known = self.read::<String>(KNOWN, (kind.as_str(), source, KNOWN_MAX))?;
        assert!(known.len() <= KNOWN_MAX as usize);
        Ok(fitting(known, bytes_max, String::len))
    }

    pub(crate) fn leave_out(&self, row: u64) -> Result<()> {
        assert!(row > 0);
        self.change(|db| lose(db, &[row]))
    }
}

pub(crate) fn write_down(
    db: &Saving<'_>,
    (ticket, plan): (&Ticket, &Plan),
    answers: &[(u64, Vec<Entry>)],
    model: &str,
) -> Result<()> {
    assert!(answers.len() <= RULES_MAX as usize);
    assert_eq!(plan.base, ticket.base);
    let basis = plan.basis.as_ref().context("no row to write below")?;
    let held = rows::<Row>(db, HELD, [ticket.id])?;
    ensure!(!held.is_empty(), "another run has the row");
    for row in &held {
        match answers.iter().find(|(id, _)| *id == row.id) {
            Some((_, entries)) => write_below(db, (row, basis, plan), entries, model)?,
            None => put_back(db, row, 0)?,
        }
    }
    match held[0].body {
        Body::Project(_) => ask_on(db, basis),
        _ => Ok(()),
    }
}

fn write_below(
    db: &Saving<'_>,
    (row, basis, plan): (&Row, &Basis, &Plan),
    entries: &[Entry],
    model: &str,
) -> Result<()> {
    assert!(!model.is_empty());
    assert!(entries.len() <= 2 * INVARIANTS_MAX);
    let source = basis.source.as_deref().unwrap_or_default();
    let is_empty = entries.iter().all(|entry| matches!(entry, Entry::Filed(_)));
    let outcome = [Outcome::Written, Outcome::NoFinding][usize::from(is_empty)];
    match row.body {
        Body::Bug(_) if outcome == Outcome::Written => {}
        Body::Bug(_) if tries(db, row)?[0] < LOOKS_MAX => put_back(db, row, 0)?,
        _ => conclude(db, row, outcome)?,
    }
    let below = |entry: &Entry| {
        let (words, body) = match entry {
            Entry::Filed(filing) => return file(db, row.id, filing, model),
            Entry::Wrong(why) => return refuse(db, row.id, (Disputed, why), false).map(drop),
            Entry::Behaviour(told) => {
                let (source, quote) = (source.to_owned(), told.quote.clone());
                (&told.words, Body::promise(source, quote))
            }
            Entry::Invariant(told) => {
                let name = told.formula.clone().filter(|_| source.ends_with(SPEC));
                let formula = name.map(|name| Formula {
                    file: source.to_owned(),
                    definition: definition(&basis.text, &name),
                    name,
                });
                let said = |number| basis.sentences.get(number).cloned();
                let spans: Vec<_> = told.spans.iter().filter_map(said).collect();
                assert!(basis.sentences.is_empty() || spans.len() == told.spans.len());
                let mut body = Body::rule(formula, told.harm, spans);
                if let Body::Invariant(rule) = &mut body {
                    rule.name = told.name.clone().filter(|_| !rule.spans.is_empty());
                }
                (&told.words, body)
            }
            Entry::Files(place) => {
                let file = |file: &symbiote_core::intent::Place| {
                    let oid = plan.oid(&file.path).context("unknown file")?.to_owned();
                    let (path, why) = (file.path.clone(), file.why.clone());
                    Ok(Place { path, oid, why })
                };
                let files = place.files.iter().map(file).collect::<Result<_>>()?;
                let (how, read) = (place.how.clone(), None);
                (&row.words, Body::Files(Files { how, files, read }))
            }
        };
        let draft = Draft {
            parent: Some(row.id),
            words: words.clone(),
            body,
            added_by: model.to_owned(),
            run: None,
        };
        let id = match stated(db, &draft)? {
            Some(id) => id,
            None => add(db, &draft)?,
        };
        match entry {
            Entry::Invariant(told) => file(db, id, &told.filing, model),
            _ => Ok(()),
        }
    };
    entries.iter().try_for_each(below)
}

fn stated(db: &Saving<'_>, draft: &Draft) -> Result<Option<u64>> {
    assert!(!draft.words.is_empty());
    let Body::Invariant(Invariant { formula: None, .. }) = &draft.body else {
        return Ok(None);
    };
    let same = json!([plain(&draft.words), WHOLE]).to_string();
    let stated = rows::<u64>(db, STATED, [same])?;
    assert!(stated.len() <= 1);
    Ok(stated.first().copied())
}

pub(super) fn shelved(sql: &str) -> String {
    assert!(sql.starts_with("SELECT ") || sql.starts_with("UPDATE "));
    let shelves = shelves("NOT MATERIALIZED");
    assert!(!shelves.is_empty());
    format!("WITH {shelves} {sql}")
}

fn file(db: &Saving<'_>, row: u64, filing: &Filing, model: &str) -> Result<()> {
    assert!(row > 0);
    if *filing == Filing::default() {
        return Ok(());
    }
    let asked = (row, json!(NO_MODELS).to_string());
    let filable = rows::<Filable>(db, &shelved(FILABLE), asked)?.pop();
    let Some((source, quote, harm)) = filable else {
        return Ok(());
    };
    if let Some(rule) = filing.example_of {
        let filed = db.execute(&shelved(AS_EXAMPLE), (row, rule))?;
        assert!(filed <= 1);
        return Ok(());
    }
    let Some(words) = quote else {
        return Ok(());
    };
    let said = Said { source, words };
    let new = filing.new_book.as_ref();
    let new = new.map(|new| open_book(db, new, (harm, said.clone()), model));
    let Some(book) = new.transpose()?.or(filing.book) else {
        return Ok(());
    };
    let filed = db.execute(&shelved(AS_RULE), (row, book, json!(said).to_string()))?;
    assert!(filed <= 1);
    Ok(())
}

fn open_book(
    db: &Saving<'_>,
    new: &NewBook,
    (harm, said): (Severity, Said),
    model: &str,
) -> Result<u64> {
    assert!(!new.name.is_empty());
    assert!(!model.is_empty());
    let titles = rows::<(u64, String, String)>(db, &shelved(TITLES), [])?;
    let is_same = |(_, name, words): &&(u64, String, String)| {
        plain(name) == plain(&new.name) || plain(words) == plain(&new.words)
    };
    if let Some((book, ..)) = titles.iter().find(is_same) {
        return Ok(*book);
    }
    let mut body = Body::rule(None, harm, vec![said]);
    if let Body::Invariant(book) = &mut body {
        book.name = Some(new.name.clone());
    }
    let draft = Draft {
        parent: None,
        words: new.words.clone(),
        body,
        added_by: model.to_owned(),
        run: None,
    };
    let book = add(db, &draft)?;
    let opened = db.execute(OPENED, [book])?;
    assert!(opened <= 1);
    Ok(book)
}

fn ask_on(db: &Saving<'_>, basis: &Basis) -> Result<()> {
    let source = basis.source.as_deref().unwrap_or_default();
    let mut names = unruled(&rows(db, RESTING, [source])?, &basis.text);
    names.retain(|name| !basis.checks.contains(name));
    assert!(names.len() <= basis.text.len());
    if source.ends_with(SPEC) && !names.is_empty() {
        assert!(db.execute(READ_AGAIN, [source])? > 0);
    }
    Ok(())
}

pub(super) fn taken(db: &Saving<'_>, ticket: &Ticket) -> Result<Option<Row>> {
    let row = ticket.row.map(|row| super::row(db, row)).transpose()?;
    assert!(ticket.id > 0);
    assert!(row.as_ref().is_none_or(|row| row.step().is_some()));
    Ok(row.filter(|row| (row.state, row.run) == (Progress::Taken, Some(ticket.id))))
}

pub(super) fn rest(db: &Saving<'_>, ticket: &Ticket) -> Result<()> {
    assert!(ticket.row.is_some());
    let again = due_again(1, crate::now_ms()?);
    let along = db.execute(LET_GO, (ticket.id, ticket.row, again))?;
    assert!(along < RULES_MAX as usize);
    let Some(row) = taken(db, ticket)? else {
        return Ok(());
    };
    assert_eq!(Some(row.id), ticket.row);
    let due = due_again(tries(db, &row)?[1], crate::now_ms()?);
    due.map_or_else(
        || conclude(db, &row, Outcome::Interrupted),
        |due| put_back(db, &row, due),
    )
}

pub(crate) fn missed(db: &Saving<'_>, row: &Waiting) -> Result<()> {
    assert!(row.id > 0);
    let misses = row.misses + 1;
    let due = due_again(misses, crate::now_ms()?);
    let set = (row.id, due.map_or(0, |_| misses), due.unwrap_or_default());
    let missed = db.execute(PUT_OFF, set)?;
    assert!(missed <= 1);
    if missed == 1 && due.is_none() {
        let is_bug = db.query_row(IS_BUG, [row.id], |row| row.get(0))?;
        let end = ending(db, (row.id, is_bug), Outcome::Interrupted)?;
        return bugs::withdraw(db, row.id, end.unwrap_or(Outcome::Interrupted));
    }
    Ok(())
}

pub(crate) fn put_off(db: &Saving<'_>, row: &Waiting) -> Result<()> {
    assert!(row.kind <= Kind::Bug);
    let due = due_again(1, crate::now_ms()?);
    let waits = db.execute(PUT_OFF, (row.id, row.misses, due))?;
    assert!(waits <= 1);
    Ok(())
}

pub(crate) fn untried(db: &Saving<'_>, ticket: &Ticket) -> Result<()> {
    assert!(ticket.id > 0);
    let row = ticket.row.filter(|_| ticket.bug.is_none());
    let given = db.execute(UNTRIED, (row, ticket.id))?;
    assert!(given <= 1);
    Ok(())
}
