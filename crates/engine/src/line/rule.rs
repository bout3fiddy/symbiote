use super::*;

const LEARNT: &str = "SELECT json_array(record ->> '$.run.target',
        iif(EXISTS (SELECT 1 FROM line WHERE kind = 'behaviour' AND parent = ?2), NULL,
            proof ->> '$.candidate.edit.invariant'), (
            SELECT stage.record ->> '$.meter.model' FROM stage
            WHERE run = run.id AND stage.record ->> '$.action' = 'repair' ORDER BY nr DESC LIMIT 1
        ))
    FROM run WHERE id = ?1";

pub(super) fn resting(rows: &[Row]) -> &[Row] {
    let from = rows.iter().position(|row| row.step().is_some());
    let rows = &rows[from.unwrap_or(rows.len())..];
    let bug = rows.iter().position(|row| row.bug().is_ok());
    let rows = &rows[..bug.map_or(rows.len(), |bug| bug + 1)];
    assert!(rows.first().is_none_or(|row| row.step().is_some()));
    assert!(rows.iter().rev().skip(1).all(|row| row.bug().is_err()));
    rows
}

pub(crate) fn leave_behind(db: &Saving<'_>, row: &Row, run: u64) -> Result<()> {
    assert_ne!(row.state, Progress::Done);
    let above = rows::<Row>(db, ABOVE, (row.id, ABOVE_MAX as u32))?;
    let is_rule = |row: &Row| matches!(row.body, Body::Invariant(_)) && row.added_by != SYMBIOTE;
    let undo = row.bug()?.undo.as_ref();
    if undo.is_some_and(|undo| !undo.why.is_empty()) || above.iter().any(is_rule) {
        return Ok(());
    }
    let learnt =
        rows::<(String, Option<String>, Option<String>)>(db, LEARNT, (run, row.parent))?.pop();
    let (source, words, author) = learnt.context("missing run")?;
    let Some(words) = words else { return Ok(()) };
    let quote = String::new();
    let draft = Draft {
        parent: Some(row.id),
        words,
        body: Body::Behaviour(Behaviour { source, quote }),
        added_by: author.unwrap_or(SYMBIOTE.into()),
        run: Some(run),
    };
    let rule = add(db, &draft)?;
    assert!(rule != row.id);
    Ok(())
}
