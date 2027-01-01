mod high;
mod real;
pub(super) use high::{collection_deadline, singleton_recovery};
pub(super) use real::{apart_telemetry, parted_review_reasons, ways};

use super::intent::{commit, cut_off, listed, revive};
use super::rebase::duplicate;
use super::*;
use crate::fuse::{self, SAVES_MAX};
use symbiote_core::pile::{Left, Part, Tie, Why};
use symbiote_core::schedule::{Batch, Places};
use symbiote_core::{Edit, FileEdit, Observation, REPLAYS, Severity, model_family};
use symbiote_engine::line::{Files, Place, Progress};
use symbiote_engine::{Check, Meter, Shown, Task};
use symbiote_providers::catalog::MODELS;

const SOURCE: &str = "export const one = 1\nexport const two = 2\nexport const three = 3\n";
const MANY: &str = "export const one = 1\nexport const two = 2\nexport const three = 3\n\
    export const four = 4\nexport const five = 5\nexport const six = 6\n\
    export const seven = 7\nexport const eight = 8\nexport const nine = 9\nexport const ten = 10\n";
const TITLES: [&str; 3] = ["one", "two", "three"];
const WHY: &str = "It still happens with a second limit.";
const DRAFT_NANO_USD: u64 = 90;
const DRAFT_MS: u64 = 12;
const OUTPUT_TOKENS: u32 = 5;
const LONG_TEST_BYTES: usize = 4096;

use Action::{Prove, Repair, Review, Verify};

type Seen = Vec<(Action, usize)>;

#[derive(Default)]
struct Hands {
    refuses: Vec<&'static str>,
    refusals: usize,
    unreal: Option<Reply>,
    is_tangled: bool,
    replaces_file: bool,
    apart: bool,
    chunks: bool,
    broken: Option<&'static str>,
    is_red: bool,
    fails_first: bool,
    draft_nano_usd: Option<u64>,
    review_request: Option<u64>,
    never_fits: bool,
    is_mended: bool,
    is_split: bool,
    is_hard: bool,
    no_repair: Option<usize>,
    proves_again: bool,
    seen: Seen,
    drafts: usize,
    judged: usize,
    told: Vec<Value>,
    members: Vec<Value>,
    corrections: Vec<Option<Value>>,
    draft_titles: Vec<Vec<String>>,
    shown: Vec<Vec<String>>,
    rejects: bool,
    moves: bool,
    reads: Option<Vec<Vec<String>>>,
}

pub(super) fn replay() -> Result<()> {
    if let Some(root) = std::env::var_os("SYMBIOTE_SPLIT_FIXTURE") {
        let dir = tempdir()?;
        let repo = duplicate(Path::new(&root), dir.path())?;
        return interrupted(&repo, &std::env::var("SYMBIOTE_SPLIT_ERROR")?);
    }
    parts(&[
        review_pressure,
        checker_priority,
        ready_pair_before_collecting,
        full_piles_before_hunts,
        clock_after_restart,
        backfill,
        bridge,
        together,
        whole,
        || chunks(false),
        || chunks(true),
        tangled_pair,
        || panel(false),
        || panel(true),
        || one_refused("one"),
        || one_refused("two"),
        || one_refused("three"),
        || moved_after_refusal("range.ts"),
        || moved_after_refusal("other.ts"),
        older_companion,
        red_without,
        removed_twice,
        read_before,
        verified_before,
        all_refused,
        unreal,
        spent,
        spent_together,
        each_spent,
        asked_only,
        regroup,
        kept_case,
        || shared_case(false),
        || shared_case(true),
        fresh_first,
        critical_leads,
        by_severity,
        old_proof,
        returned,
        beside,
        gone_before,
        changed_rule,
        earlier_draft,
        cut_at_each_save,
        clock,
        arriving,
        places_taken,
        fixing,
        kin,
        spoken_for,
        neighbors,
        drained,
        real::replay,
    ])
}

fn interrupted(repo: &Repo, why: &str) -> Result<()> {
    if why.starts_with("gather") {
        let pair = repo.piles()?.piles.remove(0);
        let mut controller = Controller {
            repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
        let active = repo.piles()?;
        assert!(active.chunks.is_empty());
        assert_eq!(active.piles[0].bugs, pair.bugs);
        return Ok(());
    }
    let run = repo.deliveries()?[0].run.context("missing run")?;
    if why == "moved again" {
        let before = repo.inspect(run, false)?;
        let mut host = rebase::MemHost::at(repo.base()?.head);
        let retry = repo.accept(run, || Ok(&mut host)).unwrap_err();
        assert!(retry.to_string().contains("base or policy changed"));
        assert_eq!(repo.inspect(run, false)?, before);
    }
    let mut host = rebase::MemHost::at(repo.base()?.head);
    repo.accept(run, || Ok(&mut host))?;
    let kept = repo.inspect(run, true)?;
    assert_eq!(kept["run"]["base"]["head"], repo.base()?.head);
    let rest = &kept["evidence"]["candidate"]["proof"]["rest"];
    assert_eq!(rest[0].is_object(), why != "twice");
    let sql = "SELECT coalesce(body -> '$.split', 'false') FROM line WHERE kind = 'approval'";
    assert_eq!(repo.read::<bool>(sql, [])?, [why != "once"]);
    Ok(())
}

fn told(step: &Step) -> Vec<String> {
    let rest = step.rest().iter().map(|one| &one.proof.claim);
    let all = step.claim().into_iter().chain(rest);
    let all: Vec<_> = all.map(|claim| claim.title.clone()).collect();
    assert!(!all.is_empty());
    all
}

fn line(source: &str, title: &str) -> Result<String> {
    let start = format!("export const {title} = ");
    let own = source.lines().find(|line| line.starts_with(&start));
    let own = own.context("no such line")?;
    assert!(own.len() > start.len());
    Ok(format!("{own}\n"))
}

fn voters() -> [&'static str; 2] {
    let family = |model: &str| model_family(model).to_owned();
    let is_other = |model: &&&str| family(model) != family(MODELS[0]);
    let first = MODELS.iter().find(is_other).expect("a second family");
    let is_third = |model: &&&str| is_other(model) && family(model) != family(first);
    let second = MODELS.iter().find(is_third).expect("a third family");
    assert_ne!(first, second);
    [first, second]
}

fn votes(request: Option<u64>) -> Meter {
    let mut calls = voters().map(|model| Meter {
        model: Some(model.into()),
        reason: Some("approved".into()),
        ..Meter::default()
    });
    assert_eq!(calls.len(), 2);
    calls[0].request = request;
    Meter {
        model: calls[0].model.clone(),
        reason: Some("supported".into()),
        calls: calls.into(),
        ..Meter::default()
    }
}

impl Hands {
    fn read(
        &mut self,
        action: Action,
        titles: &[String],
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<()> {
        assert_eq!(sheet.cases.len(), titles.len());
        for (head, title) in sheet.cases.iter().zip(titles) {
            assert_eq!(head["title"], *title);
            assert_eq!(head["chunk"].as_array().map(Vec::len), Some(titles.len()));
            assert_eq!(head.get("harm").is_some(), action == Repair, "{action:?}");
            assert_eq!(head.get("writers").is_some(), action == Repair);
        }
        let Some(reads) = &mut self.reads else {
            return Ok(());
        };
        let moved = self.moves && reads.len() >= 3;
        for entry in &sheet.reading {
            assert!(entry["file"].is_object());
            assert_eq!(entry.as_object().map(|o| o.len()), Some(1));
        }
        let mut asked = vec![];
        for path in ["range.ts", "other.ts"] {
            let known = sheet.reading.iter().find(|e| e["file"]["path"] == path);
            let text = if let Some(entry) = known {
                entry["file"]["excerpt"]
                    .as_str()
                    .context("missing text")?
                    .to_owned()
            } else {
                sheet.meter.calls.push(Meter::default());
                sheet
                    .meter
                    .note_paths(&format!("cat {path}"), &plan.context);
                asked.push(path.to_owned());
                fixture_text(snapshot.path().join(path))?
            };
            if moved && path == "other.ts" {
                assert_eq!(text, format!("{MANY}export const extra = 1\n"));
            } else {
                assert_eq!(text, MANY);
            }
        }
        reads.push(asked);
        Ok(())
    }

    fn noted(&self, title: &str, told: Option<&Value>) -> Result<()> {
        let told = told.context("lost the objection")?;
        let own = told["earlier_failures"].as_array().context("no case")?;
        let last = own.last().context("no entry")?;
        let test = last["tests"].to_string();
        assert!(self.is_hard || told["review_summary"] == json!([WHY]));
        assert!(test.contains(&format!("{title} in draft")), "{told}");
        assert!(!test.contains(','), "another bug's test: {told}");
        Ok(())
    }

    fn record_draft(&mut self, titles: &[String], sheet: &Sheet) -> Result<()> {
        assert!(!titles.is_empty());
        assert_eq!(self.drafts, self.corrections.len() + 1);
        let is_noted = titles.iter().all(|t| self.refuses.contains(&t.as_str()));
        if is_noted && titles.len() == 1 && self.refusals > 0 && self.seen.len() > 1 {
            self.noted(&titles[0], sheet.correction.as_ref())?;
        }
        if self.apart && self.refuses.len() == 2 && self.drafts == 2 {
            let why = json!(sheet.correction).to_string();
            assert_eq!(sheet.refusals, 1);
            for bug in &self.refuses {
                assert!(why.contains(&format!("{bug} in draft 1")), "{why}");
            }
        }
        let told = sheet.correction.as_ref();
        self.told
            .extend(told.map(|told| told["earlier_failures"].clone()));
        self.members
            .extend(told.map(|told| told["members"].clone()));
        self.corrections.push(sheet.correction.clone());
        self.draft_titles.push(titles.to_vec());
        Ok(())
    }

    fn draft(&mut self, titles: &[String], source: &str, sheet: &mut Sheet) -> Result<Reply> {
        assert!(!titles.is_empty());
        self.drafts += 1;
        std::thread::sleep(std::time::Duration::from_millis(DRAFT_MS));
        self.record_draft(titles, sheet)?;
        let reviewed = self.seen.iter().any(|(step, _)| *step == Review);
        let edit = |title: &String| {
            Ok::<_, anyhow::Error>(FileEdit {
                path: if self.apart {
                    place(title)
                } else {
                    "range.ts".into()
                },
                before: if self.replaces_file {
                    source.into()
                } else {
                    line(source, title)?
                },
                after: format!("export const {title} = {}0\n", self.drafts),
            })
        };
        let mut edits = titles.iter().map(edit).collect::<Result<Vec<_>>>()?;
        if let Some(after) = self.broken.filter(|_| !reviewed && titles.len() == 8) {
            edits[5].after = after.into();
        }
        let shared = self.is_tangled && titles.len() > 1 && !reviewed;
        if shared {
            edits.push(FileEdit {
                path: "common.ts".into(),
                before: "export const shared = false\n".into(),
                after: "export const shared = true\n".into(),
            });
        }
        let test = |nr: usize| self.is_tangled.then(|| titles[nr].clone());
        let parts = (0..titles.len()).map(|nr| Part {
            pieces: if shared {
                vec![nr, titles.len()]
            } else {
                vec![nr]
            },
            test: test(nr),
            invariant: None,
        });
        let parts: Vec<_> = parts.collect();
        assert_eq!(parts.len(), titles.len());
        let is_list = titles.len() > 1;
        sheet.meter.model = Some(MODELS[0].into());
        sheet.meter.estimated_nano_usd = self.draft_nano_usd.take().or(Some(DRAFT_NANO_USD));
        sheet.meter.input_tokens = Some(OUTPUT_TOKENS);
        sheet.meter.output_tokens = Some(OUTPUT_TOKENS);
        Ok(Reply::Repair(Some(Edit {
            invariant: None,
            test: test(0),
            edits,
            parts: if is_list { parts } else { vec![] },
        })))
    }

    fn verify(&mut self, sheet: &mut Sheet) -> Reply {
        self.proves_again |= sheet.proves_again;
        let is_read = self.seen.iter().any(|(action, _)| *action == Review);
        let is_red = self.never_fits
            || std::mem::take(&mut self.fails_first)
            || is_read && std::mem::take(&mut self.is_red);
        if is_red {
            sheet.correction = Some(json!({"check_diagnostic": WHY}));
        }
        let is_gone = is_read && std::mem::take(&mut self.is_mended);
        if is_gone {
            sheet.is_gone = true;
            sheet.refused = vec![(1, String::new(), WHY.into())];
        }
        let is_red = is_red || is_gone;
        sheet.meter.checks = vec![Check {
            phase: "check".into(),
            index: 0,
            code: i32::from(is_red),
            duration_ms: 1,
            test: None,
        }];
        Reply::Verify {
            checks: !is_red,
            probes: [const { Observation::Pass }; REPLAYS],
        }
    }

    fn examples(&self, title: &str) -> Shown {
        assert!(self.drafts > 0);
        assert!(!title.is_empty());
        let mut tests = vec![format!("{title} in draft {}", self.drafts)];
        if self.is_split {
            tests.push("shared test".into());
            tests.push(format!("{title:-<LONG_TEST_BYTES$}"));
        }
        Shown {
            tests,
            ..Shown::default()
        }
    }

    fn ballots(&self, step: &Step, titles: &[String], sheet: &mut Sheet) {
        assert_eq!(step.rest().len() + 1, titles.len());
        assert_eq!(sheet.meter.calls.len(), voters().len());
        for (call, cost) in sheet.meter.calls.iter_mut().zip([10, 11]) {
            call.estimated_nano_usd = Some(cost);
            call.severity = Some(Severity::Low);
            let grades = [Severity::High, Severity::Critical];
            let runs = step.rest().iter().map(|one| one.run);
            call.member_severities = runs.clone().zip(grades.into_iter().cycle()).collect();
            if titles.len() > TITLES.len() || titles.len() == 2 && self.refuses.len() == 1 {
                call.started_ms = Some(1);
                call.input_tokens = Some(OUTPUT_TOKENS);
                call.output_tokens = Some(OUTPUT_TOKENS);
                let approve =
                    |t: &String| self.refusals == 0 || !self.refuses.contains(&t.as_str());
                call.mark_vote(Some(approve(&titles[0])));
                let votes = titles[1..].iter().map(|t| Some(approve(t)));
                call.member_votes = runs.zip(votes).collect();
            }
        }
    }

    fn review(&mut self, step: &Step, titles: &[String], sheet: &mut Sheet) -> Reply {
        self.shown.push(std::mem::take(&mut sheet.tests));
        assert!(sheet.correction.is_none(), "an opinion for a reviewer");
        sheet.meter = votes(self.review_request.take());
        self.ballots(step, titles, sheet);
        assert!(!sheet.exclude_models.is_empty(), "the writer may review");
        let is_out = |title: &String| self.refuses.contains(&&**title);
        let refused = titles.iter().enumerate().filter(|(_, title)| is_out(title));
        let refused: Vec<_> = refused.map(|(nr, _)| nr).collect();
        if refused.is_empty() || self.refusals == 0 || titles.len() == 1 && !self.is_hard {
            return Reply::Review(true);
        }
        self.refusals -= 1;
        for nr in &refused {
            sheet.shown.insert(*nr, self.examples(&titles[*nr]));
        }
        let why = refused
            .iter()
            .map(|nr| (*nr, voters()[*nr % 2].into(), WHY.to_owned()));
        if let Some(end) = &self.unreal {
            sheet.unreal = refused.iter().map(|nr| (*nr, end.clone())).collect();
        }
        if self.is_split {
            sheet.refused = why.clone().collect();
        }
        if refused.len() == titles.len() {
            let reasons = match self.unreal {
                Some(Reply::Judge(false)) => json!(["wrong_behavior", "wrong_behavior"]),
                _ => json!([WHY]),
            };
            sheet.correction = Some(json!({"review_summary":reasons}));
            sheet.meter.summary = Some(WHY.into());
            for call in &mut sheet.meter.calls {
                call.reason = Some("rejected".into());
            }
            if self.is_split && !step.rest().is_empty() {
                let [one, two] = &mut sheet.meter.calls[..] else {
                    unreachable!()
                };
                one.mark_vote(Some(false));
                two.mark_vote(Some(true));
                one.member_votes.push((step.rest()[0].run, Some(true)));
                two.member_votes.push((step.rest()[0].run, Some(false)));
                let mut earlier = one.clone();
                earlier.member_votes.clear();
                earlier.reason = None;
                sheet.meter.calls.insert(0, earlier);
            }
            return Reply::Review(false);
        }
        sheet.refused = why.collect();
        Reply::Parted {
            refused,
            fits: false,
        }
    }
}

impl Workers for Hands {
    fn models(&self) -> &'static [&'static str] {
        MODELS
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let titles = match step {
            Step::Read | Step::Derive | Step::Find => {
                let basis = plan.basis.as_ref().context("missing request")?;
                return Ok(Reply::Rows(vec![(basis.rows[0].id, vec![])]));
            }
            Step::Publish(_) => bail!("published by hand"),
            step => told(step),
        };
        let action = step.action().context("no step")?;
        if matches!(action, Action::Judge | Repair | Verify | Review) {
            self.read(action, &titles, plan, snapshot, sheet)?;
        }
        self.seen.push((action, titles.len()));
        let wrong = MANY.lines().map(|line| format!("{line}\n"));
        let is_wrong = self.chunks
            || wrong.into_iter().any(|line| {
                line.contains(&format!(" {} ", titles[0])) && snapshot.source.contains(&line)
            });
        Ok(match step {
            Step::Prove(_) if !is_wrong => Reply::Prove([const { Observation::Pass }; REPLAYS]),
            Step::Prove(claim) => Reply::Prove(std::array::from_fn(|_| {
                Observation::Assertion(claim.title.clone())
            })),
            Step::Judge(_) => {
                self.judged += 1;
                sheet.meter = votes(None);
                Reply::Judge(!self.rejects)
            }
            Step::Repair(_) if self.no_repair == Some(self.drafts) => Reply::Repair(None),
            Step::Repair(_) if self.chunks => {
                let mut reply = self.draft(&titles, &snapshot.source, sheet)?;
                let Reply::Repair(Some(edit)) = &mut reply else {
                    unreachable!()
                };
                let paths = step.rest().iter().map(|one| &one.target);
                for (piece, path) in edit
                    .edits
                    .iter_mut()
                    .zip([&plan.target].into_iter().chain(paths))
                {
                    piece.path.clone_from(path);
                }
                if let Ok(path) = &plan.kept_test {
                    keep_pair(edit, path, &titles);
                }
                reply
            }
            Step::Repair(_) => self.draft(&titles, &snapshot.source, sheet)?,
            Step::Verify(_) if !self.chunks && titles.len() > TITLES.len() => {
                return check_many(step, plan, snapshot, sheet);
            }
            Step::Verify(_) => self.verify(sheet),
            Step::Review(_) => {
                let reply = self.review(step, &titles, sheet);
                sheet.meter.rule_id = Some("upper_limit".into());
                reply
            }
            _ => bail!("another step: {action:?}"),
        })
    }
}

fn project(root: &Path, source: &'static str, bugs: &[(&str, Severity)]) -> Result<Repo> {
    let case = Sample {
        source,
        ..sample(Runtime::Bun)
    };
    let repo = init(root, case)?;
    tell(&repo, source, bugs)?;
    assert_eq!(listed(&repo, Kind::Bug)?.len(), bugs.len());
    Ok(repo)
}

fn tell(repo: &Repo, source: &str, bugs: &[(&str, Severity)]) -> Result<()> {
    assert!(bugs.len() <= MANY.lines().count());
    assert!(bugs.iter().all(|(title, _)| source.contains(title)));
    for (title, harm) in bugs {
        let claim = real::claim(source, title, *harm);
        let bug = Bug {
            target: Some("range.ts".into()),
            runtime: Some(Runtime::Bun),
            claim: Some(serde_json::from_value(claim)?),
            ..Bug::default()
        };
        repo.add_row(&Draft {
            added_by: MODELS[0].into(),
            ..bug.draft()
        })?;
    }
    Ok(())
}

fn proven(root: &Path, bugs: &[(&str, Severity)]) -> Result<Repo> {
    let name = format!("proofs-{bugs:?}");
    let repo = rebase::prepared_copy(root, &name, |dir| {
        let repo = project(dir, SOURCE, bugs)?;
        prove(&repo, &mut Hands::default(), bugs.len()).map(drop)
    })?;
    assert_eq!(listed(&repo, Kind::Bug)?.len(), bugs.len());
    Ok(repo)
}

fn prove(repo: &Repo, workers: &mut impl Workers, count: usize) -> Result<Held> {
    assert!(count > 0);
    let mut held = Held::new();
    let mut controller = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let sql = "SELECT json_quote(run) FROM line WHERE kind = 'proof' AND state = 'waiting'
        AND body -> '$.step.repair' IS NOT NULL ORDER BY run";
    let drafts = "SELECT json_quote(count(*)) FROM stage WHERE record ->> '$.action' = 'repair'";
    let before = repo.read::<u64>(drafts, [])?;
    for _ in 0..STEPS_MAX {
        let ready = repo.read::<u64>(sql, [])?;
        if ready.len() == count {
            assert_eq!(repo.read::<u64>(drafts, [])?, before, "drafted on the way");
            return Ok(held);
        }
        held.extend(ready.into_iter().map(|run| (run, None)));
        let task = controller.pick(&mut held, MODELS)?;
        let task = task.context("a bug on the same file was not proven")?;
        let run = task.run;
        let ControlFlow::Continue(round) = controller.work(task, workers)? else {
            bail!("ended before its repair")
        };
        held.insert(run, Some(round));
    }
    bail!("never proven")
}

fn drive(repo: &Repo, hands: &mut Hands) -> Result<()> {
    assert!(hands.seen.len() <= STEPS_MAX);
    assert!(!listed(repo, Kind::Bug)?.is_empty());
    drive_with(repo, hands, |_| Ok(()))
}

fn drive_with<W: Workers>(
    repo: &Repo,
    workers: &mut W,
    before: impl FnMut(&W) -> Result<()>,
) -> Result<()> {
    assert!(!listed(repo, Kind::Bug)?.is_empty());
    drive_as(repo, workers, hunting(0), before)
}

fn drive_as<W: Workers>(
    repo: &Repo,
    workers: &mut W,
    options: Options<'_>,
    mut before: impl FnMut(&W) -> Result<()>,
) -> Result<()> {
    let mut held = Held::new();
    let mut controller = Controller {
        repo,
        options,
        emit: &mut |_| {},
    };
    for _ in 0..STEPS_MAX {
        before(workers)?;
        if repo.land_latest()?.is_some() {
            continue;
        }
        let Some(task) = controller.pick(&mut held, MODELS)? else {
            return Ok(());
        };
        let run = task.run;
        match controller.work(task, workers)? {
            ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            ControlFlow::Break(_) => drop(held.remove(&run)),
        }
    }
    bail!("never at an end")
}

fn all_landed(repo: &Repo) -> Result<()> {
    let bugs = listed(repo, Kind::Bug)?;
    assert!(!bugs.is_empty());
    for bug in &bugs {
        assert_eq!(bug.outcome, Some(Outcome::Landed), "{}", bug.words);
        let run = repo.inspect(bug.run.context("no run")?, true)?;
        assert_eq!(run["outcome"], "landed");
        assert!(run["run"]["proposal"]["commit"].is_string());
        let own = &run["evidence"]["candidate"]["proof"]["claim"]["title"];
        assert_eq!(own, &json!(bug.words), "another bug's proof");
        let test = &run["evidence"]["candidate"]["edit"]["test"];
        let is_own = test.is_null() || *test == json!(bug.words);
        assert!(is_own, "another bug's test");
    }
    let source = fixture_text(repo.root.join("range.ts"))?;
    for bug in &bugs {
        let old = line(MANY, &bug.words).or_else(|_| line(real::FAR, &bug.words))?;
        assert!(!source.contains(&old), "{} was left out", bug.words);
    }
    assert!(repo.unfinished()?.is_empty() && repo.working()?.is_empty());
    Ok(())
}

fn work_seen(hands: &Hands) -> Seen {
    let is_work = |(action, _): &&(Action, usize)| matches!(action, Repair | Verify | Review);
    let seen: Seen = hands.seen.iter().filter(is_work).copied().collect();
    assert!(seen.len() <= hands.seen.len());
    seen
}

fn round_of(bugs: usize) -> Seen {
    assert!(bugs > 0);
    let seen = vec![(Repair, bugs), (Verify, bugs), (Review, bugs)];
    assert!(seen.iter().all(|(_, count)| *count == bugs));
    seen
}

fn ordinary() -> [(&'static str, Severity); 3] {
    let all = TITLES.map(|title| (title, Severity::Medium));
    assert!(all.iter().all(|(title, _)| SOURCE.contains(title)));
    all
}

fn paid(repo: &Repo, hands: &Hands) -> Result<()> {
    let sql = "SELECT json_quote(sum(record ->> '$.meter.estimated_nano_usd')) FROM stage";
    let all = repo.read::<u64>(sql, [])?;
    assert!(hands.drafts > 0);
    assert_eq!(all, [hands.drafts as u64 * DRAFT_NANO_USD], "paid twice");
    Ok(())
}

fn costs(repo: &Repo) -> Result<Vec<u64>> {
    let sql = "SELECT json_quote(sum(record ->> '$.meter.estimated_nano_usd')) FROM stage
        WHERE run IN (SELECT id FROM run WHERE record ->> '$.run.bug' IS NOT NULL)
        GROUP BY run ORDER BY run";
    let costs = repo.read::<u64>(sql, [])?;
    assert!(!costs.is_empty());
    assert!(costs.iter().all(|cost| *cost > 0));
    Ok(costs)
}

fn place(title: &str) -> String {
    assert!(!title.is_empty());
    assert!(MANY.contains(title) || title == "prior");
    match title {
        "one" => "range.ts".into(),
        "two" => "other.ts".into(),
        _ => format!("{title}.ts"),
    }
}

fn check_many(step: &Step, plan: &Plan, snapshot: &Snapshot, sheet: &mut Sheet) -> Result<Reply> {
    let Step::Verify(fix) = step else {
        unreachable!()
    };
    let slow = fix.edit.edits.iter().any(|e| e.after.contains("while"));
    let mut sandbox = hardening::impatient(slow);
    let mut plan = plan.clone();
    plan.missed_tests.push("prior.test.ts".into());
    sheet.fast = true;
    sandbox.prepare(&plan, snapshot)?;
    let checked = symbiote_providers::check_sandbox(&mut sandbox, step, &plan, snapshot, sheet)?;
    if !sheet.refused.is_empty() {
        assert_eq!(sheet.refused[0].0, 5);
        assert_eq!(sheet.refused[0].2.contains("did not end"), slow);
        assert!(sheet.passed.is_empty());
        return Ok(checked);
    }
    let checks = sheet.passed.join(" ");
    assert!(checks.contains("prior.test.ts"), "{checks}");
    for title in told(step) {
        let path = place(&title).replace(".ts", ".test.ts");
        assert!(checks.contains(&path), "missing {path} in {checks}");
    }
    Ok(checked)
}

fn crowded(repo: &Repo, size: usize) -> Result<()> {
    let probe = "\\".repeat(symbiote_engine::PROBE_BYTES_MAX);
    let sql = "UPDATE line SET body = json_set(body, '$.step.repair.claim.probe', ?1)
        WHERE kind = 'proof' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [&probe])?, size);
    let (action, count) = first(repo)?;
    assert_eq!(action, Repair);
    assert!((2..size).contains(&count), "gathered {count}");
    let remaining: usize = repo.piles()?.piles.iter().map(|p| p.bugs.len()).sum();
    assert_eq!(remaining, size);
    Ok(())
}

fn saved_votes(repo: &Repo, id: u64, size: usize) -> Result<()> {
    let sql = "SELECT json_quote(count(*)) FROM stage, json_each(record, '$.meter.calls')
        WHERE json_array_length(value, '$.member_votes') > 2";
    assert_eq!(repo.read::<usize>(sql, [])?, [0]);
    let lead = repo.inspect(id, false)?;
    let stages = lead["stages"].as_array().context("missing stages")?;
    let review = stages
        .iter()
        .find(|s| s["action"] == "review")
        .context("no review")?;
    for field in ["member_votes", "member_severities"] {
        let saved = &review["meter"]["calls"][0][field];
        assert_eq!(saved.as_array().map(Vec::len), Some(size - 1));
    }
    Ok(())
}

fn chunks(single: bool) -> Result<()> {
    let dir = tempdir()?;
    let count: usize = if single { 10 } else { 20 };
    let titles = (0..count)
        .map(|nr| format!("value{nr}"))
        .collect::<Vec<_>>();
    let source = titles
        .iter()
        .map(|title| format!("export const {title} = 1\n"))
        .collect::<String>();
    let repo = project(dir.path(), MANY, &[])?;
    let paths = ["range.ts", "b.ts", "c.ts", "d.ts", "e.ts"];
    let paths = &paths[..if single { 1 } else { 5 }];
    for path in paths {
        commit(&repo, path, Some(&source))?;
    }
    for (title, path) in titles.iter().zip(paths.iter().cycle()) {
        tell(&repo, &source, &[(title, Severity::Medium)])?;
        let sql = "UPDATE line SET body = json_set(body, '$.target', ?1)
            WHERE id = (SELECT max(id) FROM line WHERE kind = 'bug')";
        assert_eq!(repo.write(sql, [path])?, 1);
    }
    let agents = count.div_ceil(symbiote_core::pile::LISTED_MAX);
    let mut hands = Hands {
        chunks: true,
        ..Hands::default()
    };
    prove(&repo, &mut hands, count)?;
    let pile = repo.piles()?.piles.remove(0);
    assert_eq!(pile.bugs.len(), count, "single={single}");
    let mut held = Held::new();
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let mut tasks = vec![];
    for _ in 0..agents {
        tasks.push(
            controller
                .pick(&mut held, MODELS)?
                .context("missing chunk")?,
        );
    }
    assert!(controller.pick(&mut held, MODELS)?.is_none());
    assert_eq!(repo.working()?.len(), agents);
    let active = repo.piles()?;
    assert_eq!(active.chunks.len(), agents);
    assert_eq!(active.piles[0].bugs.len(), count);
    for path in paths {
        let own = active.piles[0]
            .bugs
            .iter()
            .filter(|bug| bug.target == *path);
        let chunks = active.chunks.values();
        let held = chunks.filter(|runs| own.clone().any(|bug| runs.contains(&bug.run)));
        assert_eq!(held.count(), if single { agents } else { 1 });
    }
    for task in tasks {
        assert!(controller.work(task, &mut hands)?.is_continue());
    }
    drive(&repo, &mut hands)?;
    assert_eq!(hands.drafts, agents);
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs.len(), count);
    assert!(bugs.iter().all(|bug| bug.outcome == Some(Outcome::Landed)));
    Ok(())
}

fn keep_pair(edit: &mut Edit, path: &str, titles: &[String]) {
    assert_eq!(titles, ["two", "three"]);
    assert_eq!(edit.parts.len(), titles.len());
    let mut tests = "import { test, expect } from 'bun:test'\n".to_owned();
    for (nr, part) in edit.parts.iter_mut().enumerate() {
        let title = &titles[nr];
        let source = &edit.edits[nr].path;
        let name = format!("{title} reaches ten");
        tests += &format!("import {{ {title} }} from './{source}'\n");
        tests += &format!("test('{name}', () => expect({title}).toBe(10))\n");
        part.test = Some(name);
        part.pieces.push(edit.edits.len());
    }
    edit.test.clone_from(&edit.parts[0].test);
    edit.edits.push(FileEdit {
        path: path.into(),
        before: String::new(),
        after: tests,
    });
}

pub(super) fn behind_existing() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &ordinary())?;
    let test = "import { test, expect } from 'bun:test'\nimport { one } from './range'\n\
        test('one', () => expect(one).toBe(10))\n";
    commit(&repo, "baseline.test.ts", Some(test))?;
    let sql = "UPDATE line SET body = json_set(body, '$.claim.existing', 'baseline.test.ts',
        '$.claim.probe', ?1) WHERE kind = 'bug' AND words = 'one'";
    assert_eq!(repo.write(sql, [test])?, 1);
    behind(&repo, Tie::File)
}

pub(super) fn behind_folder() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &ordinary())?;
    let huge = "x".repeat(symbiote_engine::SOURCE_BYTES_MAX + 1);
    commit(&repo, "range.test.ts", Some(&huge))?;
    for (title, path) in [("two", "other.ts"), ("three", "third.ts")] {
        commit(&repo, path, Some(SOURCE))?;
        let sql = "UPDATE line SET body = json_set(body, '$.target', ?1)
            WHERE kind = 'bug' AND words = ?2";
        assert_eq!(repo.write(sql, [path, title])?, 1);
    }
    behind(&repo, Tie::Folder)
}

fn behind(repo: &Repo, tie: Tie) -> Result<()> {
    hardening::switch_on(repo)?;
    let mut hands = Hands {
        chunks: true,
        ..Hands::default()
    };
    prove(repo, &mut hands, TITLES.len())?;
    let bugs = listed(repo, Kind::Bug)?;
    let piles = repo.piles()?.piles;
    assert_eq!(piles.len(), 1);
    assert_eq!(piles[0].tie, tie);
    assert_eq!(piles[0].bugs.len(), TITLES.len());
    assert_eq!(piles[0].bugs[0].bug, bugs[0].id);
    drive(repo, &mut hands)?;
    assert_eq!(work_seen(&hands), round_of(2), "{tie:?}");
    let bugs = listed(repo, Kind::Bug)?;
    assert_eq!(bugs[0].words, "one");
    assert_eq!(bugs[0].outcome, None);
    assert_eq!(bugs.len(), 3);
    for bug in &bugs[1..] {
        assert_eq!(bug.outcome, Some(Outcome::Landed));
    }
    assert!(repo.working()?.is_empty());
    assert_eq!(repo.piles()?.piles[0].bugs, piles[0].bugs[..1]);
    Ok(())
}

pub(super) fn urgent_requeue() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &[("one", Severity::Critical)])?;
    let id = repo.piles()?.piles[0].bugs[0].run;
    assert_eq!(first(&repo)?, (Repair, 1));
    let before = listed(&repo, Kind::Fix)?;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].run, Some(id));
    let moved = SOURCE.replace("one = 1", "one = 5");
    commit(&repo, "range.ts", Some(&moved))?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let task = controller.pick(&mut Held::new(), MODELS)?;
    assert_eq!(task.context("lost the urgent turn")?.run, id);
    assert_eq!(repo.working()?[0].action, Repair);
    let run = repo.inspect(id, false)?;
    assert_eq!(run["run"]["base"]["head"], repo.base()?.head);
    assert_eq!(listed(&repo, Kind::Fix)?[0].outcome, Some(Outcome::Stale));
    Ok(())
}

pub(super) fn split_votes() -> Result<()> {
    for refused in ["one", "two"] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..2])?;
        let mut hands = picky(&[refused], 1);
        drive(&repo, &mut hands)?;
        assert_eq!(work_seen(&hands), [round_of(2), vec![(Verify, 1)]].concat());
        let sql = "SELECT json_group_array(value ->> '$.reason' ORDER BY key)
            FROM stage, json_each(record, '$.meter.calls')
            WHERE record ->> '$.action' = 'review' GROUP BY run ORDER BY run";
        let votes = repo.read::<[String; 2]>(sql, [])?;
        let vote = |title| ["approved", "rejected"][usize::from(title == refused)];
        assert_eq!(votes, [[vote("one"); 2], [vote("two"); 2]]);
        let scores = &repo.report(50)?["standings"]["review"];
        for voter in voters() {
            let score = &scores[voter];
            assert_eq!(score["sound"]["tries"], 1.0, "{score}");
            assert_eq!(score["sound"]["right"], 1.0);
            assert_eq!(score["unsound"]["tries"], 0.25);
            assert_eq!(score["unsound"]["right"], 0.25);
        }
    }
    Ok(())
}

fn tangled_pair() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &ordinary())?;
    commit(&repo, "common.ts", Some("export const shared = false\n"))?;
    fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":2}"#)?;
    prove(&repo, &mut Hands::default(), 3)?;
    let mut hands = Hands {
        is_tangled: true,
        ..picky(&["two", "three"], 1)
    };
    drive(&repo, &mut hands)?;
    assert_eq!(
        work_seen(&hands),
        [round_of(3), vec![(Verify, 1), (Review, 1)], round_of(2)].concat()
    );
    assert!(fixture_text(repo.root.join("common.ts"))?.contains("true"));
    all_landed(&repo)
}

fn panel(late: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let pool = [MODELS[0], MODELS[3], MODELS[4]];
    for (title, model) in TITLES.into_iter().zip(pool) {
        let sql = "UPDATE line SET body = json_set(body, '$.finder', ?1)
            WHERE kind = 'bug' AND words = ?2";
        assert_eq!(repo.write(sql, (model, title))?, 1);
    }
    let mut hands = Hands::default();
    let mut held = Held::new();
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let mut due = vec![];
    if late {
        due.extend([(Repair, 3), (Verify, 3)]);
    }
    due.push(if late { (Verify, 2) } else { (Repair, 2) });
    for &expected in &due {
        let models = if expected.1 == 3 { MODELS } else { &pool };
        let task = controller
            .pick(&mut held, models)?
            .context("missing chunk")?;
        let id = task.run;
        let ControlFlow::Continue(round) = controller.work(task, &mut hands)? else {
            bail!("chunk ended before its expected check")
        };
        assert_eq!(hands.seen.last(), Some(&expected), "late={late}");
        held.insert(id, Some(round));
    }
    let bugs = listed(&repo, Kind::Bug)?;
    let head = repo.case_head(bugs[2].id)?;
    let left = &head["previous"][0];
    assert_eq!(
        left["reason"].as_str(),
        late.then_some("not_enough_reviewers")
    );
    assert_eq!(left["step"].as_str(), late.then_some("review"));
    drive(&repo, &mut hands)?;
    if !late {
        due.push((Verify, 2));
    }
    due.push((Review, 2));
    assert_eq!(work_seen(&hands), due);
    let waiting = repo.piles()?.piles.remove(0);
    assert_eq!(waiting.bugs.len(), 1);
    assert_eq!(waiting.bugs[0].bug, bugs[2].id);
    Ok(())
}

fn offered_repairs(repo: &Repo, at: u64) -> Result<Vec<u64>> {
    let offered = repo.offered(at)?;
    let repairs = offered.iter().filter(|row| row.step == Repair);
    let mut runs = Vec::new();
    for row in repairs {
        runs.push(row.run.context("repair without a proof")?);
    }
    assert!(runs.len() <= offered.len());
    assert!(runs.iter().all(|id| *id > 0));
    runs.sort_unstable();
    Ok(runs)
}

fn whole() -> Result<()> {
    let dir = tempdir()?;
    let titles = [
        "one", "two", "three", "four", "five", "six", "seven", "eight",
    ];
    let bugs = titles.map(|title| (title, Severity::Medium));
    let source = project(dir.path(), MANY, &bugs)?;
    for title in &titles[1..] {
        let path = place(title);
        commit(&source, &path, Some(MANY))?;
        let sql = "UPDATE line SET body = json_set(body, '$.target', ?1)
            WHERE kind = 'bug' AND words = ?2";
        assert_eq!(source.write(sql, (&path, title))?, 1);
    }
    commit(&source, "nine.ts", Some(MANY))?;
    for title in titles.into_iter().chain(["prior"]) {
        let path = place(title).replace(".ts", ".test.ts");
        let test = "import { test } from 'bun:test'; test('ok', () => {})\n";
        commit(&source, &path, Some(test))?;
    }
    prove(&source, &mut Hands::default(), bugs.len())?;
    let pile = source.piles()?.piles.remove(0);
    assert_eq!(pile.why, Why::Full);
    assert_eq!(
        offered_repairs(&source, symbiote_engine::now_ms()?)?,
        (1..=8).collect::<Vec<_>>()
    );
    abreast(
        &[
            "whole", "eight", "one", "pair", "broken", "slow", "small", "context", "panel",
        ],
        |&case| batch(&source, case),
    )
    .map(drop)
}

fn batch(source: &Repo, case: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    if case == "panel" {
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        assert!(
            controller.pick(&mut held, &MODELS[..1])?.is_none(),
            "left without partners"
        );
        let task = controller
            .pick(&mut held, MODELS)?
            .context("lost a full pile")?;
        assert_eq!(
            repo.piles()?.chunks[&task.run].len(),
            symbiote_core::pile::LISTED_MAX
        );
        return Ok(());
    }
    if case == "context" {
        return crowded(&repo, symbiote_core::pile::LISTED_MAX);
    }
    if case == "pair" {
        tell(&repo, MANY, &[("nine", Severity::Medium)])?;
        let sql = "UPDATE line SET body = json_set(body, '$.target', 'nine.ts')
                WHERE kind = 'bug' AND words = 'nine'";
        assert_eq!(repo.write(sql, [])?, 1);
        prove(&repo, &mut Hands::default(), 9)?;
    }
    let small = case == "small";
    if small {
        fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":10}"#)?;
    }
    let refused = match case {
        "pair" => vec!["seven", "eight"],
        "one" | "eight" => vec![case],
        _ => vec![],
    };
    let mut hands = Hands {
        apart: true,
        refuses: refused.clone(),
        broken: match case {
            "broken" => Some("export const six = 99\n"),
            "slow" => Some("export const six = 10\nwhile (true) {}\n"),
            _ => None,
        },
        refusals: 1,
        ..Hands::default()
    };
    drive(&repo, &mut hands)?;
    batch_result(source, &repo, case, &hands)
}

fn batch_result(source: &Repo, repo: &Repo, case: &str, hands: &Hands) -> Result<()> {
    let small = case == "small";
    let refused = &hands.refuses;
    let mut due = round_of(if small { 6 } else { 8 });
    if !refused.is_empty() {
        due.push((Verify, 8 - refused.len()));
        if case == "pair" {
            due.extend(round_of(3));
        }
    } else if hands.broken.is_some() {
        due = [(Repair, 8), (Verify, 8), (Verify, 7), (Review, 7)].to_vec();
    } else if small {
        due.extend(round_of(2));
    }
    assert_eq!(work_seen(hands), due, "{case}");
    let left = left(repo)?;
    assert_eq!(left[0].why == Why::Full, !small);
    let commits = format!("{}..HEAD", source.base()?.head);
    let landed = repo.git(&["rev-list", "--count", &commits])?;
    let waiting = refused.len() == 1 || hands.broken.is_some();
    let twice = small || case == "pair";
    assert_eq!(landed, if twice { "2" } else { "1" });
    if waiting {
        let pile = repo.piles()?.piles.remove(0);
        assert_eq!(pile.bugs.len(), 1);
        assert_eq!(pile.why, Why::Early);
    }
    if case == "pair" {
        let sql = "SELECT json_quote(count(*)) FROM stage WHERE record ->> '$.action' = 'review'
            GROUP BY run ORDER BY run";
        assert_eq!(repo.read::<usize>(sql, [])?, [1, 1, 1, 1, 1, 1, 2, 2, 1]);
        paid(repo, hands)?;
    }
    if case == "whole" {
        saved_votes(repo, left[0].waited[0].0, symbiote_core::pile::LISTED_MAX)?;
    }
    for bug in listed(repo, Kind::Bug)? {
        if waiting
            && (refused.contains(&bug.words.as_str())
                || hands.broken.is_some() && bug.words == "six")
        {
            assert!(bug.outcome.is_none());
            continue;
        }
        assert_eq!(bug.outcome, Some(Outcome::Landed));
        let text = fixture_text(repo.root.join(place(&bug.words)))?;
        assert!(!text.contains(&line(MANY, &bug.words)?));
    }
    Ok(())
}

fn together() -> Result<()> {
    for count in 1..=TITLES.len() {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..count])?;
        let mut hands = Hands {
            review_request: (count == 3).then_some(1),
            ..Hands::default()
        };
        drive(&repo, &mut hands)?;
        if count == 1 {
            assert!(work_seen(&hands).is_empty());
            assert_eq!(repo.piles()?.piles[0].bugs.len(), 1);
            continue;
        }
        assert_eq!(work_seen(&hands), round_of(count));
        all_landed(&repo)?;
        paid(&repo, &hands)?;
        let each = DRAFT_NANO_USD / count as u64;
        assert_eq!(costs(&repo)?, vec![each; count]);
        if count == 3 {
            let sql = "SELECT json_group_array(value ->> '$.estimated_nano_usd' ORDER BY key)
                FROM stage, json_each(record, '$.meter.calls')
                WHERE record ->> '$.action' = 'review' GROUP BY run ORDER BY run";
            let bills = repo.read::<[u64; 2]>(sql, [])?;
            assert_eq!(bills, [[4, 5], [3, 3], [3, 3]], "shared review");
            let lead = "SELECT json_array(run, record ->> '$.started_ms') FROM stage
                WHERE record ->> '$.meter.calls[0].request' = 1";
            let leads = repo.read::<(u64, u64)>(lead, [])?;
            assert_eq!(leads.len(), 1);
            let (run, attempt) = leads[0];
            let bill = symbiote_engine::Bill {
                id: 1,
                run,
                attempt,
                at_ms: attempt,
                ended_ms: attempt + 1,
                model: voters()[0].into(),
                charge: symbiote_core::request::Charge::Answered(10),
            };
            assert_eq!(repo.enter(run, &[bill])?, [1]);
            assert_eq!(repo.read::<[u64; 2]>(sql, [])?, bills, "charged twice");
            let old = "SELECT json_quote(count(*)) FROM stage, json_each(record, '$.meter.calls')
                WHERE value -> '$.member_severities' IS NOT NULL";
            assert_eq!(repo.read::<usize>(old, [])?, [0]);
            let grades = sql.replace("estimated_nano_usd", "severity");
            let grades = repo.read::<[Option<Severity>; 2]>(&grades, [])?;
            let expected = [
                Some(Severity::Low),
                Some(Severity::High),
                Some(Severity::Critical),
            ];
            assert_eq!(grades, expected.map(|grade| [grade; 2]));
        }
        let drafts = "SELECT json_quote(record ->> '$.duration_ms') FROM stage
            WHERE record ->> '$.action' = 'repair'";
        let times = repo.read::<u64>(drafts, [])?;
        let is_fair = times.iter().all(|ms| *ms >= DRAFT_MS / count as u64);
        assert!(is_fair && times.len() == count, "not shared: {times:?}");
        let rules = "SELECT json_quote(count(*)) FROM stage
            WHERE record ->> '$.meter.rule_id' IS NOT NULL";
        assert_eq!(repo.read::<u64>(rules, [])?, [1], "a rule of another bug");
    }
    Ok(())
}

fn picky(refuses: &[&'static str], refusals: usize) -> Hands {
    assert!(!refuses.is_empty());
    assert!(refusals > 0);
    Hands {
        refuses: refuses.to_vec(),
        refusals,
        ..Hands::default()
    }
}

fn rejections(repo: &Repo) -> Result<Vec<(String, u64)>> {
    let sql = "SELECT json_array(coalesce(run.record ->> '$.title', ''), count(stage.run)) FROM run
        LEFT JOIN stage ON stage.run = run.id AND stage.record ->> '$.result' = 'rejected'
        WHERE run.record ->> '$.run.bug' IS NOT NULL GROUP BY run.id ORDER BY run.id";
    let told = repo.read::<(String, u64)>(sql, [])?;
    assert!(!told.is_empty());
    Ok(told)
}

fn with_book(root: &Path) -> Result<Repo> {
    let repo = project(root, SOURCE, &[])?;
    let book = repo.add_row(&Draft {
        parent: None,
        words: "Numbers".into(),
        body: Body::rule(None, Severity::Medium, vec![]),
        added_by: MODELS[0].into(),
        run: None,
    })?;
    let put = "UPDATE line SET state='done', outcome='written',
        body=json_set(body, '$.action','Count', '$.name','Numbers', '$.spans',
            json_array(json_object('source','range.ts','words','export const one = 1')))
        WHERE id=?1";
    assert_eq!(repo.write(put, [book])?, 1);
    real::under_rule(&repo)?;
    let by = "UPDATE line SET added_by=?1 WHERE words='Each number is ten.'";
    assert_eq!(repo.write(by, [MODELS[0]])?, 2);
    let put = "UPDATE line SET body=json_set(body,'$.book',?1)
        WHERE kind='invariant' AND words='Each number is ten.'";
    assert_eq!(repo.write(put, [book])?, 1);
    tell(&repo, SOURCE, &ordinary())?;
    let link = "UPDATE line SET parent=(SELECT id FROM line WHERE kind='files'
        AND words='Each number is ten.') WHERE kind='bug' AND words='two'";
    assert_eq!(repo.write(link, [])?, 1);
    prove(&repo, &mut Hands::default(), TITLES.len())?;
    Ok(repo)
}

fn one_refused(title: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = if title == "two" {
        with_book(dir.path())?
    } else {
        proven(dir.path(), &ordinary())?
    };
    let mut hands = picky(&[title], usize::MAX);
    drive(&repo, &mut hands)?;
    let due = [round_of(3), vec![(Verify, 2)]].concat();
    assert_eq!(work_seen(&hands), due, "{title}");
    let waiting = repo.piles()?.piles.remove(0);
    assert_eq!(waiting.bugs.len(), 1);
    assert_eq!(waiting.why, Why::Early);
    paid(&repo, &hands)?;
    let refused = TITLES.map(|own| (own.to_owned(), u64::from(own == title)));
    assert_eq!(rejections(&repo)?, refused);
    let part = DRAFT_NANO_USD / 3;
    assert_eq!(costs(&repo)?, [part; 3], "unequal parts");
    let first = "SELECT json_group_array(record ->> '$.meter.calls[0].severity'
        ORDER BY nr) -> 0 FROM stage WHERE record ->> '$.action' = 'review'
        GROUP BY run ORDER BY run";
    let grades = repo.read::<Severity>(first, [])?;
    assert_eq!(grades, [Severity::Low, Severity::High, Severity::Critical]);
    let left = left(&repo)?;
    assert_eq!((left.len(), left[0].why), (1, Why::Due), "{title}");
    let runs: Vec<_> = left[0].waited.iter().map(|(run, _)| *run).collect();
    let bugs = listed(&repo, Kind::Bug)?;
    let all: Vec<_> = bugs.iter().filter_map(|bug| bug.run).collect();
    assert_eq!(runs, all, "who left with {title}");
    let bug = bugs
        .iter()
        .find(|r| r.words == title)
        .context("missing bug")?;
    let head = repo.case_head(bug.id)?;
    assert_eq!(head["chunk"], json!([bug.id]));
    assert_eq!(head["harm"], "medium");
    let single = json!({"tie":"alone","key":"range.ts"});
    assert_eq!(head["pile"], single, "{title}");
    assert_eq!(waiting.bugs[0].bug, bug.id);
    assert!(head["outcome"].is_null());
    assert_eq!(head["previous"][0]["step"], "review");
    assert_eq!(head["previous"][0]["reason"], "rejected");
    assert_eq!(head["previous"][0]["detail"], WHY);
    assert_eq!(
        head["previous"][0]["bugs"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(
        head["previous"][0]["pile"],
        json!({"tie":"file","key":"range.ts"})
    );
    assert_eq!(head["writers"], json!([MODELS[0]]));
    assert!(head["proof_on"].is_string() && head["tested_on"].is_string());
    if title == "two" {
        let rule = &head["rules"][0];
        assert_eq!(rule["words"], "Each number is ten.");
        assert_eq!(rule["book"]["name"], "Numbers");
        assert_eq!(rule["action"], "Count");
    } else {
        assert!(head.get("rules").is_none() && head.get("action").is_none());
    }
    let commits = repo.git(&["rev-list", "--count", "HEAD"])?;
    assert_eq!(commits, "2", "not two in one change");
    Ok(())
}

fn as_before(repo: &Repo) -> Result<bool> {
    use sha2::{Digest, Sha256};
    let own = "SELECT json_quote(id) FROM run WHERE record ->> '$.outcome' = 'ready'";
    let Some(run) = repo.read::<u64>(own, [])?.pop() else {
        return Ok(false);
    };
    let read = "UPDATE run SET proof = json_set(proof, '$.candidate.is_read', json('true')),
        record = json_remove(record, '$.run.call_notes') WHERE id = ?1";
    assert_eq!(repo.write(read, [run])?, 1);
    let sealed = "SELECT json_array(record -> '$.run', proof -> '$.candidate',
        record -> '$.runtime', record -> '$.changed', json((SELECT json_group_array(json(record))
            FROM (SELECT record FROM stage WHERE run = ?1 ORDER BY nr)))) FROM run WHERE id = ?1";
    let sealed = repo.read::<Value>(sealed, [run])?.remove(0);
    let seal = format!("{:x}", Sha256::digest(serde_json::to_vec(&sealed)?));
    let sql = "UPDATE run SET record = json_set(record, '$.seal', ?2) WHERE id = ?1";
    assert_eq!(repo.write(sql, (run, seal))?, 1);
    Ok(true)
}

fn join_refused(repo: &Repo, hands: &mut Hands) -> Result<()> {
    let pending = repo.piles()?;
    assert_eq!(pending.piles.len(), 1);
    let pile = &pending.piles[0];
    assert_eq!(pile.why, Why::Early);
    assert_eq!(pile.bugs.len(), 1);
    assert_eq!(repo.inspect(pile.bugs[0].run, false)?["title"], "one");
    add_partner(repo)?;
    let before = hands.drafts;
    drive(repo, hands)?;
    assert_eq!(hands.drafts, before + 1);
    assert!(work_seen(hands).ends_with(&round_of(2)));
    paid(repo, hands)?;
    all_landed(repo)
}

fn add_partner(repo: &Repo) -> Result<()> {
    let source = fixture_text(repo.root.join("range.ts"))?;
    let extra = line(MANY, "four")?;
    if !source.contains(&extra) {
        commit(repo, "range.ts", Some(&(source + &extra)))?;
    }
    tell(repo, MANY, &[("four", Severity::Medium)])
}

fn read_before() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = picky(&["one"], 1);
    let mut is_old = false;
    let driven = drive_with(&repo, &mut hands, |_| {
        is_old = is_old || as_before(&repo)?;
        Ok(())
    });
    driven.context("a list sealed by the old form")?;
    assert!(is_old, "no list was ready");
    join_refused(&repo, &mut hands)
}

fn verified_before() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = picky(&["one"], 1);
    let mut old = 0;
    drive_with(&repo, &mut hands, |hands| {
        if old > 0 || hands.seen.last() != Some(&(Review, 3)) {
            return Ok(());
        }
        let rows = "UPDATE line SET body = json_set(body, '$.step.verify.is_read', json('true'))
            WHERE kind = 'fix' AND state <> 'done' AND body -> '$.step.verify' IS NOT NULL";
        let kept = "UPDATE run SET proof = json_set(proof, '$.candidate.is_read', json('true'))
            WHERE json_array_length(proof, '$.candidate.proof.rest') = 1";
        old = repo.write(rows, [])?;
        assert_eq!(repo.write(kept, [])?, old);
        Ok(())
    })
    .context("a list saved in its check by the old form")?;
    assert_eq!(old, 1);
    join_refused(&repo, &mut hands)
}

fn red_without() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = Hands {
        is_red: true,
        ..picky(&["one"], 1)
    };
    drive(&repo, &mut hands)?;
    let due = [round_of(3), vec![(Verify, 2)], round_of(2)].concat();
    assert_eq!(work_seen(&hands), due);
    let part = DRAFT_NANO_USD / 3;
    let pair = part + DRAFT_NANO_USD / 2;
    assert_eq!(costs(&repo)?, [part, pair, pair]);
    join_refused(&repo, &mut hands)?;
    assert_eq!(costs(&repo)?, [pair, pair, pair, DRAFT_NANO_USD / 2]);
    Ok(())
}

fn moved_after_refusal(path: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    commit(&repo, "other.ts", Some("export const other = 1\n"))?;
    tell(&repo, SOURCE, &ordinary())?;
    prove(&repo, &mut Hands::default(), TITLES.len())?;
    let mut hands = picky(&["one"], 1);
    let mut moves = Some(match path {
        "range.ts" => format!("{SOURCE}export const four = 4\n"),
        _ => "export const other = 2\n".to_owned(),
    });
    drive_with(&repo, &mut hands, |hands| {
        let is_refused = hands.seen.last() == Some(&(Review, 3));
        let moved = moves.take_if(|_| is_refused);
        moved.map_or(Ok(()), |text| commit(&repo, path, Some(&text)))
    })?;
    assert!(moves.is_none(), "main never moved");
    let due = [round_of(3), vec![(Verify, 2)]].concat();
    assert_eq!(work_seen(&hands), due, "{path} moved after the review");
    join_refused(&repo, &mut hands)
}

fn older_companion() -> Result<()> {
    for is_older in [true, false] {
        let dir = tempdir()?;
        let repo = project(dir.path(), SOURCE, &[("two", Severity::Medium)])?;
        fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":2}"#)?;
        commit(&repo, "other.ts", Some("import { two } from './range'\n"))?;
        prove(&repo, &mut Hands::default(), 1)?;
        if is_older {
            assert_eq!(repo.inspect(1, false)?["companions"], json!(["other.ts"]));
            commit(&repo, "other.ts", Some("export const other = 1\n"))?;
        }
        tell(&repo, SOURCE, &[("one", Severity::High)])?;
        prove(&repo, &mut Hands::default(), 2)?;
        let mut hands = Hands::default();
        drive(&repo, &mut hands)?;
        assert_eq!(work_seen(&hands), round_of(2));
        assert_eq!(hands.proves_again, is_older, "credited on an old proof");
        all_landed(&repo)?;
    }
    Ok(())
}

pub(super) fn changed_during_diff() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    search(&repo, MODELS[0], "range.ts", "two")?;
    prove(&repo, &mut Hands::default(), 1)?;
    commit(&repo, "far/other.ts", Some("export const other = 1\n"))?;
    commit(&repo, "range.ts", Some("export const two = 8\n"))?;
    let middle = repo.base()?.head;
    commit(&repo, "range.ts", Some(SOURCE))?;
    commit(&repo, "far/other.ts", Some(SOURCE))?;
    tell(&repo, SOURCE, &[("one", Severity::High)])?;
    let mut held = prove(&repo, &mut Hands::default(), 2)?;
    search(&repo, MODELS[0], "far/other.ts", "three")?;
    prove(&repo, &mut Hands::default(), 3)?;
    let piles = repo.piles()?.piles;
    assert_eq!(piles.len(), 2);
    assert_eq!(piles[0].tie, Tie::File);
    assert_eq!(piles[1].tie, Tie::Alone);
    let age_medium = "UPDATE line SET added_ms = added_ms - 3600000
        WHERE kind = 'proof' AND run = 1";
    assert_eq!(repo.write(age_medium, [])?, 1);
    let mut controller = Controller {
        repo: &repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    held.clear();
    let order = ".git/order";
    let mut pipe = Command::new("mkfifo");
    process::run(pipe.current_dir(dir.path()).arg(order), vec![], 128, 5)?;
    repo.git(&["config", "diff.orderFile", order])?;
    let move_proof = r#"import os, sqlite3, sys
with open(".git/order", "w"):
    os.unlink(".git/order")
    open(".git/order", "w").close()
    db = sqlite3.connect(".git/symbiote/symbiote.db", timeout=1)
    sql = "UPDATE run SET record = json_set(record, '$.run.base.head', ?) WHERE id = 1"
    assert db.execute(sql, [sys.argv[1]]).rowcount == 1
    db.commit()"#;
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut cmd = Command::new("python3");
            let cmd = cmd
                .current_dir(dir.path())
                .args(["-c", move_proof, &middle]);
            process::run(cmd, vec![], 128, 15)
        });
        let picked = controller.pick(&mut held, MODELS);
        assert!(writer.join().expect("writer stopped")?.is_empty());
        assert!(picked?.is_none(), "started without the moved partner");
        assert!(left(&repo)?.is_empty());
        Ok::<(), anyhow::Error>(())
    })?;
    let age_high = "UPDATE line SET added_ms = added_ms - 300000
        WHERE kind = 'proof' AND run = 2";
    assert_eq!(repo.write(age_high, [])?, 1);
    assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
    assert_eq!(
        repo.piles()?.chunks.get(&2).map(Vec::as_slice),
        Some(&[2][..])
    );
    assert_eq!(left(&repo)?[0].why, Why::Due);
    Ok(())
}

fn removed_twice() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = Hands {
        is_mended: true,
        ..picky(&["three"], usize::MAX)
    };
    let mut read = vec![];
    drive_with(&repo, &mut hands, |hands| {
        let is_new = [(Verify, 3), (Review, 3)].get(read.len()) == hands.seen.last();
        if !is_new {
            return Ok(());
        }
        let open = "SELECT json_quote(max(id)) FROM line
            WHERE kind = 'fix' AND state <> 'done'";
        read.extend(repo.read::<u64>(open, [])?);
        assert!(
            read.is_sorted_by(|one, next| one < next),
            "a cut in one row"
        );
        if hands.seen.last() == Some(&(Review, 3)) {
            super::told::approve(&repo, &json!({"id": read[1], "words": ""}))?;
        }
        Ok(())
    })?;
    assert_eq!(read.len(), 2);
    let due = [round_of(3), vec![(Verify, 2), (Verify, 1)]].concat();
    let seen = work_seen(&hands);
    assert!(seen.starts_with(&due), "landed unread: {seen:?}");
    Ok(())
}

pub(super) fn project_refusal(late: bool) -> Result<()> {
    let dir = tempdir()?;
    let bugs = [("one", Severity::Low), ("two", Severity::Low)];
    let repo = proven(dir.path(), &bugs)?;
    if !late {
        rebase::counted_preflight(&repo)?;
        fs::write(repo.state_dir.join("reject-verify"), "1")?;
    }
    let mut hands = Hands {
        fails_first: true,
        ..Hands::default()
    };
    let mut emit = |_| {};
    let mut ctl = intent::controller(&repo, &mut emit);
    let run = ctl.round(&mut hands)?.context("missing shared fix")?;
    let why = "1.99 of 2 assertions";
    if late {
        assert_eq!(run.outcome, Outcome::Ready);
        repo.done(run.ticket.id, None, None, Some(why))?;
    } else {
        assert_eq!(work_seen(&hands), [(Repair, 2), (Verify, 2)].repeat(2));
        assert_eq!(rebase::verifier_calls(&repo)?, 1);
    }
    let sql = "SELECT json_quote(record ->> '$.outcome') FROM run
        WHERE record ->> '$.run.bug' IS NOT NULL";
    assert_eq!(repo.read::<Outcome>(sql, [])?, [Outcome::Rejected; 2]);
    for bug in listed(&repo, Kind::Bug)? {
        assert!(
            repo.case_file(bug.id)?.to_string().contains(why),
            "{}",
            bug.words
        );
    }
    Ok(())
}

fn nano(usd: &Value) -> u64 {
    let usd = usd.as_f64().expect("missing cost");
    assert!(usd.is_finite() && usd >= 0.0);
    (usd * 1e9).round() as u64
}

fn all_refused() -> Result<()> {
    for is_split in [false, true] {
        let dir = tempdir()?;
        let repo = proven(
            dir.path(),
            &[("one", Severity::High), ("two", Severity::High)],
        )?;
        let mut hands = Hands {
            is_split,
            ..picky(&TITLES, 1)
        };
        drive(&repo, &mut hands)?;
        let due = [round_of(2), round_of(2)].concat();
        assert_eq!(work_seen(&hands), due, "repaired separately");
        if is_split {
            let shown = &hands.shown[1];
            assert_eq!(shown.len(), 4);
            assert_eq!(
                shown.iter().filter(|test| *test == "shared test").count(),
                1
            );
            assert_eq!(
                shown
                    .iter()
                    .filter(|test| test.len() == LONG_TEST_BYTES)
                    .count(),
                1
            );
            assert!(shown.contains(&"one in draft 1".into()));
            assert!(shown.contains(&"two in draft 1".into()));
        }
        all_landed(&repo)?;
        paid(&repo, &hands)?;
        let sql = "SELECT value FROM run, json_each(record, '$.knobs.draws')";
        let draws = repo.read::<Value>(sql, [])?;
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0]["drawn"], 2);
        let trial = &repo.report(50)?["refusal_trial"];
        let arm = &trial["control"];
        assert_eq!(arm["bugs"], 2, "{trial}");
        assert_eq!(arm["kept"], 2);
        assert_eq!(arm["points"], 16);
        assert_eq!(nano(&arm["usd"]), DRAFT_NANO_USD + 21);
        assert_eq!(trial["chance"]["bugs"], 0);
        let each = ["one", "two"].map(|title| (title.to_owned(), 1));
        assert_eq!(rejections(&repo)?, each, "a refusal of all counts for each");
        let votes = "SELECT json_group_array(value ->> '$.reason') FROM (
            SELECT run, record FROM stage WHERE record ->> '$.result' = 'rejected'
        ), json_each(record, '$.meter.calls')
            WHERE value ->> '$.reason' IS NOT NULL GROUP BY run ORDER BY run";
        let due = match is_split {
            true => [["rejected", "approved"], ["approved", "rejected"]],
            false => [["rejected"; 2]; 2],
        };
        let told = repo.read::<[String; 2]>(votes, [])?;
        assert_eq!(told, due, "a vote for one bug told as one on another");
    }
    Ok(())
}

fn unreal() -> Result<()> {
    let wrong = [
        (Reply::InvalidProbe, Outcome::Unproven),
        (Reply::Judge(false), Outcome::Refuted),
    ];
    for refuses in [&TITLES[..1], &TITLES[1..2], &TITLES] {
        for (reply, end) in &wrong {
            let dir = tempdir()?;
            let repo = proven(dir.path(), &ordinary())?;
            let mut hands = Hands {
                unreal: Some(reply.clone()),
                ..picky(refuses, 1)
            };
            drive(&repo, &mut hands)?;
            let left = match TITLES.len() - refuses.len() {
                0 => vec![],
                left => vec![(Verify, left)],
            };
            assert_eq!(work_seen(&hands), [round_of(3), left].concat());
            if *end == Outcome::Refuted && refuses.len() == TITLES.len() {
                let sql = "SELECT record -> '$.meter.summary' FROM stage
                    WHERE record ->> '$.action' = 'review'";
                assert_eq!(repo.read::<String>(sql, [])?, ["wrong_behavior"; 3]);
            }
            let sql = "SELECT json_array(record ->> '$.title', record ->> '$.outcome') FROM run
                ORDER BY id";
            let ends = repo.read::<(String, Outcome)>(sql, [])?;
            assert_eq!(ends.len(), TITLES.len());
            for (title, own) in ends {
                let is_unreal = refuses.contains(&&*title);
                let due = [Outcome::Landed, *end][usize::from(is_unreal)];
                assert_eq!(own, due, "{title} of {refuses:?}");
            }
        }
    }
    Ok(())
}

fn spent() -> Result<()> {
    let bugs = [("one", Severity::Low), ("two", Severity::Medium)];
    let limit = Severity::Low.limit_nano_usd() + Severity::Medium.limit_nano_usd();
    for (cost, retry) in [(limit - 1, round_of(2)), (limit, vec![])] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &bugs)?;
        let mut hands = Hands {
            fails_first: true,
            draft_nano_usd: Some(cost),
            ..Hands::default()
        };
        let mut emit = |_| {};
        let mut controller = super::intent::controller(&repo, &mut emit);
        controller.round(&mut hands)?.context("no draft")?;
        let due = [vec![(Repair, 2), (Verify, 2)], retry].concat();
        assert_eq!(work_seen(&hands), due, "spent {cost}");
    }
    let dir = tempdir()?;
    let bugs = [("one", Severity::Low), ("two", Severity::Low)];
    let repo = proven(dir.path(), &bugs)?;
    let mut hands = Hands {
        is_hard: true,
        ..picky(&TITLES, usize::MAX)
    };
    drive(&repo, &mut hands)?;
    let due = [round_of(2), round_of(2)].concat();
    assert_eq!(work_seen(&hands), due, "one bug got more tries");
    for bug in listed(&repo, Kind::Bug)? {
        let end = bug.outcome.context("still open")?;
        let is_over = matches!(end, Outcome::Rejected | Outcome::NoRepair);
        assert!(is_over, "{}: {end:?}", bug.words);
    }
    Ok(())
}

fn spent_together() -> Result<()> {
    let dir = tempdir()?;
    let bugs = [("one", Severity::Low), ("two", Severity::Low)];
    let repo = proven(dir.path(), &bugs)?;
    let mut hands = Hands {
        never_fits: true,
        ..Hands::default()
    };
    drive(&repo, &mut hands)?;
    let lists = hands.seen.iter().filter(|seen| **seen == (Repair, 2));
    assert_eq!(lists.count(), 4);
    assert_eq!(hands.drafts, 4);
    paid(&repo, &hands)?;
    let due = [DRAFT_NANO_USD; 2];
    assert_eq!(
        costs(&repo)?,
        due.repeat(2),
        "a shared draft counted for one bug"
    );
    let history = hands.told.get(1).context("lost earlier shared drafts")?;
    let drafts = history.as_array().context("missing drafts")?;
    assert_eq!(drafts.len(), 2);
    for (nr, draft) in drafts.iter().enumerate() {
        let patch = draft["patch"].as_str().context("missing shared patch")?;
        assert_eq!(draft["why"], WHY);
        for title in ["one", "two"] {
            assert!(patch.contains(&format!("-export const {title} =")));
            assert!(patch.contains(&format!("+export const {title} = {}0", nr + 1)));
        }
    }
    Ok(())
}

fn each_spent() -> Result<()> {
    let dear = "UPDATE stage SET record =
            json_set(record, '$.meter.estimated_nano_usd', 1000000000)
        WHERE record ->> '$.action' = 'prove'
            AND run = (SELECT id FROM run WHERE record ->> '$.title' = 'two')";
    let cases = [(true, false), (false, true), (false, false), (true, false)];
    for (at, (fails_first, is_dear)) in cases.into_iter().enumerate() {
        let dir = tempdir()?;
        let bugs = [("one", Severity::Medium), ("two", Severity::Low)];
        let repo = proven(dir.path(), &bugs)?;
        if is_dear {
            assert_eq!(repo.write(dear, [])?, 1);
        }
        let mut hands = Hands {
            fails_first,
            ..picky(&["two"], 1)
        };
        let old = at == cases.len() - 1;
        let mut changed = false;
        drive_with(&repo, &mut hands, |_| {
            if old && !changed {
                let sql = "UPDATE line SET body = json_set(body, '$.attempts.failures', ?1 -> '$')
                    WHERE kind = 'proof' AND run IN
                        (SELECT id FROM run WHERE record ->> '$.outcome' = 'rejected')";
                changed = repo.write(sql, [json!(["old check"]).to_string()])? > 0;
            }
            Ok(())
        })?;
        assert_eq!(old, changed);
        partnered(&repo, &mut hands, is_dear)?;
        if fails_first {
            let case = hands.told.last().context("lost refusal")?;
            assert!(case.to_string().contains(WHY), "{case}");
            if old {
                assert_eq!(case[1], WHY);
            } else {
                assert_eq!(case[1]["tests"][0], "two in draft 2", "{case}");
                assert_eq!(
                    hands.shown.last().context("lost test")?,
                    &["two in draft 2"]
                );
            }
        }
        let failed = [(Repair, 2), (Verify, 2)];
        let failed: Seen = failed.into_iter().filter(|_| fails_first).collect();
        let more = match is_dear {
            true => vec![],
            false => round_of(2),
        };
        let due = [failed, round_of(2), vec![(Verify, 1)], more].concat();
        assert_eq!(work_seen(&hands), due, "{fails_first} {is_dear}");
        let sql = "SELECT json_quote(record ->> '$.outcome') FROM run
            WHERE record ->> '$.title' = 'two' AND record ->> '$.outcome' <> 'stale'
            ORDER BY id";
        let ends = repo.read::<Outcome>(sql, [])?;
        let due = match (fails_first, is_dear) {
            (true, _) => vec![Outcome::Rejected, Outcome::Landed],
            (_, true) => vec![Outcome::Rejected],
            _ => vec![Outcome::Landed],
        };
        assert_eq!(ends, due, "a third draft in one run");
    }
    Ok(())
}

fn refuse_alone(
    repo: &Repo,
    source: &str,
    title: &'static str,
    peer: &'static str,
    count: usize,
) -> Result<u64> {
    assert!(count == 3 || count == 4);
    assert_ne!(title, peer);
    let hold = symbiote_engine::now_ms()? + symbiote_core::pace::DAY_MS;
    let hold_others = "UPDATE line SET after_ms = ?1
        WHERE kind = 'bug' AND state = 'waiting' AND words <> ?2";
    assert_eq!(repo.write(hold_others, (hold, title))?, 1);
    tell(repo, source, &[(peer, Severity::High)])?;
    prove(repo, &mut Hands::default(), 2)?;
    let mut hands = Hands {
        is_hard: true,
        no_repair: (count == 3).then_some(3),
        ..picky(&[title, peer], count)
    };
    let mut controller = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut hands)?.context("missing run")?;
    let due = [Outcome::NoRepair, Outcome::Rejected][usize::from(count == 4)];
    assert_eq!(run.outcome, due);
    let row = listed(repo, Kind::Bug)?
        .into_iter()
        .find(|row| row.words == title)
        .context("missing bug")?;
    if count == 3 {
        assert_eq!(
            (row.state, row.tries, row.after_ms),
            (Progress::Waiting, 1, 0)
        );
        assert_eq!(row.bug()?.rest_until_ms, None);
    } else {
        assert_eq!((row.state, row.tries, row.takes), (Progress::Waiting, 0, 1));
        assert!(row.after_ms > 0 && row.bug()?.rest_until_ms.is_some());
        let open = "UPDATE line SET tries = 1, after_ms = 0,
            body = json_remove(body, '$.rest_until_ms') WHERE id = ?1";
        assert_eq!(repo.write(open, [row.id])?, 1);
    }
    let drop_peer = "UPDATE line SET state = 'done', outcome = 'declined'
        WHERE kind = 'bug' AND words = ?1 AND state <> 'done'";
    assert_eq!(repo.write(drop_peer, [peer])?, 1);
    let release = "UPDATE line SET after_ms = 0
        WHERE kind = 'bug' AND state = 'waiting' AND words <> ?1";
    assert_eq!(repo.write(release, [title])?, 1);
    Ok(row.id)
}

pub(super) fn parted_refusal_parks() -> Result<()> {
    let bugs = [("one", Severity::High), ("two", Severity::High)];
    let charge_sql = "SELECT json_quote(sum(record ->> '$.meter.estimated_nano_usd')) FROM stage";
    for (old, refuses) in [
        ("one", &["one"][..]),
        ("two", &["two"][..]),
        ("one", &["one", "two"][..]),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), MANY, &bugs)?;
        let old_id = refuse_alone(&repo, MANY, old, "three", 3)?;
        prove(&repo, &mut Hands::default(), 2)?;
        let age_old = "UPDATE line SET added_ms = added_ms - 300000
            WHERE kind = 'proof' AND state = 'waiting' AND parent = ?1";
        assert_eq!(repo.write(age_old, [old_id])?, 1);
        let prior_charge = repo.read::<u64>(charge_sql, [])?[0];
        let mut hands = Hands {
            is_hard: true,
            drafts: 4,
            ..picky(refuses, 1)
        };
        drive_as(&repo, &mut hands, collecting(), |_| Ok(()))?;
        if refuses.len() == 2 {
            let piles = repo.piles()?.piles;
            assert_eq!(piles.len(), 1);
            assert_eq!((piles[0].why, piles[0].bugs.len()), (Why::Early, 1));
            age(&repo, 5)?;
            drive_as(&repo, &mut hands, collecting(), |_| Ok(()))?;
        }
        let rows = listed(&repo, Kind::Bug)?;
        let parked = rows
            .iter()
            .find(|r| r.id == old_id)
            .context("missing old")?;
        let young = rows
            .iter()
            .find(|r| r.id != old_id && matches!(r.words.as_str(), "one" | "two"))
            .context("missing young")?;
        assert_eq!(
            (parked.state, parked.tries, parked.takes),
            (Progress::Waiting, 0, 1)
        );
        assert_eq!(parked.outcome, None);
        assert!(parked.after_ms > 0 && parked.bug()?.rest_until_ms.is_some());
        assert_eq!(young.outcome, Some(Outcome::Landed));
        let added_charge = (hands.drafts - 4) as u64 * DRAFT_NANO_USD;
        assert_eq!(
            repo.read::<u64>(charge_sql, [])?,
            [prior_charge + added_charge]
        );
        if refuses.len() == 2 {
            assert_eq!(work_seen(&hands), [round_of(2), round_of(1)].concat());
        } else {
            assert_eq!(work_seen(&hands), [round_of(2), vec![(Verify, 1)]].concat());
        }
    }
    Ok(())
}

pub(super) fn mixed_pile_refused_out() -> Result<()> {
    let bugs = [("one", Severity::High), ("two", Severity::High)];
    for both_old in [false, true] {
        let dir = tempdir()?;
        let repo = project(dir.path(), MANY, &bugs)?;
        refuse_alone(&repo, MANY, "one", "three", 4)?;
        if both_old {
            refuse_alone(&repo, MANY, "two", "four", 4)?;
        }
        prove(&repo, &mut Hands::default(), 2)?;
        let mut hands = Hands {
            fails_first: true,
            drafts: 5,
            ..Hands::default()
        };
        drive(&repo, &mut hands)?;
        if !both_old {
            let due = [vec![(Repair, 2), (Verify, 2)], round_of(2)].concat();
            assert_eq!(work_seen(&hands), due);
            for bug in listed(&repo, Kind::Bug)? {
                if matches!(bug.words.as_str(), "one" | "two") {
                    assert_eq!(bug.outcome, Some(Outcome::Landed), "{}", bug.words);
                }
            }
        } else {
            assert_eq!(work_seen(&hands), [(Repair, 2), (Verify, 2)]);
            for bug in listed(&repo, Kind::Bug)? {
                if matches!(bug.words.as_str(), "one" | "two") {
                    assert_eq!(
                        (bug.state, bug.tries, bug.outcome),
                        (Progress::Waiting, 0, None)
                    );
                    assert!(bug.after_ms > 0 && bug.bug()?.rest_until_ms.is_some());
                }
            }
        }
    }
    Ok(())
}

pub(super) fn refused_pile_base_move() -> Result<()> {
    let bugs = [("one", Severity::High), ("two", Severity::High)];
    for reloaded in [false, true] {
        let dir = tempdir()?;
        let repo = project(dir.path(), MANY, &bugs)?;
        refuse_alone(&repo, MANY, "one", "three", 4)?;
        refuse_alone(&repo, MANY, "two", "four", 4)?;
        prove(&repo, &mut Hands::default(), 2)?;
        let mut hands = Hands {
            drafts: 5,
            ..Hands::default()
        };
        let mut held = Held::new();
        let mut moved = false;
        let mut controller = Controller {
            repo: &repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        for _ in 0..STEPS_MAX {
            if !moved && hands.seen.last() == Some(&(Repair, 2)) {
                let text = MANY.replace("export const one = 1", "export const one = 11");
                commit(&repo, "range.ts", Some(&text))?;
                if reloaded {
                    held.clear();
                }
                moved = true;
            }
            let Some(task) = controller.pick(&mut held, MODELS)? else {
                break;
            };
            let run = task.run;
            match controller.work(task, &mut hands)? {
                ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
                ControlFlow::Break(_) => drop(held.remove(&run)),
            }
        }
        assert!(moved);
        assert_eq!(work_seen(&hands), [(Repair, 2)]);
        assert!(repo.piles()?.piles.is_empty());
        assert!(repo.unfinished()?.is_empty());
        let mut checked = 0;
        for bug in listed(&repo, Kind::Bug)? {
            if matches!(bug.words.as_str(), "one" | "two") {
                assert_eq!(
                    (bug.state, bug.tries, bug.outcome),
                    (Progress::Waiting, 0, None)
                );
                assert!(bug.after_ms > 0 && bug.bug()?.rest_until_ms.is_some());
                let trace = repo.inspect(bug.run.context("no run")?, false)?;
                assert_eq!(trace["outcome"], "no_repair");
                let stages = trace["stages"].as_array().context("no stages")?;
                assert!(stages.iter().any(|s| s["action"] == "repair"));
                checked += 1;
            }
        }
        assert_eq!(checked, 2);
    }
    Ok(())
}

fn partnered(repo: &Repo, hands: &mut Hands, is_dear: bool) -> Result<()> {
    let is_alone = |title: &str| {
        let piles = repo.piles()?.piles;
        assert_eq!(piles.len(), 1, "{title} is not waiting");
        assert_eq!(piles[0].why, Why::Early);
        assert_eq!(piles[0].bugs.len(), 1);
        assert_eq!(repo.inspect(piles[0].bugs[0].run, false)?["title"], title);
        Ok::<_, anyhow::Error>(())
    };
    match is_dear {
        true => assert!(repo.piles()?.piles.is_empty()),
        false => is_alone("two")?,
    }
    let before = hands.drafts;
    tell(repo, SOURCE, &[("three", Severity::Low)])?;
    drive(repo, hands)?;
    assert_eq!(hands.drafts, before + usize::from(!is_dear));
    if is_dear {
        return is_alone("three");
    }
    paid(repo, hands)?;
    all_landed(repo)
}

fn regroup() -> Result<()> {
    for title in ["one", "two"] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..2])?;
        let mut hands = picky(&[title], 1);
        drive(&repo, &mut hands)?;
        assert_eq!(hands.drafts, 1);
        let pile = repo.piles()?.piles.remove(0);
        assert_eq!(pile.bugs.len(), 1);
        assert_eq!(pile.why, Why::Early);
        tell(&repo, SOURCE, &ordinary()[2..])?;
        prove(&repo, &mut hands, 2)?;
        assert_eq!(first(&repo)?, (Repair, 2));
        assert!(left(&repo)?.iter().any(|left| {
            left.waited.len() == 2 && left.waited.iter().any(|(id, _)| *id == pile.bugs[0].run)
        }));
    }
    Ok(())
}

fn asked_only() -> Result<()> {
    for count in 1..=2 {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary())?;
        let asked = "UPDATE line SET added_by = 'agent'
            WHERE kind = 'bug' AND (words = 'one' OR words = 'three' AND ?1 = 2)";
        assert_eq!(repo.write(asked, [count])?, count);
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                only_requested: true,
                ..hunting(0)
            },
            emit: &mut |_| {},
        };
        assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
        assert_eq!(first(&repo)?, (Repair, 3));
    }
    Ok(())
}

fn shared_case(moves: bool) -> Result<()> {
    let dir = tempdir()?;
    let titles = ["one", "two", "three", "four", "five"];
    let bugs = titles.map(|title| (title, Severity::Medium));
    let repo = project(dir.path(), MANY, &bugs)?;
    commit(&repo, "other.ts", Some(MANY))?;
    let apart = "UPDATE line SET body = json_set(body, '$.target', 'other.ts')
        WHERE kind = 'bug' AND words IN ('two','four')";
    assert_eq!(repo.write(apart, [])?, 2);
    prove(&repo, &mut Hands::default(), bugs.len())?;
    let mut hands = Hands {
        chunks: true,
        moves,
        reads: Some(vec![]),
        ..picky(&titles, 1)
    };
    let saved = "SELECT json_quote(count(*)) FROM line WHERE body -> '$.reading' IS NOT NULL";
    let mut left = false;
    drive_with(&repo, &mut hands, |hands| {
        if hands.seen.last() == Some(&(Review, 5)) && !left {
            assert_eq!(repo.read::<usize>(saved, [])?, [5]);
            told_whole(&repo)?;
            left = true;
            let old = "UPDATE line SET body = json_insert(body, '$.reading[#]', json(?1),
                '$.reading[#]', json(?2)) WHERE kind = 'bug' AND words = 'one'";
            let note = json!({"at":1,"uses":1,"item":{"notes":{"files":{},"said":["old"]}}});
            let check = json!({"at":1,"uses":1,"item":{"verification":{"base":"","output":{}}}});
            assert_eq!(repo.write(old, [note.to_string(), check.to_string()])?, 1);
            if moves {
                commit(
                    &repo,
                    "other.ts",
                    Some(&format!("{MANY}export const extra = 1\n")),
                )?;
            }
        }
        if hands.seen.last() == Some(&(Verify, 5)) {
            assert_eq!(repo.read::<usize>(saved, [])?, [1]);
        }
        Ok(())
    })?;
    assert_eq!(work_seen(&hands), [round_of(5), round_of(5)].concat());
    let reads = hands.reads.context("no reading")?;
    assert_eq!(reads[0], ["range.ts", "other.ts"]);
    assert!(left && reads[1..3].iter().all(Vec::is_empty), "{reads:?}");
    assert_eq!(reads[3], if moves { vec!["other.ts"] } else { vec![] });
    assert!(reads[4..].iter().all(Vec::is_empty), "{reads:?}");
    assert_eq!(repo.read::<usize>(saved, [])?, [0]);
    assert!(
        listed(&repo, Kind::Bug)?
            .iter()
            .all(|b| b.outcome == Some(Outcome::Landed))
    );
    Ok(())
}

fn told_whole(repo: &Repo) -> Result<()> {
    for bug in listed(repo, Kind::Bug)? {
        let file = repo.case_file(bug.id)?;
        assert_eq!(file["head"]["row"], bug.id);
        assert!(file["attempts"].as_array().is_some_and(|a| !a.is_empty()));
        let read = file["read"].as_array().context("nothing read")?;
        let paths = std::collections::BTreeSet::from_iter(
            read.iter().filter_map(|one| one["path"].as_str()),
        );
        assert_eq!(Vec::from_iter(paths), ["other.ts", "range.ts"]);
    }
    Ok(())
}

fn kept_case() -> Result<()> {
    let count = "SELECT json_quote(count(*)) FROM line
        WHERE json_array_length(body, '$.attempts.failures') > 0";
    let plain = "UPDATE line SET body = json_set(body, '$.attempts.failures', json(?1))
        WHERE json_array_length(body, '$.attempts.failures') > 0";
    for is_older in [false, true] {
        let dir = tempdir()?;
        let titles = ["one", "two"];
        let repo = proven(dir.path(), &titles.map(|title| (title, Severity::High)))?;
        let mut hands = Hands {
            is_hard: true,
            ..picky(&titles, 5)
        };
        let mut was_older = !is_older;
        let incompatible =
            "SELECT json_quote(count(*)) FROM line, json_each(body, '$.attempts.failures')
            WHERE type <> 'text'";
        drive_with(&repo, &mut hands, |hands| {
            assert_eq!(
                repo.read::<u64>(incompatible, [])?,
                [0],
                "an unreadable pending case"
            );
            if hands.drafts == usize::from(Severity::High.rounds()) {
                charge_lead(&repo, 2 * Severity::High.limit_nano_usd())?;
            }
            if hands.drafts == 2 && !std::mem::replace(&mut was_older, true) {
                assert!(repo.write(plain, [json!([WHY]).to_string()])? > 0);
            }
            Ok(())
        })?;
        assert!(was_older);
        assert_eq!(hands.drafts, usize::from(Severity::High.rounds()));
        let due = "UPDATE line SET after_ms = 0
            WHERE kind = 'bug' AND body ->> '$.rest_until_ms' IS NOT NULL";
        assert_eq!(repo.write(due, [])?, titles.len());
        prove(&repo, &mut Hands::default(), titles.len())?;
        drive(&repo, &mut hands)?;
        let runs = repo.read::<u64>("SELECT json_quote(id) FROM run", [])?;
        assert_eq!((runs.len(), hands.drafts), (4, 6), "not a second round");
        assert_eq!(hands.shown.len(), hands.drafts);
        each_told(&hands, (titles[0], &hands.told), is_older)?;
        let rest = hands.members.iter();
        let rest = Vec::from_iter(rest.map(|told| told["1"]["earlier_failures"].clone()));
        each_told(&hands, (titles[1], &rest), is_older)?;
        let last = hands.told[3].as_array().and_then(|told| told.last());
        let patch = last.context("no case")?["patch"]
            .as_str()
            .context("no patch")?;
        assert!(patch.starts_with("range.ts\n-export const one = 1\n+"));
        all_landed(&repo)?;
        assert_eq!(repo.read::<u64>(count, [])?, [0], "kept after it landed");
    }
    Ok(())
}

fn charge_lead(repo: &Repo, amount: u64) -> Result<()> {
    assert!(amount > 0);
    let last = "SELECT json_array(run, record ->> '$.started_ms') FROM stage
        WHERE record ->> '$.action' = 'repair' ORDER BY run, nr DESC LIMIT 1";
    let (run, attempt) = repo
        .read::<(u64, u64)>(last, [])?
        .pop()
        .context("no repair")?;
    let bill = symbiote_engine::Bill {
        id: run,
        run,
        attempt,
        model: MODELS[0].into(),
        at_ms: attempt,
        ended_ms: attempt,
        charge: symbiote_core::request::Charge::Answered(amount),
    };
    assert_eq!(repo.enter(run, &[bill])?, [run]);
    Ok(())
}

fn each_told(hands: &Hands, (title, told): (&str, &[Value]), is_older: bool) -> Result<()> {
    assert_eq!(told.len() + 1, hands.drafts);
    for (told, at) in told.iter().zip(1..) {
        let first = if is_older && at > 1 { 2 } else { 1 };
        let own = Vec::from_iter((first..=at).map(|nr| format!("{title} in draft {nr}")));
        let is_own = |test: &&str| test.starts_with(title);
        let tests = told.as_array().context("no case")?.iter();
        let tests = tests.filter_map(|one| one["tests"].as_array()).flatten();
        let tests = tests.filter_map(Value::as_str);
        assert_eq!(Vec::from_iter(tests), own, "after {at}: {told}");
        let own = if is_older && at == 1 { &[] } else { &own[..] };
        let shown = hands.shown[at].iter().map(String::as_str).filter(is_own);
        assert_eq!(Vec::from_iter(shown), own, "a reviewer after {at}");
    }
    Ok(())
}

fn fresh_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &TITLES.map(|name| (name, Severity::High)))?;
    let old = "UPDATE line SET body = json_set(body, '$.rest_until_ms', 1), added_ms = 1
        WHERE kind = 'bug' AND words <> 'three'";
    assert_eq!(repo.write(old, [])?, 2);
    let pile = repo.piles()?.piles.remove(0);
    assert_eq!(pile.bugs.len(), 3);
    assert_eq!(repo.inspect(pile.bugs[0].run, false)?["title"], "three");
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no repair")?;
    assert_eq!(repo.inspect(task.run, false)?["title"], "three");
    Ok(())
}

fn critical_leads() -> Result<()> {
    let dir = tempdir()?;
    let bugs = [("one", Severity::Medium), ("two", Severity::Critical)];
    let repo = proven(dir.path(), &bugs)?;
    let pile = repo.piles()?.piles.remove(0);
    assert_eq!(pile.bugs[0].harm, Severity::Critical);
    assert_eq!((pile.tie, pile.bugs.len()), (Tie::Alone, 1));
    let mut hands = Hands::default();
    drive(&repo, &mut hands)?;
    assert_eq!(work_seen(&hands), round_of(1));
    let lead = repo.inspect(pile.bugs[0].run, false)?;
    assert_eq!(lead["title"], "two");
    assert_eq!(lead["pile"], json!({"tie":"alone","key":"range.ts"}));
    assert_eq!(lead["left"]["why"], "urgent");
    assert_eq!(repo.piles()?.piles[0].bugs.len(), 1);
    Ok(())
}

fn by_severity() -> Result<()> {
    use Severity::{High, Low};
    use symbiote_core::schedule::ordinary_turn;
    for (starts, first) in [(0, "two"), (7, "two")] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", Low), ("two", High)])?;
        let old = "UPDATE line SET added_ms = 1 WHERE words = 'one' AND kind IN ('bug','proof')";
        assert_eq!(repo.write(old, [])?, 2);
        let mut emit = |_| {};
        let mut controller = super::intent::controller(&repo, &mut emit);
        controller.options.turn = ordinary_turn(starts);
        if starts == 7 {
            tell(&repo, SOURCE, &[("three", High)])?;
            let report = "UPDATE line SET added_by = 'agent' WHERE words = 'three'";
            assert_eq!(repo.write(report, [])?, 1);
        }
        let task = controller
            .pick(&mut Held::new(), MODELS)?
            .context("no fix")?;
        assert_eq!(repo.working()?[0].action, Repair);
        let lead = repo.inspect(task.run, true)?;
        assert_eq!(lead["title"], first, "after {starts} starts");
        assert_eq!(lead["left"]["waited"].as_array().map(Vec::len), Some(2));
        assert!(controller.work(task, &mut Hands::default())?.is_continue());
        let offered = repo.offered(symbiote_engine::now_ms()?)?;
        let next = offered[0];
        assert_eq!(next.step, Verify);
        assert_eq!(next.harm, Some(High), "lost the gravest bug in a pile");
    }
    Ok(())
}

fn old_proof() -> Result<()> {
    use Severity::{High, Low};
    let dir = tempdir()?;
    let bugs = [("one", Low), ("two", High), ("three", High)];
    let repo = project(dir.path(), SOURCE, &bugs)?;
    let old = "UPDATE line SET added_ms = 1 WHERE words = 'one' AND kind = 'bug'";
    assert_eq!(repo.write(old, [])?, 1);
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    let mut hands = Hands {
        rejects: true,
        ..Hands::default()
    };
    let actions = [Prove, Action::Judge, Prove, Prove];
    for (starts, due) in (0..).zip(actions) {
        controller.options.turn = symbiote_core::schedule::ordinary_turn(starts);
        let task = controller
            .pick(&mut Held::new(), MODELS)?
            .context("no proof")?;
        assert_eq!(repo.working()?[0].action, due, "after {starts} starts");
        let title = repo.inspect(task.run, false)?["title"].clone();
        assert_eq!(title == "one", starts == 3, "{title} after {starts} starts");
        let _ = controller.work(task, &mut hands)?;
    }
    assert_eq!(hands.judged, 1);
    Ok(())
}

fn returned() -> Result<()> {
    let rows = (1..=10_000).map(|id| (id, if id <= 2 { "one" } else { "other" }, id == 2));
    let targets = symbiote_core::line::draft_targets(rows);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[&1], ("one", false));
    assert_eq!(targets[&2], ("one", true));
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary()[..2])?;
    assert_eq!(first_with(&repo, hunting(0))?, (Repair, 2));
    let mut hands = Hands {
        fails_first: true,
        ..Hands::default()
    };
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no check")?;
    let _ = controller.work(task, &mut hands)?;
    assert_eq!(hands.seen, [(Verify, 2)]);
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no retry")?;
    assert_eq!(repo.working()?[0].action, Repair);
    assert_eq!(repo.piles()?.chunks[&task.run].len(), 2);
    Ok(())
}

fn beside() -> Result<()> {
    let dir = tempdir()?;
    let bugs = TITLES.map(|title| (title, Severity::Critical));
    let repo = project(dir.path(), SOURCE, &bugs)?;
    tell(&repo, SOURCE, &[("const", Severity::Critical)])?;
    for title in TITLES {
        let path = place(title);
        if path != "range.ts" {
            commit(&repo, &path, Some(SOURCE))?;
        }
        let sql = "UPDATE line SET body = json_set(body, '$.target', ?1)
            WHERE words = ?2 AND kind = 'bug'";
        assert_eq!(repo.write(sql, (&path, title))?, 1);
    }
    commit(&repo, "last.ts", Some(SOURCE))?;
    let sql = "UPDATE line SET body = json_set(body, '$.target', 'last.ts')
        WHERE words = 'const' AND kind = 'bug'";
    assert_eq!(repo.write(sql, [])?, 1);
    prove(&repo, &mut Hands::default(), bugs.len() + 1)?;
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    controller.options = hunting(0);
    let mut held = Held::new();
    let mut started = vec![];
    for _ in 0..=bugs.len() {
        let task = controller
            .pick(&mut held, MODELS)?
            .context("a free writer")?;
        started.push(task.run);
    }
    assert_eq!(repo.working()?.len(), bugs.len() + 1);
    assert!(controller.pick(&mut held, MODELS)?.is_none());
    assert!(repo.piles()?.piles.is_empty());
    assert_eq!(repo.recover(&|_| false)?, started);
    wake(&repo)?;
    let left = repo.unfinished()?.into_iter().map(|run| run.id);
    assert!(left.eq(started), "lost a draft or let another pass it");
    Ok(())
}

fn changed_rule() -> Result<()> {
    for mode in ["removed", "declined", "kept", "after"] {
        let dir = tempdir()?;
        let repo = project(dir.path(), SOURCE, &[])?;
        let quote = "Each number is ten.";
        commit(&repo, "README.md", Some(quote))?;
        let behaviour = repo.add_row(&Draft {
            words: quote.into(),
            parent: None,
            added_by: MODELS[0].into(),
            run: None,
            body: Body::promise("README.md".into(), quote.into()),
        })?;
        let done = "UPDATE line SET state='done', outcome='written' WHERE id=?1";
        assert_eq!(repo.write(done, [behaviour])?, 1);
        real::under_rule(&repo)?;
        let link = "UPDATE line SET parent=?1 WHERE kind='invariant' AND words=?2";
        assert_eq!(repo.write(link, (behaviour, quote))?, 1);
        tell(&repo, SOURCE, &ordinary())?;
        let attach = "UPDATE line SET parent=(SELECT id FROM line WHERE kind='files' AND words=?1)
            WHERE kind='bug' AND words='two'";
        assert_eq!(repo.write(attach, [quote])?, 1);
        prove(&repo, &mut Hands::default(), 3)?;
        let change = || commit(&repo, "README.md", Some("No limit."));
        match mode {
            "removed" => change()?,
            "declined" => {
                let sql = "UPDATE line SET outcome='declined' WHERE kind='invariant' AND words=?1";
                assert_eq!(repo.write(sql, [quote])?, 1);
            }
            "kept" => commit(&repo, "README.md", Some(&format!("Limits\n{quote}")))?,
            _ => {}
        }
        let mut hands = Hands::default();
        let mut after = mode == "after";
        drive_with(&repo, &mut hands, |hands| {
            if after && hands.drafts == 1 {
                after = false;
                change()?;
            }
            Ok(())
        })?;
        let count = if mode == "kept" { 3 } else { 2 };
        let mut due = round_of(count);
        if mode == "after" {
            due.insert(0, (Repair, 3));
        }
        assert_eq!(work_seen(&hands), due, "{mode}");
        let bugs = listed(&repo, Kind::Bug)?;
        for bug in bugs {
            let lands = mode == "kept" || bug.words != "two";
            assert_eq!(
                bug.outcome == Some(Outcome::Landed),
                lands,
                "{mode}: {}",
                bug.words
            );
        }
    }
    Ok(())
}

fn earlier_draft() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    let long = format!("{SOURCE}export const old = '{}'\n", "x".repeat(12000));
    for path in ["range.ts", "other.ts"] {
        commit(&repo, path, Some(&long))?;
    }
    let titles = ["one", "two"];
    tell(&repo, &long, &titles.map(|title| (title, Severity::High)))?;
    let apart = "UPDATE line SET body = json_set(body, '$.target', 'other.ts')
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(apart, [])?, 1);
    prove(&repo, &mut Hands::default(), titles.len())?;
    let mut hands = Hands {
        replaces_file: true,
        apart: true,
        is_hard: true,
        ..picky(&titles, 2)
    };
    let mut changed = false;
    drive_with(&repo, &mut hands, |hands| {
        if hands.shown.len() == 1 && !changed {
            let sql = "UPDATE line SET body = json_set(body,
                '$.attempts.correction.prior.replace_patch.edits[0].after', 'later draft')
                WHERE kind='proof' AND state='waiting'";
            changed = repo.write(sql, [])? == 1;
        }
        Ok(())
    })?;
    assert!(changed);
    let first = &hands.told[0][0]["patch"];
    assert!(
        first.to_string().contains("+export const one = 10"),
        "{first}"
    );
    Ok(())
}

fn gone_before() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary()[..2])?;
    let fixed = SOURCE.replace("one = 1", "one = 7");
    commit(&repo, "range.ts", Some(&fixed))?;
    let mut hands = Hands::default();
    drive(&repo, &mut hands)?;
    assert!(work_seen(&hands).is_empty(), "wrote without a partner");
    assert_eq!(repo.piles()?.piles[0].bugs.len(), 1);
    tell(&repo, SOURCE, &ordinary()[2..])?;
    drive(&repo, &mut hands)?;
    assert_eq!(work_seen(&hands), round_of(2));
    paid(&repo, &hands)?;
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs[1].outcome, Some(Outcome::Landed));
    assert_eq!(bugs[2].outcome, Some(Outcome::Landed));
    assert!(bugs[0].outcome.is_none_or(|end| end != Outcome::Landed));
    Ok(())
}

fn cut_at_each_save() -> Result<()> {
    let source = tempdir()?;
    let repo = proven(source.path(), &ordinary())?;
    let play = |saves| -> Result<u64> {
        let dir = tempdir()?;
        let repo = duplicate(&repo.root, dir.path())?;
        cut_off(&repo, saves)?;
        let mut hands = picky(&["one"], usize::MAX);
        let first = drive_joined(&repo, &mut hands);
        assert_eq!(first.is_err(), saves < SAVES_MAX, "cut after {saves}");
        let left = fuse::left(&repo.store())?;
        if first.is_err() {
            revive(&repo)?;
            wake(&repo)?;
            drive_joined(&repo, &mut hands).with_context(|| format!("after {saves}"))?;
        }
        all_landed(&repo).with_context(|| format!("cut after {saves}"))?;
        Ok(SAVES_MAX - left)
    };
    let saves = play(SAVES_MAX)?;
    assert!((1..SAVES_MAX).contains(&saves));
    let cuts: Vec<_> = (0..saves).collect();
    abreast(&cuts, |&nr| play(nr)).map(drop)
}

fn drive_joined(repo: &Repo, hands: &mut Hands) -> Result<()> {
    drive(repo, hands)?;
    if listed(repo, Kind::Bug)?.len() == TITLES.len() {
        let waiting = repo.piles()?.piles;
        assert_eq!(waiting.len(), 1, "nothing refused");
        assert_eq!(waiting[0].why, Why::Early);
        assert_eq!(waiting[0].bugs.len(), 1);
        assert_eq!(repo.inspect(waiting[0].bugs[0].run, false)?["title"], "one");
        hands.refusals = 0;
        add_partner(repo)?;
    }
    drive(repo, hands)
}

fn first(repo: &Repo) -> Result<(Action, usize)> {
    first_with(repo, hunting(0))
}

fn first_with(repo: &Repo, options: Options) -> Result<(Action, usize)> {
    let mut hands = Hands::default();
    let mut controller = Controller {
        repo,
        options,
        emit: &mut |_| {},
    };
    let task = controller.pick(&mut Held::new(), MODELS)?;
    let _ = controller.work(task.context("an empty place")?, &mut hands)?;
    assert_eq!(hands.seen.len(), 1);
    hands.seen.pop().context("no work")
}

fn age(repo: &Repo, minutes: u64) -> Result<()> {
    let sql = "UPDATE line SET added_ms = added_ms - ?1 WHERE kind = 'proof'";
    assert!(minutes > 0);
    assert!(repo.write(sql, [minutes * 60_000])? > 0);
    Ok(())
}

fn left(repo: &Repo) -> Result<Vec<Left>> {
    let sql = "SELECT record -> '$.left' FROM run WHERE record -> '$.left' IS NOT NULL ORDER BY id";
    let left = repo.read::<Left>(sql, [])?;
    assert!(left.iter().all(|left| !left.waited.is_empty()));
    assert!(
        left.iter()
            .all(|left| left.waited.len() <= symbiote_core::pile::LISTED_MAX)
    );
    Ok(left)
}

fn collecting() -> Options<'static> {
    Options {
        pile_clock: symbiote_engine::now_ms,
        ..hunting(0)
    }
}

fn clock() -> Result<()> {
    for asked in [false, true] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..1])?;
        if asked {
            let ask = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug'";
            assert_eq!(repo.write(ask, [])?, 1);
        }
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        assert!(controller.pick(&mut held, MODELS)?.is_none(), "left alone");
        age(&repo, 10)?;
        if asked {
            assert!(controller.pick(&mut held, MODELS)?.is_none());
            let withdraw =
                "UPDATE line SET added_by = ?1 WHERE kind = 'bug' AND added_by = 'agent'";
            assert_eq!(repo.write(withdraw, [MODELS[0]])?, 1);
        }
        tell(&repo, SOURCE, &ordinary()[1..2])?;
        let mut hands = Hands::default();
        for action in [Prove, Action::Judge] {
            let task = controller
                .pick(&mut held, MODELS)?
                .context("work stopped")?;
            assert_eq!(repo.working()?[0].action, action);
            if action == Action::Judge {
                let old = "UPDATE line SET added_ms = 1 WHERE kind = 'proof'
                    AND body ->> '$.step.judge' IS NOT NULL";
                assert_eq!(repo.write(old, [])?, 1);
            }
            assert!(controller.work(task, &mut hands)?.is_continue());
            held.clear();
        }
        assert!(controller.pick(&mut held, MODELS)?.is_none());
        let pile = repo.piles()?.piles.remove(0);
        let due = pile.leaves_ms;
        assert!(due > symbiote_engine::now_ms()?);
        assert!(offered_repairs(&repo, due - 1)?.is_empty());
        assert_eq!(offered_repairs(&repo, due)?, [1, 2]);
        assert!(repo.unfinished()?.iter().all(|item| item.after_ms == due));
        age(&repo, 50)?;
        assert_eq!(first_with(&repo, collecting())?, (Repair, 2));
        assert_eq!(left(&repo)?[0].why, Why::Due);
    }
    high_clock()
}

fn high_clock() -> Result<()> {
    for asked in [false, true] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", Severity::High)])?;
        if asked {
            let ask = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug'";
            assert_eq!(repo.write(ask, [])?, 1);
        }
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
        let pile = repo.piles()?.piles.remove(0);
        let due = pile.repair_due_ms();
        assert_eq!((pile.why, due), (Why::Early, pile.leaves_ms));
        assert!(due > symbiote_engine::now_ms()? && due < u64::MAX);
        assert!(offered_repairs(&repo, due - 1)?.is_empty());
        assert_eq!(offered_repairs(&repo, due)?, [1]);
        assert_eq!(repo.unfinished()?[0].after_ms, due);
        age(&repo, 5)?;
        assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
        let left = left(&repo)?;
        assert_eq!(left[0].why, Why::Due);
        assert_eq!(left[0].waited.len(), 1);
        assert_eq!(left[0].waited[0].0, 1);
        assert!(left[0].waited[0].1 >= Severity::High.wait_ms());
    }
    high_pair_clock()
}

fn high_pair_clock() -> Result<()> {
    for second in [Severity::High, Severity::Medium] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", Severity::High), ("two", second)])?;
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
        let pile = repo.piles()?.piles.remove(0);
        let due = pile.repair_due_ms();
        assert_eq!((pile.why, due), (Why::Early, pile.leaves_ms));
        assert!(due <= pile.bugs[0].since_ms + Severity::High.wait_ms());
        assert!(offered_repairs(&repo, due - 1)?.is_empty());
        assert_eq!(offered_repairs(&repo, due)?, [1, 2]);
        assert!(repo.unfinished()?.iter().all(|item| item.after_ms == due));
        age(&repo, 5)?;
        assert_eq!(first_with(&repo, collecting())?, (Repair, 2));
        let left = left(&repo)?;
        assert_eq!(left[0].why, Why::Due);
        assert_eq!(left[0].waited.len(), 2);
        assert_eq!(
            left[0]
                .waited
                .iter()
                .map(|(run, _)| *run)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(left[0].waited[0].1 >= Severity::High.wait_ms());
    }
    let dir = tempdir()?;
    let repo = proven(
        dir.path(),
        &[("one", Severity::High), ("two", Severity::High)],
    )?;
    let ask = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'one'";
    assert_eq!(repo.write(ask, [])?, 1);
    assert_eq!(first_with(&repo, collecting())?, (Repair, 2));
    assert_eq!(left(&repo)?[0].why, Why::Asked);
    Ok(())
}

fn companion(controller: &mut Controller<'_>, step: Action) -> Result<Task> {
    let repo = controller.repo;
    let lead = listed(repo, Kind::Proof)?[0].run.context("no lead")?;
    let mut held = Held::from([(lead, None)]);
    let task = controller
        .pick(&mut held, MODELS)?
        .context("no companion")?;
    assert_ne!(task.run, lead);
    assert_eq!(repo.working()?[0].action, step);
    Ok(task)
}

fn arriving() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary()[..1])?;
    age(&repo, 61)?;
    tell(&repo, SOURCE, &[("two", Severity::Critical)])?;
    assert_eq!(first_with(&repo, collecting())?, (Prove, 1));
    assert_eq!(first_with(&repo, collecting())?, (Action::Judge, 1));
    assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
    assert_eq!(left(&repo)?[0].why, Why::Urgent);
    assert_eq!(first_with(&repo, collecting())?, (Verify, 1));
    assert_eq!(first_with(&repo, collecting())?, (Review, 1));
    Ok(())
}

fn search(repo: &Repo, rule_by: &str, path: &str, title: &str) -> Result<()> {
    let rule = Draft {
        parent: None,
        words: "A number stays below its limit.".into(),
        body: Body::rule(None, Severity::Medium, vec![]),
        added_by: rule_by.into(),
        run: None,
    };
    let rule = repo.add_row(&rule)?;
    let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(done, [rule])?, 1);
    let place = Place {
        path: path.into(),
        oid: repo.git(&["rev-parse", &format!("HEAD:{path}")])?,
        why: "It holds numbers.".into(),
    };
    let files = Files {
        how: "It reads them.".into(),
        files: vec![place],
        read: None,
    };
    let files = repo.add_row(&Draft {
        parent: Some(rule),
        words: "A number stays below its limit.".into(),
        body: Body::Files(files),
        added_by: MODELS[0].into(),
        run: None,
    })?;
    tell(repo, SOURCE, &[(title, Severity::Medium)])?;
    let sql = "UPDATE line SET parent = ?1, body = json_set(body, '$.target', ?2)
        WHERE kind = 'bug' AND words = ?3";
    assert_eq!(repo.write(sql, (files, path, title))?, 1);
    Ok(())
}

pub(super) fn saturated_checks() -> Result<()> {
    use symbiote_core::schedule::Slot;

    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &ordinary()[..2])?;
    commit(&repo, "other.ts", Some(SOURCE))?;
    prove(&repo, &mut Hands::default(), 2)?;
    assert_eq!(first_with(&repo, hunting(0))?, (Repair, 2));
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let check = controller.pick(&mut held, MODELS)?.context("no check")?;
    assert_eq!(check.resource().map(|r| r.0), Some(Slot::Verify));
    tell(&repo, SOURCE, &ordinary()[2..])?;
    let spells = "INSERT INTO spell VALUES (?1, 0, 0, 10, 1), (?1, 4, 1, 100, 1),
        (1, 0, 0, 10000000, 1)";
    assert_eq!(repo.write(spells, [symbiote_engine::now_ms()?])?, 3);
    controller.options.checks = Some(false);
    controller.options.hunts = Hunts::Balance(2);
    controller.options.flow = Some(Default::default());
    assert!(controller.pick(&mut held, MODELS)?.is_none());
    let flow = controller
        .options
        .flow
        .take()
        .and_then(|cell| cell.into_inner());
    let flow = flow.context("no check sample")?;
    assert_eq!(flow.counts[Slot::Prove as usize], [1, 0]);
    assert_eq!(flow.counts[Slot::Verify as usize], [0, 1]);
    assert!(flow.late[Slot::Front as usize]);
    priority_hunts(&repo)?;
    check_turns(&repo, check.run)?;
    let id = check.run;
    let hunt = controller
        .pick(&mut held, MODELS)?
        .context("no ordinary hunt")?;
    assert_eq!(hunt.resource().map(|r| r.0), Some(Slot::Front));
    assert_eq!(repo.recover(&|run| *run == id)?, [hunt.run]);
    assert!(held.remove(&hunt.run).is_some());
    wake(&repo)?;
    controller.options.flow = Some(Default::default());
    assert!(
        controller.pick(&mut held, MODELS)?.is_none(),
        "resumed while full"
    );
    assert!(controller.work(check, &mut Hands::default())?.is_continue());
    assert!(held.remove(&id).is_some());
    controller.options.flow = Some(Default::default());
    let task = controller
        .pick(&mut held, MODELS)?
        .context("did not wake")?;
    assert_eq!(task.resource().map(|r| r.0), Some(Slot::Front));
    assert_eq!(task.run, hunt.run);
    let flow = controller.options.flow.and_then(|cell| cell.into_inner());
    assert!(!flow.context("no wake sample")?.late[Slot::Front as usize]);
    Ok(())
}

fn check_turns(source: &Repo, active: u64) -> Result<()> {
    use symbiote_core::Stage;

    let base = tempdir()?;
    let queue = duplicate(&source.root, base.path())?;
    broken_base::more_fixes(&queue, active, 4)?;
    for starts in 0..8u64 {
        let dir = tempdir()?;
        let repo = duplicate(&queue.root, dir.path())?;
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                flow: Some(Default::default()),
                can_ask: false,
                ..options()
            },
            emit: &mut |_| {},
        };
        let stage = [Stage::Fix, Stage::Find][(starts % 2) as usize];
        controller.options.check_turn(starts / 2, stage);
        let task = controller
            .pick(&mut Held::new(), MODELS)?
            .context("no check")?;
        let flow = controller.options.flow.and_then(|cell| cell.into_inner());
        let flow = flow.context("no check pressure")?;
        assert_eq!(flow.counts[1], [1, 0]);
        assert_eq!(flow.counts[4], [4, 1]);
        assert!(flow.late[0]);
        let expected = if starts % 2 == 0 { Verify } else { Prove };
        let working = repo.working()?;
        let job = working.iter().find(|job| job.id == task.run);
        assert_eq!(job.context("no active check")?.action, expected);
    }
    check_turn_cases(&queue)?;
    stale_report_fallback(&queue)
}

fn check_turn_cases(queue: &Repo) -> Result<()> {
    use symbiote_core::Stage;

    let dir = tempdir()?;
    let repo = duplicate(&queue.root, dir.path())?;
    let high = "UPDATE line SET body = json_set(body, '$.harm', 'high', '$.claim.severity', 'high')
        WHERE kind = 'bug' AND state = 'waiting'";
    assert_eq!(repo.write(high, [])?, 1);
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            can_ask: false,
            ..options()
        },
        emit: &mut |_| {},
    };
    ctl.options.check_turn(0, Stage::Fix);
    assert!(ctl.options.turn.is_none());
    let task = ctl.pick(&mut Held::new(), MODELS)?.context("no verify")?;
    let job = repo.working()?.into_iter().find(|w| w.id == task.run);
    assert_eq!(job.context("no active verify")?.action, Verify);

    let dir = tempdir()?;
    let repo = duplicate(&queue.root, dir.path())?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            can_ask: false,
            only_proofs: true,
            ..options()
        },
        emit: &mut |_| {},
    };
    ctl.options.check_turn(0, Stage::Fix);
    let task = ctl.pick(&mut Held::new(), MODELS)?.context("no prove")?;
    let job = repo.working()?.into_iter().find(|w| w.id == task.run);
    assert_eq!(job.context("no active prove")?.action, Prove);

    let dir = tempdir()?;
    let repo = duplicate(&queue.root, dir.path())?;
    repo.write("DELETE FROM spell", [])?;
    let spells = "INSERT INTO spell VALUES (?1, 1, 1, 9000, 1), (?1, 4, 1, 132000, 1)";
    assert_eq!(repo.write(spells, [symbiote_engine::now_ms()?])?, 2);
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            flow: Some(Default::default()),
            can_ask: false,
            ..options()
        },
        emit: &mut |_| {},
    };
    ctl.options.check_turn(0, Stage::Fix);
    assert!(ctl.pick(&mut Held::new(), MODELS)?.is_some());
    let flow = ctl.options.flow.and_then(|cell| cell.into_inner());
    assert_eq!(flow.context("no cost sample")?.costs, [9_000, 132_000]);
    Ok(())
}

fn stale_report_repo(queue: &Repo, root: &Path) -> Result<(Repo, u64)> {
    let repo = duplicate(&queue.root, root)?;
    let high = "UPDATE line SET body = json_set(body, '$.harm', 'high', '$.claim.severity', 'high')
        WHERE kind = 'bug' AND state <> 'waiting'";
    assert!(repo.write(high, [])? >= 1);
    let claim = real::claim(SOURCE, "one", Severity::High);
    let bug = Bug {
        target: Some("gone.ts".into()),
        runtime: Some(Runtime::Bun),
        claim: Some(serde_json::from_value(claim)?),
        ..Bug::default()
    };
    let stale = repo.add_row(&Draft {
        added_by: "agent".into(),
        ..bug.draft()
    })?;
    let offered = repo.offered(later()?)?;
    let first = offered.iter().find(|row| row.kind == Kind::Bug);
    assert_eq!(first.context("no offered bug")?.id, stale);
    Ok((repo, stale))
}

fn stale_report_fallback(queue: &Repo) -> Result<()> {
    use symbiote_core::Stage;

    let state_sql = "SELECT json_array(state, outcome) FROM line WHERE id = ?1";
    for nth in [0u64, 3] {
        let dir = tempdir()?;
        let (repo, stale) = stale_report_repo(queue, dir.path())?;
        let mut ctl = Controller {
            repo: &repo,
            options: Options {
                can_ask: false,
                ..options()
            },
            emit: &mut |_| {},
        };
        ctl.options.check_turn(nth, Stage::Find);
        let task = ctl
            .pick(&mut Held::new(), MODELS)?
            .context("no own prove")?;
        let job = repo.working()?.into_iter().find(|w| w.id == task.run);
        assert_eq!(job.context("no active prove")?.action, Prove);
        assert_eq!(
            repo.read::<Value>(state_sql, [stale])?,
            [json!(["done", "stale"])]
        );
    }
    for urgent in [false, true] {
        let dir = tempdir()?;
        let (repo, stale) = stale_report_repo(queue, dir.path())?;
        if urgent {
            let crit = "UPDATE line SET body = json_set(
                    body, '$.harm', 'critical', '$.claim.severity', 'critical')
                WHERE kind = 'bug' AND state <> 'waiting'";
            assert!(repo.write(crit, [])? >= 1);
        } else {
            let drop_own = "DELETE FROM line WHERE kind = 'bug' AND state = 'waiting' AND id <> ?1";
            assert_eq!(repo.write(drop_own, [stale])?, 1);
        }
        let mut ctl = Controller {
            repo: &repo,
            options: Options {
                can_ask: false,
                ..options()
            },
            emit: &mut |_| {},
        };
        ctl.options.check_turn(0, Stage::Find);
        let task = ctl.pick(&mut Held::new(), MODELS)?.context("no verify")?;
        let job = repo.working()?.into_iter().find(|w| w.id == task.run);
        assert_eq!(job.context("no active verify")?.action, Verify);
        let expected = if urgent {
            json!(["waiting", null])
        } else {
            json!(["done", "stale"])
        };
        assert_eq!(repo.read::<Value>(state_sql, [stale])?, [expected]);
    }
    Ok(())
}

fn priority_hunts(source: &Repo) -> Result<()> {
    use symbiote_core::line::Rank;

    for rank in [Rank::Urgent, Rank::Report, Rank::Asked] {
        let dir = tempdir()?;
        let repo = duplicate(&source.root, dir.path())?;
        if rank == Rank::Asked {
            repo.add_row(&Draft {
                parent: None,
                words: "Check the upper bound.".into(),
                body: Body::rule(None, Severity::Medium, vec![]),
                added_by: "agent".into(),
                run: None,
            })?;
        } else {
            report(&repo, "The upper bound is ignored", Some("other.ts"), None)?;
            if rank == Rank::Urgent {
                let sql = "UPDATE line SET body = json_set(body, '$.harm', 'critical')
                    WHERE kind = 'bug' AND added_by = 'agent'";
                assert_eq!(repo.write(sql, [])?, 1);
            }
        }
        let rows = repo.offered(later()?)?;
        assert!(
            rows.iter()
                .any(|row| row.step == Action::Find && row.turn() == rank)
        );
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                flow: Some(Default::default()),
                checks: Some(false),
                ..options()
            },
            emit: &mut |_| {},
        };
        let next = controller.pick(&mut Held::new(), MODELS)?;
        let task = next.context("priority hunt held")?;
        assert!(
            repo.working()?
                .iter()
                .any(|w| w.id == task.run && w.action == Action::Find)
        );
        let flow = controller.options.flow.and_then(|cell| cell.into_inner());
        assert!(flow.context("no pressure")?.late[0]);
    }
    Ok(())
}

pub(super) fn merge_backlog() -> Result<()> {
    let dir = tempdir()?;
    let repo = stocked(dir.path(), &[2, 2, 2, 2], None)?;
    age(&repo, 61)?;
    crate::delivery::preflight(&repo)?;
    let mut hands = Hands {
        chunks: true,
        ..Hands::default()
    };
    let mut control = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    for _ in 0..2 {
        let run = control.round(&mut hands)?.context("no approval")?;
        assert_eq!(run.outcome, Outcome::Ready);
    }
    let busy = "UPDATE line SET body = json_set(body, '$.phase',
        json_object('checking', body ->> '$.commit'))
        WHERE id = (SELECT min(id) FROM line WHERE kind = 'approval')";
    assert_eq!(repo.write(busy, [])?, 1);
    for action in [Repair, Verify, Prove] {
        if action == Prove {
            tell(&repo, MANY, &[("const", Severity::Medium)])?;
            control.options.hunts = Hunts::Lead;
        }
        let next = control.pick(&mut Held::new(), MODELS)?.context("no step")?;
        assert_eq!(repo.working()?[0].action, action);
        assert!(control.work(next, &mut hands)?.is_continue());
    }
    let spell = "INSERT INTO spell VALUES (?1, 6, 2, 1000000, 1)";
    assert_eq!(repo.write(spell, [symbiote_engine::now_ms()?])?, 1);
    review_first(&repo)?;
    let mut held = Held::new();
    control.options.hunts = Hunts::Balance(1);
    for action in [Review, Repair, Action::Judge] {
        control.options.flow = Some(Default::default());
        let next = control.pick(&mut held, MODELS)?.context("idle seat")?;
        let working = repo.working()?;
        let job = working.iter().find(|job| job.id == next.run);
        assert_eq!(job.context("no active seat")?.action, action);
        if action == Review {
            let flow = control
                .options
                .flow
                .take()
                .and_then(|cell| cell.into_inner());
            let flow = flow.context("no merge sample")?;
            assert_eq!(flow.counts[6], [1, 1]);
            assert_eq!(flow.counts[3][0], 1);
            assert_eq!(flow.counts[5][0], 1);
            assert_eq!(flow.late, [false; 7]);
        }
    }
    Ok(())
}

fn review_first(source: &Repo) -> Result<()> {
    for paused in [false, true] {
        let dir = tempdir()?;
        let repo = duplicate(&source.root, dir.path())?;
        if paused {
            let pause = "INSERT INTO next (run, record) SELECT run, body FROM line
                WHERE kind = 'fix' AND state = 'waiting'";
            assert_eq!(repo.write(pause, [])?, 1);
            let close = "UPDATE line SET state = 'done', outcome = 'interrupted'
                WHERE run IN (SELECT run FROM next) AND kind IN ('proof', 'fix')
                    AND state IN ('waiting', 'taken')";
            assert_eq!(repo.write(close, [])?, 2);
        }
        let mut control = Controller {
            repo: &repo,
            options: Options {
                flow: Some(Default::default()),
                hunts: Hunts::Balance(1),
                ..hunting(9)
            },
            emit: &mut |_| {},
        };
        let task = control
            .pick(&mut Held::new(), MODELS)?
            .context("no review")?;
        let working = repo.working()?;
        let job = working.iter().find(|job| job.id == task.run);
        assert_eq!(job.context("missing review")?.action, Review);
        let flow = control.options.flow.and_then(|cell| cell.into_inner());
        let flow = flow.context("no merge sample")?;
        assert_eq!(flow.counts[5], [1, 0]);
        assert_eq!(flow.late, [false; 7]);
    }
    Ok(())
}

pub(super) fn saturated_review() -> Result<()> {
    let dir = tempdir()?;
    let repo = stocked(dir.path(), &[2, 2, 2, 2, 2], None)?;
    age(&repo, 61)?;
    crate::delivery::preflight(&repo)?;
    let mut hands = Hands {
        chunks: true,
        ..Hands::default()
    };
    let mut control = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    for _ in 0..2 {
        let run = control.round(&mut hands)?.context("no approval")?;
        assert_eq!(run.outcome, Outcome::Ready);
    }
    let busy = "UPDATE line SET body = json_set(body, '$.phase',
        json_object('checking', body ->> '$.commit'))
        WHERE id = (SELECT min(id) FROM line WHERE kind = 'approval')";
    assert_eq!(repo.write(busy, [])?, 1);
    for (checks, action) in [(false, Repair), (false, Repair), (true, Verify)] {
        control.options.checks = Some(checks);
        control.options.can_ask = !checks;
        let next = control.pick(&mut Held::new(), MODELS)?.context("no step")?;
        assert_eq!(repo.working()?[0].action, action);
        assert!(control.work(next, &mut hands)?.is_continue());
    }
    let mut held = Held::new();
    let check = control.pick(&mut held, MODELS)?.context("no verify")?;
    let working = repo.working()?;
    assert_eq!((working[0].id, working[0].action), (check.run, Verify));
    tell(&repo, MANY, &[("const", Severity::Medium)])?;
    let high = "UPDATE line SET body = json_set(body, '$.harm', 'high')
        WHERE kind = 'bug' AND body ->> '$.target' = 'e/fifth.ts'";
    assert_eq!(repo.write(high, [])?, 2);
    let spells = "INSERT INTO spell VALUES (?1, 4, 1, 1000000, 1), (?1, 6, 2, 1000000, 1)";
    assert_eq!(repo.write(spells, [symbiote_engine::now_ms()?])?, 2);
    control.options.checks = Some(false);
    control.options.can_ask = true;
    control.options.hunts = Hunts::Balance(1);
    for (action, target) in [(Review, "c/third.ts"), (Repair, "e/fifth.ts")] {
        control.options.flow = Some(Default::default());
        let next = control.pick(&mut held, MODELS)?.context("idle seat")?;
        let working = repo.working()?;
        let job = working.iter().find(|j| j.id == next.run).context("seat")?;
        assert_eq!((job.action, job.target.as_str()), (action, target));
        if action == Review {
            let flow = control.options.flow.take().and_then(|c| c.into_inner());
            let flow = flow.context("no saturated sample")?;
            let counts = [[0, 0], [1, 0], [0, 0], [1, 0], [0, 1], [1, 0], [1, 1]];
            assert_eq!(flow.counts, counts);
            assert!(flow.late[3] && !flow.late[5]);
        }
    }
    Ok(())
}

fn checker_priority() -> Result<()> {
    use symbiote_core::schedule::{Demand, ordinary_turn};
    for (harm, expected) in [(Severity::Medium, Verify), (Severity::Critical, Prove)] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..2])?;
        let now = symbiote_engine::now_ms()?;
        assert!(offered_repairs(&repo, now)?.is_empty());
        let rows = repo.offered(later()?)?;
        let proof = rows
            .iter()
            .find(|row| row.step == Repair)
            .context("no repair")?;
        let since = proof.collecting_since_ms.context("no collection clock")?;
        assert_eq!(proof.demand(since), Demand::Collecting);
        let due = since + Severity::Medium.wait_ms();
        assert_eq!(proof.demand(due), Demand::Ready(Repair));
        assert_eq!(first_with(&repo, hunting(0))?, (Repair, 2));
        tell(&repo, SOURCE, &[("three", harm)])?;
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                checks: Some(true),
                can_ask: false,
                turn: ordinary_turn(7),
                ..hunting(0)
            },
            emit: &mut |_| {},
        };
        let mut held = Held::new();
        controller.options.flow = Some(Default::default());
        let task = controller.pick(&mut held, MODELS)?.context("no check")?;
        let flow = controller
            .options
            .flow
            .take()
            .and_then(|sample| sample.into_inner());
        let counts = flow.context("no check pressure")?.counts;
        assert_eq!(counts[1], [1, 0]);
        assert_eq!(counts[4], [1, 0]);
        assert_eq!(repo.working()?[0].action, expected);
        let mut hands = Hands::default();
        assert!(controller.work(task, &mut hands)?.is_continue());
        assert_eq!(
            hands.seen,
            [(expected, if expected == Verify { 2 } else { 1 })]
        );
    }
    Ok(())
}

fn ready_pair_before_collecting() -> Result<()> {
    let cases = [(Why::Due, 1, 9), (Why::Asked, 1, 9), (Why::Due, 3, 0)];
    for (why, open, hunts) in cases {
        let dir = tempdir()?;
        let bugs = [
            ("one", Severity::High),
            ("two", Severity::Medium),
            ("three", Severity::Medium),
        ];
        let repo = project(dir.path(), SOURCE, &bugs)?;
        commit(&repo, "b/other.ts", Some(SOURCE))?;
        let apart = "UPDATE line SET body = json_set(body, '$.target', 'b/other.ts')
            WHERE kind = 'bug' AND words = 'one'";
        assert_eq!(repo.write(apart, [])?, 1);
        prove(&repo, &mut Hands::default(), bugs.len())?;
        let ready = if why == Why::Due {
            "UPDATE line SET added_ms = 1 WHERE kind = 'proof' AND parent IN
                (SELECT id FROM line WHERE kind = 'bug' AND words = 'two')"
        } else {
            "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'two'"
        };
        assert_eq!(repo.write(ready, [])?, 1);
        let piles = repo.piles()?.piles;
        assert_eq!(piles.len(), 2);
        assert_eq!((piles[0].why, piles[0].bugs.len()), (Why::Early, 1));
        assert_eq!((piles[1].why, piles[1].bugs.len()), (why, 2));
        let options = Options {
            hunts: Hunts::Balance(open),
            pile_clock: symbiote_engine::now_ms,
            ..hunting(hunts)
        };
        let mut controller = Controller {
            repo: &repo,
            options,
            emit: &mut |_| {},
        };
        let task = controller
            .pick(&mut Held::new(), MODELS)?
            .context("no work")?;
        let job = &repo.working()?[0];
        assert_eq!(job.id, task.run);
        assert_eq!(job.action, Repair);
        assert_eq!(job.target, "range.ts", "{why:?} pair lost with {open} open");
        assert_eq!(repo.piles()?.chunks[&task.run].len(), 2);
    }
    expired_high_competes()
}

fn expired_high_competes() -> Result<()> {
    for add_critical in [false, true] {
        let dir = tempdir()?;
        let bugs = [
            ("one", Severity::High),
            ("two", Severity::Medium),
            ("three", Severity::Medium),
        ];
        let repo = project(dir.path(), SOURCE, &bugs)?;
        commit(&repo, "b/other.ts", Some(SOURCE))?;
        let apart = "UPDATE line SET body = json_set(body, '$.target', 'b/other.ts')
            WHERE kind = 'bug' AND words = 'one'";
        assert_eq!(repo.write(apart, [])?, 1);
        prove(&repo, &mut Hands::default(), bugs.len())?;
        let ready = "UPDATE line SET added_ms = 1 WHERE kind = 'proof'";
        assert_eq!(repo.write(ready, [])?, 3);
        if add_critical {
            commit(&repo, "c/crit.ts", Some(SOURCE))?;
            tell(&repo, SOURCE, &[("const", Severity::Critical)])?;
            let crit = "UPDATE line SET body = json_set(body, '$.target', 'c/crit.ts')
                WHERE kind = 'bug' AND words = 'const'";
            assert_eq!(repo.write(crit, [])?, 1);
            prove(&repo, &mut Hands::default(), 4)?;
        }
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        let task = controller
            .pick(&mut Held::new(), MODELS)?
            .context("no work")?;
        let job = &repo.working()?[0];
        assert_eq!(job.id, task.run);
        assert_eq!(job.action, Repair);
        let expected = if add_critical {
            "c/crit.ts"
        } else {
            "b/other.ts"
        };
        assert_eq!(job.target, expected);
    }
    Ok(())
}

fn full_piles_before_hunts() -> Result<()> {
    const FULL: usize = symbiote_core::pile::LISTED_MAX;
    type Case<'a> = (&'a [usize], u64, Option<Severity>, [Action; 2], &'a [usize]);
    let critical = Some(Severity::Critical);
    let cases: [Case<'_>; 5] = [
        (&[FULL, FULL], 0, None, [Repair; 2], &[FULL, FULL]),
        (&[3, FULL, FULL], 0, None, [Repair; 2], &[FULL, FULL]),
        (&[3, FULL], 0, None, [Action::Hunt, Repair], &[FULL]),
        (&[3], 61, None, [Action::Hunt, Repair], &[3]),
        (&[FULL, FULL], 0, critical, [Prove, Repair], &[FULL]),
    ];
    for (sizes, minutes, harm, due, left) in cases {
        let dir = tempdir()?;
        let repo = stocked(dir.path(), sizes, harm)?;
        if minutes > 0 {
            age(&repo, minutes)?;
        }
        assert_eq!(two_places(&repo)?, due, "piles of {sizes:?}, {harm:?}");
        let chunks = repo.piles()?.chunks;
        let sent = Vec::from_iter(chunks.values().map(Vec::len));
        assert_eq!(sent, left, "piles of {sizes:?}, {harm:?}");
    }
    Ok(())
}

fn stocked(root: &Path, sizes: &[usize], harm: Option<Severity>) -> Result<Repo> {
    let count = sizes.iter().sum::<usize>();
    let titles = Vec::from_iter((0..count).map(|nr| format!("value{nr}")));
    let lines = titles
        .iter()
        .map(|title| format!("export const {title} = 1\n"));
    let source = lines.collect::<String>();
    let repo = project(root, MANY, &[])?;
    let mut left = titles.iter();
    for (path, size) in [
        "range.ts",
        "b/other.ts",
        "c/third.ts",
        "d/fourth.ts",
        "e/fifth.ts",
    ]
    .iter()
    .zip(sizes)
    {
        commit(&repo, path, Some(&source))?;
        for title in left.by_ref().take(*size) {
            tell(&repo, &source, &[(title, Severity::Medium)])?;
            let sql = "UPDATE line SET body = json_set(body, '$.target', ?1)
                WHERE id = (SELECT max(id) FROM line WHERE kind = 'bug')";
            assert_eq!(repo.write(sql, [path])?, 1);
        }
    }
    let mut hands = Hands {
        chunks: true,
        ..Hands::default()
    };
    prove(&repo, &mut hands, count)?;
    assert_eq!(repo.piles()?.piles.len(), sizes.len());
    if let Some(harm) = harm {
        tell(&repo, &source, &[("const", harm)])?;
    }
    Ok(repo)
}

fn two_places(repo: &Repo) -> Result<Vec<Action>> {
    let dir = tempdir()?;
    let copy = duplicate(&repo.root, dir.path())?;
    let plain = pick_two(repo, false)?;
    assert_eq!(pick_two(&copy, true)?, plain);
    assert_eq!(copy.piles()?.chunks, repo.piles()?.chunks);
    Ok(plain)
}

fn pick_two(repo: &Repo, observe: bool) -> Result<Vec<Action>> {
    let mut controller = Controller {
        repo,
        options: Options {
            hunts_per_day: 9,
            ..collecting()
        },
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let mut picked = vec![];
    for asking in [2, 3] {
        controller.options.hunts = Batch::default().dispatch(Places {
            width: 4,
            share: 4,
            elsewhere: 0,
            hunting: picked.iter().filter(|step| **step == Action::Hunt).count(),
            asking,
            turn: None,
        });
        controller.options.flow = observe.then(Default::default);
        let task = controller.pick(&mut held, MODELS)?.context("no work")?;
        if let Some(sample) = controller.options.flow.take() {
            let flow = sample.into_inner().context("missing pick")?;
            let active = flow.counts.iter().map(|pair| pair[1]).sum::<usize>();
            assert_eq!(active, picked.len());
            assert_eq!(flow.counts[0][0], 0);
        }
        let working = repo.working()?;
        let job = working.iter().find(|job| job.id == task.run);
        picked.push(job.context("no step")?.action);
    }
    assert_eq!(held.len(), picked.len());
    Ok(picked)
}

fn review_pressure() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &ordinary()[..2])?;
    commit(&repo, "other.ts", Some(SOURCE))?;
    prove(&repo, &mut Hands::default(), 2)?;
    assert_eq!(first_with(&repo, hunting(0))?, (Repair, 2));
    let checker = Options {
        checks: Some(true),
        can_ask: false,
        ..hunting(0)
    };
    assert_eq!(first_with(&repo, checker)?, (Verify, 2));
    let mut controller = Controller {
        repo: &repo,
        options: Options {
            hunts: Batch::default().dispatch(Places {
                width: 3,
                share: 3,
                asking: 2,
                hunting: 0,
                elsewhere: 0,
                turn: None,
            }),
            checks: Some(false),
            ..hunting(9)
        },
        emit: &mut |_| {},
    };
    controller.options.can_ask = false;
    assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
    controller.options.can_ask = true;
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no review")?;
    assert_eq!(repo.working()?[0].action, Review);
    let done = controller.work(task, &mut Hands::default())?;
    let sql = "SELECT json_array(slot, pool, units) FROM spell WHERE slot >= 4 ORDER BY rowid";
    assert_eq!(repo.read::<[u64; 3]>(sql, [])?, [[4, 1, 1], [5, 0, 1]]);
    let outcome = done.break_value().map(|run| run.outcome);
    assert_eq!(outcome, Some(Outcome::Ready));
    let next = controller.pick(&mut Held::new(), MODELS)?;
    assert!(next.is_some());
    assert_eq!(repo.working()?[0].action, Action::Hunt);
    Ok(())
}

fn places_taken() -> Result<()> {
    for (hunts, hunts_per_day) in [
        (Hunts::Lead, 9),
        (Hunts::Lead, 0),
        (Hunts::Wait, 9),
        (Hunts::Wait, 0),
    ] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..1])?;
        age(&repo, 61)?;
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                hunts,
                pile_clock: symbiote_engine::now_ms,
                ..hunting(hunts_per_day)
            },
            emit: &mut |_| {},
        };
        let task = controller.pick(&mut Held::new(), MODELS)?;
        assert_eq!(task.is_some(), hunts_per_day > 0);
        assert!(repo.working()?.iter().all(|job| job.action == Action::Hunt));
    }
    Ok(())
}

fn fixing() -> Result<()> {
    for (old, new, expired, first_step) in [
        (Severity::Low, Severity::High, false, Prove),
        (Severity::High, Severity::Critical, false, Prove),
        (Severity::High, Severity::High, false, Prove),
        (Severity::Low, Severity::Medium, false, Prove),
        (Severity::High, Severity::High, true, Repair),
        (Severity::High, Severity::Critical, true, Prove),
    ] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", old)])?;
        if expired {
            age(&repo, 5)?;
        }
        tell(&repo, SOURCE, &[("two", new)])?;
        assert_eq!(
            repo.offered(symbiote_engine::now_ms()?)?[0].step,
            first_step
        );
        assert_eq!(
            first_with(&repo, collecting())?.0,
            first_step,
            "{old:?} then {new:?} expired={expired}"
        );
    }
    let dir = tempdir()?;
    let repo = proven(dir.path(), &[("one", Severity::High)])?;
    tell(&repo, SOURCE, &[("two", Severity::Medium)])?;
    let asked = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(asked, [])?, 1);
    let checks = Options {
        can_ask: false,
        checks: Some(true),
        ..collecting()
    };
    assert_eq!(first_with(&repo, checks)?, (Prove, 1));
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    controller.options.pile_clock = symbiote_engine::now_ms;
    controller.options.turn = symbiote_core::schedule::ordinary_turn(7);
    age(&repo, 4)?;
    assert_eq!(
        repo.offered(symbiote_engine::now_ms()?)?[0].step,
        Action::Judge
    );
    let mut held = Held::new();
    for due in [Action::Judge, Repair] {
        let task = controller.pick(&mut held, MODELS)?.context("no work")?;
        let working = repo.working()?;
        let chosen = working.iter().find(|job| job.id == task.run);
        assert_eq!(chosen.map(|job| job.action), Some(due));
        if due == Action::Judge {
            assert!(controller.work(task, &mut Hands::default())?.is_continue());
            held.clear();
        }
    }
    Ok(())
}

fn drained() -> Result<()> {
    assert!(Action::Hunt.uses_finding_place() && Action::Judge.uses_finding_place());
    assert!(!Prove.uses_finding_place() && !Repair.uses_finding_place());
    drained_past(0)?;
    drained_past(1)
}

fn drained_past(out: usize) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    for (title, path) in TITLES.into_iter().zip(["range.ts", "other.ts", "third.ts"]) {
        if path != "range.ts" {
            commit(&repo, path, Some(SOURCE))?;
        }
        search(&repo, SYMBIOTE, path, title)?;
    }
    prove(&repo, &mut Hands::default(), TITLES.len())?;
    let places = Places {
        width: 8,
        share: 8,
        elsewhere: 0,
        hunting: 2,
        asking: 2,
        turn: None,
    };
    let mut controller = Controller {
        repo: &repo,
        options: Options {
            hunts: Batch::default().hunts(places),
            ..hunting(TITLES.len() as u32)
        },
        emit: &mut |_| {},
    };
    let proofs = listed(&repo, Kind::Proof)?.into_iter().take(out);
    let mut held: Held = proofs.filter_map(|row| Some((row.run?, None))).collect();
    assert_eq!(held.len(), out);
    for due in [Action::Hunt, Repair] {
        let task = controller.pick(&mut held, MODELS)?.context("no work")?;
        controller.options.hunts = Hunts::Follow;
        let working = repo.working()?;
        let begun = working.iter().find(|job| job.id == task.run);
        assert_eq!(begun.map(|job| job.action), Some(due), "{out} held");
    }
    Ok(())
}

fn moved_neighbor(source: &Repo, change: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":3}"#)?;
    crate::delivery::preflight(&repo)?;
    let add = || commit(&repo, "new.ts", Some("import { two } from './other'\n"));
    if change == "renew" {
        add()?;
    }
    let apart = change == "delete";
    let mut hands = Hands {
        apart,
        ..Hands::default()
    };
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    let run = controller.round(&mut hands)?.context("no repair")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    let sql = "SELECT json_quote(value) FROM run, json_each(record, '$.companions')
        WHERE record ->> '$.title' = 'two' AND value = 'new.ts'";
    let known = || repo.read::<String>(sql, []).map(|paths| !paths.is_empty());
    assert_eq!(known()?, change == "renew");
    assert_eq!(repo.inspect(id, false)?["changed"][1] == "other.ts", apart);
    match change {
        "renew" => commit(&repo, "new.ts", Some("export const value = 0\n"))?,
        "delete" => commit(&repo, "other.ts", None)?,
        _ => add()?,
    }
    hands.seen.clear();
    let end = rebase::settle(&repo, id, &mut hands)?;
    assert_eq!(end, ("landed".to_owned(), 1));
    assert!(hands.seen.contains(&(Verify, if apart { 1 } else { 2 })));
    assert_eq!(hands.seen.iter().any(|(step, _)| *step == Review), apart);
    assert_eq!(known()?, !apart);
    assert_eq!(repo.inspect(id, false)?["changed"], json!(["range.ts"]));
    Ok(())
}

fn unmatched(repo: &Repo) -> Result<()> {
    let mut controller = Controller {
        repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
    assert!(repo.piles()?.chunks.is_empty());
    assert!(repo.working()?.is_empty());
    Ok(())
}

fn neighbors() -> Result<()> {
    for blocked in [None, Some("range.ts"), Some("other_symbiote.ts")] {
        let lead = blocked.unwrap_or("range.ts");
        let dir = tempdir()?;
        let bugs = [("one", Severity::High), ("two", Severity::Low)];
        let repo = project(dir.path(), SOURCE, &bugs)?;
        commit(&repo, "other.ts", Some(SOURCE))?;
        let sql = "UPDATE line SET body = json_set(body, '$.target',
            iif(words = 'one', ?1, 'other.ts')) WHERE kind = 'bug'";
        assert_eq!(repo.write(sql, [lead])?, 2);
        if blocked.is_some() {
            if lead == "range.ts" {
                let huge = "x".repeat(symbiote_engine::SOURCE_BYTES_MAX + 1);
                commit(&repo, "range.test.ts", Some(&huge))?;
            } else {
                commit(&repo, lead, Some(SOURCE))?;
            }
            hardening::switch_on(&repo)?;
        }
        prove(&repo, &mut Hands::default(), 2)?;
        let piles = repo.piles()?.piles;
        assert_eq!(piles[0].tie, Tie::Folder);
        assert!(piles.iter().all(|pile| pile.rule.is_none()));
        let joins = blocked.is_none();
        if joins {
            let cases = ["renew", "delete", "add"];
            abreast(&cases, |change| moved_neighbor(&repo, change))?;
            for gathered in [false, true] {
                let dir = tempdir()?;
                let copy = duplicate(&repo.root, dir.path())?;
                if gathered {
                    assert_eq!(first(&copy)?, (Repair, 2));
                }
                commit(&copy, "other_symbiote.test.ts", Some("export {}\n"))?;
                if gathered {
                    assert_eq!(first(&copy)?, (Verify, 1));
                } else {
                    unmatched(&copy)?;
                    age(&copy, 5)?;
                    assert_eq!(first_with(&copy, collecting())?, (Repair, 1));
                    assert_eq!(
                        copy.piles()?.chunks.get(&1).map(Vec::as_slice),
                        Some(&[1][..])
                    );
                }
                let bugs = listed(&copy, Kind::Bug)?;
                let head = copy.case_head(bugs[1].id)?;
                let why = head["previous"][0]["reason"].as_str();
                assert_eq!(why, gathered.then_some("rule_or_files_changed"));
            }
        }
        if joins {
            assert_eq!(first(&repo)?, (Repair, 2));
        } else {
            unmatched(&repo)?;
            age(&repo, 5)?;
            assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
            assert_eq!(
                repo.piles()?.chunks.get(&1).map(Vec::as_slice),
                Some(&[1][..])
            );
        }
    }
    Ok(())
}

fn kin() -> Result<()> {
    for (rule_by, second, tie) in [
        (MODELS[0], "far/other.ts", Tie::Rule),
        (MODELS[0], "other.ts", Tie::Rule),
        (SYMBIOTE, "other.ts", Tie::Folder),
        (SYMBIOTE, "range.ts", Tie::File),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), SOURCE, &[])?;
        if second != "range.ts" {
            commit(&repo, second, Some(SOURCE))?;
        }
        for (title, path) in [("one", "range.ts"), ("two", second)] {
            search(&repo, rule_by, path, title)?;
        }
        let mut hands = Hands::default();
        prove(&repo, &mut hands, 1)?;
        let mut controller = Controller {
            repo: &repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        let task = companion(&mut controller, Prove)?;
        let leaves = repo.piles()?.piles[0].leaves_ms;
        assert!(leaves > symbiote_engine::now_ms()?);
        let _ = controller.work(task, &mut hands)?;
        prove(&repo, &mut hands, 2)?;
        let shown = repo.piles()?;
        let found = first(&repo)?;
        assert_eq!(found, (Repair, 2), "a rule by {rule_by}, {second}");
        assert_eq!(shown.piles.len(), 1);
        assert_eq!(shown.piles[0].tie, tie);
        for pile in shown.piles {
            assert_eq!(pile.rule.is_some(), rule_by != SYMBIOTE);
            assert_eq!(pile.why, Why::Early);
            assert!(pile.leaves_ms > symbiote_engine::now_ms()?);
        }
        assert_eq!(shown.stages[&Repair], symbiote_core::Stage::Fix);
        assert!(shown.kept_for_finding < symbiote_engine::places()?);
    }
    Ok(())
}

fn spoken_for() -> Result<()> {
    for (high_first, alone_harm) in [
        (false, Severity::Medium),
        (true, Severity::Medium),
        (false, Severity::High),
        (true, Severity::High),
    ] {
        spoken_for_case(high_first, alone_harm)?;
    }
    Ok(())
}

fn spoken_for_case(high_first: bool, alone_harm: Severity) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    for path in ["far/other.ts", "other.ts", "last.ts"] {
        commit(&repo, path, Some(SOURCE))?;
    }
    let add_high = || {
        tell(
            &repo,
            SOURCE,
            &["three", "const"].map(|title| (title, Severity::High)),
        )
    };
    if high_first {
        add_high()?;
    }
    for (title, path) in [("one", "range.ts"), ("two", "far/other.ts")] {
        search(&repo, MODELS[0], path, title)?;
    }
    if !high_first {
        add_high()?;
    }
    let sql = "UPDATE line SET body = json_set(body, '$.target',
        iif(words = 'three', 'other.ts', 'last.ts'))
        WHERE kind = 'bug' AND words IN ('three', 'const')";
    assert_eq!(repo.write(sql, [])?, 2);
    if alone_harm == Severity::High {
        let mark = "UPDATE line SET body = json_set(body, '$.harm', 'high',
            '$.claim.severity', 'high') WHERE kind = 'bug' AND words = 'two'";
        assert_eq!(repo.write(mark, [])?, 1);
    }
    prove(&repo, &mut Hands::default(), 4)?;
    let old = "UPDATE line SET added_ms = 1 WHERE kind = 'proof' AND parent IN
        (SELECT id FROM line WHERE kind = 'bug' AND words = 'one')";
    assert_eq!(repo.write(old, [])?, 1);
    if alone_harm == Severity::Medium {
        let old_two = "UPDATE line SET added_ms = 1 WHERE kind = 'proof' AND parent IN
            (SELECT id FROM line WHERE kind = 'bug' AND words = 'two')";
        assert_eq!(repo.write(old_two, [])?, 1);
    } else if !high_first {
        let older_three = "UPDATE line SET added_ms = (
                SELECT min(added_ms) - 1000 FROM line
                WHERE kind = 'proof' AND parent IN
                    (SELECT id FROM line WHERE kind = 'bug' AND words = 'two'))
            WHERE kind = 'proof' AND parent IN
                (SELECT id FROM line WHERE kind = 'bug' AND words = 'three')";
        assert_eq!(repo.write(older_three, [])?, 1);
    }
    let piles = repo.piles()?.piles;
    let shown: Vec<_> = piles.iter().map(|p| (p.tie, p.bugs.len())).collect();
    assert_eq!(shown, [(Tie::Folder, 3), (Tie::Alone, 1)]);
    assert_eq!(
        (piles[0].bugs[0].harm, piles[1].bugs[0].harm, piles[1].why),
        (Severity::High, alone_harm, Why::Early)
    );
    let group: Vec<_> = piles[0].bugs.iter().map(|bug| bug.run).collect();
    assert_eq!(first_with(&repo, collecting())?, (Repair, 3));
    let chunks = repo.piles()?.chunks;
    assert_eq!(chunks.get(&group[0]), Some(&group));
    assert!(!chunks[&group[0]].contains(&piles[1].bugs[0].run));
    Ok(())
}

fn clock_after_restart() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &[("one", Severity::High)])?;
    age(&repo, 2)?;
    let before = repo.piles()?.piles[0].leaves_ms;
    repo.recover_workers()?;
    wake(&repo)?;
    let after = repo.piles()?.piles.remove(0);
    assert_eq!((after.why, after.leaves_ms), (Why::Early, before));
    let mut controller = Controller {
        repo: &repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
    age(&repo, 3)?;
    assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
    assert_eq!(left(&repo)?[0].why, Why::Due);
    for harm in [Severity::High, Severity::Medium] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", harm)])?;
        age(&repo, 61)?;
        repo.recover_workers()?;
        wake(&repo)?;
        if harm == Severity::High {
            assert_eq!(repo.piles()?.piles[0].why, Why::Due);
            assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
            assert_eq!(left(&repo)?[0].why, Why::Due);
            continue;
        }
        let mut controller = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        assert!(controller.pick(&mut Held::new(), MODELS)?.is_none());
        assert_eq!(repo.piles()?.piles[0].why, Why::Early);
        tell(&repo, SOURCE, &ordinary()[1..2])?;
        assert_eq!(first(&repo)?, (Prove, 1));
        assert_eq!(first(&repo)?, (Action::Judge, 1));
        let lead = listed(&repo, Kind::Proof)?[0].run.context("missing lead")?;
        let mut held = Held::from([(lead, None)]);
        assert!(controller.pick(&mut held, MODELS)?.is_none());
        assert_eq!(first_with(&repo, collecting())?, (Repair, 2));
        assert_eq!(left(&repo)?[0].why, Why::Due);
    }
    Ok(())
}

fn backfill() -> Result<()> {
    let dir = tempdir()?;
    let titles = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    let repo = project(dir.path(), MANY, &titles.map(|t| (t, Severity::Medium)))?;
    prove(&repo, &mut Hands::default(), titles.len())?;
    let pile = repo.piles()?.piles.remove(0);
    assert_eq!(pile.bugs.len(), 9);
    let second = pile.bugs[1].run;
    let finder = "UPDATE line SET body = json_set(body, '$.finder', ?1)
        WHERE id = ?2 AND kind = 'bug'";
    assert_eq!(repo.write(finder, (MODELS[3], pile.bugs[1].bug))?, 1);
    assert_eq!(repo.write(finder, (MODELS[0], pile.bugs[0].bug))?, 1);
    let mut held = Held::new();
    let mut controller = Controller {
        repo: &repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    let task = controller
        .pick(&mut held, &[MODELS[0], MODELS[3]])?
        .context("missing eight")?;
    let runs = &repo.piles()?.chunks[&task.run];
    assert_eq!(runs.len(), 8);
    assert!(!runs.contains(&second));
    assert!(runs.contains(&pile.bugs[8].run));
    age(&repo, 61)?;
    assert!(controller.pick(&mut held, MODELS)?.is_none());
    Ok(())
}

fn bridge() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), MANY, &[])?;
    commit(&repo, "far/other.ts", Some(MANY))?;
    search(&repo, MODELS[0], "range.ts", "one")?;
    search(&repo, MODELS[0], "far/other.ts", "two")?;
    let others = ["three", "four", "five", "six", "seven", "eight"];
    tell(&repo, MANY, &others.map(|title| (title, Severity::Medium)))?;
    prove(&repo, &mut Hands::default(), 8)?;
    let earlier = "UPDATE line SET added_ms = ?1
        WHERE kind = 'proof' AND words = 'one'";
    assert_eq!(
        repo.write(earlier, [symbiote_engine::now_ms()? - 60_000])?,
        1
    );
    let ask = "UPDATE line SET added_by = 'agent', added_ms = 1
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(ask, [])?, 1);
    let pile = repo.piles()?.piles.remove(0);
    assert_eq!(pile.bugs.len(), 8);
    let expected = pile.bugs.iter().map(|bug| bug.run).collect::<Vec<_>>();
    let mut controller = Controller {
        repo: &repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("bridge")?;
    assert_eq!(task.run, expected[0]);
    let left = left(&repo)?.remove(0);
    assert_eq!(left.why, Why::Full);
    assert!(left.waited.iter().map(|(run, _)| *run).eq(expected));
    Ok(())
}

pub(super) fn member_identity() -> Result<()> {
    assert_eq!(rejoined()?, 2);
    assert_eq!(renumbered()?, 2);
    real::member_identity()
}

fn rejoined() -> Result<usize> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary()[..2])?;
    hardening::switch_on(&repo)?;
    let mut hands = picky(&["two"], 1);
    drive(&repo, &mut hands)?;
    assert_eq!(work_seen(&hands), [round_of(2), round_of(2)].concat());
    assert_eq!(hands.draft_titles, [["one", "two"], ["one", "two"]]);
    assert!(hands.corrections[0].is_none());
    let told = hands.corrections[1]
        .as_ref()
        .context("missing parted correction")?;
    assert_eq!(told["prior"]["repaired"], json!(["one", "two"]));
    let error = told["patch_error"]
        .as_str()
        .context("missing parted error")?;
    assert!(error.contains("prior.repaired"), "{error}");
    assert!(!error.contains("->"), "{error}");
    assert!(!told.to_string().contains("are out"), "{told}");
    all_landed(&repo)?;
    Ok(hands.drafts)
}

fn renumbered() -> Result<usize> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    let quote = "Each number is ten.";
    real::under_rule(&repo)?;
    let by = "UPDATE line SET added_by=?1 WHERE words=?2";
    assert_eq!(repo.write(by, (MODELS[0], quote))?, 2);
    tell(&repo, SOURCE, &ordinary())?;
    let attach = "UPDATE line SET parent=(SELECT id FROM line WHERE kind='files' AND words=?1)
        WHERE kind='bug' AND words='two'";
    assert_eq!(repo.write(attach, [quote])?, 1);
    prove(&repo, &mut Hands::default(), 3)?;
    let mut hands = Hands {
        fails_first: true,
        ..Hands::default()
    };
    let mut declined = false;
    drive_with(&repo, &mut hands, |hands| {
        if !declined && hands.seen.last() == Some(&(Verify, 3)) {
            let sql = "UPDATE line SET outcome='declined' WHERE kind='invariant' AND words=?1";
            assert_eq!(repo.write(sql, [quote])?, 1);
            declined = true;
        }
        Ok(())
    })?;
    assert!(declined);
    assert_eq!(
        work_seen(&hands),
        [vec![(Repair, 3), (Verify, 3)], round_of(2)].concat()
    );
    assert_eq!(
        hands.draft_titles,
        [vec!["one", "two", "three"], vec!["one", "three"]]
    );
    assert!(hands.corrections[0].is_none());
    let told = hands.corrections[1]
        .as_ref()
        .context("missing retry correction")?;
    assert_eq!(told["prior"]["repaired"], json!(["one", "two", "three"]));
    assert!(!told.to_string().contains("are out"), "{told}");
    for bug in listed(&repo, Kind::Bug)? {
        assert_eq!(bug.outcome == Some(Outcome::Landed), bug.words != "two");
    }
    Ok(hands.drafts)
}
