use crate::{Severity, clipped};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const BEHAVIOURS_MAX: usize = 12;
pub const INVARIANTS_MAX: usize = 24;
pub const PLACES_MAX: usize = 12;
pub const STARTS_MAX: usize = 8;
pub const ACTION_CHARS_MAX: usize = 60;
pub const WAYS_MAX: usize = 8;
const SPANS_MAX: usize = 12;
pub const SENTENCE_CHARS_MAX: usize = 300;
pub const NAME_CHARS_MAX: usize = 40;
const QUOTE_CHARS_MIN: usize = 20;
const DEFINITION_BYTES_MAX: usize = 4 * 1024;
const GAP: &str = "\n\n";
pub const HOW_CHARS_MAX: usize = 2000;
const _: () = {
    assert!(BEHAVIOURS_MAX <= INVARIANTS_MAX);
    assert!(PLACES_MAX > 0);
    assert!(STARTS_MAX <= PLACES_MAX);
    assert!(ACTION_CHARS_MAX < SENTENCE_CHARS_MAX);
    assert!(WAYS_MAX <= INVARIANTS_MAX);
    assert!(SPANS_MAX > 1);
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
    #[serde(default)]
    pub quote: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starts: Vec<Said>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub source: String,
    pub words: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewBook {
    pub name: String,
    pub words: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Filing {
    #[serde(default)]
    pub covered_by: Option<u64>,
    #[serde(default)]
    pub book: Option<u64>,
    #[serde(default)]
    pub new_book: Option<NewBook>,
    #[serde(default)]
    pub wide: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hint {
    pub event: String,
    pub leaves_open: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Invariant {
    pub words: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Hint>,
    #[serde(default)]
    pub formula: Option<String>,
    pub harm: Severity,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub security: bool,
    #[serde(default)]
    pub spans: BTreeSet<u64>,
    #[serde(flatten)]
    pub filing: Filing,
    #[serde(default)]
    pub name: Option<String>,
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
    Filed(Filing),
    Wrong(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub name: String,
    pub why: Reason,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Types,
}

pub fn squeezed(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    let squeezed = words.join(" ");
    assert!(!squeezed.contains(['\n', '\t']));
    assert!(!squeezed.ends_with(' '));
    squeezed
}

pub fn plain(text: &str) -> String {
    squeezed(text).to_lowercase()
}

pub fn says(text: &str, quote: &str) -> bool {
    let bare = |text: &str| plain(&text.replace("\\*", "").replace(['*', '`'], ""));
    let quote = bare(quote);
    !quote.is_empty() && bare(text).contains(&quote)
}

pub fn settled(definition: &str) -> String {
    let parts = definition.split('"').enumerate();
    let parts = parts.map(|(at, part)| match at % 2 {
        0 => squeezed(part),
        _ => part.to_owned(),
    });
    let settled = parts.collect::<Vec<_>>().join("\"");
    assert!(settled.len() <= definition.len());
    assert_eq!(
        settled.matches('"').count(),
        definition.matches('"').count()
    );
    settled
}

pub fn is_defined(module: &str, name: &str, earlier: &str) -> bool {
    let now = definition(module, name);
    assert!(!name.is_empty());
    assert!(now.is_empty() || now.starts_with(name));
    settled(&now) == settled(earlier)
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
    let words = |text| str::split(text, |c: char| !c.is_alphanumeric() && c != '_');
    let mut parts = BTreeMap::<&str, Vec<&str>>::new();
    let mut open = "";
    for line in module.lines().filter(|line| !line.trim().is_empty()) {
        if !line.starts_with(char::is_whitespace) {
            let first = words(line).next().unwrap_or_default();
            let is_new = line.contains("==") && !parts.contains_key(first);
            open = if is_new { first } else { "" };
        }
        if !open.is_empty() {
            parts.entry(open).or_default().push(line);
        }
    }
    let mut used = vec![name];
    let mut at = 0;
    while let Some(part) = used.get(at).and_then(|name| parts.get(name)) {
        let named = part.iter().flat_map(|line| words(line));
        for word in named.filter(|word| parts.contains_key(word)) {
            if !used.contains(&word) {
                used.push(word);
            }
        }
        at += 1;
    }
    assert!(!name.is_empty());
    assert!(at == used.len() || at == 0);
    let parts = used[..at].iter().map(|name| parts[name].join("\n"));
    clipped(&parts.collect::<Vec<_>>().join(GAP), DEFINITION_BYTES_MAX).to_owned()
}

pub fn brief(text: &str, chars_max: usize) -> Result<String, String> {
    assert!(chars_max > 0);
    let text = squeezed(text);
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
        let starts = vec![];
        Ok(Self {
            words,
            quote,
            starts,
        })
    }

    pub fn started(self, mut is_line: impl FnMut(&Said) -> bool) -> Result<Self, String> {
        let words = sentence(&self.words).and_then(|words| brief(&words, ACTION_CHARS_MAX));
        let words = words.map_err(|why| format!("words {why}"))?;
        let count = self.starts.len();
        if !(1..=STARTS_MAX).contains(&count) {
            return Err(format!(
                "starts has {count} entries, 1 to {STARTS_MAX} are allowed"
            ));
        }
        let mut is_code =
            |said: &Said| brief(&said.words, SENTENCE_CHARS_MAX).is_ok() && is_line(said);
        if let Some(said) = self.starts.iter().find(|said| !is_code(said)) {
            let (source, line) = (&said.source, &said.words);
            return Err(format!(
                "starts has {line:.80} in {source:.80}: copy a whole line of at most \
                    {SENTENCE_CHARS_MAX} characters from a \
                    source file that is no test, and give it to one action only"
            ));
        }
        assert!(!words.is_empty());
        assert!(words.chars().count() <= ACTION_CHARS_MAX);
        let quote = String::new();
        Ok(Self {
            words,
            quote,
            ..self
        })
    }
}

impl NewBook {
    fn checked(self) -> Option<Self> {
        let words = sentence(&self.words).ok()?;
        let name = self.name.trim().trim_end_matches('.');
        let name = brief(name, NAME_CHARS_MAX).ok()?;
        assert!(!name.is_empty());
        assert!(words.chars().count() <= SENTENCE_CHARS_MAX);
        Some(Self { name, words })
    }
}

impl Filing {
    pub fn checked(
        self,
        is_rule: impl Fn(u64) -> bool,
        is_book: impl Fn(u64) -> bool,
    ) -> Option<Self> {
        let covered_by = self.covered_by.filter(|rule| is_rule(*rule));
        let book = self.book.filter(|book| is_book(*book));
        let book = book.filter(|_| covered_by.is_none());
        let is_loose = covered_by.is_none() && book.is_none();
        let new_book = self.new_book.filter(|_| is_loose);
        let new_book = new_book.and_then(NewBook::checked);
        let wide = self.wide.and_then(|words| sentence(&words).ok());
        assert!(covered_by.is_none() || book.is_none());
        assert!(is_loose || new_book.is_none());
        let filed = Self {
            covered_by,
            book,
            new_book,
            wide,
        };
        (filed != Self::default()).then_some(filed)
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
            hint: None,
            ..self
        })
    }

    pub fn spanning<'a>(self, source: impl Fn(u64) -> Option<&'a str>) -> Result<Self, String> {
        let rule = self.checked(&[])?;
        let named = rule.spans.iter().map(|number| {
            source(*number).ok_or_else(|| format!("spans has {number}, no number in text"))
        });
        let sources = named.collect::<Result<BTreeSet<_>, _>>()?;
        if sources.len() < 2 {
            return Err("spans needs sentences from two documents, or it is no wide rule".into());
        }
        if rule.spans.len() > SPANS_MAX {
            return Err(format!("spans has more than {SPANS_MAX} numbers"));
        }
        assert!(rule.formula.is_none());
        assert!(sources.len() <= rule.spans.len());
        let name = rule.name.as_deref().unwrap_or_default();
        let name = name.trim().trim_end_matches('.');
        let name = brief(name, NAME_CHARS_MAX).ok();
        Ok(Self {
            filing: Filing::default(),
            name,
            ..rule
        })
    }
}

impl Skipped {
    pub fn checked(self, checks: &[String]) -> Result<Self, String> {
        if !checks.contains(&self.name) {
            return Err(format!("{:.80} is not in request.checks", self.name));
        }
        assert!(checks.contains(&self.name));
        assert!(!self.name.is_empty());
        Ok(self)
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
