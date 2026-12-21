use crate::process::run;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

const GIT_TIMEOUT_SECS: u64 = 90;
const TEXT_BYTES_MAX: usize = 2 * 1024 * 1024;

pub(crate) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ]);
    command
}

fn text(cmd: &mut Command, input: Vec<u8>) -> Result<String> {
    let bytes = run(cmd, input, TEXT_BYTES_MAX, GIT_TIMEOUT_SECS)?;
    Ok(String::from_utf8(bytes)?.trim_end_matches('\n').to_owned())
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct Base {
    pub head: String,
    pub branch: String,
}

pub struct Repo {
    pub root: PathBuf,
    pub state_dir: PathBuf,
    pub(crate) upstream: Option<String>,
}

impl Repo {
    pub fn open(path: &Path) -> Result<Self> {
        let read = |key| text(command(path).args(["rev-parse", key]), vec![]);
        let root = read("--show-toplevel")
            .context("expected a Git working tree")?
            .into();
        let state_dir = PathBuf::from(read("--absolute-git-dir")?).join("symbiote");
        Ok(Self {
            root,
            state_dir,
            upstream: None,
        })
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        text(command(&self.root).args(args), vec![])
            .with_context(|| format!("git {}", args.first().unwrap_or(&"operation")))
    }

    pub fn bytes(&self, args: &[&str], input: Vec<u8>, limit: usize) -> Result<Vec<u8>> {
        run(
            command(&self.root).args(args),
            input,
            limit,
            GIT_TIMEOUT_SECS,
        )
    }

    pub fn base(&self) -> Result<Base> {
        let branch = self
            .git(&["symbolic-ref", "--short", "HEAD"])
            .context("switch to a local branch")?;
        let head = self
            .git(&["rev-parse", "--verify", "HEAD^{commit}"])
            .context("commit the project first")?;
        Ok(Base { branch, head })
    }

    pub fn clean(&self) -> Result<bool> {
        Ok(self
            .git(&["status", "--porcelain=v1", "--untracked-files=normal"])?
            .is_empty())
    }

    pub fn publish(
        &self,
        base: &Base,
        changes: Vec<crate::project::Patch>,
        id: u64,
    ) -> Result<(String, String)> {
        let dir = tempdir()?;
        let index = dir.path().join("index");
        let stage = |args: &[&str]| {
            text(
                command(&self.root).env("GIT_INDEX_FILE", &index).args(args),
                vec![],
            )
        };
        let path = changes.first().context("missing edit")?.path.clone();
        stage(&["read-tree", &base.head])?;
        for change in changes {
            let blob = text(
                command(&self.root).args(["hash-object", "-w", "--stdin"]),
                change.contents.into_bytes(),
            )?;
            stage(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &change.mode,
                &blob,
                &change.path,
            ])?;
        }
        let tree = stage(&["write-tree"])?;
        let commit = text(
            command(&self.root)
                .env("GIT_AUTHOR_NAME", "Symbiote")
                .env("GIT_COMMITTER_NAME", "Symbiote")
                .env("GIT_AUTHOR_EMAIL", "symbiote@localhost")
                .env("GIT_COMMITTER_EMAIL", "symbiote@localhost")
                .args([
                    "-c",
                    "commit.gpgSign=false",
                    "commit-tree",
                    &tree,
                    "-p",
                    &base.head,
                ]),
            format!("repair({id}): {path}\n").into_bytes(),
        )?;
        let branch = format!("symbiote/{id}-{}", &commit[..12]);
        self.git(&["update-ref", &format!("refs/heads/{branch}"), &commit, ""])?;
        Ok((branch, commit))
    }

    pub fn land(&self, base: &Base, commit: &str) -> Result<()> {
        ensure!(
            commit.len() == base.head.len() && commit.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid commit"
        );
        ensure!(
            self.git(&["rev-parse", &format!("{commit}^")])? == base.head,
            "unexpected parent"
        );
        ensure!(self.upstream_current()?, "remote branch changed");
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(
            self.base()? == *base,
            "base changed, leaving the proposal on its branch"
        );
        self.git(&[
            "-c",
            "merge.autoStash=false",
            "merge",
            "--ff-only",
            "--no-edit",
            "--no-autostash",
            commit,
        ])?;
        ensure!(self.base()?.head == commit, "fast-forward did not land");
        Ok(())
    }
}
