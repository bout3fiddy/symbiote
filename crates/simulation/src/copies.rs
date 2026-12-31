use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use symbiote_core::FileEdit;
use symbiote_engine::process::{self, Ran};
use symbiote_engine::{SOURCE_BYTES_MAX, bounded};
use symbiote_providers::machine::Machine;

const STARTED: &str = "symbiote:started\n";
const CHECK: &str = "exec python3 .symbiote-run.py";
const FREE: &str = "99999999999\n";
const OWN_SECS: u64 = 60;
const COPIES_MAX: usize = 4096;
const NOTE_BYTES_MAX: usize = 64 * 1024;
const _: () = assert!(STARTED.len() < NOTE_BYTES_MAX);

thread_local! {
    pub(crate) static FULL: Cell<bool> = const { Cell::new(false) };
    pub(crate) static HANDED: RefCell<Option<Vec<FileEdit>>> = const { RefCell::new(None) };
}

pub(crate) static FOLDERS: Folders = Folders("copies");
pub(crate) static PROPOSALS: Folders = Folders("proposals");
pub(crate) static ASIDE: Folders = Folders("aside");

pub(crate) struct Folders(&'static str);

pub(crate) fn hand_in(answer: &Value) {
    let edits = serde_json::from_value::<Vec<FileEdit>>(answer["edits"].clone());
    HANDED.set(edits.ok());
}

fn said(text: &str) -> Ran {
    assert!(text.is_empty() || text.ends_with('\n'));
    Ran {
        code: 0,
        head: text.into(),
        tail: vec![],
        size: text.len(),
    }
}

pub(crate) fn own(folder: &Path, args: &[&str]) -> Result<()> {
    assert!(folder.is_absolute());
    let command = process::tool(args[0], |cmd| cmd.args(&args[1..]).current_dir(folder));
    process::run(command, vec![], NOTE_BYTES_MAX, OWN_SECS).map(drop)
}

impl Folders {
    pub(crate) fn root(&self) -> PathBuf {
        assert!(!self.0.is_empty());
        std::env::temp_dir().join(format!("symbiote-{}-{}", std::process::id(), self.0))
    }

    pub(crate) fn names(&self) -> Result<Vec<String>> {
        let entries = fs::read_dir(self.root())?.take(COPIES_MAX);
        let names = entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()));
        let names = names.collect::<Result<Vec<_>>>()?;
        ensure!(names.len() < COPIES_MAX, "too many copies");
        Ok(names)
    }

    pub(crate) fn project(&self, name: &str) -> PathBuf {
        assert!(!name.is_empty());
        assert!(!name.contains('/'));
        self.root().join(name).join("home/project")
    }

    pub(crate) fn clear(&self) -> Result<()> {
        if self.root().try_exists()? {
            fs::remove_dir_all(self.root())?;
        }
        assert!(!self.root().exists());
        Ok(())
    }

    fn change(&self, args: &[&str]) -> Result<()> {
        let name = args[args.len() - 1];
        let (folder, passing) = (self.root().join(name), format!(".{name}"));
        ensure!(folder.exists() == (args[0] == "drop"), "{args:?}");
        match args {
            ["new", _] => fs::create_dir_all(self.project(name)).map_err(Into::into),
            ["publish", old, _] => fs::rename(self.root().join(old), folder).map_err(Into::into),
            ["from", base, _] => {
                own(&self.root(), &["cp", "-pR", base, &passing])?;
                fs::rename(self.root().join(passing), folder).map_err(Into::into)
            }
            ["drop", _] => {
                fs::rename(folder, self.root().join(&passing))?;
                fs::remove_dir_all(self.root().join(passing)).map_err(Into::into)
            }
            _ => bail!("unknown {args:?}"),
        }
    }

    fn run(&self, name: &str, command: &[&str], given: (Vec<u8>, [usize; 2], u64)) -> Result<Ran> {
        let folder = self.project(name);
        let (input, kept, secs) = given;
        ensure!(folder.is_dir(), "no copy {name}");
        if command[command.len() - 1].contains("git diff --cached") {
            let original = input.split(|byte| *byte == b'\n').next();
            hand(
                &folder,
                std::str::from_utf8(original.context("no commit")?)?,
            )?;
        }
        let path = std::env::var_os("PATH").context("PATH missing")?;
        let home = folder.parent().context("no home")?;
        let tmp = tempfile::tempdir()?;
        let mut command = command.to_vec();
        let portable;
        if cfg!(target_os = "macos")
            && let Some(last) = command.last_mut()
            && last.contains("CACHEDIR.TAG")
            && last.contains("--one-file-system")
        {
            portable = last.replace("--one-file-system", "-x");
            *last = &portable;
        }
        let shell = process::tool(command[0], |shell| {
            shell
                .args(&command[1..])
                .current_dir(&folder)
                .env_clear()
                .env("PATH", &path)
                .env("HOME", home)
                .env("TMPDIR", tmp.path())
                .env("SYMBIOTE_TMP", tmp.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
        });
        process::ended(shell, input, kept, secs)
    }
}

fn hand(folder: &Path, original: &str) -> Result<()> {
    if original.ends_with('^') {
        return Ok(());
    }
    let Some(edits) = HANDED.take() else {
        return Ok(());
    };
    own(folder, &["git", "reset", "-q", "--hard", original])?;
    own(folder, &["git", "clean", "-fdq"])?;
    for edit in &edits {
        let path = folder.join(&edit.path);
        let before = bounded(&path, SOURCE_BYTES_MAX).unwrap_or_default();
        let before = String::from_utf8(before)?;
        let after = if edit.before.is_empty() {
            let parts = [before.trim_end(), edit.after.trim()];
            let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
            parts.join("\n\n") + "\n"
        } else {
            before.replacen(&edit.before, &edit.after, 1)
        };
        if after != before {
            fs::create_dir_all(path.parent().context("no folder")?)?;
            fs::write(path, after)?;
        }
    }
    HANDED.set(Some(edits));
    Ok(())
}

impl Machine for Folders {
    fn check_home(&self) -> Result<PathBuf> {
        let home = self.root().join("checks");
        fs::create_dir_all(&home)?;
        Ok(home)
    }

    fn check_room(&self) -> (u64, u64) {
        assert!(!self.0.is_empty());
        (u64::MAX, 0)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        assert!(secs > 0);
        fs::create_dir_all(self.root())?;
        match args {
            ["run", _, "on", ..] => Ok(said(STARTED)),
            [
                verb @ ("run" | "check" | "idle"),
                name,
                "off",
                _,
                command @ ..,
            ] => {
                let command = match command {
                    [first, rest @ ..]
                        if *verb == "check" && first.starts_with("SYMBIOTE_BYTES=") =>
                    {
                        rest
                    }
                    _ => command,
                };
                let is_check = command[command.len() - 1].ends_with(CHECK);
                assert!(
                    *verb == "idle" || (*verb == "check") == is_check,
                    "another's share: {args:?}"
                );
                self.run(name, command, (input, kept, secs))
            }
            ["end", _] => Ok(said("")),
            ["drop", base] if base.starts_with("base-") => Ok(said("")),
            ["free"] if FULL.get() => Ok(said("0\n")),
            ["list"] if FULL.get() => Ok(said("")),
            ["free"] => Ok(said(FREE)),
            ["list"] => Ok(said(
                &self
                    .names()?
                    .iter()
                    .map(|name| format!("{name}\n"))
                    .collect::<String>(),
            )),
            _ => self.change(args).map(|()| said("")),
        }
    }
}
