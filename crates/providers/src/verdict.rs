use serde::Deserialize;
use symbiote_core::Observation;
use symbiote_engine::Runtime;

const DIAGNOSTIC_BYTES_MAX: usize = 2500;
const ASSERTION_BYTES_MAX: usize = 4096;
const EXISTING_FAILURE_BYTES_MAX: usize = 1024;
const MATCHES_MAX: usize = 8;
const LINE_CHARS_MAX: usize = 240;
const _: () = {
    assert!(EXISTING_FAILURE_BYTES_MAX < ASSERTION_BYTES_MAX);
    assert!(DIAGNOSTIC_BYTES_MAX < ASSERTION_BYTES_MAX);
    assert!(LINE_CHARS_MAX * 4 <= EXISTING_FAILURE_BYTES_MAX);
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    code: i32,
    output: String,
}

impl Probe {
    pub fn from_parts(code: i32, output: String) -> Self {
        Self { code, output }
    }
    pub fn existing(self, name: &str) -> Observation {
        match self.code {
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
        if trimmed.is_empty() {
            return String::new();
        }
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

    fn exact(&self, text: &str) -> bool {
        self.output.lines().filter(|s| s.trim() == text).count() == 1
    }

    fn bun_count(&self, label: &str) -> Option<usize> {
        assert!(matches!(
            label,
            "expect() calls" | "expect() call" | "fail" | "pass"
        ));
        let mut counts = self.output.lines().filter_map(|line| {
            let (n, kind) = line.trim().split_once(' ')?;
            (kind == label).then(|| n.parse().ok()).flatten()
        });
        let count = counts.next()?;
        counts.next().is_none().then_some(count)
    }

    fn bun_ran(&self) -> bool {
        self.bun_count("expect() calls")
            .or_else(|| self.bun_count("expect() call"))
            .is_some_and(|n| n > 0)
            && !self.output.contains("Unhandled error")
            && !self.output.contains("Unhandled rejection")
    }

    fn bun_failure(&self) -> Option<String> {
        let count = self.bun_count("fail")?;
        if self.code != 1 || count == 0 || !self.bun_ran() {
            return None;
        }
        let mut reasons = Vec::new();
        let mut assertion: Option<String> = None;
        let mut detail_lines = 0usize;
        let mut in_summary = false;
        for line in self.output.lines() {
            let trimmed = line.trim();
            if let Some((n, rest)) = trimmed.split_once(' ')
                && n.chars().all(|c| c.is_ascii_digit())
                && matches!(
                    rest,
                    "test failed:" | "tests failed:" | "test skipped:" | "tests skipped:"
                )
            {
                in_summary = true;
                continue;
            }
            if trimmed.ends_with(':')
                && !trimmed.contains(' ')
                && (trimmed.contains(".test.") || trimmed.contains(".spec."))
            {
                in_summary = false;
                continue;
            }
            if in_summary {
                continue;
            }
            if let Some(reason) = line.strip_prefix("error: expect(") {
                assertion = Some(format!(
                    "expect({}",
                    reason.chars().take(LINE_CHARS_MAX).collect::<String>()
                ));
                detail_lines = 0;
            } else if let Some(ref mut current) = assertion
                && detail_lines < 2
                && (trimmed.starts_with("Expected:")
                    || trimmed.starts_with("Received:")
                    || trimmed.starts_with("expected:")
                    || trimmed.starts_with("actual:")
                    || trimmed.starts_with("- Expected")
                    || trimmed.starts_with("+ Received"))
            {
                let piece: String = trimmed.chars().take(160).collect();
                if current.len() + piece.len() + 3 <= 512 {
                    current.push_str(" | ");
                    current.push_str(&piece);
                }
                detail_lines += 1;
            } else if let Some(name) = line.strip_prefix("(fail) ") {
                let name = name
                    .rsplit_once(" [")
                    .filter(|(_, ms)| ms.ends_with("ms]"))
                    .map_or(name, |v| v.0);
                if name.is_empty() {
                    return None;
                }
                reasons.push(format!("{name}: {}", assertion.take()?));
                detail_lines = 0;
            }
        }
        if reasons.len() != count {
            return None;
        }
        reasons.sort();
        Some(reasons.join("\n"))
    }

    fn failure(&self, rt: Runtime) -> Option<String> {
        let out = &self.output;
        match rt {
            Runtime::Bun => self.bun_failure(),
            Runtime::Node
                if self.code == 1
                    && self.exact("not ok 1 - symbiote_probe")
                    && self.exact("# tests 1")
                    && self.exact("# fail 1")
                    && self.exact("code: 'ERR_ASSERTION'") =>
            {
                Some(
                    out.split_once("\n  error:")?
                        .1
                        .split_once("\n  stack:")?
                        .0
                        .trim()
                        .into(),
                )
            }
            Runtime::Python if self.code == 1 => {
                let line = out.lines().last()?;
                line.starts_with("AssertionError: ")
                    .then(|| line.to_owned())
            }
            Runtime::Go
                if self.code == 1
                    && self.exact("=== RUN   TestSymbiote")
                    && out.contains("--- FAIL: TestSymbiote ") =>
            {
                let line = out.lines().find(|line| {
                    line.contains("_symbiote_test.go:") && line.contains(": symbiote: ")
                })?;
                Some(line.trim().into())
            }
            Runtime::Rust
                if self.code == 101
                    && out.contains("test result: FAILED. 0 passed; 1 failed")
                    && out.contains("thread 'symbiote_probe'") =>
            {
                let body = out
                    .lines()
                    .skip_while(|line| {
                        !line.starts_with("assertion ") || !line.contains("left == right")
                    })
                    .take(3)
                    .collect::<Vec<_>>();
                (body.len() == 3
                    && body[1].trim().starts_with("left:")
                    && body[2].trim().starts_with("right:"))
                .then(|| body.join("\n"))
            }
            Runtime::Zig
                if self.code == 1
                    && self.exact("FAIL (TestExpectedEqual)")
                    && self.exact("0 passed; 0 skipped; 1 failed.") =>
            {
                let detail = out
                    .lines()
                    .find_map(|s| s.split_once(".symbiote_probe...expected "))?
                    .1;
                Some(format!("expected {detail}"))
            }
            Runtime::Custom if self.code == 1 && out.trim().lines().count() == 1 => {
                out.trim().strip_prefix("SYMBIOTE_FAIL ").map(str::to_owned)
            }
            _ => None,
        }
    }

    pub fn observe(&self, rt: Runtime) -> Observation {
        let pass = self.code == 0
            && match rt {
                Runtime::Bun => {
                    self.bun_ran()
                        && self.bun_count("pass").is_some_and(|n| n > 0)
                        && self.exact("0 fail")
                        && !self.output.contains("(fail) ")
                        && !self.output.contains("error: expect(")
                }
                Runtime::Node => {
                    self.exact("ok 1 - symbiote_probe")
                        && self.exact("# tests 1")
                        && self.exact("# pass 1")
                }
                Runtime::Go => {
                    self.exact("=== RUN   TestSymbiote")
                        && self.output.contains("--- PASS: TestSymbiote ")
                }
                Runtime::Rust => self.output.contains("test result: ok. 1 passed; 0 failed"),
                Runtime::Zig => {
                    self.exact("All 1 tests passed.")
                        && self.output.contains(".symbiote_probe...OK")
                }
                Runtime::Python | Runtime::Custom => self.output.trim() == "SYMBIOTE_PASS",
            };
        if pass {
            assert_eq!(self.code, 0);
            assert!(!self.output.trim().is_empty());
            return Observation::Pass;
        }
        match self.failure(rt) {
            Some(failure) if !failure.is_empty() && failure.len() <= ASSERTION_BYTES_MAX => {
                assert_ne!(self.code, 0);
                assert_eq!(self.code == 101, rt == Runtime::Rust);
                Observation::Assertion(failure)
            }
            _ => Observation::Other,
        }
    }
}
