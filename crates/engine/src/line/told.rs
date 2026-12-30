use super::documents::renew;
use super::whole::WHOLE;
use super::*;
use crate::{PROBE_BYTES_MAX, Plan, Sheet, Snapshot, TITLE_BYTES_MAX, Ticket, Trace, journal};
use crate::{project::Inventory, test_text};
use anyhow::anyhow;
use symbiote_core::{Edit, Reply, clipped};

const GIVEN: &str = "SELECT record FROM line WHERE kind = ?1 AND run IS NULL
    AND state = 'waiting' AND parent = ?2 ORDER BY id DESC LIMIT 1";
const UNUSED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind IN ('fix', 'approval') AND run IS NULL AND state = 'waiting' AND parent = ?1";
const AHEAD: &str = "UPDATE line SET added_by = 'agent',
        words = CASE WHEN ?2 IS NULL THEN words WHEN added_by <> 'agent' THEN ?2
            WHEN instr(char(10) || words || char(10), char(10) || ?2 || char(10))
                OR length(words || ?2) >= 2000 THEN words
            ELSE words || char(10) || ?2 END,
        after_ms = iif(state = 'waiting', 0, after_ms)
    WHERE id = ?1 AND (state <> 'done' OR outcome = 'landed')";
const SAID: &str = "SELECT json_quote(id) FROM line WHERE kind = 'invariant' AND words = ?1
        AND (outcome IS NOT 'stale' OR body ->> '$.wrong' IS NOT NULL)
    ORDER BY coalesce(outcome, '') IN ('stale', 'declined'), id DESC LIMIT 1";
const RETRIED: &str = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0,
        body = json_set(body, '$.wrong', NULL)
    WHERE id = ?1 AND kind = 'invariant' AND outcome = 'disputed'";
const KNOWN: &str = "SELECT json_quote(id) FROM line LEFT JOIN resting ON bug = id
    WHERE kind = 'bug' AND (state <> 'done' OR until_ms IS NOT NULL
            OR ?3 AND outcome = 'landed' AND parent IS NULL)
        AND (body ->> '$.claim.probe' = ?2
            OR instr(char(10) || words || char(10), char(10) || ?1 || char(10)))
    ORDER BY state = 'done' AND until_ms IS NULL,
        coalesce(body ->> '$.claim.probe' = ?2, 0) DESC, id LIMIT 1";
const FOUND: &str = "SELECT json_quote(bug.id) FROM line JOIN line AS bug ON bug.parent = line.id
    WHERE line.parent = ?1 AND line.kind = 'files' AND bug.kind = 'bug' AND bug.state <> 'done'";
const DISPUTED: &str = "SELECT bug.record FROM line JOIN line AS bug ON bug.parent = line.id
    WHERE line.parent = ?1 AND line.kind = 'files' AND bug.kind = 'bug'
        AND (bug.state <> 'done' OR bug.outcome = 'disputed' OR bug.added_by = 'agent'
            AND bug.outcome NOT IN ('landed', 'duplicate', 'declined'))
    ORDER BY bug.outcome IS NOT 'disputed', bug.state = 'done', bug.id DESC LIMIT 1";
const UPHOLD: &str = "UPDATE line SET outcome = iif(kind = 'invariant', 'written', NULL),
        state = CASE kind WHEN 'bug' THEN 'waiting' WHEN 'files' THEN 'taken' ELSE 'done' END
    WHERE id IN (?1, ?2) AND state = 'done' AND (outcome = 'disputed' OR kind = 'bug')";
const REPLACED: &str = "UPDATE line SET outcome = 'duplicate', added_by = 'agent',
        body = json_set(body, '$.claim', json((SELECT body -> '$.claim' FROM line WHERE id = ?2)))
    WHERE id = ?1 AND state = 'done'";
const OVERRULE: &str = "UPDATE line SET body = iif(id = ?1,
        json_set(body, '$.overruled', json(?3)), json_remove(body, '$.overruled'))
    WHERE id IN (?1, ?2)";
const ADOPT: &str = "UPDATE line SET (parent, body) = (SELECT find.parent,
            json_set(line.body, '$.hunt', find.body ->> '$.hunt')
        FROM line AS find WHERE find.id = ?2)
    WHERE id = ?1 AND parent IS NULL AND id > (SELECT parent FROM line WHERE id = ?2)";
const TESTED: &str = "UPDATE line SET state = 'waiting', tries = 0, after_ms = 0,
        body = ?2 ->> '$.body', same = ?3
    WHERE id = ?1 AND state <> 'done' AND NOT EXISTS (SELECT 1 FROM run
        WHERE run.id = line.run AND line.state = 'taken' AND record ->> '$.outcome' IS NULL)";
const UNTESTED: &str = "SELECT record FROM line
    WHERE kind = 'bug' AND state <> 'done' AND body ->> '$.claim' IS NULL
        AND instr(char(10) || words || char(10), char(10) || ?1 || char(10))";
const DROPPED: &str = "UPDATE line SET state = 'done', outcome = ?3,
        body = json_set(body, '$.claim', json(coalesce(?2, body -> '$.claim')))
    WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM line AS part JOIN run ON run.id = part.run
        WHERE (part.id = line.id OR part.parent = line.id)
            AND part.state = 'taken' AND run.record ->> '$.outcome' IS NULL)";
const TWIN: &str = "SELECT json_quote(id) FROM line WHERE kind = 'bug'
        AND body ->> '$.claim.probe' = ?1 AND outcome IS NOT 'duplicate'
    ORDER BY id DESC LIMIT 1";
pub(super) const SEARCHED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'files' AND state = 'waiting' AND parent = ?1";
const PAGE: &str = "SELECT record FROM line
    WHERE kind = coalesce(?1, kind) AND id < coalesce(?2, id + 1)
        AND (?3 OR added_by = 'agent')
    ORDER BY id DESC LIMIT ?4";
const BELOW: &str = "SELECT json_object('id', id, 'kind', kind, 'words', words,
        'state', coalesce(outcome, state))
    FROM line WHERE parent = ?1 ORDER BY id DESC LIMIT ?2";

pub(super) const UNSTATED: Body = Body::rule(None, Severity::High, Vec::new());

#[derive(Clone, Debug)]
pub struct Told {
    pub kind: Kind,
    pub words: String,
    pub parent: Option<u64>,
    pub files: Vec<String>,
    pub test: Option<String>,
    pub patch: Option<String>,
    pub overrules: Vec<String>,
}

impl Told {
    fn check(&self) -> Result<()> {
        let more = (self.parent.is_some(), self.files.len(), self.test.is_some());
        let (is_so, needs) = match self.kind {
            Kind::Project => (more == (false, 0, false), "a document needs only its path"),
            Kind::Behaviour => (more == (false, 0, false), "a behaviour needs only words"),
            Kind::Invariant => (
                matches!(more, (_, 0, false)),
                "an invariant needs only words, --parent names the behaviour it follows from",
            ),
            Kind::Files => (
                matches!(more, (_, 1..=PLACES_MAX, false)),
                "files need --file, once for each, --parent names the invariant they belong to",
            ),
            Kind::Bug => (
                matches!(more, (_, 0, false) | (_, 1, _)),
                "a bug needs only words, and with --test also the --file it stands beside, \
                 --parent names the merged fix it came with or that left it, or \
                 the invariant that counts",
            ),
            Kind::Proof => (
                matches!(more, (true, 0 | 1, true)),
                "a proof needs the bug as --parent and a --test that fails because of it",
            ),
            Kind::Fix => (
                matches!(more, (true, 0, _)) && self.patch.is_some(),
                "a fix needs the bug as --parent and a --patch",
            ),
            Kind::Approval => (
                matches!(more, (true, 0, false)),
                "an approval needs the fix as --parent",
            ),
        };
        ensure!(is_so, needs);
        ensure!(
            self.patch.is_none() || self.kind == Kind::Fix,
            "only a fix takes --patch"
        );
        ensure!(
            self.test
                .iter()
                .all(|test| (1..=PROBE_BYTES_MAX).contains(&test.len())),
            "a test has 1 to {PROBE_BYTES_MAX} bytes"
        );
        ensure!(
            self.overrules.is_empty() || self.kind == Kind::Bug,
            "only a bug takes --overrules"
        );
        let has_code = self.test.is_some() || self.patch.is_some();
        assert!(self.files.len() <= PLACES_MAX);
        assert!(self.kind != Kind::Approval || !has_code);
        Ok(())
    }

    fn stands_on(&self, above: &Row) -> Result<()> {
        let kind = match self.kind {
            Kind::Invariant => Kind::Behaviour,
            Kind::Files => Kind::Invariant,
            Kind::Bug if above.body.kind() == Kind::Invariant => Kind::Invariant,
            Kind::Approval | Kind::Bug => Kind::Fix,
            _ => Kind::Bug,
        };
        let is_over = |end| match kind {
            Kind::Fix if self.kind == Kind::Bug => end != Outcome::Ready,
            Kind::Bug | Kind::Fix => true,
            _ if end == Outcome::Disputed => self.kind != Kind::Bug,
            _ => matches!(end, Outcome::Stale | Outcome::Declined),
        };
        assert!(above.id > 0);
        assert!(kind < self.kind || self.kind == Kind::Bug);
        ensure!(
            above.body.kind() == kind,
            "row {} is no {}",
            above.id,
            json!(kind)
        );
        ensure!(
            !above.outcome.is_some_and(is_over),
            "row {} has ended",
            above.id
        );
        let author = match &above.body {
            Body::Fix(fix) => fix["attempts"]["author"].as_str(),
            _ => None,
        };
        ensure!(
            self.kind != Kind::Approval || author.is_some_and(|author| author != AGENT),
            "row {} was written by hand, so models review it once its tests have passed",
            above.id
        );
        Ok(())
    }

    fn claim(&self) -> Option<Claim> {
        let title = clipped(self.words.lines().next().unwrap_or(""), TITLE_BYTES_MAX);
        assert!(title.len() <= TITLE_BYTES_MAX);
        assert!(self.test.is_none() || matches!(self.kind, Kind::Bug | Kind::Proof));
        self.test.clone().map(|probe| Claim {
            title: title.to_owned(),
            probe,
            ..Claim::default()
        })
    }

    fn put(&self, db: &Saving<'_>, body: Body) -> Result<u64> {
        let above = self.parent.map(|id| row(db, id)).transpose()?;
        above.iter().try_for_each(|above| self.stands_on(above))?;
        let mut draft = Draft {
            parent: self.parent,
            words: self.words.clone(),
            body,
            added_by: AGENT.into(),
            run: None,
        };
        match (&draft.body, above) {
            (Body::Bug(given), Some(bug)) if self.kind == Kind::Proof => {
                return prove(db, &bug, given);
            }
            (Body::Bug(given), Some(rule)) if matches!(rule.body, Body::Invariant(_)) => {
                return self.uphold(db, rule.id, given);
            }
            (Body::Bug(given), above) => {
                let fix = above.map(|fix| merged(db, &fix)).transpose()?;
                if let Some(row) = known(db, Some(&self.words), given, false)? {
                    ensure!(
                        fix.is_none() || fix == row.parent,
                        "row {} is this bug already, and not below that fix",
                        row.id
                    );
                    if let Some(claim) = &given.claim {
                        prove(db, &row, given)?;
                        join(db, row.id, claim, &self.words)?;
                    }
                    assert_eq!(db.execute(AHEAD, (row.id, &self.words))?, 1);
                    return overrule(db, row.id, row.id, given);
                }
            }
            (Body::Invariant(_), _) => return rule_again(db, &draft),
            (Body::Files(_), Some(rule)) => draft.words = rule.words,
            (Body::Files(_), None) => {
                let rule = Draft {
                    body: UNSTATED,
                    ..draft.clone()
                };
                let rule = row(db, rule_again(db, &rule)?)?;
                self.stands_on(&rule)?;
                draft.parent = Some(rule.id);
            }
            (Body::Fix(_) | Body::Approval(_), Some(above)) => {
                assert_eq!(db.execute(AHEAD, (above.id, None::<&str>))?, 1);
            }
            _ => {}
        }
        assert!(draft.parent.is_some() || self.kind < Kind::Proof);
        add(db, &draft)
    }

    fn uphold(&self, db: &Saving<'_>, rule: u64, given: &Bug) -> Result<u64> {
        let find = rows::<Row>(db, DISPUTED, [rule])?.pop();
        let find = find.with_context(|| format!("row {rule} has no find to go on with"))?;
        assert!(db.execute(UPHOLD, (find.parent, rule))? <= 2);
        assert_ne!(find.outcome, Some(Outcome::Landed));
        let sought = given.claim.as_ref().map_or(find.bug(), |_| Ok(given))?;
        let twin = known(db, Some(&self.words), sought, true)?;
        let twin = twin.filter(|twin| twin.id != find.id && twin.step().is_none());
        let bug = match twin {
            Some(twin) => {
                let is_free = find.outcome.is_some() && db.execute(ADOPT, (twin.id, find.id))? == 1;
                ensure!(is_free, "row {} is about the same bug already", twin.id);
                assert_eq!(db.execute(REPLACED, (find.id, twin.id))?, 1);
                twin
            }
            None => {
                assert!(db.execute(UPHOLD, (find.id, rule))? <= 1);
                find
            }
        };
        let is_fixed = bug.outcome == Some(Outcome::Landed);
        if given.claim.is_some() && !is_fixed {
            prove(db, &bug, given)?;
        }
        let claim = given.claim.as_ref().or(bug.bug()?.claim.as_ref());
        let claim = claim.context("a find without a test")?;
        join(db, bug.id, claim, &self.words)?;
        let why = || format!("say it in 1 to {WORDS_CHARS_MAX} characters, with all said before");
        let said = db.execute(AHEAD, (bug.id, &self.words));
        assert_eq!(said.with_context(why)?, 1);
        ensure!(row(db, bug.id)?.words.contains(&self.words), why());
        if is_fixed {
            crate::bugs::answer(db, bug.id)?;
        }
        overrule(db, rule, bug.id, given)
    }
}

fn overrule(db: &Saving<'_>, on: u64, bug: u64, given: &Bug) -> Result<u64> {
    assert!(on > 0);
    if !given.overruled.is_empty() {
        let tests = json!(given.overruled).to_string();
        let told = db.execute(OVERRULE, (on, bug, tests))?;
        assert_eq!(told, 1 + usize::from(on != bug));
    }
    Ok(bug)
}

fn told_tests(rows: &[Row]) -> Vec<Overruled> {
    assert!(rows.len() <= ABOVE_MAX);
    let own = rows.iter().take_while(|row| row.body.kind() != Kind::Fix);
    let mut told = own.filter_map(|row| match &row.body {
        Body::Bug(bug) => Some(&bug.overruled),
        Body::Invariant(rule) => Some(&rule.overruled),
        _ => None,
    });
    let told = told.find(|tests| !tests.is_empty());
    told.cloned().unwrap_or_default()
}

fn merged(db: &Saving<'_>, fix: &Row) -> Result<u64> {
    assert!(matches!(fix.body, Body::Fix(_)));
    let run = fix.run.map(|run| journal::trace(db, run)).transpose()?;
    let end = run.flatten().and_then(|run| run.outcome);
    ensure!(end == Some(Outcome::Landed), "row {} is not merged", fix.id);
    assert_eq!(fix.outcome, Some(Outcome::Ready));
    Ok(fix.id)
}

fn rule_again(db: &Saving<'_>, draft: &Draft) -> Result<u64> {
    assert_eq!(draft.added_by, AGENT);
    let Some(rule) = rows::<u64>(db, SAID, [&draft.words])?.pop() else {
        return add(db, draft);
    };
    assert!(db.execute(RETRIED, [rule])? <= 1);
    reopen(db, &[rule])?;
    db.execute(AHEAD, (rule, None::<&str>))?;
    Ok(rule)
}

fn known(
    db: &Saving<'_>,
    words: Option<&str>,
    given: &Bug,
    is_fixed_too: bool,
) -> Result<Option<Row>> {
    let test = given.claim.as_ref().map(|claim| &claim.probe);
    assert!(words.is_some() || test.is_some());
    let asked = (words, test, is_fixed_too);
    let Some(id) = rows::<u64>(db, &resting(KNOWN), asked)?.pop() else {
        return Ok(None);
    };
    let wake = changes::wake("until_ms IS NOT NULL AND (bug = ?1 OR report_id = ?1)");
    db.execute(&wake, [id])?;
    let known = row(db, id)?;
    assert!(is_fixed_too || known.outcome.is_none());
    Ok(Some(known))
}

fn prove(db: &Saving<'_>, row: &Row, given: &Bug) -> Result<u64> {
    let (bug, given) = (row.bug()?.clone(), given.clone());
    let test = |bug: &Bug| bug.claim.as_ref().map(|claim| claim.probe.clone());
    assert!(given.claim.is_some());
    if test(&bug) == test(&given) {
        return Ok(row.id);
    }
    let is_tested = bug.claim.is_some() || !rows::<u64>(db, FOUND, [row.id])?.is_empty();
    ensure!(
        !is_tested || row.outcome.is_some(),
        "row {} has its test already",
        row.id
    );
    let target = given.target.or(bug.target.clone());
    ensure!(target.is_some(), "name the --file the test stands beside");
    let bug = Bug {
        target,
        runtime: given.runtime.or(bug.runtime),
        claim: given.claim,
        ..bug
    };
    if let Some(other) = known(db, None, &bug, false)? {
        bail!("row {} has this test already", other.id);
    }
    let draft = Draft {
        parent: row.parent,
        words: row.words.clone(),
        body: Body::Bug(bug),
        added_by: AGENT.into(),
        run: None,
    };
    let record = database::record(&draft.body, ROW_BYTES_MAX)?;
    let tested = db.execute(TESTED, (row.id, record, draft.same()))?;
    assert!(tested <= 1);
    changed(tested, row.id).context("a model looks for its files right now, try again soon")?;
    db.execute(SEARCHED, [row.id])?;
    Ok(row.id)
}

fn join(db: &Saving<'_>, bug: u64, claim: &Claim, words: &str) -> Result<()> {
    assert!(!claim.probe.is_empty());
    let same = rows::<Row>(db, UNTESTED, [words])?;
    assert!(same.iter().all(|row| row.id != bug));
    for row in same {
        if !rows::<u64>(db, FOUND, [row.id])?.is_empty() {
            continue;
        }
        drop_bug(db, row.id, Some(claim), Outcome::Duplicate)?;
        db.execute(AHEAD, (bug, row.words))?;
    }
    Ok(())
}

pub(crate) fn drop_bug(
    db: &Saving<'_>,
    bug: u64,
    claim: Option<&Claim>,
    end: Outcome,
) -> Result<()> {
    assert!(matches!(end, Outcome::Duplicate | Outcome::Declined));
    assert_eq!(claim.is_some(), end == Outcome::Duplicate);
    let claim = claim.map(|claim| json!(claim).to_string());
    let dropped = db.execute(DROPPED, (bug, claim, json!(end).as_str()))?;
    changed(dropped, bug).context("a model works on it, try again soon")?;
    db.execute(SEARCHED, [bug])?;
    Ok(())
}

pub(crate) fn unused(db: &Saving<'_>, above: u64) -> Result<()> {
    assert!(above > 0);
    db.execute(UNUSED, [above])?;
    assert!(rows::<Row>(db, GIVEN, ("fix", above))?.is_empty());
    Ok(())
}

pub(crate) fn hand_over(
    db: &Saving<'_>,
    given: &Row,
    run: u64,
    is_fit: bool,
) -> Result<Option<Row>> {
    assert_eq!(given.added_by, AGENT);
    let row = take(db, given.id, run, crate::now_ms()?)?;
    let is_fix = row.body.kind() == Kind::Fix;
    assert!(is_fix || is_fit);
    if is_fix && is_fit {
        return Ok(Some(row));
    }
    let end = [Outcome::Written, Outcome::Stale][usize::from(is_fix)];
    done(db, &row, end).map(|()| None)
}

impl Snapshot {
    pub fn fitting(&self, plan: &Plan, mut edit: Edit) -> Result<Edit, String> {
        assert!(!plan.target.is_empty());
        let patches = self.try_patched(plan, &edit)?;
        assert!((1..=plan.files_max(edit.bugs())).contains(&patches.len()));
        self.kept_tests(plan, &edit)?;
        edit.test = edit.test.filter(|_| plan.kept_test.is_ok());
        for part in edit.parts.iter_mut().filter(|_| plan.kept_test.is_err()) {
            part.test = None;
        }
        assert!(edit.test.is_some() || plan.kept_test.is_err());
        Ok(edit)
    }

    pub(crate) fn hand_in(&self, plan: &Plan, given: &Row, sheet: &mut Sheet) -> Result<Reply> {
        assert!(sheet.meter.calls.is_empty());
        assert_eq!(given.added_by, AGENT);
        (sheet.meter.model, sheet.meter.summary) = (Some(AGENT.into()), Some(given.words.clone()));
        let Body::Fix(edit) = &given.body else {
            return Ok(Reply::Review(true));
        };
        sheet.over.push("repair".into());
        let edit: Edit = serde_json::from_value(edit.clone())?;
        let fits = self.fitting(plan, edit);
        sheet.correction = fits.as_ref().err().map(|why| json!({"patch_error": why}));
        Ok(Reply::Repair(fits.ok()))
    }
}

impl Repo {
    pub fn tell(&self, told: &Told) -> Result<Value> {
        told.check()?;
        assert!(self.state_dir.is_absolute());
        let found = self.discover(None)?;
        let id = match told.kind {
            Kind::Project => self.read_first(&found, &told.words)?,
            _ => {
                let body = self.body(found, told)?;
                self.change(|db| told.put(db, body))?
            }
        };
        assert!(id > 0);
        self.show(&self.row(id)?)
    }

    fn read_first(&self, found: &Inventory, path: &str) -> Result<u64> {
        let (version, text) = if path == WHOLE {
            (found.base.head.clone(), String::new())
        } else {
            let version = found.documents().remove(path);
            let version =
                version.with_context(|| format!("{path} is no document of the project"))?;
            let text = self.document(&version)?;
            (version, text)
        };
        assert!(!version.is_empty());
        let first = self.change(|db| renew(db, path, &version, Some(&text), AGENT))?;
        assert_ne!(first, Some(0));
        first.context("a document without a part")
    }

    fn named(&self, found: &Inventory, told: &[String]) -> Result<Vec<Overruled>> {
        let mut tests = Vec::with_capacity(told.len());
        for told in told {
            let (path, name) = told.split_once(':').context("name it as FILE:NAME")?;
            let text = self.test_at(&found.base.head, path, name);
            let why = || format!("{path} has no test {name:?}, once and with clear borders");
            let (path, name, text) = (path.into(), name.into(), text.with_context(why)?);
            tests.push(Overruled { path, name, text });
        }
        let bytes: usize = tests.iter().map(|test| test.text.len()).sum();
        assert_eq!(tests.len(), told.len());
        assert!(tests.iter().all(|test| test.text.contains(&test.name)));
        ensure!(
            bytes <= PROBE_BYTES_MAX,
            "name tests of {PROBE_BYTES_MAX} bytes at most, all together"
        );
        Ok(tests)
    }

    fn test_at(&self, head: &str, path: &str, name: &str) -> Option<String> {
        assert!(matches!(head.len(), 40 | 64));
        let source = self.git(&["cat-file", "blob", &format!("{head}:{path}")]);
        test_text(&source.ok()?, name).map(str::to_owned)
    }

    pub(crate) fn overruled(&self, rows: &[Row], head: &str) -> Vec<Overruled> {
        let mut tests = told_tests(rows);
        let is_rule = |row: &&Row| matches!(row.body, Body::Invariant(_));
        let rule = rows.iter().find(is_rule).and_then(|rule| rule.outcome);
        tests.retain(|test| {
            let text = self.test_at(head, &test.path, &test.name);
            rule != Some(Outcome::Stale) && text.as_ref() == Some(&test.text)
        });
        assert!(rows.len() <= ABOVE_MAX);
        assert!(tests.iter().all(|test| test.text.contains(&test.name)));
        tests
    }

    pub(crate) fn overruled_for(&self, run: &Ticket) -> Result<Vec<Overruled>> {
        let rows = run.bug.or(run.row).map(|row| self.above(row)).transpose()?;
        assert!(run.id > 0);
        assert!(rows.iter().all(|rows| !rows.is_empty()));
        Ok(self.overruled(&rows.unwrap_or_default(), &run.base.head))
    }

    pub(super) fn overrule(&self, plan: &mut Plan, rows: &[Row]) -> Result<()> {
        assert!(plan.closed.is_empty());
        plan.overruled = self.overruled(rows, &plan.base.head);
        for Overruled { path, .. } in &plan.overruled {
            if plan.editable.contains_key(path) || plan.hardening.contains_key(path) {
                continue;
            }
            let entry = self.git(&["ls-tree", &plan.base.head, "--", path])?;
            let mode = entry.split_whitespace().next().context("missing mode")?;
            plan.hardening.insert(path.clone(), mode.to_owned());
            plan.closed.insert(path.clone());
            if !plan.context.contains(path) {
                plan.context.push(path.clone());
            }
        }
        assert!(plan.closed.len() <= plan.overruled.len());
        Ok(())
    }

    fn lapsed(&self, bug: &Row) -> Result<Option<String>> {
        assert!(matches!(bug.body, Body::Bug(_)));
        let rows = self.above(bug.id)?;
        let mut tests = told_tests(&rows);
        let is_over = matches!(bug.outcome, Some(Outcome::Landed | Outcome::Duplicate));
        let is_over = is_over || bug.bug()?.undo.is_some();
        if tests.is_empty() || is_over || bug.added_by != AGENT {
            return Ok(None);
        }
        let kept = self.overruled(&rows, &self.base()?.head);
        tests.retain(|test| !kept.contains(test));
        let test = tests.first();
        let why = test.map(|Overruled { path, name, .. }| {
            format!(
                "no fix may rewrite {path}:{name} any more, because it or the invariant has \
                    changed since. Overrule it again if it still expects the opposite"
            )
        });
        Ok(why)
    }

    fn body(&self, found: Inventory, told: &Told) -> Result<Body> {
        let versions = found.versions();
        let mut seen = BTreeSet::new();
        let paths = told.files.iter().filter(|path| seen.insert(*path));
        let place = |path: &String| {
            let oid = versions.get(path.as_str());
            let oid = oid.with_context(|| format!("{path} is no file Symbiote may change here"))?;
            let (path, oid, why) = (path.clone(), (*oid).to_owned(), String::new());
            Ok(Place { path, oid, why })
        };
        let files = paths.map(place).collect::<Result<Vec<_>>>()?;
        assert!(files.len() <= told.files.len());
        assert!(files.len() <= PLACES_MAX);
        Ok(match told.kind {
            Kind::Behaviour => Body::promise(String::new(), String::new()),
            Kind::Files => Body::Files(Files {
                how: told.words.clone(),
                files,
                read: None,
            }),
            Kind::Bug | Kind::Proof => Body::Bug(Bug {
                runtime: files.first().map(|_| found.selection()),
                target: files.into_iter().next().map(|file| file.path),
                claim: told.claim(),
                overruled: self.named(&found, &told.overrules)?,
                ..Bug::default()
            }),
            Kind::Fix => Body::Fix(json!(self.fitting(found, told)?)),
            Kind::Approval => Body::Approval(Approved::Given {}),
            _ => UNSTATED,
        })
    }

    fn fitting(&self, found: Inventory, told: &Told) -> Result<Edit> {
        let row = self.row(told.parent.context("no bug")?)?;
        told.stands_on(&row)?;
        let bug = row.bug()?.clone();
        let (Some(target), Some(claim)) = (bug.target, bug.claim) else {
            bail!("row {} has no test yet, add a proof first", row.id)
        };
        let runtime = bug.runtime.unwrap_or(found.selection());
        let mut plan = self.plan_for_target(found, runtime, &target, None, None)?;
        self.overrule(&mut plan, &self.above(row.id)?)?;
        plan.take_back(bug.undo);
        plan.keep_to(&claim);
        assert_eq!(plan.target, target);
        let snapshot = self.snapshot(&plan)?;
        let edit = Edit {
            invariant: None,
            test: told.test.clone(),
            edits: snapshot.edits(&plan, told.patch.as_deref().unwrap_or_default())?,
            parts: vec![],
        };
        assert!(!edit.edits.is_empty());
        let fits = snapshot.fitting(&plan, edit);
        fits.map_err(|why| anyhow!("the patch does not fit: {why}"))
    }

    pub(crate) fn given(&self, kind: Kind, above: Option<u64>) -> Result<Option<Row>> {
        assert_ne!(above, Some(0));
        let given = self
            .read::<Row>(GIVEN, (json!(kind).as_str(), above))?
            .pop();
        assert!(given.iter().all(|row| row.added_by == AGENT));
        Ok(given)
    }

    pub fn rows(&self, kind: Option<Kind>, before: Option<u64>) -> Result<Vec<Row>> {
        let rows: Vec<Row> = self.read(PAGE, (json!(kind).as_str(), before, true, LISTED_MAX))?;
        assert!(rows.len() <= LISTED_MAX);
        assert!(rows.is_sorted_by(|newer, older| newer.id > older.id));
        Ok(rows)
    }

    pub fn listed(
        &self,
        kind: Option<Kind>,
        before: Option<u64>,
        is_all: bool,
    ) -> Result<Vec<Value>> {
        let kind = json!(kind);
        let rows = self.read::<Row>(PAGE, (kind.as_str(), before, is_all, LISTED_MAX))?;
        assert!(before.is_none_or(|before| rows.iter().all(|row| row.id < before)));
        assert!(is_all || rows.iter().all(|row| row.added_by == AGENT));
        rows.iter().map(|row| self.show(row)).collect()
    }

    fn show(&self, row: &Row) -> Result<Value> {
        let runs = self.looks(row.id)?;
        let last = runs.last();
        let state = match (row.outcome, last.map(|run| run.outcome)) {
            (Some(end), _) | (None, Some(Some(end @ Outcome::Ready))) => json!(end),
            (None, Some(None)) => json!("working"),
            _ => json!("waiting"),
        };
        let (files, note) = match &row.body {
            Body::Bug(bug) => (bug.target.iter().collect(), self.lapsed(row)?),
            Body::Files(place) => (
                place.files.iter().map(|file| &file.path).collect(),
                Some(place.how.clone()),
            ),
            Body::Invariant(rule) => (vec![], rule.wrong.clone()),
            _ => (vec![], None),
        };
        let claim = row.bug().ok().and_then(|bug| bug.claim.as_ref());
        let same_as = match claim.filter(|_| row.outcome == Some(Outcome::Duplicate)) {
            Some(claim) => self.read::<u64>(TWIN, [&claim.probe])?.pop(),
            None => None,
        };
        let below = self.read::<Value>(BELOW, (row.id, LISTED_MAX as u32))?;
        assert!(!row.words.is_empty());
        assert!(state.is_string());
        Ok(json!({
            "id": row.id, "kind": row.body.kind(), "words": row.words, "parent": row.parent,
            "files": files, "note": note, "added_by": row.added_by, "added_ms": row.added_ms,
            "state": state, "runs": runs.iter().map(|run| run.run.id).collect::<Vec<_>>(),
            "title": last.and_then(|run| run.title.as_ref()),
            "answer": last.and_then(Trace::last_word),
            "fix": last.and_then(|run| run.run.proposal.as_ref()),
            "below": below, "same_as": same_as,
        }))
    }
}
