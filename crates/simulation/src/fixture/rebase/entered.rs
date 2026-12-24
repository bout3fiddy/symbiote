use super::*;
use symbiote_core::request::{CALL_MS_MAX, Charge, HOLD_NANO_USD, Sent};
use symbiote_engine::{BudgetStop, Origin};
use symbiote_providers::budget::{Pace, store};

const PRICE: u64 = 7;
const PAID: &str = "SELECT json_quote(sum(value)) FROM trace, json_tree(trace.record)
    WHERE trace.id = 1 AND key = 'estimated_nano_usd'";
const CALLS: &str = "SELECT json_quote(trace.id) FROM trace, json_tree(trace.record)
    WHERE key = 'request' AND value = ?1";
const LEFT: &str = "SELECT json_quote(id) FROM request
    WHERE charge IS NOT NULL AND NOT entered ORDER BY id";

pub(super) fn replay(case: Sample) -> Result<()> {
    once(case)?;
    doubted(case)
}

struct Till {
    repo: Repo,
    home: PathBuf,
    pace: Pace,
}

impl Till {
    fn open(root: &Path, case: Sample) -> Result<Self> {
        let repo = init(root, case)?;
        assert_eq!(proposal(&repo, case, Change::Overlap)?.ticket.id, 1);
        let home = repo.root.join(".git/home");
        let pace = Pace::acquire_in(&home, None)?;
        Ok(Self { repo, home, pace })
    }

    fn begun(&self, action: &str) -> Result<u64> {
        let run = self.repo.inspect(1, false)?;
        let stages = run["stages"].as_array().context("no stages")?;
        let stage = stages.iter().find(|stage| stage["action"] == action);
        stage.context("no stage")?["started_ms"]
            .as_u64()
            .context("no start")
    }

    fn send(&self, attempt: u64) -> Result<Sent> {
        let origin = Origin {
            project: self.repo.project(),
            run: 1,
            attempt,
        };
        let sent = self.pace.send("any", Some(&origin))?;
        sent.ok().context("held back")
    }

    fn pay(&self, attempt: u64, charge: Charge) -> Result<u64> {
        let sent = self.send(attempt)?;
        self.pace.settle(&sent, &charge)?;
        Ok(sent.id)
    }

    fn told(&self) -> Result<(u64, Vec<u64>)> {
        for _ in 0..2 {
            self.pace.enter(&self.repo)?;
        }
        let paid = self.repo.read::<Option<u64>>(PAID, [])?.pop();
        let left = store(&self.home).read(LEFT, ())?;
        Ok((paid.flatten().unwrap_or_default(), left))
    }

    fn settle(&self, case: Sample) -> Result<String> {
        let mut host = MemHost {
            main: self.repo.base()?.head,
            ..Default::default()
        };
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        Ok(follow(&self.repo, 1, &mut host, &mut probe)?.0)
    }
}

fn once(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let till = Till::open(dir.path(), case)?;
    let (mut paid, left) = till.told()?;
    assert!(left.is_empty());
    let review = till.begun("review")?;
    till.pay(review, Charge::Answered(PRICE))?;
    let refused = till.pay(review, Charge::Refused)?;
    paid += PRICE;
    assert_eq!(till.told()?, (paid, vec![]), "not entered once");
    let calls = till.repo.read::<u64>(CALLS, [refused])?;
    assert!(calls.is_empty(), "told of a request nobody took");

    let nowhere = till.pay(5, Charge::Answered(PRICE))?;
    let held = till.pay(review, Charge::Answered(PRICE))?;
    let sql = "INSERT INTO next (run, record) VALUES (1, json_object('request', ?1))";
    assert_eq!(till.repo.write(sql, [held])?, 1);
    let left = vec![nowhere, held];
    assert_eq!(till.told()?, (paid, left), "told twice of one request");
    till.repo.write("DELETE FROM next", [])?;
    paid += PRICE;
    assert_eq!(till.told()?, (paid, vec![nowhere]), "forgot a request");

    let sql = "UPDATE attempt SET record = json_set(record, '$.duration_ms', ?1, '$.result', ?2)";
    assert_eq!(till.repo.write(sql, (None::<u64>, "pending"))?, 1);
    let asked = "SELECT record -> '$.started_ms' FROM attempt";
    let asked = till.repo.read::<u64>(asked, [])?.pop();
    let running = till.pay(asked.context("never asked on")?, Charge::Answered(PRICE))?;
    let left = vec![nowhere, running];
    assert_eq!(till.told()?, (paid, left), "wrote into a running attempt");
    assert_eq!(till.repo.write(sql, (1, "interrupted"))?, 1);
    paid += PRICE;
    assert_eq!(till.told()?, (paid, vec![nowhere]));

    let lost = till.send(review)?;
    till.pace.ended(&lost)?;
    crate::pace::pass(&till.home, CALL_MS_MAX)?;
    let charge = till.pace.claim(&lost, Some(&[]))?;
    assert_eq!(charge, Some(Charge::Unknown));
    for _ in 0..2 {
        let stop = till.send(review).err();
        let stop = stop.context("went on without a price")?;
        assert_eq!(stop.downcast_ref(), Some(&BudgetStop::UNPRICED));
        assert_eq!(till.told()?, (paid + HOLD_NANO_USD, vec![nowhere]));
    }
    assert_eq!(till.settle(case)?, "landed", "a late charge broke the seal");
    Ok(())
}

fn doubted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let till = Till::open(dir.path(), case)?;
    let (paid, _) = till.told()?;
    let sql = "UPDATE run SET record = json_set(record, '$.changed', json_array('other.ts'))";
    assert_eq!(till.repo.write(sql, [])?, 1);
    let seal = || {
        till.repo
            .read::<Value>("SELECT record -> '$.seal' FROM run", [])
    };
    let broken = seal()?;
    let review = till.begun("review")?;
    till.pay(review, Charge::Answered(PRICE))?;
    assert_eq!(till.told()?, (paid + PRICE, vec![]));
    assert_eq!(seal()?, broken, "sealed what was changed");
    let late = till.send(review)?;
    let sql = "UPDATE stage SET record = json_insert(record, '$.meter.calls[#]', json_remove(
        json_set(record -> '$.meter.calls[0]', '$.request', ?1), '$.estimated_nano_usd'))
        WHERE record ->> '$.action' = 'review'";
    assert_eq!(till.repo.write(sql, [late.id])?, 1);
    till.pace.settle(&late, &Charge::Answered(PRICE))?;
    assert_eq!(till.told()?, (paid + 2 * PRICE, vec![]), "hid a late price");
    assert_eq!(till.settle(case)?, "stale", "trusted a broken seal");
    Ok(())
}
