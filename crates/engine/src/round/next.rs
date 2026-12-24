use super::*;
use database::rows;
use line::{Body, Row};
use symbiote_core::line::Kind;
use symbiote_core::schedule::CutOff;
pub use symbiote_core::schedule::Unfinished;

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
        assert!(plan.basis.is_some() || plan.editable.contains_key(&plan.target));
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

const LEFT: &str = "json_object('id', run, 'cut_offs', cut_offs, 'after_ms', after_ms)";
const UNFINISHED: &str = "SELECT json_object('id', id, 'cut_offs', cut_offs, 'after_ms', after_ms)
    FROM (
        SELECT id, cut_offs, after_ms FROM unfinished
        UNION ALL SELECT run, tries, after_ms FROM line
        WHERE state = 'waiting' AND kind IN ('proof', 'fix')
    ) ORDER BY id";

pub(crate) fn cut_off(db: &Saving<'_>, run: u64, by: CutOff) -> Result<bool> {
    assert!(run > 0);
    if let Some(row) = line::open(db, run)? {
        assert_eq!(row.state, line::Progress::Taken);
        let left = Unfinished {
            id: run,
            cut_offs: row.tries - 1,
            after_ms: 0,
        };
        let left = left.cut_off(by);
        line::put_back(db, &row, left.after_ms)?;
        return Ok(!left.is_given_up());
    }
    let sql = format!("SELECT {LEFT} FROM next WHERE run = ?1");
    let Some(left) = rows::<Unfinished>(db, &sql, [run])?.pop() else {
        return Ok(false);
    };
    assert_eq!(left.id, run);
    let left = left.cut_off(by);
    let sql = "UPDATE next SET cut_offs = ?2, after_ms = ?3 WHERE run = ?1";
    let saved = db.execute(sql, (run, left.cut_offs, left.after_ms))?;
    assert_eq!(saved, 1);
    Ok(!left.is_given_up())
}

impl Repo {
    pub(crate) fn saved_step(&self, run: u64) -> Result<Option<(Unfinished, Value)>> {
        assert!(run > 0);
        let sql = format!("SELECT json_array({LEFT}, json(record)) FROM next WHERE run = ?1");
        let mut saved = self.read::<(Unfinished, Value)>(&sql, [run])?;
        assert!(saved.len() <= 1);
        assert!(saved.iter().all(|(_, next)| next.is_object()));
        assert!(saved.iter().all(|(left, _)| left.id == run));
        Ok(saved.pop())
    }

    pub(super) fn cut_off(&self) -> Result<Option<(u64, Value, Option<Row>)>> {
        let mut offered = self.offered(now_ms()?)?.into_iter();
        let begun = offered.find(|row| matches!(row.kind, Kind::Proof | Kind::Fix));
        if let Some(row) = begun.map(|row| self.row(row.id)).transpose()?
            && let (Body::Proof(next) | Body::Fix(next), Some(run)) = (&row.body, row.run)
        {
            assert!(run > 0 && next.is_object());
            return Ok(Some((run, next.clone(), Some(row))));
        }
        let sql = "SELECT json_array(id, json(record)) FROM unfinished
            WHERE after_ms <= ?1 ORDER BY id LIMIT 1";
        let due = self.read::<(u64, Value)>(sql, [now_ms()?])?.pop();
        assert!(
            due.as_ref()
                .is_none_or(|(run, next)| *run > 0 && next.is_object())
        );
        Ok(due.map(|(run, next)| (run, next, None)))
    }

    pub fn unfinished(&self) -> Result<Vec<Unfinished>> {
        let runs = self.read::<Unfinished>(UNFINISHED, [])?;
        assert!(runs.iter().all(|run| run.id > 0));
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        Ok(runs)
    }
}
