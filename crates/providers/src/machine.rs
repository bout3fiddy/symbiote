use crate::sandbox::{OUTPUT_BYTES_MAX, Unavailable, archive};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_engine::process::{self, KILLED, Ran, TIMED_OUT, is_gone};
use symbiote_engine::{
    Origin, Plan, RUNNER, Snapshot, forget_closed, open_copies, open_runs, storage_home,
};

const TOOL: &str = "/usr/local/sbin/copy";
const STARTED: &[u8] = b"symbiote:started\n";
const WAIT_SECS: u64 = 60;
const BUSY: i32 = 75;
const VERB_SECS: u64 = 120;
const PREPARE_SECS: u64 = 1500;
const CHECK_SECS: u64 = 3000;
const SPARE_BYTES: u64 = 512 * 1024 * 1024;
const BASES_SPARE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const NAME_CHARS: usize = 12;
const LOCK_CHARS: usize = "base-0000".len();
const NOTE_BYTES_MAX: usize = 4 * 1024;
const NAMES_BYTES_MAX: usize = 4 * 1024 * 1024;
const MACHINE: Unavailable = Unavailable::MACHINE;
const FULL: Unavailable = Unavailable("machine_out_of_disk");
const CROWDED: Unavailable = Unavailable("machine_out_of_memory");
const LATE: Unavailable = Unavailable("check_timed_out");
const FAULTS: [(&str, Unavailable); 5] = [
    ("timed_out", LATE),
    ("killed", CROWDED),
    ("busy", Unavailable::BUSY),
    ("not_started", Unavailable("check_cannot_start")),
    ("disk_full", FULL),
];
const FAULT: &str = "SYMBIOTE_FAULT=";
const START: &str = "exec 2>&1; printf 'symbiote:started\\n'; eval \"$1\"";
const UNPACK: &str = "set -e; tar -xzmf -; git init -q -b main
    git -c core.hooksPath=/dev/null add -Af .
    git -c core.hooksPath=/dev/null -c user.name=symbiote -c user.email=symbiote@localhost \\
    commit -qm project";
const PREPARE: &str = "set -e; cat >.symbiote-run.py; python3 .symbiote-run.py
    git ls-files -o --exclude-standard --directory | sed 's|^|/|' >>.git/info/exclude
    git -c core.hooksPath=/dev/null -c user.name=symbiote -c user.email=symbiote@localhost \\
    commit -qam ready --allow-empty";
const CHECK: &str = "set -e; git ls-files -z | xargs -0r rm -f --
    tar -xzmf -; exec python3 .symbiote-run.py";
const RESOLVE: &str = "set -e; cat >.symbiote-resolve.py; python3 -I .symbiote-resolve.py";
const RESOLVED_BYTES_MAX: usize = 4 * 1024 * 1024;
const _: () = {
    assert!(RUNNER.len() == ".symbiote-run.py".len());
    assert!(WAIT_SECS < VERB_SECS);
    assert!(VERB_SECS < PREPARE_SECS);
    assert!(SPARE_BYTES > 0);
    assert!(SPARE_BYTES < BASES_SPARE_BYTES);
};

static NEXT: AtomicU64 = AtomicU64::new(0);

thread_local!(static NEEDED: Cell<Option<File>> = const { Cell::new(None) });

pub trait Machine: Sync {
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran>;
}

pub struct Vm;

impl Machine for Vm {
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        assert!(secs > WAIT_SECS);
        let mut tool = Command::new("sudo");
        let tool = tool.args(["-n", TOOL]).args(args).current_dir("/");
        process::ended(tool, input, kept, secs)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub kept: [usize; 2],
    pub secs: u64,
    pub is_online: bool,
}

pub(crate) struct Copy<'a> {
    machine: &'a dyn Machine,
    pub name: String,
    pub verb: &'static str,
}

pub(crate) fn digest(value: &Value) -> String {
    let mut hash = format!("{:x}", Sha256::digest(value.to_string()));
    hash.truncate(NAME_CHARS);
    assert_eq!(hash.len(), NAME_CHARS);
    assert!(hash.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    hash
}

pub(crate) fn passing() -> String {
    let nr = NEXT.fetch_add(1, Ordering::Relaxed);
    assert!(std::process::id() > 0);
    assert!(nr < u64::MAX);
    format!("temp-{}-{nr}", std::process::id())
}

pub fn kept(own: &Origin, who: &str, files: &BTreeMap<String, String>) -> String {
    assert!(own.run > 0);
    assert!(!who.is_empty());
    let project = digest(&json!(own.project));
    format!(
        "talk-{project}-{}-{}",
        own.run,
        digest(&json!([who, files]))
    )
}

fn verb(machine: &dyn Machine, args: &[&str]) -> Result<String> {
    assert!(args.iter().all(|arg| !arg.is_empty()));
    let ran = machine.call(args, vec![], [NAMES_BYTES_MAX, 0], VERB_SECS);
    let ran = ran.context(MACHINE)?;
    let why = || format!("copy {} exited with {}", args[0], ran.code);
    ensure!(ran.code == 0, anyhow!(why()).context(MACHINE));
    ensure!(ran.head.len() == ran.size, "too many copies");
    Ok(String::from_utf8(ran.head)?)
}

pub(crate) fn names(machine: &dyn Machine) -> Result<Vec<String>> {
    let names = verb(machine, &["list"])?;
    let names: Vec<_> = names.lines().map(str::to_owned).collect();
    assert!(names.iter().all(|name| !name.is_empty()));
    assert!(names.iter().all(|name| !name.contains('/')));
    Ok(names)
}

fn free(machine: &dyn Machine) -> Result<u64> {
    let free = verb(machine, &["free"])?.trim().parse()?;
    assert!(free < u64::MAX);
    Ok(free)
}

impl<'a> Copy<'a> {
    pub(crate) fn known(machine: &'a dyn Machine, name: String) -> Self {
        assert!(!name.is_empty());
        assert!(!name.starts_with('-'));
        Self {
            machine,
            name,
            verb: "run",
        }
    }

    pub(crate) fn of(machine: &'a dyn Machine, plan: &Plan, name: String) -> Result<Self> {
        let (copy, base) = (Self::known(machine, name), base(plan));
        assert_ne!(copy.name, base);
        assert!(!copy.name.starts_with("base-"));
        verb(machine, &["from", &base, &copy.name])?;
        Ok(copy)
    }

    pub(crate) fn end(&self) -> Result<()> {
        assert!(!self.name.is_empty());
        assert!(!self.name.starts_with("base-"));
        verb(self.machine, &["end", &self.name]).map(drop)
    }

    pub(crate) fn drop(self) -> Result<()> {
        assert!(!self.name.is_empty());
        assert!(!self.name.starts_with("base-"));
        verb(self.machine, &["drop", &self.name]).map(drop)
    }

    pub(crate) fn run(&self, command: &str, input: Vec<u8>, limits: Limits) -> Result<Ran> {
        assert!(!command.is_empty());
        let Limits {
            kept: [head, tail],
            secs,
            is_online,
        } = limits;
        let net = ["off", "on"][usize::from(is_online)];
        let shown = secs.to_string();
        let args = [
            self.verb, &self.name, net, &shown, "bash", "-c", START, "bash", command,
        ];
        let kept = [head + STARTED.len(), tail];
        let ran = self.machine.call(&args, input, kept, secs + WAIT_SECS);
        let mut ran = ran.context(MACHINE)?;
        if self.verb == "idle" && ran.code == BUSY {
            return Err(Unavailable::BUSY.into());
        }
        ensure!(ran.head.starts_with(STARTED), MACHINE);
        ran.head.drain(..STARTED.len());
        ran.size -= STARTED.len();
        assert!(ran.head.len() <= head);
        Ok(ran)
    }

    pub(crate) fn fault(&self, ran: &Ran) -> Result<Option<Unavailable>> {
        if ran.code == 0 {
            return Ok(None);
        }
        if ran.code == KILLED {
            return Ok(Some(CROWDED));
        }
        assert!(ran.head.len() <= ran.size);
        Ok((free(self.machine)? < SPARE_BYTES).then_some(FULL))
    }

    pub(crate) fn must(&self, command: &str, input: Vec<u8>, limits: Limits) -> Result<Vec<u8>> {
        assert_eq!(limits.kept[1], 0);
        let ran = self.run(command, input, limits)?;
        assert!(ran.tail.is_empty());
        if let Some(fault) = self.fault(&ran)? {
            return Err(fault.into());
        }
        let said = String::from_utf8_lossy(&ran.head);
        let told = said.lines().find_map(|line| line.strip_prefix(FAULT));
        let known = FAULTS.iter().find(|(name, _)| told == Some(name));
        if let Some((_, fault)) = known.filter(|_| ran.code != 0) {
            return Err((*fault).into());
        }
        ensure!(ran.code != TIMED_OUT || self.verb != "check", LATE);
        ensure!(ran.code == 0, "exited with {}: {said:.2000}", ran.code);
        ensure!(ran.size == ran.head.len(), "oversized output");
        Ok(ran.head)
    }
}

pub(crate) fn base(plan: &Plan) -> String {
    let (recipe, undo) = (&plan.recipe, plan.undo.as_ref());
    let undo = undo.map(|undo| &undo.commit);
    assert!(!plan.base.head.is_empty());
    assert!(recipe.setup.iter().all(|command| !command.is_empty()));
    let mut same = json!([plan.base.head, recipe.runtime, recipe.setup, undo]);
    if let (Some(parts), Some(installed)) = (same.as_array_mut(), &plan.installed) {
        let files = installed.files.iter();
        let files: Vec<_> = files.map(|file| (&file.path, &file.contents)).collect();
        parts.push(json!(files));
    }
    format!("base-{}", digest(&same))
}

fn lock_of(base: &str) -> Result<File> {
    assert!(base.starts_with("base-"));
    let few = base.get(..LOCK_CHARS).context("no base")?;
    let locks = storage_home()?.join("bases");
    std::fs::create_dir_all(&locks)?;
    assert!(few.len() > "base-".len());
    Ok(File::create(locks.join(few))?)
}

fn make_room(machine: &dyn Machine, names: &[String]) -> Result<()> {
    assert!(names.len() <= NAMES_BYTES_MAX);
    assert!(names.iter().all(|name| !name.is_empty()));
    for base in names.iter().rev().filter(|name| name.starts_with("base-")) {
        let free = free(machine)?;
        if free >= BASES_SPARE_BYTES {
            break;
        }
        let lock = lock_of(base)?;
        if lock.try_lock().is_ok()
            && let Err(error) = verb(machine, &["drop", base])
        {
            eprintln!("Left {base} with {free} bytes free: {error:#}");
        }
    }
    Ok(())
}

pub(crate) fn prepare(machine: &dyn Machine, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let base = base(plan);
    let lock = lock_of(&base)?;
    lock.lock_shared()?;
    NEEDED.set(Some(lock));
    let bases = names(machine)?;
    make_room(machine, &bases)?;
    if bases.contains(&base) {
        return Ok(());
    }
    let draft = Copy::known(machine, passing());
    let update = plan.installed.as_ref();
    let update = update.map(|new| json!({"before": new.before, "folders": new.folders}));
    let config = json!({"recipe": plan.recipe, "prepare": update});
    let limits = Limits {
        kept: [NOTE_BYTES_MAX, 0],
        secs: PREPARE_SECS,
        is_online: false,
    };
    verb(machine, &["new", &draft.name])?;
    let ready = (|| {
        draft.must(UNPACK, archive(snapshot.path())?, limits)?;
        let is_online = true;
        let script = script(&config)?.into_bytes();
        let limits = Limits {
            is_online,
            ..limits
        };
        draft.must(PREPARE, script, limits)?;
        verb(machine, &["publish", &draft.name, &base])
    })();
    let bases = names(machine)?;
    assert!(base.starts_with("base-"));
    if ready.is_err() || !bases.contains(&base) {
        let _ = draft.drop();
    }
    ensure!(
        ready.is_ok() || bases.contains(&base),
        ready
            .err()
            .context("no reason")?
            .context("sandbox preparation failed")
    );
    Ok(())
}

pub(crate) fn resolve(machine: &dyn Machine, root: &Path, config: &Value) -> Result<String> {
    let script = configured(config, include_str!("resolve.py"))?.into_bytes();
    let draft = Copy::known(machine, passing());
    let limits = Limits {
        kept: [NOTE_BYTES_MAX, 0],
        secs: PREPARE_SECS,
        is_online: false,
    };
    let files = archive(root)?;
    assert!(!files.is_empty());
    verb(machine, &["new", &draft.name])?;
    let ran = draft.must(UNPACK, files, limits).and_then(|_| {
        let limits = Limits {
            kept: [RESOLVED_BYTES_MAX, 0],
            is_online: true,
            ..limits
        };
        draft.must(RESOLVE, script, limits)
    });
    draft.drop()?;
    let resolved = String::from_utf8(ran.context("the update was not resolved")?)?;
    assert!(resolved.len() <= RESOLVED_BYTES_MAX);
    Ok(resolved)
}

pub(crate) fn script(config: &Value) -> Result<String> {
    configured(config, include_str!("runner.py"))
}

fn configured(config: &Value, runner: &str) -> Result<String> {
    assert!(config.is_object());
    let quoted = serde_json::to_string(&config.to_string())?;
    let script = format!("import json\nconfig = json.loads({quoted})\n{runner}");
    assert!(script.contains(runner));
    assert!(script.len() > runner.len());
    Ok(script)
}

pub fn tidy(machine: &dyn Machine, project: &str, run: Option<u64>) -> Result<()> {
    assert!(!project.is_empty());
    let own = format!("talk-{}-", digest(&json!(project)));
    forget_closed(project)?;
    let names = names(machine)?;
    let (open, runs) = (open_copies(project)?, open_runs(project)?);
    assert!(open.iter().all(|name| name.starts_with(&own)));
    let is_of_another = |name: &str| {
        let nr = name
            .strip_prefix(&own)
            .and_then(|name| name.split_once('-'));
        let nr = nr.and_then(|(nr, _)| nr.parse().ok());
        nr.is_none_or(|nr| run.is_some_and(|run| run != nr) && runs.contains(&nr))
    };
    let is_left = |name: &&String| {
        let mut parts = name.split('-');
        let maker = parts
            .next()
            .filter(|kind| *kind == "temp")
            .and(parts.next());
        !is_of_another(name) && !open.contains(name) || maker.is_some_and(is_gone)
    };
    for name in names.iter().filter(is_left) {
        if let Err(error) = Copy::known(machine, name.clone()).drop() {
            eprintln!("Left {name}: {error:#}");
        }
    }
    Ok(())
}

pub(crate) fn check(machine: &dyn Machine, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
    assert!(root.join(RUNNER).is_file());
    let limits = Limits {
        kept: [OUTPUT_BYTES_MAX, 0],
        secs: CHECK_SECS,
        is_online: false,
    };
    let files = archive(root)?;
    assert!(!files.is_empty());
    std::fs::create_dir_all(&plan.project)?;
    let turn = File::create(Path::new(&plan.project).join("check.lock"))?;
    turn.lock()?;
    let name = format!(
        "temp-{}-{}",
        std::process::id(),
        digest(&json!(plan.project))
    );
    if names(machine)?.contains(&name) {
        Copy::known(machine, name.clone()).drop()?;
    }
    let mut copy = Copy::of(machine, plan, name)?;
    copy.verb = "check";
    let output = copy.must(CHECK, files, limits);
    copy.drop()?;
    output
}
