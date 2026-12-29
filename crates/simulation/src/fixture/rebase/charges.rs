use super::*;
use crate::pace::{booked, pass};
use resume::AnyStage;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use symbiote_core::request::{CALL_MS_MAX, Charge, HOLD_NANO_USD, Listed};
use symbiote_engine::database::Database;
use symbiote_engine::{BudgetStop, now_ms};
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

    pub fn stopped(&self, at: Action) -> Result<(Vec<Self>, u64)> {
        let nr = place(&self.stages, &json!(at))?;
        let (mut own, mut next) = (self.clone(), self.clone());
        own.late.clear();
        own.stages.truncate(nr + 1);
        refuse(&mut own.stages[nr..]);
        if nr > place(&self.stages, &json!(Action::Judge))? {
            next.stages[2][2][0][0] = Value::Null;
        }
        if nr > 0 {
            next.stages.remove(0);
        }
        Ok((vec![own, next], 1 + u64::from(nr > 0)))
    }

    pub fn stopped_late(&self, at: Action, patch: &Value) -> Result<(Vec<Self>, u64)> {
        let mut own = self.clone();
        for step in &mut own.late {
            let nr = place(&own.stages, &step[0])?;
            std::mem::swap(step, &mut own.stages[nr]);
        }
        let mut next = own.clone();
        let nr = place(&own.late, &json!(at))?;
        refuse(&mut own.late[nr..]);
        if own.late.iter().all(|step| step[1] != "error") {
            return Ok((vec![own], 1));
        }
        let failure = "The earlier patch has not been confirmed on this revision.";
        next.stages[3][2][0][0]["correction"] =
            json!({"earlier_failures":[failure],"prior":{"approved_patch":patch}});
        next.stages[2][2][0][0] = Value::Null;
        next.stages.remove(0);
        next.late.clear();
        Ok((vec![own, next], 2))
    }
}

fn place(steps: &[Value], action: &Value) -> Result<usize> {
    let place = steps.iter().position(|step| step[0] == *action);
    place.with_context(|| format!("no step {action}"))
}

fn refuse(steps: &mut [Value]) {
    for step in steps.iter_mut().filter(|step| step[2] != json!([])) {
        *step = json!([step[0], "error", [[null, "no_known_price"]]]);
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

impl<M> Paid<M> {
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

    pub fn stopped(&self) -> Result<Vec<u64>> {
        let sql = "SELECT json_array(run, (SELECT count(*) FROM request later
              WHERE later.run = request.run AND later.id > request.id))
            FROM request WHERE charge = '\"unknown\"'";
        let unknown: Vec<(u64, u64)> = self.books().read(sql, ())?;
        let is_last = unknown.iter().all(|(_, later)| *later == 0);
        assert!(is_last, "a run went on without a price: {unknown:?}");
        Ok(unknown.into_iter().map(|(run, _)| run).collect())
    }

    fn row(&self, id: u64) -> Option<&Listed> {
        let mut rows = self.listed.iter().map(|(_, row)| row);
        rows.find(|row| row.id == id.to_string())
    }

    fn book<T>(&self, work: impl FnOnce(&Pace) -> Result<T>) -> Result<T> {
        self.lives()?;
        let done = work(&self.pace);
        let is_stop = |error: &anyhow::Error| error.downcast_ref() == Some(&BudgetStop::UNPRICED);
        if done.as_ref().is_err_and(|error| !is_stop(error)) {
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
                nano_usd: nano_usd.unwrap_or(HOLD_NANO_USD),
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
            let run = repo.inspect(id, false)?;
            let list = |name: &str| run[name].as_array().into_iter().flatten();
            let mut told = |stage: &&Value| -> Result<Option<Value>> {
                let mut asked = vec![];
                for (_, call) in calls(stage) {
                    let nr = self.paid(id, (stage, call), &rows)?;
                    paid.extend(nr);
                    let is_heard = nr.is_none() && call["reason"] != "no_known_price";
                    let question = match nr {
                        Some(nr) => self.asked.get(&nr),
                        None if is_heard => self.heard(id, (stage, call), &rows),
                        None => None,
                    };
                    let is_last = stage["result"] != "error";
                    if is_heard && !is_last {
                        continue;
                    }
                    tally.reused += usize::from(is_heard && question.is_some());
                    asked.push(json!([question, call["reason"]]));
                }
                if stage["result"] == "interrupted" {
                    tally
                        .lost
                        .extend(asked.iter_mut().map(|call| call[0].take()));
                    return Ok(None);
                }
                if stage["result"] == "error" {
                    let why = &stage["meter"]["reason"];
                    ensure!(why == "no_known_price", "stopped for {why}: {stage}");
                }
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
