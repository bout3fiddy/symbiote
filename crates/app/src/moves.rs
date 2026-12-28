use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use symbiote_engine::Repo;

const MOVES_MAX: usize = 24;
const TALKS_MAX: usize = 256;
const COMMAND_CHARS_MAX: usize = 1600;
const FRESH: Duration = Duration::from_secs(2);
const MARKS: &str = "SELECT json_array(run, who, step || ':' || octet_length(record)) FROM talk
    WHERE run IN (SELECT value FROM json_each(?1)) ORDER BY rowid LIMIT 256";
const TALK: &str = "SELECT json_object('messages', record -> '$.messages',
    'waiting', record -> '$.reply.calls') FROM talk WHERE run = ?1 AND who = ?2";
const _: () = {
    assert!(MOVES_MAX > 8);
    assert!(TALKS_MAX > MOVES_MAX);
    assert!(COMMAND_CHARS_MAX > 80);
};

#[derive(Serialize)]
struct Move {
    nr: usize,
    command: String,
    code: Option<i64>,
    is_done: bool,
}

#[derive(Serialize)]
struct Trail {
    run: u64,
    who: String,
    total: usize,
    moves: Vec<Move>,
    writes: String,
}

#[derive(Default)]
pub struct Trails {
    marks: BTreeMap<(u64, String), String>,
    kept: BTreeMap<u64, Trail>,
    read_at: Option<Instant>,
}

fn calls(message: &Value) -> impl Iterator<Item = &Value> {
    assert!(!message.is_string());
    let own = message["Calls"]["calls"].as_array();
    assert!(own.is_none() || message["Tool"].is_null());
    own.into_iter().flatten()
}

fn code_of(told: &str) -> Option<i64> {
    let said = told.strip_prefix("exit ")?;
    let end = said.find(|c: char| c != '-' && !c.is_ascii_digit());
    let code = said[..end.unwrap_or(said.len())].parse().ok();
    assert!(end.is_none_or(|end| end <= said.len()));
    assert!(said.len() < told.len());
    code
}

fn trail(run: u64, who: String, talk: &Value) -> Trail {
    assert!(run > 0);
    assert!(!who.is_empty());
    let messages = talk["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let answers = messages.iter().map(|message| &message["Tool"]);
    let answers: BTreeMap<&str, &str> = answers
        .filter_map(|told| Some((told["id"].as_str()?, told["content"].as_str()?)))
        .collect();
    let waiting = talk["waiting"].as_array().into_iter().flatten();
    let asked: Vec<(&str, String)> = messages
        .iter()
        .flat_map(calls)
        .chain(waiting)
        .filter_map(|call| {
            let given: Value = serde_json::from_str(call["arguments"].as_str()?).ok()?;
            let command = given["command"].as_str()?.trim();
            let command = command.chars().take(COMMAND_CHARS_MAX).collect();
            Some((call["id"].as_str().unwrap_or_default(), command))
        })
        .collect();
    let total = asked.len();
    let moves = asked.into_iter().enumerate();
    let moves = moves.skip(total.saturating_sub(MOVES_MAX));
    let moves: Vec<Move> = moves
        .map(|(nr, (id, command))| {
            let told = answers.get(id);
            Move {
                nr,
                command,
                code: told.and_then(|told| code_of(told)),
                is_done: told.is_some(),
            }
        })
        .collect();
    assert!(moves.len() <= MOVES_MAX.min(total));
    Trail {
        run,
        who,
        total,
        moves,
        writes: String::new(),
    }
}

impl Trails {
    pub fn poll(&mut self, repo: &Repo, active: &[u64]) -> Result<Value> {
        if self.read_at.is_some_and(|at| at.elapsed() < FRESH) {
            return Ok(json!(self.kept.values().collect::<Vec<_>>()));
        }
        let marks = repo.read::<(u64, String, String)>(MARKS, [json!(active).to_string()])?;
        assert!(marks.len() <= TALKS_MAX);
        for (run, who, mark) in &marks {
            let key = (*run, who.clone());
            if self.marks.get(&key) == Some(mark) {
                continue;
            }
            let talk = repo.read::<Value>(TALK, (run, who))?.pop();
            if let Some(talk) = talk {
                self.kept.insert(*run, trail(*run, who.clone(), &talk));
                self.marks.insert(key, mark.clone());
            }
        }
        let there: BTreeSet<_> = marks.into_iter().map(|(run, who, _)| (run, who)).collect();
        self.marks.retain(|key, _| there.contains(key));
        self.kept
            .retain(|run, own| there.contains(&(*run, own.who.clone())));
        assert!(self.kept.len() <= self.marks.len());
        for (run, own) in &mut self.kept {
            own.writes = repo.writing(*run);
        }
        self.read_at = Some(Instant::now());
        Ok(json!(self.kept.values().collect::<Vec<_>>()))
    }
}
