use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    ExtraHigh,
    Max,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Knobs {
    pub hunt: Effort,
    pub judge: Effort,
    pub repair: Effort,
    pub review: Effort,
}

pub const KNOBS: Knobs = Knobs {
    hunt: Effort::High,
    judge: Effort::High,
    repair: Effort::High,
    review: Effort::High,
};

pub const SOURCES: [(&str, &str); 4] = [
    (
        "hunt",
        "arXiv 2610.35987: low found 5% of the bugs, high 13%, xhigh 17% for 2.4 times as much",
    ),
    ("judge", "as for review, never tried"),
    (
        "repair",
        "arXiv 2610.34491: a first draft on low is dearer for GLM and DeepSeek",
    ),
    (
        "review",
        "arXiv 2611.33639: Opus let 67% of bad patches through on low, 41% on high",
    ),
];
