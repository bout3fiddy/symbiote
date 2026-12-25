use anyhow::{Context, Result};
use symbiote_engine::database::Database;

pub(crate) const SAVES_MAX: u64 = 1_000;

#[derive(Clone, Copy)]
pub(crate) enum Cut {
    AtSave,
    AtWrite,
}

pub(crate) fn light(store: &Database, tables: &[&str], cut: Cut) -> Result<()> {
    assert!(!tables.is_empty());
    let when = match cut {
        Cut::AtSave => "WHEN total_changes() = 0",
        Cut::AtWrite => "",
    };
    store.change(|db| {
        db.execute("CREATE TABLE fuse (saves INTEGER NOT NULL)", ())?;
        db.execute("INSERT INTO fuse VALUES (?1)", [SAVES_MAX])?;
        for table in tables {
            for write in ["INSERT", "UPDATE"] {
                let sql = format!(
                    "CREATE TRIGGER {table}_{write} BEFORE {write} ON {table} {when} BEGIN
                      SELECT raise(ABORT, 'killed') FROM fuse WHERE saves = 0;
                      UPDATE fuse SET saves = saves - 1;
                    END"
                );
                db.execute(&sql, ())?;
            }
        }
        Ok(())
    })
}

pub(crate) fn guard(store: &Database, table: &str) -> Result<()> {
    assert!(!table.is_empty());
    store.change(|db| {
        for write in ["INSERT", "UPDATE", "DELETE"] {
            let sql = format!(
                "CREATE TRIGGER {table}_{write}_guard BEFORE {write} ON {table}
                  WHEN total_changes() = 0 BEGIN
                  SELECT raise(ABORT, 'killed') FROM fuse WHERE saves = 0;
                END"
            );
            db.execute(&sql, ())?;
        }
        Ok(())
    })
}

pub(crate) fn refuel(store: &Database, saves: u64) -> Result<()> {
    assert!(saves <= SAVES_MAX);
    let set = store.change(|db| Ok(db.execute("UPDATE fuse SET saves = ?1", [saves])?))?;
    assert_eq!(set, 1);
    Ok(())
}

pub(crate) fn left(store: &Database) -> Result<u64> {
    let left = store.read("SELECT json_quote(saves) FROM fuse", ())?.pop();
    left.context("missing fuse")
}
