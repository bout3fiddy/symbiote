use crate::{Severity, clipped};
use serde::{Deserialize, Serialize};

pub const BEHAVIOURS_MAX: usize = 12;
pub const INVARIANTS_MAX: usize = 24;
pub const PLACES_MAX: usize = 12;
pub const SENTENCE_CHARS_MAX: usize = 300;
const QUOTE_CHARS_MIN: usize = 20;
const DEFINITION_BYTES_MAX: usize = 4 * 1024;
pub const HOW_CHARS_MAX: usize = 1500;
const _: () = {
    assert!(BEHAVIOURS_MAX <= INVARIANTS_MAX);
    assert!(PLACES_MAX > 0);
    assert!(SENTENCE_CHARS_MAX < HOW_CHARS_MAX);
    assert!(QUOTE_CHARS_MIN < SENTENCE_CHARS_MAX);
};
const CHECKS: [&str; 4] = ["INVARIANT", "INVARIANTS", "PROPERTY", "PROPERTIES"];
const SETTINGS: [&str; 14] = [
    "CONSTANT",
    "CONSTANTS",
    "SPECIFICATION",
    "INIT",
    "NEXT",
    "SYMMETRY",
    "VIEW",
    "ALIAS",
    "CONSTRAINT",
    "CONSTRAINTS",
    "ACTION_CONSTRAINT",
    "ACTION_CONSTRAINTS",
    "CHECK_DEADLOCK",
    "POSTCONDITION",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Behaviour {
    pub words: String,
    pub quote: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Invariant {
    pub words: String,
    #[serde(default)]
    pub formula: Option<String>,
    pub harm: Severity,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub path: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Places {
    pub how: String,
    pub files: Vec<Place>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Behaviour(Behaviour),
    Invariant(Invariant),
    Files(Places),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub name: String,
    pub why: String,
}

pub fn plain(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    let plain = words.join(" ").to_lowercase();
    assert!(!plain.contains(['\n', '\t']));
    assert!(!plain.ends_with(' '));
    plain
}

pub fn says(text: &str, quote: &str) -> bool {
    let bare = |text: &str| plain(&text.replace(['*', '`'], ""));
    let quote = bare(quote);
    !quote.is_empty() && bare(text).contains(&quote)
}

pub fn is_same(one: &str, other: &str) -> bool {
    plain(one) == plain(other)
}

pub fn checked_names(configuration: &str) -> Vec<String> {
    let (mut code, mut rest) = (String::new(), configuration);
    while let Some((before, comment)) = rest.split_once("(*") {
        code = code + before + " ";
        rest = comment.split_once("*)").map_or("", |(_, after)| after);
        assert!(rest.len() < configuration.len());
    }
    code += rest;
    let lines = code.lines();
    let lines = lines.map(|line| line.split_once("\\*").map_or(line, |(line, _)| line));
    let (mut is_check, mut names) = (false, vec![]);
    for word in lines.flat_map(str::split_whitespace) {
        if CHECKS.contains(&word) || SETTINGS.contains(&word) {
            is_check = CHECKS.contains(&word);
        } else if is_check && !names.iter().any(|name| name == word) {
            names.push(word.to_owned());
        }
    }
    assert!(names.iter().all(|name| !name.is_empty()));
    names
}

pub fn definition(module: &str, name: &str) -> String {
    assert!(!name.is_empty());
    let is_first = |line: &&str| {
        let rest = line.strip_prefix(name).map(str::trim_start);
        rest.is_some_and(|rest| rest.starts_with("=="))
    };
    let mut lines = module.lines().skip_while(|line| !is_first(line));
    let first = lines.next();
    let more = lines.take_while(|line| line.is_empty() || line.starts_with(char::is_whitespace));
    let text = first.into_iter().chain(more).collect::<Vec<_>>().join("\n");
    let text = clipped(text.trim_end(), DEFINITION_BYTES_MAX);
    assert!(text.is_empty() || text.starts_with(name));
    text.to_owned()
}

pub fn brief(text: &str, chars_max: usize) -> Result<String, String> {
    assert!(chars_max > 0);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = text.chars().count();
    if count == 0 || count > chars_max {
        return Err(format!(
            "has {count} characters, 1 to {chars_max} are allowed"
        ));
    }
    assert!(!text.chars().any(|c| c.is_whitespace() && c != ' '));
    Ok(text)
}

pub fn sentence(text: &str) -> Result<String, String> {
    let text = brief(text, SENTENCE_CHARS_MAX)?;
    if text.contains(['`', '_']) {
        return Err("names something from the code, say it in plain words".into());
    }
    let words: Vec<_> = text.split(' ').collect();
    let is_end =
        |two: &[&str]| two[0].ends_with(['.', '!', '?']) && two[1].starts_with(char::is_uppercase);
    if words.windows(2).any(is_end) {
        return Err("holds more than one sentence, write one".into());
    }
    assert!(!words.is_empty());
    Ok(text)
}

impl Behaviour {
    pub fn checked(self, text: &str) -> Result<Self, String> {
        let words = sentence(&self.words).map_err(|why| format!("words {why}"))?;
        let quote = brief(&self.quote, SENTENCE_CHARS_MAX).map_err(|why| format!("quote {why}"))?;
        if !says(text, &quote) {
            return Err("quote is not in text: copy one unbroken passage, signs included".into());
        }
        let is_whole = says(&quote, text);
        if !is_whole && quote.chars().count() < QUOTE_CHARS_MIN {
            return Err(format!("quote has less than {QUOTE_CHARS_MIN} characters"));
        }
        assert!(words.chars().count() <= SENTENCE_CHARS_MAX);
        assert!(quote.chars().count() <= SENTENCE_CHARS_MAX);
        Ok(Self { words, quote })
    }
}

impl Invariant {
    pub fn checked(self, checks: &[String]) -> Result<Self, String> {
        let words = sentence(&self.words).map_err(|why| format!("words {why}"))?;
        let formula = self.formula.filter(|name| !name.trim().is_empty());
        if formula.is_none() && !checks.is_empty() {
            return Err("has no formula: copy the name from request.checks".into());
        }
        if let Some(name) = formula.as_ref().filter(|name| !checks.contains(name)) {
            return Err(format!(
                "formula {name:.80} is not in request.checks, copy one of them"
            ));
        }
        assert!(words.chars().count() <= SENTENCE_CHARS_MAX);
        assert!(formula.as_ref().is_none_or(|name| checks.contains(name)));
        Ok(Self {
            words,
            formula,
            ..self
        })
    }
}

impl Skipped {
    pub fn checked(self, checks: &[String]) -> Result<Self, String> {
        if !checks.contains(&self.name) {
            return Err(format!("{:.80} is not in request.checks", self.name));
        }
        let why = brief(&self.why, SENTENCE_CHARS_MAX);
        let why = why.map_err(|why| format!("why of {} {why}", self.name))?;
        let why = why.trim_end_matches('.').to_owned();
        assert!(checks.contains(&self.name));
        assert!(!why.contains('\n'));
        Ok(Self { why, ..self })
    }
}

impl Place {
    pub fn checked(self, is_known: impl Fn(&str) -> bool) -> Result<Self, String> {
        let path = self.path.trim().trim_start_matches("./").to_owned();
        if !is_known(&path) {
            return Err(format!(
                "{path:.200} is no production code in catalog that can be repaired here"
            ));
        }
        let why = brief(&self.why, SENTENCE_CHARS_MAX);
        let why = why.map_err(|why| format!("why of {path:.200} {why}"))?;
        assert!(!path.starts_with("./"));
        assert!(!why.is_empty());
        Ok(Self { path, why })
    }
}
