use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::Read;
use symbiote_engine::{Plan, Snapshot};

const FILE_BYTES_MAX: u64 = symbiote_engine::SOURCE_BYTES_MAX as u64;
const PAGE_BYTES: usize = 32 * 1024;
const PART_BYTES: usize = PAGE_BYTES / 4;
const SEARCH_QUERY_BYTES_MAX: usize = 128;
const SEARCH_PREFIX_BYTES_MAX: usize = 256;
const SEARCH_SKIP_MAX: usize = 1000;
const SEARCH_HITS_MAX: usize = 24;
const SEARCH_LINE_CHARS_MAX: usize = 160;
const SEARCH_FILES_MAX: usize = 2048;
fn read_source(snapshot: &Snapshot, path: &str) -> Result<String, &'static str> {
    let file = std::fs::File::open(snapshot.path().join(path)).map_err(|_| "unreadable context")?;
    let mut data = String::new();
    file.take(FILE_BYTES_MAX + 1)
        .read_to_string(&mut data)
        .map_err(|_| "unreadable context")?;
    if data.len() as u64 > FILE_BYTES_MAX {
        return Err("oversized context");
    }
    Ok(data)
}

fn character_start(text: &str, offset: usize) -> usize {
    assert!(offset <= text.len());
    let mut index = offset;
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    assert!(offset - index < 4);
    index
}

pub(super) fn page(text: &str, offset: usize) -> Result<&str> {
    ensure!(offset <= text.len(), "invalid page offset");
    let start = character_start(text, offset);
    let tail = text.get(start..).context("invalid page offset")?;
    let limit = if offset == 0 { PAGE_BYTES } else { PART_BYTES };
    let len = character_start(tail, limit.min(tail.len()));
    assert!(start <= offset);
    assert!(len <= limit);
    assert!(tail.is_char_boundary(len));
    Ok(&tail[..len])
}

pub(super) fn read_page(
    request: &Value,
    plan: &Plan,
    snapshot: &Snapshot,
    read: &mut std::collections::BTreeSet<(usize, usize)>,
) -> Result<Value, &'static str> {
    let number = |n: &Value| n.as_u64().and_then(|v| usize::try_from(v).ok());
    let slot = if let Some(s) = number(&request["read"]) {
        s
    } else if let Some(p) = request["read"].as_str() {
        let clean = p.trim().trim_start_matches("./");
        let named = plan.context.iter().position(|entry| entry == clean);
        named
            .or_else(|| clean.parse().ok())
            .ok_or("invalid context slot")?
    } else {
        return Err("invalid context slot");
    };
    let path = plan.context.get(slot).ok_or("invalid context slot")?;
    let offset = match request.get("offset") {
        None | Some(Value::Null) => 0,
        Some(n) => number(n).ok_or("invalid page offset")?,
    };
    if read.contains(&(slot, offset)) {
        return Err("repeated page");
    }

    let file = read_source(snapshot, path)?;
    let excerpt = page(&file, offset).map_err(|_| "invalid page offset")?;
    let next = character_start(&file, offset) + excerpt.len();
    assert!(next <= file.len());
    assert!(file.is_char_boundary(next));
    assert!(offset == file.len() || next > offset);
    let inserted = read.insert((slot, offset));
    assert!(inserted);
    assert!(excerpt.len() <= PAGE_BYTES);
    Ok(json!({"path":path,"excerpt":excerpt,"next_byte":next,"size":file.len()}))
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct SearchKey {
    query: String,
    ignore_case: bool,
    slot_filter: Option<usize>,
    prefix_filter: Option<String>,
    skip: usize,
}

impl SearchKey {
    fn parse(request: &Value, plan: &Plan) -> Result<Self, &'static str> {
        let query = request["search"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= SEARCH_QUERY_BYTES_MAX
                    && !s.chars().any(char::is_control)
            })
            .ok_or("invalid search query")?;
        let ignore_case = request
            .get("ignore_case")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slot_filter = match request.get("slot") {
            None | Some(Value::Null) => None,
            Some(n) => {
                let slot = n
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or("invalid context slot")?;
                if slot >= plan.context.len() {
                    return Err("invalid context slot");
                }
                Some(slot)
            }
        };
        let prefix_filter = match request.get("prefix") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= SEARCH_PREFIX_BYTES_MAX
                            && !s.chars().any(char::is_control)
                    })
                    .ok_or("invalid search query")?;
                Some(s.to_owned())
            }
        };
        let skip = match request.get("skip") {
            None | Some(Value::Null) => 0usize,
            Some(n) => n
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .filter(|&v| v <= SEARCH_SKIP_MAX)
                .ok_or("invalid search query")?,
        };

        Ok(Self {
            query: query.to_owned(),
            ignore_case,
            slot_filter,
            prefix_filter,
            skip,
        })
    }
}

pub(super) fn search_context(
    request: &Value,
    plan: &Plan,
    snapshot: &Snapshot,
    searched: &mut BTreeSet<SearchKey>,
) -> Result<Value, &'static str> {
    let key = SearchKey::parse(request, plan)?;
    if !searched.insert(key.clone()) {
        return Err("repeated search");
    }
    let needle = if key.ignore_case {
        key.query.to_lowercase()
    } else {
        key.query.clone()
    };
    let mut found = scan(&key, &[vec![needle.clone()]], plan, snapshot);
    let parts = parts(&needle);
    if found.seen == 0 && !parts.is_empty() {
        found = scan(&key, &parts, plan, snapshot);
    }
    let Found {
        hits, truncated, ..
    } = found;
    assert!(hits.len() <= SEARCH_HITS_MAX);
    assert!(!truncated || hits.len() == SEARCH_HITS_MAX);
    let mut out = json!({"query": key.query, "hits": hits, "truncated": truncated});
    if truncated {
        out["next_skip"] = json!(key.skip + hits.len());
    }
    Ok(out)
}

fn parts(needle: &str) -> Vec<Vec<String>> {
    assert!(!needle.is_empty());
    let choices = if needle.contains("||") {
        vec![needle]
    } else {
        needle.split('|').collect()
    };
    let parts: Vec<Vec<String>> = choices
        .into_iter()
        .map(|choice| choice.split(".*").map(unescaped).collect())
        .filter(|words: &Vec<String>| words.iter().any(|word| !word.trim().is_empty()))
        .collect();
    assert!(parts.len() <= needle.len());
    if parts == [[needle]] {
        Vec::new()
    } else {
        parts
    }
}

fn unescaped(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        let next = letters.next_if(|next| letter == '\\' && next.is_ascii_punctuation());
        plain.push(next.unwrap_or(letter));
    }
    assert!(plain.len() <= text.len());
    assert_eq!(plain.is_empty(), text.is_empty());
    plain
}

#[derive(Default)]
struct Found {
    hits: Vec<Value>,
    seen: usize,
    truncated: bool,
}

fn scan(key: &SearchKey, needles: &[Vec<String>], plan: &Plan, snapshot: &Snapshot) -> Found {
    assert!(key.skip <= SEARCH_SKIP_MAX);
    assert!(!needles.is_empty());
    let mut found = Found::default();
    let iter: Box<dyn Iterator<Item = (usize, &String)>> = match key.slot_filter {
        Some(s) => Box::new(plan.context.get(s).into_iter().map(move |p| (s, p))),
        None => Box::new(plan.context.iter().enumerate().take(SEARCH_FILES_MAX)),
    };
    for (slot, path) in iter {
        if let Some(prefix) = &key.prefix_filter
            && !path.starts_with(prefix.as_str())
        {
            continue;
        }
        let Ok(file) = read_source(snapshot, path) else {
            continue;
        };
        if matches_in_file(
            &mut found.hits,
            &mut found.seen,
            &SearchFile {
                slot,
                path,
                file: &file,
                needles,
                ignore_case: key.ignore_case,
                skip: key.skip,
            },
        ) {
            found.truncated = true;
            break;
        }
    }
    assert!(found.seen >= found.hits.len());
    found
}

struct SearchFile<'a> {
    slot: usize,
    path: &'a str,
    file: &'a str,
    needles: &'a [Vec<String>],
    ignore_case: bool,
    skip: usize,
}

fn matches_in_file(
    hits: &mut Vec<Value>,
    seen_matches: &mut usize,
    input: &SearchFile<'_>,
) -> bool {
    let SearchFile {
        slot,
        path,
        file,
        needles,
        ignore_case,
        skip,
    } = *input;
    assert!(needles.iter().all(|words| !words.is_empty()));
    assert!(hits.len() <= SEARCH_HITS_MAX);
    let mut offset = 0usize;
    for (line_idx, line) in file.split_inclusive('\n').enumerate() {
        let lowered = ignore_case.then(|| line.to_lowercase());
        let text = lowered.as_deref().unwrap_or(line);
        let matched = needles.iter().any(|words| {
            let mut words = words.iter();
            let rest = words.try_fold(text, |rest, word| Some(rest.split_once(word.as_str())?.1));
            rest.is_some()
        });
        if matched {
            if *seen_matches < skip {
                *seen_matches += 1;
                offset += line.len();
                continue;
            }
            if hits.len() >= SEARCH_HITS_MAX {
                return true;
            }
            *seen_matches += 1;
            let preview: String = line
                .trim_end_matches(['\r', '\n'])
                .chars()
                .take(SEARCH_LINE_CHARS_MAX)
                .collect();
            hits.push(json!({
                "slot": slot,
                "path": path,
                "byte_offset": offset,
                "line": line_idx + 1,
                "preview": preview,
            }));
        }
        offset += line.len();
    }

    assert_eq!(offset, file.len());
    false
}

pub(super) fn run_tool_call(
    name: &str,
    args_str: &str,
    plan: &Plan,
    snapshot: &Snapshot,
    read: &mut std::collections::BTreeSet<(usize, usize)>,
    searched: &mut std::collections::BTreeSet<SearchKey>,
) -> Result<Value, &'static str> {
    let args: Value = serde_json::from_str(args_str)
        .ok()
        .filter(Value::is_object)
        .ok_or("invalid tool arguments")?;
    match name {
        "read_page" => {
            if args.get("read").is_some() {
                read_page(&args, plan, snapshot, read)
            } else if let Some(slot) = args.get("slot") {
                let mut mapped = args.clone();
                if let Some(obj) = mapped.as_object_mut() {
                    obj.insert("read".into(), slot.clone());
                }
                read_page(&mapped, plan, snapshot, read)
            } else {
                read_page(&args, plan, snapshot, read)
            }
        }
        "search_code" => {
            if args.get("search").is_some() {
                search_context(&args, plan, snapshot, searched)
            } else if let Some(q) = args.get("query") {
                let mut mapped = args.clone();
                if let Some(obj) = mapped.as_object_mut() {
                    obj.insert("search".into(), q.clone());
                }
                search_context(&mapped, plan, snapshot, searched)
            } else {
                search_context(&args, plan, snapshot, searched)
            }
        }
        _ => Err("unknown tool"),
    }
}
