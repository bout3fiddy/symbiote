#![forbid(unsafe_code)]

use std::collections::BTreeSet;

const OPERATORS: &[(&str, &str)] = &[
    (" === ", " !== "),
    (" !== ", " === "),
    (" == ", " != "),
    (" != ", " == "),
    (" <= ", " < "),
    (" >= ", " > "),
    (" < ", " <= "),
    (" > ", " >= "),
    (" && ", " || "),
    (" || ", " && "),
    ("Math.min(", "Math.max("),
    ("Math.max(", "Math.min("),
    ("min(", "max("),
    ("max(", "min("),
];

fn skippable_line(trimmed: &str) -> bool {
    trimmed.is_empty()
        || trimmed.starts_with("import ")
        || trimmed.starts_with("export type ")
        || trimmed.starts_with("from ")
        || trimmed.starts_with("use ")
        || trimmed.starts_with("package ")
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
}

pub fn added_line_mutants(original: &str, patched: &str, max_mutants: usize) -> Vec<String> {
    if max_mutants == 0 || original == patched {
        return vec![];
    }
    for &(from, to) in OPERATORS {
        assert_ne!(from, to);
        assert!(!from.is_empty());
        assert!(!from.contains('\n'));
        assert!(OPERATORS.contains(&(to, from)), "irreversible mutation");
    }
    let orig_lines: BTreeSet<&str> = original.lines().map(str::trim).collect();
    let lines: Vec<&str> = patched.split_inclusive('\n').collect();
    let mut seen = BTreeSet::new();
    seen.insert(original.to_owned());
    seen.insert(patched.to_owned());
    let mut out = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if out.len() >= max_mutants {
            break;
        }
        let trimmed = line.trim();
        if orig_lines.contains(trimmed) || skippable_line(trimmed) {
            continue;
        }
        for &(from, to) in OPERATORS {
            if out.len() >= max_mutants {
                break;
            }
            if !line.contains(from) {
                continue;
            }
            let replaced = line.replacen(from, to, 1);
            assert_eq!(replaced.len() + from.len(), line.len() + to.len());
            let mut mutated = String::with_capacity(patched.len() + 8);
            for (i, part) in lines.iter().enumerate() {
                if i == idx {
                    mutated.push_str(&replaced);
                } else {
                    mutated.push_str(part);
                }
            }
            assert_eq!(mutated.len() + line.len(), patched.len() + replaced.len());
            if seen.insert(mutated.clone()) {
                out.push(mutated);
                break;
            }
        }
    }
    assert!(out.len() <= max_mutants);
    assert_eq!(seen.len(), out.len() + 2);
    out
}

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
