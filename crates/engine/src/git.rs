mod objects;
use crate::process::{Launch, is_gone, run, tool};
use crate::remote::storage_home;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const BRANCH_PREFIX_LENGTH: usize = 12;
const GIT_TIMEOUT_SECS: u64 = 90;
const TEXT_BYTES_MAX: usize = 2 * 1024 * 1024;
const SCRATCH: &str = "symbiote-";
const ENTRIES_MAX: usize = 64 * 1024;

pub fn command(dir: &Path, configure: impl Fn(&mut Command) -> &mut Command) -> impl Launch {
    tool("git", move |cmd| configure(settings(dir, cmd)))
}

fn settings<'a>(dir: &Path, command: &'a mut Command) -> &'a mut Command {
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
            "-c",
            "safe.bareRepository=explicit",
        ]);
    assert_eq!(command.get_current_dir(), Some(dir));
    assert!(
        command
            .get_args()
            .any(|arg| arg == "core.hooksPath=/dev/null")
    );
    assert!(command.get_args().any(|arg| arg == "core.fsmonitor=false"));
    assert!(
        command
            .get_args()
            .any(|arg| arg == "safe.bareRepository=explicit")
    );
    assert!(command.get_args().any(|arg| arg == "--no-replace-objects"));
    for key in ["GIT_TERMINAL_PROMPT", "GIT_OPTIONAL_LOCKS"] {
        assert!(
            command
                .get_envs()
                .any(|(name, value)| { name == key && value == Some(std::ffi::OsStr::new("0")) })
        );
    }
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
    ] {
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == key && value.is_none())
        );
    }
    command
}

pub(crate) fn scratch() -> Result<TempDir> {
    private_dir(&storage_home()?.join("temp"))
}

pub(crate) fn private_dir(root: &Path) -> Result<TempDir> {
    std::fs::create_dir_all(root)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let prefix = format!("{SCRATCH}{}-", std::process::id());
    let dir = builder.prefix(&prefix).tempdir_in(root)?;
    assert!(dir.path().is_dir());
    assert_eq!(dir.path().parent(), Some(root));
    Ok(dir)
}

pub fn sweep(home: &Path) -> Result<()> {
    assert!(home.is_absolute());
    assert!(SCRATCH.ends_with('-'));
    let roots = ["temp", "repos"].map(|folder| home.join(folder));
    for root in roots.iter().filter(|root| root.is_dir()) {
        for entry in std::fs::read_dir(root)?.take(ENTRIES_MAX) {
            let path = entry?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let made = name.and_then(|name| name.strip_prefix(SCRATCH)?.split_once('-'));
            if made.is_some_and(|(maker, _)| is_gone(maker))
                && let Err(error) = std::fs::remove_dir_all(&path)
            {
                eprintln!("Left {}: {error}", path.display());
            }
        }
    }
    Ok(())
}

pub(crate) fn text(cmd: impl Launch, input: Vec<u8>) -> Result<String> {
    let bytes = run(cmd, input, TEXT_BYTES_MAX, GIT_TIMEOUT_SECS)?;
    assert!(bytes.len() <= TEXT_BYTES_MAX);
    string(bytes)
}

fn string(bytes: Vec<u8>) -> Result<String> {
    let mut output = String::from_utf8(bytes)?;
    output.truncate(output.trim_end_matches('\n').len());
    assert!(!output.ends_with('\n'));
    Ok(output)
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct Base {
    pub head: String,
    pub branch: String,
}

#[derive(Clone)]
pub struct Repo {
    objects: objects::Objects,
    pub root: PathBuf,
    pub state_dir: PathBuf,
    pub(crate) upstream: Option<String>,
}

impl Repo {
    pub fn open(path: &Path) -> Result<Self> {
        let keys = [
            "rev-parse",
            "--show-object-format",
            "--show-toplevel",
            "--absolute-git-dir",
        ];
        let reply = text(command(path, |git| git.args(keys)), vec![])
            .context("expected a Git working tree")?;
        let (format, paths) = reply.split_once('\n').context("missing Git paths")?;
        let (root, git_dir) = match paths.split_once('\n') {
            Some((root, dir)) if !dir.contains('\n') => (PathBuf::from(root), PathBuf::from(dir)),
            _ => {
                let read = |key| text(command(path, |git| git.args(["rev-parse", key])), vec![]);
                (PathBuf::from(read(keys[2])?), PathBuf::from(read(keys[3])?))
            }
        };
        ensure!(root.is_absolute(), "expected absolute work tree");
        ensure!(git_dir.is_absolute(), "expected absolute Git directory");
        let state_dir = git_dir.join("symbiote");
        assert_eq!(state_dir.parent(), Some(git_dir.as_path()));
        Ok(Self {
            objects: objects::Objects::new(format, &root),
            root,
            state_dir,
            upstream: None,
        })
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        assert!(self.root.is_absolute());
        self.bytes(args, vec![], TEXT_BYTES_MAX)
            .and_then(string)
            .with_context(|| format!("git {}", args.first().unwrap_or(&"operation")))
    }

    pub fn bytes(&self, args: &[&str], input: Vec<u8>, limit: usize) -> Result<Vec<u8>> {
        assert!(self.root.is_absolute());
        let empty = input.is_empty();
        let load = || {
            run(
                command(&self.root, |git| git.args(args)),
                input,
                limit,
                GIT_TIMEOUT_SECS,
            )
        };
        let bytes = if empty {
            self.objects.read(args, limit, load)?
        } else {
            load()?
        };
        assert!(bytes.len() <= limit);
        Ok(bytes)
    }

    pub fn base(&self) -> Result<Base> {
        let args = ["rev-parse", "HEAD^{commit}", "--abbrev-ref=loose", "HEAD"];
        let told = self.git(&args).context("commit the project first")?;
        let told = told.split_once('\n').context("unreadable commit")?;
        let (head, branch) = (told.0.to_owned(), told.1.to_owned());
        ensure!(branch != "HEAD", "switch to a local branch");
        assert!(!head.contains(char::is_whitespace));
        assert!(!branch.is_empty());
        assert!(matches!(head.len(), 40 | 64));
        Ok(Base { branch, head })
    }

    pub(crate) fn has(&self, commit: &str, head: &str) -> bool {
        assert!(matches!(commit.len(), 40 | 64));
        assert!(commit.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(self.root.is_absolute());
        self.git(&["merge-base", "--is-ancestor", commit, head])
            .is_ok()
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
        made_ms: u64,
    ) -> Result<(String, String)> {
        assert!(id > 0);
        assert!(changes.iter().all(|change| !change.path.is_empty()));
        let path = changes.first().context("missing edit")?.path.clone();
        let tree = self.stage_tree(&base.head, &changes)?;
        self.publish_tree(base, &tree, &path, id, made_ms)
    }

    pub(crate) fn stage_tree(
        &self,
        onto: &str,
        changes: &[crate::project::Patch],
    ) -> Result<String> {
        assert!(!changes.is_empty());
        let dir = scratch()?;
        let index = dir.path().join("index");
        assert_eq!(index.parent(), Some(dir.path()));
        assert_ne!(index, self.root.join(".git/index"));
        let stage = |args: &[&str]| {
            assert!(matches!(
                args.first(),
                Some(&"read-tree" | &"update-index" | &"write-tree")
            ));
            let git = command(&self.root, |cmd| {
                cmd.env("GIT_INDEX_FILE", &index).args(args);
                assert!(cmd.get_envs().any(|(name, path)| {
                    name == "GIT_INDEX_FILE" && path == Some(index.as_os_str())
                }));
                cmd
            });
            text(git, vec![])
        };
        stage(&["read-tree", onto])?;
        for change in changes {
            let blob = text(
                command(&self.root, |git| git.args(["hash-object", "-w", "--stdin"])),
                change.contents.clone().into_bytes(),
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
        ensure!(
            tree.len() == onto.len() && tree.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid write-tree response"
        );
        Ok(tree)
    }

    pub(crate) fn publish_tree(
        &self,
        base: &Base,
        tree: &str,
        path: &str,
        id: u64,
        made_ms: u64,
    ) -> Result<(String, String)> {
        assert_eq!(tree.len(), base.head.len());
        assert!(tree.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let made = format!("@{} +0000", made_ms / 1000);
        let commit = text(
            command(&self.root, |git| {
                git.env("GIT_AUTHOR_NAME", "Symbiote")
                    .env("GIT_COMMITTER_NAME", "Symbiote")
                    .env("GIT_AUTHOR_EMAIL", "symbiote@localhost")
                    .env("GIT_COMMITTER_EMAIL", "symbiote@localhost")
                    .envs([("GIT_AUTHOR_DATE", &made), ("GIT_COMMITTER_DATE", &made)])
                    .args([
                        "-c",
                        "commit.gpgSign=false",
                        "commit-tree",
                        tree,
                        "-p",
                        &base.head,
                    ])
            }),
            format!("repair({id}): {path}\n").into_bytes(),
        )?;
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid commit-tree response"
        );
        let branch = format!("symbiote/{id}-{}", &commit[..BRANCH_PREFIX_LENGTH]);
        assert!(branch.starts_with("symbiote/"));
        assert!(!branch.contains(".."));
        self.git(&["update-ref", &format!("refs/heads/{branch}"), &commit])?;
        Ok((branch, commit))
    }

    pub(crate) fn can_land(&self, base: &Base, commit: &str) -> Result<()> {
        assert_ne!(base.head, commit);
        assert!(!base.branch.is_empty());
        ensure!(
            commit.len() == base.head.len() && commit.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid commit"
        );
        ensure!(
            self.git(&["rev-parse", &format!("{commit}^")])? == base.head,
            "unexpected parent"
        );
        ensure!(
            self.base()? == *base,
            "base changed, leaving the proposal on its branch"
        );
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(self.upstream_current()?, "remote branch changed");
        Ok(())
    }

    pub(crate) fn land(&self, commit: &str) -> Result<()> {
        assert!(!commit.is_empty());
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
