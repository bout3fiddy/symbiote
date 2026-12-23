use serde::{Deserialize, Serialize};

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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Writer {
    Ergo,
    Kimi,
    Glm,
    Deepseek,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct Knobs {
    pub hunt: Effort,
    pub judge: Effort,
    pub repair: [Effort; 2],
    pub review: Effort,
    pub writers: [Writer; 2],
    pub recording: bool,
}

pub const KNOBS: Knobs = Knobs {
    hunt: Effort::High,
    judge: Effort::High,
    repair: [Effort::High; 2],
    review: Effort::High,
    writers: [Writer::Ergo, Writer::Kimi],
    recording: false,
};

pub const SOURCES: [(&str, &str); 6] = [
    (
        "hunt",
        "arXiv 2610.35987: low found 5% of the bugs, high 13%, xhigh 17% for 2.4 times as much",
    ),
    ("judge", "as for review, never tried"),
    (
        "repair",
        "first draft, then the rest; arXiv 2610.34491: low first is dearer for GLM and DeepSeek",
    ),
    (
        "review",
        "arXiv 2611.33639: Opus let 67% of bad patches through on low, 41% on high",
    ),
    (
        "writers",
        "first draft, then the rest; reviewers passed 25 of 27 first drafts, runs 600 to 690",
    ),
    (
        "recording",
        "whether the writer sees the calls the failing probe made; on trial, ours only",
    ),
];

#[derive(Clone, Copy, Debug)]
pub struct Trial {
    pub name: &'static str,
    pub b: Knobs,
}

pub const TRIAL: Option<Trial> = Some(Trial {
    name: "repair_recording",
    b: Knobs {
        recording: true,
        ..KNOBS
    },
});

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    A,
    B,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub trial: String,
    pub side: Side,
    pub hunter: Option<String>,
}

impl Trial {
    pub fn turn(self, hunter: Option<&str>, origin: Option<&Turn>, earlier: &[Turn]) -> Turn {
        assert_ne!(self.b, KNOBS);
        let ours = |turn: &&Turn| turn.trial == self.name;
        let turns = earlier.iter().filter(ours);
        let turns = turns
            .filter(|turn| turn.hunter.as_deref() == hunter)
            .count();
        assert!(turns <= earlier.len());
        origin.filter(ours).cloned().unwrap_or_else(|| Turn {
            trial: self.name.to_owned(),
            side: if turns.is_multiple_of(2) {
                Side::A
            } else {
                Side::B
            },
            hunter: hunter.map(str::to_owned),
        })
    }

    pub fn knobs(self, side: Side) -> Knobs {
        match side {
            Side::A => KNOBS,
            Side::B => self.b,
        }
    }
}
