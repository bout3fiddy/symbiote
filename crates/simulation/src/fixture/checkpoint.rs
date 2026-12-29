use super::*;
use symbiote_providers::machine::talk_prefix;
use tempfile::TempDir;

pub(super) struct Checkpoint {
    dir: TempDir,
    prefix: String,
    folders: Vec<String>,
    handed: Option<Vec<symbiote_core::FileEdit>>,
    held: Held,
    nr: usize,
}

fn twin(held: &Held, repo: &Repo) -> Result<Held> {
    let mut copy = Held::new();
    for (&id, round) in held {
        let round = round.as_ref().context("still running")?;
        assert!(copy.insert(id, Some(Box::new(round.twin(repo)?))).is_none());
    }
    assert_eq!(copy.len(), held.len());
    Ok(copy)
}

impl Checkpoint {
    pub(super) fn save(repo: &Repo, nr: usize, held: &Held) -> Result<Self> {
        assert!(nr < STEPS_MAX);
        let dir = tempdir()?;
        let root = dir.path().to_str().context("fixture path")?;
        copies::own(&repo.root, &["cp", "-pR", ".", root])?;
        let prefix = talk_prefix(&repo.project());
        let mut folders = vec![];
        if FOLDERS.root().exists() {
            for name in FOLDERS
                .names()?
                .into_iter()
                .filter(|n| n.starts_with(&prefix))
            {
                copies::own(&FOLDERS.root(), &["cp", "-pR", &name, root])?;
                folders.push(name);
            }
        }
        assert!(!copies::FULL.get());
        Ok(Self {
            dir,
            prefix,
            folders,
            handed: copies::HANDED.with_borrow(Clone::clone),
            held: twin(held, repo)?,
            nr,
        })
    }

    pub(super) fn open(&self, root: &Path) -> Result<(Repo, (usize, Held))> {
        let repo = rebase::duplicate(self.dir.path(), root)?;
        let prefix = talk_prefix(&repo.project());
        assert_ne!(self.prefix, prefix);
        for name in &self.folders {
            let rest = name.strip_prefix(&self.prefix).context("another copy")?;
            let to = FOLDERS.root().join(format!("{prefix}{rest}"));
            assert!(!to.exists());
            fs::rename(root.join(name), to)?;
        }
        let sql = "UPDATE talk SET record = json_set(record, '$.copy',
            replace(record ->> '$.copy', ?1, ?2))";
        repo.write(sql, (&self.prefix, prefix))?;
        copies::HANDED.set(self.handed.clone());
        let held = twin(&self.held, &repo)?;
        Ok((repo, (self.nr, held)))
    }
}
