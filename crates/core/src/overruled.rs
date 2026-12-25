use crate::is_strictly_additive;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overruled {
    pub path: String,
    pub name: String,
    pub text: String,
}

fn is_whole(text: &str) -> bool {
    let count = |marks: &[char]| text.matches(marks).count();
    let is_even = |mark: &&str| text.matches(*mark).count().is_multiple_of(2);
    let is_quoted = ["`", "\"", "'''"].iter().all(is_even);
    let is_noted = text.matches("/*").count() == text.matches("*/").count();
    is_quoted && is_noted && count(&['(', '[', '{']) == count(&[')', ']', '}'])
}

pub fn test_text<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let ways = ["'N'", "\"N\"", "`N`", " N("].map(|way| way.replace('N', name));
    let found = ways.iter().flat_map(|way| source.match_indices(&**way));
    let [(at, way)] = found.collect::<Vec<_>>()[..] else {
        return None;
    };
    let source = &source[source[..at].rfind('\n').map_or(0, |end| end + 1)..];
    let deep = |line: &str| line.len() - line.trim_start().len();
    let first = source.lines().next()?;
    let is_inside = |line: &str| line.trim().is_empty() || deep(line) > deep(first);
    let by_depth = first.trim_end().ends_with(':');
    let is_end = |line: &str| !by_depth && line.trim_start().starts_with(['}', ')', ']']);
    let is_part = |line: &str| is_inside(line) || is_end(line) && deep(line) == deep(first);
    let mut lines = source.split_inclusive('\n').peekable();
    let mut end = lines.next()?.len();
    let is_open = |end: usize| by_depth || !is_whole(&source[..end]);
    while let Some(line) = lines.next_if(|line| is_open(end) && is_part(line)) {
        end += line.len();
    }
    let text = source[..end].trim_end();
    let is_ended = match way.strip_prefix(' ') {
        Some(_) if by_depth => text.contains('\n'),
        Some(_) => text.ends_with('}'),
        None => text.ends_with(['}', ')', ';']),
    };
    let next = lines.find(|line| !line.trim().is_empty());
    assert!(text.contains(name));
    (is_ended && is_whole(text) && !next.is_some_and(is_inside)).then_some(text)
}

pub fn keeps_tests(
    path: &str,
    (before, after): (&str, &str),
    tests: &[Overruled],
    is_open: bool,
) -> bool {
    assert_ne!(before, after);
    let mut due = before.to_owned();
    for test in tests.iter().filter(|test| test.path == path) {
        assert!(test.text.contains(&test.name));
        if let Some(text) = test_text(after, &test.name) {
            due = due.replacen(&test.text, text, 1);
        }
    }
    due == after || is_open && is_strictly_additive(&due, after)
}
