use super::exchange::Exchange;
use crate::desk::Desk;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::time::Instant;
use symbiote_engine::now_ms;

pub(super) struct Batch {
    request: Option<u64>,
    reply: Option<u64>,
    opening: u128,
    ready: Instant,
    count: usize,
}

impl Batch {
    pub(super) fn ready(request: Option<u64>, opened: (Instant, Option<u64>)) -> Self {
        let ready = Instant::now();
        let opening = ready.duration_since(opened.0);
        assert_eq!(opened.0.checked_add(opening), Some(ready.max(opened.0)));
        assert!(opening.as_millis() <= u128::from(u64::MAX));
        Self {
            request,
            reply: opened.1,
            opening: opening.as_millis(),
            ready,
            count: 0,
        }
    }

    pub(super) fn run(
        &mut self,
        task: &Exchange<'_>,
        desk: &mut Desk<'_>,
        command: &str,
        secs: Option<u64>,
    ) -> Result<String> {
        assert!(!desk.name.is_empty());
        assert!(!command.is_empty());
        let start = Instant::now();
        let at = now_ms().ok();
        let result = desk.run(command, secs);
        let wall = start.elapsed().as_millis();
        let first = self.count == 0;
        self.count += 1;
        let queue = start.duration_since(self.ready).as_millis();
        let event = json!({
            "copy": desk.name,
            "stage": stage(task.who),
            "run": task.origin.map(|own| own.run),
            "request": self.request,
            "reply": self.reply,
            "nth": self.count,
            "name": label(command),
            "at": at,
            "wall": wall,
            "open": if first { self.opening } else { 0 },
            "queue": if first { 0 } else { queue },
            "exit": result.as_ref().ok().map(|(_, code)| code),
        });
        let _ = writeln!(std::io::stderr().lock(), "tool-v1 {event}");
        result.map(|(told, _)| told)
    }
}

pub(super) fn stage(who: &str) -> &'static str {
    let first = who.split(['_', ' ', '+']).next();
    let stages = [
        "plan", "simulate", "read", "derive", "find", "baseline", "hunt", "prove", "judge",
        "repair", "verify", "review", "publish", "reach",
    ];
    let label = stages
        .into_iter()
        .find(|&s| Some(s) == first)
        .unwrap_or("other");
    assert!(!label.is_empty());
    assert!(label.bytes().all(|b| b.is_ascii_lowercase()));
    label
}

fn label(command: &str) -> &'static str {
    let mut words = command.split_ascii_whitespace();
    let name = words.next();
    let sub = words.next();
    let arg = words.next();
    let label = match (name, sub, arg) {
        (Some("bun"), Some("run"), Some("typecheck")) => "bun run typecheck",
        (Some("bun"), Some("run"), Some("check")) => "bun run check",
        (Some("bun"), Some("run"), Some("test")) => "bun run test",
        (Some("bun"), Some("run"), Some("style")) => "bun run style",
        (Some("bun"), Some("run"), Some("build")) => "bun run build",
        (Some("bun"), Some("test"), _) => "bun test",
        (Some("bun"), Some("run"), _) => "bun run",
        (Some("git"), Some("diff"), _) => "git diff",
        (Some("git"), Some("status"), _) => "git status",
        (Some("cargo"), Some("test"), _) => "cargo test",
        (Some("cargo"), Some("check"), _) => "cargo check",
        _ => {
            let known = [
                "bun", "bunx", "git", "tsc", "node", "python3", "python", "pytest", "go", "cargo",
                "npm", "pnpm", "yarn", "zig", "rg", "grep", "sed", "awk", "find", "cat", "ls",
                "wc", "head", "tail", "nl", "bash", "sh", "cd", "timeout",
            ];
            known
                .into_iter()
                .find(|&s| Some(s) == name)
                .unwrap_or("other")
        }
    };
    assert!(label.len() <= 32);
    assert!(!label.is_empty() && label.is_ascii());
    label
}
