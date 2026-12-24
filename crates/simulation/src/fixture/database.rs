use super::*;
use durability::{RecordedRun, trace};
use symbiote_providers::catalog::ERGO;

const WRITERS: u64 = 8;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("a.ts"), "export const a = 1\n")?;
    let repo = fixture_repo(dir.path())?;
    let file = repo.state_dir.join("symbiote.db");
    assert_eq!(repo.state()?.sequence, 0);
    assert!(repo.inspect(1, true).is_err());
    assert!(repo.written(0)?.is_empty());
    assert!(!file.try_exists()?, "a look created a database");
    whole_records(&repo)?;
    busy_writers(&repo)?;
    for sql in [
        "UPDATE run SET record = '{'",
        "UPDATE run SET id = 0 WHERE id = 1",
        "INSERT INTO stage VALUES (100, 0, '{}')",
        "INSERT INTO state VALUES (2, '{}')",
    ] {
        assert!(repo.write(sql, []).is_err(), "accepted {sql}");
    }
    older_database(&repo)?;
    let swollen = "UPDATE state SET record = json_object('x', hex(zeroblob(5000000)))";
    assert_eq!(repo.write(swollen, [])?, 1);
    let refused = repo.state().err().context("decoded an oversized row")?;
    assert!(format!("{refused:#}").contains("row exceeds"));
    let endless = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < 40)
        SELECT json_quote(hex(zeroblob(4000000))) FROM nr";
    let refused = repo.read::<serde::de::IgnoredAny>(endless, []);
    let refused = refused.err().context("read without end")?;
    assert!(format!("{refused:#}").contains("exceeds its bytes"));
    repo.write("PRAGMA user_version = 99", [])?;
    let refused = repo.state().err().context("read a newer database")?;
    assert!(format!("{refused:#}").contains("newer Symbiote"));
    Ok(())
}

const BEFORE_ATTEMPTS: [&str; 6] = [
    "UPDATE run SET record = json_set(record, '$.prior_attempts', json((
      SELECT json_group_array(json(record))
      FROM (SELECT record FROM attempt WHERE run = run.id ORDER BY nr)
    )))",
    "UPDATE state SET record = json_set(record, '$.active', NULL)",
    "DROP VIEW trace",
    "DROP VIEW unfinished",
    "DROP TABLE attempt",
    "DROP TABLE next",
];
const BEFORE_BUGS: [&str; 3] = ["DROP VIEW bugs", "DROP TABLE bug", "DROP INDEX run_bug"];

fn older_database(repo: &Repo) -> Result<()> {
    let mut run = repo.inspect(1, true)?;
    run["prior_attempts"] = json!([run["stages"][1], run["stages"][0]]);
    keep(repo, &run)?;
    let known = || -> Result<Value> {
        let window = &repo.report(100)?["window"];
        Ok(json!([repo.inspect(1, true)?, window, repo.state()?]))
    };
    let before = known()?;
    assert_eq!(before[0], run);
    for (version, bugs) in [(2, &[][..]), (1, &BEFORE_BUGS)] {
        for sql in BEFORE_ATTEMPTS.iter().chain(bugs) {
            repo.write(sql, [])?;
        }
        repo.write(&format!("PRAGMA user_version = {version}"), [])?;
        assert_eq!(known()?, before, "the upgrade changed a run");
        let kept = "SELECT json_quote(count(*)) FROM attempt";
        assert_eq!(repo.read::<u64>(kept, [])?, [2]);
        assert!(repo.unfinished()?.is_empty());
    }
    let none = json!({"open":0,"closed":0,"reported":0});
    assert_eq!(repo.bug_counts()?, none);
    Ok(())
}

fn recorded(repo: &Repo, id: u64) -> Result<Value> {
    let run = RecordedRun {
        id,
        target: "a.ts",
        fp: "bug",
        outcome: Outcome::Ready,
        model: ERGO,
        nano_usd: 1,
    };
    Ok(trace(&repo.base()?, run))
}

fn whole_records(repo: &Repo) -> Result<()> {
    let mut run = recorded(repo, 1)?;
    run["evidence"] = json!({"run":{"id":1},"note":"kept"});
    keep(repo, &run)?;
    let whole = repo.inspect(1, true)?;
    assert_eq!(whole["evidence"], run["evidence"]);
    let stages = whole["stages"].as_array().context("missing stages")?;
    assert_eq!(stages.len(), 3);
    for count in [1, 0, 3] {
        let mut part = whole.clone();
        part["stages"] = json!(stages[..count]);
        let fields = part.as_object_mut().context("not a record")?;
        let proof = fields.remove("evidence");
        keep(repo, &part)?;
        part["evidence"] = json!(proof);
        assert_eq!(repo.inspect(1, true)?, part, "{count} stages");
    }
    Ok(())
}

fn busy_writers(repo: &Repo) -> Result<()> {
    let last = repo.written(0)?.pop().context("missing run")?.0;
    std::thread::scope(|scope| {
        let write = |id| scope.spawn(move || keep(repo, &recorded(repo, id)?));
        let writers: Vec<_> = (2..2 + WRITERS).map(write).collect();
        let ends = writers.into_iter().map(|writer| writer.join());
        ends.for_each(|end| end.expect("a writer stopped").expect("a write was lost"));
    });
    let fresh = repo.written(last)?;
    let mut ids: Vec<_> = fresh
        .iter()
        .map(|run| run.1["run"]["id"].as_u64())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, (2..2 + WRITERS).map(Some).collect::<Vec<_>>());
    assert!(fresh.is_sorted_by_key(|run| run.0));
    let last = fresh[ids.len() - 1].0;
    assert!(repo.written(last)?.is_empty());
    keep(repo, &recorded(repo, 2)?)?;
    let [(_, again, _)] = &repo.written(last)?[..] else {
        bail!("a change was not announced once");
    };
    assert_eq!(again["run"]["id"], 2);
    let mut state = repo.state()?;
    state.sequence = 1 + WRITERS;
    repo.save(&state)?;
    for last in [3, 100] {
        let traced = &repo.report(last)?["window"]["traced"];
        assert_eq!(traced.as_u64(), Some(last.min(1 + WRITERS)));
    }
    Ok(())
}
