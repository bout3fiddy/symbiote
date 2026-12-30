use super::Runtime;
use serde::{Deserialize, Serialize};
use symbiote_core::Observation;

const DIAGNOSTIC_BYTES_MAX: usize = 2500;
const ASSERTION_BYTES_MAX: usize = 4096;
const EXISTING_FAILURE_BYTES_MAX: usize = 1024;
const MATCHES_MAX: usize = 8;
pub(super) const LINE_CHARS_MAX: usize = 240;
const _: () = {
    assert!(EXISTING_FAILURE_BYTES_MAX < ASSERTION_BYTES_MAX);
    assert!(DIAGNOSTIC_BYTES_MAX < ASSERTION_BYTES_MAX);
    assert!(LINE_CHARS_MAX * 4 <= EXISTING_FAILURE_BYTES_MAX);
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    #[serde(default)]
    pub timed_out: bool,
    pub(super) code: i32,
    pub(super) output: String,
}

impl Probe {
    pub fn existing(&self, name: &str) -> Observation {
        match self.code {
            _ if self.timed_out => Observation::TimedOut,
            0 if self.output == "passed" => Observation::Pass,
            1 if self.output.len() <= EXISTING_FAILURE_BYTES_MAX
                && (self.output.starts_with("AssertionError:")
                    || self.output.starts_with("error: expect(")) =>
            {
                Observation::Assertion(format!("{name}: {}", self.output))
            }
            _ => Observation::Other,
        }
    }

    pub fn diagnostic(&self) -> String {
        let trimmed = self.output.trim();
        if self.code == 0 {
            let matched = trimmed
                .lines()
                .filter(|l| {
                    l.contains("error:")
                        || l.contains("Expected:")
                        || l.contains("Received:")
                        || l.contains("Error:")
                })
                .take(MATCHES_MAX)
                .map(|l| l.chars().take(LINE_CHARS_MAX).collect::<String>())
                .collect::<Vec<_>>();
            assert!(matched.len() <= MATCHES_MAX);
            assert!(matched.iter().all(|line| line.len() <= LINE_CHARS_MAX * 4));
            return matched.join("\n");
        }
        if trimmed.len() <= DIAGNOSTIC_BYTES_MAX {
            return trimmed.to_owned();
        }
        let mut start = trimmed.len().saturating_sub(DIAGNOSTIC_BYTES_MAX);
        while start < trimmed.len() && !trimmed.is_char_boundary(start) {
            start += 1;
        }
        assert!(trimmed.is_char_boundary(start));
        assert!(trimmed.len() - start <= DIAGNOSTIC_BYTES_MAX);
        assert!(trimmed.len() - start + 3 >= DIAGNOSTIC_BYTES_MAX);
        trimmed[start..].to_owned()
    }

    pub fn told(&self, rt: Runtime) -> String {
        let seen = self.observe(rt);
        assert!(self.code == 0 || seen != Observation::Pass);
        assert!(self.code != 0 || !matches!(seen, Observation::Assertion(_)));
        let why = match seen {
            Observation::Assertion(why) => return format!("This counts as a proof: {why}"),
            Observation::Pass => "every test passes on the unchanged code",
            Observation::TimedOut => {
                return "The test did not end, and a test for an endless loop needs its own \
                    time limit."
                    .into();
            }
            Observation::Other => self.bun_refusal(),
        };
        assert!(!why.ends_with('.'));
        format!(
            "This does not count as a proof: {why}. Exactly one test has to fail, on an assertion."
        )
    }

    pub fn unsteady(runs: &[Self], rt: Runtime) -> Option<String> {
        let first = runs.first()?.observe(rt);
        let ends: Vec<_> = runs.iter().map(|run| run.observe(rt)).collect();
        if ends.iter().all(|end| *end == first) {
            return None;
        }
        let mut told = "This does not count as a proof: its runs on the same code ended \
            differently. Find what changes from run to run, such as a time, a random value, an \
            order or too short a wait, and pin it down. Then run the probe several times."
            .to_owned();
        for (nr, (run, end)) in (1..).zip(runs.iter().zip(ends)) {
            let end = match end {
                Observation::Assertion(why) => why,
                Observation::Pass => "every test passes".into(),
                Observation::TimedOut => run.diagnostic(),
                Observation::Other => run.bun_refusal().into(),
            };
            told += &format!("\nRun {nr}: {end}");
        }
        assert!(runs.len() > 1);
        assert!(told.lines().count() > runs.len());
        Some(told)
    }

    pub(super) fn exact(&self, text: &str) -> bool {
        self.output.lines().filter(|s| s.trim() == text).count() == 1
    }

    pub fn observe(&self, rt: Runtime) -> Observation {
        let profile = rt.profile();
        assert_ne!(profile.assertion_exit, 0);
        if self.timed_out {
            return Observation::TimedOut;
        }
        if self.code == 0 && (profile.passed)(self) {
            assert!(!self.output.trim().is_empty());
            return Observation::Pass;
        }
        if self.code != profile.assertion_exit {
            return Observation::Other;
        }
        match (profile.failure)(self) {
            Some(failure) if !failure.is_empty() && failure.len() <= ASSERTION_BYTES_MAX => {
                assert_ne!(self.code, 0);
                assert!(!self.output.trim().is_empty());
                Observation::Assertion(failure)
            }
            _ => Observation::Other,
        }
    }
}
