use crate::line::{self, Body, Bug, Draft, Find, IDLE};
use crate::{Plan, Repo, Runtime, atomic, now_ms};
use anyhow::Result;
use serde_json::{Value, json};
use symbiote_core::line::{IDLE_MAX, Rank};

const BROKEN: &str = "idle.json";
const OPEN: &str = "SELECT json_quote(count(*)) FROM line
    WHERE kind = 'bug' AND added_by = 'idle' AND state <> 'done'";
const KNOWN: &str = "SELECT count(*) > 0 FROM line
    WHERE kind = 'bug' AND same = ?1
        AND (body ->> '$.idle[1]' = ?2 OR coalesce(outcome, '') NOT IN ('landed', 'stale'))";

pub enum Answer {
    Passed,
    Found(Find),
    Broken { code: i32, said: String },
}

impl Repo {
    pub fn errand(
        &self,
        runtime: Option<Runtime>,
        hunts_per_day: u32,
    ) -> Result<Option<(Vec<String>, Plan)>> {
        let Some(command) = self.guidance(None)?.idle else {
            return Ok(None);
        };
        assert!(!command.is_empty());
        let can_hunt = self.hunts_today()? < hunts_per_day;
        let mut offered = self.offered(now_ms()?)?.into_iter();
        let is_new = offered.any(|row| row.starts(Rank::Own, true, can_hunt));
        let is_due = is_new || self.due(true, &|_| false)?.is_some();
        let open: u32 = self.read::<u32>(OPEN, [])?.into_iter().sum();
        if !is_due || open >= IDLE_MAX || self.idle_broken()?.is_some() {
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
                    "commit": commit, "command": command, "code": code, "said": said
                });
                return atomic(&self.state_dir, BROKEN, broken.to_string().as_bytes());
            }
        };
        let draft = Draft {
            parent: None,
            words: find.words,
            body: Body::Bug(Bug {
                idle: Some([find.key, commit.into(), find.replay]),
                ..Bug::default()
            }),
            added_by: IDLE.into(),
            run: None,
        };
        self.change(|db| {
            let is_known: bool = db.query_row(KNOWN, (draft.same(), commit), |row| row.get(0))?;
            if !is_known {
                line::add(db, &draft)?;
            }
            Ok(())
        })
    }

    pub(crate) fn idle_broken(&self) -> Result<Option<Value>> {
        let broken = self.read_status(BROKEN)?;
        assert!(broken.is_null() || broken["commit"].is_string());
        assert!(broken.is_null() || broken["command"].is_array());
        let is_now = !broken.is_null()
            && broken["command"] == json!(self.guidance(None)?.idle)
            && broken["commit"] == json!(self.base()?.head);
        Ok(is_now.then_some(broken))
    }
}
