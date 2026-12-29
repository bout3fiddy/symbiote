use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    #[default]
    High,
    ExtraHigh,
    Max,
}

pub const LEVELS: [Effort; 2] = [Effort::High, Effort::Low];

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Knobs {
    pub hunt: Effort,
    pub judge: Effort,
    pub review: Effort,
    pub read_version: u32,
    pub derive_version: u32,
    pub find_version: u32,
}

pub const KNOBS: Knobs = Knobs {
    hunt: Effort::High,
    judge: Effort::High,
    review: Effort::High,
    read_version: 2,
    derive_version: 8,
    find_version: 5,
};

pub const SOURCES: [(&str, &str); 3] = [
    (
        "hunt",
        "arXiv 2610.35987: low found 5% of the bugs, high 13%, xhigh 17% for 2.4 times as much",
    ),
    ("judge", "as for review, never tried"),
    (
        "review",
        "arXiv 2611.33639: Opus let 67% of bad patches through on low, 41% on high",
    ),
];
