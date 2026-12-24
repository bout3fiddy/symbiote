use crate::Severity;
use serde::{Deserialize, Serialize};

pub const BEHAVIOURS_MAX: usize = 12;
pub const INVARIANTS_MAX: usize = 24;
pub const PLACES_MAX: usize = 12;
pub const SENTENCE_CHARS_MAX: usize = 300;
pub const HOW_CHARS_MAX: usize = 1500;
const _: () = {
    assert!(BEHAVIOURS_MAX <= INVARIANTS_MAX);
    assert!(PLACES_MAX > 0);
    assert!(SENTENCE_CHARS_MAX < HOW_CHARS_MAX);
};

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

fn letters(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

pub fn says(text: &str, quote: &str) -> bool {
    let quote = letters(quote);
    !quote.is_empty() && letters(text).contains(&quote)
}

pub fn names(text: &str, name: &str) -> bool {
    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
    !name.is_empty() && words.any(|word| word == name)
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
            return Err("quote is not in text: copy one unbroken passage word for word".into());
        }
        assert!(words.chars().count() <= SENTENCE_CHARS_MAX);
        Ok(Self { words, quote })
    }
}

impl Invariant {
    pub fn checked(self, text: &str) -> Result<Self, String> {
        let words = sentence(&self.words).map_err(|why| format!("words {why}"))?;
        let formula = self.formula.filter(|name| !name.trim().is_empty());
        if let Some(name) = formula.as_ref().filter(|name| !names(text, name)) {
            return Err(format!(
                "formula {name:.80} is no name in text, copy it or use null"
            ));
        }
        assert!(words.chars().count() <= SENTENCE_CHARS_MAX);
        Ok(Self {
            words,
            formula,
            ..self
        })
    }
}

impl Place {
    pub fn checked(self, is_known: impl Fn(&str) -> bool) -> Result<Self, String> {
        let path = self.path.trim().trim_start_matches("./").to_owned();
        if !is_known(&path) {
            return Err(format!("{path:.200} is no file in catalog"));
        }
        let why = brief(&self.why, SENTENCE_CHARS_MAX);
        let why = why.map_err(|why| format!("why of {path:.200} {why}"))?;
        assert!(!path.is_empty());
        Ok(Self { path, why })
    }
}
