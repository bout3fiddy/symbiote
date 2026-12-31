use super::*;
use crate::pace::{booked, pass};
use resume::AnyStage;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use symbiote_core::request::{CALL_MS_MAX, Charge, LOST_NANO_USD, Listed};
use symbiote_engine::database::Database;
use symbiote_engine::now_ms;
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::model::{Message, Usage};

type Row = (u64, (String, u64), u64, Option<u64>, u8);

struct Paying {
    run: u64,
    attempt: u64,
    nano_usd: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::fixture) struct Told {
    pub stages: Vec<Value>,
    pub late: Vec<Value>,
}

#[derive(Default)]
pub(in crate::fixture) struct Tally {
    pub runs: Vec<Told>,
    pub lost: Vec<Value>,
    pub reused: usize,
}

impl Told {
    pub fn questions(&self) -> impl Iterator<Item = &Value> {
        let steps = self.stages.iter().chain(&self.late);
        let calls = steps.flat_map(|step| step[2].as_array().into_iter().flatten());
        calls.map(|call| &call[0])
    }
}

pub(in crate::fixture) struct Paid<M = AnyStage> {
    pub model: M,
    home: PathBuf,
    pace: Pace,
    project: Database,
    is_frail: bool,
    asked: BTreeMap<u64, Value>,
    listed: Vec<(String, Listed)>,
}

pub(super) struct History {
    project: String,
    asked: BTreeMap<u64, Value>,
    listed: Vec<(String, Listed)>,
}

impl<M> Paid<M> {
    pub(super) fn history(&self, repo: &Repo) -> History {
        assert_eq!(self.asked.len(), self.listed.len());
        assert_eq!(self.home, repo.root.join(".git/home"));
        History {
            project: repo.project(),
            asked: self.asked.clone(),
            listed: self.listed.clone(),
        }
    }

    pub(super) fn restore(
        model: M,
        repo: &Repo,
        is_frail: bool,
        history: &History,
    ) -> Result<Self> {
        let home = repo.root.join(".git/home");
        let project = repo.project();
        assert_ne!(project, history.project);
        let sql = "UPDATE request SET project = ?1 WHERE project = ?2";
        let changed =
            store(&home).change(|db| Ok(db.execute(sql, (&project, &history.project))?))?;
        assert_eq!(changed, history.asked.len());
        Ok(Self {
            model,
            pace: Pace::acquire_in(&home, None)?,
            home,
            project: repo.store(),
            is_frail,
            asked: history.asked.clone(),
            listed: history.listed.clone(),
        })
    }

    pub fn new(model: M, repo: &Repo, is_frail: bool) -> Result<Self> {
        let home = repo.root.join(".git/home");
        let pace = Pace::acquire_in(&home, None)?;
        fuse::light(&store(&home), &["account", "request"], Cut::AtSave)?;
        Ok(Self {
            model,
            home,
            pace,
            project: repo.store(),
            is_frail,
            asked: BTreeMap::new(),
            listed: vec![],
        })
    }

    pub fn books(&self) -> Database {
        store(&self.home)
    }

    pub fn recover(&mut self, repo: &Repo) -> Result<()> {
        self.pace = Pace::acquire_in(&self.home, None)?;
        self.pace.cut_off(&repo.project(), &BTreeSet::new())?;
        pass(&self.home, CALL_MS_MAX)?;
        for (_, row) in &mut self.listed {
            row.start_ms -= CALL_MS_MAX;
            row.end_ms -= CALL_MS_MAX;
        }
        let due = self.pace.due()?;
        for sent in &due {
            let rows = self.listed.iter().filter(|(model, _)| *model == sent.model);
            let rows: Vec<_> = rows.map(|(_, row)| row.clone()).collect();
            let own = self.row(sent.id).cloned();
            let is_alone = due.iter().filter(|other| other.model == sent.model).count() == 1;
            let charge = self.pace.claim(sent, Some(&rows))?;
            let is_held = charge == Some(Charge::Unknown);
            let is_right = charge == Some(own.clone().map_or(Charge::Unknown, Charge::Listed));
            assert!(is_right || is_held && !is_alone, "{charge:?} for {own:?}");
        }
        Ok(())
    }

    pub fn enter(&self, repo: &Repo) -> Result<()> {
        self.book(|pace| pace.enter(repo))
    }

    pub fn unpriced(&self) -> Result<usize> {
        let sql = "SELECT json_quote(id) FROM request WHERE charge = '\"unknown\"'";
        Ok(self.books().read::<u64>(sql, ())?.len())
    }

    fn row(&self, id: u64) -> Option<&Listed> {
        let mut rows = self.listed.iter().map(|(_, row)| row);
        rows.find(|row| row.id == id.to_string())
    }

    fn book<T>(&self, work: impl FnOnce(&Pace) -> Result<T>) -> Result<T> {
        self.lives()?;
        let done = work(&self.pace);
        if done.is_err() {
            fuse::refuel(&self.project, 0)?;
        }
        let done = done?;
        self.lives()?;
        Ok(done)
    }

    fn lives(&self) -> Result<()> {
        let is_out = fuse::left(&self.project)? == 0 || fuse::left(&self.books())? == 0;
        if self.is_frail && is_out {
            fuse::refuel(&self.project, 0)?;
            bail!("killed");
        }
        Ok(())
    }

    fn rows(&self, project: &str) -> Result<BTreeMap<u64, Paying>> {
        let sql = "SELECT json_array(id, json_array(project, run), attempt, nano_usd, entered)
            FROM request";
        let saved: Vec<Row> = self.books().read(sql, ())?;
        assert!(self.listed.len() <= saved.len(), "asked without a row");
        let mut rows = BTreeMap::new();
        for (id, (owner, run), attempt, nano_usd, entered) in saved {
            assert_eq!(owner, project, "charged to another");
            assert_eq!(entered, 1, "charge {id} is not in the record");
            let own = self.row(id).map(|row| row.nano_usd);
            assert!(nano_usd.is_none() || nano_usd == own, "took another price");
            let paying = Paying {
                run,
                attempt,
                nano_usd: nano_usd.unwrap_or(LOST_NANO_USD),
            };
            rows.insert(id, paying);
        }
        let sum = rows.values().map(|row| row.nano_usd).sum::<u64>();
        assert_eq!(booked(&self.home)?, (sum, 0));
        Ok(rows)
    }

    pub fn tally(&self, repo: &Repo) -> Result<Tally> {
        let rows = self.rows(&repo.project())?;
        let (mut tally, mut paid, mut hunt) = (Tally::default(), vec![], vec![]);
        for id in 1..=repo.last_run()? {
            let mut run = repo.inspect(id, false)?;
            if run["landed_under"].is_number() {
                continue;
            }
            join_costs(repo, id, &mut run)?;
            let list = |name: &str| run[name].as_array().into_iter().flatten();
            let mut told = |stage: &&Value| -> Result<Option<Value>> {
                let mut asked = vec![];
                for (_, call) in calls(stage) {
                    let nr = self.paid(id, (stage, call), &rows)?;
                    paid.extend(nr);
                    let question = match nr {
                        Some(nr) => self.asked.get(&nr),
                        None => self.heard(id, (stage, call), &rows),
                    };
                    tally.reused += usize::from(nr.is_none() && question.is_some());
                    asked.push(json!([question, call["reason"]]));
                }
                if stage["result"] == "interrupted" {
                    tally
                        .lost
                        .extend(asked.iter_mut().map(|call| call[0].take()));
                    return Ok(None);
                }
                ensure!(stage["result"] != "error", "stopped: {stage}");
                Ok(Some(json!([stage["action"], stage["result"], asked])))
            };
            let late = list("prior_attempts").map(|stage| told(&stage));
            let mut late = late
                .filter_map(Result::transpose)
                .collect::<Result<Vec<_>>>()?;
            late.sort_by_key(|stage| stage[0].to_string());
            let stages = list("stages").map(|stage| told(&stage));
            let stages = stages.filter_map(Result::transpose);
            let stages = stages.collect::<Result<Vec<_>>>()?;
            match &stages[..] {
                [one] if one[0] == "hunt" && one[1] == "found" => hunt = stages,
                [one] if *one == json!(["hunt", "no_finding", []]) => {}
                _ => {
                    let stages = [std::mem::take(&mut hunt), stages].concat();
                    tally.runs.push(Told { stages, late });
                }
            }
        }
        paid.sort_unstable();
        let all: Vec<u64> = rows.into_keys().collect();
        assert_eq!(paid, all, "a charge told of twice or never");
        Ok(tally)
    }

    fn heard(
        &self,
        run: u64,
        (stage, call): (&Value, &Value),
        rows: &BTreeMap<u64, Paying>,
    ) -> Option<&Value> {
        let begun = stage["started_ms"].as_u64()?;
        let own = self.listed.iter().rev();
        let own = own.filter(|(model, _)| call["model"] == **model);
        let mut own = own.filter_map(|(_, row)| row.id.parse::<u64>().ok());
        assert!(call["request"].is_null());
        own.find(|id| rows[id].run == run && rows[id].attempt < begun)
            .and_then(|id| self.asked.get(&id))
    }

    fn paid(
        &self,
        run: u64,
        (stage, call): (&Value, &Value),
        rows: &BTreeMap<u64, Paying>,
    ) -> Result<Option<u64>> {
        let Some(nr) = call["request"].as_u64() else {
            let paid = [&call["input_tokens"], &call["estimated_nano_usd"]];
            assert_eq!(paid, [&Value::Null; 2], "asked without a row: {call}");
            return Ok(None);
        };
        let row = rows.get(&nr).context("a call of another project")?;
        assert_eq!(row.run, run, "charged to another run");
        assert_eq!(call["estimated_nano_usd"], row.nano_usd);
        let begun = stage["started_ms"].as_u64();
        assert_eq!(begun, Some(row.attempt), "charged to another attempt");
        Ok(Some(nr))
    }
}

fn join_costs(repo: &Repo, id: u64, run: &mut Value) -> Result<()> {
    let sql = "SELECT json_quote(id) FROM run WHERE record ->> '$.landed_under' = ?1";
    let members = repo.read::<u64>(sql, [id])?;
    if members.is_empty() {
        return Ok(());
    }
    assert_eq!(members.len(), 1);
    let partner = repo.inspect(members[0], false)?;
    assert_eq!(partner["landed_under"], id);
    assert_eq!(partner["outcome"], "landed");
    let stages = partner["stages"].as_array().context("missing stages")?;
    let actions: Vec<_> = stages.iter().map(|stage| &stage["action"]).collect();
    assert_eq!(actions, ["prove", "judge", "repair", "verify", "review"]);
    assert!(
        stages
            .iter()
            .all(|s| calls(&s).all(|(_, c)| c["request"].is_null()))
    );
    let own = run["stages"].as_array_mut().context("missing lead")?;
    for other in &stages[2..] {
        let stage = own.iter_mut().find(|step| {
            step["started_ms"] == other["started_ms"] && step["action"] == other["action"]
        });
        let stage = stage.context("unmatched shared stage")?;
        assert_eq!(stage["result"], other["result"]);
        let bills = &mut stage["meter"]["calls"];
        let shares = &other["meter"]["calls"];
        assert_eq!(
            bills.as_array().map(Vec::len),
            shares.as_array().map(Vec::len)
        );
        for (index, bill) in bills.as_array_mut().into_iter().flatten().enumerate() {
            let share = &shares[index];
            assert_eq!(bill["model"], share["model"]);
            if let Some(cost) = bill["estimated_nano_usd"].as_u64() {
                let part = share["estimated_nano_usd"]
                    .as_u64()
                    .context("missing share")?;
                assert_eq!(part, (cost + part) / 2);
                bill["estimated_nano_usd"] = json!(cost + part);
            } else {
                assert!(share["estimated_nano_usd"].is_null());
            }
        }
    }
    Ok(())
}

fn calls<'a>(stage: &'a &'a Value) -> impl Iterator<Item = (&'a Value, &'a Value)> {
    let calls = stage["meter"]["calls"].as_array().into_iter().flatten();
    calls.map(move |call| (*stage, call))
}

fn question(messages: &[Message]) -> Value {
    let mut texts = messages.iter().filter_map(|message| match message {
        Message::User(text) => Some(text.as_str()),
        _ => None,
    });
    let text = texts.next_back().unwrap_or_default();
    assert!(!text.is_empty());
    let Ok(mut stage) = serde_json::from_str::<Value>(text) else {
        return json!(text);
    };
    stage["model_discipline"] = Value::Null;
    stage["guidance"]["signal"] = Value::Null;
    stage
}

impl<M: Model> Model for Paid<M> {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        let origin = request.origin.context("a request without an origin")?;
        let model = request.profile.id;
        let sent = self.book(|pace| pace.send(model, Some(origin)))?;
        let sent = sent.ok().context("held back")?;
        let question = question(request.messages);
        let mut response = self.model.complete(request)?;
        self.asked.insert(sent.id, question);
        let nano_usd = 1_000 + sent.id;
        let row = Listed {
            id: sent.id.to_string(),
            start_ms: sent.at_ms,
            end_ms: now_ms()?,
            nano_usd,
        };
        self.listed.push((sent.model.clone(), row));
        self.book(|pace| pace.settle(&sent, &Charge::Answered(nano_usd)))?;
        response.usage = Usage {
            input_tokens: Some(1),
            output_tokens: Some(1),
            estimated_nano_usd: Some(nano_usd),
            request: Some(sent.id),
            ..Usage::default()
        };
        Ok(response)
    }
}
