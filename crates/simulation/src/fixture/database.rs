use super::*;
use durability::{RecordedRun, trace};
use std::os::unix::fs::PermissionsExt;
use symbiote_providers::catalog::ERGO;

const WRITERS: u64 = 8;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("a.ts"), "export const a = 1\n")?;
    let repo = fixture_repo(dir.path())?;
    let file = repo.state_dir.join("symbiote.db");
    assert_eq!(repo.last_run()?, 0);
    assert!(repo.inspect(1, true).is_err());
    assert!(repo.written(0)?.is_empty());
    assert!(!file.try_exists()?, "a look created a database");
    created_at_once(&repo)?;
    whole_records(&repo)?;
    busy_writers(&repo)?;
    for sql in [
        "UPDATE run SET record = '{'",
        "UPDATE run SET id = 0 WHERE id = 1",
        "INSERT INTO stage VALUES (100, 0, '{}')",
        "INSERT INTO baseline VALUES ('x', '{}')",
    ] {
        assert!(repo.write(sql, []).is_err(), "accepted {sql}");
    }
    let swollen = "SELECT json_object('x', hex(zeroblob(5000000)))";
    let refused = repo.read::<Value>(swollen, []);
    let refused = refused.err().context("decoded an oversized row")?;
    assert!(format!("{refused:#}").contains("row exceeds"));
    let endless = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < 40)
        SELECT json_quote(hex(zeroblob(4000000))) FROM nr";
    let refused = repo.read::<serde::de::IgnoredAny>(endless, []);
    let refused = refused.err().context("read without end")?;
    assert!(format!("{refused:#}").contains("exceeds its bytes"));
    for (dir, other) in [(tempdir()?, 1), (tempdir()?, 99)] {
        let repo = empty_repo(dir.path())?;
        repo.write(&format!("PRAGMA user_version = {other}"), [])?;
        let refused = repo.working().err().context("read another database")?;
        assert!(format!("{refused:#}").contains("another version"));
    }
    renewed_meanwhile()
}

fn renewed_meanwhile() -> Result<()> {
    let dir = tempdir()?;
    let repo = empty_repo(dir.path())?;
    let last = "DELETE FROM line";
    assert_eq!(repo.write(last, [])?, 0);
    let refused = std::thread::scope(|scope| {
        let waits = repo.store().change(|db| {
            let waits = scope.spawn(|| repo.write(last, []));
            std::thread::sleep(MOMENT);
            db.execute_batch("PRAGMA user_version = 99")?;
            Ok(waits)
        })?;
        waits
            .join()
            .expect("no answer")
            .err()
            .context("wrote on new tables")
    })?;
    assert!(format!("{refused:#}").contains("another version"));
    Ok(())
}

fn created_at_once(repo: &Repo) -> Result<()> {
    let add = |id| {
        repo.write(
            "INSERT INTO line (id, kind, words, body, same, added_by)
            VALUES (?1, 'bug', 'bug ' || ?1, '{}', ?1, 'agent')",
            (id,),
        )
    };
    let added = std::thread::scope(|scope| {
        let add = |id| scope.spawn(move || add(id));
        let all: Vec<_> = (1..=WRITERS).map(add).collect();
        let all = all.into_iter().map(|one| one.join().expect("stopped"));
        all.sum::<Result<usize>>()
    })?;
    assert_eq!(
        repo.write("DELETE FROM line", [])?,
        added,
        "a lost database"
    );
    assert_eq!(added as u64, WRITERS);
    let mode = fs::metadata(&repo.state_dir)?.permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "others can read it");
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
    for last in [3, 100] {
        let traced = &repo.report(last)?["window"]["traced"];
        assert_eq!(traced.as_u64(), Some(last.min(1 + WRITERS)));
    }
    Ok(())
}
