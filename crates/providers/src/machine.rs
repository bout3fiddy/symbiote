use crate::sandbox::{OUTPUT_BYTES_MAX, Unavailable, archive};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::ControlFlow;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use symbiote_core::schedule::{
    CHECK_BYTES_END, CHECK_MARGIN_BYTES, CheckPlace, CheckResult, CheckRoom, CheckSlots,
    CheckWindow, REACHES, Reach, WORKERS_MAX, check_limit, check_need, learned_peak,
};
use symbiote_engine::process::{self, KILLED, Ran, TIMED_OUT, is_gone};
use symbiote_engine::{
    BudgetStop, Lease, Origin, Plan, RUNNER, Snapshot, forget_closed, open_copies, open_runs,
    storage_home,
};

const TOOL: &str = "/usr/local/sbin/copy";
const AWAY: &str = "SYMBIOTE_AWAY";
const CUT_OFF: i32 = 255;
const STARTED: &[u8] = b"symbiote:started\n";
const WAIT_SECS: u64 = 60;
const BUSY: i32 = 75;
const VERB_SECS: u64 = 120;
const PREPARE_SECS: u64 = 1500;
const CHECK_SECS: u64 = 3000;
const SPARE_SECS: u64 = 240;
const PROBE_SECS: u64 = 300;
const REPLAY_SECS: u64 = PROBE_SECS * symbiote_core::REPLAYS as u64;
const EXTRA_MAX: u64 = 2 * (symbiote_core::pile::LISTED_MAX as u64 - 1);
const CHECK_SECS_MAX: u64 = CHECK_SECS + EXTRA_MAX * REPLAY_SECS;
const TURN_POLL: Duration = Duration::from_millis(100);
const TURN_POLLS_MAX: u64 = 2 * CHECK_SECS_MAX * 10;
const SPARE_BYTES: u64 = 512 * 1024 * 1024;
const ROOM_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const TARGET_BYTES: u64 = ROOM_BYTES + 4 * 1024 * 1024 * 1024;
const BASES_MAX: usize = 32;
const TRIMS_MAX: usize = 2;
const RECENT: Duration = Duration::from_secs(60 * 60);
const NAME_CHARS: usize = 12;
const LOCK_CHARS: usize = "base-0000".len();
const NOTE_BYTES_MAX: usize = 4 * 1024;
const NAMES_BYTES_MAX: usize = 4 * 1024 * 1024;
const MACHINE: Unavailable = Unavailable::MACHINE;
pub(crate) const CROWDED: Unavailable = Unavailable("machine_out_of_memory");
pub(crate) const LATE: Unavailable = Unavailable("check_timed_out");
pub(crate) const COPY_GONE: Unavailable = Unavailable("copy_gone");
const FAULTS: [(&str, Unavailable); 5] = [
    ("timed_out", LATE),
    ("killed", CROWDED),
    ("busy", Unavailable::BUSY),
    ("not_started", Unavailable("check_cannot_start")),
    ("disk_full", Unavailable::FULL),
];
const FAULT: &str = "SYMBIOTE_FAULT=";
const START: &str = "exec 2>&1; printf 'symbiote:started\\n'; eval \"$1\"";
const CLEAR: &str = r#"PATH=/usr/bin:/bin
tag='Signature: 8a477f597d28d172789f06886806bc55'
find -P . -xdev -name .git -prune -o -name CACHEDIR.TAG -type f -print0 |
while IFS= read -r -d '' file; do
    dir=${file%/*}
    [ "$dir" != . ] || continue
    printf '%s' "$tag" | cmp -s -n "${#tag}" - "$file" || continue
    git=$(find -P "$dir" -xdev -name .git -print -quit) || continue
    [ -n "$git" ] || rm -rf --one-file-system -- "$dir"
done"#;
const UNPACK: &str = "set -e; tar -xzmf -; git init -q -b main
    mkdir -p .git/info
    git -c core.hooksPath=/dev/null add -Af .
    git -c core.hooksPath=/dev/null -c user.name=symbiote -c user.email=symbiote@localhost \\
    commit -qm project";
const PREPARE: &str = "set -e; cat >.symbiote-run.py; python3 .symbiote-run.py
    git ls-files -o --exclude-standard --directory | sed 's|^|/|' >>.git/info/exclude
    git -c core.hooksPath=/dev/null -c user.name=symbiote -c user.email=symbiote@localhost \\
    commit -qam ready --allow-empty";
const BUILD: &str = "set -e; cat >.symbiote-run.py; python3 -I .symbiote-run.py
    git diff --quiet HEAD --
    git ls-files -o --exclude-standard --directory | sed 's|^|/|' >>.git/info/exclude";
const CHECK: &str = "set -e; umask 022
    new=$PWD/.git/new; mkdir \"$new\"; tar -xzf - -C \"$new\"
    none=$(git hash-object -wt tree /dev/null)
    raw() { GIT_ATTR_SOURCE=$none git -c core.autocrlf=false \"$@\"; }
    laid() { GIT_INDEX_FILE=$new.index raw \"$@\"; }
    laid -C \"$new\" --git-dir=.. --work-tree=. add -Af .
    tree=$(laid write-tree); git read-tree HEAD; raw update-index -q --refresh || :
    raw read-tree --reset -u \"$tree\"
    rm -rf \"$new\" \"$new.index\"; exec python3 .symbiote-run.py";
const RESOLVE: &str = "set -e; cat >.symbiote-resolve.py; python3 -I .symbiote-resolve.py";
const RESOLVED_BYTES_MAX: usize = 4 * 1024 * 1024;
const MEMORY: &[u8] = b"\nsymbiote:memory ";
const MEMORY_LINE_MAX: usize = 128;
const PEAKS_BYTES: usize = REACHES * 8;
const SHADOW_LEASE: &str = "check-shadow.lock";
const _: () = {
    assert!(RUNNER.len() == ".symbiote-run.py".len());
    assert!(WAIT_SECS < VERB_SECS);
    assert!(VERB_SECS < PREPARE_SECS);
    assert!(SPARE_SECS < CHECK_SECS);
    assert!(SPARE_BYTES > 0);
    assert!(SPARE_BYTES < ROOM_BYTES);
    assert!(ROOM_BYTES < TARGET_BYTES);
    assert!(TRIMS_MAX > 1);
    assert!(TRIMS_MAX < BASES_MAX);
    assert!(PEAKS_BYTES == 32);
    assert!(MEMORY_LINE_MAX > MEMORY.len());
};

static NEXT: AtomicU64 = AtomicU64::new(0);

thread_local!(static NEEDED: Cell<Option<Lease>> = const { Cell::new(None) });

pub trait Machine: Sync {
    fn check_home(&self) -> Result<PathBuf> {
        locks()
    }

    fn check_room(&self) -> (u64, u64) {
        let read = |file: &Path| {
            let bytes = symbiote_engine::bounded(file, NOTE_BYTES_MAX).ok()?;
            String::from_utf8(bytes).ok()
        };
        let field = |file: &Path, key: &str| {
            let text = read(file)?;
            let raw = text.lines().find_map(|line| line.strip_prefix(key))?;
            raw.split_whitespace().next()?.parse::<u64>().ok()
        };
        let kb = field(Path::new("/proc/meminfo"), "MemAvailable:");
        let available = kb.unwrap_or(u64::MAX).saturating_mul(1024);
        let slice = Path::new("/sys/fs/cgroup/checks.slice");
        let bytes = |name| field(&slice.join(name), "");
        let Some(limit) = bytes("memory.max") else {
            return (available, 0);
        };
        let usage = bytes("memory.current").unwrap_or_default();
        let cache = field(&slice.join("memory.stat"), "inactive_file ").unwrap_or_default();
        let left = limit.saturating_sub(usage.saturating_sub(cache));
        assert!(left >= limit.saturating_sub(usage));
        assert!(left <= limit.saturating_sub(usage).saturating_add(cache));
        assert!(left <= limit);
        (available.min(left), limit)
    }

    fn talk_lock(&self, name: &str) -> Result<File> {
        assert!(name.starts_with("talk-"));
        assert!(!name.contains('/'));
        lock_of(name)
    }

    fn cleaning_lock(&self) -> Result<File> {
        let home = locks()?;
        assert!(home.is_absolute());
        let path = home.join("cleaning.lock");
        assert_eq!(path.parent(), Some(home.as_path()));
        Ok(File::create(path)?)
    }

    fn resting(&self) -> Vec<String> {
        let repos = symbiote_engine::attached().unwrap_or_default();
        let idle = repos
            .iter()
            .filter(|repo| matches!(repo.running(), Ok(false)));
        let projects: Vec<_> = idle.map(|repo| repo.project()).collect();
        assert!(projects.len() <= repos.len());
        assert!(projects.iter().all(|p| Path::new(p).is_absolute()));
        projects
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran>;
}

pub struct Vm;

impl Machine for Vm {
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(!args.is_empty());
        assert!(secs > WAIT_SECS);
        let away = std::env::var_os(AWAY);
        let mut tool = Command::new(away.as_deref().unwrap_or("sudo".as_ref()));
        if away.is_none() {
            tool.args(["-n", TOOL]);
        }
        let ran = process::ended(tool.args(args).current_dir("/"), input, kept, secs)?;
        ensure!(away.is_none() || ran.code != CUT_OFF, "lost the line");
        Ok(ran)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub kept: [usize; 2],
    pub secs: u64,
    pub is_online: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Used {
    pub held: u64,
    pub own_oom: u64,
}

pub(crate) struct Copy<'a> {
    machine: &'a dyn Machine,
    pub name: String,
    pub verb: &'static str,
    pub limit: Option<u64>,
    pub used: Cell<Option<Used>>,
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

pub fn talk_prefix(project: &str) -> String {
    assert!(!project.is_empty());
    let prefix = format!("talk-{}-", digest(&json!(project)));
    assert!(!prefix.contains('/'));
    prefix
}

pub fn kept(own: &Origin, who: &str, files: &BTreeMap<String, String>) -> String {
    assert!(own.run > 0);
    assert!(!who.is_empty());
    let prefix = talk_prefix(&own.project);
    format!("{prefix}{}-{}", own.run, digest(&json!([who, files])))
}

fn verb(machine: &dyn Machine, args: &[&str]) -> Result<String> {
    assert!(args.iter().all(|arg| !arg.is_empty()));
    let _gate = match args {
        ["new", name] | ["from", _, name] => Some(enter(name)?),
        _ => None,
    };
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
            limit: None,
            used: Cell::new(None),
        }
    }

    pub(crate) fn of(machine: &'a dyn Machine, plan: &Plan, name: String) -> Result<Self> {
        let (copy, base) = (Self::known(machine, name), base(plan));
        assert_ne!(copy.name, base);
        assert!(!copy.name.starts_with("base-"));
        let _held = hold(machine, &base)?;
        ensure!(has_room(machine)?, Unavailable::FULL);
        if plan.recipe.build.is_empty()
            || verb(machine, &["from", &warm(&base), &copy.name]).is_err()
        {
            verb(machine, &["from", &base, &copy.name])?;
        }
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
        let is_check = self.verb == "check";
        assert!(!is_check || tail == 0);
        let spare = if is_check { MEMORY_LINE_MAX } else { 0 };
        let net = ["off", "on"][usize::from(is_online)];
        let shown = secs.to_string();
        let bound = self.limit.map(|bytes| format!("SYMBIOTE_BYTES={bytes}"));
        let mut args = vec![self.verb, &self.name, net, &shown];
        args.extend(bound.as_deref().filter(|_| is_check));
        args.extend(["bash", "-c", START, "bash", command]);
        let kept = [head + STARTED.len() + spare, tail.max(spare)];
        let ran = self.machine.call(&args, input, kept, secs + WAIT_SECS);
        let mut ran = ran.context(MACHINE)?;
        let is_fault = String::from_utf8_lossy(&ran.head).contains(FAULT);
        if self.verb == "idle" && ran.code == BUSY && !is_fault {
            return Err(Unavailable::BUSY.into());
        }
        ensure!(ran.head.starts_with(STARTED), MACHINE);
        ran.head.drain(..STARTED.len());
        ran.size -= STARTED.len();
        if is_check {
            self.used.set(report(&mut ran, head));
        }
        assert!(ran.head.len() <= head);
        assert!(ran.head.len() <= ran.size);
        if ran.code != 0 && free(self.machine)? < SPARE_BYTES {
            return Err(Unavailable::FULL.into());
        }
        Ok(ran)
    }

    pub(crate) fn must(&self, command: &str, input: Vec<u8>, limits: Limits) -> Result<Vec<u8>> {
        assert_eq!(limits.kept[1], 0);
        let ran = self.run(command, input, limits)?;
        assert!(ran.tail.is_empty());
        ensure!(ran.code != KILLED, CROWDED);
        let said = String::from_utf8_lossy(&ran.head);
        let told = said.lines().find_map(|line| line.strip_prefix(FAULT));
        let (told, what) = told.map_or(("", ""), |told| told.split_once(' ').unwrap_or((told, "")));
        let known = FAULTS.iter().find(|(name, _)| told == *name);
        if let Some((_, fault)) = known.filter(|_| ran.code != 0) {
            let error = anyhow::Error::from(*fault);
            return Err(match what {
                "" => error,
                what => error.context(what.to_owned()),
            });
        }
        ensure!(ran.code != TIMED_OUT || self.verb == "run", LATE);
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
    let mut same = vec![
        json!(plan.base.head),
        json!(recipe.runtime),
        json!(recipe.setup),
        json!(undo),
    ];
    if let Some(installed) = &plan.installed {
        let files = installed.files.iter();
        let files: Vec<_> = files.map(|file| (&file.path, &file.contents)).collect();
        same.push(json!({"setup_from": files}));
    }
    if !plan.stand_ins().is_empty() {
        same.push(json!({"stand_ins": plan.stand_ins()}));
    }
    format!("base-{}", digest(&json!(same)))
}

fn locks() -> Result<PathBuf> {
    let mut locks = storage_home()?;
    assert!(locks.is_absolute());
    if std::env::var_os(AWAY).is_some() {
        locks.push("away");
        std::fs::create_dir_all(&locks)?;
    }
    assert!(locks.is_dir());
    Ok(locks)
}

fn lock_of(name: &str) -> Result<File> {
    assert!(!name.contains('/'));
    let key = if name.starts_with("talk-") {
        format!("talk-{}", digest(&json!(name)))
    } else {
        assert!(name.starts_with("base-"));
        name.to_owned()
    };
    let few = key.get(..LOCK_CHARS).context(MACHINE)?;
    let locks = locks()?.join("bases");
    std::fs::create_dir_all(&locks)?;
    assert!(few.len() > "base-".len());
    kept_file(&locks.join(few))
}

fn enter(name: &str) -> Result<File> {
    assert!(name.starts_with("temp-") || name.starts_with("talk-"));
    assert!(!name.contains('/'));
    let gate = File::create(locks()?.join("copies.lock"))?;
    gate.lock_shared()?;
    Ok(gate)
}

pub(crate) fn hold(machine: &dyn Machine, name: &str) -> Result<Lease> {
    assert!(name.starts_with("base-") || name.starts_with("talk-"));
    assert!(name.len() >= LOCK_CHARS);
    if name.starts_with("talk-") {
        let _gate = enter(name)?;
        return Lease::shared(machine.talk_lock(name)?);
    }
    let file = lock_of(name)?;
    let held = Lease::shared(file.try_clone()?)?;
    file.set_modified(SystemTime::now())?;
    Ok(held)
}

pub fn has_room(machine: &dyn Machine) -> Result<bool> {
    Ok(free(machine)? >= ROOM_BYTES)
}

pub fn make_room(machine: &dyn Machine, project: Option<&str>) -> Result<bool> {
    if has_room(machine)? {
        return Ok(true);
    }
    let turn = machine.cleaning_lock()?;
    turn.lock()?;
    if has_room(machine)? {
        return Ok(true);
    }
    let mut resting = machine.resting();
    resting.retain(|other| Some(other.as_str()) != project);
    assert!(resting.iter().all(|other| Some(other.as_str()) != project));
    let own = project.map(str::to_owned);
    let is_done = ended(machine, own.as_slice())?
        || ended(machine, &resting)?
        || asleep(machine, &resting)?
        || caches(machine)?
        || asleep(machine, own.as_slice())?;
    Ok(is_done || has_room(machine)?)
}

fn ended(machine: &dyn Machine, projects: &[String]) -> Result<bool> {
    assert!(projects.iter().all(|project| !project.is_empty()));
    for project in projects {
        let prefix = talk_prefix(project);
        let names = names(machine)?;
        assert!(names.len() <= NAMES_BYTES_MAX);
        let runs: Vec<_> = names
            .iter()
            .filter_map(|name| run_of(&prefix, name))
            .collect();
        if runs.is_empty() {
            continue;
        }
        let Ok(done) = symbiote_engine::finished_runs(project, &runs) else {
            eprintln!("Left copies of a project that cannot be read");
            continue;
        };
        let is_closed = |name: &&String| {
            run_of(&prefix, name).is_some_and(|run| done.binary_search(&run).is_ok())
        };
        for name in names.iter().rev().filter(is_closed) {
            let Some(_held) = Lease::of(machine.talk_lock(name)?)? else {
                continue;
            };
            if let Err(error) = retire(machine, name) {
                eprintln!("Left {name}: {error:#}");
            }
            if free(machine)? >= TARGET_BYTES {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn asleep(machine: &dyn Machine, projects: &[String]) -> Result<bool> {
    assert!(projects.iter().all(|project| !project.is_empty()));
    for project in projects {
        let prefix = talk_prefix(project);
        let names = names(machine)?;
        assert!(names.len() <= NAMES_BYTES_MAX);
        if !names.iter().any(|name| name.starts_with(&prefix)) {
            continue;
        }
        let Ok(copies) = symbiote_engine::sleeping_copies(project) else {
            eprintln!("Left copies of a project that cannot be read");
            continue;
        };
        for (name, original) in copies {
            if !name.starts_with(&prefix) || !names.contains(&name) {
                continue;
            }
            let Some(_held) = Lease::of(machine.talk_lock(&name)?)? else {
                continue;
            };
            let copy = Copy::known(machine, name.clone());
            let Ok(patch) = crate::desk::changes(&copy, &original) else {
                continue;
            };
            let Ok(true) = symbiote_engine::save_copy(project, &name, &original, &patch) else {
                continue;
            };
            if let Err(error) = retire(machine, &name) {
                eprintln!("Left {name}: {error:#}");
            }
            if free(machine)? >= TARGET_BYTES {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn retire(machine: &dyn Machine, name: &str) -> Result<()> {
    assert!(name.starts_with("talk-"));
    assert!(!name.contains('/'));
    let gone = format!("base-{}", passing());
    assert!(gone.len() <= 64);
    if verb(machine, &["publish", name, &gone]).is_ok() {
        return verb(machine, &["drop", &gone]).map(drop);
    }
    Copy::known(machine, name.to_owned()).drop()
}

fn caches(machine: &dyn Machine) -> Result<bool> {
    let names = names(machine)?;
    assert!(names.len() <= NAMES_BYTES_MAX);
    if evict_bases(machine, &names, Cleanup::Space)? {
        return Ok(true);
    }
    for name in names.iter().rev().filter(|name| name.starts_with("talk-")) {
        let Some(_held) = Lease::of(machine.talk_lock(name)?)? else {
            continue;
        };
        let copy = Copy::known(machine, name.clone());
        let limits = Limits {
            kept: [0, 0],
            secs: VERB_SECS,
            is_online: false,
        };
        let _ = copy.run(CLEAR, vec![], limits);
        if free(machine)? >= TARGET_BYTES {
            return Ok(true);
        }
    }
    Ok(false)
}

fn trim(machine: &dyn Machine, listed: &[String]) -> Result<()> {
    assert!(listed.len() <= NAMES_BYTES_MAX + 1);
    let count = listed
        .iter()
        .filter(|name| name.starts_with("base-"))
        .count();
    if count <= BASES_MAX {
        return Ok(());
    }
    let Some(_turn) = Lease::of(machine.cleaning_lock()?)? else {
        return Ok(());
    };
    let current = names(machine)?;
    assert!(current.len() <= NAMES_BYTES_MAX);
    evict_bases(machine, &current, Cleanup::Count).map(drop)
}

enum Cleanup {
    Count,
    Space,
}

fn evict_bases(machine: &dyn Machine, names: &[String], goal: Cleanup) -> Result<bool> {
    let dir = locks()?.join("bases");
    let used = |name: &str| {
        let path = dir.join(name.get(..LOCK_CHARS)?);
        path.metadata().ok()?.modified().ok()
    };
    let bases = names.iter().rev().filter(|name| name.starts_with("base-"));
    let mut bases: Vec<_> = bases.map(|name| (used(name), name)).collect();
    assert!(bases.len() <= names.len());
    bases.sort_by_key(|(time, name)| (time.is_none(), *time, !name.ends_with("-warm")));
    let limit = bases.len().saturating_sub(BASES_MAX).min(TRIMS_MAX);
    let now = SystemTime::now();
    let old = |time| now.duration_since(time).is_ok_and(|age| age >= RECENT);
    let mut attempts = 0;
    for (time, name) in bases {
        assert!(name.starts_with("base-"));
        if matches!(goal, Cleanup::Count) {
            if attempts == limit {
                break;
            }
            if !time.is_some_and(old) {
                continue;
            }
        }
        let _held = match eviction_lease(name, time) {
            Ok(Some(held)) => held,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("Left {name}: {error:#}");
                continue;
            }
        };
        attempts += 1;
        if let Err(error) = verb(machine, &["drop", name]) {
            eprintln!("Left {name}: {error:#}");
        }
        if matches!(goal, Cleanup::Space) && free(machine)? >= TARGET_BYTES {
            return Ok(true);
        }
    }
    Ok(false)
}

fn eviction_lease(name: &str, observed: Option<SystemTime>) -> Result<Option<Lease>> {
    assert!(name.starts_with("base-"));
    assert!(!name.contains('/'));
    let file = lock_of(name)?;
    let Some(held) = Lease::of(file.try_clone()?)? else {
        return Ok(None);
    };
    if let Some(time) = observed
        && file.metadata()?.modified()? != time
    {
        return Ok(None);
    }
    Ok(Some(held))
}

fn run_of(prefix: &str, name: &str) -> Option<u64> {
    assert!(prefix.starts_with("talk-"));
    assert!(prefix.ends_with('-'));
    name.strip_prefix(prefix)?.split_once('-')?.0.parse().ok()
}

pub(crate) fn prepare(machine: &dyn Machine, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    set_up(machine, plan, snapshot)?;
    if !plan.recipe.build.is_empty()
        && let Err(error) = build_ahead(machine, plan)
    {
        eprintln!("Not built ahead: {error:#}");
    }
    Ok(())
}

fn build_ahead(machine: &dyn Machine, plan: &Plan) -> Result<()> {
    let (base, build) = (base(plan), &plan.recipe.build);
    assert!(!build.is_empty());
    let warm = warm(&base);
    let turn = locks()?.join("bases").join(&base[..LOCK_CHARS]);
    let turn = File::create(turn.with_extension("build"))?;
    if turn.try_lock().is_err() {
        return Ok(());
    }
    let mut bases = names(machine)?;
    if bases.contains(&warm) {
        return Ok(());
    }
    let secs = PREPARE_SECS / (build.len() as u64 + 1);
    assert!(secs < PREPARE_SECS);
    let config = json!({"recipe": plan.recipe, "build": build, "seconds": secs});
    let limits = Limits {
        kept: [NOTE_BYTES_MAX, 0],
        secs: PREPARE_SECS,
        is_online: false,
    };
    for script in [Some(script(&config)?), None] {
        let draft = Copy::known(machine, passing());
        verb(machine, &["from", &base, &draft.name])?;
        let built = script.map(|script| draft.must(BUILD, script.into_bytes(), limits));
        let is_good = built.is_none_or(|built| built.is_ok()) && has_room(machine).unwrap_or(false);
        if is_good && verb(machine, &["publish", &draft.name, &warm]).is_ok() {
            bases.push(warm);
            if let Err(error) = trim(machine, &bases) {
                eprintln!("Left old bases: {error:#}");
            }
            return Ok(());
        }
        draft.drop()?;
    }
    bail!("no copy to start from")
}

fn warm(base: &str) -> String {
    assert!(base.starts_with("base-"));
    assert!(!base.ends_with("-warm"));
    format!("{base}-warm")
}

fn set_up(machine: &dyn Machine, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    let base = base(plan);
    NEEDED.set(Some(hold(machine, &base)?));
    ensure!(make_room(machine, Some(&plan.project))?, Unavailable::FULL);
    if names(machine)?.contains(&base) {
        return Ok(());
    }
    let draft = Copy::known(machine, passing());
    let config = json!({"recipe": plan.recipe, "prepare": plan.installed.is_some()});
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
    let present = bases.contains(&base);
    if ready.is_ok() && present {
        if let Err(error) = trim(machine, &bases) {
            eprintln!("Left old bases: {error:#}");
        }
        return Ok(());
    }
    let _ = draft.drop();
    ensure!(
        ready.is_ok() || present,
        ready
            .err()
            .context("no reason")?
            .context("sandbox preparation failed")
    );
    Ok(())
}

pub(crate) fn resolve(machine: &dyn Machine, root: &Path, config: &Value) -> Result<String> {
    ensure!(make_room(machine, None)?, Unavailable::FULL);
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
    script_with_secs(config, None)
}

pub(crate) fn script_with_secs(config: &Value, deadline_secs: Option<u64>) -> Result<String> {
    assert!(deadline_secs.is_none_or(|secs| secs > 0));
    let extra = config["extra"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let test = extra.iter().any(|case| case["title"].is_string());
    let more = (extra.len() - usize::from(test)) as u64;
    let secs = deadline_secs.unwrap_or(CHECK_SECS + more.min(EXTRA_MAX) * REPLAY_SECS);
    let probe_secs = deadline_secs.unwrap_or(PROBE_SECS);
    assert!(secs >= probe_secs);
    let runner = include_str!("runner.py");
    let runner = format!("CHECK_SECS = {secs}\nPROBE_SECS = {probe_secs}\n{runner}");
    configured(config, &runner)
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
    let own = talk_prefix(project);
    forget_closed(project)?;
    let names = names(machine)?;
    let (open, runs) = (open_copies(project)?, open_runs(project)?);
    assert!(open.iter().all(|name| name.starts_with(&own)));
    let is_of_another =
        |name: &str| run_of(&own, name).is_none_or(|nr| run != Some(nr) && runs.contains(&nr));
    let kinds = ["temp", "verify"];
    let kinds = &kinds[..1 + usize::from(std::env::var_os(AWAY).is_none())];
    assert!(kinds.contains(&"temp"));
    let is_left = |name: &&String| {
        let mut parts = name.split('-');
        let maker = parts
            .next()
            .filter(|kind| kinds.contains(kind))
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

fn reported(bytes: &[u8]) -> Option<(usize, Used)> {
    assert!(MEMORY_LINE_MAX > MEMORY.len());
    let start = bytes.len().saturating_sub(MEMORY_LINE_MAX);
    assert!(start <= bytes.len());
    let end = &bytes[start..];
    let offset = end.windows(MEMORY.len()).rposition(|part| part == MEMORY)?;
    let rest = end[offset + MEMORY.len()..].strip_suffix(b"\n")?;
    if !rest
        .iter()
        .all(|byte| byte.is_ascii_digit() || *byte == b' ')
    {
        return None;
    }
    let mut parts = std::str::from_utf8(rest).ok()?.split(' ');
    let held = parts.next()?.parse().ok()?;
    let _peak: u64 = parts.next()?.parse().ok()?;
    let own_oom = parts.next()?.parse().ok()?;
    parts
        .next()
        .is_none()
        .then_some((start + offset, Used { held, own_oom }))
}

pub fn report(ran: &mut Ran, head: usize) -> Option<Used> {
    assert!(ran.head.len() <= ran.size);
    if ran.size == ran.head.len() + ran.tail.len() {
        ran.head.append(&mut ran.tail);
    }
    let end = if ran.tail.is_empty() {
        &mut ran.head
    } else {
        &mut ran.tail
    };
    let found = reported(end);
    if let Some((at, _)) = found {
        ran.size -= end.len() - at;
        end.truncate(at);
    }
    ran.tail.clear();
    ran.head.truncate(head);
    assert!(ran.head.len() <= head);
    assert!(ran.head.len() <= ran.size);
    found.map(|(_, used)| used)
}

fn kept_file(path: &Path) -> Result<File> {
    assert!(path.is_absolute());
    assert!(path.file_name().is_some());
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

fn usable_bytes(limit: u64) -> u64 {
    let usable = limit.saturating_sub(CHECK_MARGIN_BYTES);
    assert!(usable <= limit);
    assert!(usable == 0 || usable + CHECK_MARGIN_BYTES == limit);
    usable
}

fn window(home: &Path, turns: usize) -> Result<(File, CheckWindow)> {
    assert!(home.is_absolute());
    let file = kept_file(&home.join("check-window.lock"))?;
    file.lock()?;
    let mut saved = [0; 2];
    let count = file.read_at(&mut saved, 0)?;
    assert!(count <= saved.len());
    Ok((file, CheckWindow::load(saved, turns)))
}

fn peaks_file(home: &Path, project: &str) -> Result<File> {
    assert!(home.is_absolute());
    assert!(!project.is_empty());
    let name = format!("check-peaks-{}.lock", digest(&json!(project)));
    let file = kept_file(&home.join(name))?;
    file.lock()?;
    Ok(file)
}

fn read_peaks(file: &File) -> Result<[Option<u64>; REACHES]> {
    let mut saved = [0; PEAKS_BYTES];
    let count = file.read_at(&mut saved, 0)?;
    assert!(count <= saved.len());
    if count < saved.len() {
        return Ok([None; REACHES]);
    }
    let peaks = std::array::from_fn(|at| {
        let bytes = u64::from_le_bytes(saved[at * 8..(at + 1) * 8].try_into().expect("peak"));
        (bytes > 0 && bytes < CHECK_BYTES_END).then_some(bytes)
    });
    assert!(
        peaks
            .iter()
            .flatten()
            .all(|&b| b > 0 && b < CHECK_BYTES_END)
    );
    Ok(peaks)
}

fn project_peak(home: &Path, project: &str, reach: Reach) -> Result<Option<u64>> {
    assert!((reach as usize) < REACHES);
    let file = peaks_file(home, project)?;
    let peaks = read_peaks(&file)?;
    assert!(peaks[reach as usize].is_none_or(|b| b < CHECK_BYTES_END));
    Ok(peaks[reach as usize])
}

fn learn_peak(home: &Path, project: &str, reach: Reach, sample: u64, smooth: bool) -> Result<()> {
    assert!(sample > 0);
    assert!((reach as usize) < REACHES);
    let file = peaks_file(home, project)?;
    let mut peaks = read_peaks(&file)?;
    let prev = peaks[reach as usize];
    let next = if smooth {
        learned_peak(prev, sample)
    } else {
        prev.map_or(sample, |prev| prev.max(sample))
    };
    if next == 0 || next >= CHECK_BYTES_END {
        return Ok(());
    }
    peaks[reach as usize] = Some(next);
    let mut saved = [0; PEAKS_BYTES];
    for (at, value) in peaks.into_iter().enumerate() {
        saved[at * 8..(at + 1) * 8].copy_from_slice(&value.unwrap_or(0).to_le_bytes());
    }
    file.write_all_at(&saved, 0)?;
    Ok(())
}

fn read_place(file: &File, usable: u64) -> Result<CheckPlace> {
    let mut raw = [0; 17];
    let count = file.read_at(&mut raw, 0)?;
    assert!(count <= raw.len());
    let place = CheckPlace::load(&raw[..count], usable);
    assert!(place.bytes > 0);
    Ok(place)
}

fn write_place(file: &File, place: CheckPlace) -> Result<()> {
    assert!(place.bytes > 0);
    let saved = place.save();
    assert_eq!(saved.len(), 17);
    file.write_all_at(&saved, 0)?;
    Ok(())
}

fn scan(home: &Path, turns: usize, skip: Option<usize>, usable: u64) -> Result<Vec<CheckPlace>> {
    scan_excluding(home, turns, skip, None, usable)
}

fn scan_excluding(
    home: &Path,
    turns: usize,
    skip: Option<usize>,
    skip_other: Option<usize>,
    usable: u64,
) -> Result<Vec<CheckPlace>> {
    assert!(home.is_absolute());
    assert!((1..=WORKERS_MAX).contains(&turns));
    let mut places = Vec::with_capacity(turns);
    for place in 0..turns {
        if skip == Some(place) || skip_other == Some(place) {
            continue;
        }
        let file = kept_file(&home.join(format!("check-{place}.lock")))?;
        let view = file.try_clone()?;
        if Lease::of(file)?.is_none() {
            places.push(read_place(&view, usable)?);
        }
    }
    assert!(places.len() <= turns);
    Ok(places)
}

pub struct ShadowLease {
    _lease: Lease,
    file: File,
}

impl ShadowLease {
    pub fn from_file(file: File) -> Result<Option<Self>> {
        let view = file.try_clone()?;
        let Some(lease) = Lease::of(file)? else {
            return Ok(None);
        };
        assert!(view.metadata()?.is_file());
        Ok(Some(Self {
            _lease: lease,
            file: view,
        }))
    }

    pub fn try_clone_file(&self) -> Result<File> {
        let cloned = self.file.try_clone()?;
        assert!(cloned.metadata().is_ok());
        assert!(self.file.metadata().is_ok());
        Ok(cloned)
    }
}

pub fn try_shadow_lease(machine: &dyn Machine) -> Result<Option<ShadowLease>> {
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    assert!(home.is_absolute());
    let (_gate, _current) = window(&home, turns)?;
    let file = kept_file(&home.join(SHADOW_LEASE))?;
    let Some(lease) = ShadowLease::from_file(file)? else {
        return Ok(None);
    };
    lease.file.write_all_at(&[u8::MAX], 0)?;
    assert!(home.join(SHADOW_LEASE).is_file());
    Ok(Some(lease))
}

pub fn try_shadow_place(home: &Path, turns: usize) -> Result<Option<usize>> {
    assert!(home.is_absolute());
    assert!((1..=WORKERS_MAX).contains(&turns));
    let path = home.join(SHADOW_LEASE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let file = kept_file(&path)?;
    let view = file.try_clone()?;
    if Lease::of(file)?.is_some() {
        return Ok(None);
    }
    let mut raw = [u8::MAX; 1];
    let count = view.read_at(&mut raw, 0)?;
    let place = (count == 1 && (raw[0] as usize) < turns).then_some(raw[0] as usize);
    Ok(place)
}

fn shadow_place(home: &Path, turns: usize) -> Option<usize> {
    assert!(home.is_absolute());
    assert!((1..=WORKERS_MAX).contains(&turns));
    let place = try_shadow_place(home, turns).ok().flatten();
    assert!(place.is_none_or(|slot| slot < turns));
    place
}

pub fn waiting_check_tickets(machine: &dyn Machine) -> Result<usize> {
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    assert!((1..=WORKERS_MAX).contains(&turns));
    let (_gate, _current) = window(&home, turns)?;
    let usable = usable_bytes(machine.check_room().1);
    let shadow = shadow_place(&home, turns);
    let places = scan_excluding(&home, turns, shadow, None, usable)?;
    let waiting = places.iter().filter(|place| !place.is_running).count();
    assert!(waiting <= turns);
    Ok(waiting)
}

pub fn shadow_watch_room(machine: &dyn Machine, project: &str) -> Result<(usize, bool)> {
    assert!(!project.is_empty());
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    assert!((1..=WORKERS_MAX).contains(&turns));
    let probe = project_peak(&home, project, Reach::Probe)?;
    let named = project_peak(&home, project, Reach::Named)?;
    let whole = project_peak(&home, project, Reach::Whole)?;
    let (_gate, current) = window(&home, turns)?;
    let (free, limit) = machine.check_room();
    let usable = usable_bytes(limit);
    let shadow = shadow_place(&home, turns);
    let places = scan_excluding(&home, turns, shadow, None, usable)?;
    let waiting = places.iter().filter(|place| !place.is_running).count();
    let room = CheckRoom {
        places: &places,
        usable,
        free,
        cap: current.cap(),
    };
    let bytes = check_need(probe, usable);
    let typical = check_need(named.max(whole), usable);
    let capacity_lost = !room.spares(bytes, typical);
    assert!(waiting <= turns);
    Ok((waiting, capacity_lost))
}

struct Turn {
    _lease: Lease,
    file: File,
    place: usize,
    own: CheckPlace,
    usable: u64,
    seen: usize,
}

fn claim(home: &Path, turns: usize, usable: u64, need: u64) -> Result<Option<Turn>> {
    assert!(home.is_absolute());
    assert!((1..=WORKERS_MAX).contains(&turns));
    let line = kept_file(&home.join("check.lock"))?;
    line.lock()?;
    let (_gate, current) = window(home, turns)?;
    let mut free = None;
    let mut highest = 0u64;
    for place in 0..turns {
        let file = kept_file(&home.join(format!("check-{place}.lock")))?;
        let view = file.try_clone()?;
        if let Some(lease) = Lease::of(file)? {
            free.get_or_insert((lease, view, place));
        } else {
            highest = highest.max(read_place(&view, usable)?.ticket);
        }
    }
    let Some((lease, file, place)) = free else {
        return Ok(None);
    };
    let own = CheckPlace {
        ticket: highest.saturating_add(1),
        bytes: need.clamp(1, usable.max(1)),
        is_running: false,
    };
    write_place(&file, own)?;
    assert!(place < turns);
    Ok(Some(Turn {
        _lease: lease,
        file,
        place,
        own,
        usable,
        seen: current.cap(),
    }))
}

fn starts(
    machine: &dyn Machine,
    home: &Path,
    turns: usize,
    turn: &mut Turn,
    (need, may_pass): (u64, bool),
) -> Result<bool> {
    assert!(!turn.own.is_running);
    assert!(turn.place < turns);
    let (_gate, current) = window(home, turns)?;
    let (free, limit) = machine.check_room();
    let usable = usable_bytes(limit);
    let places = scan(home, turns, Some(turn.place), usable)?;
    turn.usable = usable;
    turn.seen = current.cap();
    turn.own.bytes = need.clamp(1, usable.max(1));
    let room = CheckRoom {
        places: &places,
        usable,
        free,
        cap: turn.seen,
    };
    turn.own.is_running = room.admits(&turn.own) || may_pass && room.passes(&turn.own);
    write_place(&turn.file, turn.own)?;
    Ok(turn.own.is_running)
}

pub fn check_slots(machine: &dyn Machine, project: &str) -> Result<CheckSlots> {
    assert!(!project.is_empty());
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    let named = project_peak(&home, project, Reach::Named)?;
    let probe = project_peak(&home, project, Reach::Probe)?;
    let (_gate, current) = window(&home, turns)?;
    let (free, limit) = machine.check_room();
    let usable = usable_bytes(limit);
    let shadow = shadow_place(&home, turns);
    let places = scan_excluding(&home, turns, shadow, None, usable)?;
    let room = CheckRoom {
        places: &places,
        usable,
        free,
        cap: current.cap(),
    };
    let slots = room.capacity(check_need(named, usable), check_need(probe, usable));
    assert!((1..=turns).contains(&slots.any));
    assert!((1..=turns).contains(&slots.short));
    Ok(slots)
}

fn turn(machine: &dyn Machine, (need, may_pass): (u64, bool), stop: fn() -> bool) -> Result<Turn> {
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    assert!((1..=WORKERS_MAX).contains(&turns));
    assert!(need > 0);
    let mut held = None;
    for _ in 0..TURN_POLLS_MAX {
        if stop() {
            return Err(BudgetStop::CANCELLED.into());
        }
        if held.is_none() {
            let usable = usable_bytes(machine.check_room().1);
            held = claim(&home, turns, usable, need)?;
        }
        if stop() {
            return Err(BudgetStop::CANCELLED.into());
        }
        if let Some(mut turn) = held.take() {
            if starts(machine, &home, turns, &mut turn, (need, may_pass))? {
                return Ok(turn);
            }
            held = Some(turn);
        }
        std::thread::sleep(TURN_POLL);
    }
    Err(Unavailable::BUSY.into())
}

fn finished(
    machine: &dyn Machine,
    turn: &Turn,
    killed: bool,
    is_own: bool,
    ok: bool,
) -> Result<()> {
    assert!(turn.own.is_running);
    assert!(!is_own || killed);
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    let (file, mut current) = window(&home, turns)?;
    let (free, limit) = machine.check_room();
    let usable = usable_bytes(limit);
    let shadow = shadow_place(&home, turns);
    let places = scan_excluding(&home, turns, Some(turn.place), shadow, usable)?;
    let together = places.iter().filter(|place| place.is_running).count() + 1;
    let result = if ok {
        CheckResult::Completed
    } else if !killed || is_own {
        CheckResult::Interrupted
    } else if together > 1 {
        CheckResult::Crowded
    } else {
        CheckResult::Interrupted
    };
    if result == CheckResult::Completed && shadow.is_some() && free < turn.own.bytes {
        return Ok(());
    }
    let before = current;
    current.finish(turn.seen, together, result, turns, free >= turn.own.bytes);
    if current != before {
        let saved = current.save();
        assert!(CheckWindow::load(saved, turns) == current);
        file.write_all_at(&saved, 0)?;
    }
    Ok(())
}

pub fn check_name(project: &str, place: usize) -> String {
    assert!(!project.is_empty());
    assert!(std::process::id() > 0);
    format!(
        "temp-{}-{}-{place}",
        std::process::id(),
        digest(&json!(project))
    )
}

fn record_peak(
    home: &Path,
    project: &str,
    reach: Reach,
    used: Option<Used>,
    (usable, limit, is_own, ok): (u64, u64, bool, bool),
) -> Result<()> {
    assert!(!project.is_empty());
    assert!(limit <= usable);
    let Some(used) = used.filter(|used| used.held > 0) else {
        return Ok(());
    };
    let held = used.held.min(usable);
    let sample = if is_own { held.max(limit) } else { held };
    if sample > 0 {
        learn_peak(home, project, reach, sample, ok)?;
    }
    Ok(())
}

fn sized(
    machine: &dyn Machine,
    plan: &Plan,
    root: &Path,
    reach: Reach,
    alone: bool,
    stop: fn() -> bool,
) -> Result<ControlFlow<Result<Vec<u8>>>> {
    assert!(root.join(RUNNER).is_file());
    let home = machine.check_home()?;
    let need = if alone {
        u64::MAX
    } else {
        let peak = project_peak(&home, &plan.project, reach)?;
        check_need(peak, usable_bytes(machine.check_room().1))
    };
    let turn = turn(machine, (need, reach == Reach::Probe && !alone), stop)?;
    let files = archive(root)?;
    assert!(!files.is_empty());
    let name = check_name(&plan.project, turn.place);
    if names(machine)?.contains(&name) {
        Copy::known(machine, name.clone()).drop()?;
    }
    let mut copy = Copy::of(machine, plan, name)?;
    copy.verb = "check";
    copy.limit = check_limit(turn.own.bytes, turn.usable);
    let limits = Limits {
        kept: [OUTPUT_BYTES_MAX, 0],
        secs: CHECK_SECS_MAX,
        is_online: false,
    };
    let output = copy.must(CHECK, files, limits);
    let killed = output
        .as_ref()
        .is_err_and(|error| error.downcast_ref() == Some(&CROWDED));
    let used = copy.used.get();
    let is_own = killed && used.is_some_and(|used| used.own_oom > 0);
    let limit = turn.own.bytes.saturating_mul(2).min(turn.usable);
    let learned = record_peak(
        &home,
        &plan.project,
        reach,
        used,
        (turn.usable, limit, is_own, output.is_ok()),
    );
    let feedback = finished(machine, &turn, killed, is_own, output.is_ok());
    let under = if is_own { limit } else { turn.own.bytes } < turn.usable;
    copy.drop()?;
    drop(turn);
    learned?;
    feedback?;
    Ok(if !alone && killed && under {
        ControlFlow::Continue(())
    } else {
        ControlFlow::Break(output)
    })
}

pub(crate) fn check(
    machine: &dyn Machine,
    plan: &Plan,
    root: &Path,
    reach: Reach,
    stop: fn() -> bool,
) -> Result<Vec<u8>> {
    assert!(root.join(RUNNER).is_file());
    assert!((reach as usize) < REACHES);
    if stop() {
        return Err(BudgetStop::CANCELLED.into());
    }
    let _build = if plan.recipe.build.is_empty() {
        None
    } else {
        std::fs::create_dir_all(&plan.project)?;
        let build = kept_file(&Path::new(&plan.project).join("check.lock"))?;
        build.lock()?;
        Some(build)
    };
    let alone = plan.recipe.is_patient && reach == Reach::Named;
    match sized(machine, plan, root, reach, alone, stop)? {
        ControlFlow::Break(output) => output,
        ControlFlow::Continue(()) => match sized(machine, plan, root, reach, true, stop)? {
            ControlFlow::Break(output) => output,
            ControlFlow::Continue(()) => unreachable!("alone check asked to rerun"),
        },
    }
}

struct DropCopy<'a>(Option<Copy<'a>>);

impl<'a> DropCopy<'a> {
    fn drop_now(mut self) -> Result<()> {
        assert!(self.0.is_some());
        let copy = self.0.take().expect("copy");
        assert!(self.0.is_none());
        copy.drop()
    }
}

impl Drop for DropCopy<'_> {
    fn drop(&mut self) {
        if let Some(copy) = self.0.take() {
            let _ = copy.drop();
        }
        assert!(self.0.is_none());
    }
}

fn clear_shadow_marker(file: &File) -> Result<()> {
    assert!(file.metadata().is_ok());
    if file.write_all_at(&[u8::MAX], 0).is_ok() {
        return Ok(());
    }
    file.set_len(0)?;
    assert_eq!(file.metadata()?.len(), 0);
    Ok(())
}

fn release_shadow_turn(
    home: &Path,
    turns: usize,
    turn: &mut Option<Turn>,
    lease: &mut Option<&mut Option<ShadowLease>>,
) -> Result<()> {
    assert!(home.is_absolute());
    assert!((1..=WORKERS_MAX).contains(&turns));
    if turn.is_none() {
        return Ok(());
    }
    let (gate, _current) = window(home, turns)?;
    let cleared = match lease.as_deref_mut() {
        Some(slot) => match slot.as_ref() {
            Some(active) => clear_shadow_marker(&active.file),
            None => Ok(()),
        },
        None => Ok(()),
    };
    if cleared.is_err()
        && let Some(slot) = lease.as_deref_mut()
    {
        drop(slot.take());
        assert!(slot.is_none());
    }
    drop(turn.take());
    assert!(turn.is_none());
    assert!(gate.metadata().is_ok());
    drop(gate);
    cleared
}

pub struct ShadowTurn<'a> {
    turn: Option<Turn>,
    lease: Option<&'a mut Option<ShadowLease>>,
    home: &'a Path,
    turns: usize,
}

impl<'a> ShadowTurn<'a> {
    pub fn claim(
        machine: &dyn Machine,
        home: &'a Path,
        project: &str,
        turns: usize,
        lease: Option<&'a mut Option<ShadowLease>>,
    ) -> Result<Option<Self>> {
        assert!(home.is_absolute());
        assert!((1..=WORKERS_MAX).contains(&turns));
        if lease.as_deref().is_some_and(Option::is_none) {
            return Ok(None);
        }
        let shadow_file = lease
            .as_deref()
            .and_then(|slot| slot.as_ref().map(|active| &active.file));
        let Some(turn) = claim_spare_for(machine, home, project, shadow_file)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            turn: Some(turn),
            lease,
            home,
            turns,
        }))
    }

    pub fn attach(mut self, lease: &'a mut Option<ShadowLease>) -> Self {
        assert!(self.lease.is_none());
        assert!(lease.is_some());
        self.lease = Some(lease);
        self
    }

    pub fn place(&self) -> usize {
        let turn = self.turn.as_ref().expect("shadow turn");
        assert!(turn.place < self.turns);
        assert!(turn.own.bytes > 0);
        turn.place
    }

    fn limit(&self) -> Option<u64> {
        let turn = self.turn.as_ref().expect("shadow turn");
        assert!(turn.own.bytes > 0);
        assert!(turn.place < self.turns);
        check_limit(turn.own.bytes, turn.usable)
    }

    pub fn release_now(mut self) -> Result<()> {
        assert!(self.home.is_absolute());
        let result = release_shadow_turn(self.home, self.turns, &mut self.turn, &mut self.lease);
        assert!(result.is_err() || self.turn.is_none());
        assert!(
            result.is_ok()
                || self.turn.is_some()
                || self.lease.as_deref().is_none_or(Option::is_none)
        );
        result
    }
}

impl Drop for ShadowTurn<'_> {
    fn drop(&mut self) {
        assert!(self.home.is_absolute());
        assert!((1..=WORKERS_MAX).contains(&self.turns));
        if self.turn.is_some()
            && let Err(error) =
                release_shadow_turn(self.home, self.turns, &mut self.turn, &mut self.lease)
        {
            eprintln!("Could not release shadow slot: {error:#}");
            if let Some(slot) = self.lease.as_deref_mut() {
                if let Some(active) = slot.as_ref() {
                    let _ = clear_shadow_marker(&active.file);
                }
                drop(slot.take());
                assert!(slot.is_none());
            }
            drop(self.turn.take());
        }
        assert!(self.turn.is_none());
    }
}

fn claim_spare_for(
    machine: &dyn Machine,
    home: &Path,
    project: &str,
    shadow_file: Option<&File>,
) -> Result<Option<Turn>> {
    assert!(home.is_absolute());
    assert!(!project.is_empty());
    let turns = symbiote_engine::check_turns()?;
    assert!((1..=WORKERS_MAX).contains(&turns));
    let probe = project_peak(home, project, Reach::Probe)?;
    let named = project_peak(home, project, Reach::Named)?;
    let whole = project_peak(home, project, Reach::Whole)?;
    let line = kept_file(&home.join("check.lock"))?;
    line.lock()?;
    let (_gate, current) = window(home, turns)?;
    let (free, limit) = machine.check_room();
    let usable = usable_bytes(limit);
    let bytes = check_need(probe, usable);
    let typical = check_need(named.max(whole), usable);
    let mut free_slot = None;
    let mut places = Vec::with_capacity(turns);
    let mut highest = 0u64;
    for place in 0..turns {
        let file = kept_file(&home.join(format!("check-{place}.lock")))?;
        let view = file.try_clone()?;
        if let Some(lease) = Lease::of(file)? {
            if free_slot.is_none() {
                free_slot = Some((lease, view, place));
            }
        } else {
            let other = read_place(&view, usable)?;
            highest = highest.max(other.ticket);
            places.push(other);
        }
    }
    let room = CheckRoom {
        places: &places,
        usable,
        free,
        cap: current.cap(),
    };
    if !room.spares(bytes, typical) {
        return Ok(None);
    }
    let (lease, file, place) = free_slot.expect("spare check slot");
    let own = CheckPlace {
        ticket: highest.saturating_add(1),
        bytes,
        is_running: true,
    };
    write_place(&file, own)?;
    if let Some(shadow) = shadow_file {
        shadow.write_all_at(&[place as u8], 0)?;
    }
    assert!(place < turns);
    Ok(Some(Turn {
        _lease: lease,
        file,
        place,
        own,
        usable,
        seen: current.cap(),
    }))
}

pub(crate) fn spare(
    machine: &dyn Machine,
    plan: &Plan,
    root: &Path,
    name: &str,
    is_ended: &AtomicBool,
) -> Result<Vec<u8>> {
    assert!(name.starts_with("temp-"));
    assert!(root.join(RUNNER).is_file());
    spare_for(machine, plan, root, name, SPARE_SECS, is_ended, None)
}

pub(crate) fn spare_for(
    machine: &dyn Machine,
    plan: &Plan,
    root: &Path,
    name: &str,
    secs: u64,
    is_ended: &AtomicBool,
    shadow_lease: Option<&mut Option<ShadowLease>>,
) -> Result<Vec<u8>> {
    assert!(name.starts_with("temp-"));
    assert!(root.join(RUNNER).is_file());
    assert!(secs > 0);
    if is_ended.load(Ordering::SeqCst) {
        return Err(Unavailable::BUSY.into());
    }
    if !names(machine)?.contains(&base(plan)) {
        return Err(COPY_GONE.into());
    }
    let files = archive(root)?;
    assert!(!files.is_empty());
    if is_ended.load(Ordering::SeqCst) {
        return Err(Unavailable::BUSY.into());
    }
    let home = machine.check_home()?;
    let turns = symbiote_engine::check_turns()?;
    let Some(held) = ShadowTurn::claim(machine, &home, &plan.project, turns, shadow_lease)? else {
        return Err(Unavailable::BUSY.into());
    };
    let mut copy = Copy::of(machine, plan, name.to_owned())?;
    copy.verb = "check";
    copy.limit = held.limit();
    let copy = DropCopy(Some(copy));
    if is_ended.load(Ordering::SeqCst) {
        return Err(Unavailable::BUSY.into());
    }
    let limits = Limits {
        kept: [OUTPUT_BYTES_MAX, 0],
        secs,
        is_online: false,
    };
    let output = copy.0.as_ref().expect("copy").must(CHECK, files, limits);
    let dropped = copy.drop_now().or_else(|_| {
        let _ = Copy::known(machine, name.to_owned()).end();
        Copy::known(machine, name.to_owned()).drop()
    });
    let released = held.release_now();
    if let Err(error) = &released {
        eprintln!("Could not release shadow slot: {error:#}");
    }
    dropped?;
    if output.is_ok() {
        released?;
    }
    output
}
