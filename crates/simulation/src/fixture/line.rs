use super::*;
use std::collections::VecDeque;
use symbiote_core::Severity::{self, Critical, High, Low};
use symbiote_core::line::{Kind, Last, Rank, Seats, Waiting, due_again, is_quiet, line_up};
use symbiote_core::pace::HOUR_MS;
use symbiote_engine::line::{
    AGENT, Body, Bug, Document, Draft, Files, Formula, Place, Progress, Row, SYMBIOTE, done,
    put_back, take, withdraw, write,
};
use symbiote_providers::budget::Pace;

const CHECK_TURNS: usize = 3;
const SEATS: [(Kind, Action, usize); 8] = [
    (Kind::Approval, Action::Land, 1),
    (Kind::Fix, Action::Review, 3),
    (Kind::Proof, Action::Repair, 4),
    (Kind::Bug, Action::Prove, CHECK_TURNS + 1),
    (Kind::Behaviour, Action::Derive, 2),
    (Kind::Project, Action::Read, 4),
    (Kind::Files, Action::Hunt, 6),
    (Kind::Invariant, Action::Find, 2),
];
const PROMISE: &str = "The total is the sum of the parts";

pub(super) fn replay() -> Result<()> {
    in_order();
    by_turns();
    shared();
    alternating()?;
    seated();
    broad()?;
    retried()?;
    rated()?;
    mixed()?;
    piled_up()?;
    held_up()?;
    crowded()?;
    rests();
    rested();
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert!(repo.rows(None, None)?.is_empty());
    assert!(repo.offered(0)?.is_empty());
    assert!(!repo.state_dir.exists(), "a look at the line left a file");
    let files = grown(&repo)?;
    worked(&repo, files)?;
    replaced(&repo, files)?;
    carried(&repo)?;
    returned(&repo)?;
    refused(&repo)
}

fn waiting(id: u64, kind: Kind) -> Waiting {
    assert!(id > 0);
    Waiting {
        id,
        kind,
        run: None,
        tries: 0,
        looks: 0,
        after: None,
        is_spare: false,
        added_ms: 0,
        misses: 0,
        step: SEATS
            .iter()
            .find(|seat| seat.0 == kind)
            .map_or(Action::Plan, |seat| seat.1),
        is_behind: false,
        rank: Rank::Own,
        is_idle: false,
        is_wide: false,
        security: false,
        is_again: false,
        is_urgent: false,
        collecting_since_ms: None,
        rest_until_ms: None,
        harm: None,
    }
}

fn taken(working: &[Action]) -> Seats {
    let seats = Seats::new(working.to_vec(), CHECK_TURNS);
    assert!(!working.is_empty() || seats.has(Action::Hunt));
    seats
}

fn after(is_idle: bool) -> Last {
    Last {
        is_idle,
        ..Last::default()
    }
}

fn ids(rows: Vec<Waiting>, working: &[Action]) -> Vec<u64> {
    let count = rows.len();
    let ids = line_up(rows, &taken(working), Last::default());
    let ids: Vec<_> = ids.iter().map(|row| row.id).collect();
    assert!(ids.len() <= count);
    ids
}

fn in_order() {
    let steps = [
        Kind::Files,
        Kind::Project,
        Kind::Behaviour,
        Kind::Invariant,
        Kind::Bug,
        Kind::Proof,
        Kind::Fix,
        Kind::Approval,
    ];
    let rows = (1..).zip(steps).map(|(id, kind)| waiting(id, kind));
    assert_eq!(ids(rows.collect(), &[]), [8, 7, 6, 5, 3, 2, 1, 4]);
    let bug = |id, tries, rank, harm: Option<Severity>| Waiting {
        tries,
        rank,
        harm,
        ..waiting(id, Kind::Bug)
    };
    let bugs = vec![
        bug(1, 0, Rank::Own, None),
        bug(2, 1, Rank::Own, Some(High)),
        bug(3, 0, Rank::Own, Some(Low)),
        bug(5, 0, Rank::Own, Some(High)),
        bug(4, 0, Rank::Own, Some(High)),
        bug(6, 2, Rank::Own, Some(Critical)),
        bug(7, 1, Rank::Report, None),
        bug(8, 0, Rank::Report, None),
    ];
    assert_eq!(ids(bugs, &[]), [6, 4, 5, 2, 8, 7, 1, 3]);
    let update = Waiting {
        is_urgent: true,
        harm: Some(Critical),
        ..waiting(9, Kind::Proof)
    };
    let rows = vec![waiting(1, Kind::Fix), bug(2, 0, Rank::Report, None), update];
    assert_eq!(ids(rows, &[]), [9, 1, 2], "a known hole waits");
    let asked = |id, kind| Waiting {
        rank: Rank::Asked,
        ..waiting(id, kind)
    };
    let mut rows = vec![
        asked(1, Kind::Files),
        waiting(2, Kind::Files),
        waiting(3, Kind::Bug),
    ];
    assert_eq!(
        ids(rows.clone(), &[]),
        [1, 3, 2],
        "a requested search waited for automatic work"
    );
    for was_idle in [false, true] {
        let begun = vec![waiting(4, Kind::Fix), asked(5, Kind::Proof)];
        let first = line_up(begun, &taken(&[]), after(was_idle))[0].id;
        assert_eq!(first, 4, "a review waited for a repair");
    }
    let starts = |row: &Waiting| row.starts(Rank::Asked, true, true);
    rows.retain(starts);
    assert_eq!(ids(rows, &[]), [1, 3]);
}

fn shared() {
    use Action::{Derive, Find, Hunt};
    let kinds = [Kind::Behaviour, Kind::Files, Kind::Invariant];
    let rows = (1..).zip(kinds).map(|(id, kind)| waiting(id, kind));
    let rows: Vec<_> = rows.collect();
    let mut working = vec![];
    for _ in 0..32 {
        let next = line_up(rows.clone(), &taken(&working), Last::default());
        working.push(next[0].step);
    }
    let count = |step| working.iter().filter(|other| **other == step).count();
    let shares = [Derive, Hunt, Find].map(count);
    assert_eq!(
        shares,
        [7, 19, 6],
        "one kind of search waits for the others"
    );
    working.truncate(12);
    let count = |step| working.iter().filter(|other| **other == step).count();
    assert_eq!([Derive, Hunt, Find].map(count), [3, 7, 2]);
}

fn by_turns() {
    let idle = |id, kind| Waiting {
        is_idle: true,
        ..waiting(id, kind)
    };
    let told = Waiting {
        rank: Rank::Report,
        ..waiting(7, Kind::Invariant)
    };
    let own = [Kind::Bug, Kind::Files, Kind::Proof];
    let own: Vec<_> = (1..).zip(own).map(|(id, kind)| waiting(id, kind)).collect();
    let more = [Kind::Bug, Kind::Files, Kind::Proof];
    let more = (4..).zip(more).map(|(id, kind)| idle(id, kind));
    let rows: Vec<_> = own.into_iter().chain(more).chain([told]).collect();
    for (was_idle, order) in [
        (false, [6, 3, 7, 4, 1, 5, 2]),
        (true, [3, 6, 7, 1, 4, 2, 5]),
    ] {
        let rows = line_up(rows.clone(), &taken(&[]), after(was_idle));
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(ids, order, "{was_idle:?}");
    }
    let hunt = Waiting {
        rank: Rank::Asked,
        ..waiting(1, Kind::Files)
    };
    let rows = vec![hunt, idle(2, Kind::Files), idle(3, Kind::Invariant)];
    for (was_idle, can_hunt, order) in [
        (false, true, &[2, 3, 1][..]),
        (true, true, &[1, 2, 3]),
        (false, false, &[3, 1]),
        (true, false, &[1, 3]),
    ] {
        let mut rows = line_up(rows.clone(), &taken(&[]), after(was_idle));
        rows.retain(|row| row.starts(Rank::Asked, true, can_hunt));
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(ids, order, "a find takes turns with what is asked");
    }
    for is_idle in [true, false] {
        let bugs = (10..22).map(|id| Waiting {
            is_idle,
            ..waiting(id, Kind::Bug)
        });
        let hunts = [waiting(1, Kind::Files), idle(2, Kind::Bug)];
        let rows = ids(bugs.chain(hunts).collect(), &[]);
        assert!(rows.contains(&1), "waiting bugs hid a hunt");
        assert!(rows.contains(&2) && rows.len() > 12);
    }
    let fixes = (10..22).map(|id| idle(id, Kind::Fix));
    let rows: Vec<_> = fixes.chain([waiting(1, Kind::Proof)]).collect();
    assert_eq!(ids(rows, &[]).len(), 13, "waiting fixes hid a proof");
}

fn alternating() -> Result<()> {
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    queue.add(1, Kind::Bug, &json!({}))?;
    queue.add(6, Kind::Files, &json!({}))?;
    for sql in [
        "UPDATE line SET added_by = 'idle', state = 'done', outcome = 'written' WHERE id = 1",
        "UPDATE line SET added_by = 'symbiote' WHERE id IN (2, 3, 4)",
        "UPDATE line SET parent = 1 WHERE id IN (5, 6, 7)",
    ] {
        assert!(queue.0.write(sql, [])? > 0);
    }
    let mut taken = vec![];
    while let Some(first) = queue.first()? {
        taken.push(first.id);
        let run = queue.begin(first.id, Some(first.step))?;
        queue.end(run)?;
    }
    assert_eq!(taken, [5, 2, 6, 3, 7, 4], "one source took every turn");
    ["x", "agent"].into_iter().try_for_each(one_turn)
}

fn one_turn(other: &str) -> Result<()> {
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    queue.add(2, Kind::Invariant, &json!({}))?;
    queue.add(2, Kind::Files, &json!({}))?;
    queue.0.write(
        "UPDATE line SET added_by = iif(id < 3, 'idle', ?1)",
        [other],
    )?;
    let mut taken = vec![];
    while let Some(first) = queue.first()? {
        taken.push(first.id);
        let run = queue.begin(first.id, Some(first.step))?;
        queue.end(run)?;
    }
    assert_eq!(taken, [1, 3, 2, 4], "a turn for each, next to {other}");
    Ok(())
}

pub(super) fn marks() -> Result<()> {
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    queue.add(2, Kind::Invariant, &json!({"harm":"high","spans":[]}))?;
    let filed = json!({"harm":"high","book":1,"spans":[]});
    queue.add(1, Kind::Invariant, &filed)?;
    queue.add(256, Kind::Invariant, &json!({"harm":"high"}))?;
    queue.add(1, Kind::Files, &json!({}))?;
    queue.begin(3, None)?;
    let repo = &queue.0;
    let stale = "UPDATE line SET state = 'done', outcome = 'stale' WHERE id = 2";
    assert_eq!(repo.write(stale, [])?, 1);
    let list = || repo.read::<Value>("SELECT record FROM line ORDER BY id", []);
    let old = list()?;
    let before = repo.line_mark()?;
    let name = "Pay an invoice";
    told::symbiote(repo, &["mark", "--row", "1", "--action", name])?;
    let action = repo.line_mark()?;
    assert_ne!(before, action);
    let both = ["mark", "--row", "3", "--row", "4", "--security", "yes"];
    assert_eq!(told::symbiote(repo, &both)?["rows"], json!([3, 4]));
    let secured = repo.line_mark()?;
    assert_ne!(secured, action);
    let harm = [
        "mark", "--row", "1", "--row", "3", "--row", "4", "--harm", "critical",
    ];
    told::symbiote(repo, &harm)?;
    assert_ne!(secured, repo.line_mark()?);
    let found = repo.invariants(300)?;
    assert_eq!(found["books"][0]["action"], name);
    let rules = found["invariants"].as_array().context("no rules")?;
    assert!(rules.iter().any(|rule| rule["id"] == 3));
    for rule in rules {
        let marked = rule["id"] == 3 || rule["id"] == 4;
        assert_eq!(rule["security"], marked);
    }
    let mut expected = old.clone();
    expected[0]["body"]["action"] = json!(name);
    for row in &mut expected[2..4] {
        row["body"]["security"] = json!(true);
    }
    for id in [0, 2, 3] {
        expected[id]["body"]["harm"] = json!("critical");
    }
    assert_eq!(list()?, expected);
    let many: Vec<_> = (3..=259).collect();
    for (ids, security, action) in [
        (&[][..], None, None),
        (&many[..], None, None),
        (&[4, 4], None, None),
        (&[4, 2], None, None),
        (&[4, 260], None, None),
        (&[4, 999], None, None),
        (&[4, 1], Some(false), None),
        (&[1, 3], None, Some("")),
        (&[1], None, Some("é".repeat(61).as_str())),
    ] {
        assert!(repo.mark(ids, Some(Low), security, action).is_err());
        assert_eq!(list()?, expected);
    }
    assert!(repo.mark(&[3], None, None, None).is_err());
    repo.mark(&many[..256], Some(High), Some(false), None)?;
    let clear = ["mark", "--row", "1", "--harm", "high", "--action", ""];
    told::symbiote(repo, &clear)?;
    assert_eq!(list()?, old);
    assert_eq!(repo.line_mark()?, before);
    Ok(())
}

pub(super) fn critical() -> Result<()> {
    use Kind::{Files, Invariant};
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    queue.add(8, Invariant, &json!({}))?;
    queue.add(8, Files, &json!({}))?;
    queue.0.mark(&[2, 4, 6, 8], Some(Critical), None, None)?;
    queue.0.mark(&[4], None, Some(true), None)?;
    let under = "UPDATE line SET parent = CASE WHEN id = 12 THEN 4
        WHEN id % 2 = 0 OR id = 13 THEN 2 ELSE 3 END WHERE kind = 'files'";
    assert_eq!(queue.0.write(under, [])?, 8);
    for id in [10, 4, 12, 2, 13, 6, 14, 8, 15, 1, 16, 3, 9, 5, 11, 7] {
        let kind = if id > 8 { Files } else { Invariant };
        if id == 15 {
            let ask = "UPDATE line SET added_by = 'agent' WHERE id = 15";
            assert_eq!(queue.0.write(ask, [])?, 1);
        }
        let offered = queue.0.offered(0)?;
        let row = offered
            .iter()
            .find(|row| row.kind == kind)
            .context("no turn")?;
        assert_eq!(row.id, id, "{kind:?} took the wrong turn");
        assert_eq!(row.security, id == 4 || id == 12);
        assert_eq!(row.harm == Some(Critical), id % 2 == 0 || id == 13);
        assert_eq!(row.rank == Rank::Asked, id == 15);
        queue.begin(id, None)?;
        if id == 10 {
            let other = "WITH RECURSIVE n(i) AS (SELECT 3 UNION ALL SELECT i+1 FROM n WHERE i < 67)
                INSERT INTO run (id, written, record) SELECT i, i, json_object('run',
                    json_object('id', i)) FROM n";
            assert_eq!(queue.0.write(other, [])?, 65);
            queue.1 += 65;
        }
    }
    assert!(queue.first()?.is_none());
    Ok(())
}

fn broad() -> Result<()> {
    use Kind::{Files, Invariant};
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    let long = 12 * tables()?;
    queue.add(4, Invariant, &json!({}))?;
    queue.add(long + 6, Files, &json!({}))?;
    for (rule, harm) in [(1, Critical), (2, Low), (3, High), (4, Critical)] {
        queue.0.mark(&[rule], Some(harm), None, None)?;
    }
    let sql = "UPDATE line SET parent = max(1, id - (SELECT max(id) FROM line) + 4),
        after_ms = iif(id > 6, 0, 9) WHERE kind = 'files'";
    assert_eq!(queue.0.write(sql, [])?, long + 6);
    let is_sought = || -> Result<bool> {
        let rows = queue.0.offered(0)?;
        Ok(rows.iter().any(|row| row.kind == Invariant))
    };
    assert!(is_sought()?, "a long list hid a rule");
    let done = "UPDATE line SET state = 'done', outcome = 'no_finding', tries = 1, takes = 1
        WHERE id IN (5, 6)";
    assert_eq!(queue.0.write(done, [])?, 2);
    assert!(is_sought()?, "one rule's long list holds up the others");
    let mut taken = vec![];
    for _ in 0..9 {
        let next = queue.first()?.context("nothing waits")?;
        let rule = "SELECT json_quote(coalesce(parent, id)) FROM line WHERE id = ?1";
        let rule = queue.0.read::<u64>(rule, [next.id])?[0];
        taken.push((next.kind, rule));
        queue.begin(next.id, None)?;
    }
    assert_eq!(taken, [(Files, 1); 9], "ignored a critical rule");
    Ok(())
}

fn retried() -> Result<()> {
    for (state, outcome, next) in [
        ("taken", None, 4),
        ("waiting", Some("no_finding"), 3),
        ("waiting", Some("interrupted"), 3),
    ] {
        let dir = tempdir()?;
        let mut queue = Queue::new(dir.path())?;
        queue.add(2, Kind::Invariant, &json!({}))?;
        queue.add(3, Kind::Files, &json!({}))?;
        let under = "UPDATE line SET parent = 1 + (id = 5) WHERE kind = 'files'";
        assert_eq!(queue.0.write(under, [])?, 3);
        let run = queue.begin(3, None)?;
        let ended = "UPDATE run SET record = json_set(record, '$.outcome', ?2) WHERE id = ?1";
        assert_eq!(queue.0.write(ended, (run, outcome))?, 1);
        let back = "UPDATE line SET state = ?1, tries = 1, takes = 1 WHERE id = 3";
        assert_eq!(queue.0.write(back, [state])?, 1);
        let rows = queue.0.offered(0)?;
        let first = rows.iter().find(|row| row.kind == Kind::Files);
        assert_eq!(first.map(|row| row.id), Some(next), "{state} {outcome:?}");
    }
    Ok(())
}

fn rated() -> Result<()> {
    let dir = tempdir()?;
    let queue = Queue::new(dir.path())?;
    queue.add(1, Kind::Invariant, &json!({"harm":"critical"}))?;
    for body in [
        json!({"claim":{}}),
        json!({"claim":{"severity":"critical"}}),
        json!({"claim":{},"update":{}}),
        json!({"claim":{"severity":"high"}}),
    ] {
        queue.add(1, Kind::Bug, &body)?;
    }
    queue.add(4, Kind::Proof, &json!({}))?;
    let under = "UPDATE line SET parent = iif(kind = 'bug', 1, id - 4) WHERE id > 1";
    assert_eq!(queue.0.write(under, [])?, 8);
    let mut rows = queue.0.offered(0)?;
    rows.retain(|row| row.id > 1);
    rows.sort_by_key(|row| row.id);
    let urgent: Vec<_> = rows.iter().map(|row| (row.id, row.is_urgent())).collect();
    let rated = [2, 3, 4, 5, 6, 7, 8, 9].map(|id| (id, matches!(id, 3 | 4 | 7 | 8)));
    assert_eq!(urgent, rated, "a rule's rating opened the fast track");
    assert!(rows.iter().all(|row| row.harm == Some(Critical)));
    let judged = "UPDATE line SET body = json_set(body, '$.harm', 'low') WHERE id = 5";
    assert_eq!(queue.0.write(judged, [])?, 1);
    let rows = queue.0.offered(0)?;
    let decided = rows.iter().filter(|row| matches!(row.id, 5 | 9));
    assert_eq!(
        decided.map(|row| row.harm).collect::<Vec<_>>(),
        [Some(Low); 2]
    );
    Ok(())
}

fn seated() {
    for (kind, step, seats) in SEATS {
        let offered = |busy| ids(vec![waiting(1, kind)], &vec![step; busy]).len();
        assert_eq!(offered(seats - 1), 1, "{kind:?} rests too early");
        assert_eq!(offered(seats), usize::from(!step.is_free()), "{kind:?}");
        let critical = Waiting {
            is_urgent: true,
            ..waiting(1, kind)
        };
        let is_urgent = matches!(kind, Kind::Bug | Kind::Proof | Kind::Fix);
        let is_offered = !ids(vec![critical], &vec![step; seats]).is_empty();
        assert_eq!(
            is_offered,
            is_urgent || !step.is_free(),
            "a critical {kind:?} without a seat"
        );
    }
    use Action::{Baseline, Hunt, Judge, Land, Prove, Publish, Repair, Verify};
    assert!(taken(&[Baseline; 6]).has(Hunt));
    assert!(taken(&[Publish; 6]).has(Repair));
    assert!(taken(&[Judge; 8]).has(Judge));
    let judged = Waiting {
        step: Judge,
        ..waiting(1, Kind::Proof)
    };
    assert_eq!(ids(vec![judged], &[Repair; 4]), [1], "in a writer's seat");
    assert!(taken(&[Judge; 2]).has(Repair), "in a judge's seat");
    let urgent = Waiting {
        step: Verify,
        is_urgent: true,
        ..waiting(2, Kind::Fix)
    };
    let rows = vec![
        judged,
        urgent,
        waiting(3, Kind::Proof),
        waiting(4, Kind::Bug),
    ];
    let over = [Prove, Prove, Verify, Verify, Verify, Verify];
    assert_eq!(ids(rows, &over), [2, 3, 1]);
    let busy = taken(&[Judge, Judge, Repair, Repair, Repair, Repair]);
    assert!(busy.has(Prove) && busy.has(Verify));
    let mut checks = vec![Verify; CHECK_TURNS];
    let room = taken(&checks);
    assert!(room.has(Prove) && room.has(Verify));
    checks.push(Prove);
    let full = taken(&checks);
    assert!(!full.has(Prove) && !full.has(Verify));
    assert!(full.has(Judge) && full.has(Repair));
    assert!(taken(&[Hunt; 31]).has(Hunt));
    assert!(!taken(&[Land]).has(Land));
}

fn rests() {
    use Kind::{Approval, Behaviour, Bug, Files, Fix, Invariant, Project, Proof};
    for (kind, next, count) in [
        (Project, Behaviour, 50),
        (Behaviour, Invariant, 250),
        (Invariant, Files, 12),
        (Files, Bug, 12),
        (Bug, Proof, 12),
        (Proof, Fix, 12),
        (Fix, Approval, 12),
    ] {
        for (count, places) in [(count, 8), (4 * count, 32)] {
            for count in [count - 1, count, 2 * count] {
                let told = Waiting {
                    rank: Rank::Asked,
                    ..waiting(2, kind)
                };
                let rows = (3..).take(count).map(|id| waiting(id, next));
                let rows = rows.chain([waiting(1, kind), told]).collect();
                let rows = line_up(rows, &taken(&[]), Last::default());
                let is_open = rows.iter().any(|row| row.id == 1);
                assert!(is_open, "{kind:?} at {count} of {places}");
                let first = if kind >= Bug { 3 } else { 2 };
                assert_eq!(rows[0].id, first, "{kind:?} before {next:?}");
                let own = rows.iter().find(|row| row.kind == kind);
                assert_eq!(own.map(|row| row.id), Some(2));
            }
        }
    }
    let quiet = |kind, count| {
        let rows: Vec<_> = (1..).take(count).map(|id| waiting(id, kind)).collect();
        is_quiet(&rows)
    };
    assert!(quiet(Bug, 12), "waiting bugs hid idle work");
    assert!(quiet(Fix, 99) && !quiet(Files, 1) && !quiet(Project, 1));
}

struct Queue(Repo, u64);

impl Queue {
    fn new(root: &Path) -> Result<Self> {
        let repo = init(root, sample(Runtime::Bun))?;
        keep(&repo, &json!({"run":{"id":1}}))?;
        Ok(Self(repo, 1))
    }

    fn add(&self, count: usize, kind: Kind, body: &Value) -> Result<()> {
        let add = "WITH RECURSIVE place (nr) AS (
                SELECT 1 UNION ALL SELECT nr + 1 FROM place WHERE nr < ?3
            )
            INSERT INTO line (kind, words, body, same, added_by, run)
            SELECT ?1 ->> '$', 'x', ?2, ?2 || nr, 'x',
                iif(?1 IN ('\"fix\"', '\"approval\"'), 1, NULL) FROM place";
        let row = (json!(kind).to_string(), body.to_string(), count as u32);
        assert_eq!(self.0.write(add, row)?, count);
        Ok(())
    }

    fn first(&self) -> Result<Option<Waiting>> {
        Ok(self.0.offered(0)?.first().copied())
    }

    fn begin(&mut self, row: u64, step: Option<Action>) -> Result<u64> {
        self.1 += 1;
        keep(&self.0, &json!({"run":{"id":self.1,"row":row}}))?;
        let sql = "UPDATE line SET state = 'taken', run = ?1 WHERE id = ?2";
        assert_eq!(self.0.write(sql, (self.1, row))?, 1);
        if let Some(step) = step {
            let stage = json!({ "action": step }).to_string();
            let sql = "INSERT INTO stage (run, nr, record) VALUES (?1, 0, ?2)";
            self.0.write(sql, (self.1, stage))?;
        }
        Ok(self.1)
    }

    fn end(&self, run: u64) -> Result<()> {
        let sql = "UPDATE stage SET record = json_set(record, '$.duration_ms', 1) WHERE run = ?1";
        self.0.write(sql, [run])?;
        let sql = "UPDATE line SET state = 'done', outcome = 'landed' WHERE run = ?1";
        assert_eq!(self.0.write(sql, [run])?, 1);
        Ok(())
    }
}

fn tables() -> Result<usize> {
    Ok(symbiote_engine::places()?.div_ceil(8))
}

fn mixed() -> Result<()> {
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    let pace = Pace::acquire_in(&dir.path().join(".git/home"), None)?;
    let tables = tables()?;
    let mut sent = 0;
    for (kind, step, seats) in SEATS {
        let body = match kind {
            Kind::Project => json!({"path":"a.md"}),
            Kind::Bug => json!({"claim":{}}),
            Kind::Proof => json!({"step":{"repair":{}}}),
            Kind::Fix => json!({"step":{"review":{}}}),
            _ => json!({}),
        };
        let seats = match step {
            Action::Land => seats,
            Action::Prove => symbiote_engine::check_turns()? + 1,
            _ => seats * tables,
        };
        queue.add(seats + 1, kind, &body)?;
        let seats = seats + usize::from(!step.is_free());
        let mut runs = vec![];
        while let Some(first) = queue.first()? {
            assert_eq!((first.kind, first.step), (kind, step));
            let run = queue.begin(first.id, Some(first.step))?;
            let origin = symbiote_engine::Origin {
                project: queue.0.project(),
                run,
                attempt: 1,
                step: "any".into(),
            };
            sent += usize::from(pace.send("any", Some(&origin))?.is_ok());
            runs.push(run);
        }
        assert_eq!(runs.len(), seats, "another number of seats for {kind:?}");
        runs.into_iter().try_for_each(|run| queue.end(run))?;
        queue
            .0
            .write("UPDATE line SET state = 'done', outcome = 'landed'", [])?;
    }
    assert_eq!(sent, 8, "requests at once");
    Ok(())
}

fn piled_up() -> Result<()> {
    let dir = tempdir()?;
    let queue = Queue::new(dir.path())?;
    let full = 12 * tables()?;
    queue.add(1, Kind::Fix, &json!({}))?;
    queue.add(full, Kind::Approval, &json!({}))?;
    let is_offered = |kind| -> Result<bool> {
        let rows = queue.0.offered(0)?;
        Ok(rows.iter().any(|row| row.kind == kind))
    };
    assert!(is_offered(Kind::Approval)? && is_offered(Kind::Fix)?);
    let resting = "UPDATE line SET after_ms = 9 WHERE kind = 'approval'";
    assert_eq!(queue.0.write(resting, [])?, full);
    assert!(is_offered(Kind::Fix)?, "a resting approval holds up a fix");
    let merged = "UPDATE line SET body = json_set(body, '$.merged_nr', 1)
        WHERE id = (SELECT max(id) FROM line)";
    assert_eq!(queue.0.write(merged, [])?, 1);
    assert!(is_offered(Kind::Fix)?, "a merged fix holds up the others");
    Ok(())
}

fn held_up() -> Result<()> {
    let dir = tempdir()?;
    let queue = Queue::new(dir.path())?;
    let bug = |target| json!({"claim":{},"target":target});
    keep(
        &queue.0,
        &json!({"run":{"id":1,"target":"a.ts"},"changed":["a.ts", "b.ts"]}),
    )?;
    queue.add(1, Kind::Approval, &json!({}))?;
    queue.add(1, Kind::Files, &json!({}))?;
    let update = |file| json!({"claim":{},"update":{"manifest":file}});
    queue.add(12 * tables()? - 1, Kind::Bug, &bug("a.ts"))?;
    queue.add(9, Kind::Bug, &update("a.ts"))?;
    queue.add(10, Kind::Bug, &update("b.ts"))?;
    let offered = |kind| -> Result<usize> {
        let rows = queue.0.offered(0)?;
        Ok(rows.iter().filter(|row| row.kind == kind).count())
    };
    let free = 12 * tables()? - 1;
    assert_eq!(
        offered(Kind::Bug)?,
        free,
        "an update of a file someone holds"
    );
    assert_eq!(offered(Kind::Files)?, 1, "held finds stop the searches");
    let tip = queue
        .0
        .git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "merged"])?;
    let merged = "UPDATE line SET body = json_set(body, '$.merged_nr', 1,
        '$.phase', json_object('monitoring', ?1)) WHERE kind = 'approval'";
    assert_eq!(queue.0.write(merged, [&tip])?, 1);
    assert_eq!(offered(Kind::Bug)?, free, "released before checkout");
    queue.0.git(&["merge", "-q", "--ff-only", &tip])?;
    assert_eq!(offered(Kind::Bug)?, free + 19, "a visible fix holds a file");
    assert_eq!(offered(Kind::Files)?, 1, "a backlog hid a search");
    waiting_updates(&queue)
}

fn waiting_updates(queue: &Queue) -> Result<()> {
    let pair = "UPDATE line SET body = json_set(body, '$.update.lockfile', 'c.lock')
        WHERE body ->> '$.update.manifest' = 'a.ts'";
    assert_eq!(queue.0.write(pair, [])?, 9);
    for (id, path) in [(2, "a.ts"), (3, "c.lock"), (4, "other.ts")] {
        keep(&queue.0, &json!({"run":{"id":id,"target":path}}))?;
        queue.add(1, Kind::Proof, &json!({"step":{"repair":{}},"hunter":path}))?;
        let start = "UPDATE line SET run = ?1 WHERE kind = 'proof' AND run IS NULL";
        assert_eq!(queue.0.write(start, [id])?, 1);
    }
    let repairs = || -> Result<Vec<_>> {
        let rows = queue.0.offered(symbiote_engine::now_ms()?)?;
        Ok(rows
            .iter()
            .filter(|row| row.step == Action::Repair)
            .filter_map(|row| row.run)
            .collect())
    };
    assert_eq!(repairs()?, [4], "a repair took a file needed by an update");
    let updating = "UPDATE line SET body = json_set(body, '$.step.repair.update', json('{}'))
        WHERE run = 3 AND kind = 'proof'";
    assert_eq!(queue.0.write(updating, [])?, 1);
    assert_eq!(repairs()?, [3, 4], "a waiting update blocked a running one");
    let reset = "UPDATE line SET body = json_remove(body, '$.step.repair.update') WHERE run = 3";
    assert_eq!(queue.0.write(reset, [])?, 1);
    let draft = "INSERT INTO stage VALUES (2, 0, json_object('action','repair','duration_ms',1))";
    assert_eq!(queue.0.write(draft, [])?, 1);
    assert_eq!(
        repairs()?,
        [2, 4],
        "the update waited on a draft it blocked"
    );
    let later = "UPDATE line SET after_ms = ?1 WHERE body ->> '$.update' IS NOT NULL";
    assert_eq!(queue.0.write(later, [i64::MAX])?, 19);
    assert_eq!(repairs()?, [2, 3, 4], "a deferred update held the files");
    Ok(())
}

fn crowded() -> Result<()> {
    use Kind::{Behaviour, Bug, Files, Fix, Invariant, Project, Proof};
    const ROOM: usize = 3;
    let tables = tables()?;
    let dir = tempdir()?;
    let mut queue = Queue::new(dir.path())?;
    let begun = [
        (Bug, json!({"claim":{}})),
        (Proof, json!({"step":{"repair":{}}})),
        (Fix, json!({})),
    ];
    for (kind, body) in begun {
        queue.add(2, kind, &body)?;
    }
    queue.add(100, Project, &json!({"path":"a.md"}))?;
    queue.add(200, Invariant, &json!({}))?;
    queue.add(40 * tables, Files, &json!({}))?;
    let (mut busy, mut taken) = (VecDeque::new(), vec![]);
    loop {
        while busy.len() < ROOM
            && let Some(first) = queue.first()?
        {
            busy.push_back(queue.begin(first.id, Some(first.step))?);
            taken.push(first.kind);
        }
        let Some(run) = busy.pop_front() else {
            break;
        };
        queue.end(run)?;
        if taken.len() == 50 {
            queue.add(1, Behaviour, &json!({}))?;
            let told = "UPDATE line SET added_by = 'agent' WHERE id =
                (SELECT max(id) FROM line WHERE kind = 'invariant')";
            assert_eq!(queue.0.write(told, [])?, 1);
        }
    }
    let count = |kinds: &[Kind], kind| kinds.iter().filter(|other| **other == kind).count();
    assert_eq!(taken[..6], [Fix, Fix, Proof, Proof, Bug, Bug]);
    assert_eq!(taken[50..52], [Invariant, Behaviour], "a new kind waits");
    let early = &taken[6..50];
    for kind in [Project, Files, Invariant] {
        assert!(count(early, kind) > 0, "{kind:?} never got a turn");
    }
    assert!(count(early, Files) >= count(early, Project));
    assert_eq!(count(&taken, Files), 40 * tables);
    assert_eq!(count(&taken, Invariant), 200);
    Ok(())
}

fn rested() {
    let due = [0, 1, 2, 3, 4, u32::MAX].map(|tries| due_again(tries, 5));
    let [first, second] = [2_005, 4_005].map(Some);
    assert_eq!(due, [first, first, second, None, None, None]);
}

fn draft(parent: Option<u64>, words: &str, body: Body) -> Draft {
    assert_ne!(parent, Some(0));
    Draft {
        parent,
        words: words.into(),
        body,
        added_by: SYMBIOTE.into(),
        run: None,
    }
}

fn document(part: u32) -> Draft {
    let document = Document {
        path: "README.md".into(),
        oid: "a".repeat(40),
        part,
        action: None,
        seen: None,
    };
    draft(None, "README.md, as it stands", Body::Project(document))
}

fn behaviour(parent: Option<u64>, words: &str) -> Draft {
    let promise = Body::promise("README.md".into(), PROMISE.into());
    draft(parent, words, promise)
}

fn bug(words: &str) -> Draft {
    draft(None, words, Body::Bug(Bug::default()))
}

fn grown(repo: &Repo) -> Result<u64> {
    let first = repo.add_row(&document(0))?;
    assert_eq!(
        repo.add_row(&document(0))?,
        first,
        "one version is two rows"
    );
    assert_ne!(repo.add_row(&document(1))?, first, "two parts are one row");
    let promise = Draft {
        added_by: AGENT.into(),
        ..behaviour(Some(first), PROMISE)
    };
    let promise = repo.add_row(&promise)?;
    let again = behaviour(None, &format!(" {}\n", PROMISE.to_uppercase()));
    assert_eq!(repo.add_row(&again)?, promise, "one promise is two rows");
    let invariant = |name: Option<&str>| {
        let formula = name.map(|name| Formula {
            file: "total.tla".into(),
            name: name.into(),
            definition: String::new(),
        });
        let invariant = Body::rule(formula, High, vec![]);
        repo.add_row(&draft(Some(promise), PROMISE, invariant))
    };
    let (named, invariant) = (invariant(Some("Total"))?, invariant(None)?);
    assert_ne!(named, invariant, "a formula was lost");
    let places = |files: &[(&str, &str)]| {
        let place = |(path, oid): &(&str, &str)| Place {
            path: (*path).into(),
            oid: (*oid).into(),
            why: "it adds them up".into(),
        };
        let files = Files {
            how: "it adds the parts up".into(),
            files: files.iter().map(place).collect(),
            read: None,
        };
        Draft {
            added_by: "finder".into(),
            ..draft(Some(invariant), PROMISE, Body::Files(files))
        }
    };
    let (one, two) = (("one.ts", "a"), ("two.ts", "a"));
    let files = repo.add_row(&places(&[one, two]))?;
    assert_eq!(repo.add_row(&places(&[two, one]))?, files);
    for other in [places(&[one]), places(&[one, ("two.ts", "b")])] {
        assert_ne!(repo.add_row(&other)?, files, "{other:?}");
    }
    for count in [0, 13] {
        assert!(repo.add_row(&places(&vec![one; count])).is_err());
    }
    let above = repo.above(files)?;
    let above: Vec<_> = above.iter().map(|row| row.id).collect();
    assert_eq!(above, [files, invariant, promise, first]);
    let offered = repo.offered(0)?;
    let row = offered.iter().find(|row| row.id == files);
    let row = row.context("the files are not offered")?;
    assert_eq!((row.rank, row.harm), (Rank::Asked, Some(High)));
    let row = offered.iter().find(|row| row.id == first);
    assert_eq!(row.context("the document is not offered")?.rank, Rank::Own);
    assert_eq!(repo.rows(Some(Kind::Files), None)?.len(), 3);
    let older = repo.rows(None, Some(named))?;
    assert_eq!(older[0].id, promise);
    Ok(files)
}

fn row(repo: &Repo, id: u64) -> Result<Row> {
    let row = repo.above(id)?.swap_remove(0);
    assert_eq!(row.id, id);
    Ok(row)
}

fn worked(repo: &Repo, id: u64) -> Result<()> {
    let line = repo.store();
    for run in 1..=4 {
        keep(repo, &json!({"run":{"id":run}}))?;
        let now = 1000 * run;
        let is_offered =
            |now| -> Result<bool> { Ok(repo.offered(now)?.iter().any(|row| row.id == id)) };
        if run > 1 {
            assert!(!is_offered(now - 1)?, "offered too early");
            let early = line.change(|db| take(db, id, run, now - 1));
            assert!(early.is_err(), "taken too early");
        }
        assert!(is_offered(now)?);
        let taken = line.change(|db| take(db, id, run, now))?;
        assert_eq!(
            (taken.state, u64::from(taken.tries)),
            (Progress::Taken, run)
        );
        assert!(!is_offered(u64::MAX >> 1)?, "offered while taken");
        assert!(line.change(|db| take(db, id, run, now)).is_err());
        line.change(|db| put_back(db, &taken, now + 1000))?;
        assert_eq!(
            (row(repo, id)?.state, row(repo, id)?.run),
            (Progress::Waiting, Some(run))
        );
    }
    let resting = row(repo, id)?;
    assert_eq!(repo.add_row(&again(&resting, "a model"))?, id);
    assert_eq!(row(repo, id)?, resting, "a model woke a resting row");
    assert_eq!(repo.add_row(&again(&resting, AGENT))?, id);
    assert_eq!(row(repo, id)?.after_ms, 0, "asked for in vain");
    Ok(())
}

fn again(row: &Row, added_by: &str) -> Draft {
    assert!(!added_by.is_empty());
    Draft {
        parent: row.parent,
        words: row.words.clone(),
        body: row.body.clone(),
        added_by: added_by.into(),
        run: row.run,
    }
}

fn replaced(repo: &Repo, id: u64) -> Result<()> {
    let line = repo.store();
    let late = line.change(|db| take(db, id, 1, 0))?;
    line.change(|db| put_back(db, &late, 0))?;
    for run in [2, 1] {
        let next = line.change(|db| take(db, id, run, 0))?;
        let refused = [
            line.change(|db| done(db, &late, Outcome::Refuted)),
            line.change(|db| put_back(db, &late, 9)),
            line.change(|db| withdraw(db, id, Outcome::Stale)),
        ];
        assert!(
            refused.iter().all(Result::is_err),
            "a late worker was heard"
        );
        assert_eq!(row(repo, id)?, next, "a late worker changed the row");
        line.change(|db| put_back(db, &next, 0))?;
    }
    let last = line.change(|db| take(db, id, 2, 0))?;
    line.change(|db| done(db, &last, Outcome::Refuted))?;
    assert_eq!(row(repo, id)?.outcome, Some(Outcome::Refuted));
    assert!(line.change(|db| withdraw(db, id, Outcome::Stale)).is_err());
    Ok(())
}

fn approval(phase: &Value) -> Result<Body> {
    assert!(phase.is_string() || phase.is_object());
    let oid = "a".repeat(40);
    let body = json!({
        "policy": null, "base": oid, "branch": "symbiote/3-a", "commit": oid, "tree": oid,
        "proven_on": null, "rechecked_after": 0, "verified_tree": null, "refused": null,
        "tries": 0, "failed": [], "phase": phase,
    });
    let body = json!({"kind": "approval", "body": body});
    Ok(serde_json::from_value(body)?)
}

fn carried(repo: &Repo) -> Result<()> {
    let line = repo.store();
    let born = draft(None, "it keeps the limit", approval(&json!("preparing"))?);
    assert!(repo.add_row(&born).is_err(), "approved without a run");
    let born = Draft {
        run: Some(3),
        ..born
    };
    let id = repo.add_row(&born)?;
    assert_eq!(row(repo, id)?.run, Some(3), "born without its run");
    assert_eq!(repo.add_row(&born)?, id, "one run is approved twice");
    line.change(|db| put_back(db, &take(db, id, 3, 9)?, 0))?;
    let first = line.change(|db| take(db, id, 3, 9))?;
    let mut held = first.clone();
    held.body = approval(&json!({"checking": "b".repeat(40)}))?;
    line.change(|db| write(db, &held, None))?;
    assert_eq!(row(repo, id)?, held, "a write under a claim lost the row");
    line.change(|db| write(db, &held, Some(5)))?;
    let given = row(repo, id)?;
    assert_eq!((given.state, given.tries), (Progress::Waiting, 0));
    assert_eq!((given.after_ms, &given.body), (5, &held.body));
    for nr in [1, 2] {
        assert_eq!(repo.add_row(&again(&given, AGENT))?, id);
        let next = line.change(|db| take(db, id, 3, 0))?;
        assert_eq!((next.tries, &next.body), (nr, &held.body));
        assert_eq!(next.takes, first.takes + nr, "a claim came twice");
        let late = [
            line.change(|db| write(db, &first, None)),
            line.change(|db| write(db, &first, Some(9))),
            line.change(|db| put_back(db, &first, 9)),
            line.change(|db| done(db, &first, Outcome::Landed)),
        ];
        assert!(late.iter().all(Result::is_err), "a late worker was heard");
        assert_eq!(row(repo, id)?, next, "a late worker changed the row");
        line.change(|db| put_back(db, &next, 0))?;
    }
    let mut last = line.change(|db| take(db, id, 3, 9))?;
    last.body = Body::Bug(Bug::default());
    let refused = line.change(|db| write(db, &last, None));
    assert!(refused.is_err(), "an approval became a bug");
    line.change(|db| done(db, &last, Outcome::Landed))
}

fn returned(repo: &Repo) -> Result<()> {
    let line = repo.store();
    for (added, outcome, is_back) in [
        (bug("the total is wrong"), Outcome::Landed, true),
        (behaviour(None, "it keeps order"), Outcome::Stale, true),
        (behaviour(None, "it stops"), Outcome::NoFinding, false),
    ] {
        let first = repo.add_row(&added)?;
        let taken = line.change(|db| take(db, first, 4, 0))?;
        assert_eq!(repo.add_row(&added)?, first, "two rows at once");
        line.change(|db| done(db, &taken, outcome))?;
        assert!(line.change(|db| done(db, &taken, outcome)).is_err());
        assert_eq!(repo.add_row(&added)? != first, is_back, "{outcome:?}");
    }
    let dropped = repo.add_row(&bug("nobody works on it"))?;
    line.change(|db| withdraw(db, dropped, Outcome::Declined))?;
    assert_eq!(row(repo, dropped)?.outcome, Some(Outcome::Declined));
    Ok(())
}

fn refused(repo: &Repo) -> Result<()> {
    let count = repo.rows(None, None)?.len();
    for words in ["", " \n\t", &"é".repeat(2001)] {
        assert!(repo.add_row(&bug(words)).is_err(), "took {words:?}");
    }
    let long = "é".repeat(2000);
    let long = repo.add_row(&bug(&long))?;
    let echo = draft(Some(long), &"é".repeat(2000), Body::Bug(Bug::default()));
    assert_eq!(repo.add_row(&echo)?, long, "a bug below itself");
    let orphan = behaviour(Some(1 << 40), "it has no parent");
    assert!(repo.add_row(&orphan).is_err());
    assert!(repo.above(1 << 40).is_err());
    let odd = "INSERT INTO line (kind, words, body, same, added_by, state)
        VALUES ('bug', 'x', '{}', 'x', 'agent', ?1)";
    for state in ["taken", "done", "lost"] {
        assert!(repo.write(odd, [state]).is_err(), "took a row {state}");
    }
    assert_eq!(repo.rows(None, None)?.len(), count + 1);
    Ok(())
}

fn oldest() {
    for kind in [Kind::Bug, Kind::Proof, Kind::Fix, Kind::Approval] {
        let fresh = Waiting {
            harm: Some(Critical),
            added_ms: HOUR_MS,
            ..waiting(2, kind)
        };
        let mut small = Waiting {
            harm: Some(Low),
            added_ms: HOUR_MS - 1,
            ..waiting(1, kind)
        };
        assert_eq!(ids(vec![small, fresh], &[]), [2, 1], "{kind:?}");
        small.added_ms = 0;
        let high = Waiting {
            harm: Some(High),
            ..fresh
        };
        assert_eq!(ids(vec![high, small], &[]), [2, 1], "{kind:?}");
        let next = |row| {
            let last = Last {
                ordinary_ms: Some(HOUR_MS),
                ..Last::default()
            };
            line_up(vec![row, small], &taken(&[]), last)[0].id
        };
        assert_eq!(next(high), small.id, "{kind:?}");
        assert_eq!(next(fresh), fresh.id, "{kind:?}");
        let back = Waiting {
            id: 3,
            rest_until_ms: Some(1),
            ..fresh
        };
        let high = Waiting { id: 1, ..high };
        let later = Waiting {
            id: 4,
            harm: Some(High),
            ..back
        };
        assert_eq!(ids(vec![later, back, high, fresh], &[]), [2, 3, 1, 4]);
    }
}

pub(super) fn severity() -> Result<()> {
    oldest();
    for (original, harm, drafts) in [
        (Critical, Low, 2),
        (Low, Low, 2),
        (Low, Severity::Medium, 3),
        (Low, High, 4),
        (Low, Critical, 5),
    ] {
        let row = Waiting {
            harm: Some(harm),
            ..waiting(1, Kind::Bug)
        };
        let rests = (0..5).filter(|&misses| Waiting { misses, ..row }.retry_at(1).is_some());
        assert_eq!(rests.count(), drafts - 1);
        let case = sample(Runtime::Bun);
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let mut bug = resume::found(case, None)?;
        bug.claim.as_mut().context("missing claim")?.severity = Some(original);
        let id = repo.add_row(&bug.draft())?;
        let offered = || repo.offered(symbiote_engine::now_ms()? + HOUR_MS);
        let old = repo.above(id)?;
        assert_eq!(old[0].bug()?.harm, None);
        assert_eq!(offered()?[0].harm, Some(original));
        let mut crew = hunt::Crew::new(&[], "no edit");
        crew.severity = Some(harm);
        let (end, _) = hunt::work_as(&repo, crew)?;
        assert_eq!(end, Outcome::NoRepair);
        let run = repo.inspect(1, false)?;
        let stages = run["stages"].as_array().context("missing stages")?;
        assert_eq!(stages[0]["action"], "prove");
        assert_eq!(stages[1]["action"], "judge");
        assert_eq!(
            stages.iter().filter(|s| s["action"] == "repair").count(),
            drafts
        );
        let judge = &stages[1]["meter"];
        assert_eq!(judge["severity"], json!(harm));
        assert_eq!(judge["calls"][0]["severity"], json!(harm));
        assert_eq!(judge["calls"][0]["model"], judge["model"]);
        if harm >= High {
            resume::charge_run(&repo, 1, harm.limit_nano_usd())?;
        }
        let saved = repo.above(id)?;
        assert_eq!(saved[0].bug()?.harm, Some(harm));
        assert_eq!(saved[0].bug()?.claim, old[0].bug()?.claim);
        let rest = saved[0].bug()?.rest_until_ms;
        assert_eq!(rest.is_some(), harm >= High);
        assert_eq!(saved[0].outcome, None);
        saved_severity(&repo, id, harm, drafts)?;
        if let Some(until) = rest {
            assert!(until > symbiote_engine::now_ms()? + HOUR_MS);
            assert!(offered()?.iter().all(|row| row.id != id));
        } else {
            assert_eq!(offered()?[0].harm, Some(harm));
        }
        if harm == Low {
            reused(&repo, id)?;
        }
    }
    standings::severity();
    Ok(())
}

fn saved_severity(repo: &Repo, id: u64, harm: Severity, drafts: usize) -> Result<()> {
    let proofs = repo.rows(Some(Kind::Proof), None)?;
    let proof = proofs.iter().find(|row| row.parent == Some(id));
    let proof = json!(proof.context("missing lead proof")?);
    let approved = &proof["body"]["attempts"]["approved_proof"];
    assert_eq!(approved["claim"]["severity"], json!(harm));
    let retries = &proof["body"]["attempts"]["retries"];
    let saved: symbiote_core::Retries = serde_json::from_value(retries.clone())?;
    assert_eq!(usize::from(saved.repairs), drafts);
    Ok(())
}

fn reused(repo: &Repo, id: u64) -> Result<()> {
    repo.store()
        .change(|db| withdraw(db, id, Outcome::NoRepair))?;
    let mut again = resume::found(sample(Runtime::Bun), None)?;
    again.claim.as_mut().context("missing claim")?.severity = Some(Critical);
    let next = repo.add_row(&again.draft())?;
    assert_ne!(id, next);
    let (end, crew) = hunt::work(repo, &[], "no edit")?;
    assert_eq!(end, Outcome::NoRepair);
    assert!(!crew.steps().contains(&"judge"));
    let run = repo.inspect(repo.last_run()?, false)?;
    let stages = run["stages"].as_array().context("missing stages")?;
    assert_eq!(stages[1]["result"], "approved");
    assert!(stages[1]["meter"].get("severity").is_none());
    assert_eq!(stages.iter().filter(|s| s["action"] == "repair").count(), 5);
    assert_eq!(repo.above(next)?[0].bug()?.harm, None);
    Ok(())
}

fn after_the_limit(mut spent: symbiote_core::bug::Tried, harm: Severity) {
    use symbiote_core::bug::{Tried, closes, is_refused_out};
    assert_eq!(spent.refusals, harm.refusals());
    assert!(!is_refused_out(&[], harm));
    spent.outcome = Some(Outcome::Rejected);
    let next = |outcome, is_sent_back| Tried {
        outcome: Some(outcome),
        refusals: 0,
        is_sent_back,
        is_approved: false,
        ..spent
    };
    let conflicts = [next(Outcome::Stale, true); symbiote_core::REPAIRS_MAX as usize];
    assert!(!symbiote_core::bug::exhausted(&conflicts[1..], harm));
    assert!(symbiote_core::bug::exhausted(&conflicts, harm));
    let back = next(Outcome::Rejected, true);
    assert_eq!(closes(false, &[spent, back], harm), None, "no extra round");
    let refused = next(Outcome::Rejected, false);
    let end = closes(false, &[spent, back, refused], harm);
    assert_eq!(end, refused.outcome, "more than one extra round");
    for outcome in [Outcome::Stale, Outcome::Interrupted] {
        let runs = [spent, next(outcome, false)];
        let end = closes(false, &runs[..], harm);
        assert_eq!(end.is_none(), harm > Severity::Low, "{harm:?} {outcome:?}");
    }
    let prior = Tried {
        outcome: Some(Outcome::Interrupted),
        refusals: harm.refusals() - 1,
        ..next(Outcome::Interrupted, false)
    };
    let approved = Tried {
        is_approved: true,
        ..next(Outcome::Stale, false)
    };
    let one = Tried {
        refusals: 1,
        ..next(Outcome::Rejected, false)
    };
    assert!(is_refused_out(&[prior, one], harm));
    assert!(!is_refused_out(&[prior, approved, one], harm));
    let late = Tried {
        refusals: harm.refusals(),
        is_approved: true,
        ..next(Outcome::Rejected, false)
    };
    assert!(is_refused_out(&[late], harm));
    let mut in_flight = one;
    in_flight.outcome = None;
    assert!(is_refused_out(&[prior, in_flight], harm));
    assert!(!is_refused_out(&[prior, approved, in_flight], harm));
}

pub(super) fn judged() -> Result<()> {
    use symbiote_core::bug::{Tried, closes};
    let grades = [
        (Low, 0.25, 750_000_000, 2),
        (Severity::Medium, 0.5, 1_500_000_000, 2),
        (High, 2.0, 6_000_000_000, 4),
        (Critical, 4.0, 12_000_000_000, 4),
    ];
    for (harm, worth, limit, reviews) in grades {
        assert_eq!(harm.worth(), worth);
        let mut attempt = Tried {
            outcome: Some(Outcome::NoRepair),
            nano_usd: limit - 1,
            refusals: 0,
            is_refused: false,
            is_sent_back: false,
            is_approved: false,
        };
        assert_eq!(closes(false, &[attempt], harm), None);
        attempt.nano_usd += 1;
        assert_eq!(closes(false, &[attempt], harm), attempt.outcome);
        attempt.nano_usd = 0;
        let tries = vec![attempt; usize::from(harm.rounds())];
        assert_eq!(closes(false, &tries[1..], harm), None);
        assert_eq!(closes(false, &tries, harm), attempt.outcome);
        attempt.outcome = Some(Outcome::Rejected);
        attempt.refusals = harm.refusals() - 1;
        assert_eq!(closes(false, &[attempt], harm), None);
        attempt.refusals += 1;
        assert_eq!(closes(true, &[attempt], harm), attempt.outcome);
        attempt.outcome = Some(Outcome::Refuted);
        assert_eq!(
            closes(true, &[attempt], harm),
            None,
            "a report without rest"
        );
        after_the_limit(attempt, harm);

        let case = sample(Runtime::Bun);
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let mut bug = resume::found(case, None)?;
        let original = if harm >= High { Low } else { High };
        bug.claim.as_mut().context("missing claim")?.severity = Some(original);
        let id = repo.add_row(&bug.draft())?;
        assert_eq!(id % 2, 1);
        let mut crew = hunt::Crew::new(&[], "supported");
        crew.severity = Some(harm);
        let (end, crew) = hunt::work_as(&repo, crew)?;
        assert_eq!(end, Outcome::Ready);
        let asked = crew.steps().into_iter().filter(|step| *step == "review");
        assert_eq!(asked.count(), reviews, "{harm:?}");
    }
    Ok(())
}
