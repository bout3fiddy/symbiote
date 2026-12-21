use crate::git::{Base, Repo};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;
use symbiote_core::{Action, Budget, Outcome};
use tempfile::NamedTempFile;

const HISTORY_MAX: usize = 50;
const STATE_BYTES_MAX: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub title: String,
    pub branch: String,
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub id: u64,
    pub base: Base,
    pub target: String,
    pub proposal: Option<Proposal>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Intent {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub action: Action,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub outcome: Outcome,
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub budget: Budget,
    pub sequence: u64,
    pub baseline: String,
    pub revision: String,
    pub cursor: usize,
    pub active: Option<Intent>,
    pub recent: Vec<Record>,
}

pub fn atomic(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl Repo {
    pub fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.state_dir)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.state_dir.join("lock"))?;
        file.try_lock()
            .context("another controller owns this checkout")?;
        Ok(file)
    }

    pub fn state(&self) -> Result<State> {
        let path = self.state_dir.join("state.json");
        match File::open(path) {
            Ok(file) => {
                ensure!(
                    file.metadata()?.len() <= STATE_BYTES_MAX,
                    "state exceeds limit"
                );
                let state: State = serde_json::from_reader(file).context("invalid state")?;
                state.validate()?;
                Ok(state)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, state: &State) -> Result<()> {
        state.validate()?;
        let data = serde_json::to_vec_pretty(state)?;
        ensure!(data.len() as u64 <= STATE_BYTES_MAX, "state exceeds limit");
        atomic(&self.state_dir, "state.json", &data)
    }

    pub fn acknowledge(&self, id: u64) -> Result<Record> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let active = state.active.take().context("no interrupted run")?;
        let ticket = active.ticket;
        ensure!(id == ticket.id, "interrupted run is {}", ticket.id);
        let outcome = match &ticket.proposal {
            Some(p)
                if active.action == Action::Land
                    && self.base()?
                        == (Base {
                            head: p.commit.clone(),
                            branch: ticket.base.branch.clone(),
                        }) =>
            {
                Outcome::Landed
            }
            Some(_) => Outcome::Ready,
            None => Outcome::Interrupted,
        };
        state.finish(self, ticket, outcome)
    }

    pub fn land_run(&self, id: u64) -> Result<Record> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        state.idle()?;
        let run = state
            .recent
            .iter()
            .find(|r| r.ticket.id == id)
            .context("unknown recent run")?;
        ensure!(run.outcome == Outcome::Ready, "run is not ready");
        let ticket = run.ticket.clone();
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        ensure!(
            self.base()? == ticket.base,
            "base changed, leaving the proposal on its branch"
        );
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(self.upstream_current()?, "remote branch changed");
        state.begin(self, &ticket, Action::Land)?;
        self.land(&ticket.base, commit)?;
        state.finish(self, ticket, Outcome::Landed)
    }
}

impl State {
    fn validate(&self) -> Result<()> {
        ensure!(self.recent.len() <= HISTORY_MAX, "invalid history length");
        for ticket in self
            .recent
            .iter()
            .map(|r| &r.ticket)
            .chain(self.active.iter().map(|r| &r.ticket))
        {
            ensure!(
                ticket.id > 0 && ticket.id <= self.sequence,
                "invalid run id"
            );
            ensure!(
                matches!(ticket.base.head.len(), 40 | 64)
                    && ticket.base.head.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid base"
            );
        }
        Ok(())
    }

    pub fn idle(&self) -> Result<()> {
        if let Some(work) = &self.active {
            anyhow::bail!(
                "run {} interrupted at {:?}. Inspect status, then use symbiote acknowledge {}",
                work.ticket.id,
                work.action,
                work.ticket.id
            )
        }
        Ok(())
    }

    pub(crate) fn begin(&mut self, repo: &Repo, ticket: &Ticket, action: Action) -> Result<()> {
        self.active = Some(Intent {
            ticket: ticket.clone(),
            action,
        });
        repo.save(self)
    }

    pub(crate) fn finish(
        &mut self,
        repo: &Repo,
        ticket: Ticket,
        outcome: Outcome,
    ) -> Result<Record> {
        self.active = None;
        let record = Record { ticket, outcome };
        self.recent.retain(|r| r.ticket.id != record.ticket.id);
        self.recent.insert(0, record.clone());
        self.recent.truncate(HISTORY_MAX);
        repo.save(self)?;
        Ok(record)
    }
}
