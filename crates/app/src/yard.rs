use crate::Budget;
use crate::code::{self, Code};
use crate::ends::DISPUTED;
use crate::http::INVARIANTS_MAX;
use crate::map::{self, Map};
use crate::moves::Trails;
use crate::pack::Pack;
use crate::rows::{Fresh, Rows};
use crate::runs::{Run, Runs};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use symbiote_core::pace::DAY_MS;
use symbiote_core::pile::{Pile, Why};
use symbiote_engine::{Repo, bounded, now_ms};

const BEAT: Duration = Duration::from_millis(700);
const HEAD_BEAT: Duration = Duration::from_secs(20);
const BUDGET_BEAT: Duration = Duration::from_secs(45);
const FOLLOWERS_MAX: usize = 48;
const STATUS_BYTES_MAX: usize = 128 * 1024;
const ROWS_MS: u64 = 8 * DAY_MS;
const LEAN_MS: u64 = DAY_MS + 2 * 60 * 60 * 1000;
const NAME_CHARS_MAX: usize = 240;
const ROWS: &str = "WITH part AS MATERIALIZED (
        SELECT id, parent, run, CASE kind WHEN 'files' THEN 'hunt'
            WHEN 'approval' THEN 'publish'
            ELSE (SELECT coalesce(key, atom) FROM json_each(body -> '$.step')) END AS step,
            iif(state = 'waiting', after_ms, 0) AS after_ms
        FROM line WHERE kind IN ('files', 'proof', 'fix', 'approval') AND state <> 'done'
    )
    SELECT json_patch('{}', json_object('id', bug.id,
        'after', iif(up.kind = 'fix', up.run, NULL), 'of', above.id, 'outcome', bug.outcome,
        'is_over', json(iif(bug.state = 'done', 'true', 'false')), 'found_ms', bug.added_ms,
        'settled_ms', iif(bug.state = 'done',
            (SELECT record ->> '$.finished_ms' FROM run WHERE id = bug.run), NULL),
        'rests_until_ms', iif(bug.state <> 'done', nullif(max(
                iif(bug.state = 'waiting', bug.after_ms, 0), coalesce(part.after_ms, 0),
                coalesce((SELECT after_ms FROM unfinished WHERE id = bug.run), 0)), 0),
            iif(bug.outcome IN ('no_repair', 'regression', 'rejected')
            AND bug.body ->> '$.claim' IS NOT NULL AND bug.body ->> '$.update' IS NULL
            AND bug.id IN (SELECT max(id) FROM line WHERE kind = 'bug' GROUP BY same),
            (SELECT record ->> '$.finished_ms' + (?3 << min(max(bug.takes, 3), 16) - 1) FROM run
                WHERE id = bug.run AND record ->> '$.feedback' IS NOT 'false-positive'), NULL)),
        'rule', iif(bug.state = 'done', NULL, (SELECT rule.id FROM line AS rule
            WHERE rule.id = up.parent AND up.kind = 'files' AND rule.kind = 'invariant'
                AND rule.added_by <> 'symbiote')),
        'harm', bug.harm, 'file', iif(bug.state = 'done', NULL, bug.body ->> '$.target'),
        'title', iif(bug.state = 'done', NULL, substr(bug.words, 1, 240)),
        'run', iif(bug.state = 'done', NULL, coalesce(part.run, bug.run)),
        'step', iif(bug.state = 'done', NULL, coalesce(part.step,
            (SELECT iif(coalesce(key, atom) IN ('find', 'baseline'), 'hunt', coalesce(key, atom))
                FROM unfinished, json_each(unfinished.record -> '$.step')
                WHERE unfinished.id = bug.run),
            iif(bug.body ->> '$.claim' IS NULL, 'hunt', 'prove')))))
    FROM line AS bug LEFT JOIN line AS up ON up.id = bug.parent
    LEFT JOIN line AS above
        ON above.id = iif(up.kind = 'files', up.parent, up.id) AND above.kind = 'bug'
    LEFT JOIN part ON part.id = (SELECT max(id) FROM part AS near
        WHERE bug.state <> 'done' AND (near.parent = bug.id OR near.run = bug.run))
    WHERE bug.kind = 'bug' AND (bug.state <> 'done'
        OR bug.outcome IN ('disputed', 'no_repair', 'regression', 'rejected')
        OR up.kind = 'fix' OR above.id IS NOT NULL OR bug.added_ms > ?2
        OR bug.id IN (SELECT value FROM json_each(?1)))
    ORDER BY bug.id";
const _: () = {
    assert!(LEAN_MS < ROWS_MS);
    assert!(BEAT.as_millis() < HEAD_BEAT.as_millis());
    assert!(HEAD_BEAT.as_secs() < BUDGET_BEAT.as_secs());
};

pub enum Ask {
    Yard {
        boot: u64,
        since: u64,
        is_lean: bool,
        reply: mpsc::SyncSender<Arc<Pack>>,
    },
    Moves(mpsc::SyncSender<Vec<u8>>),
    Follow(mpsc::SyncSender<News>),
    Code(Option<Box<Code>>),
    Budget(Option<Value>),
}

#[derive(Clone)]
pub struct News {
    pub project: String,
    pub version: u64,
    pub boot: u64,
}

type Lists = (Vec<Value>, Vec<Value>, Value);

const CHECK: &str = "SELECT json_object('head', substr(key, 1, instr(key, ':') - 1),
        'failing', json_array_length(failures))
    FROM baseline WHERE instr(key, ' ') = 0 ORDER BY rowid DESC LIMIT 1";

#[derive(Default, PartialEq, Serialize)]
struct Service {
    running: bool,
    paused: bool,
    hunts: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usd_per_day: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    places: Option<u64>,
    automatic: bool,
    check: Option<Value>,
}

#[derive(Serialize)]
struct Sheet<'a> {
    boot: u64,
    version: u64,
    since: u64,
    lean: bool,
    project: &'a str,
    branch: &'a str,
    reading: bool,
    unread: &'a BTreeSet<&'static str>,
    #[serde(flatten)]
    service: &'a Service,
    active: &'a [u64],
    budget: &'a Value,
    runs: Vec<Cow<'a, Run>>,
    code: Option<&'a Code>,
    map: Option<&'a Map>,
    invariants: u64,
    disputes: Option<&'a [Value]>,
    #[serde(flatten)]
    rows: Fresh<'a>,
    piles: Option<&'a Value>,
}

pub struct Yard {
    repo: Arc<Repo>,
    asks: mpsc::SyncSender<Ask>,
    budget_of: Budget,
    boot: u64,
    version: u64,
    project: String,
    branch: String,
    runs: Runs,
    trails: Trails,
    code: Code,
    code_version: u64,
    map: Map,
    map_version: u64,
    map_of: Option<(String, usize)>,
    line: Option<Vec<Value>>,
    line_version: u64,
    disputes: Vec<Value>,
    rows: Rows,
    piles: Value,
    budget: Value,
    followers: Vec<mpsc::SyncSender<News>>,
    packs: [Option<(u64, Arc<Pack>)>; 2],
    reading: bool,
    unread: BTreeSet<&'static str>,
    service: Service,
    asking: bool,
    head_at: Option<Instant>,
    budget_at: Option<Instant>,
}

fn due(at: Option<Instant>, beat: Duration) -> bool {
    assert!(!beat.is_zero());
    assert!(beat < Duration::from_secs(3600));
    at.is_none_or(|at| at.elapsed() >= beat)
}

impl Yard {
    pub fn new(
        repo: Arc<Repo>,
        key: &str,
        asks: mpsc::SyncSender<Ask>,
        budget_of: Budget,
    ) -> Result<Self> {
        let base = repo.base()?;
        assert!(!base.branch.is_empty());
        assert!(repo.state_dir.is_absolute());
        assert!(!key.is_empty());
        Ok(Self {
            repo,
            asks,
            budget_of,
            boot: now_ms()?,
            version: 1,
            project: key.to_owned(),
            branch: base.branch,
            runs: Runs::default(),
            trails: Trails::default(),
            code: Code::default(),
            code_version: 0,
            map: Map::default(),
            map_version: 0,
            map_of: None,
            line: None,
            line_version: 0,
            disputes: vec![],
            rows: Rows::default(),
            piles: Value::Null,
            budget: Value::Null,
            followers: vec![],
            packs: [None, None],
            reading: false,
            unread: BTreeSet::new(),
            service: Service::default(),
            asking: false,
            head_at: None,
            budget_at: None,
        })
    }

    pub fn serve(mut self, inbox: &mpsc::Receiver<Ask>, stop: &AtomicBool) {
        let mut beat = Instant::now();
        self.poll();
        while !stop.load(Ordering::Acquire) {
            match inbox.recv_timeout(BEAT.saturating_sub(beat.elapsed())) {
                Ok(ask) => self.hear(ask),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if beat.elapsed() >= BEAT {
                beat = Instant::now();
                self.poll();
            }
            assert!(self.version > 0);
            assert!(self.followers.len() <= FOLLOWERS_MAX);
        }
    }

    fn step(&mut self) {
        let before = self.version;
        self.version = self.version.saturating_add(1);
        assert!(self.version > before);
        let word = self.news();
        self.followers.retain(|news| {
            !matches!(
                news.try_send(word.clone()),
                Err(mpsc::TrySendError::Disconnected(_))
            )
        });
        assert!(self.followers.len() <= FOLLOWERS_MAX);
    }

    fn heard<T>(&mut self, what: &'static str, found: Result<T>) -> Option<T> {
        assert!(!what.is_empty());
        let is_new = match &found {
            Ok(_) => self.unread.remove(what),
            Err(_) => self.unread.insert(what),
        };
        if is_new {
            let error = found.as_ref().err();
            error.inspect(|error| eprintln!("the {what} can't be read: {error:#}"));
            self.step();
        }
        assert_eq!(found.is_err(), self.unread.contains(what));
        found.ok()
    }

    fn news(&self) -> News {
        assert!(self.version > 0);
        assert!(!self.project.is_empty());
        News {
            project: self.project.clone(),
            version: self.version,
            boot: self.boot,
        }
    }

    fn hear(&mut self, ask: Ask) {
        assert!(self.code_version <= self.version);
        match ask {
            Ask::Yard {
                boot,
                since,
                is_lean,
                reply,
            } => {
                let since = if boot == self.boot { since } else { 0 };
                let _ = reply.try_send(self.packed(since, is_lean));
            }
            Ask::Moves(reply) => {
                if let Ok(found) = self.trails.poll(&self.repo, &self.runs.active) {
                    let _ = reply.try_send(serde_json::to_vec(&found).unwrap_or_default());
                }
            }
            Ask::Follow(news) => {
                if self.followers.len() == FOLLOWERS_MAX {
                    self.followers.remove(0);
                }
                let _ = news.try_send(self.news());
                self.followers.push(news);
            }
            Ask::Code(found) => {
                self.reading = false;
                let found = found.context("git gave no answer");
                if let Some(code) = self.heard("code", found) {
                    self.code = *code;
                    self.code_version = self.version + 1;
                    self.redraw();
                }
                self.step();
            }
            Ask::Budget(found) => {
                self.asking = false;
                if let Some(budget) = found.filter(|new| *new != self.budget) {
                    self.budget = budget;
                    self.step();
                }
            }
        }
        assert!(self.followers.len() <= FOLLOWERS_MAX);
    }

    fn redraw(&mut self) {
        assert!(self.map_version <= self.version + 1);
        let runs = || self.runs.kept.values().map(|(_, run)| run);
        let ended = runs().filter(|run| run.finished_ms.is_some()).count();
        let key = Some((self.code.head.clone(), ended));
        if self.code.head.is_empty() || key == self.map_of {
            return;
        }
        let map = map::draw(&self.code, runs().filter(|run| run.finished_ms.is_some()));
        if map != self.map {
            self.map = map;
            self.map_version = self.version + 1;
        }
        self.map_of = key;
        assert_eq!(self.map.of.len(), self.code.files.len());
    }

    fn linked(&self, from_ms: u64) -> BTreeMap<u64, u64> {
        let runs = &self.runs.kept;
        let near = runs.values().filter(|(_, run)| run.is_near(from_ms));
        let near = near.filter_map(|(at, run)| Some((run.row?, *at)));
        let mut next: Vec<(u64, u64)> = near.chain(self.rows.live()).collect();
        let mut linked = BTreeMap::new();
        while let Some((row, at)) = next.pop() {
            assert!(row > 0);
            assert!(at <= self.version);
            if linked.get(&row) >= Some(&at) {
                continue;
            }
            linked.insert(row, at);
            let (of, fix) = self.rows.above(row);
            let fixed = fix.and_then(|run| runs.get(&run)?.1.row);
            next.extend(of.into_iter().chain(fixed).map(|row| (row, at)));
        }
        linked
    }

    fn lean(&self, since: u64, from_ms: u64, linked: &BTreeMap<u64, u64>) -> Vec<Cow<'_, Run>> {
        assert!(from_ms > 0);
        assert!(since <= self.version);
        let runs = self.runs.kept.values().filter(|(at, run)| {
            let row = run.row.and_then(|row| linked.get(&row).copied());
            let live = row.max(self.rows.behind(run.id));
            let is_shown = live.is_some() || run.is_near(from_ms);
            is_shown && live.max(Some(*at)) > Some(since)
        });
        runs.map(|(_, run)| Cow::Owned(run.lean())).collect()
    }

    fn packed(&mut self, since: u64, is_lean: bool) -> Arc<Pack> {
        assert!(self.version > 0);
        let is_part = since > 0 && since <= self.version && self.rows.reaches(since);
        if is_part {
            return Arc::new(Pack::new(self.sheet(since, is_lean)));
        }
        let kept = &self.packs[usize::from(is_lean)];
        if let Some((_, pack)) = kept.as_ref().filter(|(at, _)| *at == self.version) {
            return Arc::clone(pack);
        }
        let pack = Arc::new(Pack::new(self.sheet(0, is_lean)));
        self.packs[usize::from(is_lean)] = Some((self.version, Arc::clone(&pack)));
        assert!(
            self.packs
                .iter()
                .flatten()
                .all(|(at, _)| *at <= self.version)
        );
        pack
    }

    fn sheet(&self, since: u64, is_lean: bool) -> Vec<u8> {
        assert!(since <= self.version);
        let from_ms = now_ms().unwrap_or(self.boot).saturating_sub(LEAN_MS).max(1);
        let linked = is_lean.then(|| self.linked(from_ms));
        let runs = || self.runs.kept.values().filter(|(at, _)| *at > since);
        let has_line = self.line_version > since;
        let sheet = Sheet {
            boot: self.boot,
            version: self.version,
            since,
            lean: is_lean,
            project: &self.project,
            branch: &self.branch,
            reading: self.reading,
            unread: &self.unread,
            service: &self.service,
            active: &self.runs.active,
            budget: &self.budget,
            runs: linked.as_ref().map_or_else(
                || runs().map(|(_, run)| Cow::Borrowed(run)).collect(),
                |linked| self.lean(since, from_ms, linked),
            ),
            code: (!is_lean && self.code_version > since).then_some(&self.code),
            map: (!is_lean && self.map_version > since).then_some(&self.map),
            invariants: self.line_version,
            disputes: has_line.then_some(&self.disputes),
            rows: (self.rows).since(since, linked.as_ref().map(|linked| (from_ms, linked))),
            piles: has_line.then_some(&self.piles),
        };
        assert!(sheet.runs.len() <= self.runs.kept.len());
        serde_json::to_vec(&sheet).unwrap_or_default()
    }

    fn poll(&mut self) {
        assert!(self.version > 0);
        let found = self.runs.poll(&self.repo, self.version + 1);
        self.heard("runs", found);
        let has_moved = std::mem::take(&mut self.runs.has_moved);
        if has_moved {
            self.redraw();
            self.step();
        }
        self.read_line(has_moved);
        if !self.reading && due(self.head_at, HEAD_BEAT) {
            self.head_at = Some(Instant::now());
            self.read_code();
            let service = self.service();
            if let Some(service) = self.heard("settings", service)
                && service != self.service
            {
                self.service = service;
                self.step();
            }
        }
        let watched = !self.followers.is_empty() || self.budget_at.is_none();
        let known = !self.runs.kept.is_empty();
        if !self.asking && known && watched && due(self.budget_at, BUDGET_BEAT) {
            self.budget_at = Some(Instant::now());
            self.asking = true;
            let (asks, budget_of) = (self.asks.clone(), self.budget_of);
            thread::spawn(move || asks.send(Ask::Budget(budget_of().ok())));
        }
        assert!(self.code_version <= self.version);
    }

    fn read_line(&mut self, has_moved: bool) {
        let line = self.repo.line_mark();
        if !has_moved && line.is_ok() && self.line == line.as_ref().ok().cloned() {
            return;
        }
        let lasting = |line: &[Value]| -> Vec<Value> {
            let is_lasting = |group: &&Value| group[0] != "rest";
            line.iter().filter(is_lasting).cloned().collect()
        };
        let before = self.line.as_deref().map(lasting);
        let found = line.and_then(|line| Ok((line, self.lists()?)));
        self.line = None;
        if let Some((line, (disputes, rows, piles))) = self.heard("invariants", found) {
            self.line = Some(line);
            let is_same = before == self.line.as_deref().map(lasting);
            let has_rows = self.rows.replace(self.version + 1, rows);
            let has_lists = self.disputes != disputes || self.piles != piles;
            if is_same && !has_lists && !(has_rows && has_moved) {
                if has_rows {
                    self.step();
                }
                return;
            }
            (self.disputes, self.piles) = (disputes, piles);
            self.line_version = self.version + 1;
            self.step();
        }
        assert!(self.line_version <= self.version);
    }

    fn lists(&self) -> Result<Lists> {
        let found = self.repo.invariants(INVARIANTS_MAX)?;
        let rules = found["invariants"].as_array().context("no invariants")?;
        let is_disputed = |rule: &&Value| rule["outcome"] == "disputed";
        let disputes: Vec<_> = rules.iter().filter(is_disputed).cloned().collect();
        assert!(disputes.len() <= rules.len());
        let runs = self.runs.kept.values().map(|(_, run)| run);
        let is_disputed = |run: &&Run| run.end.bug.is_some_and(|(_, word)| word == DISPUTED);
        let disputed: Vec<_> = runs.filter(is_disputed).filter_map(|run| run.row).collect();
        let since = now_ms()?.saturating_sub(ROWS_MS);
        let disputed_ids = json!(disputed).to_string();
        let rows = self.repo.read(ROWS, (disputed_ids, since, DAY_MS))?;
        assert!(disputed.len() <= self.runs.kept.len());
        let piles = self.piles(rules, &rows)?;
        Ok((disputes, rows, piles))
    }

    fn names(&self, rules: &[Value], rows: &[Value], piles: &[Pile]) -> Result<Value> {
        let from_ms = now_ms()?.saturating_sub(LEAN_MS);
        let runs = self.runs.kept.values().map(|(_, run)| run);
        let near = runs.filter(|run| run.is_near(from_ms));
        let tied = near.filter(|run| run.pile["tie"] == "rule");
        let mut named: BTreeSet<u64> = tied.filter_map(|run| run.pile["key"].as_u64()).collect();
        named.extend(rows.iter().filter_map(|row| row["rule"].as_u64()));
        named.extend(piles.iter().filter_map(|pile| pile.rule));
        let name = |rule: &Value| {
            let id = rule["id"].as_u64().filter(|id| named.contains(id))?;
            let words = rule["words"].as_str()?.chars().take(NAME_CHARS_MAX);
            Some((id, words.collect::<String>()))
        };
        let names: BTreeMap<u64, String> = rules.iter().filter_map(name).collect();
        assert!(names.len() <= named.len());
        assert!(names.len() <= rules.len());
        Ok(json!(names))
    }

    fn piles(&self, rules: &[Value], rows: &[Value]) -> Result<Value> {
        let found = self.repo.piles()?;
        let names = self.names(rules, rows, &found.piles)?;
        let pile = |pile: &Pile| {
            let leaves_ms = (pile.why == Why::Early).then_some(pile.leaves_ms);
            let bugs: Vec<_> = pile.bugs.iter().map(|bug| bug.bug).collect();
            assert!(!bugs.is_empty());
            json!({"tie": pile.tie, "rule": pile.rule, "leaves_ms": leaves_ms, "bugs": bugs})
        };
        let piles: Vec<_> = found.piles.iter().map(pile).collect();
        assert_eq!(piles.len(), found.piles.len());
        Ok(json!({"kept_for_finding": found.kept_for_finding, "piles": piles, "names": names}))
    }

    fn service(&self) -> Result<Service> {
        assert!(self.repo.state_dir.is_absolute());
        assert!(self.version > 0);
        let (hunts, usd_per_day, places) = self.limits().unwrap_or_default();
        Ok(Service {
            running: self.repo.running()?,
            paused: self.repo.is_paused()?,
            hunts,
            usd_per_day,
            places,
            automatic: self.repo.automatic()?,
            check: self.check()?,
        })
    }

    fn check(&self) -> Result<Option<Value>> {
        assert!(CHECK.ends_with("LIMIT 1"));
        let mut found: Vec<Value> = self.repo.read(CHECK, [])?;
        assert!(found.len() <= 1);
        Ok(found.pop())
    }

    fn limits(&self) -> Result<(Option<u64>, Option<f64>, Option<u64>)> {
        let status = bounded(&self.repo.state_dir.join("service.json"), STATUS_BYTES_MAX)?;
        let status: Value = serde_json::from_slice(&status)?;
        let limit = status["hunts_per_day"].as_u64();
        assert!(limit != Some(0));
        let used = self.repo.hunts_today()?;
        let hunts = limit.filter(|limit| u64::from(used) >= *limit);
        let (usd_per_day, places) = (status["usd_per_day"].as_f64(), status["places"].as_u64());
        Ok((hunts, usd_per_day, places))
    }

    fn read_code(&mut self) {
        assert!(!self.reading);
        let head = self.repo.git(&["rev-parse", "HEAD"]);
        if !head.as_ref().is_ok_and(|head| *head != self.code.head) {
            self.heard("code", head);
            return;
        }
        self.reading = true;
        let (asks, repo) = (self.asks.clone(), Arc::clone(&self.repo));
        thread::spawn(move || {
            let reader = thread::spawn(move || code::read(&repo, now_ms()?));
            let found = reader.join().ok().and_then(Result::ok).map(Box::new);
            asks.send(Ask::Code(found))
        });
    }
}
