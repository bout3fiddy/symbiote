use serde::{Deserialize, Serialize};
use symbiote_core::is_strictly_additive;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overruled {
    pub path: String,
    pub name: String,
    pub text: String,
}

fn is_whole(text: &str) -> bool {
    assert!(!text.is_empty());
    let count = |marks: &[char]| text.matches(marks).count();
    let is_even = |mark: &&str| text.matches(*mark).count().is_multiple_of(2);
    let is_quoted = ["`", "\"", "'''"].iter().all(is_even);
    let is_noted = text.matches("/*").count() == text.matches("*/").count();
    is_quoted && is_noted && count(&['(', '[', '{']) == count(&[')', ']', '}'])
}

pub fn test_text<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let ways = ["'N'", "\"N\"", "`N`", " N("].map(|way| way.replace('N', name));
    let found = ways.iter().flat_map(|way| source.match_indices(&**way));
    let [(at, _)] = found.collect::<Vec<_>>()[..] else {
        return None;
    };
    let start = source[..at].rfind('\n').map_or(0, |end| end + 1);
    let (above, source) = source.split_at(start);
    let head = source[..at - start].trim_start();
    let is_noted = above
        .rfind("/*")
        .is_some_and(|open| !above[open + 2..].contains("*/"));
    let is_even = |mark: &str| above.matches(mark).count().is_multiple_of(2);
    let is_code = !is_noted && ["`", "\"\"\"", "'''"].into_iter().all(is_even);
    let above = above.trim_end().rsplit('\n').next()?.trim();
    let is_test = match head {
        "test(" | "it(" | "test " => true,
        "def" | "async def" => name.starts_with("test"),
        "func" => name.starts_with("Test"),
        "fn" | "async fn" => above.starts_with("#[") && above.ends_with("test]"),
        _ => false,
    };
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
    let [from, to] = [['{', '}'], ['(', ')']][usize::from(head.ends_with('('))];
    let mut open = 0;
    let closes = text.chars().filter(|mark| {
        open += i32::from(*mark == from) - i32::from(*mark == to);
        *mark == to && open == 0
    });
    let is_ended = match by_depth {
        true => text.contains('\n'),
        false => closes.count() == 1 && text.trim_end_matches(';').ends_with(to),
    };
    let bare = text.replacen(name, "", 1);
    let mut own = bare.lines().filter(|line| deep(line) == deep(first));
    let is_alone = own.all(|line| !line.trim_end_matches(';').contains(';'));
    let next = lines.find(|line| !line.trim().is_empty());
    assert!(text.contains(name));
    assert!(text.len() <= end && source.starts_with(text));
    let is_whole = is_ended && is_alone && is_whole(text) && !next.is_some_and(is_inside);
    (is_test && is_code && is_whole).then_some(text)
}

pub fn keeps_tests(
    path: &str,
    (before, after): (&str, &str),
    tests: &[Overruled],
    is_open: bool,
) -> bool {
    assert_ne!(before, after);
    assert!(!path.is_empty());
    let mut due = before.to_owned();
    for test in tests.iter().filter(|test| test.path == path) {
        assert!(test.text.contains(&test.name));
        if let Some(text) = test_text(after, &test.name) {
            due = due.replacen(&test.text, text, 1);
        }
    }
    due == after || is_open && is_strictly_additive(&due, after)
}
