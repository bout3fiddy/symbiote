use crate::{Also, Meter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, atomic::AtomicBool};
use symbiote_core::{Claim, Reply};

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sheet {
    pub meter: Meter,
    pub correction: Option<Value>,
    pub recording: Option<String>,
    pub exclude_models: Vec<String>,
    pub baseline_before: Option<Vec<[String; 2]>>,
    pub baseline_observed: Option<(Vec<[String; 2]>, bool)>,
    pub covered: Option<String>,
    pub leads: Vec<(String, Claim)>,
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
