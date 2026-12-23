#![forbid(unsafe_code)]

use std::collections::BTreeSet;

fn is_keyword(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "const"
            | "return"
            | "function"
            | "async"
            | "await"
            | "import"
            | "export"
            | "from"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "this"
            | "self"
            | "none"
            | "some"
            | "match"
            | "else"
            | "while"
            | "break"
            | "continue"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "type"
            | "interface"
            | "class"
            | "public"
            | "private"
            | "string"
            | "number"
            | "boolean"
            | "void"
            | "error"
            | "result"
            | "option"
            | "assert"
            | "expect"
            | "test"
            | "throw"
            | "catch"
            | "finally"
            | "default"
            | "case"
            | "switch"
            | "typeof"
            | "readonly"
            | "static"
            | "crate"
            | "super"
            | "where"
            | "defer"
            | "range"
    )
}

pub fn extract_diff_symbols(original: &str, patched: &str, max_symbols: usize) -> Vec<String> {
    if max_symbols == 0 || original == patched {
        return vec![];
    }
    let orig_set: BTreeSet<&str> = original.lines().map(str::trim).collect();
    let patch_set: BTreeSet<&str> = patched.lines().map(str::trim).collect();
    let mut ranked: Vec<(bool, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for line in original
        .lines()
        .filter(|l| !patch_set.contains(l.trim()))
        .chain(patched.lines().filter(|l| !orig_set.contains(l.trim())))
    {
        let mut current = String::new();
        for ch in line.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                current.push(ch);
            } else {
                if (4..=40).contains(&current.len())
                    && current
                        .as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                    && !is_keyword(&current)
                    && seen.insert(current.clone())
                {
                    let distinctive = current.contains('_')
                        || (current.chars().any(char::is_lowercase)
                            && current.chars().any(char::is_uppercase));
                    ranked.push((!distinctive, current.clone()));
                }
                current.clear();
            }
        }
    }
    assert_eq!(ranked.len(), seen.len());
    ranked.sort();
    let symbols: Vec<_> = ranked
        .into_iter()
        .take(max_symbols)
        .map(|(_, symbol)| symbol)
        .collect();
    assert_eq!(symbols.len(), seen.len().min(max_symbols));
    assert!(symbols.iter().all(|symbol| symbol.is_ascii()));
    symbols
}

pub fn normalized_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    assert!(out.len() <= text.len().saturating_add(1));
    assert!(out.is_empty() || out.ends_with('\n'));
    out
}
