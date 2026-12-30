mod real;

use super::intent::{commit, cut_off, listed, revive};
use super::rebase::duplicate;
use super::*;
use crate::fuse::{self, SAVES_MAX};
use symbiote_core::pile::{Left, Part, Pile, Tie, Why};
use symbiote_core::schedule::{Batch, Places};
use symbiote_core::{Edit, FileEdit, Observation, REPLAYS, Severity, model_family};
use symbiote_engine::line::{Files, Place};
use symbiote_engine::{Check, Meter, Shown, Task};
use symbiote_providers::catalog::MODELS;

const SOURCE: &str = "export const one = 1\nexport const two = 2\nexport const three = 3\n";
const TITLES: [&str; 3] = ["one", "two", "three"];
const WHY: &str = "It still happens with a second limit.";
const DRAFT_NANO_USD: u64 = 90;
const DRAFT_MS: u64 = 12;
const OUTPUT_TOKENS: u32 = 5;

use Action::{Prove, Repair, Review, Verify};

type Seen = Vec<(Action, usize)>;

#[derive(Default)]
struct Hands {
    refuses: Vec<&'static str>,
    refusals: usize,
    unreal: Option<Reply>,
    is_tangled: bool,
    replaces_file: bool,
    is_red: bool,
    fails_first: bool,
    draft_nano_usd: Option<u64>,
    never_fits: bool,
    is_mended: bool,
    is_split: bool,
    is_hard: bool,
    proves_again: bool,
    seen: Seen,
    drafts: usize,
    judged: usize,
    told: Vec<Value>,
    shown: Vec<Vec<String>>,
    rejects: bool,
}

pub(super) fn replay() -> Result<()> {
    if let Some(root) = std::env::var_os("SYMBIOTE_SPLIT_FIXTURE") {
        let dir = tempdir()?;
        let repo = duplicate(Path::new(&root), dir.path())?;
        let run = repo.deliveries()?[0].run.context("missing run")?;
        let before = repo.inspect(run, false)?;
        let mut host = rebase::MemHost::at(repo.base()?.head);
        let retry = repo.accept(run, || Ok(&mut host)).unwrap_err();
        assert!(retry.to_string().contains("moved again"), "{retry:#}");
        assert_eq!(repo.inspect(run, false)?, before);
        let next = repo.base()?.head;
        let mut host = rebase::MemHost::at(next.clone());
        repo.accept(run, || Ok(&mut host))?;
        assert_eq!(repo.inspect(run, false)?["run"]["base"]["head"], next);
        return Ok(());
    }
    parts(&[
        together,
        || one_refused("one"),
        || one_refused("two"),
        || one_refused("three"),
        || moved_after_refusal("range.ts"),
        || moved_after_refusal("other.ts"),
        older_companion,
        changed_during_diff,
        red_without,
        removed_twice,
        read_before,
        verified_before,
        inseparable,
        all_refused,
        unreal,
        spent,
        spent_together,
        each_spent,
        asked_only,
        kept_case,
        critical_alone,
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
        drained,
        clock_after_restart,
        real::replay,
    ])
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

fn votes() -> Meter {
    let calls = voters().map(|model| Meter {
        model: Some(model.into()),
        reason: Some("approved".into()),
        ..Meter::default()
    });
    assert_eq!(calls.len(), 2);
    Meter {
        model: calls[0].model.clone(),
        reason: Some("supported".into()),
        calls: calls.into(),
        ..Meter::default()
    }
}

impl Hands {
    fn noted(&self, title: &str, told: Option<&Value>) -> Result<()> {
        let told = told.context("lost the objection")?;
        let own = told["earlier_failures"].as_array().context("no case")?;
        let last = own.last().context("no entry")?;
        let [test, patch] = ["tests", "patch"].map(|key| last[key].to_string());
        assert!(self.is_hard || told["review_summary"] == json!([WHY]));
        assert!(test.contains(&format!("{title} in draft")), "{told}");
        assert!(!test.contains(','), "another bug's test: {told}");
        if self.is_tangled {
            assert!(told["prior"].is_null(), "begins with another bug's edits");
            let is_there = |title| patch.contains(&format!("-export const {title}"));
            assert!(["one", "two"].into_iter().all(is_there), "{told}");
        }
        Ok(())
    }

    fn draft(&mut self, titles: &[String], source: &str, sheet: &mut Sheet) -> Result<Reply> {
        self.drafts += 1;
        std::thread::sleep(std::time::Duration::from_millis(DRAFT_MS));
        let is_noted = titles.len() == 1 && self.refuses.contains(&&*titles[0]);
        if is_noted && self.refusals > 0 && self.seen.len() > 1 {
            self.noted(&titles[0], sheet.correction.as_ref())?;
        }
        let reviewed = self.seen.iter().any(|(step, _)| *step == Review);
        if self.is_tangled && reviewed && !is_noted {
            let correction = sheet.correction.as_ref().context("missing cut")?;
            let parts = &correction["prior"]["replace_patch"]["parts"];
            let parts = parts.as_array().context("missing prior parts")?;
            let why = correction["patch_error"].as_str().context("missing map")?;
            let prior = |title: &str| parts.iter().position(|part| part["test"] == title);
            let gone = prior(self.refuses[0]).context("no refused test")?;
            assert!(why.contains(&format!("Prior bugs [{gone}] are out")));
            assert!(why.contains("Remove only their exclusive changes and tests"));
            for (now, title) in titles.iter().enumerate() {
                let old = prior(title).context("lost a test")?;
                assert!(why.contains(&format!("{now} -> {old}")), "{why}");
            }
        }
        let told = sheet.correction.as_ref();
        self.told
            .extend(told.map(|told| told["earlier_failures"].clone()));
        let edit = |title: &String| {
            Ok::<_, anyhow::Error>(FileEdit {
                path: "range.ts".into(),
                before: if self.replaces_file {
                    source.into()
                } else {
                    line(source, title)?
                },
                after: format!("export const {title} = {}0\n", self.drafts),
            })
        };
        let mut edits = titles.iter().map(edit).collect::<Result<Vec<_>>>()?;
        if self.is_tangled && titles.len() > 1 && !reviewed {
            let join = |part: fn(&FileEdit) -> &str| edits.iter().map(part).collect::<String>();
            edits = vec![FileEdit {
                path: "range.ts".into(),
                before: join(|edit| &edit.before),
                after: join(|edit| &edit.after),
            }];
        }
        let test = |nr: usize| self.is_tangled.then(|| titles[nr].clone());
        let parts = (0..titles.len()).map(|nr| Part {
            pieces: vec![nr.min(edits.len() - 1)],
            test: test(nr),
            invariant: None,
        });
        let parts: Vec<_> = parts.collect();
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

    fn review(&mut self, step: &Step, titles: &[String], sheet: &mut Sheet) -> Reply {
        self.shown.push(std::mem::take(&mut sheet.tests));
        assert!(sheet.correction.is_none(), "an opinion for a reviewer");
        sheet.meter = votes();
        for (call, cost) in sheet.meter.calls.iter_mut().zip([10, 11]) {
            call.estimated_nano_usd = Some(cost);
            call.severity = Some(Severity::Low);
            let grades = [Severity::High, Severity::Critical];
            let runs = step.rest().iter().map(|one| one.run);
            call.member_severities = runs.zip(grades).collect();
        }
        assert!(!sheet.exclude_models.is_empty(), "the writer may review");
        let is_out = |title: &String| self.refuses.contains(&&**title);
        let refused = titles.iter().enumerate().filter(|(_, title)| is_out(title));
        let refused: Vec<_> = refused.map(|(nr, _)| nr).collect();
        if refused.is_empty() || self.refusals == 0 || titles.len() == 1 && !self.is_hard {
            return Reply::Review(true);
        }
        self.refusals -= 1;
        for nr in &refused {
            let test = format!("{} in draft {}", titles[*nr], self.drafts);
            let shown = Shown {
                tests: vec![test],
                ..Shown::default()
            };
            sheet.shown.insert(*nr, shown);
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
            sheet.correction = Some(json!({"review_summary":[WHY]}));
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
        self.seen.push((action, titles.len()));
        let wrong = SOURCE.lines().map(|line| format!("{line}\n"));
        let is_wrong = wrong.into_iter().any(|line| {
            line.contains(&format!(" {} ", titles[0])) && snapshot.source.contains(&line)
        });
        Ok(match step {
            Step::Prove(_) if !is_wrong => Reply::Prove([const { Observation::Pass }; REPLAYS]),
            Step::Prove(claim) => Reply::Prove(std::array::from_fn(|_| {
                Observation::Assertion(claim.title.clone())
            })),
            Step::Judge(_) => {
                self.judged += 1;
                sheet.meter = votes();
                Reply::Judge(!self.rejects)
            }
            Step::Repair(_) => self.draft(&titles, &snapshot.source, sheet)?,
            Step::Verify(_) => {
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
    assert!(bugs.len() <= TITLES.len());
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
    mut before: impl FnMut(&W) -> Result<()>,
) -> Result<()> {
    let mut held = Held::new();
    let mut controller = Controller {
        repo,
        options: hunting(0),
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
        let old = line(SOURCE, &bug.words)?;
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
        GROUP BY run ORDER BY run";
    let costs = repo.read::<u64>(sql, [])?;
    assert!(!costs.is_empty());
    assert!(costs.iter().all(|cost| *cost > 0));
    Ok(costs)
}

fn together() -> Result<()> {
    let ways = (1..=TITLES.len()).flat_map(|count| [(count, false), (count, true)]);
    for (count, is_tangled) in ways {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..count])?;
        let mut hands = Hands {
            is_tangled,
            ..Hands::default()
        };
        drive(&repo, &mut hands)?;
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
        GROUP BY run.id ORDER BY run.id";
    let told = repo.read::<(String, u64)>(sql, [])?;
    assert!(!told.is_empty());
    Ok(told)
}

fn one_refused(title: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = picky(&[title], usize::MAX);
    drive(&repo, &mut hands)?;
    let due = [round_of(3), vec![(Verify, 2), (Review, 2)], round_of(1)].concat();
    assert_eq!(work_seen(&hands), due, "{title}");
    all_landed(&repo)?;
    paid(&repo, &hands)?;
    let refused = TITLES.map(|own| (own.to_owned(), u64::from(own == title)));
    assert_eq!(rejections(&repo)?, refused);
    let part = DRAFT_NANO_USD / 3;
    let alone = |own| part + u64::from(own == title) * DRAFT_NANO_USD;
    assert_eq!(costs(&repo)?, TITLES.map(alone), "unequal parts");
    let first = "SELECT json_group_array(record ->> '$.meter.calls[0].severity'
        ORDER BY nr) -> 0 FROM stage WHERE record ->> '$.action' = 'review'
        GROUP BY run ORDER BY run";
    let grades = repo.read::<Severity>(first, [])?;
    assert_eq!(grades, [Severity::Low, Severity::High, Severity::Critical]);
    let left = left(&repo)?;
    assert_eq!((left.len(), left[0].why), (1, Why::Full), "{title}");
    let runs: Vec<_> = left[0].waited.iter().map(|(run, _)| *run).collect();
    let all: Vec<_> = listed(&repo, Kind::Bug)?
        .iter()
        .filter_map(|bug| bug.run)
        .collect();
    assert_eq!(runs, all, "who left with {title}");
    let commits = repo.git(&["rev-list", "--count", "HEAD"])?;
    assert_eq!(commits, "3", "not two in one change");
    Ok(())
}

fn as_before(repo: &Repo) -> Result<bool> {
    use sha2::{Digest, Sha256};
    let own = "SELECT json_array(run.id, max(stage.nr)) FROM run JOIN stage ON stage.run = run.id
            AND stage.record ->> '$.action' = 'review'
        WHERE run.record ->> '$.outcome' = 'ready' GROUP BY run.id HAVING count(*) = 2";
    let Some((run, nr)) = repo.read::<(u64, u64)>(own, [])?.pop() else {
        return Ok(false);
    };
    let gone = "DELETE FROM stage WHERE run = ?1 AND nr = ?2";
    assert_eq!(repo.write(gone, [run, nr])?, 1);
    let later = "UPDATE stage SET nr = nr - 1 WHERE run = ?1 AND nr > ?2";
    assert_eq!(repo.write(later, [run, nr])?, 1);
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
    all_landed(&repo)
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
    all_landed(&repo)
}

fn red_without() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary())?;
    let mut hands = Hands {
        is_red: true,
        ..picky(&["one"], usize::MAX)
    };
    drive(&repo, &mut hands)?;
    let due = [round_of(3), vec![(Verify, 2)], round_of(1), round_of(2)].concat();
    assert_eq!(work_seen(&hands), due);
    let part = DRAFT_NANO_USD / 3;
    let pair = part + DRAFT_NANO_USD / 2;
    assert_eq!(costs(&repo)?, [part + DRAFT_NANO_USD, pair, pair]);
    all_landed(&repo)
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
    let due = [round_of(3), vec![(Verify, 2), (Review, 2)], round_of(1)].concat();
    assert_eq!(work_seen(&hands), due, "{path} moved after the review");
    all_landed(&repo)
}

fn older_companion() -> Result<()> {
    for is_older in [true, false] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("two", Severity::Medium)])?;
        if is_older {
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

fn changed_during_diff() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), SOURCE, &[])?;
    search(&repo, MODELS[0], "range.ts", "two")?;
    prove(&repo, &mut Hands::default(), 1)?;
    commit(&repo, "other.ts", Some("export const other = 1\n"))?;
    let middle = repo.base()?.head;
    commit(&repo, "other.ts", Some(SOURCE))?;
    tell(&repo, SOURCE, &[("one", Severity::High)])?;
    let mut held = prove(&repo, &mut Hands::default(), 2)?;
    search(&repo, MODELS[0], "other.ts", "three")?;
    prove(&repo, &mut Hands::default(), 3)?;
    let rows = &repo.piles()?.piles[0].bugs;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].rule, None);
    assert!(rows[1].rule.is_some() && rows[1].rule == rows[2].rule);
    let (ready, coming) = rows.split_at(2);
    assert!(ready.iter().all(|row| row.waits(ready, coming, 4)));
    assert!(Pile::all(ready.to_vec(), coming, 4)[0].leaves_ms > 4);
    for lead in 0..rows.len() {
        let mut ready = rows.clone();
        ready[lead].since_ms = 0;
        let shown = Pile::all(ready, &[], 4);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].rule, rows[1].rule);
    }
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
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
        assert_eq!(picked?.context("no repair")?.run, 2);
        assert_eq!(left(&repo)?[0].waited.len(), 1, "kept a disconnected bug");
        Ok(())
    })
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
    let due = [round_of(3), vec![(Verify, 2), (Verify, 1), (Review, 1)]].concat();
    let seen = work_seen(&hands);
    assert!(seen.starts_with(&due), "landed unread: {seen:?}");
    Ok(())
}

fn inseparable() -> Result<()> {
    let refused = [(2, "one"), (2, "two"), (3, "one"), (3, "two")];
    let ways = refused
        .into_iter()
        .flat_map(|own| [(own, false), (own, true)]);
    for ((count, out), fails_first) in ways {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..count])?;
        let mut hands = Hands {
            is_tangled: true,
            fails_first,
            ..picky(&[out], usize::MAX)
        };
        drive(&repo, &mut hands)?;
        let failed = [(Repair, count), (Verify, count)];
        let failed = failed.into_iter().filter(|_| fails_first).collect();
        let first = [failed, round_of(count)].concat();
        let seen = work_seen(&hands);
        let rest = seen.strip_prefix(&first[..]).context("wrong first round")?;
        let due = [1, count - 1].map(|n| [round_of(n), round_of(count - n)].concat());
        assert!(due.iter().any(|order| order == rest), "{seen:?}");
        all_landed(&repo)?;
        let told = rejections(&repo)?;
        for kept in TITLES[..count].iter().filter(|title| **title != out) {
            assert!(told.contains(&((*kept).into(), 0)), "blamed {kept} as well");
        }
        assert!(told.contains(&(out.into(), 1)));
    }
    Ok(())
}

fn all_refused() -> Result<()> {
    for is_split in [false, true] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..2])?;
        let mut hands = Hands {
            is_split,
            ..picky(&TITLES, 1)
        };
        drive(&repo, &mut hands)?;
        let due = [round_of(2), round_of(1), round_of(1)].concat();
        assert_eq!(work_seen(&hands), due, "piled twice");
        all_landed(&repo)?;
        paid(&repo, &hands)?;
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
                left => vec![(Verify, left), (Review, left)],
            };
            assert_eq!(work_seen(&hands), [round_of(3), left].concat());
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
    let due = [round_of(2), round_of(1), round_of(1)].concat();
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
    assert_eq!(lists.count(), 2);
    paid(&repo, &hands)?;
    let due = [DRAFT_NANO_USD; 2];
    assert_eq!(
        costs(&repo)?[..2],
        due,
        "a shared draft counted for one bug"
    );
    let is_own = |told: &Value| {
        let two = told.as_array().into_iter().flatten().take(2);
        let mut two = two.map(|one| one["patch"].to_string());
        let mut is_two = || {
            let patch = two.next().unwrap_or_default();
            patch.contains("-export const two") && !patch.contains("const one")
        };
        is_two() && is_two()
    };
    assert!(
        hands.told.iter().any(is_own),
        "lost the list's drafts: {:?}",
        hands.told
    );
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
            false => round_of(1),
        };
        let due = [failed, round_of(2), vec![(Verify, 1), (Review, 1)], more].concat();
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

fn asked_only() -> Result<()> {
    for (is_over, due) in [(true, 2), (false, 3)] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary())?;
        let asked = "UPDATE line SET added_by = 'agent'
            WHERE kind = 'bug' AND words IN ('one', 'three')";
        assert_eq!(repo.write(asked, [])?, 2);
        let options = Options {
            only_requested: is_over,
            ..hunting(0)
        };
        assert_eq!(first_with(&repo, options)?, (Repair, due), "{is_over}");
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
        let repo = proven(dir.path(), &[("one", Severity::High)])?;
        let mut hands = Hands {
            is_hard: true,
            ..picky(&["one"], 5)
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
            if hands.drafts == 2 && !std::mem::replace(&mut was_older, true) {
                assert!(repo.write(plain, [json!([WHY]).to_string()])? > 0);
            }
            Ok(())
        })?;
        assert!(was_older);
        let runs = repo.read::<u64>("SELECT json_quote(id) FROM run", [])?;
        assert_eq!((runs.len(), hands.drafts), (2, 6), "not a second round");
        assert_eq!(hands.shown.len(), hands.drafts);
        for (told, at) in hands.told.iter().zip(1..) {
            let first = if is_older && at > 1 { 2 } else { 1 };
            let own = (first..=at).map(|nr| format!("one in draft {nr}"));
            let tests = told.as_array().context("no case")?.iter();
            let tests = tests.filter_map(|one| one["tests"][0].as_str());
            let own = Vec::from_iter(own);
            assert_eq!(Vec::from_iter(tests), own, "after {at}");
            let own = if is_older && at == 1 { &[] } else { &own[..] };
            assert_eq!(hands.shown[at], own, "a reviewer after {at}");
        }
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

fn critical_alone() -> Result<()> {
    let dir = tempdir()?;
    let bugs = [("one", Severity::Medium), ("two", Severity::Critical)];
    let repo = proven(dir.path(), &bugs)?;
    let mut hands = Hands::default();
    drive(&repo, &mut hands)?;
    assert_eq!(work_seen(&hands), [round_of(1), round_of(1)].concat());
    assert_eq!(hands.judged, 0, "judged again after main moved");
    let proofs = hands.seen.iter().filter(|(action, _)| *action == Prove);
    assert_eq!(proofs.count(), 1, "wrote on an old proof");
    let ends = "SELECT json_array(record ->> '$.title', record ->> '$.outcome') FROM run
        ORDER BY written DESC LIMIT 1";
    let ends = repo.read::<(String, String)>(ends, [])?;
    assert_eq!(ends, [("one".into(), "landed".into())], "critical waited");
    all_landed(&repo)
}

fn by_severity() -> Result<()> {
    use Severity::{High, Low};
    use symbiote_core::schedule::ordinary_turn;
    for (starts, first) in [(0, "two"), (7, "one")] {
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
        let next = offered[usize::from(starts == 7)];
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
    let repo = proven(dir.path(), &[("one", Severity::Medium)])?;
    assert_eq!(first_with(&repo, hunting(0))?, (Repair, 1));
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
    assert_eq!(hands.seen, [(Verify, 1)]);
    tell(&repo, SOURCE, &[("two", Severity::Medium)])?;
    prove(&repo, &mut hands, 2)?;
    let older = "UPDATE line SET added_ms = 1 WHERE words = 'two' AND kind IN ('bug','proof')";
    assert_eq!(repo.write(older, [])?, 2);
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no fix")?;
    assert_eq!(repo.working()?[0].action, Repair);
    assert_eq!(
        repo.inspect(task.run, false)?["title"],
        "one",
        "lost the draft"
    );
    Ok(())
}

fn beside() -> Result<()> {
    use symbiote_core::pile::FIXES_PER_FILE_MAX;
    let dir = tempdir()?;
    let bugs = TITLES.map(|title| (title, Severity::Critical));
    let repo = project(dir.path(), SOURCE, &bugs)?;
    tell(&repo, SOURCE, &[("const", Severity::Critical)])?;
    prove(&repo, &mut Hands::default(), bugs.len() + 1)?;
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    controller.options = hunting(0);
    let mut held = Held::new();
    let mut started = vec![];
    for _ in 0..FIXES_PER_FILE_MAX {
        let task = controller
            .pick(&mut held, MODELS)?
            .context("a free writer")?;
        started.push(task.run);
    }
    assert_eq!(repo.working()?.len(), FIXES_PER_FILE_MAX);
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
    commit(&repo, "range.ts", Some(&long))?;
    tell(&repo, &long, &[("one", Severity::High)])?;
    prove(&repo, &mut Hands::default(), 1)?;
    let mut hands = Hands {
        replaces_file: true,
        is_hard: true,
        ..picky(&["one"], 2)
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
    assert_eq!(work_seen(&hands), round_of(1), "wrote for a gone bug");
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs[1].outcome, Some(Outcome::Landed));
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
        let first = drive(&repo, &mut hands);
        assert_eq!(first.is_err(), saves < SAVES_MAX, "cut after {saves}");
        let left = fuse::left(&repo.store())?;
        if first.is_err() {
            revive(&repo)?;
            wake(&repo)?;
            drive(&repo, &mut hands).with_context(|| format!("after {saves}"))?;
        }
        all_landed(&repo).with_context(|| format!("cut after {saves}"))?;
        Ok(SAVES_MAX - left)
    };
    let saves = play(SAVES_MAX)?;
    assert!((1..SAVES_MAX).contains(&saves));
    let cuts: Vec<_> = (0..saves).collect();
    abreast(&cuts, |&nr| play(nr)).map(drop)
}

fn first(repo: &Repo) -> Result<(Action, usize)> {
    let options = Options {
        waits: true,
        ..hunting(0)
    };
    first_with(repo, options)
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
    assert!(left.iter().all(|left| left.waited.len() <= TITLES.len()));
    Ok(left)
}

fn clock() -> Result<()> {
    use Severity::{Critical, High, Low, Medium};
    for (harm, count, why) in [
        (Low, 1, Why::Early),
        (Medium, 2, Why::Early),
        (High, 2, Why::Early),
        (Medium, 3, Why::Full),
        (Critical, 2, Why::Urgent),
    ] {
        let dir = tempdir()?;
        let bugs = TITLES.map(|title| (title, harm));
        let repo = proven(dir.path(), &bugs[..count])?;
        tell(&repo, SOURCE, &[("const", Medium)])?;
        let size = if harm == Critical { 1 } else { count };
        assert_eq!(first(&repo)?, (Repair, size), "{count} {harm:?}");
        let left = left(&repo)?;
        assert_eq!((left[0].waited.len(), left[0].why), (size, why));
    }
    for count in 1..TITLES.len() {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..count])?;
        let asked = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'one'";
        assert_eq!(repo.write(asked, [])?, 1);
        tell(&repo, SOURCE, &[("const", Medium)])?;
        assert_eq!(first(&repo)?, (Repair, count), "a reported bug waited");
        assert_eq!(left(&repo)?[0].why, Why::Asked);
    }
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
    use Severity::{Critical, High, Low, Medium};
    for (harm, minutes, why) in [
        (Low, 59, Why::Early),
        (Medium, 60, Why::Due),
        (High, 29, Why::Early),
        (High, 30, Why::Due),
        (Critical, 1, Why::Urgent),
    ] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", harm)])?;
        age(&repo, minutes)?;
        tell(&repo, SOURCE, &[("two", Medium)])?;
        let mut controller = Controller {
            repo: &repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        let mut hands = Hands::default();
        for step in [Prove, Action::Judge] {
            let task = companion(&mut controller, step)?;
            let shown = repo.piles()?.piles;
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].bugs.len(), 1);
            assert_eq!(shown[0].why, why);
            if why != Why::Early {
                assert_eq!(first(&repo)?, (Repair, 1));
                let left = left(&repo)?;
                assert_eq!(left[0].why, why);
                assert!(left[0].waited[0].1 >= minutes * 60_000);
                break;
            }
            let bug = &shown[0].bugs[0];
            assert_eq!(shown[0].leaves_ms, bug.since_ms + harm.wait_ms());
            controller.options.waits = true;
            let next = controller.pick(&mut Held::new(), MODELS)?;
            assert!(next.is_none(), "started a writer during {step:?}");
            let task_run = task.run;
            let _ = controller.work(task, &mut hands)?;
            if step == Prove {
                assert!(repo.working()?.is_empty());
                assert_eq!(repo.piles()?.piles[0].leaves_ms, shown[0].leaves_ms);
                let mut held = Held::from([(task_run, None)]);
                assert!(controller.pick(&mut held, MODELS)?.is_none());
                let defer = "UPDATE line SET after_ms = ?1 WHERE kind = 'proof' AND run = ?2";
                assert_eq!(repo.write(defer, (i64::MAX, task_run))?, 1);
                assert!(repo.piles()?.piles[0].leaves_ms <= symbiote_engine::now_ms()?);
                assert_eq!(repo.write(defer, (0, task_run))?, 1);
            }
        }
        if why == Why::Early {
            assert_eq!(hands.judged, 1);
            assert_eq!(first(&repo)?, (Repair, 2));
        }
    }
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

fn places_taken() -> Result<()> {
    for (hunts, hunts_per_day, due) in [
        (Hunts::Lead(2), 9, Action::Hunt),
        (Hunts::Lead(2), 0, Repair),
        (Hunts::Wait, 9, Repair),
        (Hunts::Wait, 0, Repair),
    ] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &ordinary()[..1])?;
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                waits: true,
                hunts,
                ..hunting(hunts_per_day)
            },
            emit: &mut |_| {},
        };
        let task = controller.pick(&mut Held::new(), MODELS)?;
        assert!(task.is_some(), "an empty place");
        assert_eq!(repo.working()?[0].action, due, "of {hunts_per_day} hunts");
    }
    Ok(())
}

fn fixing() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &[("one", Severity::High)])?;
    tell(&repo, SOURCE, &[("two", Severity::Medium)])?;
    let asked = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(asked, [])?, 1);
    assert_eq!(first(&repo)?, (Prove, 1));
    let mut emit = |_| {};
    let mut controller = super::intent::controller(&repo, &mut emit);
    controller.options.waits = true;
    controller.options.turn = symbiote_core::schedule::ordinary_turn(7);
    age(&repo, 31)?;
    assert_eq!(
        repo.offered(symbiote_engine::now_ms()?)?[0].step,
        Action::Judge
    );
    let mut held = Held::new();
    for due in [Repair, Action::Judge] {
        let task = controller.pick(&mut held, MODELS)?.context("no work")?;
        let working = repo.working()?;
        let chosen = working.iter().find(|job| job.id == task.run);
        assert_eq!(chosen.map(|job| job.action), Some(due));
    }
    Ok(())
}

fn drained() -> Result<()> {
    drained_past(0, &[Repair, Repair, Action::Hunt])?;
    drained_past(1, &[Repair, Action::Hunt])
}

fn drained_past(out: usize, order: &[Action]) -> Result<()> {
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
    for due in order {
        let task = controller.pick(&mut held, MODELS)?.context("no work")?;
        let working = repo.working()?;
        let begun = working.iter().find(|job| job.id == task.run);
        assert_eq!(begun.map(|job| job.action), Some(*due), "{out} held");
    }
    Ok(())
}

fn kin() -> Result<()> {
    for (rule_by, second, due) in [
        (MODELS[0], "other.ts", 2),
        (SYMBIOTE, "other.ts", 1),
        (SYMBIOTE, "range.ts", 2),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), SOURCE, &[])?;
        commit(&repo, "other.ts", Some(SOURCE))?;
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
        assert_eq!(leaves > symbiote_engine::now_ms()?, due == 2);
        let _ = controller.work(task, &mut hands)?;
        prove(&repo, &mut hands, 2)?;
        let shown = repo.piles()?;
        let found = first(&repo)?;
        assert_eq!(found, (Repair, due), "a rule by {rule_by}, {second}");
        let bugs = shown.piles.iter().map(|pile| (pile.tie, pile.bugs.len()));
        let tie = match (due, second) {
            (1, _) => Tie::Alone,
            (_, "range.ts") => Tie::File,
            _ => Tie::Rule,
        };
        assert_eq!(bugs.collect::<Vec<_>>(), vec![(tie, due); 3 - due]);
        for pile in shown.piles {
            assert_eq!(pile.rule.is_some(), rule_by != SYMBIOTE);
            assert_eq!(pile.why, Why::Early);
            assert!(pile.leaves_ms <= symbiote_engine::now_ms()?);
        }
        assert_eq!(shown.stages[&Repair], symbiote_core::Stage::Fix);
        assert!(shown.kept_for_finding < symbiote_engine::places()?);
    }
    Ok(())
}

fn clock_after_restart() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &ordinary()[..1])?;
    age(&repo, 61)?;
    let moved = SOURCE.replace("three = 3", "three = 7");
    commit(&repo, "range.ts", Some(&moved))?;
    let mut hands = Hands::default();
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let task = controller.pick(&mut Held::new(), MODELS)?;
    let ended = controller.work(task.context("no work")?, &mut hands)?;
    let ControlFlow::Break(ended) = ended else {
        bail!("wrote on an old proof")
    };
    assert_eq!(ended.outcome, Outcome::Stale);
    prove(&repo, &mut Hands::default(), 1)?;
    repo.recover_workers()?;
    wake(&repo)?;
    tell(&repo, SOURCE, &ordinary()[1..2])?;
    assert_eq!(first(&repo)?, (Repair, 1));
    assert_eq!(left(&repo)?[0].why, Why::Due, "the wait began again");
    Ok(())
}
