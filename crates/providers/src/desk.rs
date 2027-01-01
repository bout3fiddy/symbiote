use crate::machine::{self, Copy, Limits, Machine};
use crate::sandbox::Unavailable;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Instant;
use symbiote_core::{Edit, FileEdit};
use symbiote_engine::process::{KILLED, Ran, TIMED_OUT};
use symbiote_engine::{PROBE_BYTES_MAX, Plan, Snapshot};

const SECS: u64 = 120;
const SECS_MAX: u64 = 900;
const HEAD_BYTES: usize = 12 * 1024;
const TAIL_BYTES: usize = 20 * 1024;
const DIFF_BYTES_MAX: usize = 2 * 1024 * 1024;
const OWN_SECS: u64 = 120;
const LOOK_SECS: u64 = 10;
const LOOK_BYTES_MAX: usize = 64 * 1024;
const COMMAND: &str = "cat >\"$HOME/.command\" && exec bash \"$HOME/.command\" </dev/null";
const WRITE: &str = "set -e; while IFS= read -r path; do IFS= read -r bytes
    case \"$path\" in */*) command -p mkdir -p -- \"${path%/*}\" ;; esac
    command -p head -c \"$bytes\" >\"$path\"; done";
const COMMIT: &str = "git -c core.hooksPath=/dev/null add -A
git -c core.hooksPath=/dev/null -c user.name=symbiote -c user.email=symbiote@localhost \\
    commit -qm symbiote --allow-empty
git rev-parse HEAD";
const DIFF: &str = "set -e; given=(); while IFS= read -r line; do given+=(\"$line\"); done
git -c core.hooksPath=/dev/null add -A
git diff --cached --binary --no-renames --no-color --no-ext-diff --no-textconv \\
    --src-prefix=a/ --dst-prefix=b/ \"${given[0]}\" -- \"${given[@]:1}\"";
const LOOK: &str = "set -e; IFS= read -r original; own=\"$HOME/.look\"
trap 'rm -rf \"$own\"' EXIT; rm -rf \"$own\"; mkdir \"$own\"; cp -p .git/index \"$own/index\"
export GIT_INDEX_FILE=\"$own/index\" GIT_OBJECT_DIRECTORY=\"$own\"
export GIT_ALTERNATE_OBJECT_DIRECTORIES=\"$PWD/.git/objects\"
git -c core.hooksPath=/dev/null -c core.fsmonitor=false add -A
git -c core.fsmonitor=false diff-index --cached -p --no-renames --no-color --no-ext-diff \\
    --no-textconv --src-prefix=a/ --dst-prefix=b/ \"$original\"";
const READ: &str = "IFS= read -r path; cat -- \"$path\"";
pub(crate) const UNCHANGED: &str = "your copy is unchanged: make the fix there";
const LOST: &str = "your copy has no usable Git history any more. Bring it back, the fix is the \
    difference between your files and the commit you started from";
const _: () = {
    assert!(SECS <= SECS_MAX);
    assert!(HEAD_BYTES < TAIL_BYTES);
    assert!(TAIL_BYTES < DIFF_BYTES_MAX);
    assert!(PROBE_BYTES_MAX < DIFF_BYTES_MAX);
};

pub(crate) struct Desk<'a> {
    pub machine: &'a dyn Machine,
    pub place: (&'a Plan, &'a Snapshot),
    pub name: String,
    pub files: &'a BTreeMap<String, String>,
    pub draft: Option<&'a Edit>,
    pub original: Option<String>,
}

fn own(kept: usize) -> Limits {
    assert!(kept > 0);
    assert!(kept <= DIFF_BYTES_MAX);
    Limits {
        kept: [kept, 0],
        secs: OWN_SECS,
        is_online: false,
    }
}

fn parcel(files: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    assert!(files.keys().all(|path| !path.is_empty()));
    let mut parcel = String::new();
    for (path, text) in files {
        ensure!(!path.contains('\n'), "a path with a line break");
        parcel += &format!("{path}\n{}\n{text}", text.len());
    }
    assert_eq!(parcel.is_empty(), files.is_empty());
    Ok(parcel.into_bytes())
}

pub(crate) fn changes(copy: &Copy<'_>, original: &str) -> Result<String> {
    ensure!(
        original.len() >= 40 && original.bytes().all(|c| c.is_ascii_hexdigit()),
        LOST
    );
    let command = LOOK.replace("diff-index", "diff-index --binary");
    let bytes = copy.must(
        &command,
        format!("{original}\n").into(),
        own(DIFF_BYTES_MAX),
    )?;
    let diff = String::from_utf8(bytes)?;
    ensure!(diff.is_empty() || diff.starts_with("diff "), LOST);
    assert!(!copy.name.is_empty());
    assert!(diff.len() <= DIFF_BYTES_MAX);
    Ok(diff)
}

impl<'a> Desk<'a> {
    pub(crate) fn restore(&mut self, patch: String) -> Result<()> {
        assert!(self.original.is_some());
        self.original = None;
        self.draft = None;
        let copy = self.open()?;
        assert!(self.original.is_some());
        let apply = "git -c core.hooksPath=/dev/null apply --allow-empty --whitespace=nowarn";
        copy.must(apply, patch.into_bytes(), own(HEAD_BYTES))?;
        Ok(())
    }

    fn copy(&self) -> Copy<'a> {
        assert!(!self.name.is_empty());
        assert!(!self.name.starts_with("base-"));
        Copy::known(self.machine, self.name.clone())
    }

    pub(crate) fn base(&self) -> String {
        assert!(!self.name.is_empty());
        let base = machine::base(self.place.0);
        assert_ne!(base, self.name);
        base
    }

    pub(crate) fn is_there(&self) -> Result<bool> {
        assert!(self.original.is_some());
        assert!(!self.name.is_empty());
        let is_there = machine::names(self.machine)?.contains(&self.name);
        if is_there {
            self.copy().end()?;
            ensure!(machine::has_room(self.machine)?, Unavailable::FULL);
        }
        Ok(is_there)
    }

    pub(crate) fn open(&mut self) -> Result<Copy<'a>> {
        if self.original.is_some() {
            return Ok(self.copy());
        }
        let (plan, snapshot) = self.place;
        machine::prepare(self.machine, plan, snapshot)?;
        self.close()?;
        let copy = Copy::of(self.machine, plan, self.name.clone())?;
        let place = |files: &BTreeMap<String, String>| {
            let script = format!("{WRITE}\n{COMMIT}");
            copy.must(&script, parcel(files)?, own(HEAD_BYTES))
        };
        let mut probes = self.files.clone();
        probes.retain(|path, _| path.starts_with(&snapshot.probe_path));
        if !probes.is_empty() && probes.len() < self.files.len() {
            place(&probes)?;
        }
        let commit = String::from_utf8(place(self.files)?)?;
        let commit = commit.trim().to_owned();
        assert!(commit.len() >= 40);
        assert!(commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if let Some(edit) = self.draft
            && let Some(mut draft) = snapshot.patched(plan, edit)
        {
            draft.retain(|file| edit.edits.iter().any(|own| own.path == file.path));
            let draft = draft.into_iter().map(|file| (file.path, file.contents));
            copy.must(WRITE, parcel(&draft.collect())?, own(HEAD_BYTES))?;
        }
        self.original = Some(commit);
        Ok(copy)
    }

    pub(crate) fn close(&self) -> Result<()> {
        assert!(!self.name.is_empty());
        assert!(!self.name.starts_with("base-"));
        if machine::names(self.machine)?.contains(&self.name) {
            self.copy().drop()?;
        }
        Ok(())
    }

    pub(crate) fn run(&mut self, command: &str, secs: Option<u64>) -> Result<(String, i32)> {
        assert!(!command.is_empty());
        let limits = Limits {
            kept: [HEAD_BYTES, TAIL_BYTES],
            secs: secs.unwrap_or(SECS).clamp(1, SECS_MAX),
            is_online: false,
        };
        let copy = self.open()?;
        let started = Instant::now();
        let shell = self.place.0.recipe.opening().to_owned() + COMMAND;
        let ran = copy.run(&shell, command.into(), limits)?;
        let is_late = started.elapsed().as_secs() >= limits.secs;
        let why = match ran.code {
            TIMED_OUT if is_late => format!(". Ended by the machine after {} s", limits.secs),
            KILLED => ". It was killed, most often because it needed too much memory".into(),
            _ => String::new(),
        };
        assert!(ran.size >= ran.head.len() + ran.tail.len());
        Ok((told(&ran, &why), ran.code))
    }

    pub(crate) fn look(&self) -> Option<String> {
        assert!(!self.name.is_empty());
        let original = self.original.as_ref()?;
        assert!(original.len() >= 40);
        assert!(original.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let limits = Limits {
            secs: LOOK_SECS,
            ..own(LOOK_BYTES_MAX)
        };
        let ran = self
            .copy()
            .run(LOOK, format!("{original}\n").into(), limits);
        let ran = ran.ok().filter(|ran| ran.code == 0)?;
        let said = String::from_utf8_lossy(&ran.head).into_owned();
        Some(said).filter(|said| said.is_empty() || said.starts_with("diff "))
    }

    pub(crate) fn after(&mut self, command: &str) -> Result<(i32, Option<Vec<FileEdit>>)> {
        assert!(!self.files.is_empty());
        assert!(!command.is_empty());
        assert!(!self.name.starts_with("talk-"), "a copy that is kept");
        let ran = self.open()?.run(command, vec![], own(HEAD_BYTES))?;
        if ran.code != 0 {
            return Ok((ran.code, None));
        }
        let original = self.original.as_ref().context("no original")?;
        let own_files = self.files.keys();
        let own_files = own_files.map(|path| format!(":(top,literal){path}\n"));
        let given = format!("{original}^\n{}", own_files.collect::<String>());
        let is_own = |edit: &FileEdit| self.files.contains_key(&edit.path);
        let edits = self.difference(given)?.ok();
        Ok((0, edits.filter(|edits| edits.iter().all(is_own))))
    }

    pub(crate) fn edits(&mut self) -> Result<Result<Vec<FileEdit>, String>> {
        self.open()?;
        let original = self.original.as_ref().context("no original")?;
        let own_files = self.files.keys();
        let own_files = own_files.map(|path| format!(":(exclude,top,literal){path}\n"));
        self.difference(format!("{original}\n.\n{}", own_files.collect::<String>()))
    }

    pub(crate) fn file(&mut self, path: &str) -> Result<Result<String, String>> {
        assert!(!path.is_empty());
        assert!(!path.starts_with('/'));
        let copy = self.open()?;
        let ran = copy.run(READ, format!("{path}\n").into(), own(PROBE_BYTES_MAX))?;
        ensure!(ran.code != KILLED, machine::CROWDED);
        if ran.code != 0 {
            return Ok(Err(format!("your copy has no file {path}")));
        }
        if ran.size > ran.head.len() {
            let size = ran.size;
            return Ok(Err(format!(
                "{path} has {size} bytes, and {PROBE_BYTES_MAX} are the most"
            )));
        }
        let text = String::from_utf8(ran.head);
        Ok(text.map_err(|_| format!("{path} is not UTF-8")))
    }

    fn difference(&self, given: String) -> Result<Result<Vec<FileEdit>, String>> {
        assert!(self.original.is_some());
        assert!(given.ends_with('\n'), "bash drops an open line");
        let copy = self.copy();
        let ran = copy.run(DIFF, given.into(), own(DIFF_BYTES_MAX))?;
        ensure!(ran.code != KILLED, machine::CROWDED);
        if ran.code != 0 {
            let said = String::from_utf8_lossy(&ran.head);
            return Ok(Err(format!("{LOST}. Git said: {said:.400}")));
        }
        if ran.size > ran.head.len() {
            let size = ran.size;
            return Ok(Err(format!(
                "the difference has {size} bytes: remove what is no fix"
            )));
        }
        assert_eq!(ran.size, ran.head.len());
        let Ok(said) = String::from_utf8(ran.head) else {
            return Ok(Err("the difference is not UTF-8: write text only".into()));
        };
        if said.trim().is_empty() {
            return Ok(Err(UNCHANGED.into()));
        }
        let (plan, snapshot) = self.place;
        let edits = snapshot.edits(plan, &said);
        Ok(edits.map_err(|why| format!("{why:#}")))
    }
}

fn told(ran: &Ran, why: &str) -> String {
    let [head, tail] = [&ran.head, &ran.tail].map(|part| String::from_utf8_lossy(part));
    let left_out = ran.size - ran.head.len() - ran.tail.len();
    let cut = match left_out {
        0 => String::new(),
        _ => format!("\n[{left_out} bytes left out here]\n"),
    };
    let told = format!("exit {}{why}\n{head}{cut}{tail}", ran.code);
    assert!(told.starts_with("exit "));
    assert!(left_out > 0 || cut.is_empty());
    told
}

pub(crate) fn asked(arguments: &str) -> Option<(String, Option<u64>)> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    let command = args["command"]
        .as_str()
        .filter(|text| !text.trim().is_empty())?;
    assert!(!command.is_empty());
    let secs = &args["seconds"];
    let secs = secs.as_u64().or_else(|| secs.as_str()?.parse().ok());
    assert!(args.is_object());
    Some((command.to_owned(), secs))
}
