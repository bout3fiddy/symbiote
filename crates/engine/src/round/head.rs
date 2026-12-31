use super::*;
use database::rows;
use rusqlite::Connection;
use symbiote_core::FindingKind;
use symbiote_core::pile::{Collected, LISTED_MAX, Pile, PileKey};

const MEMBERS: &str = "SELECT json_quote(record ->> '$.run.bug')
    FROM json_each(?1) JOIN run ON run.id = value ORDER BY key";
const TRIED: &str = "SELECT body -> '$.attempts.failures' FROM line
    WHERE kind IN ('proof', 'fix') AND body -> '$.attempts.failures' IS NOT NULL
        AND run IN (SELECT id FROM run WHERE record ->> '$.run.bug' = ?1)
    ORDER BY id DESC LIMIT 1";
const REST: &str = "SELECT json_quote(value ->> '$.run') FROM run,
    json_each(coalesce(proof -> '$.candidate.proof.rest', proof -> '$.proof.rest'))
    WHERE run.id = ?1 ORDER BY key";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Departure {
    lead: u64,
    bugs: Vec<u64>,
    pile: Option<PileKey>,
    step: Action,
    at: u64,
    reason: String,
}

pub(super) fn departure(
    db: &Connection,
    run: &Trace,
    rest: &[symbiote_core::pile::Listed],
    step: Action,
) -> Result<impl Fn(&str) -> Departure + use<>> {
    let (lead, at, pile) = (run.run.id, run.latest(), run.pile.clone());
    let ids = [lead].into_iter().chain(rest.iter().map(|one| one.run));
    let bugs = members(db, &Vec::from_iter(ids))?;
    assert_eq!(bugs.first().copied(), run.run.bug);
    assert!(bugs.len() > 1);
    Ok(move |reason: &str| Departure {
        lead,
        step,
        at,
        bugs: bugs.clone(),
        pile: pile.clone(),
        reason: reason.into(),
    })
}

fn members(db: &Connection, ids: &[u64]) -> Result<Vec<u64>> {
    assert!((1..=LISTED_MAX).contains(&ids.len()));
    let bugs = rows::<u64>(db, MEMBERS, [json!(ids).to_string()])?;
    ensure!(bugs.len() == ids.len(), "missing chunk member");
    assert!(bugs.iter().all(|id| *id > 0));
    Ok(bugs)
}

#[derive(Default)]
struct Chunk<'a> {
    lead: Option<&'a Trace>,
    bugs: Vec<u64>,
    pile: Option<PileKey>,
    waiting: usize,
}

impl<'a> Chunk<'a> {
    fn current(repo: &Repo, db: &Connection, bug: u64) -> Result<(Value, Option<Trace>)> {
        let sql = "WITH HELD SELECT json_quote(coalesce(
            (SELECT lead FROM carried WHERE own = run.id), record ->> '$.landed_under', id))
            FROM run WHERE record ->> '$.run.bug' = ?1 ORDER BY id DESC LIMIT 1";
        let merged = repo.merged_runs(db, "HEAD")?;
        if let Some(id) = rows::<u64>(db, &merged.holding(sql), [bug])?.pop()
            && let Ok(Some(lead)) = journal::trace(db, id)
            && let Ok(rest) = rows::<u64>(db, REST, [id])
            && rest.len() < LISTED_MAX
        {
            let ids = Vec::from_iter([id].into_iter().chain(rest));
            assert_eq!(ids[0], lead.run.id);
            assert!(ids.len() <= LISTED_MAX);
            if let Ok(chunk) = Chunk::read(&merged, db, &lead, &ids) {
                return Ok((chunk.head(db, bug, true)?, Some(lead)));
            }
        }
        let chunk = Chunk {
            bugs: vec![bug],
            ..Default::default()
        };
        Ok((chunk.head(db, bug, true)?, None))
    }

    fn read(merged: &line::Merged, db: &Connection, run: &'a Trace, ids: &[u64]) -> Result<Self> {
        let bugs = members(db, ids)?;
        assert_eq!(bugs.first().copied(), run.run.bug);
        let ready = list::ready(merged);
        let now = now_ms()?;
        let ready = rows::<Collected>(db, &ready, (now, false))?;
        let current = ready.iter().any(|row| row.run == run.run.id);
        let (pile, waiting) = if current {
            let pile = Pile::all(ready, now)
                .into_iter()
                .find(|p| p.bugs.iter().any(|b| b.run == run.run.id))
                .expect("waiting lead");
            (Some(pile.key()), pile.bugs.len())
        } else {
            let runtime = json!(run.runtime);
            let branch = &run.run.base.branch;
            let scope = format!("{} {branch}", runtime.as_str().unwrap_or(""));
            let waiting = ready.iter().filter(|row| row.scope == scope);
            let matches = |row: &&Collected| run.pile.as_ref().is_some_and(|key| key.includes(row));
            (run.pile.clone(), waiting.filter(matches).count())
        };
        assert!(waiting == 0 || pile.is_some());
        Ok(Self {
            lead: Some(run),
            bugs,
            pile,
            waiting,
        })
    }

    fn head(&self, db: &Connection, id: u64, writer: bool) -> Result<Value> {
        let above = rows::<Row>(db, line::ABOVE, (id, line::ABOVE_MAX as u32))?;
        let row = above.first().context("missing bug")?;
        let bug = row.bug()?;
        let runs = crate::bugs::runs_on(db, id)?;
        let last = runs.last();
        let target = last.map(|r| &r.run.target).or(bug.target.as_ref());
        let mut files = BTreeSet::from_iter(target);
        if let Some(update) = &bug.update {
            files = BTreeSet::from_iter(update.paths());
        } else if let Some(run) = last {
            files.extend(run.companions.iter().chain(&run.changed));
            files.extend(self.lead.iter().flat_map(|host| &host.changed));
        }
        let source = match () {
            _ if bug.update.is_some() => "advisory",
            _ if above.iter().any(|r| r.report().is_some()) => "person",
            _ if above.iter().any(|r| r.added_by == line::AGENT) => "agent",
            _ => "hunt",
        };
        let security = bug.claim.as_ref().and_then(|c| c.kind) == Some(FindingKind::Security);
        let lead = self.lead;
        let previous = runs.iter().flat_map(|run| {
            run.departed.iter().map(move |d| {
                let mut item = json!(d);
                let mut stages = run.stages.iter().chain(&run.prior_attempts);
                if writer
                    && let Some(s) = stages.find(|s| s.started_ms == d.at && s.action == d.step)
                    && let Some(detail) = &s.meter.summary
                {
                    item["detail"] = json!(detail);
                }
                item
            })
        });
        let mut head = json!({
            "row":id, "title":bug.claim.as_ref().map_or(&row.words, |c| &c.title),
            "security":security, "advisory":bug.update.is_some(),
            "source":source, "target":target, "files":files, "pile":self.pile,
            "waiting":self.waiting, "lead":lead.map(|r| r.run.id), "chunk":self.bugs,
            "previous":Vec::from_iter(previous), "tries":row.tries, "outcome":row.outcome,
        });
        if writer {
            head["harm"] = json!(bug.severity());
        }
        history(&mut head, lead, &runs, id, writer);
        rules(db, &above, &mut head)?;
        assert_eq!(row.id, id);
        assert!(writer || head.get("writers").is_none());
        Ok(head)
    }
}

fn history(head: &mut Value, lead: Option<&Trace>, runs: &[Trace], id: u64, writer: bool) {
    assert!(runs.iter().all(|r| r.run.bug == Some(id)));
    let live = lead.filter(|r| r.run.bug != Some(id) && r.outcome != Some(Outcome::Landed));
    let stages = runs.iter().flat_map(|r| &r.stages);
    let draft = live.and_then(|r| r.stages.iter().rfind(|s| s.action == Action::Repair));
    let written = stages
        .chain(draft)
        .filter(|s| s.action == Action::Repair && s.is_done());
    head["drafts"] = json!(written.clone().count());
    if writer {
        head["writers"] = json!(Vec::from_iter(
            written.filter_map(|s| s.meter.model.as_ref())
        ));
    }
    let refused = runs
        .iter()
        .flat_map(|r| r.stages.iter().chain(&r.prior_attempts))
        .filter(|s| s.is_refusal())
        .flat_map(|s| s.meter.bills())
        .filter(|m| m.reason.as_deref() == Some("rejected"))
        .filter_map(Meter::writer);
    head["refused_by"] = json!(BTreeSet::from_iter(refused));
    let proof = runs.iter().rev().find_map(|r| r.proof_on.as_ref());
    let tested = lead
        .and_then(|r| r.tested_on.as_ref())
        .or_else(|| runs.iter().rev().find_map(|r| r.tested_on.as_ref()));
    head["proof_on"] = json!(proof);
    head["tested_on"] = json!(tested);
    assert!(head["drafts"].is_number());
    assert!(lead.is_some() || head["chunk"] == json!([id]));
}

fn rules(db: &Connection, above: &[Row], head: &mut Value) -> Result<()> {
    let mut rules = vec![];
    for row in above.iter().skip(1) {
        if let Body::Project(doc) = &row.body
            && let Some(action) = &doc.action
        {
            head["action"] = json!(action);
        }
        let Body::Invariant(rule) = &row.body else {
            continue;
        };
        if row.added_by == SYMBIOTE {
            continue;
        }
        let mut entry = json!({"row":row.id,"words":row.words});
        if rule.security {
            head["security"] = json!(true);
        }
        let book = rule
            .book
            .or_else(|| (!rule.spans.is_empty()).then_some(row.id));
        if let Some(id) = book {
            let book = line::row(db, id)?;
            if let Body::Invariant(info) = book.body {
                let name = info.name.unwrap_or(book.words);
                entry["book"] = json!({"row":id,"name":name});
                if let Some(action) = info.action {
                    entry["action"] = json!(action);
                }
            }
        }
        rules.push(entry);
    }
    assert!(rules.len() < above.len());
    if !rules.is_empty() {
        head["rules"] = json!(rules);
    }
    assert!(head["rules"].is_null() || head["rules"].is_array());
    Ok(())
}

fn path_char(c: char) -> bool {
    c.is_alphanumeric() || "_-./".contains(c)
}

fn names<'a>(path: &'a str, paths: &BTreeSet<&str>, words: &str) -> Vec<&'a str> {
    assert!(paths.contains(path));
    let boundary = |p: &str| !p.ends_with(path_char);
    let shorter = path.match_indices('/').map(|(at, _)| &path[at + 1..]);
    let unique = |name: &&str| {
        let mut other = paths.iter().filter(|p| **p != path);
        if other.any(|p| std::path::Path::new(p).ends_with(name)) {
            return false;
        }
        let suffix = format!("/{name}");
        let mut mentions = words.match_indices(&suffix);
        mentions.all(|(at, _)| {
            let (left, tail) = words.split_at(at + suffix.len());
            let tail = tail.strip_prefix('.').unwrap_or(tail);
            tail.starts_with(path_char) || left.strip_suffix(path).is_some_and(boundary)
        })
    };
    let names = std::iter::once(path).chain(shorter.filter(unique));
    let names: Vec<_> = names.collect();
    assert_eq!(names[0], path);
    names
}

fn said<'a>(
    words: &'a str,
    names: &[&str],
    source: &str,
    text: &str,
) -> (Option<&'a str>, Option<&'a str>) {
    assert!(!text.is_empty());
    let span = std::cell::LazyCell::new(|| {
        let mut found = project::places(source, text);
        let start = source[..found.next()?].lines().count() + 1;
        let end = start + text.lines().count() - 1;
        assert!(start <= end);
        found.next().is_none().then_some((start, end))
    });
    let name = names[0].rsplit('/').next().expect("a file name");
    let (mut start, mut best) = (0, None);
    let stops = ['.', '?', '!', '。', '？', '！'];
    let ends = words.match_indices(stops).map(|(at, stop)| at + stop.len());
    let gap = |at: &usize| *at == words.len() || words[*at..].starts_with(char::is_whitespace);
    for end in ends.filter(gap) {
        let sentence = words[start..end].rsplit(" | ").next().unwrap_or("").trim();
        start = end;
        let line = sentence.trim_end_matches(stops).replace('\\', "/");
        for (at, _) in line.match_indices(name) {
            let (left, tail) = line.split_at(at + name.len());
            let matches = |p: &str| !p.trim_end_matches("./").ends_with(path_char);
            let exact = |path: &&str| left.strip_suffix(path).is_some_and(matches);
            if tail.starts_with(path_char) || !names.iter().any(exact) {
                continue;
            }
            let forms = [":", " (lines ", " (line "];
            let tail = tail.trim_start_matches(['`', '"', '\'']);
            let refs = forms.iter().find_map(|p| tail.strip_prefix(p));
            let groups = refs.unwrap_or("").split([',', '/']);
            let mut lines = groups.map_while(|r| line_range(r.trim())).peekable();
            let overlaps = |(x, y)| span.is_some_and(|(a, b)| x <= b && y >= a);
            if lines.peek().is_none() {
                best.get_or_insert(sentence);
            } else if lines.any(overlaps) {
                assert!(span.is_some());
                return (Some(sentence), best);
            }
        }
    }
    assert!(best.is_none_or(|s| words.contains(s)));
    (None, best)
}

impl Repo {
    fn case_source(&self, blob: &str) -> Option<String> {
        let size = self.git(&["cat-file", "-s", blob]).ok()?;
        let size = size.parse::<usize>().ok()?;
        if size > SOURCE_BYTES_MAX {
            return None;
        }
        let args = ["cat-file", "blob", blob];
        let bytes = self.bytes(&args, vec![], SOURCE_BYTES_MAX).ok()?;
        assert_eq!(size, bytes.len());
        assert!(bytes.len() <= SOURCE_BYTES_MAX);
        String::from_utf8(bytes).ok()
    }

    pub fn case_file(&self, bug: u64) -> Result<Value> {
        let db = self.store().saved()?.context("nothing is saved here")?;
        let db = db.unchecked_transaction()?;
        let (head, lead) = Chunk::current(self, &db, bug)?;
        assert_eq!(head["row"], bug);
        let chunk = head["chunk"].as_array().expect("a list of bugs");
        let nr = chunk.iter().position(|id| id == bug);
        let mut edits = Vec::new();
        if let Some((lead, nr)) = lead.zip(nr)
            && let Ok(mut fixes) = rows::<Candidate>(&db, bill::PROOF, [lead.run.id])
            && let Some(fix) = fixes.pop()
            && !fix.edit.edits.is_empty()
            && !fix.proof.failure.is_empty()
            && fix.proof.rest.len() + 1 == chunk.len()
            && fix.proof.rest.iter().all(|one| one.proof.rest.is_empty())
            && (fix.edit.parts.is_empty() && chunk.len() == 1 || fix.edit.is_split(chunk.len()))
        {
            let own = fix.of(nr);
            let why = own.proof.judge_reasons.join(" | ");
            let old = head["proof_on"].as_str().unwrap_or(&lead.run.base.head);
            let new = lead.run.proposal.as_ref().map(|p| p.commit.as_str());
            assert!(own.edit.edits.len() <= fix.edit.edits.len());
            assert!(own.proof.rest.is_empty());
            let review = lead.approved(Action::Review);
            let now = review.and_then(|m| m.summary.as_deref()).unwrap_or("");
            let changed = fix.edit.edits.iter().map(|edit| edit.path.as_str());
            let paths = BTreeSet::from_iter(changed.chain(lead.changed.iter().map(String::as_str)));
            let mentions = format!("{why} | {now}").replace('\\', "/");
            let mut sources = BTreeMap::new();
            for edit in own.edit.edits {
                let names = names(&edit.path, &paths, &mentions);
                let name = edit.path.rsplit('/').next().expect("a file name");
                let mut value = json!(edit);
                let before = ("why", why.as_str(), Some(old), &edit.before);
                let after = ("now", now, new, &edit.after);
                for (field, words, id, text) in [before, after] {
                    let Some(id) = id.filter(|_| !text.is_empty() && words.contains(name)) else {
                        continue;
                    };
                    let blob = format!("{id}:{}", edit.path);
                    let source = sources
                        .entry(blob)
                        .or_insert_with_key(|key| self.case_source(key));
                    let Some(source) = source else { continue };
                    let (line, file) = said(words, &names, source, text);
                    if let Some(s) = line.or(file.filter(|_| field == "why" || chunk.len() == 1)) {
                        value[field] = json!(s);
                    }
                }
                edits.push(value);
            }
        }
        let tried = rows::<case::Case>(&db, TRIED, [bug])?.pop();
        let read = rows::<Value>(&db, reading::SAVED, [head["chunk"].to_string()])?;
        assert!(edits.is_empty() || head["lead"].is_number());
        Ok(json!({
            "head":head, "edits":edits, "attempts":tried.unwrap_or_default().told(),
            "read":Vec::from_iter(read.iter().map(|one| &one["item"]["file"])),
        }))
    }

    pub fn case_head(&self, bug: u64) -> Result<Value> {
        let db = self.store().saved()?.context("nothing is saved here")?;
        let db = db.unchecked_transaction()?;
        Ok(Chunk::current(self, &db, bug)?.0)
    }

    pub(crate) fn brief(
        &self,
        run: &Trace,
        step: &Step,
        plan: &Plan,
        sheet: &mut Sheet,
    ) -> Result<Reading> {
        if run.run.bug.is_none() {
            return Ok(Reading::default());
        }
        let db = self.store().open()?;
        let db = db.unchecked_transaction()?;
        let ids = [run.run.id]
            .into_iter()
            .chain(step.rest().iter().map(|one| one.run));
        let merged = self.merged_runs(&db, "HEAD")?;
        let chunk = Chunk::read(&merged, &db, run, &Vec::from_iter(ids))?;
        if matches!(step, Step::Review(_)) {
            assert!(sheet.correction.is_none());
            for member in step.rest() {
                assert_ne!(member.run, run.run.id);
                if let Some(case) = Case::saved(&db, member.run)? {
                    case.add_tests(&mut sheet.tests);
                }
            }
        }
        if matches!(step, Step::Review(_))
            && step.severity() >= symbiote_core::Severity::High
            && let Some(finder) = &run.run.finder
            && run.writers().last() == Some(finder)
        {
            sheet.writers.push(finder.clone());
        }
        let writer = matches!(step, Step::Repair(_));
        assert!(sheet.cases.is_empty());
        for bug in &chunk.bugs {
            sheet.cases.push(chunk.head(&db, *bug, writer)?);
        }
        assert_eq!(sheet.cases.len(), step.rest().len() + 1);
        Reading::load(&db, &chunk.bugs, plan, sheet)
    }
}
