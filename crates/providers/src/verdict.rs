use serde::Deserialize;
use symbiote_core::Observation;
use symbiote_engine::Runtime;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    code: i32,
    output: String,
}

impl Probe {
    pub fn diagnostic(&self) -> String {
        self.output
            .lines()
            .filter(|l| {
                l.contains("error:")
                    || l.contains("Expected:")
                    || l.contains("Received:")
                    || l.contains("Error:")
            })
            .take(4)
            .map(|l| l.chars().take(240).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn exact(&self, text: &str) -> bool {
        self.output.lines().filter(|s| s.trim() == text).count() == 1
    }

    fn failure(&self, rt: Runtime) -> Option<String> {
        let out = &self.output;
        match rt {
            Runtime::Bun
                if self.code == 1
                    && self.exact("0 pass")
                    && self.exact("1 fail")
                    && self.exact("1 expect() calls") =>
            {
                let body = out
                    .split_once("error: expect(")?
                    .1
                    .split_once("\n(fail)")?
                    .0;
                Some(format!("expect({}", body.trim_end()))
            }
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
                    self.exact("1 expect() calls") && self.exact("1 pass") && self.exact("0 fail")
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
            return Observation::Pass;
        }
        match self.failure(rt) {
            Some(failure) if !failure.is_empty() && failure.len() <= 4096 => {
                Observation::Assertion(failure)
            }
            _ => Observation::Other,
        }
    }
}
