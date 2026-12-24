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

#[derive(Debug, Serialize, Deserialize)]
pub struct Working {
    pub id: u64,
    pub action: Action,
    pub target: String,
    pub lens: Option<Lens>,
    pub model: Option<String>,
}

impl Working {
    pub(crate) fn is_placed(&self) -> bool {
        assert!(self.id > 0);
        self.action != Action::Discover && !self.action.is_front()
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
    pub fn working(&self) -> Result<Vec<Working>> {
        let sql = "SELECT json_object('id', run.id, 'action', action,
                'target', run.record ->> '$.run.target', 'lens', run.record ->> '$.lens',
                'model', coalesce(next.record ->> '$.hunter', (
                    SELECT body ->> '$.hunter' FROM line WHERE run = run.id AND state = 'taken'
                        AND kind IN ('proof', 'fix') ORDER BY line.id DESC LIMIT 1)))
            FROM working JOIN run USING (id) LEFT JOIN next ON next.run = run.id ORDER BY run.id";
        let runs = self.read::<Working>(sql, [])?;
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        assert!(runs.iter().all(|run| !run.target.is_empty()));
        Ok(runs)
    }

    pub(crate) fn saved_step(&self, run: u64) -> Result<Option<(Unfinished, Value)>> {
        assert!(run > 0);
        let sql = format!("SELECT json_array({LEFT}, json(record)) FROM next WHERE run = ?1");
        let mut saved = self.read::<(Unfinished, Value)>(&sql, [run])?;
        assert!(saved.len() <= 1);
        assert!(saved.iter().all(|(_, next)| next.is_object()));
        assert!(saved.iter().all(|(left, _)| left.id == run));
        Ok(saved.pop())
    }

    pub(super) fn due(&self, own: Option<u64>) -> Result<Option<(u64, Value, Option<Row>)>> {
        assert!(own.is_none_or(|run| run > 0));
        let now_ms = now_ms()?;
        let begun = self.offered(now_ms)?.into_iter();
        let begun = begun.filter(|row| matches!(row.kind, Kind::Proof | Kind::Fix));
        let sql = "SELECT json_quote(id) FROM unfinished WHERE after_ms <= ?1 ORDER BY id";
        let mut due: Vec<u64> = begun.filter_map(|row| row.run).collect();
        due.extend(self.read::<u64>(sql, [now_ms])?);
        let own = due.iter().find(|run| Some(**run) == own);
        let Some(run) = own.or(due.first()).copied() else {
            return Ok(None);
        };
        let db = self.store().open()?;
        let Some(row) = line::open(&db, run)? else {
            let sql = "SELECT record FROM next WHERE run = ?1";
            let next = rows::<Value>(&db, sql, [run])?.pop();
            return Ok(Some((run, next.context("missing step")?, None)));
        };
        let (Body::Proof(next) | Body::Fix(next)) = &row.body else {
            anyhow::bail!("row {} holds no step", row.id)
        };
        assert_eq!(row.state, line::Progress::Waiting);
        assert_eq!(row.run, Some(run));
        assert!(next.is_object());
        Ok(Some((run, next.clone(), Some(row))))
    }

    pub fn unfinished(&self) -> Result<Vec<Unfinished>> {
        let runs = self.read::<Unfinished>(UNFINISHED, [])?;
        assert!(runs.iter().all(|run| run.id > 0));
        assert!(runs.windows(2).all(|two| two[0].id < two[1].id));
        Ok(runs)
    }
}
