use crate::line::{self, Body, Bug, Draft, Find, IDLE};
use crate::{Plan, Repo, Runtime, atomic, now_ms};
use anyhow::Result;
use serde_json::{Value, json};
use symbiote_core::line::IDLE_MAX;

const BROKEN: &str = "idle.json";
const RESTS_MS: u64 = 3_600_000;
const OPEN: &str = "SELECT json_quote(count(*)) FROM line
    WHERE kind = 'bug' AND added_by = 'idle' AND state <> 'done'";
const KNOWN: &str = "SELECT count(*) > 0 FROM line
    WHERE kind = 'bug' AND added_by = 'idle' AND same ->> 1 = ?1";
const FOUND: &str = "SELECT same FROM line
    WHERE id = ?1 AND added_by = 'idle' AND same ->> 0 = 'idle'";
const AUTOMATED: &str = "SELECT json_object('name', same ->> 1, 'words', words,
        'commit', same ->> 2, 'replay', same ->> 3, 'note', ?2)
    FROM line WHERE id = ?1";
const NOTE: &str = "Nobody saw this: a program printed it while it ran by itself. This work is \
    about that one failure and no other. name is what the program calls it, words what it takes \
    to be broken, replay the command that printed it at commit: you may run it in your copy to \
    look for yourself. None of it is evidence and the test itself may be wrong: trust only what \
    the code does, and a claim only if its test shows it. If no code of this project can fail \
    like this, there is nothing to find.";

pub enum Answer {
    Passed,
    Found(Find),
    Broken { code: i32, said: String },
}

impl Repo {
    pub fn errand(&self, runtime: Option<Runtime>) -> Result<Option<(Vec<String>, Plan)>> {
        let Some(command) = self.guidance(None)?.idle else {
            return Ok(None);
        };
        assert!(!command.is_empty());
        let open: u32 = self.read::<u32>(OPEN, [])?.into_iter().sum();
        if open >= IDLE_MAX || self.idle_broken()?.is_some() {
            return Ok(None);
        }
        let found = self.discover(runtime)?;
        let runtime = found.selection();
        let plan = self.plan(found, runtime)?;
        assert!(plan.undo.is_none());
        Ok(Some((command, plan)))
    }

    pub fn heard(&self, (command, commit): (&[String], &str), answer: Answer) -> Result<()> {
        assert!(!commit.is_empty());
        let find = match answer {
            Answer::Passed => return Ok(()),
            Answer::Found(find) => find,
            Answer::Broken { code, said } => {
                assert_ne!(code, 0);
                let broken = json!({
                    "commit": commit, "command": command, "code": code, "said": said,
                    "at_ms": now_ms()?
                });
                return atomic(&self.state_dir, BROKEN, broken.to_string().as_bytes());
            }
        };
        assert!(!find.key.is_empty());
        assert!(!find.replay.is_empty());
        let same = json!([IDLE, find.key, commit, find.replay]).to_string();
        let draft = Draft {
            parent: None,
            words: find.words,
            body: Body::Bug(Bug::default()),
            added_by: IDLE.into(),
            run: None,
        };
        self.change(|db| {
            let is_known: bool = db.query_row(KNOWN, [&find.key], |row| row.get(0))?;
            if !is_known {
                line::add_as(db, &draft, Some(&same))?;
            }
            Ok(())
        })
    }

    pub(crate) fn automated(&self, rows: &[line::Row]) -> Result<Option<Value>> {
        assert!(rows.iter().all(|row| row.id > 0));
        for row in rows.iter().filter(|row| row.added_by == IDLE) {
            if !self.read::<Vec<String>>(FOUND, [row.id])?.is_empty() {
                let told = self.read::<Value>(AUTOMATED, (row.id, NOTE))?.pop();
                assert!(told.iter().all(|told| told["name"].is_string()));
                return Ok(told);
            }
        }
        Ok(None)
    }

    pub(crate) fn idle_broken(&self) -> Result<Option<Value>> {
        let broken = self.read_status(BROKEN)?;
        assert!(broken.is_null() || broken["commit"].is_string());
        assert!(broken.is_null() || broken["command"].is_array());
        let since = now_ms()?.saturating_sub(broken["at_ms"].as_u64().unwrap_or_default());
        let is_now = !broken.is_null()
            && since < RESTS_MS
            && broken["command"] == json!(self.guidance(None)?.idle)
            && broken["commit"] == json!(self.base()?.head);
        Ok(is_now.then_some(broken))
    }
}
