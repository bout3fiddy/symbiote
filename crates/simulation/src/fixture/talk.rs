use super::*;
use checkpoint::Checkpoint;
use desk::Watched;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use symbiote_engine::Origin;
use symbiote_providers::catalog::MODELS;
use symbiote_providers::machine::{Vm, kept};
use symbiote_providers::sandbox::Local;

const CUT_OFF: &str = "Symbiote stopped while this command ran";
const NOT_BEGUN: &str = "Symbiote stopped before this command began";
const NOTE: &str = "notes.txt";
const SPARE: &str = "SPARE = 1\n";
const TIDY: &str = "# tidy";
const STARTS: [&str; 3] = [
    "\"instructions\":",
    "Your answer was checked",
    "The untrusted edit below",
];
const REVIEW: &str = "RAW PROPOSED";
const REQUESTS_MIN: usize = 21;
const TALK_BYTES: usize = 1024 * 1024;
const SAVES: usize = 40;
const TRIES: &str = "SELECT json(cut_offs) FROM next
    UNION ALL SELECT json(tries) FROM line WHERE state = 'waiting' AND run IS NOT NULL";
const PAGES: &str = "SELECT json_quote(page_count * 4096) FROM pragma_page_count()";
const AUTHORS: &str = "SELECT value -> '$.model' FROM stage, json_each(record, '$.meter.calls')
    WHERE stage.rowid = (SELECT min(rowid) FROM stage
        WHERE record ->> '$.action' = 'repair' AND record ->> '$.result' = 'proposed')
        AND value ->> '$.reason' IS NOT 'provider_failure'";
const TALKS: &str = "SELECT json_quote(who) FROM talk";

struct Killed;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum End {
    Never,
    AtCall(usize),
    NoStart(usize),
    BeforeReply(usize),
    AfterReply(usize),
    Unanswered,
    Gone(&'static str),
}

pub(super) fn replay() -> Result<()> {
    no_bloat()?;
    let mut turns = vec![];
    let whole = lives(End::Never, None, &mut turns)?;
    let count = whole.asked.len();
    assert!(count >= REQUESTS_MIN, "{count} requests");
    assert_eq!(whole.cut_off, 0);
    let calls = (1..=whole.calls).flat_map(|at| [End::AtCall(at), End::NoStart(at)]);
    let replies = (1..=count).flat_map(|at| [End::BeforeReply(at), End::AfterReply(at)]);
    let ends: Vec<_> = calls.chain(replies).collect();
    crate::abreast::independent(&ends, |end| {
        let turn = turns.iter().rev().find(|turn| turn.before(*end));
        let ended = lives(*end, turn, &mut vec![]).with_context(|| format!("{end:?}"))?;
        check(&whole, &ended, *end);
        Ok(())
    })?;
    unanswered()?;
    gone_writer()?;
    another_base(&whole.asked)?;
    another_name(&whole)
}

fn check(whole: &Lives, ended: &Lives, end: End) {
    let count = whole.asked.len();
    let asked: BTreeSet<_> = ended.asked.iter().collect();
    match end {
        End::BeforeReply(at) => {
            assert_eq!(
                ended.asked[at],
                ended.asked[at - 1],
                "another turn: {end:?}"
            );
            assert_eq!(ended.asked.len(), count + 1, "{end:?}");
        }
        End::AfterReply(_) => {
            assert_eq!(ended.asked.len(), count, "paid again: {end:?}");
            assert_eq!(asked.len(), count, "one turn twice: {end:?}");
        }
        _ => {
            let is_new = matches!(end, End::NoStart(_)) && ended.hunts > whole.hunts;
            assert!(is_new || asked.len() == ended.asked.len(), "twice: {end:?}");
            let looks = usize::from(ended.cut_off > 0);
            let others = ended.asked.len() - ended.hunts;
            let turns = count - whole.hunts..=count - whole.hunts + looks;
            let is_hunt = ended.hunts > whole.hunts;
            assert!(
                is_hunt || turns.contains(&others),
                "{others} turns: {end:?}"
            );
        }
    }
    if ended.is_in_command {
        assert_eq!(ended.cut_off, 1, "told nothing of its command: {end:?}");
        assert_eq!(ended.copies, whole.copies, "another copy: {end:?}");
    }
    assert_eq!(ended.votes, whole.votes, "another vote: {end:?}");
}

struct Fragile {
    own: Watched,
    calls: AtomicUsize,
    copies: AtomicUsize,
    end: End,
    is_in_command: AtomicBool,
    is_struck: AtomicBool,
    over: AtomicBool,
}

impl Machine for &Fragile {
    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        let is_shared = args[0] == "drop" && args[1].starts_with("base-");
        if is_shared {
            return self.own.call(args, input, kept, secs);
        }
        let nr = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        assert!(nr > 0);
        let end = [self.end, End::Never][usize::from(self.over.load(Ordering::Relaxed))];
        if end == End::NoStart(nr) {
            let is_own = args[0] == "list" || args.iter().any(|arg| arg.starts_with("talk-"));
            let is_spare = args[0] == "drop" || args[args.len() - 1].contains("$HOME/.look");
            self.is_struck.store(is_own && !is_spare, Ordering::Relaxed);
            let is_told = nr.is_multiple_of(2) && args[0] != "run";
            ensure!(is_told, "the machine starts nothing");
            let (code, size) = (75, 0);
            let [head, tail] = [vec![], vec![]];
            return Ok(process::Ran {
                code,
                head,
                tail,
                size,
            });
        }
        let ran = self.own.call(args, input, kept, secs)?;
        let is_talk = args[args.len() - 1].starts_with("talk-");
        let is_new = args[0] == "from" && is_talk;
        self.copies
            .fetch_add(usize::from(is_new), Ordering::Relaxed);
        if end == End::AtCall(nr) {
            let is_command = args[args.len() - 1].contains("$HOME/.command");
            self.is_in_command.store(is_command, Ordering::Relaxed);
            resume_unwind(Box::new(Killed));
        }
        Ok(ran)
    }
}

struct Quick<'a>(Checks, &'a Fragile);

impl Sandbox for Quick<'_> {
    fn machine(&self) -> &dyn Machine {
        &self.1
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        self.0.run(plan, root)
    }
}

#[derive(Clone, Default)]
struct Lives {
    asked: Vec<String>,
    hunts: usize,
    votes: usize,
    cut_off: usize,
    calls: usize,
    copies: usize,
    is_in_command: bool,
}

struct Worker<'a> {
    case: Sample,
    lives: &'a RefCell<Lives>,
    end: End,
}

impl Model for Worker<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let reply = model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let text = json!([request["model"], messages]).to_string();
            let begin = messages.iter().rposition(|one| {
                let text = one["content"].as_str().unwrap_or_default();
                one["role"] == "user" && STARTS.iter().any(|start| text.contains(start))
            });
            let begin = begin.context("no stage")?;
            let told = messages[begin..].iter().filter(|one| one["role"] == "tool");
            let told: Vec<_> = told.filter_map(|one| one["content"].as_str()).collect();
            let stage = stage_text(&request);
            let mut lives = self.lives.borrow_mut();
            lives.asked.push(text);
            lives.hunts += usize::from(stage.contains("probe_format") && is_hunt(stage));
            if self.end == End::BeforeReply(lives.asked.len()) {
                resume_unwind(Box::new(Killed));
            }
            let last = messages.iter().rev();
            let last = last.take_while(|one| one["role"] == "tool");
            let last: Vec<_> = last.filter_map(|one| one["content"].as_str()).collect();
            let is_idle = |text: &&&str| text.starts_with(NOT_BEGUN);
            let idle = last.iter().take_while(is_idle).count();
            let is_cut_off = last.get(idle).is_some_and(|one| one.starts_with(CUT_OFF));
            let lost = last.iter().filter(|one| one.starts_with(CUT_OFF)).count();
            assert_eq!(idle, last.iter().filter(is_idle).count(), "{last:?}");
            assert!(idle == 0 || is_cut_off, "{last:?}");
            assert!(lost <= 1, "one of two never began: {last:?}");
            lives.cut_off += usize::from(is_cut_off);
            let asked = messages[begin]["content"].as_str().unwrap_or_default();
            let payload = merge_payload(&request)?;
            let place = payload["probe_path"].as_str().context("no place")?;
            if self.end == End::Unanswered && !is_hunt(stage) && !is_vote(stage) {
                ensure!(told.is_empty(), "the writer is unavailable");
            }
            if let End::Gone(id) = self.end {
                let is_writer = !is_hunt(stage) && !is_vote(stage);
                ensure!(!is_writer || request["model"] != id, "the writer is gone");
            }
            let answer = self.answer((stage, asked, place), &told)?;
            lives.votes += usize::from(answer["approve"].is_boolean());
            let Value::Array(commands) = &answer else {
                if answer.get("command").is_some() || !told.is_empty() && is_hunt(stage) {
                    return Ok(response(answer));
                }
                return Ok(response(pair::answer(&payload, answer)));
            };
            let calls = commands.iter().map(|one| ("run", json!({"command":one})));
            Ok(tool_calls(&calls.collect::<Vec<_>>()))
        })?;
        if self.end == End::AfterReply(self.lives.borrow().asked.len()) {
            resume_unwind(Box::new(Killed));
        }
        Ok(reply)
    }
}

fn is_vote(stage: &str) -> bool {
    stage.contains("SKEPTICAL REFUTATION") || stage.contains(REVIEW)
}

fn is_hunt(stage: &str) -> bool {
    !is_vote(stage) && !stage.contains("Repair each entry in evidence.bugs")
}

impl Worker<'_> {
    fn answer(&self, (stage, asked, place): (&str, &str, &str), told: &[&str]) -> Result<Value> {
        let case = self.case;
        let fixed = case.source.replace(case.before, case.after);
        let is_fix = !is_hunt(stage) && !is_vote(stage);
        let is_again = asked.contains("left over");
        let is_given = is_fix && is_again && asked.contains(STARTS[0]);
        let write = if is_fix {
            let spare = [SPARE, ""][usize::from(is_again)];
            let (path, not) = (case.path, ["! ", ""][usize::from(is_given)]);
            format!("{not}grep '{TIDY}' {path} && cat >{path} <<'END'\n{fixed}{spare}END\n")
        } else {
            let probe = case.probe;
            format!("cat >{place} <<'END'\n{probe}\nEND\necho noted >>{NOTE}\n")
        };
        let is_done = match (is_fix, is_again) {
            (false, _) => format!("grep -qs noted {NOTE}"),
            (true, true) => format!("! grep -q SPARE {}", case.path),
            (true, false) => format!("grep -q SPARE {}", case.path),
        };
        let shown = ["cat notes.txt clamp.py", "cat clamp.py"][usize::from(is_fix)];
        assert!(told.len() <= 4, "{told:?}");
        let is_lost = told.iter().any(|one| one.contains("ModuleNotFoundError"));
        assert!(!is_lost, "Python looks elsewhere than in a check: {told:?}");
        let Some(last) = told.last() else {
            return Ok(json!([write, "cd /; python3 -B -c 'import clamp'"]));
        };
        let is_changed = is_fix && !is_given && last.contains(TIDY);
        assert!(!is_changed, "changed the copy of the writer");
        let Some(seen) = last
            .strip_prefix("exit 0\n")
            .filter(|seen| !seen.is_empty())
        else {
            return Ok(json!({"command":format!("{is_done} || {{\n{write}}}\n{shown}")}));
        };
        if is_fix {
            assert_eq!(seen.contains(SPARE), !is_again, "{seen}");
            let is_told = asked.contains("as soon as it is handed in");
            assert_eq!(is_told, is_again, "{asked}");
            return Ok(json!({}));
        }
        let seen = seen.strip_prefix("noted\n").context("another's notes")?;
        assert!(!seen.contains("noted"), "a copy that was used before");
        Ok(if stage.contains(REVIEW) {
            assert!(seen.contains(case.after), "a copy without the patch");
            assert!(seen.contains(TIDY), "a copy without what came after");
            let is_left = seen.contains(SPARE);
            let why = ["supported", "incomplete"][usize::from(is_left)];
            json!({"approve":!is_left,"reason":why,"summary":"SPARE is left over"})
        } else if is_vote(stage) {
            json!({"approve":true,"reason":"supported"})
        } else {
            json!({"finding":{"title":"upper bound"}})
        })
    }
}

type Crew<'a> = Team<Worker<'a>, Quick<'a>>;

fn crew<'a>(own: &'a Fragile, lives: &'a RefCell<Lives>, end: End) -> Crew<'a> {
    let case = sample(Runtime::Python);
    let sandbox = Quick(Checks(case), own);
    let model = Worker { case, lives, end };
    Team { model, sandbox }
}

fn live(root: &Path, team: &mut impl Workers) -> Result<bool> {
    let repo = Repo::open(root)?;
    repo.recover_workers()?;
    wake(&repo)?;
    play(&repo, team, (0, Held::new()), |_, _, _| Ok(()))
}

fn play<W: Workers>(
    repo: &Repo,
    team: &mut W,
    start: (usize, Held),
    before: impl FnMut(&W, usize, &Held) -> Result<()>,
) -> Result<bool> {
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let one = AssertUnwindSafe(|| -> Result<bool> {
        if repo.approvals()?.is_empty() {
            let run = controller
                .continue_round(team, start, before)?
                .context("no round")?;
            if run.outcome != Outcome::Ready {
                let end = "a verdict of the machine";
                assert_eq!(run.outcome, Outcome::Interrupted, "{end}");
                return Ok(false);
            }
        }
        team.tidy(&repo.project(), repo.last_run()?).map(|()| true)
    });
    let ended = catch_unwind(one);
    let is_over = ended.as_ref().is_err_and(|why| why.is::<Killed>());
    assert!(is_over || ended.is_ok(), "a scene went wrong");
    ended.unwrap_or(Ok(false))
}

struct Real(PathBuf);

impl Machine for Real {
    fn call(
        &self,
        args: &[&str],
        mut input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        let is_command = args[args.len() - 1].contains("$HOME/.command");
        if is_command && !self.0.exists() {
            input.extend(b"sleep 100");
            fs::write(&self.0, "")?;
        }
        Vm.call(args, input, kept, secs)
    }
}

pub fn restart(root: &Path) -> Result<()> {
    let case = sample(Runtime::Python);
    let (project, mark) = (root.join("project"), root.join("in-command"));
    let is_first = !mark.exists();
    if is_first {
        fs::create_dir_all(&project)?;
        tidied(&project, "fixture")?;
    }
    let repo = Repo::open(&project)?;
    let list = || -> Result<String> {
        let names = Vm.call(&["list"], vec![], [TALK_BYTES, 0], 120)?;
        Ok(String::from_utf8(names.head)?)
    };
    let copies = repo.read::<String>("SELECT record -> '$.copy' FROM talk", [])?;
    if !is_first {
        assert_eq!(copies.len(), 1, "not one conversation");
        assert!(list()?.contains(&copies[0]), "lost its copy");
    }
    let lives = RefCell::new(Lives::default());
    let mut team = Team {
        model: Worker {
            case,
            lives: &lives,
            end: End::Never,
        },
        sandbox: Local(Box::leak(Box::new(Real(mark))), || false),
    };
    assert!(live(&project, &mut team)?, "a fault of the machine");
    ensure!(!is_first, "nothing restarted the machine");
    let asked = lives.into_inner().asked;
    assert!(asked[0].contains("echo noted"), "began again: {}", asked[0]);
    assert!(!list()?.contains(&copies[0]), "kept its copy");
    let landed = repo.land_latest()?.context("nothing landed")?;
    assert_eq!(landed.outcome, Outcome::Landed);
    Ok(())
}

fn tidied(root: &Path, message: &str) -> Result<()> {
    let repo = init_named(root, sample(Runtime::Python), message)?;
    let policy = root.join(".git/policy.json");
    let command = format!("echo '{TIDY}' >>clamp.py");
    let after = json!({"after":{"repair":["bash","-c",command]}});
    fs::write(&policy, after.to_string())?;
    repo.policy(Some(&policy))?;
    pair::waiting(&repo, sample(Runtime::Python))
}

fn started(root: &Path, end: End, message: &str) -> Result<Fragile> {
    tidied(root, message)?;
    Ok(fragile(end))
}

fn fragile(end: End) -> Fragile {
    Fragile {
        own: Watched::new(None),
        calls: AtomicUsize::new(0),
        copies: AtomicUsize::new(0),
        end,
        is_in_command: AtomicBool::new(false),
        is_struck: AtomicBool::new(false),
        over: AtomicBool::new(false),
    }
}

fn talks(own: &Fragile) -> usize {
    own.own.open[1].load(Ordering::Relaxed)
}

struct Turn {
    saved: Checkpoint,
    lives: Lives,
    open: [usize; 2],
}

impl Turn {
    fn before(&self, end: End) -> bool {
        match end {
            End::AtCall(at) | End::NoStart(at) => self.lives.calls < at,
            End::BeforeReply(at) | End::AfterReply(at) => self.lives.asked.len() < at,
            End::Never | End::Unanswered | End::Gone(_) => false,
        }
    }

    fn save(repo: &Repo, team: &Crew<'_>, nr: usize, held: &Held) -> Result<Self> {
        let own = team.sandbox.1;
        let calls = own.calls.load(Ordering::Relaxed);
        let copies = own.copies.load(Ordering::Relaxed);
        assert!(calls > 0 && nr > 0);
        let open = own.own.open.each_ref().map(|n| n.load(Ordering::Relaxed));
        assert!(open[1] <= copies);
        let lives = Lives {
            calls,
            copies,
            ..team.model.lives.borrow().clone()
        };
        Ok(Self {
            saved: Checkpoint::save(repo, nr, held)?,
            lives,
            open,
        })
    }
}

fn lives(end: End, turn: Option<&Turn>, turns: &mut Vec<Turn>) -> Result<Lives> {
    let dir = tempdir()?;
    let own = fragile(end);
    let (repo, start, lives) = if let Some(turn) = turn {
        let (repo, start) = turn.saved.open(dir.path())?;
        own.calls.store(turn.lives.calls, Ordering::Relaxed);
        own.copies.store(turn.lives.copies, Ordering::Relaxed);
        for (count, value) in own.own.open.iter().zip(turn.open) {
            count.store(value, Ordering::Relaxed);
        }
        (repo, start, turn.lives.clone())
    } else {
        tidied(dir.path(), &format!("conversation {end:?}"))?;
        let repo = Repo::open(dir.path())?;
        repo.recover_workers()?;
        wake(&repo)?;
        (repo, (0, Held::new()), Lives::default())
    };
    let lives = RefCell::new(lives);
    let mut team = crew(&own, &lives, end);
    let is_done = play(&repo, &mut team, start, |team, nr, held| {
        if end == End::Never && nr > 0 {
            turns.push(Turn::save(&repo, team, nr, held)?);
        }
        Ok(())
    });
    let done = match end {
        End::Never => is_done?,
        _ => is_done.unwrap_or_default(),
    };
    if !done {
        assert_ne!(end, End::Never);
        let tries = Repo::open(dir.path())?.read::<u64>(TRIES, [])?;
        let is_free = !matches!(end, End::NoStart(_)) || tries.iter().all(|tries| *tries == 0);
        assert!(
            is_free,
            "a machine that does not answer cost a try: {end:?}"
        );
        assert!(live(dir.path(), &mut team)?, "died twice");
    } else {
        let is_reply = matches!(end, End::BeforeReply(_) | End::AfterReply(_));
        let is_struck = is_reply || own.is_struck.load(Ordering::Relaxed);
        assert!(!is_struck, "a fault that nobody noticed: {end:?}");
    }
    let repo = Repo::open(dir.path())?;
    let landed = repo.land_latest()?.context("nothing landed")?;
    assert_eq!(landed.outcome, Outcome::Landed);
    let fixed = fixture_text(dir.path().join("clamp.py"))?;
    assert_eq!(fixed.matches(TIDY).count(), 1, "{end:?}: {fixed}");
    let calls = own.calls.load(Ordering::Relaxed);
    if let End::AtCall(at) | End::NoStart(at) = end {
        assert!(calls >= at, "missed {end:?} after {calls} calls");
    }
    let team = crew(&own, &lives, End::Never);
    own.over.store(true, Ordering::Relaxed);
    team.tidy(&repo.project(), repo.last_run()?)?;
    assert_eq!(repo.read::<String>(TALKS, [])?, Vec::<String>::new());
    assert_eq!(talks(&own), 0, "a copy that nothing can use");
    let is_in_command = own.is_in_command.into_inner();
    Ok(Lives {
        calls,
        copies: own.copies.into_inner(),
        is_in_command,
        ..lives.into_inner()
    })
}

fn another_base(whole: &[String]) -> Result<()> {
    let is_old = |text: &String| text.contains(STARTS[1]);
    let review = whole.iter().position(|text| text.contains(REVIEW));
    let review = review.context("no review")?;
    assert!(!whole[..review].iter().any(is_old));
    assert!(whole[review..].iter().any(is_old), "nothing to carry on");
    let dir = tempdir()?;
    let own = started(dir.path(), End::Never, "another base")?;
    let lives = RefCell::new(Lives::default());
    let end = End::BeforeReply(review + 1);
    assert!(!live(dir.path(), &mut crew(&own, &lives, end))?);
    let repo = Repo::open(dir.path())?;
    let moved = "UPDATE talk SET step = 'other', record = json_set(record, '$.base', 'other')
        WHERE who = 'repair' AND record -> '$.answer' <> 'null'";
    assert_eq!(repo.write(moved, [])?, 1);
    assert!(live(dir.path(), &mut crew(&own, &lives, End::Never))?);
    let asked = lives.into_inner().asked;
    assert!(asked.len() > whole.len());
    let is_carried = asked.iter().any(is_old);
    assert!(!is_carried, "carried on from another base");
    Ok(())
}

fn gone_writer() -> Result<()> {
    for at in 1..=REQUESTS_MIN {
        let dir = tempdir()?;
        let root = dir.path();
        let own = started(root, End::Never, "gone writer")?;
        let lives = RefCell::new(Lives::default());
        assert!(!live(root, &mut crew(&own, &lives, End::BeforeReply(at)))?);
        let repo = Repo::open(root)?;
        let worked = "SELECT record -> '$.model' FROM talk WHERE who = 'repair'
            AND EXISTS (SELECT 1 FROM json_each(record, '$.messages')
                WHERE value LIKE '{\"Tool\"%')";
        let Some(writer) = repo.read::<String>(worked, [])?.pop() else {
            continue;
        };
        let own_id = MODELS.iter().copied().find(|id| **id == writer);
        let end = End::Gone(own_id.context("unknown writer")?);
        assert!(live(root, &mut crew(&own, &lives, end))?);
        assert!(
            repo.read::<String>(AUTHORS, [])?.contains(&writer),
            "lost a writer who left at {at}"
        );
        return Ok(());
    }
    bail!("no writer was cut off at work")
}

fn unanswered() -> Result<()> {
    let dir = tempdir()?;
    let own = started(dir.path(), End::Never, "unanswered repair")?;
    let lives = RefCell::new(Lives::default());
    let root = dir.path();
    assert!(!live(root, &mut crew(&own, &lives, End::Unanswered))?);
    let repo = Repo::open(root)?;
    let saved = repo.read::<String>(TALKS, [])?;
    assert!(saved.iter().any(|who| who == "repair"), "lost the writer");
    let first = "SELECT record -> '$.tried[0]' FROM talk WHERE who = 'repair'";
    let first = repo
        .read::<String>(first, [])?
        .pop()
        .context("no handover")?;
    let cut_offs = || -> Result<u32> {
        let unfinished = repo.unfinished()?;
        let writer = unfinished.last().context("missing writer")?;
        assert_eq!(writer.id, repo.last_run()?);
        Ok(writer.cut_offs)
    };
    assert_eq!(cut_offs()?, 0, "ignored the tool work");
    assert!(!live(root, &mut crew(&own, &lives, End::Unanswered))?);
    assert_eq!(cut_offs()?, 1, "no new work");
    let at = lives.borrow().asked.len();
    assert!(live(root, &mut crew(&own, &lives, End::Never))?);
    assert!(
        repo.read::<String>(AUTHORS, [])?.contains(&first),
        "lost a writer"
    );
    let resumed = &lives.borrow().asked[at];
    assert!(
        resumed.contains(r#""role":"tool""#),
        "the writer started over"
    );
    Ok(())
}

fn another_name(whole: &Lives) -> Result<()> {
    let is_writer = |text: &String| text.contains("Repair each entry in evidence.bugs");
    let writer = whole.asked.iter().position(is_writer);
    let end = End::BeforeReply(writer.context("no writer")? + 3);
    let dir = tempdir()?;
    let own = started(dir.path(), end, "another name")?;
    let lives = RefCell::new(Lives::default());
    assert!(!live(dir.path(), &mut crew(&own, &lives, end))?);
    let repo = Repo::open(dir.path())?;
    let origin = Origin {
        project: repo.project(),
        run: repo.last_run()?,
        attempt: 1,
        step: "any".into(),
    };
    let [old, new] = ["clamp.symbiote.py", "clamp_symbiote.py"];
    let [before, now] = [old, new].map(|name| {
        let probe = format!("{}\n", sample(Runtime::Python).probe);
        let other = (format!("{name}.1"), pair::PYTHON.into());
        kept(&origin, "repair", &[(name.into(), probe), other].into())
    });
    let place = FOLDERS.project(&before);
    let of = |path: &Path| path.ancestors().nth(2).map(Path::to_owned);
    let folders = [FOLDERS.project(&now), place.clone()].map(|path| of(&path));
    let [Some(from), Some(to)] = folders else {
        bail!("no folder of a copy")
    };
    fs::rename(from, to)?;
    let rename = format!(
        "set -e; own=(-c core.hooksPath=/dev/null -c user.name=a -c user.email=a@b)
        git \"${{own[@]}}\" mv {new} {old}
        git \"${{own[@]}}\" mv {new}.1 {old}.1
        git \"${{own[@]}}\" commit -q --amend --no-edit
        rm {old} {old}.1; git rev-parse HEAD"
    );
    let mut shell = Command::new("bash");
    let shell = shell.args(["-c", &rename]).current_dir(place);
    let head = String::from_utf8(process::run(shell, vec![], TALK_BYTES, 30)?)?;
    let older = "UPDATE talk SET record = json_set(replace(record, ?1, ?2),
        '$.copy', ?3, '$.original', ?4)";
    assert_eq!(repo.write(older, (new, old, before, head.trim()))?, 1);
    assert!(live(dir.path(), &mut crew(&own, &lives, End::Never))?);
    let asked = lives.into_inner().asked;
    assert_eq!(asked.len(), whole.asked.len() + 1, "began again");
    assert_eq!(own.copies.into_inner(), whole.copies, "another copy");
    Ok(())
}

fn no_bloat() -> Result<()> {
    let dir = tempdir()?;
    let own = started(dir.path(), End::Never, "conversation storage")?;
    let lives = RefCell::new(Lives::default());
    assert!(!live(
        dir.path(),
        &mut crew(&own, &lives, End::BeforeReply(2))
    )?);
    let repo = Repo::open(dir.path())?;
    let run = repo.last_run()?;
    let project = repo.project();
    let hunt = Origin {
        project: project.clone(),
        run,
        attempt: 1,
        step: "any".into(),
    };
    let own_copy = repo.read::<String>("SELECT record -> '$.copy' FROM talk", [])?;
    let size = || Ok::<_, anyhow::Error>(repo.read::<usize>(PAGES, [])?[0]);
    let before = size()?;
    for at in 0..SAVES {
        hunt.save(
            "judge",
            &json!({"text":"x".repeat(TALK_BYTES),"copy":own_copy[0],"at":at}),
        )?;
    }
    assert_eq!(repo.read::<String>(TALKS, [])?, ["hunt", "judge"]);
    let after = size()?;
    assert!(
        after < before + 3 * TALK_BYTES,
        "grew by {}",
        after - before
    );
    let over = "DELETE FROM talk WHERE who = 'repair'";
    desk::gives_up(&repo, hunt.clone(), sample(Runtime::Python))?;
    assert_eq!(repo.write(over, [])?, 1);
    desk::answered_late(&repo, &hunt, sample(Runtime::Python))?;
    assert_eq!(repo.write(over, [])?, 1);
    desk::looked_at(&repo, &hunt, sample(Runtime::Python))?;
    own.own.note(&["new", "talk-of-the-writer"]);
    assert_eq!(repo.write(over, [])?, 1);
    let team = crew(&own, &lives, End::Never);
    let [this, next] = [run, run + 1].map(|run| format!("-{run}-"));
    let of_another = FOLDERS.project(&own_copy[0].replace(&this, &next));
    fs::create_dir_all(&of_another)?;
    let another = "INSERT INTO run (id, record, written)
        SELECT id + 1, record, -1 FROM run WHERE id = ?1";
    assert_eq!(repo.write(another, [run])?, 1);
    team.tidy(&project, run)?;
    assert!(of_another.exists(), "took the copy of another run");
    symbiote_providers::machine::tidy(&FOLDERS, &project, None)?;
    assert!(of_another.exists(), "lost an unfinished copy on restart");
    let ended = "DELETE FROM run WHERE id = ?1";
    assert_eq!(repo.write(ended, [run + 1])?, 1);
    symbiote_providers::machine::tidy(&FOLDERS, &project, None)?;
    assert!(!of_another.exists(), "left a copy behind");
    assert_eq!(talks(&own), 1, "took the copy of an open run");
    let end = "UPDATE run SET record = json_set(record, '$.outcome', 'interrupted') WHERE id = ?1";
    assert_eq!(repo.write(end, [run])?, 1);
    team.tidy(&project, run)?;
    assert_eq!(repo.read::<String>(TALKS, [])?, Vec::<String>::new());
    assert_eq!(talks(&own), 0, "kept the copy of a run that is over");
    assert!(size()? <= after, "more bytes for fewer conversations");
    Ok(())
}
