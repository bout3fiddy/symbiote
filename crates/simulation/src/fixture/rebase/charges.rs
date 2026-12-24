use super::*;
use crate::pace::{booked, pass};
use resume::AnyStage;
use std::collections::BTreeMap;
use symbiote_core::request::{CALL_MS_MAX, Charge, HOLD_NANO_USD, Listed};
use symbiote_engine::database::Database;
use symbiote_engine::now_ms;
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::model::Usage;

type Row = (u64, (String, u64), u64, Option<u64>, u8);

#[derive(Default)]
pub(super) struct Tally {
    pub kept: usize,
    pub asked: usize,
    pub lost: usize,
}

pub(super) struct Paid {
    model: AnyStage,
    home: PathBuf,
    pace: Pace,
    project: Database,
    is_frail: bool,
    listed: Vec<(String, Listed)>,
}

impl Paid {
    pub fn new(case: Sample, repo: &Repo, is_frail: bool) -> Result<Self> {
        let home = repo.root.join(".git/home");
        let pace = Pace::acquire_in(&home, None)?;
        fuse::light(&store(&home), &["account", "request"], Cut::AtSave)?;
        Ok(Self {
            model: AnyStage(case, "supported"),
            home,
            pace,
            project: repo.store(),
            is_frail,
            listed: vec![],
        })
    }

    pub fn books(&self) -> Database {
        store(&self.home)
    }

    pub fn recover(&mut self, repo: &Repo) -> Result<()> {
        self.pace = Pace::acquire_in(&self.home, None)?;
        self.pace.cut_off(&repo.project())?;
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

    pub fn tally(&self, repo: &Repo) -> Result<Tally> {
        let run = repo.inspect(1, false)?;
        let list = |name: &str| run[name].as_array().into_iter().flatten();
        let stages: Vec<_> = list("prior_attempts").chain(list("stages")).collect();
        let sql = "SELECT json_array(id, json_array(project, run), attempt, nano_usd, entered)
            FROM request";
        let rows: Vec<Row> = self.books().read(sql, ())?;
        assert!(self.listed.len() <= rows.len(), "asked without a row");
        let (mut from, mut left, mut sum) = (BTreeMap::new(), BTreeMap::new(), 0);
        for (id, owner, attempt, nano_usd, entered) in rows {
            assert_eq!(owner, (repo.project(), 1), "charged to another");
            assert_eq!(entered, 1, "charge {id} is not in the record");
            let own = self.row(id).map(|row| row.nano_usd);
            assert!(nano_usd.is_none() || nano_usd == own, "took another price");
            let nano_usd = nano_usd.unwrap_or(HOLD_NANO_USD);
            sum += nano_usd;
            from.insert(id, attempt);
            left.insert(id, nano_usd);
        }
        assert_eq!(booked(&self.home)?, (sum, 0));
        let (mut tally, mut told) = (Tally::default(), 0);
        for stage in &stages {
            for call in calls(stage) {
                let id = call["request"].as_u64().context("a call without a row")?;
                let nano_usd = left.remove(&id).context("two calls for one row")?;
                let attempt = from[&id];
                assert_eq!(call["estimated_nano_usd"], nano_usd);
                assert!(
                    is_own(&stages, stage, attempt, &from),
                    "charged to another attempt"
                );
                told += nano_usd;
                *match (stage["result"].as_str(), stage["action"].as_str()) {
                    (Some("interrupted"), _) => &mut tally.lost,
                    (_, Some("hunt")) if stage["started_ms"].as_u64() > ended(&run) => {
                        &mut tally.asked
                    }
                    _ => &mut tally.kept,
                } += 1;
            }
        }
        assert!(left.is_empty(), "charges no call tells of: {left:?}");
        assert_eq!(told, sum);
        Ok(tally)
    }
}

fn ended(run: &Value) -> Option<u64> {
    let stages = run["stages"].as_array()?;
    stages.last()?["started_ms"].as_u64()
}

fn calls(stage: &Value) -> impl Iterator<Item = &Value> {
    stage["meter"]["calls"].as_array().into_iter().flatten()
}

fn is_own(stages: &[&Value], stage: &Value, attempt: u64, from: &BTreeMap<u64, u64>) -> bool {
    let begun = |stage: &Value| stage["started_ms"].as_u64();
    if begun(stage) == Some(attempt) {
        return true;
    }
    let beside = match stage["action"].as_str() {
        Some("repair") => "judge",
        Some("review") => "repair",
        _ => return false,
    };
    let earlier = stages.iter().filter(|other| other["action"] == beside);
    let earlier = earlier.filter(|other| begun(other) < begun(stage));
    let Some(beside) = earlier.max_by_key(|other| begun(other)) else {
        return false;
    };
    let mut paid = calls(beside).filter_map(|call| from.get(&call["request"].as_u64()?));
    begun(beside) == Some(attempt) || stage["action"] == "review" && paid.all(|by| *by == attempt)
}

impl Model for Paid {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        let origin = request.origin.context("a request without an origin")?;
        let model = request.profile.id;
        let sent = self.book(|pace| pace.send(model, Some(origin)))?;
        let sent = sent.ok().context("held back")?;
        let mut response = self.model.complete(request)?;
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
