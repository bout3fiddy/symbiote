use super::*;
use symbiote_providers::{catalog::QWEN, sandbox::Unavailable};

pub(super) const FAR: &str = "import { late } from \"./other\"\n\
    export const one = 1 + late.one\n\
    export const a = 0\nexport const b = 0\nexport const c = 0\nexport const d = 0\n\
    export const e = 0\nexport const f = 0\nexport const g = 0\nexport const h = 0\n\
    export const two = 2 + late.two\n\
    export const i = 0\nexport const j = 0\nexport const k = 0\nexport const l = 0\n\
    export const m = 0\nexport const n = 0\nexport const o = 0\nexport const p = 0\n\
    export const three = 3\n";
const OLD: &str = "See other.ts:1. other/range.ts:20 is unrelated. range.ts:19,21 are nearby. \
    Values in range.ts fall short. range.ts:2 starts too low. \
    In .\\range.ts (lines 10-11) the value falls short.";
const NEW: &str = "range.ts reaches ten. range.ts:6 reaches ten. range.ts:15 now adds nine. \
    Strange.ts:24 is unrelated.";
const DUE: usize = 10;
const MENDED: &str = "export const three = 9 + 1";
const ROUNDS_MAX: usize = 3;
const MIXED_PREFIX: &str = "Repair every bug in evidence.bugs. Each request below speaks only \
    for the bugs its bugs field names, even where it says this work is about one bug or one \
    invariant. A bug that no request names rests on its own claim.\n\n";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quirk {
    Kept,
    Shared,
    Changing,
    Misnumbered,
    Unfixed(&'static str),
    Wrong(&'static str),
    Worse(Option<&'static str>),
    Open(&'static str),
    Cut,
    Breaks,
}

use Quirk::{Breaks, Cut, Misnumbered, Open, Unfixed, Worse, Wrong};

#[derive(Default)]
struct Voice {
    quirks: Vec<(usize, Quirk)>,
    is_cached: bool,
    ran_neighbor: bool,
    drafted: Vec<usize>,
    votes: Vec<(bool, usize)>,
    reviewed: Vec<String>,
    cases: Vec<Value>,
    prompts: Vec<(String, Value)>,
}

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), FAR, &[])?;
    commit(&repo, "other.ts", Some(&late(None)))?;
    takeover(&repo, false)?;
    takeover(&repo, true)?;
    unseen(&repo)?;
    isolated(&repo)?;
    let ways = [
        "same", "changed", "early", "local", "remote", "promoted", "before", "pending",
    ];
    abreast(&ways, |way| {
        apart(&repo, way).with_context(|| format!("listed bug: {way}"))
    })?;
    abreast(&[true, false], |is_alone| {
        let told = earlier(&repo, *is_alone);
        told.with_context(|| format!("an earlier repair in a listed file, alone: {is_alone}"))
    })?;
    for shift in 1..TITLES.len() {
        let dir = tempdir()?;
        let copy = duplicate(&repo.root, dir.path())?;
        let mut order = ordinary();
        order.rotate_left(shift);
        tell(&copy, FAR, &order)?;
        prove(&copy, &mut team(vec![])?, order.len())?;
        let (run, _) = ready(&copy, vec![], &[order.len()])?;
        let proof = &copy.inspect(run, true)?["evidence"]["candidate"]["proof"];
        assert_eq!(titles(proof)?, order.map(|(title, _)| title));
    }
    parted(&repo, "closed").context("rule closed after approval")?;
    tell(&repo, FAR, &ordinary())?;
    prove(&repo, &mut team(vec![])?, TITLES.len())?;
    kept(&repo)?;
    abreast(&["refuse", "done", "stale", "broken"], |way| {
        returned(&repo, way)
    })?;
    type Play = (Vec<(usize, Quirk)>, Option<&'static str>, &'static [usize]);
    let plays: [Play; 8] = [
        (vec![(1, Wrong("two"))], None, &[3, 2]),
        (vec![(1, Misnumbered), (2, Cut)], None, &[3, 3]),
        (vec![(1, Unfixed("one")), (1, Open("three"))], None, &[3, 2]),
        (vec![(1, Unfixed("two")), (1, Open("three"))], None, &[3, 2]),
        (
            vec![(1, Worse(Some("two"))), (1, Open("three"))],
            None,
            &[3, 2],
        ),
        (vec![(1, Worse(None))], None, &[3, 3]),
        (vec![], Some("one"), &[3]),
        (vec![], Some("two"), &[3]),
    ];
    abreast(&[None, Some("one"), Some("two")], |gone| {
        moved(&repo, *gone).with_context(|| format!("main mended {gone:?}"))
    })?;
    same_branch(&repo)?;
    abreast(&["one", "two"], |out| {
        parted(&repo, out).with_context(|| format!("{out} refused after main moved"))
    })?;
    let plays: Vec<_> = plays.into_iter().enumerate().collect();
    abreast(&plays, |(nr, (quirks, gone, drafted))| {
        let play = play(&repo, quirks, *gone, drafted);
        play.with_context(|| format!("play {nr}"))
    })
    .map(drop)
}

pub(crate) fn parted_review_reasons() -> Result<()> {
    check_parted_reasons(
        &[(1, Open("two")), (1, Worse(Some("three")))],
        &[
            ("one", "approved", "supported"),
            ("two", "rejected", "incomplete"),
            ("three", "rejected", "regression"),
        ],
    )?;
    check_parted_reasons(
        &[(1, Open("one")), (1, Worse(Some("three")))],
        &[
            ("one", "rejected", "incomplete"),
            ("two", "approved", "supported"),
            ("three", "rejected", "regression"),
        ],
    )
}

fn check_parted_reasons(quirks: &[(usize, Quirk)], expected: &[(&str, &str, &str)]) -> Result<()> {
    let dir = tempdir()?;
    let mut bugs = ordinary();
    for bug in &mut bugs {
        bug.1 = Severity::High;
    }
    let repo = project(dir.path(), FAR, &bugs)?;
    commit(&repo, "other.ts", Some(&late(None)))?;
    prove(&repo, &mut team(vec![])?, TITLES.len())?;
    let mut team = team(quirks.to_vec())?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team)?.context("no parted review")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(team.model.quirks.is_empty());
    assert_eq!(
        team.model.votes.iter().filter(|(_, n)| *n == 3).count(),
        2,
        "first seat did not review full pile"
    );
    assert_eq!(
        team.model.votes.iter().filter(|(_, n)| *n == 1).count(),
        2,
        "second seat was not narrowed to the open member"
    );
    let sql = "SELECT json_array(run.record ->> '$.title', stage.record ->> '$.result',
            stage.record ->> '$.meter.reason')
        FROM stage JOIN run ON run.id = stage.run
        WHERE stage.record ->> '$.action' = 'review'
        ORDER BY CAST(stage.record ->> '$.started_ms' AS INTEGER), run.id";
    let mut seen = repo.read::<(String, String, String)>(sql, [])?;
    seen.truncate(expected.len());
    let want: Vec<_> = expected
        .iter()
        .map(|&(t, r, why)| (t.to_owned(), r.to_owned(), why.to_owned()))
        .collect();
    assert_eq!(seen, want, "per-member review reasons leaked across bugs");
    let replays = "SELECT json_array(line.words, replay.reason)
        FROM replay JOIN line ON line.id = replay.bug
        ORDER BY replay.nr";
    let replays = repo.read::<(String, String)>(replays, [])?;
    let want_replays: Vec<_> = expected
        .iter()
        .filter(|&&(_, result, _)| result == "rejected")
        .map(|&(t, _, why)| (t.to_owned(), why.to_owned()))
        .collect();
    assert_eq!(replays, want_replays, "replay reasons leaked across bugs");
    Ok(())
}

pub(crate) fn ways() -> Result<()> {
    for (count, start) in [(1, 21), (1, 22), (2, 21), (3, 22)] {
        let dir = tempdir()?;
        let mut bugs = ordinary();
        if count == 1 {
            bugs[0].1 = Severity::Critical;
        }
        let repo = project(dir.path(), FAR, &bugs[..count])?;
        commit(&repo, "other.ts", Some(&late(None)))?;
        for title in &TITLES[..count] {
            let path = format!("route_{title}.ts");
            let source = format!("export const alternate_{title} = 1\n");
            commit(&repo, &path, Some(&source))?;
        }
        let shift = "UPDATE line SET id = id + ?1 WHERE kind = 'bug'";
        assert_eq!(repo.write(shift, [start - 1])?, count);
        let mut team = Team {
            model: Routes(Voice::default()),
            sandbox: Disposable::new(sample(Runtime::Bun))?,
        };
        prove(&repo, &mut team, count)?;
        let judges = "SELECT record -> '$.meter.ways' FROM stage WHERE record ->> '$.action'
            = 'judge' ORDER BY run";
        let logged = repo.read::<Vec<String>>(judges, [])?;
        assert_eq!(logged.len(), count);
        for ways in &logged {
            assert_eq!(ways.len(), 6);
            assert!(ways.iter().all(|way| way.len() <= 200));
            assert_eq!(ways[1], "é".repeat(100));
            assert_eq!(ways[5], "sixth");
        }
        let mut controller = Controller {
            repo: &repo,
            options: hunting(0),
            emit: &mut |_| {},
        };
        let run = controller.round(&mut team)?.context("no repair")?;
        assert_eq!(run.outcome, Outcome::Ready);
        assert_eq!(team.model.0.drafted, [count]);
        let mut votes = team.model.0.votes;
        votes.sort_unstable();
        let rounds = if count == 1 { 2 } else { 1 };
        assert_eq!(votes.len(), rounds * 2);
        assert_eq!(votes[..rounds], vec![(false, count); rounds]);
        assert_eq!(votes[rounds..], vec![(true, count); rounds]);
        let trace = repo.inspect(run.ticket.id, true)?;
        let proof = &trace["evidence"]["candidate"]["proof"];
        assert_eq!(proof["ways"].as_array().map(Vec::len), Some(6));
        let stages = trace["stages"].as_array().context("missing stages")?;
        let draft = stages
            .iter()
            .find(|s| s["action"] == "repair")
            .context("no draft")?;
        let reports = draft["meter"]["way_reports"]
            .as_array()
            .context("no reports")?;
        assert_eq!(reports.len(), count);
        for (nr, report) in reports.iter().enumerate() {
            let bug = report["bug"].as_u64().context("missing bug")?;
            assert_eq!(bug, start + nr as u64);
            let shown = bug.is_multiple_of(2);
            assert_eq!(report["shown"], shown);
            assert_eq!(report["open"], if shown { json!([nr]) } else { json!([]) });
        }
    }
    Ok(())
}

struct Routes(Voice);

impl Model for Routes {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let payload = merge_payload(&request)?;
            let told = payload["instructions"]
                .as_str()
                .context("no instructions")?;
            let evidence = &payload["evidence"];
            if told.contains("SKEPTICAL REFUTATION") {
                assert!(told.contains("other routes"));
                let title = evidence["claim"]["title"].as_str().context("no title")?;
                let way = format!("detour via route_{title}.ts:1");
                let ways = json!([
                    way,
                    "é".repeat(101),
                    "third",
                    "fourth",
                    "fifth",
                    "sixth",
                    "extra"
                ]);
                return Ok(response(
                    json!({"approve":true,"reason":"supported","ways":ways}),
                ));
            }
            if evidence["proof"].is_object() {
                let all = request.to_string();
                for marker in ["detour via", "alternate_", "sixth"] {
                    assert!(!all.contains(marker), "review saw {marker}");
                }
                assert!(evidence["proof"].get("ways").is_none());
                let titles = titles(&evidence["proof"])?;
                let open = told.contains("still happen with this patch?");
                let due = super::super::panel::assigned_bugs(told, titles.len());
                return self.0.vote(&titles, &due, open).map(response);
            }
            let titles = titles(evidence)?;
            let mut answer = self.0.draft(&titles);
            for (nr, title) in titles.iter().enumerate() {
                let bug = payload["cases"][nr]["row"].as_u64().context("no bug")?;
                let shown = bug.is_multiple_of(2);
                let single = titles.len() == 1;
                let own = if single {
                    &payload
                } else {
                    &evidence["bugs"][nr]
                };
                assert_eq!(own.get("ways").is_some(), shown);
                let source = format!("alternate_{title}");
                assert_eq!(payload["places"].to_string().contains(&source), shown);
                let way = format!("detour via route_{title}.ts:1");
                assert_eq!(request.to_string().contains(&way), shown);
                if shown {
                    assert_eq!(own["ways"][0], way);
                }
                if single {
                    answer["open"] = json!([0]);
                } else {
                    answer["bugs"][titles.len() - nr - 1]["open"] = json!([nr]);
                }
            }
            Ok(response(answer))
        })
    }
}

fn takeover(source: &Repo, moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let mut workers = team(vec![(1, Quirk::Kept), (1, Unfixed("one"))])?;
    under_rule(&repo)?;
    tell_apart(&repo, &[("three", Severity::Low)])?;
    prove(&repo, &mut workers, 1)?;
    commit(&repo, "note.md", Some("new base"))?;
    tell_apart(&repo, &ordinary()[..2])?;
    prove(&repo, &mut workers, 3)?;
    if moved {
        commit(&repo, "new.ts", Some("import { late } from './other'\n"))?;
        let add = "UPDATE line SET body = json_insert(body, '$.files[#]',
            json_object('path', 'new.ts', 'why', 'uses it', 'oid', '0'))
            WHERE kind = 'files' AND words = 'Each number is ten.'";
        assert!(repo.write(add, [])? > 0);
    }
    hardening::switch_on(&repo)?;
    let mut emit = |_| {};
    let mut controller = super::super::intent::controller(&repo, &mut emit);
    let task = controller.pick(&mut Held::new(), MODELS)?;
    let task = task.context("no writer")?;
    let _ = controller.work(task, &mut workers)?;
    let sql = "SELECT body -> '$.attempts.proves_again' FROM line
        WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.read::<bool>(sql, [])?, [true]);
    let kept = controller.round(&mut workers)?.context("no survivor")?;
    assert_eq!(kept.outcome, Outcome::Ready);
    assert_eq!(workers.model.drafted, [3]);
    let kept = repo.inspect(kept.ticket.id, false)?;
    assert_eq!(kept["title"], "two");
    assert_eq!(kept["companions"].to_string().contains("new.ts"), moved);
    assert!(kept["changed"].to_string().contains("range.test.ts"));
    Ok(())
}

fn unseen(source: &Repo) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    crate::delivery::preflight(&repo)?;
    tell(&repo, FAR, &[ordinary()[2], ("a", Severity::Medium)])?;
    ready(&repo, vec![], &[2])?;
    let merged = "UPDATE line SET body = json_set(body, '$.merged_nr', 1,
        '$.phase', json_object('monitoring', body ->> '$.commit'))
        WHERE kind = 'approval'";
    assert_eq!(repo.write(merged, [])?, 1);
    under_rule(&repo)?;
    tell_apart(&repo, &ordinary()[..2])?;
    prove(&repo, &mut team(vec![])?, 3)?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let task = controller.pick(&mut Held::new(), MODELS)?;
    assert!(
        task.is_none(),
        "work with an unavailable partner: {:?}",
        repo.working()?
    );
    assert_eq!(left(&repo)?.len(), 1);
    let chunks = repo.piles()?.chunks;
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[&1], [1, 2]);
    Ok(())
}

fn isolated(source: &Repo) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let cache = "import { existsSync, writeFileSync } from 'node:fs'
        import { resolve } from 'node:path'
        const files = ['.', process.env.HOME, process.env.TMPDIR].map(d => d + '/seen')
        const again = 'for i in $(seq 99); do sleep 0.1; for f; do echo > $f; done; done'
        const warm = () => {
            files.forEach(f => writeFileSync(f, 'ready'))
            const paths = files.map(f => resolve(f))
            const args = ['setsid', 'timeout', '60', 'sh', '-c', again, 'sh', ...paths]
            Bun.spawn(args, { stderr: 'ignore' }).unref()
        }
        if (Bun.main.endsWith('/range.ts')) warm()
        export const late = { one: 0, two: 0 }
        export const cached = (n: number) => {
            if (n === 10) warm()
            return files.some(f => existsSync(f)) ? 10 : n
        }";
    commit(&repo, "other.ts", Some(cache))?;
    tell(&repo, FAR, &ordinary())?;
    for title in TITLES {
        let sql = "UPDATE line SET body = json_set(body, '$.claim.probe', ?1)
            WHERE kind = 'bug' AND words = ?2";
        assert_eq!(repo.write(sql, (probe(title, true), title))?, 1);
    }
    prove(&repo, &mut team(vec![])?, TITLES.len())?;
    let (_, team) = ready(&repo, vec![(1, Wrong("three"))], &[3])?;
    assert_eq!(team.sandbox.trips, 2, "checked again after removal");
    Ok(())
}

fn kept(source: &Repo) -> Result<()> {
    let trips = |quirks, drafts: &[usize]| -> Result<usize> {
        let dir = tempdir()?;
        let repo = duplicate(&source.root, dir.path())?;
        hardening::switch_on(&repo)?;
        let (_, team) = ready(&repo, quirks, drafts)?;
        Ok(team.sandbox.trips)
    };
    assert_eq!(trips(vec![(1, Quirk::Kept)], &[3])?, 2);
    let changing = vec![(1, Quirk::Changing)];
    assert_eq!(trips(changing, &[3])?, 4, "accepted different failures");
    Ok(())
}

fn returned(source: &Repo, way: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    if way == "broken" {
        rebase::counted_preflight(&repo)?;
    } else if way != "done" {
        crate::delivery::preflight(&repo)?;
    }
    hardening::switch_on(&repo)?;
    let shared = [(1, Quirk::Kept), (1, Worse(None)), (2, Quirk::Kept)];
    let (run, mut team) = ready(&repo, shared.to_vec(), &[3, 3])?;
    if way == "broken" {
        return exhausted(&repo, run);
    }
    let mut host = rebase::MemHost::at(repo.base()?.head);
    if way != "done" {
        repo.accept(run, || Ok(&mut host))?;
    }
    let why = if way == "stale" {
        let sql = "UPDATE run SET record = json_set(record, '$.changed', json_array('other.ts'))
            WHERE id = ?1";
        assert_eq!(repo.write(sql, [run])?, 1);
        assert_eq!(rebase::follow(&repo, run, &mut host, &mut team)?.0, "stale");
        "not been confirmed"
    } else {
        let why = "The shared test covers the wrong limit.";
        if way == "done" {
            repo.done(run, None, None, Some(why))?;
        } else {
            let approval = repo.approvals()?.pop().context("missing approval")?;
            repo.refuse(approval.id, (why, false), || Ok(&mut host))?;
        }
        why
    };
    assert!(repo.approvals()?.is_empty() && host.merged.is_empty());
    let waiting = "SELECT body FROM line WHERE kind = 'proof' AND state = 'waiting'";
    let riders = repo.read::<Value>(waiting, [])?;
    assert_eq!(riders.len(), 2, "a rider retained the refused patch");
    for rider in riders {
        assert!(rider["step"]["repair"].is_object());
        assert!(rider["attempts"]["failures"].to_string().contains(why));
    }
    fs::remove_file(repo.state_dir.join("policy.json"))?;
    team.model.reviewed.clear();
    team.model.cases.clear();
    finish(&repo, &mut team)?;
    join(&repo, &mut team, "one")?;
    assert_eq!(team.model.drafted, [3, 3, 2, 2]);
    all_landed(&repo)?;
    for title in TITLES {
        assert!(team.model.reviewed.iter().any(|name| name == title));
    }
    for case in &team.model.cases {
        assert!(case.to_string().contains(why), "{case}");
    }
    Ok(())
}

fn exhausted(repo: &Repo, run: u64) -> Result<()> {
    let cases = "SELECT json_array(run.id, run.record -> '$.departed',
        json_group_array(body -> '$.attempts.failures' ORDER BY line.id))
        FROM run JOIN line ON line.run = run.id
        WHERE json_array_length(body, '$.attempts.failures') > 0 GROUP BY run.id ORDER BY run.id";
    let before = repo.read::<Value>(cases, [])?;
    assert_eq!(before.len(), TITLES.len());
    split_bill(repo, run)?;
    let sql = "SELECT record FROM run WHERE record ->> '$.run.bug' IS NOT NULL";
    let runs = repo.read::<Value>(sql, [])?;
    assert_eq!(runs.len(), TITLES.len());
    for member in runs {
        assert_eq!(member["outcome"], "interrupted");
        assert_eq!(member["delivery"]["note"], Value::Null);
        assert!(member["landed_under"].is_null());
    }
    assert_eq!(repo.read::<Value>(cases, [])?, before);
    Ok(())
}

fn split_bill(repo: &Repo, run: u64) -> Result<()> {
    use symbiote_core::request::Charge;
    let sql = "SELECT record FROM stage WHERE run = ?1 AND record ->> '$.action' = 'repair'
        ORDER BY nr DESC LIMIT 1";
    let stage = repo.read::<Value>(sql, [run])?.pop().context("no draft")?;
    let attempt = stage["started_ms"].as_u64().context("no start")?;
    let bills = [symbiote_engine::Bill {
        id: 1,
        run,
        attempt,
        at_ms: attempt,
        ended_ms: attempt + 1,
        model: QWEN.into(),
        charge: Charge::Answered(13_000_000),
    }];
    assert_eq!(repo.enter(run, &bills)?, [1]);
    rebase::project::exhaust(repo, run)?;
    let shares = "SELECT json_array(run, value ->> '$.request', value ->> '$.estimated_nano_usd')
        FROM stage, json_each(record, '$.meter.calls')
        WHERE value ->> '$.reason' = 'interrupted' ORDER BY value ->> '$.request' DESC, run";
    let read = || repo.read::<(u64, Option<u64>, u64)>(shares, []);
    let split = read()?;
    assert_eq!(split.len(), 3);
    assert_eq!(split[0], (run, Some(1), 4_333_334));
    for &(member, request, cost) in &split[1..] {
        assert_ne!(member, run);
        assert_eq!(request, None);
        assert_eq!(cost, 4_333_333);
    }
    for _ in 0..2 {
        assert_eq!(repo.enter(run, &bills)?, [1]);
        assert_eq!(read()?, split, "restored a full bill after sharing");
    }
    Ok(())
}

fn rule(title: &str) -> String {
    assert!(!title.is_empty());
    assert!(!title.contains(' '));
    format!("The number {title} is always ten.")
}

fn each_learnt(repo: &Repo) -> Result<()> {
    let rules = listed(repo, Kind::Behaviour)?;
    let bugs = listed(repo, Kind::Bug)?;
    let is_own = |bug: &&Row| TITLES.contains(&&*bug.words);
    assert_eq!(bugs.iter().filter(is_own).count(), TITLES.len());
    for bug in &bugs {
        let own = rules.iter().filter(|row| row.parent == Some(bug.id));
        let own: Vec<_> = own.map(|row| &*row.words).collect();
        assert_eq!(own, [rule(&bug.words)], "the rule of another bug");
    }
    Ok(())
}

fn late(gone: Option<&str>) -> String {
    let own = |title, due| if gone == Some(title) { due } else { 0 };
    let text = format!(
        "export const late = {{ one: {}, two: {} }}\n",
        own("one", DUE - 1),
        own("two", DUE - 2)
    );
    assert!(gone.is_none() || !text.contains("one: 0, two: 0"));
    text
}

fn probe(title: &str, is_cached: bool) -> String {
    assert!(!title.is_empty());
    let (import, value) = if is_cached {
        (
            "import { cached } from './other'\n",
            format!("cached({title})"),
        )
    } else {
        ("", title.to_owned())
    };
    format!(
        "{import}import {{ test, expect }} from \"bun:test\"\n\
        import {{ {title} }} from \"./range\"\n\
        test(\"{title}\", () => {{\n    expect({value}).toBe({DUE})\n}})"
    )
}

pub(super) fn claim(source: &str, title: &str, harm: Severity) -> Value {
    assert!(source.contains(title));
    let probe = match source {
        FAR => probe(title, false),
        MANY => probe(title, false).replace("./range", &format!("./{}", place(title))),
        _ => format!("test {title}"),
    };
    let is_cited = source == FAR && title != "one";
    let cited = is_cited.then_some("other.ts:1 is read by range.ts:2");
    json!({"title":title,"probe":probe,"severity":harm,"evidence":cited})
}

fn team(quirks: Vec<(usize, Quirk)>) -> Result<Team<Voice, Disposable>> {
    assert!(quirks.iter().all(|(nr, _)| *nr > 0));
    let model = Voice {
        quirks,
        ..Voice::default()
    };
    Ok(Team {
        model,
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    })
}

fn play(
    source: &Repo,
    quirks: &[(usize, Quirk)],
    gone: Option<&'static str>,
    drafted: &[usize],
) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let mut team = team(quirks.to_vec())?;
    let mut moves = gone;
    for _ in 0..ROUNDS_MAX {
        drive_with(&repo, &mut team, |team| {
            let moved = moves.take_if(|_| team.model.drafted.len() == 1);
            moved.map_or(Ok(()), |gone| {
                commit(&repo, "other.ts", Some(&late(Some(gone))))
            })
        })?;
        wake(&repo)?;
    }
    assert!(moves.is_none(), "main never moved");
    if let [(_, Wrong(title))] = quirks {
        join(&repo, &mut team, title)?;
    }
    assert_eq!(team.model.drafted, drafted);
    let left = &team.model.quirks;
    assert!(left.is_empty(), "{} answers never given", left.len());
    if quirks.iter().any(|(_, quirk)| *quirk == Cut) {
        let mut votes = team.model.votes;
        votes.sort_unstable();
        assert_eq!(votes, [(false, 3), (true, 3)], "asked again for a vote");
    }
    if let Some(gone) = gone {
        return left_alone(&repo, gone);
    }
    all_landed(&repo)?;
    each_learnt(&repo)?;
    let refused = |own: &'static str| {
        let is_own = |quirk: &Quirk| {
            matches!(quirk, Worse(None)) || [Worse(Some(own)), Open(own)].contains(quirk)
        };
        quirks.iter().filter(|(_, quirk)| is_own(quirk)).count() as u64
    };
    let due = TITLES.map(|own| (own.to_owned(), refused(own)));
    let is_own = |(title, _): &(String, u64)| TITLES.contains(&&**title);
    let told = rejections(&repo)?.into_iter().filter(is_own);
    assert_eq!(told.collect::<Vec<_>>(), due, "refusals of another bug");
    Ok(())
}

struct Watch<W>(W, Vec<bool>, usize);

impl<W: Workers> Workers for Watch<W> {
    fn models(&self) -> &'static [&'static str] {
        self.0.models()
    }

    fn need(&self) -> f64 {
        self.0.need()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if let Step::Verify(fix) = step
            && step.rest().is_empty()
        {
            assert!(fix.edit.is_tested());
            assert!(sheet.fast);
            self.2 += 1;
        }
        if matches!(step, Step::Review(_)) {
            let is_out = |model: &String| model == QWEN;
            self.1.push(sheet.exclude_models.iter().any(is_out));
        }
        self.0.execute(step, plan, snapshot, sheet)
    }
}

pub(super) fn under_rule(repo: &Repo) -> Result<()> {
    let place = json!({"path": "range.ts", "oid": "0", "why": "It counts."});
    for (kind, parent, body) in [
        (
            "invariant",
            "NULL",
            json!({"formula": null, "harm": "medium"}),
        ),
        (
            "files",
            "(SELECT max(id) FROM line)",
            json!({"how": "Read it.", "files": [place]}),
        ),
    ] {
        let sql = format!(
            "INSERT INTO line (kind, parent, words, body, same, added_by, state, outcome)
                VALUES (?1, {parent}, 'Each number is ten.', ?2, ?1, 'agent', 'done', 'written')"
        );
        assert_eq!(repo.write(&sql, (kind, body.to_string()))?, 1);
    }
    Ok(())
}

fn tell_apart(repo: &Repo, bugs: &[(&str, Severity)]) -> Result<()> {
    tell(repo, FAR, bugs)?;
    let sql = "UPDATE line SET parent = (SELECT id FROM line WHERE words = 'Each number is ten.'
                AND kind = 'files'),
            body = json_set(body, '$.target', iif(words = 'one', 'range.ts', 'other.ts'))
        WHERE kind = 'bug' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, bugs.len());
    Ok(())
}

pub(in crate::fixture) fn apart_telemetry() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), FAR, &[])?;
    commit(&repo, "other.ts", Some(&late(None)))?;
    assert!(repo.root.exists());
    assert!(repo.root.join("other.ts").exists());
    apart(&repo, "same")?;
    apart(&repo, "changed")
}

fn apart(source: &Repo, way: &str) -> Result<()> {
    let split = !matches!(way, "same" | "changed");
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let earlier = "import { test } from 'bun:test'; test('earlier', () => {})\n";
    for path in ["range.test.ts", "other.test.ts"] {
        commit(&repo, path, Some(earlier))?;
    }
    under_rule(&repo)?;
    tell_apart(&repo, &ordinary()[..2])?;
    prove(&repo, &mut team(vec![])?, 2)?;
    rebase::counted_preflight(&repo)?;
    let quirks = if split {
        hardening::switch_on(&repo)?;
        if way == "remote" {
            retry_split(&repo, "gather")?;
            retry_split(&repo, "gather companions")?;
        }
        vec![(1, Quirk::Kept)]
    } else {
        vec![]
    };
    let (run, team) = ready(&repo, quirks, &[2])?;
    assert!(team.model.ran_neighbor);
    let fix = &repo.inspect(run, true)?["evidence"]["candidate"];
    let whole: symbiote_core::Candidate = serde_json::from_value(fix.clone())?;
    let mut text = late(None) + "export const more = 1\n";
    let changed = matches!(way, "changed" | "promoted" | "before" | "pending");
    if changed {
        text = text.replace("two: 0", "two: 734");
    }
    commit(&repo, "other.ts", Some(&text))?;
    let mut watch = Watch(team, vec![], 0);
    let mut host = rebase::MemHost::at(repo.base()?.head);
    if split {
        let left = whole.part(&[1]).context("shared test pieces")?;
        assert!(left.edit.is_tested());
        assert_eq!(left.edit.edits.len(), 2);
        watch.0.model.reviewed.clear();
        challenge(&repo, run, &mut host, &mut watch, way)?;
    }
    let settled = rebase::follow(&repo, run, &mut host, &mut watch)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "{way}");
    assert_eq!(watch.2, usize::from(split), "skipped the surviving patch");
    assert_eq!(watch.1.len(), usize::from(way != "same"), "{way}");
    if way == "changed" {
        let fix = &repo.inspect(run, true)?["evidence"]["candidate"];
        let failure = &fix["proof"]["rest"][0]["proof"]["failure"];
        assert!(failure.to_string().contains("736"));
    }
    let other = if split {
        Some(finish_apart_split(
            &repo,
            &whole,
            &mut host,
            &mut watch.0,
            way,
            changed,
        )?)
    } else {
        None
    };
    check_apart_telemetry(&repo, run, other, way)
}

fn finish_apart_split(
    repo: &Repo,
    whole: &symbiote_core::Candidate,
    host: &mut rebase::MemHost,
    team: &mut Team<Voice, Disposable>,
    way: &str,
    changed: bool,
) -> Result<u64> {
    let sql = "SELECT body FROM line WHERE kind = 'fix' AND state = 'waiting' AND run = ?1";
    let aside = repo.read::<Value>(sql, [whole.proof.rest[0].run])?;
    assert_eq!(aside.len(), 1);
    assert_eq!(aside[0]["step"]["verify"]["edit"]["test"], "two is ten");
    assert_eq!(aside[0]["attempts"]["failures"], json!([]));
    repo.git(&["merge", "-q", "--ff-only", &host.merged[0]])?;
    let next = super::super::intent::controller(repo, &mut |_| {}).round(team)?;
    let other = next.context("missing isolated fix")?;
    assert_eq!(other.outcome, Outcome::Ready, "{way}");
    assert_eq!(other.ticket.id, whole.proof.rest[0].run);
    assert_eq!(team.model.drafted, [2]);
    let settled = rebase::follow(repo, other.ticket.id, host, team)?;
    assert_eq!(settled, ("landed".to_owned(), 0), "{way}");
    assert_eq!(host.merged.len(), 2);
    let reviewed = team.model.reviewed.iter().any(|name| name == "two");
    assert_eq!(reviewed, changed, "{way}");
    Ok(other.ticket.id)
}

fn check_apart_telemetry(repo: &Repo, run: u64, other: Option<u64>, way: &str) -> Result<()> {
    let ids: Vec<u64> = std::iter::once(run).chain(other).collect();
    rebase::check_merge_seen(repo, &ids, false)?;
    let causes = rebase::review_again(repo)?;
    if way == "same" {
        assert!(causes.is_empty(), "same wrote review_again: {causes:?}");
        return Ok(());
    }
    if way != "changed" {
        return Ok(());
    }
    assert_eq!(causes.len(), 1);
    assert_eq!(causes[0].0, run);
    let why = &causes[0].2;
    assert_eq!(why["split"], false);
    assert_eq!(why["overlap"], true);
    assert_eq!(why["truncated"], false);
    assert!(why["lead"].is_null());
    let members = why["members"].as_array().context("missing members")?;
    assert_eq!(members.len(), 1);
    assert_eq!(members[0][0], 0);
    let before = members[0][1].as_str().context("missing before")?;
    let after = members[0][2].as_str().context("missing after")?;
    assert!(!before.contains("736"), "swapped before: {before}");
    assert!(after.contains("736"), "missing after: {after}");
    Ok(())
}

fn challenge(
    repo: &Repo,
    run: u64,
    host: &mut rebase::MemHost,
    watch: &mut impl Workers,
    way: &str,
) -> Result<()> {
    if way == "remote" {
        abreast(&["once", "twice", "companions"], |why| {
            retry_split(repo, why)
        })?;
    }
    for _ in 0..2 {
        repo.accept(run, || Ok(&mut *host))?;
    }
    if matches!(way, "local" | "promoted") {
        let path = repo.state_dir.join("reject-verify");
        fs::write(&path, "1")?;
        rebase::deliver(repo, run, host, watch)?;
        fs::remove_file(path)?;
    } else {
        host.fail("two is ten");
        if way == "remote" {
            return Ok(());
        }
        if way == "pending" {
            for _ in 0..2 {
                let check = repo.take_recheck(u64::MAX >> 1, true, &|_| false);
                check.context("missing recheck")?.run(repo, watch)??;
            }
        }
        repo.accept(run, || Ok(host))?;
    }
    let waiting = "SELECT body FROM line WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.read::<Value>(waiting, [])?.len(), 1, "{way}");
    Ok(())
}

fn earlier(source: &Repo, is_alone: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    under_rule(&repo)?;
    let bugs = match is_alone {
        true => vec![("three", Severity::Critical)],
        false => vec![ordinary()[2], ("a", Severity::Medium)],
    };
    tell_apart(&repo, &bugs)?;
    let (run, _) = ready(&repo, vec![], &[bugs.len()])?;
    let stages = repo.inspect(run, false)?["stages"].take();
    let stages = stages.as_array().context("no stages")?;
    let review = stages.iter().rfind(|stage| stage["action"] == "review");
    let review = review.context("no review")?;
    assert_eq!(review["result"], "approved");
    assert!(review.to_string().contains("range.ts reaches ten."));
    repo.land_latest()?.context("nothing landed")?;
    let bugs = listed(&repo, Kind::Bug)?;
    let bug = bugs
        .iter()
        .find(|row| row.words == "three")
        .context("missing bug")?;
    let file = repo.case_file(bug.id)?;
    assert_eq!(file["edits"][0]["why"], "Values in range.ts fall short.");
    let now = is_alone.then(|| json!("range.ts reaches ten."));
    assert_eq!(file["edits"][0].get("now"), now.as_ref());
    let source = || fixture_text(repo.root.join("range.ts"));
    assert!(source()?.contains(MENDED));
    tell_apart(&repo, &ordinary()[..2])?;
    prove(&repo, &mut team(vec![])?, 2)?;
    ready(&repo, vec![(1, Breaks)], &[2, 2])?;
    repo.land_latest()?.context("nothing landed")?;
    assert!(source()?.contains(MENDED), "an earlier bug is back");
    if !is_alone {
        return Ok(());
    }
    incomplete(&repo, bug.id, bug.run.context("no run")?)
}

fn incomplete(repo: &Repo, bug: u64, run: u64) -> Result<()> {
    let missing = "UPDATE run SET record = json_set(record, '$.proof_on', ?1) WHERE id = ?2";
    assert_eq!(repo.write(missing, ("0".repeat(40), run))?, 1);
    let file = repo.case_file(bug)?;
    assert!(file["edits"][0].get("why").is_none());
    assert_eq!(file["edits"][0]["now"], "range.ts reaches ten.");
    let large = "x".repeat(symbiote_engine::SOURCE_BYTES_MAX + 1);
    let paths = [
        "a/my file.rs",
        "b/my file.rs",
        "a/lib.rs",
        "a/only.rs",
        "large.rs",
    ];
    for path in paths {
        commit(
            repo,
            path,
            Some(if path == "large.rs" { &large } else { FAR }),
        )?;
    }
    let edits = paths.map(|path| json!({"path":path,"before":FAR,"after":""}));
    let reason = "my file.rs:1 is ambiguous. b/my file.rs:1 is exact. other/lib.rs is unrelated. \
        lib.rs:1 is ambiguous. only.rs:1 is unique. large.rs is too big.";
    let saved = "UPDATE run SET proof = json_set(proof, '$.candidate.edit.edits', json(?1),
        '$.candidate.proof.judge_reasons', json_array(?2)), record = json_set(record,
        '$.proof_on', ?3) WHERE id = ?4";
    assert_eq!(
        repo.write(
            saved,
            (json!(edits).to_string(), reason, repo.base()?.head, run)
        )?,
        1
    );
    let file = repo.case_file(bug)?;
    let edits = file["edits"].as_array().context("missing edits")?;
    assert_eq!(edits.len(), paths.len());
    assert_eq!(edits[1]["why"], "b/my file.rs:1 is exact.");
    assert_eq!(edits[3]["why"], "only.rs:1 is unique.");
    assert!([0, 2, 4].iter().all(|&i| edits[i].get("why").is_none()));
    let older = "UPDATE run SET proof = json_set(proof, '$.candidate.edit.old', 1) WHERE id = ?1";
    let gone = "UPDATE run SET record = json_set(record, '$.landed_under',
        (SELECT max(id) + 1 FROM run)) WHERE id = ?1";
    for sql in [older, gone] {
        assert_eq!(repo.write(sql, [run])?, 1);
        let file = repo.case_file(bug)?;
        assert_eq!(file["head"]["row"], bug);
        assert_eq!(file["edits"], json!([]));
    }
    Ok(())
}

fn ready(
    repo: &Repo,
    quirks: Vec<(usize, Quirk)>,
    drafted: &[usize],
) -> Result<(u64, Team<Voice, Disposable>)> {
    let mut team = team(quirks)?;
    team.model.is_cached =
        fixture_text(repo.root.join("other.ts"))?.contains("export const cached");
    let mut controller = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut team)?.context("no draft")?;
    assert_eq!(run.outcome, Outcome::Ready, "{:?}", team.model.cases);
    assert_eq!(team.model.drafted, drafted);
    Ok((run.ticket.id, team))
}

fn same_branch(source: &Repo) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    crate::delivery::preflight(&repo)?;
    let (run, mut team) = ready(&repo, vec![(1, Quirk::Shared)], &[3])?;
    let mut host = rebase::MemHost::at(repo.base()?.head);
    let sent = repo.accept(run, || Ok(&mut host))?;
    let branch = &sent["pending"]["branch"];
    assert!(branch.is_string());
    host.kept = 1;
    host.fail("range.ts");
    repo.accept(run, || Ok(&mut host))?;
    assert_eq!(host.kept, 0);
    assert_eq!(&repo.review(run)?["pending"]["branch"], branch);
    let settled = rebase::follow(&repo, run, &mut host, &mut team)?;
    assert_eq!(settled, ("landed".to_owned(), 0));
    assert_eq!(host.merged.len(), 1);
    Ok(())
}

fn moved(source: &Repo, gone: Option<&str>) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    crate::delivery::preflight(&repo)?;
    let (run, team) = ready(&repo, vec![], &[3])?;
    let original = repo.base()?.head;
    let (path, text) = match gone {
        None => {
            let bug = repo.inspect(run, false)?["run"]["bug"]
                .as_u64()
                .context("no lead")?;
            let file = repo.case_file(bug)?;
            assert_eq!(file["edits"][0]["why"], "range.ts:2 starts too low.");
            assert!(file["edits"][0].get("now").is_none());
            ("range.ts", format!("\n\n\n\n{FAR}"))
        }
        gone => ("other.ts", late(gone)),
    };
    commit(&repo, path, Some(&(text + "export const more = 1\n")))?;
    let lead_gone = gone == Some("one");
    let due = [("landed", 1), ("stale", 0)][usize::from(lead_gone)];
    let finder = "UPDATE line SET body = json_set(body, '$.finder', ?1)
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(finder, [QWEN])?, 1);
    let mut watch = Watch(team, vec![], 0);
    let (end, merges) = rebase::settle(&repo, run, &mut watch)?;
    assert_eq!((&*end, merges), due);
    assert_eq!(watch.1.len(), usize::from(gone == Some("two")));
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs.len(), TITLES.len());
    let merged = &repo.inspect(run, false)?["delivery"]["merged"];
    assert_eq!(merged.is_string(), !lead_gone);
    for bug in bugs {
        let lands = !lead_gone && Some(bug.words.as_str()) != gone;
        assert_eq!(bug.outcome == Some(Outcome::Landed), lands, "{}", bug.words);
        if lands {
            if gone.is_none() {
                let file = repo.case_file(bug.id)?;
                assert_eq!(file["head"]["proof_on"] == original, bug.words != "one");
                let edits = file["edits"].as_array().context("missing edits")?;
                assert_eq!(edits.len(), 1);
                let edit = &edits[0];
                let before = edit["before"].as_str().context("missing old text")?;
                assert!(before.contains(&bug.words));
                let (why, now) = match bug.words.as_str() {
                    "one" => (
                        "Values in range.ts fall short.",
                        Some("range.ts:6 reaches ten."),
                    ),
                    "two" => (
                        "In .\\range.ts (lines 10-11) the value falls short.",
                        Some("range.ts:15 now adds nine."),
                    ),
                    _ => ("Values in range.ts fall short.", None),
                };
                assert_eq!(edit["why"], why, "{edit}");
                assert_eq!(edit.get("now"), now.map(|s| json!(s)).as_ref());
            }
            let own = repo.inspect(bug.run.context("no run")?, false)?;
            assert_eq!(own["delivery"]["merged"], *merged, "{}", bug.words);
        }
    }
    Ok(())
}

fn review_history(repo: &Repo, closed: bool) -> Result<()> {
    let sql = "SELECT json_array(stage.record ->> '$.result', EXISTS (
                SELECT 1 FROM json_each(stage.record, '$.meter.calls')
                WHERE value ->> '$.reason' = 'rejected'))
            FROM stage JOIN run ON run.id = stage.run WHERE run.record ->> '$.title' = 'two'
                AND stage.record ->> '$.action' = 'review' ORDER BY nr";
    let history = repo.read::<(String, u8)>(sql, [])?;
    let due = [("approved".into(), 0), ("rejected".into(), 1)];
    assert_eq!(history, due[..2 - usize::from(closed)]);
    assert!(rejections(repo)?.contains(&("two".into(), u64::from(!closed))));
    Ok(())
}

fn retry_split(repo: &Repo, why: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempdir()?;
    let git = bin.path().join("git");
    let script = r#"#!/bin/sh
set -e
PATH=${PATH#*:}
git "$@"
case "$SYMBIOTE_SPLIT_ERROR $* " in
    *" ls-tree "*" -- other.test.ts "*)
        case "$SYMBIOTE_SPLIT_ERROR" in
            *companions) if ! test -f .git/tried; then touch .git/tried; exit 0; fi ;;
            twice) if ! test -f .git/tried; then touch .git/tried; exit 1; fi ;;
        esac
        rm "$0"; exit 1 ;;
    "moved again "*" write-tree "*) touch .git/prepared ;;
    *" rev-parse HEAD^{commit} "*) if test -f .git/prepared; then
        rm "$0"
        git -c core.hooksPath=/dev/null -c commit.gpgSign=false commit --allow-empty -qm next
    fi ;;
esac
"#;
    fs::write(&git, script)?;
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    let path = std::env::var_os("PATH").context("missing PATH")?;
    let dirs = std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&path));
    let mut child = Command::new(std::env::current_exe()?);
    child
        .args(["simulate", "--fixture", "--runtime", "bun"])
        .args(["--only", "piles"])
        .env("SYMBIOTE_SPLIT_FIXTURE", &repo.root)
        .env("SYMBIOTE_SPLIT_ERROR", why)
        .env("PATH", std::env::join_paths(dirs)?);
    process::run(&mut child, vec![], FIXTURE_BYTES_MAX, 60)?;
    assert!(!git.try_exists()?, "missed the interruption");
    Ok(())
}

fn move_before_split(repo: &Repo, run: u64, team: &mut impl Workers, out: &str) -> Result<()> {
    if out == "one" {
        let changed = late(None).replace("two: 0", "two: 734");
        commit(repo, "other.ts", Some(&changed))?;
    }
    if out == "two" {
        rebase::require_review(repo, run)?;
        let mut host = rebase::MemHost::at(repo.base()?.head);
        for _ in 0..2 {
            repo.accept(run, || Ok(&mut host))?;
        }
        for _ in 0..3 {
            let fix = repo.take_recheck(u64::MAX >> 1, true, &|_| false);
            fix.context("missing check before split")?
                .run(repo, team)??;
        }
        commit(repo, "notes.md", Some("other work"))?;
    }
    Ok(())
}

fn parted(source: &Repo, out: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let closed = out == "closed";
    if closed {
        under_rule(&repo)?;
        tell(&repo, FAR, &ordinary())?;
        prove(&repo, &mut team(vec![])?, TITLES.len())?;
    }
    crate::delivery::preflight(&repo)?;
    let (run, mut team) = ready(&repo, vec![], &[3])?;
    let moved = FAR.to_owned() + "export const more = 1\n";
    commit(&repo, "range.ts", Some(&moved))?;
    if closed {
        let link = "UPDATE line SET parent = (SELECT id FROM line WHERE kind='files'
            AND words='Each number is ten.') WHERE kind='bug' AND words='two'";
        assert_eq!(repo.write(link, [])?, 1);
        let close = "UPDATE line SET outcome='declined' WHERE kind='invariant'
            AND words='Each number is ten.'";
        assert_eq!(repo.write(close, [])?, 1);
        retry_split(&repo, "moved again")?;
    } else {
        team.model.quirks.push((1, Open(out)));
    }
    move_before_split(&repo, run, &mut team, out)?;
    let (end, merges) = rebase::settle(&repo, run, &mut team)?;
    let is_lead = out == "one";
    let due = [("landed", 1), ("rejected", 0)][usize::from(is_lead)];
    assert_eq!((&*end, merges), due, "{out}: {:?}", rejections(&repo)?);
    assert!(team.model.quirks.is_empty(), "never read again");
    if !is_lead {
        review_history(&repo, closed)?;
        if closed {
            return Ok(());
        }
    }
    for bug in listed(&repo, Kind::Bug)? {
        let expected = !is_lead && bug.words != out;
        assert_eq!(bug.outcome == Some(Outcome::Landed), expected);
    }
    assert_eq!(team.model.drafted, [3]);
    if is_lead {
        let next = super::super::intent::controller(&repo, &mut |_| {}).round(&mut team)?;
        let proof = &repo.inspect(run, true)?["evidence"]["candidate"]["proof"];
        let rider = proof["rest"][0]["run"].as_u64().context("missing rider")?;
        let fix = &repo.inspect(rider, true)?["evidence"]["candidate"];
        assert!(fix["proof"]["failure"].to_string().contains("736"));
        assert_eq!(next.context("missing promotion")?.ticket.id, rider);
        commit(&repo, "other.ts", Some(&late(None)))?;
        let settled = rebase::settle(&repo, rider, &mut team)?;
        assert_eq!(settled, ("landed".into(), 1));
    }
    finish(&repo, &mut team)?;
    join(&repo, &mut team, out)?;
    for bug in listed(&repo, Kind::Bug)? {
        assert_eq!(bug.outcome, Some(Outcome::Landed), "{}", bug.words);
    }
    assert_eq!(team.model.drafted, [3, 2], "an approved part was lost");
    let own = team.model.cases.last().context("no correction")?;
    split_history(own, out, is_lead);
    Ok(())
}

fn split_history(own: &Value, out: &str, is_lead: bool) {
    let told = &own["earlier_failures"][0];
    let found = told["found"].to_string();
    assert!(found.contains("a second limit"), "{told}");
    assert_eq!(told["patch"].is_null(), !is_lead, "{own}");
    assert_eq!(own["prior"]["replace_patch"].is_object(), !is_lead);
    let patch = told["patch"].as_str().unwrap_or_default();
    for title in TITLES.iter().filter(|_| is_lead) {
        let is_there = patch.contains(&format!("-export const {title} "));
        assert_eq!(is_there, *title == out, "{patch}");
    }
}

fn join(repo: &Repo, team: &mut impl Workers, title: &str) -> Result<()> {
    let waiting = repo.piles()?.piles;
    assert_eq!(waiting.len(), 1, "{title} is not waiting");
    assert_eq!(waiting[0].why, Why::Early);
    assert_eq!(waiting[0].bugs.len(), 1);
    assert_eq!(repo.inspect(waiting[0].bugs[0].run, false)?["title"], title);
    tell(repo, FAR, &[("p", Severity::Medium)])?;
    finish(repo, team)
}

fn finish(repo: &Repo, team: &mut impl Workers) -> Result<()> {
    if repo.automatic()? {
        fs::remove_file(repo.state_dir.join("github.json"))?;
    }
    for _ in 0..ROUNDS_MAX {
        drive_with(repo, team, |_| Ok(()))?;
        wake(repo)?;
    }
    Ok(())
}

fn left_alone(repo: &Repo, gone: &str) -> Result<()> {
    for bug in listed(repo, Kind::Bug)? {
        let is_landed = bug.outcome == Some(Outcome::Landed);
        assert_eq!(
            is_landed,
            bug.words != gone,
            "{}: {:?}",
            bug.words,
            bug.outcome
        );
    }
    assert!(repo.unfinished()?.is_empty() && repo.working()?.is_empty());
    assert!(repo.approvals()?.is_empty());
    Ok(())
}

impl Model for Voice {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let payload = merge_payload(&request)?;
            let told = payload["instructions"].as_str().unwrap_or_default();
            if told.contains("SKEPTICAL REFUTATION") {
                self.note_prompt("judge", &request, &payload);
                let title = payload["evidence"]["claim"]["title"]
                    .as_str()
                    .context("no title")?;
                let why = format!("{OLD} Check {title}.");
                let yes = json!({"approve":true,"reason":"supported","summary":why});
                return Ok(response(yes));
            }
            let evidence = &payload["evidence"];
            if let Some(heads) = payload["cases"].as_array() {
                let writer = evidence["bugs"].is_array() || evidence["claim"].is_object();
                assert!(!heads.is_empty());
                assert!(
                    heads
                        .iter()
                        .all(|head| head.get("writers").is_some() == writer)
                );
            }
            self.ran_neighbor |= payload["passed"].to_string().contains("other.test.ts");
            if evidence["bugs"].is_array() || evidence["claim"].is_object() {
                self.check_repair(told, &request, &payload, evidence)?;
                self.note_prompt("repair", &request, &payload);
                let usage = json!({"input_tokens":10,"output_tokens":5});
                self.cases.push(payload["correction"].clone());
                return Ok(metered_response(self.draft(&titles(evidence)?), usage));
            }
            if told.contains("Write what must hold at every moment") {
                return Ok(response(json!({"invariants":[],"why":"Nothing new."})));
            }
            self.note_prompt("review", &request, &payload);
            let titles = titles(&evidence["proof"])?;
            assert!(told.contains("RAW PROPOSED"), "another question: {told}");
            let is_open = told.contains("still happen with this patch?");
            assert!(
                is_open || told.contains("works less well with it?"),
                "a third voter"
            );
            let due = super::super::panel::assigned_bugs(told, titles.len());
            self.vote(&titles, &due, is_open).map(response)
        })
    }
}

fn titles(evidence: &Value) -> Result<Vec<String>> {
    let own = |claim: &Value| claim["title"].as_str().map(str::to_owned);
    let rows = |key: &str| evidence[key].as_array().into_iter().flatten();
    let bugs = rows("bugs").map(|bug| own(&bug["claim"]));
    let rest = rows("rest").map(|one| own(&one["proof"]["claim"]));
    let first = (evidence["bugs"].is_null()).then(|| own(&evidence["claim"]));
    let all: Option<Vec<_>> = first.into_iter().chain(rest).chain(bugs).collect();
    let all = all.context("a bug without a title")?;
    assert!(!all.is_empty() && all.len() <= TITLES.len());
    Ok(all)
}

impl Voice {
    fn note_prompt(&mut self, kind: &str, request: &Value, payload: &Value) {
        assert!(!kind.is_empty());
        assert!(payload.is_object());
        let mut entry = payload.clone();
        if let Some(messages) = request["messages"].as_array()
            && messages.len() > 3
            && let Some(text) = messages.last().and_then(|msg| msg["content"].as_str())
            && let Some((_, tail)) = text.split_once('\n')
            && let Ok(retry) = serde_json::from_str::<Value>(tail)
            && retry.is_object()
        {
            entry["retry_correction"] = retry;
        }
        self.prompts.push((kind.to_owned(), entry));
    }

    fn check_repair(
        &self,
        told: &str,
        request: &Value,
        payload: &Value,
        evidence: &Value,
    ) -> Result<()> {
        if let Some(bugs) = evidence["bugs"].as_array() {
            assert!(told.starts_with("Repair each entry in evidence.bugs in one patch"));
            assert!(told.contains(&format!("each of the {} bugs", bugs.len())));
            assert!(!told.contains("single proven") && !told.contains("evidence.claim"));
            assert!(!told.contains(r#"{"invariant":"#));
            assert!(told.contains(r#"{"bugs":[{"bug":0"#));
            assert!(payload["judge_reasons"].is_null());
            for (nr, bug) in bugs.iter().enumerate() {
                let claim = &bug["claim"];
                let title = claim["title"].as_str().context("missing title")?;
                assert_eq!(bug["bug"], nr);
                assert_eq!(claim["probe"], probe(title, self.is_cached));
                assert!(bug["failure"].is_string());
                let reasons = bug["judge_reasons"].as_array().context("no reasons")?;
                let why = format!("{OLD} Check {title}.");
                assert!(!reasons.is_empty());
                assert!(reasons.iter().all(|reason| reason == &why));
            }
        } else {
            assert!(told.contains("Fix the single proven bug at its root cause"));
            assert!(!told.contains("evidence.bugs"));
        }
        assert_eq!(told.matches("Return raw JSON only").count(), 1);
        assert!(!told.contains("_max}") && !told.contains("{workflow}"));
        let all = request["messages"].to_string();
        let count = all.matches("export const late").count();
        assert_eq!(count, 1, "an excerpt told {count} times: {all}");
        Ok(())
    }

    fn takes(&mut self, is_due: impl Fn(Quirk) -> bool) -> Option<Quirk> {
        let nr = self.drafted.len();
        let is_now = |(at, quirk): &(usize, Quirk)| *at == nr && is_due(*quirk);
        let at = self.quirks.iter().position(is_now)?;
        assert!(nr > 0);
        Some(self.quirks.remove(at).1)
    }

    fn draft(&mut self, titles: &[String]) -> Value {
        assert!(!titles.is_empty());
        self.drafted.push(titles.len());
        let nr = self.drafted.len();
        let unfixed = self.takes(|quirk| matches!(quirk, Unfixed(_)));
        let wrong = self.takes(|quirk| matches!(quirk, Wrong(_)));
        let is_short = self.takes(|quirk| quirk == Misnumbered).is_some();
        let is_left = |title: &str| matches!(unfixed, Some(Unfixed(own)) if own == title);
        let (mut all, mut bugs) = (vec![], vec![]);
        for (bug, title) in titles.iter().enumerate() {
            if is_left(title) {
                bugs.push(json!({"bug":bug,"unfixed":WHY}));
                continue;
            }
            let is_wrong = matches!(wrong, Some(Wrong(own)) if own == title);
            let due = DUE - nr - usize::from(is_wrong);
            let old = FAR
                .lines()
                .find(|line| line.contains(&format!(" {title} =")));
            let old = old.expect("no such line");
            let new = format!("export const {title} = {due} + {nr}");
            bugs.push(json!({"bug":bug,"pieces":[all.len()],"invariant":rule(title)}));
            all.push(json!({"path":"range.ts","before":old,"after":new}));
        }
        if self.takes(|quirk| quirk == Breaks).is_some() {
            bugs[0]["pieces"] = json!([0, all.len()]);
            let back = "export const three = 3";
            all.push(json!({"path":"range.ts","before":MENDED,"after":back}));
        }
        if self.takes(|q| q == Quirk::Shared).is_some() {
            bugs[0]["pieces"] = json!([0, 1]);
        }
        if is_short {
            bugs.pop();
        }
        if let Some(kind) = self.takes(|q| matches!(q, Quirk::Kept | Quirk::Changing)) {
            let mut tests = "import { test, expect } from 'bun:test'\n\
                import * as range from './range'\n"
                .to_owned();
            if kind == Quirk::Changing {
                tests += "import { existsSync, writeFileSync } from 'node:fs'\n\
                    const drift = range.three !== 10 && existsSync('seen') ? 1 : 0\n\
                    writeFileSync('seen', '')\n";
            }
            let fixed = titles
                .iter()
                .enumerate()
                .filter(|(_, title)| !is_left(title));
            for (at, (nr, title)) in fixed.enumerate() {
                if at > 0 {
                    tests.push('\n');
                }
                let name = format!("{title} is ten");
                let mut value = format!("range.{title}");
                if kind == Quirk::Changing && title == "three" {
                    value += " + drift";
                }
                tests += &format!("test('{name}', () => expect({value}).toBe({DUE}))\n");
                bugs[nr]["test"] = json!(name);
                bugs[nr]["pieces"] = json!([at + 1, 0]);
            }
            all.push(json!({"path":"range.test.ts","before":"","after":tests}));
        }
        assert!(!all.is_empty());
        if titles.len() == 1 {
            return json!({"edits":all,"invariant":rule(&titles[0]),"test":bugs[0]["test"]});
        }
        bugs.reverse();
        json!({"edits":all,"bugs":bugs})
    }

    fn vote(&mut self, titles: &[String], due: &[usize], is_open: bool) -> Result<Value> {
        assert!(!self.drafted.is_empty());
        assert!(!due.is_empty() && due.len() <= titles.len());
        if self.votes.len() == 1 && self.takes(|quirk| quirk == Cut).is_some() {
            return Err(Unavailable("cut").into());
        }
        self.votes.push((is_open, due.len()));
        self.reviewed
            .extend(due.iter().map(|&nr| titles[nr].clone()));
        let is_refusal = |quirk| match is_open {
            true => matches!(quirk, Open(_)),
            false => matches!(quirk, Worse(_)),
        };
        let refusal = self.takes(is_refusal);
        let is_out =
            |title: &str| matches!(refusal, Some(Open(own) | Worse(Some(own))) if own == title);
        let out = due.iter().copied().filter(|&nr| is_out(&titles[nr]));
        let mut out: Vec<_> = out.collect();
        assert_eq!(out.is_empty(), matches!(refusal, None | Some(Worse(None))));
        let yes = json!({"approve":true,"reason":"supported","summary":NEW});
        let no = if !is_open {
            let told = json!({"where":"range.ts:1","who":"a second limit","before":"1","after":"2",
                "worse":true});
            json!({"differences":[told],"approve":false,"reason":"regression","summary":WHY})
        } else {
            let way = json!({"way":"a second limit","where":"range.ts:1","closed":false});
            json!({"ways":[way],"approve":false,"reason":"incomplete","summary":WHY})
        };
        if !is_open {
            if matches!(refusal, Some(Worse(None))) {
                out.extend_from_slice(due);
            }
            let mut vote = if refusal.is_some() { no } else { yes };
            vote["bugs"] = json!(out);
            return Ok(vote);
        }
        if titles.len() == 1 {
            return Ok([yes, no][out.len()].clone());
        }
        let each = due.iter().map(|&nr| {
            let mut own = [&yes, &no][usize::from(out.contains(&nr))].clone();
            own["nr"] = json!(nr);
            own
        });
        Ok(json!({"bugs":each.collect::<Vec<_>>()}))
    }
}

pub(super) fn member_identity() -> Result<()> {
    let dir = tempdir()?;
    let source = project(dir.path(), FAR, &[])?;
    commit(&source, "other.ts", Some(&late(None)))?;
    let list_inst = mixed_rules(&source)?;
    assert!(!list_inst.is_empty());
    list_rule_controls(&source, &list_inst)?;
    let single_inst = single_controls(&source)?;
    assert_ne!(single_inst, list_inst);
    inherited_singleton(&source, &single_inst)
}

fn tell_ruled(repo: &Repo, bugs: &[(&str, Severity)], ruled: &[&str]) -> Result<()> {
    assert!(!bugs.is_empty() && !ruled.is_empty());
    under_rule(repo)?;
    let by = "UPDATE line SET added_by = ?1 WHERE words = 'Each number is ten.'";
    assert_eq!(repo.write(by, [MODELS[0]])?, 2);
    tell(repo, FAR, bugs)?;
    let sql = "UPDATE line SET parent = (SELECT id FROM line WHERE kind = 'files'
        AND words = 'Each number is ten.') WHERE kind = 'bug' AND words = ?1";
    for title in ruled {
        assert_eq!(repo.write(sql, [title])?, 1);
    }
    Ok(())
}

fn prompts_of<'a>(voice: &'a Voice, kind: &str) -> Vec<&'a Value> {
    assert!(!kind.is_empty());
    let found: Vec<_> = voice
        .prompts
        .iter()
        .filter(|(own, _)| own == kind)
        .map(|(_, payload)| payload)
        .collect();
    assert!(!found.is_empty(), "missing {kind} prompts");
    found
}

fn mixed_rules(source: &Repo) -> Result<String> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    tell_ruled(&repo, &ordinary(), &["one"])?;
    let mut workers = team(vec![])?;
    prove(&repo, &mut workers, TITLES.len())?;
    let judges = prompts_of(&workers.model, "judge");
    assert_eq!(judges.len(), TITLES.len());
    let ruled: Vec<_> = judges
        .iter()
        .filter_map(|p| p["request"].as_str())
        .collect();
    assert_eq!(ruled.len(), 1);
    assert!(ruled[0].starts_with("This work is about one invariant"));
    assert!(!ruled[0].contains("Repair every bug in evidence.bugs"));
    assert!(!ruled[0].contains("\"bugs\":"));
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut workers)?.context("no mixed repair")?;
    assert_eq!(
        run.outcome,
        Outcome::Ready,
        "{}",
        repo.inspect(run.ticket.id, false)?
    );
    let repairs = prompts_of(&workers.model, "repair");
    assert_eq!(repairs.len(), 1);
    let req = repairs[0]["request"]
        .as_str()
        .context("missing mixed request")?;
    assert!(req.starts_with(MIXED_PREFIX), "{req}");
    let rest = req
        .strip_prefix(MIXED_PREFIX)
        .context("missing mixed prefix")?;
    assert!(
        rest.starts_with("This work is about one invariant"),
        "{rest}"
    );
    assert!(rest.contains("\"bugs\":[0]"), "{rest}");
    assert!(rest.contains("Each number is ten."), "{rest}");
    let inst = repairs[0]["instructions"]
        .as_str()
        .context("missing list instructions")?;
    assert!(!inst.contains("prior.repaired"), "{inst}");
    let reviews = prompts_of(&workers.model, "review");
    assert!(reviews.len() >= 2);
    let expected_review = rest.replace(",\"harm\":\"medium\"", "");
    for review in reviews {
        let rreq = review["request"]
            .as_str()
            .context("missing mixed review request")?;
        assert!(
            !rreq.contains("Repair every bug in evidence.bugs"),
            "{rreq}"
        );
        assert_eq!(rreq, expected_review);
    }
    Ok(inst.to_owned())
}

fn list_rule_controls(source: &Repo, list_inst: &str) -> Result<()> {
    for shared in [true, false] {
        let dir = tempdir()?;
        let repo = duplicate(&source.root, dir.path())?;
        if shared {
            tell_ruled(&repo, &ordinary(), &TITLES)?;
        } else {
            tell(&repo, FAR, &ordinary())?;
        }
        prove(&repo, &mut team(vec![])?, TITLES.len())?;
        let (_, workers) = ready(&repo, vec![], &[3])?;
        let repairs = prompts_of(&workers.model, "repair");
        assert_eq!(repairs.len(), 1);
        assert_eq!(repairs[0]["instructions"].as_str(), Some(list_inst));
        if shared {
            let req = repairs[0]["request"]
                .as_str()
                .context("missing shared request")?;
            assert!(!req.contains("Repair every bug in evidence.bugs"), "{req}");
            assert!(req.starts_with("This work is about one invariant"), "{req}");
            assert!(req.contains("\"bugs\":[0,1,2]"), "{req}");
        } else {
            assert!(repairs[0].get("request").is_none());
        }
    }
    Ok(())
}

fn single_controls(source: &Repo) -> Result<String> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    tell_ruled(&repo, &[("one", Severity::Critical)], &["one"])?;
    let mut workers = team(vec![(1, Wrong("one"))])?;
    prove(&repo, &mut workers, 1)?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let run = controller.round(&mut workers)?.context("no single retry")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert_eq!(workers.model.drafted, [1, 1]);
    let repairs = prompts_of(&workers.model, "repair");
    assert_eq!(repairs.len(), 2);
    let inst = repairs[0]["instructions"]
        .as_str()
        .context("missing single instructions")?;
    assert!(!inst.contains("evidence.bugs") && !inst.contains("prior.repaired"));
    let req = repairs[0]["request"]
        .as_str()
        .context("missing single request")?;
    assert!(req.starts_with("This work is about one invariant"), "{req}");
    assert!(!req.contains("Repair every bug in evidence.bugs") && !req.contains("\"bugs\":"));
    assert!(repairs[0]["correction"].is_null());
    assert_eq!(repairs[1]["instructions"].as_str(), Some(inst));
    assert_eq!(repairs[1]["request"].as_str(), Some(req));
    let retry = &repairs[1]["retry_correction"];
    let prior = retry["prior"]
        .as_object()
        .context("missing single retry prior")?;
    assert!(prior.get("replace_patch").is_some_and(Value::is_object));
    assert!(prior.get("repaired").is_none(), "{retry}");
    assert!(prior.get("rule").is_none(), "{retry}");
    assert_eq!(prior.len(), 1, "{retry}");
    Ok(inst.to_owned())
}

fn inherited_singleton(source: &Repo, single_inst: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    tell_ruled(
        &repo,
        &[("one", Severity::High), ("two", Severity::High)],
        &["two"],
    )?;
    prove(&repo, &mut team(vec![])?, 2)?;
    let mut workers = team(vec![(2, Quirk::Kept)])?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let task = controller
        .pick(&mut Held::new(), MODELS)?
        .context("no pair draft")?;
    assert!(controller.work(task, &mut workers)?.is_continue());
    assert_eq!(workers.model.drafted, [2]);
    hardening::switch_on(&repo)?;
    let sql = "UPDATE line SET outcome = 'declined' WHERE kind = 'invariant'
        AND words = 'Each number is ten.'";
    assert_eq!(repo.write(sql, [])?, 1);
    drive_with(&repo, &mut workers, |_| Ok(()))?;
    assert_eq!(workers.model.drafted, [2, 1]);
    let repairs = prompts_of(&workers.model, "repair");
    assert_eq!(repairs.len(), 2);
    assert_eq!(repairs[1]["evidence"]["claim"]["title"], "one");
    assert_eq!(repairs[1]["instructions"].as_str(), Some(single_inst));
    let told = &repairs[1]["correction"];
    assert_eq!(told["prior"]["repaired"], json!(["one", "two"]));
    let rule = told["prior"]["rule"]
        .as_str()
        .context("missing repaired rule")?;
    assert!(
        rule.contains("prior.repaired") && rule.contains("duplicate titles"),
        "{rule}"
    );
    assert!(!rule.contains("evidence.bugs"), "{rule}");
    let error = told["patch_error"]
        .as_str()
        .context("missing patch error")?;
    assert!(
        !error.contains("are out") && !error.contains("evidence.bugs"),
        "{error}"
    );
    for bug in listed(&repo, Kind::Bug)? {
        assert_eq!(bug.outcome == Some(Outcome::Landed), bug.words == "one");
    }
    Ok(())
}
