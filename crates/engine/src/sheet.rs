use crate::{Also, Bug, Meter, Repo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, atomic::AtomicBool};
use symbiote_core::Reply;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub project: String,
    pub run: u64,
    pub attempt: u64,
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sheet {
    pub meter: Meter,
    pub correction: Option<Value>,
    pub exclude_models: Vec<String>,
    pub baseline_before: Option<Vec<[String; 2]>>,
    pub baseline_observed: Option<(Vec<[String; 2]>, bool)>,
    pub covered: Option<String>,
    #[serde(skip)]
    pub target: Option<String>,
    #[serde(skip)]
    pub is_other: bool,
    pub leads: Vec<Bug>,
    pub also: Option<Also>,
    pub judge_summaries: Vec<String>,
    pub fast: bool,
    pub verified: Option<Box<(Reply, Sheet)>>,
    pub reviewed: Option<Box<(Reply, Sheet)>>,
    #[serde(skip)]
    pub thread: Option<(String, Value)>,
    #[serde(skip)]
    pub panel: Vec<(String, Value)>,
    #[serde(skip)]
    pub moot: Option<Arc<AtomicBool>>,
    #[serde(skip)]
    pub origin: Option<Origin>,
}

impl Repo {
    pub fn project(&self) -> String {
        assert!(self.state_dir.is_absolute());
        self.state_dir.display().to_string()
    }

    pub(crate) fn origin(&self, run: u64, attempt: u64) -> Option<Origin> {
        assert!(run > 0);
        assert!(attempt > 0);
        let project = self.project();
        Some(Origin {
            project,
            run,
            attempt,
        })
    }
}

impl Sheet {
    pub fn discard(&mut self, spent: Sheet) {
        let review = spent.reviewed.map(|done| done.1.meter.calls);
        let known = self.meter.calls.len();
        for mut call in spent
            .meter
            .calls
            .into_iter()
            .chain(review.into_iter().flatten())
        {
            call.reason = Some("discarded".into());
            self.meter.calls.push(call);
        }
        assert!(self.meter.calls.len() >= known);
        assert!(
            self.meter
                .calls
                .iter()
                .skip(known)
                .all(|call| call.reason.is_some())
        );
    }
}
