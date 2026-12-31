use super::*;
use symbiote_core::request::{CALL_MS_MAX, Charge, LOST_NANO_USD, Listed, Sent};
use symbiote_engine::Origin;
use symbiote_providers::budget::{Pace, store};

const PRICE: u64 = 7;
const CEILING: u64 = 500_000_000;
const PAID: &str = "SELECT json_quote(sum(value)) FROM trace, json_tree(trace.record)
    WHERE key = 'estimated_nano_usd'";
const CALLS: &str = "SELECT json_quote(trace.id) FROM trace, json_tree(trace.record)
    WHERE key = 'request' AND value = ?1";
const LEFT: &str = "SELECT json_quote(id) FROM request
    WHERE charge IS NOT NULL AND NOT entered ORDER BY id";

pub(super) fn replay(case: Sample) -> Result<()> {
    once(case)?;
    doubted(case)?;
    reconciled(case)
}

struct Till {
    repo: Repo,
    home: PathBuf,
    pace: Pace,
    run: u64,
}

impl Till {
    fn open(root: &Path, case: Sample) -> Result<Self> {
        let (repo, run) = proposed(root, case, Change::Overlap)?;
        let home = repo.root.join(".git/home");
        let pace = Pace::acquire_in(&home, None)?;
        Ok(Self {
            repo,
            home,
            pace,
            run,
        })
    }

    fn begun(&self, action: &str) -> Result<u64> {
        let run = self.repo.inspect(self.run, false)?;
        let stages = run["stages"].as_array().context("no stages")?;
        let stage = stages.iter().find(|stage| stage["action"] == action);
        stage.context("no stage")?["started_ms"]
            .as_u64()
            .context("no start")
    }

    fn send(&self, attempt: u64) -> Result<Sent> {
        let origin = Origin {
            project: self.repo.project(),
            run: self.run,
            attempt,
            step: "any".into(),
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
        Ok(follow(&self.repo, self.run, &mut host, &mut probe)?.0)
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
    assert_eq!(till.told()?, (paid, vec![nowhere]), "forgot a request");

    let again = till.begun("publish")? + 1;
    let sql = "INSERT INTO attempt SELECT run, 0, json_set(record, '$.started_ms', ?1)
        FROM stage WHERE record ->> '$.action' = 'verify'";
    assert_eq!(till.repo.write(sql, [again])?, 1);
    let sql = "UPDATE attempt SET record = json_set(record, '$.duration_ms', ?1, '$.result', ?2)";
    assert_eq!(till.repo.write(sql, (None::<u64>, "pending"))?, 1);
    let running = till.pay(again, Charge::Answered(PRICE))?;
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
    paid += LOST_NANO_USD;
    assert_eq!(till.told()?, (paid, vec![nowhere]));
    till.pay(review, Charge::Answered(PRICE))?;
    paid += PRICE;
    assert_eq!(till.told()?, (paid, vec![nowhere]), "stopped for a price");
    assert_eq!(till.settle(case)?, "landed", "a late charge broke the seal");
    Ok(())
}

fn doubted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let till = Till::open(dir.path(), case)?;
    let (paid, _) = till.told()?;
    let sql = "UPDATE run SET record = json_set(record, '$.changed', json_array('other.ts'))
        WHERE id = ?1";
    assert_eq!(till.repo.write(sql, [till.run])?, 1);
    let seal = || {
        let sql = "SELECT record -> '$.seal' FROM run WHERE id = ?1";
        till.repo.read::<Value>(sql, [till.run])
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

fn error_call(request: u64, nano: u64, reported: Option<f64>, shared: bool) -> Value {
    assert!(request > 0);
    assert!(nano > 0);
    json!({
        "model": "any",
        "reason": "provider_failure",
        "request": request,
        "estimated_nano_usd": nano,
        "reported_usd": reported,
        "shared_cost": shared,
        "checks": [],
        "replays": [],
        "guards": {},
    })
}

fn seed_error_attempt(till: &Till, attempt: u64) -> Result<()> {
    let answered = till.pay(attempt, Charge::Answered(13_000_000))?;
    let listed = till.pay(
        attempt,
        Charge::Listed(Listed {
            id: "listed-1".into(),
            start_ms: attempt,
            end_ms: attempt + 1,
            nano_usd: 9_000_000,
        }),
    )?;
    let lost = till.send(attempt)?;
    till.pace.ended(&lost)?;
    crate::pace::pass(&till.home, CALL_MS_MAX)?;
    assert_eq!(till.pace.claim(&lost, Some(&[]))?, Some(Charge::Unknown));
    let reported = till.pay(attempt, Charge::Answered(11_000_000))?;
    let shared = till.pay(attempt, Charge::Answered(12_000_000))?;
    let calls = vec![
        error_call(answered, CEILING, None, false),
        error_call(listed, CEILING, None, false),
        error_call(lost.id, CEILING, None, false),
        error_call(900, CEILING, None, false),
        error_call(reported, 17_000_000, Some(0.017), false),
        error_call(shared, 4_000_000, None, true),
    ];
    let stage = json!({
        "action": "repair", "result": "error", "started_ms": attempt, "duration_ms": 1,
        "meter": {
            "model": "any", "reason": "provider_budget_paused",
            "checks": [], "replays": [], "guards": {}, "calls": calls,
        },
    });
    let sql = "INSERT INTO attempt VALUES (?1, 0, ?2)";
    assert_eq!(till.repo.write(sql, (till.run, stage.to_string()))?, 1);
    Ok(())
}

fn reconciled(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let till = Till::open(dir.path(), case)?;
    let attempt = till.begun("publish")? + 1;
    seed_error_attempt(&till, attempt)?;
    let written = || -> Result<u64> {
        let sql = "SELECT json_quote(written) FROM run WHERE id = ?1";
        till.repo
            .read::<u64>(sql, [till.run])?
            .pop()
            .context("missing run")
    };
    let before = written()?;
    till.pace.enter(&till.repo)?;
    let refused = [900, 901].map(|id| symbiote_engine::Bill {
        id,
        run: till.run,
        attempt,
        model: "any".into(),
        at_ms: attempt,
        ended_ms: attempt + 1,
        charge: Charge::Refused,
    });
    assert_eq!(till.repo.enter(till.run, &refused)?, [900, 901]);
    let after = written()?;
    assert!(after > before, "did not update saved run record");
    assert_eq!(till.repo.enter(till.run, &refused)?, [900, 901]);
    till.pace.enter(&till.repo)?;
    assert_eq!(written()?, after, "rewrote already settled run record");
    let trace = till.repo.inspect(till.run, false)?;
    let saved = trace["prior_attempts"][0]["meter"]["calls"]
        .as_array()
        .context("missing calls")?;
    let costs: Vec<_> = saved
        .iter()
        .map(|call| call["estimated_nano_usd"].as_u64())
        .collect();
    let expected = [
        Some(13_000_000),
        Some(9_000_000),
        Some(LOST_NANO_USD),
        Some(0),
        Some(17_000_000),
        Some(4_000_000),
    ];
    assert_eq!(costs, expected);
    assert_eq!(till.settle(case)?, "landed");
    Ok(())
}
