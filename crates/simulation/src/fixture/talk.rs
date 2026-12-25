use super::*;
use desk::Watched;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::AtomicBool;
use symbiote_engine::Origin;

const CUT_OFF: &str = "Symbiote stopped while this command ran";
const KILLED: &str = "killed during simulation";
const NOTE: &str = "notes.txt";
const REQUESTS_MIN: usize = 12;
const TALK_BYTES: usize = 1024 * 1024;
const SAVES: usize = 40;
const PAGES: &str = "SELECT json_quote(page_count * 4096) FROM pragma_page_count()";
const TALKS: &str = "SELECT json_quote(who) FROM talk";

pub(super) fn replay() -> Result<()> {
    let whole = lives(None, None)?;
    assert!(
        whole.asked.len() >= REQUESTS_MIN,
        "{} requests",
        whole.asked.len()
    );
    assert_eq!(whole.cut_off, 0);
    for at in 1..=whole.calls {
        let ended = lives(Some(at), None).with_context(|| format!("killed at call {at}"))?;
        let asked: BTreeSet<_> = ended.asked.iter().collect();
        assert_eq!(
            asked.len(),
            ended.asked.len(),
            "one turn twice after call {at}"
        );
        let looks = usize::from(ended.cut_off > 0);
        let turns = whole.asked.len()..=whole.asked.len() + looks;
        assert!(
            turns.contains(&asked.len()),
            "{} turns after call {at}",
            asked.len()
        );
        if ended.is_in_command {
            assert_eq!(
                ended.cut_off, 1,
                "told nothing of the command cut off at {at}"
            );
            assert_eq!(
                ended.copies, whole.copies,
                "went on in another copy at {at}"
            );
        }
    }
    for at in 1..=whole.asked.len() {
        let ended = lives(None, Some(at)).with_context(|| format!("killed at request {at}"))?;
        assert_eq!(
            ended.asked[at],
            ended.asked[at - 1],
            "another turn after {at}"
        );
        assert_eq!(ended.asked.len(), whole.asked.len() + 1, "request {at}");
        assert_eq!((ended.cut_off, ended.copies), (0, whole.copies));
    }
    no_bloat()
}

struct Fragile {
    own: Watched,
    calls: AtomicUsize,
    copies: AtomicUsize,
    dies_at: Option<usize>,
    is_in_command: AtomicBool,
}

impl Machine for &Fragile {
    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        let ran = self.own.call(args, input, kept, secs)?;
        let is_talk = args[args.len() - 1].starts_with("talk-");
        let is_new = args[0] == "from" && is_talk;
        self.copies
            .fetch_add(usize::from(is_new), Ordering::Relaxed);
        let nr = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        if self.dies_at == Some(nr) {
            let is_command = args[args.len() - 1].contains("$HOME/.command");
            self.is_in_command.store(is_command, Ordering::Relaxed);
            resume_unwind(Box::new(KILLED));
        }
        assert!(nr > 0);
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

#[derive(Default)]
struct Lives {
    asked: Vec<String>,
    cut_off: usize,
    calls: usize,
    copies: usize,
    is_in_command: bool,
}

struct Worker<'a> {
    case: Sample,
    lives: &'a RefCell<Lives>,
    dies_at: Option<usize>,
}

impl Model for Worker<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let text = json!([request["model"], messages]).to_string();
            let mut lives = self.lives.borrow_mut();
            lives.asked.push(text);
            if self.dies_at == Some(lives.asked.len()) {
                resume_unwind(Box::new(KILLED));
            }
            let begin = messages.iter().rposition(|one| {
                let text = one["content"].as_str().unwrap_or_default();
                text.contains("\"instructions\":")
            });
            let told = messages[begin.context("no stage")?..].iter();
            let told = told.filter(|one| one["role"] == "tool");
            let told: Vec<_> = told.filter_map(|one| one["content"].as_str()).collect();
            let is_last = |text: &&&str| text.starts_with(CUT_OFF);
            lives.cut_off += usize::from(told.last().as_ref().is_some_and(is_last));
            Ok(response(self.answer(stage_text(&request), &told)?))
        })
    }
}

impl Worker<'_> {
    fn answer(&self, stage: &str, told: &[&str]) -> Result<Value> {
        let case = self.case;
        let fixed = case.source.replace(case.before, case.after);
        let is_fix = stage.contains("Fix ONLY the single proven");
        let write = if is_fix {
            format!("cat >{} <<'END'\n{fixed}END\n", case.path)
        } else {
            format!("echo noted >>{NOTE}\n")
        };
        let [file, words] = [[NOTE, "noted"], [case.path, case.after]][usize::from(is_fix)];
        let look = format!("grep -q '{words}' {file} || {{\n{write}}}\ncat {file}");
        let seen = [String::from("noted\n"), fixed][usize::from(is_fix)].clone();
        assert!(told.len() <= 3, "{told:?}");
        match told.last() {
            None => return Ok(json!({"command":write})),
            Some(last) if **last != format!("exit 0\n{seen}") => {
                return Ok(json!({"command":look}));
            }
            _ => {}
        }
        Ok(if is_fix {
            json!({})
        } else if stage.contains("SKEPTICAL REFUTATION") || stage.contains("RAW PROPOSED") {
            json!({"approve":true,"reason":"supported"})
        } else {
            json!({"finding":{"title":"upper bound","probe":case.probe}})
        })
    }
}

type Crew<'a> = Team<Worker<'a>, Quick<'a>>;

fn crew<'a>(own: &'a Fragile, lives: &'a RefCell<Lives>, dies_at: Option<usize>) -> Crew<'a> {
    let case = sample(Runtime::Python);
    let model = Worker {
        case,
        lives,
        dies_at,
    };
    let sandbox = Quick(Checks(case), own);
    assert_ne!(dies_at, Some(0));
    Team { model, sandbox }
}

fn live(root: &Path, team: &mut Crew<'_>) -> Result<bool> {
    let repo = Repo::open(root)?;
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    repo.recover_workers()?;
    let one = AssertUnwindSafe(|| -> Result<()> {
        if repo.approvals()?.is_empty() {
            let run = controller.round(team)?.context("no round")?;
            assert_eq!(run.outcome, Outcome::Ready);
        }
        team.tidy(&repo.project())
    });
    let ended = catch_unwind(one);
    let is_over = ended.as_ref().is_err_and(|why| why.is::<&str>());
    assert!(is_over || ended.is_ok(), "a scene went wrong");
    ended.map_or(Ok(false), |ended| ended.map(|()| true))
}

fn started(root: &Path, dies_at: Option<usize>) -> Result<Fragile> {
    init(root, sample(Runtime::Python))?;
    assert_ne!(dies_at, Some(0));
    Ok(Fragile {
        own: Watched::new(None),
        calls: AtomicUsize::new(0),
        copies: AtomicUsize::new(0),
        dies_at,
        is_in_command: AtomicBool::new(false),
    })
}

fn talks(own: &Fragile) -> usize {
    let open = own.own.open.lock().expect("no panic with the names");
    open.iter().filter(|name| name.starts_with("talk-")).count()
}

fn lives(at_call: Option<usize>, at_request: Option<usize>) -> Result<Lives> {
    let dir = tempdir()?;
    let own = started(dir.path(), at_call)?;
    let lives = RefCell::new(Lives::default());
    let mut team = crew(&own, &lives, at_request);
    let is_killed = at_call.is_some() || at_request.is_some();
    assert_eq!(
        live(dir.path(), &mut team)?,
        !is_killed,
        "killed at the wrong moment"
    );
    assert!(!is_killed || live(dir.path(), &mut team)?, "died twice");
    let repo = Repo::open(dir.path())?;
    assert_eq!(
        repo.land_latest()?.context("nothing landed")?.outcome,
        Outcome::Landed
    );
    let calls = own.calls.load(Ordering::Relaxed);
    team.tidy(&repo.project())?;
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

fn no_bloat() -> Result<()> {
    let dir = tempdir()?;
    let own = started(dir.path(), None)?;
    let lives = RefCell::new(Lives::default());
    assert!(!live(dir.path(), &mut crew(&own, &lives, Some(2)))?);
    let repo = Repo::open(dir.path())?;
    let run = repo.last_run()?;
    let project = repo.project();
    let hunt = Origin {
        project: project.clone(),
        run,
        attempt: 1,
        step: "any".into(),
    };
    let size = || Ok::<_, anyhow::Error>(repo.read::<usize>(PAGES, [])?[0]);
    let before = size()?;
    for at in 0..SAVES {
        hunt.save("judge", &json!({"text":"x".repeat(TALK_BYTES),"at":at}))?;
    }
    assert_eq!(repo.read::<String>(TALKS, [])?, ["hunt", "judge"]);
    let after = size()?;
    assert!(
        after < before + 3 * TALK_BYTES,
        "grew by {}",
        after - before
    );
    let team = crew(&own, &lives, None);
    team.tidy(&project)?;
    assert_eq!(talks(&own), 1, "took the copy of an open run");
    let end = "UPDATE run SET record = json_set(record, '$.outcome', 'interrupted') WHERE id = ?1";
    assert_eq!(repo.write(end, [run])?, 1);
    team.tidy(&project)?;
    assert_eq!(repo.read::<String>(TALKS, [])?, Vec::<String>::new());
    assert_eq!(talks(&own), 0, "kept the copy of a run that is over");
    assert!(size()? <= after, "more bytes for fewer conversations");
    Ok(())
}
