use super::*;
use crate::pace::{booked, pass};
use resume::AnyStage;
use std::collections::BTreeMap;
use std::path::PathBuf;
use symbiote_core::request::{CALL_MS_MAX, Charge, Listed};
use symbiote_engine::database::Database;
use symbiote_engine::now_ms;
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::model::Usage;

type Row = (u64, (String, u64), u64, Option<u64>);

pub(super) struct Tally {
    pub kept: usize,
    pub followed: usize,
    pub lost: usize,
}

pub(super) struct Paid {
    model: AnyStage,
    home: PathBuf,
    pace: Pace,
    project: Database,
    is_frail: bool,
    listed: Vec<Listed>,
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
        for row in &mut self.listed {
            row.start_ms -= CALL_MS_MAX;
            row.end_ms -= CALL_MS_MAX;
        }
        for sent in self.pace.due()? {
            let own = self.listed.iter().find(|row| row.id == sent.id.to_string());
            let own = own.map_or(Charge::Missing, |row| Charge::Listed(row.clone()));
            let charge = self.pace.claim(&sent, Some(&self.listed))?;
            assert_eq!(charge, Some(own), "a lost request got another's charge");
        }
        Ok(())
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
        let is_begun = |attempt| stages.iter().any(|stage| stage["started_ms"] == attempt);
        let published = stages.iter().filter(|stage| stage["action"] == "publish");
        let published = published.filter_map(|stage| stage["started_ms"].as_u64());
        let published = published.min().context("never published")?;
        let is_followed = |attempt| attempt >= published && !is_begun(attempt);
        let sql = "SELECT json_array(id, json_array(project, run), attempt, nano_usd) FROM request";
        let rows: Vec<Row> = self.books().read(sql, ())?;
        let own = (repo.project(), 1);
        assert!(rows.iter().all(|row| row.1 == own), "charged to another");
        let mut paid: Vec<_> = rows.iter().filter_map(|row| row.3).collect();
        let mut owed: Vec<_> = self.listed.iter().map(|row| row.nano_usd).collect();
        assert_eq!(booked(&self.home)?, (paid.iter().sum(), 0));
        paid.sort_unstable();
        owed.sort_unstable();
        assert_eq!(paid, owed, "lost a charge or took it twice");
        let rows = rows.into_iter().map(|row| (row.0, (row.2, row.3)));
        let mut rows: BTreeMap<_, _> = rows.collect();
        let (mut kept, mut followed) = (0, 0);
        for stage in &stages {
            let calls = stage["meter"]["calls"].as_array().into_iter().flatten();
            for call in calls {
                let id = call["request"].as_u64().context("a call without a row")?;
                let (attempt, nano_usd) = rows.remove(&id).context("two calls for one row")?;
                assert_eq!(call["estimated_nano_usd"].as_u64(), nano_usd);
                let is_own = is_begun(attempt) && Some(attempt) <= stage["started_ms"].as_u64();
                let is_followed = is_followed(attempt);
                assert!(is_own || is_followed, "charged to another attempt");
                kept += usize::from(is_own);
                followed += usize::from(is_followed);
            }
        }
        let cut = stages
            .iter()
            .filter(|stage| stage["result"] == "interrupted");
        let cut: Vec<_> = cut.map(|stage| stage["started_ms"].as_u64()).collect();
        for (attempt, _) in rows.values() {
            let is_lost = cut.contains(&Some(*attempt)) || is_followed(*attempt);
            assert!(is_lost, "a charge no call tells of: {rows:?}");
        }
        Ok(Tally {
            kept,
            followed,
            lost: rows.len(),
        })
    }
}

impl Model for Paid {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        let origin = request.origin.context("a request without an origin")?;
        let sent = self.book(|pace| pace.send("any", Some(origin)))?;
        let sent = sent.ok().context("held back")?;
        let mut response = self.model.complete(request)?;
        let nano_usd = 1_000 + sent.id;
        self.listed.push(Listed {
            id: sent.id.to_string(),
            start_ms: sent.at_ms,
            end_ms: now_ms()?,
            nano_usd,
        });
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
