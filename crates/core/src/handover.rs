use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const LEASE_MS: u64 = 2 * 3_600_000;
const _: () = assert!(LEASE_MS > 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fix {
    Waiting,
    Taken { at_ms: u64 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Handover(BTreeMap<u64, Fix>);

impl Handover {
    pub fn offer(&mut self, id: u64) {
        assert!(id > 0);
        let known = self.0.insert(id, Fix::Waiting);
        assert!(known.is_none(), "a fix was offered twice");
    }

    pub fn take(&mut self, now_ms: u64) -> Option<(u64, u64)> {
        let is_free = |fix: &Fix| match fix {
            Fix::Waiting => true,
            Fix::Taken { at_ms } => now_ms.saturating_sub(*at_ms) >= LEASE_MS,
        };
        let (id, fix) = self.0.iter_mut().find(|(_, fix)| is_free(fix))?;
        *fix = Fix::Taken { at_ms: now_ms };
        assert!(*id > 0);
        assert!(!is_free(fix));
        Some((*id, now_ms))
    }

    pub fn is_held(&self, id: u64, claim: Option<u64>) -> bool {
        assert!(id > 0);
        assert!(self.0.keys().all(|id| *id > 0));
        self.0.get(&id).is_some_and(|fix| match fix {
            Fix::Waiting => claim.is_none(),
            Fix::Taken { at_ms } => claim == Some(*at_ms),
        })
    }

    pub fn settle(&mut self, id: u64) {
        self.0.remove(&id);
        assert!(!self.contains(id));
    }

    pub fn contains(&self, id: u64) -> bool {
        self.0.contains_key(&id)
    }

    pub fn ids(&self) -> impl DoubleEndedIterator<Item = u64> + '_ {
        self.0.keys().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
