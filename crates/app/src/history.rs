use crate::code::{blobs, fixes_something, is_source};
use crate::http::safe_path;
use crate::measure::{Function, measure};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use symbiote_engine::Repo;

const LOG_BYTES_MAX: usize = 4 * 1024 * 1024;
const DAYS_MAX: usize = 120;
const HARD_MAX: usize = 12;
const _: () = {
    assert!(DAYS_MAX > 30);
    assert!(HARD_MAX > 0);
};

#[derive(Default)]
struct Day {
    blob: String,
    edits: u32,
    fixes: u32,
}

fn days(text: &str) -> BTreeMap<String, Day> {
    let mut out: BTreeMap<String, Day> = BTreeMap::new();
    let mut day = String::new();
    let mut fix = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('\u{1}') {
            let (when, subject) = rest.split_once(' ').unwrap_or((rest, ""));
            when.clone_into(&mut day);
            fix = fixes_something(subject);
            continue;
        }
        let blob = line.split(' ').nth(3).unwrap_or_default();
        if blob.len() < 40 || blob.bytes().all(|b| b == b'0') {
            continue;
        }
        let kept = out.entry(day.clone()).or_default();
        blob.clone_into(&mut kept.blob);
        kept.edits += 1;
        kept.fixes += u32::from(fix);
        assert!(kept.fixes <= kept.edits);
    }
    assert!(out.values().all(|each| each.edits > 0));
    out
}

fn hard(mut functions: Vec<Function>) -> Vec<Function> {
    let before = functions.len();
    functions.sort_by_key(|each| std::cmp::Reverse(each.branches));
    functions.retain(|f| !f.name.is_empty());
    functions.truncate(HARD_MAX);
    assert!(functions.len() <= before);
    assert!(functions.len() <= HARD_MAX);
    functions
}

pub fn file(repo: &Repo, path: &str) -> Result<Value> {
    ensure!(safe_path(path) && is_source(path), "bad path");
    let args = [
        "log",
        "--reverse",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "--date=format-local:%Y-%m-%d",
        "--format=%x01%cd %s",
        "HEAD",
        "--",
        path,
    ];
    let bytes = repo.bytes(&args, vec![], LOG_BYTES_MAX)?;
    let days = days(&String::from_utf8_lossy(&bytes));
    let skip = days.len().saturating_sub(DAYS_MAX);
    let days: Vec<(String, Day)> = days.into_iter().skip(skip).collect();
    assert!(days.len() <= DAYS_MAX);
    let ids: Vec<String> = days.iter().map(|(_, day)| day.blob.clone()).collect();
    let texts = blobs(repo, &ids)?;
    assert_eq!(texts.len(), days.len());
    let mut last = vec![];
    let rows: Vec<Value> = days
        .iter()
        .zip(&texts)
        .map(|((name, day), text)| {
            let found = measure(path, text);
            let top = found.functions.iter().map(|f| f.branches).max();
            last = found.functions;
            json!({"day": name, "lines": found.lines, "branches": found.branches,
                "hardest": top.unwrap_or(0), "edits": day.edits, "fixes": day.fixes})
        })
        .collect();
    Ok(json!({"path": path, "days": rows, "functions": hard(last)}))
}
