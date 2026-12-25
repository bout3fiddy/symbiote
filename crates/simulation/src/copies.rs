use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use symbiote_core::FileEdit;
use symbiote_engine::process::{self, Ran};
use symbiote_providers::machine::Machine;

const STARTED: &str = "symbiote:started\n";
const FREE: &str = "99999999999\n";
const OWN_SECS: u64 = 60;
const NOTE_BYTES_MAX: usize = 64 * 1024;
const _: () = assert!(STARTED.len() < NOTE_BYTES_MAX);

thread_local! {
    static HANDED: RefCell<Option<Vec<FileEdit>>> = const { RefCell::new(None) };
}

pub(crate) static FOLDERS: Folders = Folders(Mutex::new(vec![]));

pub(crate) struct Folders(Mutex<Vec<String>>);

pub(crate) fn hand_in(answer: &Value) {
    let edits = serde_json::from_value::<Vec<FileEdit>>(answer["edits"].clone());
    HANDED.set(edits.ok());
}

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("symbiote-copies-{}", std::process::id()))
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

fn own(folder: &Path, args: &[&str]) -> Result<()> {
    assert!(folder.is_absolute());
    let mut command = Command::new(args[0]);
    let command = command.args(&args[1..]).current_dir(folder);
    process::run(command, vec![], NOTE_BYTES_MAX, OWN_SECS).map(drop)
}

impl Folders {
    pub(crate) fn names(&self) -> Vec<String> {
        let names = self.0.lock().expect("no panic with the names");
        names.iter().rev().cloned().collect()
    }

    pub(crate) fn project(&self, name: &str) -> PathBuf {
        assert!(!name.is_empty());
        assert!(!name.contains('/'));
        root().join(name).join("home/project")
    }

    pub(crate) fn clear(&self) -> Result<()> {
        let names = std::mem::take(&mut *self.0.lock().expect("no panic with the names"));
        assert!(names.iter().all(|name| root().join(name).exists()));
        assert!(names.iter().any(|name| name.starts_with("base-")));
        fs::remove_dir_all(root()).map_err(Into::into)
    }

    fn change(&self, args: &[&str]) -> Result<()> {
        let mut names = self.0.lock().expect("no panic with the names");
        let name = args[args.len() - 1].to_owned();
        let is_known = names.contains(&name);
        ensure!(is_known == (args[0] == "drop"), "{args:?}");
        let folder = root().join(&name);
        match args {
            ["new", _] => fs::create_dir_all(self.project(&name))?,
            ["publish", old, _] => {
                names.retain(|name| name != old);
                fs::rename(root().join(old), folder)?;
            }
            ["from", base, _] => own(&root(), &["cp", "-R", base, &name])?,
            ["drop", _] => fs::remove_dir_all(folder)?,
            _ => bail!("unknown {args:?}"),
        }
        names.retain(|known| *known != name);
        if args[0] != "drop" {
            names.push(name);
        }
        Ok(())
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
        let mut shell = Command::new(command[0]);
        let shell = shell.args(&command[1..]).current_dir(&folder).env_clear();
        let home = folder.parent().context("no home")?;
        let shell = shell.env("PATH", path).env("HOME", home);
        process::ended(shell.env("GIT_CONFIG_NOSYSTEM", "1"), input, kept, secs)
    }
}

fn hand(folder: &Path, original: &str) -> Result<()> {
    let Some(edits) = HANDED.take() else {
        return Ok(());
    };
    own(folder, &["git", "reset", "-q", "--hard", original])?;
    own(folder, &["git", "clean", "-fdq"])?;
    for edit in &edits {
        let path = folder.join(&edit.path);
        let before = fs::read_to_string(&path).unwrap_or_default();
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
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        assert!(secs > 0);
        fs::create_dir_all(root())?;
        match args {
            ["run", _, "on", ..] => Ok(said(STARTED)),
            ["run", name, "off", _, command @ ..] => self.run(name, command, (input, kept, secs)),
            ["end", _] => Ok(said("")),
            ["drop", base] if base.starts_with("base-") => Ok(said("")),
            ["free"] => Ok(said(FREE)),
            ["list"] => Ok(said(
                &self
                    .names()
                    .iter()
                    .map(|name| format!("{name}\n"))
                    .collect::<String>(),
            )),
            _ => self.change(args).map(|()| said("")),
        }
    }
}
