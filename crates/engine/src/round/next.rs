use super::*;
use rusqlite::OptionalExtension;

const NEXT_BYTES_MAX: usize = journal::PROOF_BYTES_MAX;
const _: () = {
    assert!(NEXT_BYTES_MAX > state::STATE_BYTES_MAX);
    assert!(NEXT_BYTES_MAX > journal::STAGES_MAX * PROBE_BYTES_MAX);
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Next {
    pub(crate) step: Step,
    pub(super) hunter: Option<String>,
    pub(super) attempts: Attempts,
    pub(super) early: Option<(Reply, Sheet)>,
    pub(super) reviewed: Option<Box<(Reply, Sheet)>>,
}

impl Next {
    pub(crate) fn first(plan: &Plan) -> Self {
        assert!(!plan.target.is_empty());
        assert!(plan.editable.contains_key(&plan.target));
        Self {
            step: Step::start(!plan.guards.is_empty()),
            hunter: plan.hunter_model.clone(),
            attempts: Attempts::default(),
            early: None,
            reviewed: None,
        }
    }

    pub(crate) fn save(&self, db: &Saving<'_>, run: u64) -> Result<()> {
        assert!(run > 0);
        let record = database::record(self, NEXT_BYTES_MAX)?;
        let sql = "INSERT OR REPLACE INTO next (run, record) VALUES (?1, ?2)";
        let saved = db.execute(sql, (run, record))?;
        assert_eq!(saved, 1);
        Ok(())
    }
}

pub(crate) fn cut_off(db: &Saving<'_>, run: u64) -> Result<Option<u32>> {
    assert!(run > 0);
    let sql = "UPDATE next SET cut_offs = cut_offs + 1 WHERE run = ?1 RETURNING cut_offs";
    let cut_offs = db.query_row(sql, [run], |row| row.get(0)).optional()?;
    assert!(cut_offs.is_none_or(|count| count > 0));
    Ok(cut_offs)
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unfinished {
    pub id: u64,
    pub cut_offs: u32,
    pub after_ms: u64,
}

impl Repo {
    pub(crate) fn saved_step(&self, run: u64) -> Result<Option<(u32, Value)>> {
        assert!(run > 0);
        let sql = "SELECT json_array(cut_offs, json(record)) FROM next WHERE run = ?1";
        let mut saved = self.read::<(u32, Value)>(sql, [run])?;
        assert!(saved.len() <= 1);
        assert!(saved.iter().all(|(_, next)| next.is_object()));
        Ok(saved.pop())
    }

    pub(super) fn cut_off(&self) -> Result<Option<(u64, Value)>> {
        let sql = "SELECT json_array(id, json(record)) FROM unfinished
            WHERE after_ms <= ?1 ORDER BY id LIMIT 1";
        let due = self.read::<(u64, Value)>(sql, [now_ms()?])?.pop();
        assert!(
            due.as_ref()
                .is_none_or(|(run, next)| *run > 0 && next.is_object())
        );
        Ok(due)
    }

    pub fn unfinished(&self) -> Result<Vec<Unfinished>> {
        let sql = "SELECT json_object('id', id, 'cut_offs', cut_offs, 'after_ms', after_ms)
            FROM unfinished ORDER BY id";
        let runs = self.read::<Unfinished>(sql, [])?;
        assert!(runs.iter().all(|run| run.id > 0));
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        Ok(runs)
    }
}
