use crate::is_strictly_additive;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overruled {
    pub path: String,
    pub name: String,
    pub text: String,
}

pub fn test_text<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let ways = ["'N'", "\"N\"", "`N`", " N("].map(|way| way.replace('N', name));
    let found = ways.iter().flat_map(|way| source.match_indices(&**way));
    let [(at, _)] = found.collect::<Vec<_>>()[..] else {
        return None;
    };
    let start = source[..at].rfind('\n').map_or(0, |end| end + 1);
    let deep = |line: &str| line.len() - line.trim_start().len();
    let mut lines = source[start..].split_inclusive('\n').peekable();
    let first = lines.next()?;
    let is_inside = |line: &&str| line.trim().is_empty() || deep(line) > deep(first);
    let mut end = start + first.len();
    while let Some(line) = lines.next_if(is_inside) {
        end += line.len();
    }
    let closes = |line: &&str| line.trim_start().starts_with(['}', ')', ']']);
    let last = lines.next_if(|line| deep(line) == deep(first) && closes(line));
    let text = source[start..end + last.map_or(0, str::len)].trim_end();
    assert!(text.contains(name));
    let is_whole = text.contains('\n') || text.ends_with(['}', ')', ';']);
    is_whole.then_some(text)
}

pub fn keeps_tests(path: &str, (before, after): (&str, &str), tests: &[Overruled]) -> bool {
    assert_ne!(before, after);
    let mut due = before.to_owned();
    for test in tests.iter().filter(|test| test.path == path) {
        assert!(test.text.contains(&test.name));
        if let Some(text) = test_text(after, &test.name) {
            due = due.replacen(&test.text, text, 1);
        }
    }
    due == after || is_strictly_additive(&due, after)
}
