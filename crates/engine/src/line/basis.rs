use super::documents::{READ_AGAIN, RESTING, lose, parts, unruled};
use super::looks::{conclude, ending, fixes, refusals, refuse, tries};
use super::rule::resting;
use super::told::SEARCHED;
use super::whole::{ACTIONS, WHOLE, is_whole};
use super::*;
use crate::project::{Basis, CONFIGURATION, SPEC, Source};
use crate::{Plan, Ticket, bugs};
use serde_json::{Map, Value};
use symbiote_core::intent::{Entry, Filing, INVARIANTS_MAX, NewBook, definition, plain, says};
use symbiote_core::line::{LOOKS_MAX, STANDING, due_again};
use symbiote_core::pile::{LISTED_MAX, Listed};
use symbiote_core::{Lens, Outcome::Disputed, Step, clipped};

const KNOWN_BYTES_MAX: [usize; 2] = [24 * 1024, 48 * 1024];
pub(super) const KNOWN_MAX: u32 = 1024;
const RULES_MAX: u32 = 4;
const HINTS_MAX: usize = 3;
const HINTS_KEY: &str = "unproven_hints_from_another_model";
const HINTS: &str = "SELECT (SELECT json_group_array(json(hint)) FROM (
        SELECT value ->> 1 AS hint FROM line, json_each(coalesce(body -> '$.hints',
            json_array(json_array(line.id, body -> '$.hint'))))
        WHERE kind = 'invariant' AND hint IS NOT NULL
            AND (line.id = wanted.value OR body ->> '$.covered_by' = wanted.value)
        ORDER BY value ->> 0 DESC, line.id, key LIMIT ?2
    )) FROM json_each(?1) AS wanted ORDER BY wanted.key";
const SIBLINGS_MAX: u32 = 64;
const KNOWN: &str = "SELECT json_quote(line.words
        || coalesce(' (' || (line.body ->> '$.formula.name') || ' in '
            || (line.body ->> '$.formula.file') || ')', '')
        || iif(line.outcome = 'declined', ' (declined'
            || coalesce(': ' || (line.body ->> '$.wrong'), ' by a person') || ')', ''))
    FROM line LEFT JOIN line AS up ON up.id = line.parent
    WHERE line.kind = ?1 AND line.added_by <> 'symbiote'
        AND coalesce(line.body ->> '$.starts', up.body ->> '$.starts') IS NULL
        AND coalesce(line.outcome, '') NOT IN ('stale', 'duplicate')
        AND (line.body ->> '$.spans' IS NULL
            OR line.outcome = 'declined' AND line.body ->> '$.book' IS NOT NULL)
    ORDER BY line.outcome IS NOT 'declined', ?2 IS NOT coalesce(line.body ->> '$.source',
        line.body ->> '$.formula.file', up.body ->> '$.source'), line.id DESC
    LIMIT ?3";
const ALONG: &str = "SELECT near.record FROM line JOIN line AS near ON near.parent = line.parent
        AND near.kind = line.kind AND near.state = line.state AND near.added_by = line.added_by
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
const SHELVED: &str = "SELECT json_array(book, id, words) FROM (
        SELECT book, id, words, CASE WHEN ?3 IS NULL THEN NOT EXISTS (
            SELECT 1 FROM json_each(spans) WHERE value ->> '$.source' = ?2)
            ELSE book NOT IN (SELECT id FROM book WHERE action = ?3) END AS elsewhere FROM ruled
    ) ORDER BY elsewhere, row_number() OVER (PARTITION BY book, elsewhere ORDER BY id), book
    LIMIT ?1";
const NAME_BYTES_MAX: usize = 160;
const CATALOGUE: &str = "SELECT json_array(id, coalesce(name, words), coalesce(action = ?2, 0))
    FROM book ORDER BY coalesce(action = ?2, 0) DESC, id LIMIT ?1";
const TITLES: &str = "SELECT json_array(id, coalesce(name, words), words) FROM book
    ORDER BY id LIMIT ?1";
const FILABLE: &str = "SELECT json_array(
        coalesce(line.body ->> '$.formula.file', up.body ->> '$.source', ''),
        coalesce(nullif(line.body ->> '$.formula.definition', ''),
            nullif(up.body ->> '$.quote', ''), bug.words, up.body ->> '$.action'), line.harm)
    FROM line LEFT JOIN line AS up ON up.id = line.parent
        LEFT JOIN line AS bug ON bug.id = up.parent AND bug.kind = 'bug'
    WHERE line.id = ?1 AND line.kind = 'invariant' AND line.body ->> '$.spans' IS NULL
        AND line.added_by NOT IN (SELECT value FROM json_each(?2))
        AND coalesce(line.outcome, '') NOT IN ('stale', 'declined', 'disputed', 'duplicate')
        AND (line.state = 'waiting' OR line.id = ?3)";
const COVERED: &str = "UPDATE line SET state = 'done', outcome = 'duplicate',
        body = json_set(body, '$.covered_by', ?2)
    WHERE id = ?1 AND ?2 IN (SELECT id FROM ruled)";
const WORDED: &str = "SELECT json_quote(id) FROM ruled WHERE lower(words) IN (
        lower(?2), (SELECT lower(words) FROM line WHERE id = ?1)) LIMIT 1";
const AS_RULE: &str = "UPDATE line
    SET body = json_set(body, '$.book', ?2, '$.spans', json_array(json(?3))),
        words = ?4
    WHERE id = ?1 AND ?2 IN (SELECT id FROM book)";
const REWORDED: &str = "UPDATE line SET words = ?2
    WHERE parent = ?1 AND kind = 'files' AND state = 'waiting'";
const OPENED: &str = "UPDATE line SET state = 'done', outcome = 'written'
    WHERE id = ?1 AND state = 'waiting' AND body ->> '$.book' IS NULL";
const PUT_OFF: &str = "UPDATE line SET misses = ?2, after_ms = ?3
    WHERE id = ?1 AND state = 'waiting'";
const IS_BUG: &str = "SELECT kind = 'bug' FROM line WHERE id = ?1";
const UNTRIED: &str = "UPDATE line SET tries = tries - 1
    WHERE id = ?1 AND state = 'taken' AND run = ?2
        AND NOT EXISTS (SELECT 1 FROM line WHERE kind = 'bug' AND body ->> '$.hunt' = ?2)";
const _: () = assert!(KNOWN_BYTES_MAX[0] < KNOWN_BYTES_MAX[1]);

type Filable = (String, Option<String>, Severity);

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
        let has_files = told.contains_key("files");
        let mut tell = |key: &str, value: Value| {
            if !value.is_null() {
                told.entry(key).or_insert(value);
            }
        };
        match &self.body {
            Body::Project(document) if [WHOLE, ACTIONS].contains(&&*document.path) => {
                tell("action", json!(document.action));
            }
            Body::Project(document) => tell("source", json!(document.path)),
            Body::Behaviour(behaviour) => {
                tell("behaviour", json!(self.words));
                let quote = Some(&behaviour.quote).filter(|quote| !quote.is_empty());
                tell("quote", json!(quote));
                let starts = Some(&behaviour.starts).filter(|starts| !starts.is_empty());
                tell("starts", json!(starts));
                let source = Some(&behaviour.source).filter(|source| !source.is_empty());
                tell("source", json!(source));
            }
            Body::Invariant(invariant) => {
                tell("invariant", json!(self.words));
                tell("harm", json!(invariant.harm));
                if has_files && (invariant.hint.is_some() || !invariant.hints.is_empty()) {
                    let hints = invariant.hints.iter().map(|(_, hint)| hint);
                    let all = hints.chain(&invariant.hint).map(|hint| json!(hint));
                    tell(HINTS_KEY, all.collect());
                }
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
        if is_whole(row) {
            let Some(basis) = self.whole(plan, row)? else {
                return Ok(false);
            };
            plan.turn_to(None);
            plan.basis = Some(basis);
            return Ok(true);
        }
        let request = json!(self.told_of(&rows[usize::from(step == Step::Find)..], all)?);
        let Some(mut basis) = self.basis_on(plan, rows, request)? else {
            return Ok(false);
        };
        let text = std::mem::take(&mut basis.text);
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

    fn basis_on(&self, plan: &Plan, rows: &[Row], request: Value) -> Result<Option<Basis>> {
        assert!(!rows.is_empty());
        assert!(rows.len() <= ABOVE_MAX);
        let row = &rows[0];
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
            return Ok(None);
        }
        Ok(Some(Basis {
            rows: vec![row.clone()],
            source,
            request,
            text: text.unwrap_or_default(),
            ..Basis::default()
        }))
    }

    pub(crate) fn rule_for(&self, plan: &Plan, bug: u64, solo: bool) -> Result<Option<Basis>> {
        let all = self.above(bug)?;
        assert_eq!(all[0].id, bug);
        assert!(all[0].bug().is_ok());
        let gone = |one: &Row| {
            matches!(one.body, Body::Invariant(_))
                && (matches!(one.outcome, Some(Disputed | Outcome::Declined))
                    || !solo && matches!(one.outcome, Some(Outcome::Stale | Outcome::Duplicate)))
        };
        let rows = resting(&all);
        if rows.iter().any(gone) {
            return Ok(None);
        }
        if standing(&all).is_some() {
            return Ok(Some(Basis::default()));
        }
        let request = self.told_of(&all, &all)?;
        let request = (!request.is_empty()).then_some(Value::Object(request));
        let request = request.unwrap_or_default();
        let Some(row) = rows.first() else {
            return Ok(Some(Basis {
                request,
                ..Basis::default()
            }));
        };
        if is_whole(row) {
            return self.whole(plan, row);
        }
        let Some(mut basis) = self.basis_on(plan, rows, request)? else {
            return Ok(None);
        };
        if basis.source.is_none()
            && basis.request["source"].is_string()
            && !rows.iter().all(|row| row.is_said(""))
        {
            return Ok(None);
        }
        if let Some(said) = rows
            .iter()
            .find(|row| matches!(row.body, Body::Behaviour(_)))
        {
            basis.request["passage"] = json!(passage(said, basis.text));
        }
        basis.text = String::new();
        Ok(Some(basis))
    }

    pub(crate) fn rules_of(&self, plan: &mut Plan, rest: &[Listed]) -> Result<Vec<usize>> {
        assert!(rest.len() < LISTED_MAX);
        plan.others.clear();
        let mut gone = vec![];
        for (one, nr) in rest.iter().zip(1..) {
            let run = self.trace(one.run)?.context("missing trace")?;
            let bug = run.run.bug.context("a proof without a bug")?;
            let join = || self.can_join(plan, &one.target, one.run, &one.proof.claim);
            match self.rule_for(plan, bug, false)? {
                Some(rule) if join().or_else(|_| join()).unwrap_or(false) => plan.others.push(rule),
                _ => gone.push(nr),
            }
        }
        assert_eq!(plan.others.len() + gone.len(), rest.len());
        Ok(gone)
    }

    fn told_of(&self, rows: &[Row], all: &[Row]) -> Result<Map<String, Value>> {
        assert!(rows.len() <= all.len());
        assert!(all.len() <= ABOVE_MAX);
        let mut told = told(rows);
        if let Some(automated) = self.automated(all)? {
            told.insert("automated".into(), automated);
        }
        Ok(told)
    }

    fn asks(&self, step: Step, basis: &mut Basis) -> Result<()> {
        assert!(step.is_front());
        assert_eq!(basis.rows.len(), 1);
        let (row, source) = (&basis.rows[0], basis.source.as_deref());
        let (text, request) = (&basis.text, &mut basis.request);
        match step {
            Step::Read => {
                let known = self.known(Kind::Behaviour, source)?;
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
                let known = self.known(Kind::Invariant, source)?;
                request["known"] = json!(known);
                let others = self.read::<String>(SIBLINGS, (row.id, SIBLINGS_MAX))?;
                request["others"] = json!(others);
            }
            _ => {
                let along = (row.id, crate::now_ms()?, RULES_MAX - 1);
                let along = self.read::<Row>(ALONG, along)?.into_iter();
                basis.rows.extend(along.filter(|near| near.is_said(text)));
                let ids: Value = basis.rows.iter().map(|rule| json!(rule.id)).collect();
                let hints = self.read::<Vec<Hint>>(HINTS, (ids.to_string(), HINTS_MAX))?;
                assert_eq!(hints.len(), basis.rows.len());
                let rules = basis.rows.iter().zip(hints).map(|(rule, hints)| {
                    let mut told = told(std::slice::from_ref(rule));
                    if !hints.is_empty() {
                        told.insert(HINTS_KEY.into(), json!(hints));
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
                let asked = (row.id, json!(NO_MODELS).to_string(), row.id);
                let filable = self.read::<Filable>(&shelved(FILABLE), asked)?;
                is_unfiled |= !filable.is_empty();
            }
        }
        if is_unfiled {
            let action = request["action"].as_str();
            let limits = (KNOWN_MAX, KNOWN_BYTES_MAX[1]);
            request["books"] = json!(self.catalogue(source, action, limits)?);
        }
        Ok(())
    }

    pub(super) fn catalogue(
        &self,
        source: Option<&str>,
        action: Option<&str>,
        (count_max, bytes_max): (u32, usize),
    ) -> Result<Vec<Value>> {
        let titles = (count_max, action);
        let books = self.read::<(u64, String, u8)>(&shelved(CATALOGUE), titles)?;
        let mut books: Vec<_> = books
            .into_iter()
            .map(|(book, name, own)| {
                let name = clipped(&name, NAME_BYTES_MAX);
                let mut title = json!({"book": book, "name": name, "rules": {}});
                if own == 1 {
                    title["own"] = json!(true);
                }
                title
            })
            .collect();
        let bytes = |book: &Value| book.to_string().len() + 1;
        let rules =
            self.read::<(u64, u64, String)>(&shelved(SHELVED), (count_max, source, action))?;
        let titles_max = if action.is_some() {
            bytes_max / 2
        } else {
            bytes_max - 1
        };
        if action.is_some() && books.iter().map(bytes).sum::<usize>() > titles_max {
            let active: BTreeSet<_> = rules.iter().map(|row| row.0).collect();
            if let Some((_, rest)) = books.split_first_mut() {
                rest.sort_by_key(|book| !active.contains(&book["book"].as_u64().expect("book")));
            }
        }
        let mut books = fitting(books, titles_max, bytes);
        let mut used = json!(books).to_string().len();
        for (book, rule, words) in rules {
            let rule = rule.to_string();
            let Some(of) = books.iter_mut().find(|one| one["book"] == book) else {
                continue;
            };
            let rules = of["rules"].as_object_mut().expect("catalogue rules");
            let more =
                rule.len() + json!(words).to_string().len() + 3 + usize::from(!rules.is_empty());
            if used + more <= bytes_max {
                rules.insert(rule, Value::String(words));
                used += more;
            }
        }
        assert_eq!(json!(books).to_string().len(), used);
        assert!(used <= bytes_max);
        Ok(books)
    }

    pub(super) fn known(&self, kind: Kind, source: Option<&str>) -> Result<Vec<String>> {
        assert!(matches!(kind, Kind::Behaviour | Kind::Invariant));
        let bytes_max = KNOWN_BYTES_MAX[usize::from(kind == Kind::Invariant)];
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
    answers: &mut [(u64, Vec<Entry>)],
    model: &str,
) -> Result<()> {
    assert!(answers.len() <= RULES_MAX as usize);
    assert_eq!(plan.base, ticket.base);
    let basis = plan.basis.as_ref().context("no row to write below")?;
    let held = rows::<Row>(db, HELD, [ticket.id])?;
    ensure!(!held.is_empty(), "another run has the row");
    for row in &held {
        let Some((_, entries)) = answers.iter_mut().find(|(id, _)| *id == row.id) else {
            put_back(db, row, 0)?;
            continue;
        };
        assert!(entries.len() <= 2 * INVARIANTS_MAX);
        write_below(db, (row, basis, plan), entries, model)?;
    }
    match held[0].body {
        Body::Project(_) => ask_on(db, basis),
        _ => Ok(()),
    }
}

fn keep_new_rules(
    db: &Saving<'_>,
    row: &Row,
    entries: &mut Vec<Entry>,
    below: impl Fn(&Entry) -> Result<()>,
) -> Result<()> {
    const KNOWN: &str = "SELECT json_array(id, (SELECT max(id) FROM line), json(body))
        FROM line WHERE kind = 'invariant' AND outcome IS NOT 'stale'
            AND (same = json_array(?1, NULL) OR words = ?2 COLLATE NOCASE)
        ORDER BY words = ?2 COLLATE NOCASE DESC, coalesce(outcome, '') IN ('declined', 'disputed'),
            outcome IS 'duplicate', body ->> '$.book' IS NULL, id LIMIT 1";
    assert!(entries.len() <= INVARIANTS_MAX);
    for entry in std::mem::take(entries) {
        let Entry::Invariant(rule) = &entry else {
            bail!("expected a rule for the action")
        };
        let key = (plain(&rule.words), &rule.words);
        let mut found = rows::<(u64, u64, Invariant)>(db, KNOWN, key)?;
        let Some((id, last, mut known)) = found.pop() else {
            below(&entry)?;
            entries.push(entry);
            continue;
        };
        assert!(id <= last);
        let hint = rule.hint.as_ref().context("missing action hint")?;
        known.hints.extend(known.hint.take().map(|old| (id, old)));
        known.hints.insert(0, (last, hint.clone()));
        known.hints.truncate(HINTS_MAX);
        let body = database::record(&known, ROW_BYTES_MAX)?;
        let saved = db.execute("UPDATE line SET body = ?2 WHERE id = ?1", (id, body))?;
        assert_eq!(saved, 1);
    }
    let outcome = [Outcome::Written, Outcome::NoFinding][usize::from(entries.is_empty())];
    conclude(db, row, outcome)
}

fn write_below(
    db: &Saving<'_>,
    (row, basis, plan): (&Row, &Basis, &Plan),
    entries: &mut Vec<Entry>,
    model: &str,
) -> Result<()> {
    assert!(!model.is_empty());
    let source = basis.source.as_deref().unwrap_or_default();
    let below = |entry: &Entry| {
        let (words, body) = match entry {
            Entry::Filed(filing) => return file(db, row.id, (filing, row.id), model),
            Entry::Wrong(why) => return refuse(db, row.id, (Disputed, why), false).map(drop),
            Entry::Behaviour(told) => (&told.words, Body::behaviour(source, told)),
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
                    rule.security = told.security;
                    rule.hint.clone_from(&told.hint);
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
        let id = add(db, &draft)?;
        match entry {
            Entry::Invariant(told) => file(db, id, (&told.filing, row.id), model),
            _ => Ok(()),
        }
    };
    if basis.request["catalogue"].is_array() {
        return keep_new_rules(db, row, entries, below);
    }
    let is_empty = entries.iter().all(|entry| matches!(entry, Entry::Filed(_)));
    let outcome = [Outcome::Written, Outcome::NoFinding][usize::from(is_empty)];
    match row.body {
        Body::Bug(_) if outcome == Outcome::Written => {}
        Body::Bug(_) if tries(db, row)?[0] < LOOKS_MAX => put_back(db, row, 0)?,
        _ => conclude(db, row, outcome)?,
    }
    entries.iter().try_for_each(below)
}

fn cover(db: &Saving<'_>, row: u64, rule: u64) -> Result<()> {
    assert!(row > 0);
    assert_ne!(rule, row, "a rule covers itself");
    let closed = db.execute(&shelved(COVERED), (row, rule))?;
    assert!(closed <= 1);
    if closed == 1 {
        db.execute(SEARCHED, [row])?;
    }
    Ok(())
}

pub(super) fn shelved(sql: &str) -> String {
    assert!(sql.starts_with("SELECT ") || sql.starts_with("UPDATE "));
    let shelves = shelves("NOT MATERIALIZED");
    assert!(!shelves.is_empty());
    format!("WITH {shelves} {sql}")
}

fn file(db: &Saving<'_>, row: u64, (filing, own): (&Filing, u64), model: &str) -> Result<()> {
    assert!(row > 0);
    let asked = (row, json!(NO_MODELS).to_string(), own);
    let filable = rows::<Filable>(db, &shelved(FILABLE), asked)?.pop();
    let Some((source, quote, harm)) = filable else {
        return Ok(());
    };
    let worded = rows::<u64>(db, &shelved(WORDED), (row, &filing.wide))?.pop();
    if let Some(rule) = filing.covered_by.or(worded) {
        return cover(db, row, rule);
    }
    let (Some(words), Some(wide)) = (quote, &filing.wide) else {
        return Ok(());
    };
    let said = Said { source, words };
    let new = filing.new_book.as_ref();
    let new = new.map(|new| open_book(db, new, (harm, said.clone()), model));
    let Some(book) = new.transpose()?.or(filing.book) else {
        return Ok(());
    };
    let set = (row, book, json!(said).to_string(), wide);
    let filed = db.execute(&shelved(AS_RULE), set)?;
    assert!(filed <= 1);
    if filed == 1 {
        db.execute(REWORDED, (row, wide))?;
    }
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
    let titles = rows::<(u64, String, String)>(db, &shelved(TITLES), [OPEN_MAX])?;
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
    let due = row.retry_at(crate::now_ms()?);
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
