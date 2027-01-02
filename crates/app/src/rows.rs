use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

const GONE_MAX: usize = 4096;
const _: () = assert!(GONE_MAX > 0);

#[derive(Default)]
pub struct Rows {
    kept: BTreeMap<u64, (u64, Value)>,
    gone: BTreeMap<u64, u64>,
    behind: BTreeMap<u64, u64>,
    floor: u64,
}

#[derive(Serialize)]
pub struct Fresh<'a> {
    pub rows: Vec<&'a Value>,
    pub gone: Vec<u64>,
}

fn is_live(row: &Value) -> bool {
    assert!(row["id"].as_u64() > Some(0));
    assert!(row["is_over"].is_boolean());
    row["is_over"] == false || row["rests_until_ms"].is_u64()
}

impl Rows {
    pub fn replace(&mut self, version: u64, found: Vec<Value>) -> bool {
        assert!(version > 0);
        let mut old = std::mem::take(&mut self.kept);
        let (before, count) = (old.len(), found.len());
        let mut changed = 0;
        self.behind.clear();
        for row in found {
            let id = row["id"].as_u64().unwrap_or_default();
            let same = old.remove(&id).filter(|(_, was)| *was == row);
            let at = same.map_or(version, |(at, _)| at);
            changed += usize::from(at == version);
            self.gone.remove(&id);
            if is_live(&row) {
                let run = row["run"].as_u64().unwrap_or_default();
                self.behind.insert(run, at);
            }
            self.kept.insert(id, (at, row));
        }
        changed += old.len();
        self.gone.extend(old.into_keys().map(|id| (id, version)));
        while self.gone.len() > GONE_MAX {
            let oldest = self.gone.iter().min_by_key(|(_, at)| **at);
            let (oldest, at) = oldest.map_or((0, 0), |(id, at)| (*id, *at));
            self.gone.remove(&oldest);
            self.floor = self.floor.max(at);
        }
        assert!(self.floor <= version);
        assert_eq!(self.kept.len(), count);
        assert!(changed <= before + count);
        changed > 0
    }

    pub fn live(&self) -> impl Iterator<Item = (u64, u64)> {
        assert!(self.behind.len() <= self.kept.len());
        assert!(!self.kept.contains_key(&0));
        let live = self.kept.iter().filter(|(_, (_, row))| is_live(row));
        live.map(|(id, (at, _))| (*id, *at))
    }

    pub fn reaches(&self, since: u64) -> bool {
        assert!(self.gone.len() <= GONE_MAX);
        assert!(since > 0);
        since >= self.floor
    }

    pub fn behind(&self, run: u64) -> Option<u64> {
        assert!(run > 0);
        assert!(self.behind.len() <= self.kept.len());
        self.behind.get(&run).copied()
    }

    pub fn above(&self, id: u64) -> (Option<u64>, Option<u64>) {
        assert!(id > 0);
        let row = self.kept.get(&id).map_or(&Value::Null, |(_, row)| row);
        assert!(row.is_null() || row["id"] == id);
        (row["of"].as_u64(), row["after"].as_u64())
    }

    pub fn since(&self, since: u64, near: Option<(u64, &BTreeMap<u64, u64>)>) -> Fresh<'_> {
        let linked = |id| near.and_then(|(_, linked)| linked.get(id).copied());
        let is_near = |id, row: &Value| {
            near.is_none_or(|(from_ms, _)| row["settled_ms"].as_u64() >= Some(from_ms))
                || linked(id).is_some()
        };
        let rows = self.kept.iter();
        let fresh = rows.filter(|(id, (at, _))| linked(id).max(Some(*at)) > Some(since));
        let (near, far): (Vec<_>, Vec<_>) = fresh.partition(|(id, (_, row))| is_near(id, row));
        let left = self.gone.iter().filter(|(_, at)| **at > since);
        let left = left.map(|(id, _)| *id);
        let gone = left.chain(far.iter().map(|(id, _)| **id));
        let gone: Vec<u64> = gone.filter(|_| since > 0).collect();
        assert!(near.len() + far.len() <= self.kept.len());
        assert!(since > 0 || gone.is_empty());
        let rows = near.into_iter().map(|(_, (_, row))| row).collect();
        Fresh { rows, gone }
    }
}
