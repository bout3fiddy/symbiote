use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;
use symbiote_core::Edit;
use symbiote_engine::{Runtime, SOURCE_BYTES_MAX, bounded};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample {
    pub runtime: Runtime,
    pub manifest: &'static str,
    pub metadata: &'static str,
    pub path: &'static str,
    pub source: &'static str,
    pub probe: &'static str,
    pub before: &'static str,
    pub after: &'static str,
}

impl Sample {
    pub fn fix(&self) -> Value {
        edits(&[[self.path, self.before, self.after]])
    }
}

pub fn edits(all: &[[&str; 3]]) -> Value {
    assert!(!all.is_empty());
    let edits = all
        .iter()
        .map(|[path, before, after]| json!({"path":path,"before":before,"after":after}))
        .collect::<Value>();
    assert_eq!(edits.as_array().map(Vec::len), Some(all.len()));
    json!({ "edits": edits })
}

pub fn whole(root: &Path, all: Value) -> Result<Edit> {
    let mut edit: Edit = serde_json::from_value(all)?;
    for own in edit.edits.iter_mut().filter(|own| !own.before.is_empty()) {
        let source = bounded(&root.join(&own.path), SOURCE_BYTES_MAX).unwrap_or_default();
        let source = String::from_utf8(source)?;
        let Some((above, below)) = source.split_once(&*own.before) else {
            continue;
        };
        let up = above.rfind('\n').map_or(0, |at| at + 1);
        let is_open = !own.before.ends_with('\n');
        let down = below.find('\n').map_or(below.len(), |at| at + 1) * usize::from(is_open);
        own.before = format!("{}{}{}", &above[up..], own.before, &below[..down]);
        own.after = format!("{}{}{}", &above[up..], own.after, &below[..down]);
        assert!(source.contains(&own.before));
    }
    assert!(!edit.edits.is_empty());
    Ok(edit)
}

pub fn sample(runtime: Runtime) -> Sample {
    let case = match runtime {
        Runtime::Python | Runtime::Custom => python(runtime),
        Runtime::Bun | Runtime::Node => typescript(runtime),
        Runtime::Rust => rust(),
        Runtime::Go => go(),
        Runtime::Zig => zig(),
    };
    assert_eq!(case.runtime, runtime);
    assert_eq!(case.source.matches(case.before).count(), 1);
    assert_ne!(case.before, case.after);
    case
}
fn python(runtime: Runtime) -> Sample {
    let python = Sample {
        runtime,
        manifest: "clamp.pyi",
        metadata: "def clamp(n: int, limit: int) -> int: ...\n",
        path: "clamp.py",
        source: "def clamp(n, limit):\n    return max(n, limit)\n",
        probe: "from clamp import clamp\nactual = clamp(12, 9)\n\
            assert actual == 9, f'{actual} != 9'",
        before: "max(",
        after: "min(",
    };
    match runtime {
        Runtime::Python => python,
        Runtime::Custom => Sample {
            manifest: ".symbiote.json",
            metadata: r#"{
    "runtime": "custom",
    "extensions": [
        "py"
    ],
    "checks": [
        [
            "python3",
            "clamp.py"
        ]
    ],
    "probe_command": [
        "python3",
        "{probe}"
    ],
    "probe_suffix": ".demo.py",
    "probe_format": "python3"
}"#,
            probe: "from clamp import clamp\nactual = clamp(12, 9)\nif actual != \
                9:\n    print('SYMBIOTE_FAIL', actual, '!= 9')\n    raise \
                SystemExit(1)\nprint('SYMBIOTE_PASS')",
            ..python
        },

        _ => unreachable!(),
    }
}
fn typescript(runtime: Runtime) -> Sample {
    match runtime {
        Runtime::Bun => Sample {
            runtime,
            manifest: "package.json",
            metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun run range.ts"}}"#,
            path: "range.ts",
            source: "export const clampToMaximum = (n: number, limit: number) => \
                Math.max(n, limit)\n",
            probe: r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("limit", () => {
    console.log("context ".repeat(2048))
    expect(clampToMaximum(9, 9)).toBe(9)
    expect(clampToMaximum(12, 9)).toBe(9)
    expect(clampToMaximum(6, 9)).toBe(6)
})"#,
            before: "Math.max",
            after: "Math.min",
        },
        Runtime::Node => Sample {
            runtime,
            manifest: "package.json",
            metadata: r#"{"type":"module","scripts":{"test":"node range.ts"}}"#,
            path: "range.ts",
            source: "export const clampToMaximum = (n: number, limit: number) => \
                Math.max(n, limit)\n",
            probe: r#"import test from "node:test"
import assert from "node:assert/strict"
import { clampToMaximum } from "./range.ts"
test("symbiote_probe", () => assert.strictEqual(clampToMaximum(12, 9), 9))"#,
            before: "Math.max",
            after: "Math.min",
        },

        _ => unreachable!(),
    }
}
fn rust() -> Sample {
    Sample {
        runtime: Runtime::Rust,
        manifest: "Cargo.toml",
        metadata: "[package]\nname=\"clamp\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
        path: "src/lib.rs",
        source: "pub fn clamp(n: i32, limit: i32) -> i32 { n.max(limit) }\n",
        probe: "#[test]\nfn symbiote_probe() {assert_eq!(clamp::clamp(12, 9), 9);}",
        before: ".max(",
        after: ".min(",
    }
}
fn go() -> Sample {
    Sample {
        runtime: Runtime::Go,
        manifest: "go.mod",
        metadata: "module example.com/clamp\n\ngo 1.21\n",
        path: "clamp.go",
        source: "package clamp\nfunc Clamp(n, limit int) int { return max(n, limit) }\n",
        probe: r#"package clamp
import "testing"
func TestSymbiote(t *testing.T) {
    if got := Clamp(12, 9); got != 9 { t.Fatalf("symbiote: got %v want 9", got) }
}"#,
        before: "max(",
        after: "min(",
    }
}
fn zig() -> Sample {
    Sample {
        runtime: Runtime::Zig,
        manifest: "NOTICE",
        metadata: "# clamp\n",
        path: "src/root.zig",
        source: "pub fn clamp(n:i32, limit:i32) i32 { return @max(n,limit); }\n",
        probe: r#"const std = @import("std");
const range = @import("root.zig");
test "symbiote_probe" { try std.testing.expectEqual(@as(i32, 9), range.clamp(12, 9)); }"#,
        before: "@max(",
        after: "@min(",
    }
}
