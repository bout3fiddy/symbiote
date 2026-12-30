use super::*;
use intent::{Answers, answers, commit, round, sources as start, tried};
use invariants::end;
use std::collections::BTreeSet;
use symbiote_core::Severity::{self, Critical, High, Low};
use symbiote_core::line::{Kind, Last, Rank, STANDING, Seats, Waiting, line_up};
use symbiote_engine::line::{AGENT, Body, Bug, Draft, Files, IDLE, Place, Progress, Row, SYMBIOTE};
use symbiote_providers::catalog::MODELS;

const OTHER: &str = "other.ts";
const RANGE: &str = "range.ts";
const THIRD: &str = "third.ts";
const HOW: &str = "The number is clamped, then shown.";
const FINDER: &str = "finder";
const NOTHING: Answers = |_, _, _| json!({"behaviours":[],"finding":null});

pub(super) fn replay() -> Result<()> {
    in_turn();
    shared();
    priced()?;
    bounded_wait()?;
    full_batch()?;
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    filled(&repo)?;
    cut_off(&repo)?;
    busy(&repo)?;
    back(&repo)?;
    looked_at(&repo)?;
    given_up(&repo)?;
    declined(&repo)?;
    gone(&repo)?;
    weighed()?;
    changed_first()?;
    asked_once()?;
    once_more()?;
    unread_first()?;
    older_search()
}

fn bounded_wait() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    for _ in 0..2 {
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
    }
    let oldest = looks(&repo, true)?.remove(0).0;
    repo.mark(&[oldest.parent.context("no rule")?], Some(Low), None, None)?;
    let oldest = oldest.id;
    let new = rule(&repo, "The limit holds.", Low)?;
    let first = found(&repo, new, &[OTHER])?;
    let critical = rule(&repo, "The count holds.", Critical)?;
    for turn in 3..=8 {
        assert!(found(&repo, critical, &[RANGE])? > oldest);
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        let run = repo.inspect(repo.last_run()?, false)?;
        match turn {
            4 => assert_eq!(run["run"]["row"], first, "repeats shut out a new rule"),
            8 => assert_eq!(run["run"]["row"], oldest),
            _ => assert_eq!(run["run"]["search"]["harm"], "critical", "turn {turn}"),
        }
    }
    Ok(())
}

fn shared() {
    let mut searches = symbiote_core::economy::Searches::default();
    let (a, b) = (["src/a".to_owned()], ["src/b".to_owned()]);
    searches.record(1, High, &a, 1.0, 1.0);
    searches.record(2, High, &b, 0.0, 1.0);
    let won = searches.rate(1, High, &a);
    let lost = searches.rate(2, High, &b);
    assert!((won - 0.4).abs() < 1e-10);
    assert!((lost - 0.2).abs() < 1e-10);
}

fn priced() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    for _ in 0..3 {
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
    }
    let ((rule, file), _) = hunted(&repo)?;
    assert_eq!(file, RANGE);
    for (id, hunt) in [(4, 1), (5, 3)] {
        let mut bug = resume::found(sample(Runtime::Bun), None)?;
        bug.hunt = Some(hunt);
        bug.harm = Some(High);
        let bug = repo.add_row(&bug.draft())?;
        let mut proof = repo.inspect(hunt, false)?;
        let mut stage = proof["stages"][0].clone();
        let mut judge = stage.clone();
        stage["action"] = json!("prove");
        stage["result"] = json!("reproduced");
        judge["action"] = json!("judge");
        judge["result"] = json!("approved");
        proof["stages"] = json!([stage, judge]);
        proof["run"] = json!({"id":id,"bug":bug,"base":repo.base()?,"target":OTHER});
        keep(&repo, &proof)?;
        end(&repo, bug, "rejected", id)?;
    }
    let cost = "UPDATE stage SET record = json_set(record, '$.meter.calls', json('[]'),
        '$.meter.estimated_nano_usd', iif(run = 1, 5000000, 1000000),
        '$.duration_ms', iif(run = 3, 900000, 1))";
    assert_eq!(repo.write(cost, [])?, 7);
    let cold = found(&repo, rule, &[OTHER])?;
    let hot = found(&repo, rule, &[RANGE])?;
    let offered = || repo.offered(symbiote_engine::now_ms()?);
    assert!(cold < hot);
    assert_eq!(offered()?[0].id, hot, "ignored serious finds per dollar");
    let fresh = self::rule(&repo, "It is exact.", High)?;
    let older = found(&repo, fresh, &[OTHER])?;
    let newer = found(&repo, fresh, &[RANGE])?;
    let first = |a, b| -> Result<_> {
        let rows = offered()?;
        Ok(rows
            .into_iter()
            .find(|row| [a, b].contains(&row.id))
            .map(|row| row.id))
    };
    assert_eq!(
        first(older, newer)?,
        Some(newer),
        "ignored other rules on the file"
    );
    let note = "UPDATE run SET record = json_set(record, '$.feedback', ?1) WHERE id = 5";
    assert_eq!(repo.write(note, ["false-positive"])?, 1);
    assert_eq!(first(cold, hot)?, Some(cold), "credited a false alarm");
    assert_eq!(repo.write(note, ["useful"])?, 1);
    let price = "UPDATE stage SET record = json_set(record,
        '$.meter.estimated_nano_usd', 1000000000) WHERE run = 5";
    assert_eq!(repo.write(price, [])?, 2);
    assert_eq!(first(cold, hot)?, Some(cold), "ignored the cost of proof");
    assert_eq!(first(older, newer)?, Some(older));
    many_places(&repo, fresh, older)
}

fn many_places(repo: &Repo, rule: u64, older: u64) -> Result<()> {
    let extra = "INSERT INTO line (kind, parent, words, body, same, added_by)
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < 10000)
        SELECT 'files', ?1, 'near', json_set(body, '$.files[0].path', 'next/' || i),
            i, added_by FROM n JOIN line ON id = ?2";
    assert_eq!(repo.write(extra, (rule, older))?, 10_000);
    let places = repo.offered(symbiote_engine::now_ms()?)?;
    assert!(places.len() > 10_000);
    assert!(places.iter().take(5).any(|row| row.id == older));
    Ok(())
}

fn full_batch() -> Result<()> {
    use symbiote_core::line::OPEN_MAX;
    use symbiote_engine::line::{add, withdraw};
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let fill = "INSERT INTO line (kind, words, body, same, added_by)
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < ?1)
        SELECT 'bug', 'old', '{}', i, 'agent' FROM n";
    assert_eq!(repo.write(fill, [OPEN_MAX])?, OPEN_MAX as usize);
    let draft = |words: &str| Draft {
        words: words.into(),
        parent: None,
        run: None,
        body: Body::Bug(Bug::default()),
        added_by: SYMBIOTE.into(),
    };
    let batch = |retire| {
        repo.store().change(|db| {
            let first = add(db, &draft("first"))?;
            assert_eq!(add(db, &draft("first"))?, first);
            if retire {
                withdraw(db, 1, Outcome::Stale)?;
            }
            Ok(first)
        })
    };
    let too_many = batch(false).err().context("accepted an extra row")?;
    assert!(too_many.to_string().contains("open already"));
    assert_eq!(batch(true)?, u64::from(OPEN_MAX) + 1);
    Ok(())
}

fn waits(id: u64, is_again: bool, harm: Severity) -> Waiting {
    Waiting {
        id,
        kind: Kind::Files,
        run: None,
        tries: 0,
        looks: 0,
        after: None,
        is_spare: false,
        added_ms: 0,
        misses: 0,
        step: Action::Hunt,
        is_behind: false,
        rank: [Rank::Own, Rank::Asked][usize::from(id == 9)],
        is_idle: false,
        is_wide: false,
        security: false,
        is_again,
        is_urgent: false,
        collecting_since_ms: None,
        rest_until_ms: None,
        harm: Some(harm),
    }
}

fn in_turn() {
    let row = waits;
    let (first, again) = (false, true);
    let empty = Seats::new(vec![], 1);
    let rows = [
        row(1, first, Low),
        row(2, first, High),
        row(3, again, High),
        row(4, again, Critical),
        row(5, again, High),
        row(6, again, High),
        row(7, again, Low),
        row(8, again, Low),
        row(9, again, Low),
    ];
    let ids = line_up(rows.to_vec(), &empty, Last::default()).into_iter();
    let order = [9, 4, 2, 3, 5, 6, 1, 7, 8];
    assert_eq!(ids.map(|row| row.id).collect::<Vec<_>>(), order);
    for look in [first, again] {
        let mut rows: Vec<_> = (10..60).map(|id| row(id, look, High)).collect();
        let kind = Kind::Invariant;
        rows.push(Waiting {
            kind,
            step: Action::Find,
            ..row(1, first, High)
        });
        let lined = line_up(rows, &empty, Last::default());
        let is_open = lined.iter().any(|row| row.kind == kind);
        assert!(is_open, "file searches held up find");
    }
    let looked = [
        (1, 5, 0, Critical),
        (2, 4, 0, High),
        (3, 3, 0, Low),
        (4, 0, 0, High),
        (5, 9, 0, Critical),
        (6, 9, 2, Critical),
    ];
    let looked = looked.map(|(id, looks, after, harm)| Waiting {
        looks,
        after: (after > 0).then_some(10),
        ..row(id, looks > 3, harm)
    });
    let ids = line_up(looked.to_vec(), &empty, Last::default());
    let ids = ids.iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(ids, [1, 5, 6, 2, 4, 3], "severity before ticket");
}

fn next(repo: &Repo, answers: Answers) -> Result<(&'static str, Value)> {
    let before = repo.rows(None, None)?;
    let (plan, first) = repo.first(repo.discover(None)?, MODELS)?;
    let (step, row) = first.context("nothing waits")?;
    assert_eq!(repo.rows(None, None)?, before, "a dry run changed the line");
    let done = round(repo, answers)?.1.remove(0);
    let run = &repo.inspect(repo.last_run()?, false)?["run"];
    assert_eq!(
        (json!(step), json!([row.id, plan.target])),
        (json!(done.0), json!([run["row"], run["target"]])),
        "a dry run told of something else"
    );
    Ok(done)
}

fn listed(repo: &Repo, kind: Kind) -> Result<Vec<Row>> {
    let mut rows = repo.rows(Some(kind), None)?;
    rows.reverse();
    Ok(rows)
}

fn looks(repo: &Repo, is_open: bool) -> Result<Vec<(Row, Files)>> {
    let rows = listed(repo, Kind::Files)?.into_iter();
    let rows = rows.filter(|row| !is_open || row.state == Progress::Waiting);
    let looks = rows.map(|row| match &row.body {
        Body::Files(place) => Ok((row.clone(), place.clone())),
        _ => bail!("no files"),
    });
    looks.collect()
}

fn open(repo: &Repo) -> Result<Vec<(String, String)>> {
    let mut open = vec![];
    for (row, place) in looks(repo, true)? {
        let is_now = |file: &&Place| {
            let version = repo.git(&["rev-parse", &format!("HEAD:{}", file.path)]);
            version.is_ok_and(|version| version == file.oid)
        };
        assert!(
            place.files.iter().all(|file| is_now(&file)),
            "an old version waits"
        );
        let paths: Vec<_> = place.files.iter().map(|file| &*file.path).collect();
        open.push((paths.join(" "), row.words));
    }
    Ok(open)
}

fn both(paths: &[&str]) -> Vec<(String, String)> {
    let rows = paths
        .iter()
        .flat_map(|path| STANDING.map(|(_, rule)| (*path, rule)));
    rows.map(|(path, rule)| (path.into(), rule.into()))
        .collect()
}

fn filled(repo: &Repo) -> Result<()> {
    learn(repo)?;
    let rules = listed(repo, Kind::Invariant)?;
    let rules: Vec<_> = rules.iter().map(|row| (&*row.words, row.outcome)).collect();
    assert_eq!(
        rules,
        STANDING.map(|(_, words)| (words, Some(Outcome::Written)))
    );
    assert_eq!(
        open(repo)?,
        both(&[OTHER, RANGE]),
        "the newest change is not first"
    );
    for told in ["break core correctness", "trust-boundary and guard"] {
        let (step, asked) = next(repo, answers)?;
        let asked = asked.to_string();
        assert_eq!(step, "hunt");
        assert!(asked.contains(told), "not the look that was due");
        assert!(!asked.contains("one invariant that must hold"));
    }
    assert_eq!(open(repo)?, both(&[RANGE]));
    Ok(())
}

fn cut_off(repo: &Repo) -> Result<()> {
    commit(repo, THIRD, Some("export const third = 3\n"))?;
    touch(repo, RANGE)?;
    let before = repo.rows(None, None)?;
    let cut = "CREATE TRIGGER cut_off AFTER INSERT ON line WHEN NEW.words LIKE 'Nobody%'
        BEGIN SELECT raise(ABORT, 'cut off'); END";
    repo.write(cut, [])?;
    assert!(tried(repo, answers)?.0.is_err());
    repo.write("DROP TRIGGER cut_off", [])?;
    assert_eq!(repo.rows(None, None)?, before, "half of a change was kept");
    for _ in 0..2 {
        learn(repo)?;
        assert_eq!(open(repo)?, both(&[RANGE, THIRD]), "a look lost its place");
        assert_eq!(looks(repo, false)?.len(), 6, "one version, two rows");
    }
    Ok(())
}

fn touch(repo: &Repo, path: &str) -> Result<()> {
    let text = repo.git(&["show", &format!("HEAD:{path}")])?;
    let nr = repo.git(&["rev-list", "--count", "HEAD"])?;
    commit(repo, path, Some(&format!("{text}\n// {nr}\n")))
}

fn finish(repo: &Repo, row: u64) -> Result<()> {
    let sql = "UPDATE line SET state = 'done', outcome = 'no_finding'
        WHERE id = ?1 AND state = 'taken'";
    assert_eq!(repo.write(sql, [row])?, 1);
    learn(repo)
}

fn busy(repo: &Repo) -> Result<()> {
    let waiting = looks(repo, true)?;
    let (changed, lost) = (waiting[0].0.id, waiting[2].0.id);
    end(repo, changed, "taken", 1)?;
    end(repo, lost, "taken", 1)?;
    let third = repo.git(&["show", &format!("HEAD:{THIRD}")])?;
    touch(repo, RANGE)?;
    commit(repo, THIRD, None)?;
    learn(repo)?;
    let mut rest = both(&[RANGE]);
    let first = rest.remove(0);
    assert_eq!(open(repo)?, rest, "looked at twice at once");
    finish(repo, changed)?;
    rest.push(first);
    assert_eq!(open(repo)?, rest, "a change during a look was lost");
    finish(repo, lost)?;
    assert_eq!(open(repo)?, rest, "a lost file waits");
    let ends = looks(repo, false)?.into_iter().map(|(row, _)| row);
    let ends = ends.filter(|row| row.id == lost).map(|row| row.outcome);
    assert_eq!(ends.collect::<Vec<_>>(), [Some(Outcome::Stale)]);
    commit(repo, THIRD, Some(&third))?;
    learn(repo)?;
    rest.extend(both(&[THIRD]));
    assert_eq!(open(repo)?, rest, "nobody looks at a file that came back");
    Ok(())
}

fn back(repo: &Repo) -> Result<()> {
    let first = "export const third = 3\n";
    for text in [first, "export const third = 4\n", first] {
        commit(repo, THIRD, Some(text))?;
        learn(repo)?;
        let of_third = looks(repo, true)?.into_iter();
        let of_third: Vec<_> = of_third
            .filter(|(_, place)| place.files[0].path == THIRD)
            .collect();
        assert_eq!(of_third.len(), 2, "nobody looks at the way back");
        for (row, _) in of_third {
            end(repo, row.id, "no_finding", 1)?;
        }
    }
    learn(repo)?;
    assert!(open(repo)?.iter().all(|(path, _)| path != THIRD));
    Ok(())
}

fn rule(repo: &Repo, words: &str, harm: Severity) -> Result<u64> {
    let rule = repo.add_row(&Draft {
        parent: None,
        words: words.into(),
        body: Body::rule(None, harm, vec![]),
        added_by: FINDER.into(),
        run: None,
    })?;
    end(repo, rule, "written", 1)?;
    Ok(rule)
}

fn found(repo: &Repo, rule: u64, paths: &[&str]) -> Result<u64> {
    let place = |path: &&str| -> Result<Place> {
        let (path, why) = ((*path).to_owned(), format!("{path} decides"));
        let oid = repo.git(&["rev-parse", &format!("HEAD:{path}")])?;
        Ok(Place { path, oid, why })
    };
    let files = paths.iter().map(place).collect::<Result<_>>()?;
    repo.add_row(&Draft {
        parent: Some(rule),
        words: repo.above(rule)?[0].words.clone(),
        body: Body::Files(Files {
            how: HOW.into(),
            files,
            read: None,
        }),
        added_by: FINDER.into(),
        run: None,
    })
}

fn looked_at(repo: &Repo) -> Result<()> {
    let seen = rule(repo, "It adds up.", Critical)?;
    for paths in [&[OTHER, RANGE][..], &[RANGE, OTHER], &[RANGE]] {
        let place = found(repo, seen, paths)?;
        end(repo, place, "no_finding", 1)?;
    }
    let fresh = rule(repo, "It is shown.", Low)?;
    let fresh = found(repo, fresh, &[RANGE, OTHER])?;
    for _ in 0..2 {
        touch(repo, RANGE)?;
        learn(repo)?;
        open(repo)?;
        let all = looks(repo, false)?.into_iter();
        let all: Vec<_> = all.filter(|(row, _)| row.parent == Some(seen)).collect();
        let (old, new) = all.split_at(3);
        let is_kept = |row: &Row| row.outcome == Some(Outcome::NoFinding);
        assert!(old.iter().all(|(row, _)| is_kept(row)), "forgot a look");
        let [(first, both), (second, one)] = new else {
            bail!("{} looks at two places", new.len())
        };
        assert_eq!((both.files.len(), one.files.len()), (2, 1));
        assert_eq!((&*first.added_by, &*both.how), (SYMBIOTE, HOW));
        assert_eq!(both.files[0].why, "range.ts decides");
        let offered = repo.offered(u64::MAX >> 1)?;
        let order: Vec<_> = offered.iter().map(|row| (row.id, row.is_again)).collect();
        assert_eq!(order[..2], [(first.id, true), (second.id, true)]);
        assert_eq!(order.last(), Some(&(fresh, false)));
        assert!(order[2..order.len() - 1].iter().all(|(_, again)| *again));
    }
    Ok(())
}

fn given_up(repo: &Repo) -> Result<()> {
    let asked = rule(repo, "It stays.", Low)?;
    let place = found(repo, asked, &[THIRD])?;
    end(repo, place, "interrupted", 1)?;
    let third = repo.git(&["show", &format!("HEAD:{THIRD}")])?;
    for text in ["export const third = 9\n", &format!("{third}\n")] {
        commit(repo, THIRD, Some(text))?;
        learn(repo)?;
    }
    let row = repo.above(asked)?.remove(0);
    let again = Draft {
        parent: row.parent,
        words: row.words,
        body: row.body,
        added_by: AGENT.into(),
        run: None,
    };
    assert_eq!(repo.add_row(&again)?, asked);
    let mut waiting = looks(repo, true)?;
    waiting.retain(|(row, _)| row.parent == Some(asked));
    assert_eq!(waiting.len(), 1, "the same look twice");
    end(repo, waiting[0].0.id, "no_finding", 1)
}

fn declined(repo: &Repo) -> Result<()> {
    let wrong = rule(repo, "It never ends.", Low)?;
    let place = found(repo, wrong, &[RANGE])?;
    end(repo, place, "no_finding", 1)?;
    let declined = "UPDATE line SET outcome = 'declined' WHERE id = ?1";
    assert_eq!(repo.write(declined, [wrong])?, 1);
    touch(repo, RANGE)?;
    learn(repo)?;
    let open = looks(repo, true)?.into_iter().map(|(row, _)| row.parent);
    assert!(
        open.into_iter().all(|rule| rule != Some(wrong)),
        "a wrong rule is due"
    );
    Ok(())
}

fn weighed() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let policy = repo.root.join(".git/policy.json");
    let areas = json!({"areas":[{"path":RANGE,"weight":2}]});
    fs::write(&policy, areas.to_string())?;
    repo.policy(Some(&policy))?;
    learn(&repo)?;
    assert_eq!(open(&repo)?, both(&[RANGE, OTHER]), "forgot the weight");
    Ok(())
}

fn changed_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    touch(&repo, RANGE)?;
    learn(&repo)?;
    for _ in STANDING {
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
    }
    assert_eq!(open(&repo)?, both(&[OTHER]));
    for (words, harm, path, fix) in [
        ("It is mended.", Critical, RANGE, Some("landed")),
        ("It is broken.", High, RANGE, Some("rejected")),
        ("It is shown.", High, OTHER, None),
        ("It is small.", Low, RANGE, Some("rejected")),
        ("It is new.", Critical, OTHER, None),
    ] {
        let place = found(&repo, rule(&repo, words, harm)?, &[path])?;
        let Some(fix) = fix else { continue };
        end(&repo, place, "written", 1)?;
        let bug = resume::found(sample(Runtime::Bun), None)?.draft();
        let parent = Some(place);
        end(&repo, repo.add_row(&Draft { parent, ..bug })?, fix, 1)?;
        if fix == "landed" {
            let look = repo.above(place)?.swap_remove(0);
            repo.add_row(&Draft {
                parent: look.parent,
                words: look.words,
                body: look.body,
                added_by: SYMBIOTE.into(),
                run: None,
            })?;
        }
    }
    touch(&repo, RANGE)?;
    learn(&repo)?;
    let [first, second] = [OTHER, RANGE].map(|path| both(&[path]));
    let own = |(words, path): (&str, &str)| (path.to_owned(), words.to_owned());
    let mut due = [("It is mended.", RANGE), ("It is new.", OTHER)]
        .map(own)
        .to_vec();
    due.extend(first);
    due.push(own(("It is shown.", OTHER)));
    due.extend(second);
    due.push(own(("It is broken.", RANGE)));
    due.push(own(("It is small.", RANGE)));
    let offered = repo.offered(u64::MAX >> 1)?.into_iter();
    let offered = offered.filter(|row| row.kind == Kind::Files).map(|row| {
        let row = repo.above(row.id)?.swap_remove(0);
        match row.body {
            Body::Files(place) => Ok((place.files[0].path.clone(), row.words)),
            _ => bail!("no files"),
        }
    });
    assert_eq!(offered.collect::<Result<Vec<_>>>()?, due);
    let general = "UPDATE line SET state = 'done', outcome = 'stale' WHERE kind = 'files'
        AND state = 'waiting' AND parent NOT IN (SELECT id FROM line
            WHERE kind = 'invariant' AND added_by = 'symbiote')";
    assert_eq!(repo.write(general, [])?, 5);
    for path in [OTHER, OTHER, RANGE, RANGE] {
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        assert_eq!(hunted(&repo)?.0.1, path, "older equal claims first");
    }
    Ok(())
}

fn hunted(repo: &Repo) -> Result<((u64, String), String)> {
    let run = repo.inspect(repo.last_run()?, false)?;
    let row = run["run"]["row"].as_u64().context("a hunt of no row")?;
    let model = &run["stages"][0]["meter"]["model"];
    let place = repo.above(row)?.remove(0);
    let rule = place.parent;
    let Body::Files(place) = place.body else {
        bail!("hunted without files")
    };
    let search = &run["run"]["search"];
    assert_eq!(search["rule"], json!(rule));
    assert_eq!(run["run"]["finder"], *model);
    for file in place.files {
        assert_eq!(search["files"][file.path], file.oid);
    }
    let model = model.as_str().context("no model")?;
    let file = run["run"]["target"].as_str().context("no file")?;
    Ok(((rule.context("no rule")?, file.into()), model.into()))
}

fn asked_once() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    learn(&repo)?;
    let seen = "UPDATE line SET state = 'done', outcome = 'written' WHERE kind = 'files'";
    assert_eq!(repo.write(seen, [])?, 2 * STANDING.len());
    let add = |parent, words: &str, body, added_by: &str| {
        repo.add_row(&Draft {
            parent,
            words: words.into(),
            body,
            added_by: added_by.into(),
            run: None,
        })
    };
    let asked = add(None, "It is asked.", Body::rule(None, Low, vec![]), AGENT)?;
    let written = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(written, [asked])?, 1);
    let first = found(&repo, asked, &[OTHER])?;
    let mut look = first;
    for words in ["It is loud.", "It is slow."] {
        add(None, words, Body::Bug(Bug::default()), IDLE)?;
    }
    let mut turns = vec![];
    for _ in 0..5 {
        let hunts = repo.hunts_today()?;
        let step = next(&repo, answers)?.0;
        let run = repo.inspect(repo.last_run()?, false)?;
        let row = run["run"]["row"].as_u64().context("a round of no row")?;
        let top = repo.above(row)?.pop().context("no row")?;
        turns.push((step, top.words));
        if row != look {
            continue;
        }
        let is_counted = repo.hunts_today()? > hunts;
        assert_eq!(is_counted, look != first, "a look at what was asked for");
        let body = repo.above(look)?.swap_remove(0).body;
        look = add(Some(asked), "It is asked.", body, SYMBIOTE)?;
    }
    let turns: Vec<_> = turns.iter().map(|(_, words)| &**words).collect();
    let [asked, loud, slow] = ["It is asked.", "It is loud.", "It is slow."];
    assert_eq!(turns, [loud, asked, loud, asked, slow], "whose turn it is");
    Ok(())
}

fn once_more() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, OTHER, None)?;
    learn(&repo)?;
    let newest = |sql: &str, rule: u64| {
        let sql = format!(
            "UPDATE line SET {sql} WHERE id = (SELECT max(id) FROM line WHERE parent = ?1)"
        );
        repo.write(&sql, [rule])
    };
    let rules: Vec<_> = listed(&repo, Kind::Invariant)?
        .iter()
        .map(|row| row.id)
        .collect();
    let mut seen = BTreeSet::new();
    for look in 0..2 * MODELS.len() {
        let rule = rules[*[0, 1, 1, 0].get(look).unwrap_or(&((look + 1) % 2))];
        match look {
            2 => newest("state = 'taken', outcome = NULL", rules[0])?,
            3 => newest("state = 'done', outcome = 'no_finding'", rules[0])?,
            4 => newest("outcome = 'interrupted'", rules[0])?,
            5 => {
                commit(&repo, "more.md", Some("Nothing to promise.\n"))?;
                assert_eq!(next(&repo, NOTHING)?.0, "read", "a second look went first");
                0
            }
            6 => newest("body = json_set(body, '$.read', 0)", rules[1])?,
            _ => 0,
        };
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        let hunt = hunted(&repo)?;
        assert_eq!(hunt.0.0, rule, "look {look} is at the wrong place");
        assert!(seen.insert(hunt), "a model looked twice");
    }
    assert!(repo.first(repo.discover(None)?, MODELS)?.1.is_none());
    let (end, asked) = tried(&repo, NOTHING)?;
    assert!(asked.is_empty(), "{asked:?}");
    assert_eq!(end.err().context("a hunt")?.to_string(), "no work");
    let hunts = repo.hunts_today()? as usize;
    assert_eq!(hunts, 2 * MODELS.len(), "a round for nothing");
    let shown = repo.invariants(100)?;
    let shown = shown["invariants"].as_array().context("no list")?;
    for rule in shown {
        let counts = (&rule["looks_total"], &rule["files_seen"]);
        assert_eq!(
            counts,
            (&json!(MODELS.len()), &json!(1)),
            "an earlier look is lost"
        );
    }
    touch(&repo, RANGE)?;
    assert_eq!(
        next(&repo, NOTHING)?.0,
        "hunt",
        "a change that nobody looks at"
    );
    Ok(())
}

fn unread_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let text = repo.git(&["show", &format!("HEAD:{RANGE}")])?;
    let long = format!("{text}\n{}", "// more\n".repeat(4200));
    commit(&repo, RANGE, Some(&long))?;
    touch(&repo, OTHER)?;
    learn(&repo)?;
    let short: Answers = |_, tries, _| {
        assert_eq!(tries, 0, "sent back");
        json!({"finding":null,"covered":"Checked limits."})
    };
    let whole: Answers = |_, tries, _| match tries {
        0 => json!({"command":"cat range.ts"}),
        _ => json!({"finding":null}),
    };
    let look = |answers| next(&repo, answers).and_then(|_| hunted(&repo));
    let first = [short; 4]
        .map(look)
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let partly = "UPDATE line SET body = iif(run = 2, json_remove(body, '$.read'),
        json_set(body, '$.read', run = 1)) WHERE kind = 'files' AND run IS NOT NULL";
    assert_eq!(repo.write(partly, [])?, 4);
    let read: Vec<_> = looks(&repo, false)?
        .iter()
        .map(|look| look.1.read)
        .collect();
    assert_eq!(read, [Some(1), None, Some(0), Some(0)]);
    for (prior, hunter) in first {
        let (place, model) = look(whole)?;
        assert_eq!(place, prior, "coverage overrode the ticket");
        assert_ne!(model, hunter, "the same model again");
    }
    let known = looks(&repo, false)?;
    assert!(known[4..].iter().all(|look| look.1.read == Some(1)));
    Ok(())
}

fn older_search() -> Result<()> {
    let lives = [
        ("waits", None),
        ("is tried again", Some(3)),
        ("is copied", Some(2)),
    ];
    abreast(&lives, |&(way, version)| {
        let dir = tempdir()?;
        let repo = intent::start(dir.path())?;
        for _ in 0..2 {
            assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        }
        let older = "UPDATE run SET record = iif(?2 IS NULL,
                json_remove(record, '$.knobs.find_version'),
                json_set(record, '$.knobs.find_version', ?2)) WHERE id = ?1";
        assert_eq!(repo.write(older, (1, version))?, 1);
        let own = rule(&repo, "It holds.", Critical)?;
        let over = rule(&repo, "It is over.", High)?;
        let twin = rule(&repo, "It lasts.", High)?;
        let newer = "UPDATE line SET run = 2 WHERE id = ?1";
        assert_eq!(repo.write(newer, [twin])?, 1);
        found(&repo, twin, &[RANGE])?;
        let place = found(&repo, own, &[RANGE])?;
        end(&repo, found(&repo, over, &[OTHER])?, "no_finding", 2)?;
        match way {
            "is tried again" => {
                found(&repo, own, &[OTHER])?;
                end(&repo, place, "taken", 2)?;
            }
            "is copied" => {
                end(&repo, place, "no_finding", 2)?;
                end(&repo, found(&repo, twin, &[OTHER])?, "no_finding", 2)?;
                touch(&repo, RANGE)?;
            }
            _ => {}
        }
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        assert_eq!(hunted(&repo)?.0.0, twin, "{way}");
        if way == "is tried again" {
            assert_eq!(
                repo.above(own)?[0].state,
                Progress::Done,
                "searched during a hunt"
            );
            let back = "UPDATE line SET state = 'waiting' WHERE id = ?1";
            assert_eq!(repo.write(back, [place])?, 1);
            assert_eq!(next(&repo, NOTHING)?.0, "hunt");
            assert_ne!(hunted(&repo)?.0.0, own);
        }
        let mut old = looks(&repo, false)?;
        old.retain(|(row, _)| row.parent == Some(own));
        let ends: Vec<_> = old.iter().map(|(row, _)| row.outcome).collect();
        let (stale, seen) = (Some(Outcome::Stale), Some(Outcome::NoFinding));
        let expected = match way {
            "waits" => vec![stale],
            "is copied" => vec![seen, stale],
            _ => vec![stale; 2],
        };
        assert_eq!(ends, expected, "a list that {way}");
        assert_eq!(repo.above(own)?[0].state, Progress::Waiting);
        let (step, asked) = next(&repo, answers)?;
        assert!(step == "find" && asked.to_string().contains("It holds."));
        assert_eq!(next(&repo, NOTHING)?.0, "hunt");
        assert_eq!(hunted(&repo)?.0.0, own, "{way}");
        let end = repo.above(over)?[0].outcome;
        assert_eq!(end, Some(Outcome::Written), "paid again for what is over");
        Ok(())
    })
    .map(drop)
}

fn gone(repo: &Repo) -> Result<()> {
    commit(repo, OTHER, None)?;
    let nowhere: Answers = |step, tries, request| match step {
        "find" => json!({"how":"I read every file, and nothing fits.","files":[]}),
        _ => answers(step, tries, request),
    };
    for _ in 0..2 {
        assert_eq!(next(repo, nowhere)?.0, "find", "a lost file is forgotten");
    }
    learn(repo)?;
    let mut rest = both(&[RANGE]);
    rest.reverse();
    rest.extend(both(&[THIRD]));
    assert_eq!(open(repo)?, rest, "an old place stayed");
    Ok(())
}
