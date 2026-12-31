use super::basis::shelved;
use super::told::SEARCHED;
use super::*;
use crate::advisory::Schedule;
use crate::learning::SECOND_READER;
use crate::project::{FILES_MAX, Inventory};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use symbiote_core::Update;
use symbiote_core::line::STANDING;

const RULES: &str = "SELECT record FROM line WHERE kind = 'invariant' AND added_by = 'symbiote'";
const NEWEST: &str = "SELECT place.record FROM place JOIN line AS rule ON rule.id = place.parent
    WHERE iif(rule.kind = 'bug', place.state <> 'done',
            rule.outcome NOT IN ('stale', 'declined', 'disputed', 'duplicate'))
        AND place.outcome IS NOT 'stale'
    ORDER BY place.id";
pub(super) const SPARES: &str = "SELECT place.id FROM place
    JOIN line AS rule ON rule.id = place.parent
    LEFT JOIN (SELECT same, count(DISTINCT model) AS tried FROM looked
        WHERE model IN (SELECT value FROM json_each(?3)) GROUP BY same
    ) AS seen ON seen.same = place.same
    WHERE rule.outcome = 'written' AND place.state = 'done'
        AND place.outcome NOT IN ('stale', 'written')
        AND coalesce(seen.tried, 0) < json_array_length(?3)
        AND NOT EXISTS (SELECT 1 FROM run WHERE run.id = rule.run AND rule.kind = 'invariant'
            AND coalesce(run.record ->> '$.knobs.find_version', 0) < ?4)";
const GIVEN_UP: &str =
    "SELECT json_quote(id) FROM line WHERE outcome = 'interrupted' AND takes < ?1
    AND kind IN ('project', 'behaviour', 'invariant') ORDER BY run, id LIMIT 1";
const RESTED: &str = "WITH resting AS (
    SELECT line.id AS bug, run.record ->> '$.finished_ms' AS finished,
        CASE WHEN harm IN ('high', 'critical') AND added_by <> 'agent'
            THEN coalesce(body ->> '$.rest_until_ms', (run.record ->> '$.finished_ms') + ?2 * takes)
        END AS until_ms
    FROM line JOIN run ON run.id = line.run
    WHERE kind = 'bug' AND state = 'done' AND tries >= 0
        AND outcome IN ('no_repair', 'regression', 'rejected')
        AND body ->> '$.claim' IS NOT NULL AND body ->> '$.update' IS NULL
        AND run.record ->> '$.feedback' IS NOT 'false-positive'
        AND NOT EXISTS (SELECT 1 FROM line AS later
            WHERE later.kind = 'bug' AND later.same = line.same AND later.id > line.id)
    ) UPDATE OR IGNORE line
    SET state = 'waiting', outcome = NULL, tries = 0, after_ms = coalesce(until_ms, 0),
        body = iif(until_ms IS NULL, body, json_set(body, '$.rest_until_ms', until_ms))
    FROM resting WHERE id = bug AND (until_ms IS NOT NULL
        OR finished + (?2 << min(max(takes, 3), 16) - 1) <= ?1)";
const EARLY: &str = "SELECT json_quote(line.id) FROM line INDEXED BY line_state
    JOIN run ON run.id = line.run
    JOIN run AS hunt ON hunt.id = line.body ->> '$.hunt'
    WHERE kind = 'bug' AND state = 'waiting' AND tries = 0 AND misses = 0
        AND takes > 0 AND takes < ?3 AND harm = 'critical' AND added_by <> 'agent'
        AND body ->> '$.claim' IS NOT NULL AND body ->> '$.update' IS NULL
        AND after_ms > ?1 AND after_ms = body ->> '$.rest_until_ms'
        AND after_ms = (run.record ->> '$.finished_ms') + ?2 * takes
        AND run.record ->> '$.outcome' = 'rejected'
        AND hunt.record ->> '$.finished_ms' IS NOT NULL
        AND coalesce(hunt.record ->> '$.run.bug', line.id) = line.id
        AND hunt.record ->> '$.feedback' IS NOT 'false-positive'
        AND NOT EXISTS (SELECT 1 FROM line AS other
            WHERE other.kind = 'bug' AND other.same = line.same AND other.id <> line.id)
        AND takes = (SELECT count(*) FROM (SELECT 1 FROM run AS history
            WHERE history.record ->> '$.run.bug' = line.id LIMIT ?3))
    ORDER BY line.id LIMIT ?4";
const RESTING: &str = "SELECT count(*) FILTER (WHERE line.state = 'done'
        AND (line.outcome = 'declined'
            OR run.record ->> '$.feedback' <> 'useful'
            OR run.record ->> '$.delivery.note' IS NOT NULL
            OR line.outcome = 'landed' AND line.body ->> '$.update.from' = ?1 ->> '$.from'
                AND line.body ->> '$.update.manifest' = ?1 ->> '$.manifest'
                AND line.body ->> '$.update.section' = ?1 ->> '$.section'
        )),
        coalesce(max(run.record ->> '$.finished_ms' + (?3 << min(16, (
                    SELECT count(*) FROM line AS earlier WHERE earlier.id < line.id
                        AND earlier.body ->> '$.update.package' = ?1 ->> '$.package'
                        AND earlier.outcome NOT IN ('stale', 'interrupted')
                        AND earlier.body ->> '$.update.from' = ?1 ->> '$.from'
                        AND earlier.body ->> '$.update.to' = ?1 ->> '$.to'
                        AND earlier.body ->> '$.update.lock' = ?1 ->> '$.lock'
                )))) FILTER (WHERE line.outcome NOT IN ('stale', 'interrupted', 'landed')
                AND line.body ->> '$.update.from' = ?1 ->> '$.from'
                AND line.body ->> '$.update.lock' = ?1 ->> '$.lock'), 0),
        coalesce(max(line.after_ms) FILTER (WHERE line.after_ms > ?2
            AND NOT (?4 AND line.misses = 0 AND run.record ->> '$.outcome' IS 'interrupted'
                AND EXISTS (SELECT 1 FROM stage WHERE stage.run = line.run
                    AND stage.record ->> '$.action' = 'prove'
                    AND stage.record ->> '$.meter.reason' = 'operation_failed'))
            AND line.body ->> '$.update.from' = ?1 ->> '$.from'), 0)
    FROM line LEFT JOIN run ON run.id = line.run
    WHERE line.kind = 'bug' AND line.body ->> '$.update.package' = ?1 ->> '$.package'
        AND line.body ->> '$.update.to' = ?1 ->> '$.to'";
const KEYED: &str = "UPDATE OR IGNORE line SET same = json_array(body ->> '$.update.package')
    WHERE kind = 'bug' AND state = ?1 AND body ->> '$.update' IS NOT NULL
        AND same <> json_array(body ->> '$.update.package')";
const UNWANTED: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE kind = 'bug' AND state = 'waiting' AND body ->> '$.update' IS NOT NULL
        AND NOT EXISTS (SELECT 1 FROM json_each(?1) WHERE value ->> 0 = line.same
            AND value ->> 1 = line.body ->> '$.update.from'
            AND value ->> 2 = line.body ->> '$.update.to'
            AND value ->> 3 = line.body ->> '$.update.manifest'
            AND value ->> 4 = line.body ->> '$.update.section')";
const WANTED: &str = "UPDATE line SET after_ms = ?3,
        words = ?2 ->> '$.words', body = ?2 ->> '$.body'
    WHERE id = ?1 AND state = 'waiting' AND (after_ms <> ?3 OR body <> ?2 ->> '$.body')";
const UNCOVERED: &str = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0,
        after_ms = 0, body = json_remove(body, '$.covered_by')
    WHERE kind = 'invariant' AND outcome = 'duplicate'
        AND body ->> '$.covered_by' IS NOT NULL
        AND body ->> '$.covered_by' NOT IN (SELECT id FROM ruled)";
const RENEWED: &str = "UPDATE OR IGNORE line SET body = ?2 ->> '$.body', same = ?3
    WHERE id = ?1 AND state = 'waiting'";
const GONE: &str = "UPDATE line SET state = 'done', outcome = 'stale'
    WHERE id = ?1 AND state <> 'taken'";
const FIND_AGAIN: &str =
    "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
    WHERE id = ?1 AND (state = 'done' AND outcome = 'written' AND added_by <> 'symbiote'
        OR kind = 'bug' AND state = 'taken')";
const UNREAD: &str = "SELECT json_quote((SELECT count(*) FROM line
        WHERE parent = rule.id AND kind = 'files' AND state = 'taken'))
    FROM line AS rule JOIN run ON run.id = rule.run
    WHERE rule.id = ?1 AND rule.kind = 'invariant'
        AND coalesce(run.record ->> '$.knobs.find_version', 0) < ?2";
const _: () = assert!(FILES_MAX * STANDING.len() < OPEN_MAX as usize);

#[derive(Default)]
struct Due {
    lost: BTreeSet<u64>,
    gone: Vec<u64>,
    looks: Vec<(Option<u64>, Draft)>,
}

pub(crate) fn restore_bugs(db: &Saving<'_>) -> Result<()> {
    let now = crate::now_ms()?;
    assert!(now > DAY_MS);
    assert!(!db.is_autocommit());
    db.execute(RESTED, (now, DAY_MS))?;
    let limit = Severity::Critical.rounds();
    let candidates = rows::<u64>(db, EARLY, (now, DAY_MS, limit, LISTED_MAX))?;
    assert!(candidates.len() <= LISTED_MAX);
    for id in candidates {
        let mut bug = row(db, id)?;
        assert_eq!(bug.tries, 0);
        assert!(bug.after_ms > now);
        bug.tries = bug.takes;
        if crate::bugs::can_resume(db, &bug)? {
            let resume = "UPDATE line SET tries = takes, after_ms = 0
                WHERE id = ?1 AND state = 'waiting' AND tries = 0 AND after_ms = ?2";
            changed(db.execute(resume, (id, bug.after_ms))?, id)?;
        }
    }
    Ok(())
}

fn waiting(
    db: &Connection,
    (update, severity): (&Update, Option<Severity>),
    now_ms: u64,
    schedule: &mut Schedule,
) -> Result<Option<u64>> {
    let urgent = severity == Some(Severity::Critical);
    let asked = (json!(update).to_string(), now_ms, DAY_MS, urgent);
    let (blocked, retry, after): (bool, u64, u64) = db.query_row(RESTING, asked, |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    assert!(!update.package.is_empty());
    assert!(after == 0 || after > now_ms);
    if !blocked && retry.max(after) > now_ms {
        schedule.at_ms = schedule.at_ms.min(retry.max(after));
    }
    Ok((!blocked && retry <= now_ms).then_some(after))
}

impl Repo {
    pub(crate) fn list_updates(
        &self,
        drafts: &[Draft],
        (now, mut schedule): (u64, Schedule),
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Schedule> {
        self.change(|db| {
            check()?;
            for state in ["taken", "waiting"] {
                assert!(db.execute(KEYED, [state])? <= OPEN_MAX as usize);
            }
            let mut open = BTreeMap::new();
            for draft in drafts {
                let Body::Bug(bug) = &draft.body else {
                    bail!("an update is a bug");
                };
                let update = bug.update.as_deref().context("missing update")?;
                let key = draft.same();
                let severity = bug.severity();
                if let Some(after) = waiting(db, (update, severity), now, &mut schedule)? {
                    let rank = (after, Reverse(severity));
                    if open.get(&key).is_none_or(|(best, _, _)| rank < *best) {
                        open.insert(key, (rank, draft, update));
                    }
                }
            }
            let keys: Vec<_> = open
                .iter()
                .map(|(key, (_, _, update))| {
                    json!([key, update.from, update.to, update.manifest, update.section])
                })
                .collect();
            assert_eq!(keys.len(), open.len());
            assert!(open.len() <= drafts.len());
            let gone = db.execute(UNWANTED, [json!(keys).to_string()])?;
            assert!(gone <= OPEN_MAX as usize);
            let last: u64 =
                db.query_row("SELECT coalesce(max(id), 0) FROM line", [], |r| r.get(0))?;
            for ((after, _), draft, _) in open.into_values() {
                let id = add(db, draft)?;
                let record = database::record(draft, ROW_BYTES_MAX)?;
                let changed = db.execute(WANTED, (id, record, after))?;
                assert!(changed <= 1);
                schedule.has_work |= after == 0 && (id > last || changed == 1);
            }
            Ok(schedule)
        })
    }

    pub(super) fn look_again(&self, inventory: &Inventory) -> Result<()> {
        self.change(|db| {
            whole::retire_actions(db)?;
            db.execute(&shelved(UNCOVERED), [])?;
            restore_bugs(db)
        })?;
        let rules = self.standing()?;
        let files = inventory.versions();
        let is_standing = |rule| rules.iter().any(|known| known.id == rule);
        let mut due = Due::default();
        let (mut places, mut seen) = (vec![], BTreeSet::new());
        for row in self.read::<Row>(NEWEST, [])? {
            let Body::Files(place) = &row.body else {
                bail!("row {} has no files", row.id);
            };
            let rule = row.parent.context("files of no invariant")?;
            seen.insert((rule, place.files[0].path.clone()));
            if row.state == Progress::Taken {
                continue;
            }
            let now = place.files.iter().map(|file| {
                let oid = (*files.get(file.path.as_str())?).to_owned();
                Some(Place {
                    oid,
                    ..file.clone()
                })
            });
            let now: Option<Vec<_>> = now.collect();
            if now.is_none() && !is_standing(rule) {
                due.lost.insert(rule);
            }
            places.push((rule, place.clone(), now, row));
        }
        assert!(!due.lost.iter().any(|rule| is_standing(*rule)));
        for (rule, place, now, row) in places {
            due.renew(rule, place, now, &row);
        }
        for (path, oid) in files {
            for rule in &rules {
                if !seen.contains(&(rule.id, path.to_owned())) {
                    let (path, oid) = (path.to_owned(), oid.to_owned());
                    let (how, why) = (String::new(), String::new());
                    let files = vec![Place { path, oid, why }];
                    let read = None;
                    let look = look(rule.id, &rule.words, Files { how, files, read });
                    due.looks.push((None, look));
                }
            }
        }
        self.catch_up(due, inventory)
    }

    pub(crate) fn find_again(&self, place: &Row) -> Result<bool> {
        assert!(matches!(place.body, Body::Files(_)));
        let rule = place.parent.context("files of no invariant")?;
        let unread = self.read::<u32>(UNREAD, (rule, SECOND_READER))?;
        assert!(unread.len() <= 1);
        if unread.first() == Some(&0) {
            self.change(|db| {
                db.execute(SEARCHED, [rule])?;
                assert!(db.execute(FIND_AGAIN, [rule])? <= 1);
                Ok(())
            })?;
        }
        Ok(!unread.is_empty())
    }

    pub(crate) fn spare(&self, id: u64, busy: &BTreeSet<String>) -> Result<Option<u64>> {
        let row = self.row(id)?;
        let Body::Files(place) = &row.body else {
            bail!("no files")
        };
        assert_eq!(row.id, id);
        if row.state != Progress::Done
            || busy.contains(&place.files.first().context("no files")?.path)
        {
            return Ok(None);
        }
        let next = self.change(|db| look_again(db, row))?;
        assert!(next.is_none_or(|next| next > id));
        Ok(next)
    }

    pub(crate) fn look_once_more(
        &self,
        tried: &BTreeSet<u64>,
        hunters: &[&str],
    ) -> Result<Option<Waiting>> {
        let now = crate::now_ms()?;
        let line = Self::queue(
            &self.moment("HEAD")?,
            (now, now),
            (false, true),
            None,
            &[],
            &BTreeSet::new(),
        )?;
        if !line.seats.has(Action::Hunt) || !line.is_quiet(tried, true) {
            return Ok(None);
        }
        let again = self.read::<u64>(GIVEN_UP, [hunters.len()])?.pop();
        if let Some(row) = again {
            self.change(|db| reopen(db, &[row]))?;
        } else {
            return Ok(None);
        }
        assert!(again.is_none_or(|again| !tried.contains(&again)));
        let mut offered = self.offered(now)?.into_iter();
        Ok(offered.find(|row| Some(row.id) == again))
    }

    fn standing(&self) -> Result<Vec<Row>> {
        let mut rules: Vec<Row> = self.read(RULES, [])?;
        let is_new = |(_, words): &&(_, &str)| !rules.iter().any(|rule| rule.words == *words);
        let fresh: Vec<_> = STANDING.iter().filter(is_new).collect();
        if !fresh.is_empty() {
            self.change(|db| {
                fresh.iter().try_for_each(|(_, words)| {
                    let rule = add(
                        db,
                        &Draft {
                            parent: None,
                            words: (*words).into(),
                            body: told::UNSTATED,
                            added_by: SYMBIOTE.into(),
                            run: None,
                        },
                    )?;
                    withdraw(db, rule, Outcome::Written)
                })
            })?;
            rules = self.read(RULES, [])?;
        }
        assert!(rules.len() >= STANDING.len());
        rules.retain(|rule| rule.outcome == Some(Outcome::Written));
        assert!(rules.iter().all(|rule| rule.state == Progress::Done));
        Ok(rules)
    }

    fn catch_up(&self, mut due: Due, inventory: &Inventory) -> Result<()> {
        if due.looks.is_empty() && due.gone.is_empty() {
            return Ok(());
        }
        let head = &*inventory.base.head;
        let log = ["log", "-n256", "--format=", "--name-only", head];
        let log = self.git(&log).unwrap_or_default();
        let mut touched = BTreeMap::new();
        for (age, path) in log.lines().enumerate() {
            touched.entry(path).or_insert(age);
        }
        let rank = |look: &Draft| {
            let Body::Files(place) = &look.body else {
                return None;
            };
            let path = &*place.files[0].path;
            let age = touched.get(path).copied().unwrap_or(usize::MAX);
            Some((Reverse(inventory.guidance.area_weight(path)), age))
        };
        due.looks.sort_by_key(|(_, look)| rank(look));
        self.change(|db| {
            for row in &due.gone {
                assert!(db.execute(GONE, [row])? <= 1);
            }
            for rule in &due.lost {
                assert!(db.execute(FIND_AGAIN, [rule])? <= 1);
            }
            due.looks.iter().try_for_each(|(row, look)| {
                let Some(row) = row else {
                    return add(db, look).map(drop);
                };
                let record = database::record(look, ROW_BYTES_MAX)?;
                assert!(db.execute(RENEWED, (row, record, look.same()))? <= 1);
                Ok(())
            })
        })
    }
}

impl Due {
    fn renew(&mut self, rule: u64, place: Files, now: Option<Vec<Place>>, row: &Row) {
        assert_eq!(row.parent, Some(rule));
        assert_ne!(row.state, Progress::Taken);
        let Some(files) = now.filter(|_| !self.lost.contains(&rule)) else {
            self.gone.push(row.id);
            return;
        };
        if files != place.files {
            let waiting = (row.state == Progress::Waiting).then_some(row.id);
            let look = look(rule, &row.words, Files { files, ..place });
            self.looks.push((waiting, look));
        }
    }
}

pub(crate) fn refuse_files(db: &Saving<'_>, place: &Row) -> Result<()> {
    assert!(matches!(place.body, Body::Files(_)));
    let rule = place.parent.context("files of no invariant")?;
    assert!(rule < place.id);
    let ended = db.execute(GONE, [place.id])?;
    changed(ended, place.id).context("a model works on it, try again soon")?;
    let again = db.execute(FIND_AGAIN, [rule])?;
    changed(again, rule).context("nobody can search for other files here")
}

pub(super) fn look_again(db: &Saving<'_>, row: Row) -> Result<Option<u64>> {
    let Body::Files(place) = row.body else {
        bail!("row {} has no files", row.id);
    };
    let rule = row.parent.context("files of no invariant")?;
    assert!(rule < row.id);
    if super::row(db, rule)?.outcome != Some(Outcome::Written) {
        return Ok(None);
    }
    let again = add(db, &look(rule, &row.words, place))?;
    assert!(again > row.id);
    Ok(Some(again))
}

fn look(rule: u64, words: &str, place: Files) -> Draft {
    assert!(rule > 0);
    assert!(!place.files.is_empty());
    Draft {
        parent: Some(rule),
        words: words.to_owned(),
        body: Body::Files(Files {
            read: None,
            ..place
        }),
        added_by: SYMBIOTE.into(),
        run: None,
    }
}
