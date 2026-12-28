use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use symbiote_engine::{Repo, bounded};

const FILE: &str = "ideas.json";
const FILE_BYTES_MAX: usize = 1024 * 1024;
const IDEAS_MAX: usize = 500;
const WORDS_MAX: usize = 400;
const _: () = {
    assert!(IDEAS_MAX > 0);
    assert!(IDEAS_MAX * WORDS_MAX < FILE_BYTES_MAX);
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Working,
    Next,
    Live,
    Later,
    Dropped,
}

#[derive(Deserialize, Serialize)]
struct Idea {
    id: String,
    idea: String,
    from: String,
    state: State,
    since: String,
    #[serde(default)]
    why: Option<String>,
}

#[derive(Deserialize)]
struct Ideas {
    updated_ms: u64,
    ideas: Vec<Idea>,
}

pub fn ideas(repo: &Repo) -> Result<Value> {
    assert!(repo.state_dir.is_absolute());
    let file = repo.state_dir.join(FILE);
    if !file.try_exists()? {
        return Ok(Value::Null);
    }
    let kept: Ideas = serde_json::from_slice(&bounded(&file, FILE_BYTES_MAX)?)?;
    let is_short = |text: &str| text.chars().count() <= WORDS_MAX;
    let is_fine = |each: &Idea| {
        let words = [&each.id, &each.idea, &each.from, &each.since];
        let is_said = words.iter().all(|text| !text.is_empty() && is_short(text));
        is_said && each.why.as_deref().is_none_or(is_short)
    };
    ensure!(kept.ideas.len() <= IDEAS_MAX, "too many ideas");
    ensure!(kept.ideas.iter().all(is_fine), "an idea without words");
    assert!(kept.ideas.len() <= IDEAS_MAX);
    Ok(json!({"updated_ms": kept.updated_ms, "ideas": kept.ideas}))
}
