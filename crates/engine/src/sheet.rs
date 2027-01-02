use crate::{Meter, Repo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::Reply;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub project: String,
    pub run: u64,
    pub attempt: u64,
    pub step: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sheet {
    pub meter: Meter,
    pub correction: Option<Value>,
    #[serde(skip)]
    pub cases: Vec<Value>,
    #[serde(skip)]
    pub reading: Vec<Value>,
    pub exclude_models: Vec<String>,
    pub baseline_before: Option<Vec<[String; 2]>>,
    pub baseline_observed: Option<Vec<[String; 2]>>,
    pub covered: Option<String>,
    #[serde(skip)]
    pub writers: Vec<String>,
    #[serde(skip)]
    pub hunt: Option<Value>,
    #[serde(skip)]
    pub refusals: usize,
    #[serde(skip)]
    pub kin: Option<(symbiote_core::economy::Handoff, Vec<String>)>,
    #[serde(skip)]
    pub level: symbiote_core::knobs::Effort,
    #[serde(skip)]
    pub word: Option<symbiote_core::knobs::Effort>,
    #[serde(skip)]
    pub target: Option<String>,
    #[serde(skip)]
    pub is_other: bool,
    pub judge_summaries: Vec<String>,
    pub fast: bool,
    #[serde(skip)]
    pub origin: Option<Origin>,
    #[serde(skip)]
    pub over: Vec<String>,
    #[serde(skip)]
    pub passed: Vec<String>,
    #[serde(skip)]
    pub asks_twice: bool,
    #[serde(skip)]
    pub proves_again: bool,
    #[serde(skip)]
    pub separated: bool,
    #[serde(skip)]
    pub reproved: Option<[symbiote_core::Observation; symbiote_core::REPLAYS]>,
    #[serde(skip)]
    pub changed_proofs: Option<Vec<(usize, String)>>,
    #[serde(skip)]
    pub is_gone: bool,
    #[serde(skip)]
    pub is_own: bool,
    #[serde(skip)]
    pub known: BTreeMap<String, Vec<[String; 2]>>,
    #[serde(skip)]
    pub fresh: BTreeSet<String>,
    #[serde(skip)]
    pub shared: Option<String>,
    #[serde(skip)]
    pub refused: Vec<(usize, String, String)>,
    #[serde(skip)]
    pub unreal: Vec<(usize, Reply)>,
    #[serde(skip)]
    pub reasons: Vec<Option<String>>,
    #[serde(skip)]
    pub shown: BTreeMap<usize, Shown>,
    #[serde(skip)]
    pub tests: Vec<String>,
    #[serde(skip)]
    pub held: bool,
    #[serde(skip)]
    pub draft: Option<Value>,
    #[serde(skip)]
    pub draft_members: Vec<(u64, Option<u64>)>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shown {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub patch: String,
}

impl Shown {
    pub fn add(&mut self, more: Self) {
        assert!(self.patch.is_empty());
        assert!(more.patch.is_empty());
        self.found.extend(more.found);
        self.tests.extend(more.tests);
    }

    pub(crate) fn fit(&mut self, room: &mut usize) {
        let before = *room;
        let mut fits = |text: &String| {
            let left = room.checked_sub(text.len());
            *room = left.unwrap_or(*room);
            left.is_some()
        };
        self.found.retain(&mut fits);
        self.tests.retain(&mut fits);
        if !fits(&self.patch) {
            self.patch.clear();
        }
        assert!(*room <= before);
    }
}

impl Repo {
    pub fn project(&self) -> String {
        assert!(self.state_dir.is_absolute());
        let project = self.state_dir.display().to_string();
        assert!(!project.contains('\0'));
        project
    }
}
