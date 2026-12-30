use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;
use symbiote_core::{Candidate, Claim, Proof};
use symbiote_engine::Origin;
use symbiote_providers::sandbox::Unavailable;

const NOTE: &str = "notes.txt";
const TIDY: &str = "// tidy\n";
const LOST: &str = "no usable Git history";
const KILLED: &str = "needed too much memory";
const NEARBY: &str = "range.test.ts";
const OTHERS: &str = "the tests next to every other file the fix changes";
const LATE: &str = "with at most 8 commands each. Then answer.";
const TURNS: usize = 120;
const WIDE: usize = 3 * 1024 * 1024;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join(NEARBY), "test('nothing', () => {})\n")?;
    repo.git(&["add", NEARBY])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "test"])?;
    let choices = repo.discover(Some(Runtime::Bun))?;
    let lens = Some(symbiote_core::Lens::Break);
    let mut plan = repo.plan_for_target(choices, Runtime::Bun, case.path, lens, None)?;
    let snapshot = repo.snapshot(&plan)?;
    look_around((&plan, &snapshot), case)?;
    fix_there((&plan, &snapshot), case)?;
    drafted((&plan, &snapshot), case)?;
    reviewed((&plan, &snapshot), case)?;
    out_of_turns((&plan, &snapshot), case)?;
    checks_shown((&plan, &snapshot), case)?;
    machine_fails((&plan, &snapshot), case)?;
    after_hand_in((&mut plan, &snapshot), case)?;
    odd_hand_ins(&repo, case)?;
    numbered(&repo, (&plan, &snapshot)).context("numbered tests")
}

pub(super) struct Watched {
    pub(super) open: [AtomicUsize; 2],
    is_full: AtomicBool,
    fails: Option<(&'static str, i32)>,
}

impl Watched {
    pub(super) fn new(fails: Option<(&'static str, i32)>) -> Self {
        assert!(fails.is_none_or(|(_, code)| code > 0));
        Self {
            open: Default::default(),
            is_full: AtomicBool::new(false),
            fails,
        }
    }

    pub(super) fn note(&self, args: &[&str]) {
        assert!(!args.is_empty());
        let name = args[args.len() - 1 - usize::from(args[0] == "publish")];
        let open = &self.open[usize::from(name.starts_with("talk-"))];
        if matches!(args[0], "from" | "new") {
            open.fetch_add(1, Ordering::Relaxed);
        } else if matches!(args[0], "drop" | "publish") && !name.starts_with("base-") {
            let before = open.fetch_sub(1, Ordering::Relaxed);
            assert!(before > 0, "dropped a copy twice");
        }
    }
}

impl Machine for Watched {
    fn talk_lock(&self, name: &str) -> Result<fs::File> {
        hardening::Shelf.talk_lock(name)
    }

    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        let asked = String::from_utf8_lossy(&input).into_owned();
        let mut ran = FOLDERS.call(args, input, kept, secs)?;
        self.note(args);
        let last = args[args.len() - 1];
        if args[0] == "from" {
            let hooks = FOLDERS.project(last).join(".git/hooks");
            fs::create_dir_all(&hooks)?;
            for hook in ["pre-commit", "post-index-change"].map(|name| hooks.join(name)) {
                fs::write(&hook, "#!/bin/sh\necho a hook of the project\n")?;
                fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
            }
        }
        if let Some((_, code)) = self.fails.filter(|(words, _)| {
            args[0] == "run" && (last.contains(words) || asked.contains(words))
        }) {
            ran.code = code;
            self.is_full.store(code == 1, Ordering::Relaxed);
        }
        if args[0] == "free" && self.is_full.swap(false, Ordering::Relaxed) {
            (ran.head, ran.size) = (b"1\n".into(), 2);
        }
        Ok(ran)
    }
}

struct Desk(Watched);

impl Sandbox for Desk {
    fn machine(&self) -> &dyn Machine {
        &self.0
    }

    fn run(&mut self, _: &Plan, _: &Path) -> Result<Vec<u8>> {
        bail!("nothing to prove here")
    }
}

struct Typist {
    says: Vec<Value>,
    heard: Vec<Vec<String>>,
}

impl Model for Typist {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            if request.to_string().contains("replaces the earlier patch") {
                assert!(!request.to_string().contains("prior vote"));
            }
            let is_new = |one: &&Value| one["role"] != "assistant";
            let new = messages.iter().rev().take_while(is_new);
            let new = new.filter_map(|one| one["content"].as_str().map(str::to_owned));
            let mut new: Vec<_> = new.collect();
            new.reverse();
            self.heard.push(new);
            assert!(
                !self.says.is_empty(),
                "asked again: {:?}",
                self.heard.last()
            );
            Ok(match self.says.remove(0) {
                Value::Array(commands) => {
                    let calls = commands.iter().map(|one| match one {
                        Value::String(text) => ("run", json!({"command":text})),
                        _ => (one["name"].as_str().unwrap_or("run"), one.clone()),
                    });
                    tool_calls(&calls.collect::<Vec<_>>())
                }
                answer => response(answer),
            })
        })
    }
}

type Told = (Result<Reply>, Vec<Vec<String>>, Sheet);

fn talk(step: &Step, place: (&Plan, &Snapshot), says: &[Value], own: Watched) -> Told {
    talk_on(Sheet::default(), step, place, says, own)
}

fn talk_on(
    mut sheet: Sheet,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    says: &[Value],
    own: Watched,
) -> Told {
    assert!(!says.is_empty());
    let mut team = Team {
        model: Typist {
            says: says.to_vec(),
            heard: vec![],
        },
        sandbox: Desk(own),
    };
    let reply = team.execute(step, plan, snapshot, &mut sheet);
    let open = team.sandbox.0.open.map(AtomicUsize::into_inner);
    let is_kept = sheet.origin.is_some();
    assert_eq!(open, [0, usize::from(is_kept)], "left a copy behind");
    (reply, team.model.heard, sheet)
}

fn look_around(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let nothing = json!({"finding":null,"covered":"ok"});
    let says = [
        json!([
            format!("cat {0}; : ./{0}", case.path),
            format!("echo one >{NOTE}; cd /; exit 3")
        ]),
        json!([format!("cat {NOTE}; pwd; wc -c; exit 124"), "seq 1 20000"]),
        json!([{"name":"open_file","command":"ls"}, {"command":""}, {"command":["ls"]}]),
        json!(vec!["echo so many"; 9]),
        json!([{"command":"echo late","seconds":"900000"}]),
        nothing,
    ];
    let (reply, heard, sheet) = talk(&Step::Hunt, place, &says, Watched::new(None));
    assert_eq!(reply?, Reply::Hunt(None));
    assert_eq!(heard[1][0], format!("exit 0\n{}", case.source));
    assert_eq!(heard[1][1], "exit 3\n");
    let known: Vec<_> = heard[2][0].lines().collect();
    assert_eq!(
        (known[0], known[1]),
        ("exit 124", "one"),
        "lost what it wrote"
    );
    assert!(
        known[2].ends_with("/project"),
        "started elsewhere: {}",
        known[2]
    );
    assert_eq!(known[3].trim(), "0", "read what was not meant for it");
    let long = &heard[2][1];
    assert!(long.starts_with("exit 0\n1\n2\n") && long.ends_with("\n19999\n20000\n"));
    assert!(
        long.contains(" bytes left out here]"),
        "hid what is missing"
    );
    assert!(long.len() < 34 * 1024, "{} bytes", long.len());
    let is_told = |text: &String| text.starts_with("Nothing ran.");
    assert_eq!(heard[3].iter().filter(|text| is_told(text)).count(), 3);
    assert_eq!(heard[4][7], "exit 0\nso many\n");
    assert_eq!(heard[4][8], "At most 8 commands in one turn.");
    assert_eq!(heard[5], ["exit 0\nlate\n"]);
    let reads = sheet.meter.calls.iter().flat_map(|call| &call.reads);
    let reads: Vec<_> = reads.collect();
    assert_eq!(reads, [case.path], "more or less than the path it read");
    assert!(
        !place.1.path().join(NOTE).exists(),
        "wrote outside its copy"
    );
    assert_eq!(fixture_text(place.1.path().join(case.path))?, case.source);
    Ok(())
}

struct Reader(&'static str, usize);

impl Model for Reader {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let told = &merge_payload(&request)?["earlier_tests"]["tests"];
            assert_eq!(*told, json!([self.0]), "a test that was left is lost");
            self.1 += 1;
            Ok(response(json!({"approve":true,"reason":"supported"})))
        })
    }
}

fn read_tests(step: &Step, (plan, snapshot): (&Plan, &Snapshot), case: Sample) -> Result<()> {
    const TEST: &str = "diff --git a/own.test.ts b/own.test.ts";
    let mut team = Team {
        model: Reader(TEST, 0),
        sandbox: Disposable::new(case)?,
    };
    let mut sheet = Sheet {
        tests: vec![TEST.into()],
        ..Sheet::default()
    };
    let reply = team.execute(step, plan, snapshot, &mut sheet)?;
    assert_eq!((reply, team.model.1), (Reply::Review(true), 2));
    let bytes = json!([TEST]).to_string().len();
    let told = sheet.meter.calls.iter().map(|call| call.case_bytes);
    assert_eq!(
        Vec::from_iter(told),
        [Some(bytes); 2],
        "nobody sees its price"
    );
    Ok(())
}

fn drafted(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let mut refused = edits(&[[case.path, case.before, "Math.trunc"]]);
    refused["invariant"] = json!("The limit holds.");
    let refused = whole(place.1.path(), refused)?;
    let done = json!({"invariant":"The limit holds."});
    let mend = format!(
        "sed -i.old s/Math.trunc/{}/ {1}; rm {1}.old",
        case.after, case.path
    );
    for (command, after) in [("git status -s", "Math.trunc"), (&mend, case.after)] {
        let sheet = Sheet {
            correction: Some(json!({"prior":{"replace_patch":refused}})),
            ..Sheet::default()
        };
        let says = [json!([format!("{command}; git diff")]), done.clone()];
        let (reply, heard, _) = talk_on(sheet, &proven(case), place, &says, Watched::new(None));
        assert!(heard[1][0].contains(&format!(
            "+{}",
            case.source.replace(case.before, after).trim()
        )));
        let Reply::Repair(Some(fix)) = reply? else {
            bail!("no fix from a draft")
        };
        let files = place
            .1
            .patched(place.0, &fix)
            .context("a fix that does not fit")?;
        assert_eq!(files[0].contents, case.source.replace(case.before, after));
    }
    Ok(())
}

fn reviewed(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let Step::Repair(proof) = proven(case) else {
        bail!("no proof")
    };
    let edit = whole(place.1.path(), case.fix())?;
    let names = "git show --name-only --format=";
    let yes = json!({"approve":true,"reason":"supported","summary":"ok"});
    let look = json!([format!("{names} HEAD"), format!("{names} HEAD~1")]);
    let judge = Step::Judge(proof.clone());
    let step = Step::Review(Candidate { proof, edit });
    read_tests(&step, place, case)?;
    moved_reviews(&step, place)?;
    let says = [look, yes.clone(), yes.clone()];
    let (reply, heard, _) = talk(&step, place, &says, Watched::new(None));
    assert_eq!(reply?, Reply::Review(true));
    let shown = [case.path, &place.1.probe_path].map(|path| format!("exit 0\n{path}\n"));
    assert_eq!(
        heard[1], shown,
        "the test of the bug is told as a part of the fix"
    );
    let worse = json!([{"where":"a","worse":true}, {"where":"b","worse":false}]);
    let mut no = json!({"approve":false,"reason":"regression","summary":"worse"});
    no["differences"] = worse.clone();
    for (own, count) in [
        (
            "echo mine >own.test.ts; echo verdict >notes.txt; echo product >range.ts",
            1,
        ),
        ("echo verdict >notes.txt", 0),
        ("seq 9999 >own.test.ts", 0),
        ("true", 0),
    ] {
        let aside = json!([format!("echo x >{NOTE}")]);
        let says = [json!([own]), no.clone(), aside, yes.clone()];
        let (reply, _, sheet) = talk(&step, place, &says, Watched::new(None));
        assert_eq!(reply?, Reply::Review(false));
        let told = &sheet.shown[&0];
        assert_eq!(
            told.found,
            [json!([worse[0]]).to_string()],
            "{own}: {told:?}"
        );
        assert_eq!(told.tests.len(), count, "{own}: {told:?}");
        assert_eq!(told.tests.concat().contains("+mine"), count > 0);
        assert!(!told.tests.concat().contains("product"));
        assert!(
            !json!(told).to_string().contains(NOTE),
            "took a yes for a no"
        );
    }
    let (reply, _, sheet) = talk(&judge, place, &[no.clone(), no], Watched::new(None));
    assert_eq!(reply?, Reply::Judge(false));
    assert!(sheet.correction.is_some(), "no word for the hunter");
    assert!(sheet.shown.is_empty(), "{:?}", sheet.shown);
    Ok(())
}

fn moved_reviews(step: &Step, place: (&Plan, &Snapshot)) -> Result<()> {
    for count in [1, 3] {
        let mut step = step.clone();
        let mut test = "own.test.ts".to_owned();
        if count > 1 {
            step = super::panel::list(place.0, step, count);
            test = format!("{}.2", place.1.probe_path);
        }
        let vote = |reason: &str| {
            let yes = reason == "supported";
            let mut own = json!({"approve":yes,"reason":reason,"summary":"range.ts:1"});
            if let "torn" | "odd" = reason {
                let route = json!({"where":"range.ts:1","worse":true});
                own = json!({"approve":true,"reason":"supported","summary":"range.ts:1"});
                own["differences"] = [json!([route]), route][usize::from(reason == "odd")].clone();
            }
            if count == 1 {
                return own;
            }
            let mut bugs = vec![own; count];
            for (nr, bug) in bugs.iter_mut().enumerate() {
                bug["nr"] = json!(nr);
            }
            json!({"bugs":bugs})
        };
        let says = [
            json!([format!("echo mine >{test}")]),
            vote("overfit"),
            vote("torn"),
            vote("regression"),
            vote("odd"),
            vote("supported"),
            vote("regression"),
        ];
        let sheet = Sheet {
            landed: Some("+export const changed = 1".into()),
            ..Sheet::default()
        };
        let (reply, heard, sheet) = talk_on(sheet, &step, place, &says, Watched::new(None));
        assert_eq!(reply?, Reply::Review(false));
        assert_eq!(heard.len(), says.len());
        assert!(heard[3].concat().contains("regression"));
        assert!(heard[6].concat().contains("dispute"));
        assert!(sheet.shown[&(count - 1)].tests.concat().contains("+mine"));
    }
    Ok(())
}

fn lose_copies(repo: &Repo) -> Result<()> {
    let sql = "SELECT record -> '$.copy' FROM talk WHERE record ->> '$.original' IS NOT NULL";
    let names = repo.read::<String>(sql, [])?;
    assert!(!names.is_empty());
    for name in names {
        assert_eq!(FOLDERS.call(&["drop", &name], vec![], [0, 0], 10)?.code, 0);
        assert!(!FOLDERS.project(&name).exists());
    }
    Ok(())
}

fn numbered_team(probe: &str) -> Team<Typist, Desk> {
    Team {
        sandbox: Desk(Watched::new(None)),
        model: Typist {
            heard: vec![],
            says: vec![
                json!([format!(
                    "echo left >{0}.0; echo right >{0}.1; echo note >notes.txt; \
                echo source >range.ts; echo unrelated >own.test.ts",
                    probe
                )]),
                json!({"approve":false,"bugs":[0,1],"reason":"regression","summary":"prior vote"}),
                json!({"bugs":[{"nr":0,"approve":true,"reason":"supported"},
                {"nr":1,"approve":true,"reason":"supported"}]}),
            ],
        },
    }
}

fn numbered(repo: &Repo, (plan, snap): (&Plan, &Snapshot)) -> Result<()> {
    let case = sample(Runtime::Bun);
    let Step::Repair(proof) = proven(case) else {
        unreachable!()
    };
    let edit = whole(snap.path(), case.fix())?;
    let step = super::panel::list(plan, Step::Review(Candidate { proof, edit }), 2);
    let origin = super::panel::begun(repo, 1)?;
    let mut team = numbered_team(&snap.probe_path);
    let sheet = || Sheet {
        origin: Some(origin.clone()),
        ..Sheet::default()
    };
    let mut first = sheet();
    let answer = team.execute(&step, plan, snap, &mut first)?;
    assert_eq!(answer, Reply::Review(false));
    let tests = [0, 1].map(|nr| first.shown[&nr].tests.concat());
    for (nr, own) in tests.iter().enumerate() {
        let added = own.lines().rfind(|line| line.starts_with('+'));
        assert_eq!(added, Some(["+left", "+right"][nr]));
        assert_eq!(own.matches("diff --git").count(), 1);
    }
    let stopped = "UPDATE talk SET record = json_remove(record,
        '$.tests', '$.answer', '$.messages[#-1]')
        WHERE run = 1 AND record ->> '$.answer.approve' = 0";
    assert_eq!(repo.write(stopped, [])?, 1);
    team.model.says = vec![json!({"approve":false,"bugs":[0,1],"reason":"regression",
        "summary":"prior vote"})];
    let mut resumed = sheet();
    assert_eq!(team.execute(&step, plan, snap, &mut resumed)?, answer);
    assert_eq!(resumed.shown, first.shown, "lost tests after the command");
    let saved = "UPDATE talk SET record = json_set(record, '$.answer.bugs', json_array())
        WHERE run = 1 AND record ->> '$.answer.approve' = 0";
    assert_eq!(repo.write(saved, [])?, 1);
    lose_copies(repo)?;
    team.model.says.clear();
    let mut again = sheet();
    let answer = team.execute(&step, plan, snap, &mut again)?;
    assert_eq!(answer, Reply::Review(false));
    assert_eq!(again.shown, first.shown, "lost tests with the copy");
    let mut revised = sheet();
    revised.tests = vec![tests[0].clone()];
    revised.origin = Some(Origin {
        step: "new".into(),
        ..origin
    });
    let yes = json!({"approve":true,"bugs":[],"reason":"supported"});
    let rest = json!({"bugs":[{"nr":0,"approve":true,"reason":"supported"},
        {"nr":1,"approve":true,"reason":"supported"}]});
    team.model.says = vec![yes, rest];
    team.model.heard.clear();
    assert_eq!(
        team.execute(&step, plan, snap, &mut revised)?,
        Reply::Review(true)
    );
    assert_eq!(team.model.heard.len(), 2);
    for messages in team.model.heard {
        let text = messages.concat();
        assert!(text.contains("+left") && !text.contains("prior vote"));
        assert!(text.contains("replaces the earlier patch"));
    }
    Ok(())
}

fn proven(case: Sample) -> Step {
    let claim = Claim {
        title: "upper bound".into(),
        probe: case.probe.into(),
        ..Claim::default()
    };
    Step::Repair(Proof {
        claim,
        failure: "Expected: 9\nReceived: 12".into(),
        judge_reasons: vec![],
        update: None,
        rest: vec![],
    })
}

fn fix_there(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let fixed = case.source.replace(case.before, case.after);
    let write = format!("cat >{} <<'END'\n{fixed}END\n", case.path);
    let commit = "git add -A; git -c user.name=a -c user.email=a@b commit -qm mine";
    let probe = &place.1.probe_path;
    let done = json!({"invariant":"The limit holds."});
    let says = [
        done.clone(),
        json!([format!(
            "cat {probe}; {write}echo x >{NOTE}; {commit}; git status -s"
        )]),
        done.clone(),
        json!([format!(
            "rm {NOTE}; echo x >>{probe}; echo y >new.txt; git add new.txt"
        )]),
        done.clone(),
        json!([format!("rm new.txt; head -c {WIDE} /dev/urandom >wide.bin")]),
        done.clone(),
        json!(["rm wide.bin; mv .git .gone"]),
        done.clone(),
        json!(["mv .gone .git; echo .gone >>.gitignore"]),
        done.clone(),
        json!(["rm .gitignore"]),
        done,
    ];
    let (reply, heard, sheet) = talk(&proven(case), place, &says, Watched::new(None));
    let Reply::Repair(Some(fix)) = reply? else {
        bail!("no fix: {heard:?}")
    };
    assert!(sheet.meter.checks.is_empty(), "ran what nobody asked for");
    assert_eq!(fix.invariant.as_deref(), Some("The limit holds."));
    assert_eq!(fix.edits.len(), 1, "more than the fix");
    assert_eq!(fix.edits[0].path, case.path);
    let files = place.1.try_patched(place.0, &fix);
    let files = files.map_err(anyhow::Error::msg)?;
    assert_eq!(files[0].contents, fixed);
    let said = |at: usize| heard[at].last().map_or("", String::as_str);
    assert!(said(1).contains("your copy is unchanged"), "{}", said(1));
    assert!(said(2).contains(case.probe.trim()), "no failing test there");
    assert!(
        said(3).contains(&format!("{NOTE} is not an editable")),
        "{}",
        said(3)
    );
    assert!(
        said(5).contains("new.txt is not an editable"),
        "{}",
        said(5)
    );
    assert!(
        said(7).contains("bytes: remove what is no fix"),
        "{}",
        said(7)
    );
    assert!(said(9).contains(LOST), "{}", said(9));
    assert!(
        said(11).contains(".gitignore is not an editable"),
        "{}",
        said(11)
    );
    Ok(())
}

fn checks_shown((plan, snapshot): (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let test = snapshot.neighbor_path.as_ref().context("no test nearby")?;
    let whole: Vec<_> = plan.recipe.checks.iter().map(|one| one.join(" ")).collect();
    let Step::Repair(mut proof) = proven(case) else {
        bail!("no proof")
    };
    proof.claim.existing = Some(NEARBY.into());
    let nothing = json!({"finding":null,"covered":"ok"});
    let yes = json!({"approve":true,"reason":"supported"});
    for (fast, step, answer, is_apart) in [
        (false, Step::Hunt, &nothing, false),
        (true, Step::Hunt, &nothing, true),
        (true, Step::Judge(proof), &yes, false),
    ] {
        let sheet = Sheet {
            fast,
            ..Sheet::default()
        };
        let says = [answer.clone()];
        let place = (plan, snapshot);
        let (reply, heard, _) = talk_on(sheet, &step, place, &says, Watched::new(None));
        assert!(matches!(reply?, Reply::Hunt(None) | Reply::Judge(_)));
        let told: Value = serde_json::from_str(&heard[0][1])?;
        let told = serde_json::from_value::<Vec<String>>(told["checks"].clone())?;
        assert_eq!(told == whole, !is_apart, "{told:?} of {whole:?}");
        let is_shown = told.iter().any(|one| one.contains(test));
        assert_eq!(is_shown, is_apart, "{told:?}");
        assert_eq!(told.last().is_some_and(|one| one == OTHERS), is_apart);
    }
    Ok(())
}

fn after_hand_in((plan, snapshot): (&mut Plan, &Snapshot), case: Sample) -> Result<()> {
    let (path, fixed) = (case.path, case.source.replace(case.before, case.after));
    let says = [
        json!([format!("cat >{path} <<'END'\n{fixed}END\n")]),
        json!({"invariant":"The limit holds."}),
    ];
    let tidy = format!("printf '{}' >>{path}", TIDY.replace('\n', "\\n"));
    let (plain, odd) = ("git config diff.noprefix true", "printf '// \\377\\n'");
    let many = format!("yes '{}' | head -n 200 >>{path}", TIDY.trim());
    for (command, is_kept, noted) in [
        (
            format!("{plain}; {tidy}; echo x >{NOTE}"),
            true,
            ("after", 0),
        ),
        (format!("{tidy}; exit 3"), false, ("after", 3)),
        (many, false, ("after_refused", 0)),
        (format!("{odd} >>{path}"), false, ("after_refused", 0)),
    ] {
        let command = ["bash", "-c", &command].map(str::to_owned);
        plan.after = [(Action::Repair, command.into())].into();
        let place = (&*plan, snapshot);
        let (reply, heard, sheet) = talk(&proven(case), place, &says, Watched::new(None));
        let Reply::Repair(Some(fix)) = reply? else {
            bail!("no fix: {heard:?}")
        };
        let files = snapshot.try_patched(plan, &fix);
        let files = files.map_err(anyhow::Error::msg)?;
        assert_eq!(files.len(), 1, "more than the files of the fix");
        let kept = format!("{fixed}{}", ["", TIDY][usize::from(is_kept)]);
        assert_eq!(files[0].contents, kept, "{noted:?}");
        assert_eq!(fix.invariant.as_deref(), Some("The limit holds."));
        let checks = sheet.meter.checks.iter();
        let seen: Vec<_> = checks.map(|check| (&*check.phase, check.code)).collect();
        assert_eq!(seen, [noted]);
    }
    Ok(())
}

fn odd_hand_ins(repo: &Repo, case: Sample) -> Result<()> {
    let (path, fixed) = (case.path, case.source.replace(case.before, case.after));
    let policy = repo.root.join(".git/policy.json");
    let two = json!({"max_files":2,"hardening_paths":[NEARBY]});
    fs::write(&policy, two.to_string())?;
    repo.policy(Some(&policy))?;
    let choices = repo.discover(Some(case.runtime))?;
    let plan = repo.plan_for_target(choices, case.runtime, path, None, None)?;
    let snapshot = repo.snapshot(&plan)?;
    let test = fixture_text(snapshot.path().join(NEARBY))?;
    let write = format!("git config diff.noprefix true; cat >{path} <<'END'\n{fixed}END\n");
    let done = json!({"invariant":"The limit holds."});
    let odd = [
        json!([format!("{write}printf '// \\377\\n' >>{path}")]),
        done.clone(),
        json!([format!(
            "{write}printf '%s\\r// more\\n' \"$(cat {NEARBY})\" >{NEARBY}"
        )]),
        done.clone(),
        json!([format!("git show HEAD:{NEARBY} >{NEARBY}")]),
        done.clone(),
    ];
    let own = [json!([format!("{write}echo '// more' >>{NEARBY}")]), done];
    let mut its_test = proven(case);
    if let Step::Repair(Proof { claim, .. }) = &mut its_test {
        (claim.existing, claim.probe) = (Some(NEARBY.into()), test);
    }
    let whys = ["not UTF-8", "must keep every line"];
    for (step, says, whys) in [(proven(case), &odd[..], &whys[..]), (its_test, &own, &[])] {
        let place = (&plan, &snapshot);
        let (reply, heard, _) = talk(&step, place, says, Watched::new(None));
        let Reply::Repair(Some(fix)) = reply? else {
            bail!("no fix: {heard:?}")
        };
        let files = snapshot.try_patched(&plan, &fix);
        let files = files.map_err(anyhow::Error::msg)?;
        assert_eq!(files.len(), 1, "changed the test of the bug");
        assert_eq!(files[0].contents, fixed);
        for (at, why) in (2..).step_by(2).zip(whys) {
            let said = heard[at].last().map_or("", String::as_str);
            assert!(said.contains(why), "{said}");
        }
    }
    Ok(())
}

fn out_of_turns(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let fixed = case.source.replace(case.before, case.after);
    let write = format!("echo x >{NOTE}; cat >{} <<'END'\n{fixed}END\n", case.path);
    let done = json!({"invariant":"The limit holds."});
    let clean = json!([format!("rm {NOTE}")]);
    let look = json!(["true"]);
    let wrong = json!([{"command": ""}]);
    let mut says = vec![look.clone(); TURNS - 2];
    says.extend([
        wrong.clone(),
        wrong.clone(),
        done.clone(),
        wrong,
        json!([write]),
        look,
        clean.clone(),
    ]);
    says.extend([done.clone(), clean, done]);
    let (reply, heard, _) = talk(&proven(case), place, &says, Watched::new(None));
    let Reply::Repair(Some(fix)) = reply? else {
        bail!("no fix: {heard:?}")
    };
    assert_eq!(fix.edits.len(), 1, "more than the fix");
    let said = |after: usize| heard[TURNS + after].last().map_or("", String::as_str);
    assert!(said(0).starts_with("You are out of turns"), "{}", said(0));
    for refused in [1, 6] {
        assert!(said(refused).ends_with(LATE), "{}", said(refused));
    }
    assert_eq!([3, 4, 7].map(said), ["exit 0\n"; 3], "one reply, not three");
    assert!(said(5).starts_with("You are out of turns"), "{}", said(5));
    Ok(())
}

pub(super) fn gives_up(repo: &Repo, origin: Origin, case: Sample) -> Result<()> {
    assert_eq!(origin.project, repo.project());
    let choices = repo.discover(Some(case.runtime))?;
    let lens = Some(symbiote_core::Lens::Break);
    let plan = repo.plan_for_target(choices, case.runtime, case.path, lens, None)?;
    let place = (&plan, &repo.snapshot(&plan)?);
    let sheet = Sheet {
        origin: Some(origin),
        ..Sheet::default()
    };
    let says = vec![json!({"invariant":"The limit holds."}); TURNS];
    let own = Watched::new(None);
    let (reply, heard, sheet) = talk_on(sheet, &proven(case), place, &says, own);
    assert!(heard.len() > 1, "{:?}", reply.map(|_| "no reply"));
    assert!(!matches!(reply, Ok(Reply::Repair(Some(_)))), "{heard:?}");
    assert_eq!(sheet.over, ["repair"], "its conversation stays for good");
    Ok(())
}

pub(super) fn answered_late(repo: &Repo, origin: &Origin, case: Sample) -> Result<()> {
    let choices = repo.discover(Some(case.runtime))?;
    let lens = Some(symbiote_core::Lens::Break);
    let plan = repo.plan_for_target(choices, case.runtime, case.path, lens, None)?;
    let snapshot = repo.snapshot(&plan)?;
    let fixed = case.source.replace(case.before, case.after);
    let write = json!([format!("cat >{} <<'END'\n{fixed}END\n", case.path)]);
    let mut team = Team {
        model: Typist {
            says: vec![write, json!({"invariant":"The limit holds."})],
            heard: vec![],
        },
        sandbox: Desk(Watched::new(None)),
    };
    team.sandbox.0.note(&["new", "talk-that-was-given-up"]);
    let mut answer = || {
        let mut sheet = Sheet {
            origin: Some(origin.clone()),
            ..Sheet::default()
        };
        team.execute(&proven(case), &plan, &snapshot, &mut sheet)
    };
    let first = answer()?;
    let late = "UPDATE talk SET record = json_set(record, '$.turns', 1000) WHERE who = 'repair'";
    assert_eq!(repo.write(late, [])?, 1);
    assert_eq!(answer()?, first, "lost an answer that was saved");
    assert!(matches!(first, Reply::Repair(Some(_))));
    Ok(())
}

struct Looker<'a> {
    typist: Typist,
    look: (&'a Repo, u64),
    seen: Vec<String>,
}

impl Model for Looker<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let (repo, run) = self.look;
        assert!(run > 0);
        self.seen.push(repo.changes(run)?);
        assert!(!self.seen.is_empty());
        if self.typist.says.len() == 1 {
            let fail = "CREATE TRIGGER full BEFORE INSERT ON talk
                WHEN new.record ->> '$.reply' IS NOT NULL
                BEGIN SELECT raise(ABORT, 'no room for the answer'); END";
            repo.write(fail, [])?;
        }
        self.typist.complete(input)
    }
}

struct Shown<'a> {
    own: Watched,
    repo: &'a Repo,
    told: AtomicUsize,
}

impl Machine for Shown<'_> {
    fn talk_lock(&self, name: &str) -> Result<fs::File> {
        hardening::Shelf.talk_lock(name)
    }

    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        assert!(!args.is_empty());
        if args == ["free"] {
            self.repo.write("DROP TRIGGER IF EXISTS full", [])?;
        }
        if args[args.len() - 1].contains("diff-index") {
            let sql = "SELECT json(count(*)) FROM talk, json_each(record, '$.messages') AS message
                WHERE who = 'repair' AND message.value -> '$.Tool' IS NOT NULL";
            let told = self.repo.read::<usize>(sql, []).expect("a readable talk");
            let before = self.told.load(Ordering::Relaxed);
            self.told.store(10 * before + told[0], Ordering::Relaxed);
        }
        let ran = self.own.call(args, input, kept, secs)?;
        if args[args.len() - 1].contains("$HOME/.command") {
            hardening::in_use(args[1])?;
        }
        assert!(ran.size >= ran.head.len());
        Ok(ran)
    }
}

impl Sandbox for Shown<'_> {
    fn machine(&self) -> &dyn Machine {
        self
    }

    fn run(&mut self, _: &Plan, _: &Path) -> Result<Vec<u8>> {
        bail!("nothing to prove here")
    }
}

pub(super) fn forgets_looks(repo: &Repo, origin: &Origin) -> Result<()> {
    let over = Origin {
        run: origin.run + 7,
        ..origin.clone()
    };
    origin.show_changes("diff open");
    over.show_changes("diff over");
    assert_eq!(repo.changes(origin.run)?, "diff open");
    let left = || fs::read_dir(Path::new(&origin.project).join("writing")).map(Iterator::count);
    assert_eq!(left()?, 3);
    symbiote_engine::forget_closed(&origin.project)?;
    assert_eq!(left()?, 2, "kept the change of a run that is over");
    assert!(origin.is_watched(), "forgot a run that is open");
    assert!(repo.changes(over.run).is_err());
    assert!(!over.is_watched(), "a late look marks a run that is over");
    origin.end_changes();
    assert_eq!(left()?, 0);
    Ok(())
}

pub(super) fn looked_at(repo: &Repo, origin: &Origin, case: Sample) -> Result<()> {
    let fails = Some(("diff-index", 1));
    for fails in [None, fails] {
        let over = "DELETE FROM talk WHERE who = 'repair'";
        repo.write(over, [])?;
        origin.show_changes("diff old");
        let (seen, told) = looks(repo, origin, case, fails)?;
        assert_eq!(told, 23, "a look before the answers were kept");
        let has = |words: &str| {
            let has = seen.iter().map(|seen| seen.contains(words));
            has.collect::<Vec<_>>()
        };
        let is_shown = fails.is_none();
        assert_eq!(has("diff old"), [true, false, false], "an old change stays");
        assert_eq!(
            has(&format!("+++ b/{}", case.path)),
            [false, is_shown, is_shown]
        );
        assert_eq!(has("+++ b/new.txt"), [false, is_shown, false]);
        assert!(!origin.is_watched(), "a finished talk is still watched");
        assert_eq!(repo.changes(origin.run)?, "", "a finished change stays");
        assert!(origin.is_watched());
        origin.end_changes();
    }
    forgets_looks(repo, origin)
}

fn looks(
    repo: &Repo,
    origin: &Origin,
    case: Sample,
    fails: Option<(&'static str, i32)>,
) -> Result<(Vec<String>, usize)> {
    let choices = repo.discover(Some(case.runtime))?;
    let lens = Some(symbiote_core::Lens::Break);
    let plan = repo.plan_for_target(choices, case.runtime, case.path, lens, None)?;
    let snapshot = repo.snapshot(&plan)?;
    let fixed = case.source.replace(case.before, case.after);
    assert_eq!(fixed.len(), case.source.len());
    let path = case.path;
    let write = format!(
        "set -e; git config core.trustctime false; touch -t 200001010000 {path}
git -c core.hooksPath=/dev/null add -- {path}; touch -r {path} .git/index
cat >{path} <<'END'\n{fixed}END
touch -r .git/index {path}; echo x >new.txt"
    );
    let done = json!({"invariant":"The limit holds."});
    let says = vec![
        json!([write, "ls"]),
        json!(["git status --short; rm new.txt"]),
        done,
    ];
    let mut team = Team {
        model: Looker {
            typist: Typist {
                says,
                heard: vec![],
            },
            look: (repo, origin.run),
            seen: vec![],
        },
        sandbox: Shown {
            own: Watched::new(fails),
            repo,
            told: AtomicUsize::default(),
        },
    };
    team.sandbox.own.note(&["new", "talk-that-was-answered"]);
    let mut sheet = Sheet {
        origin: Some(origin.clone()),
        ..Sheet::default()
    };
    assert!(!origin.is_watched(), "watched before anyone looked");
    let reply = team.execute(&proven(case), &plan, &snapshot, &mut sheet)?;
    assert!(matches!(reply, Reply::Repair(Some(_))));
    let Looker { typist, seen, .. } = team.model;
    let told = &typist.heard[2][0];
    assert!(told.contains("?? new.txt"), "changed its index: {told}");
    Ok((seen, team.sandbox.told.into_inner()))
}

fn machine_fails(place: (&Plan, &Snapshot), case: Sample) -> Result<()> {
    let nothing = json!({"finding":null,"covered":"ok"});
    for code in [1, 137] {
        let says = [json!(["echo hungry"]), nothing.clone()];
        let own = Watched::new(Some(("echo hungry", code)));
        let (reply, heard, _) = talk(&Step::Hunt, place, &says, own);
        if code == 1 {
            let error = reply.expect_err("continued on a full disk");
            assert_eq!(error.downcast_ref(), Some(&Unavailable::FULL));
            assert_eq!(heard.len(), 1);
        } else {
            assert_eq!(reply?, Reply::Hunt(None));
            assert!(heard[1][0].contains(KILLED), "{}", heard[1][0]);
        }
        let fixed = json!([format!("echo >>{}", case.path)]);
        for part in ["git diff --cached", "add -A\ngit -c"] {
            let own = Watched::new(Some((part, code)));
            let says = [fixed.clone(), json!({})];
            let (reply, ..) = talk(&proven(case), place, &says, own);
            let error = reply.expect_err("a verdict from a broken machine");
            assert!(error.is::<Unavailable>(), "{part} {code}: {error:#}");
        }
    }
    Ok(())
}

pub(super) fn kept_on_disk() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut team = Team {
        sandbox: Desk(Watched::new(Some(("echo hungry", 1)))),
        model: Typist {
            says: vec![
                json!(["echo hungry > local"]),
                json!(["cat local"]),
                json!({"finding":null,"covered":"ok"}),
            ],
            heard: vec![],
        },
    };
    let first = ctl.round(&mut team)?.context("no hunt")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    let [left] = &repo.unfinished()?[..] else {
        bail!("lost the paused step")
    };
    assert_eq!((left.id, left.cut_offs), (first.ticket.id, 0));
    let copies = repo.read::<String>("SELECT record -> '$.copy' FROM talk", [])?;
    let [name] = &copies[..] else {
        bail!("expected a saved conversation")
    };
    assert!(FOLDERS.project(name).join("local").is_file());
    hardening::evict(&repo, name)?;
    wake(&repo)?;
    let next = ctl.round(&mut team)?.context("no retry")?;
    assert_eq!(
        (next.ticket.id, next.outcome),
        (left.id, Outcome::NoFinding)
    );
    assert!(team.model.heard[2][0].contains("hungry"));
    assert_eq!(team.sandbox.0.open[1].load(Ordering::Relaxed), 2);
    FOLDERS.call(&["drop", name], vec![], [0, 0], 60)?;
    Ok(())
}
