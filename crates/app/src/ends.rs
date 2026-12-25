use serde::Serialize;
use symbiote_core::Outcome;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Clean,
    Alarm,
    Aside,
    Failed,
    Ready,
    Fixed,
    Declined,
    Paused,
    Lost,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Open,
    Ready,
    Fixed,
    Quiet,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct End {
    pub kind: Kind,
    pub said: &'static str,
    pub bug: Option<(Standing, &'static str)>,
}

const GAP: &str = "Fix had a gap";
pub const DISPUTED: &str = "Two sources disagree";

fn cut(reason: &str) -> (Kind, &'static str) {
    match reason {
        "provider_budget_paused" => (Kind::Paused, "Out of budget"),
        "http_429" => (Kind::Lost, "Out of budget"),
        "incomplete_inference" => (Kind::Lost, "Reply cut off"),
        "expected_json" | "repeated_page" | "incomplete" => (Kind::Lost, "Unusable reply"),
        _ if reason.starts_with("invalid_") => (Kind::Lost, "Unusable reply"),
        _ => (Kind::Lost, "Stopped early"),
    }
}

impl End {
    pub fn of(outcome: Option<Outcome>, reason: &str) -> Self {
        use Standing::{Fixed, Open, Quiet, Ready};
        let failed = |word| (Kind::Failed, "Fix failed", Some((Open, word)));
        let alarm = |state, word| (Kind::Alarm, "False alarm", Some((state, word)));
        let (kind, said, bug) = match outcome {
            Some(Outcome::Written) => (Kind::Clean, "Written down", None),
            Some(Outcome::NoFinding) => (Kind::Clean, "Nothing found", None),
            Some(_) if reason == "false-positive" => alarm(Quiet, "Not a bug"),
            Some(Outcome::Unproven) => alarm(Quiet, "Not proved"),
            Some(Outcome::Refuted) => alarm(Quiet, "Not a bug"),
            Some(Outcome::Disputed) => (Kind::Aside, "Unclear rule", Some((Open, DISPUTED))),
            Some(Outcome::Duplicate) => {
                (Kind::Aside, "Known already", Some((Quiet, "Known already")))
            }
            Some(Outcome::NoRepair) => failed("No fix yet"),
            Some(Outcome::Regression) => failed("Fix broke a test"),
            Some(Outcome::Rejected) => failed("Fix turned down"),
            Some(Outcome::Stale) => failed("Fix outdated"),
            Some(Outcome::Ready) => (Kind::Ready, "Fix ready", Some((Ready, "Fix ready"))),
            Some(Outcome::Landed) if reason == "regressed" => {
                (Kind::Failed, GAP, Some((Open, GAP)))
            }
            Some(Outcome::Landed) => (Kind::Fixed, "Bug fixed", Some((Fixed, "Fixed"))),
            Some(Outcome::Declined) => {
                let state = Some((Quiet, "Declined"));
                (Kind::Declined, "Fix declined", state)
            }
            Some(Outcome::Interrupted) | None => {
                let (kind, said) = cut(reason);
                (kind, said, None)
            }
        };
        let is_fixed = bug.is_some_and(|(state, _)| state == Fixed);
        assert_eq!(kind == Kind::Fixed, is_fixed);
        assert!(kind != Kind::Failed || bug.is_some());
        Self { kind, said, bug }
    }
}
