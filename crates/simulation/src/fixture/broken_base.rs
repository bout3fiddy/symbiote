use super::*;
use crate::samples::whole;
use symbiote_core::line::Kind;
use symbiote_core::{Candidate, Claim, Proof};
use symbiote_engine::Sheet;
use symbiote_providers::check_sandbox;

const MARK: &str = "check_spec.py";
const LINTED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{
    "typecheck":"if grep -q broken check_spec.py; then exit 3; fi","test":"true"}}"#;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let is_patched = format!(
        "if grep -qF '{}' {}; then exit 3; fi",
        case.after, case.path
    );
    judged(case, &is_patched, None).context("a draft that breaks a check")?;
    judged(case, "exit 3", Some("sh -c 'exit 3'")).context("a check that fails on main")?;
    waits(Sample {
        metadata: LINTED,
        ..case
    })
}

fn judged(case: Sample, check: &str, shared: Option<&str>) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    plan.recipe.checks = vec![["sh", "-c", check].map(str::to_owned).into()];
    let snapshot = repo.snapshot(&plan)?;
    let proof = Proof {
        claim: Claim {
            title: "limit".into(),
            probe: case.probe.into(),
            ..Claim::default()
        },
        failure: "expected 9".into(),
        judge_reasons: vec![],
        update: None,
    };
    let edit = whole(snapshot.path(), case.fix())?;
    let step = Step::Verify(Candidate { proof, edit });
    let (mut sandbox, mut known) = (Disposable::new(case)?, Default::default());
    let once = if shared.is_some() { 1 } else { 2 };
    for (is_fast, trips) in [(false, once + 1), (false, once), (true, once)] {
        let mut sheet = Sheet {
            fast: is_fast,
            known,
            ..Sheet::default()
        };
        let before = sandbox.trips;
        let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        assert!(matches!(reply, Reply::Verify { checks: false, .. }));
        assert_eq!(sheet.shared.as_deref(), shared, "blamed the wrong side");
        assert_eq!(sandbox.trips - before, trips, "measured main once more");
        assert!(!sheet.meter.differential_pass);
        assert_eq!(sheet.known.len(), 1);
        known = sheet.known;
    }
    Ok(())
}

fn waits(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let id = first.ticket.id;
    assert_eq!(first.outcome, Outcome::Interrupted);
    assert_eq!(team.model.calls, 3, "blamed the writer for main");
    says_so(&repo, id)?;
    let trips = team.sandbox.trips;
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(team.sandbox.trips, trips, "checked again on the same main");
    intent::commit(&repo, "notes.md", Some("Something else.\n"))?;
    due(&repo)?;
    let second = round(&repo, &mut team, false)?.context("never tried the newer main")?;
    assert_eq!(
        (second.ticket.id, second.outcome),
        (id, Outcome::Interrupted)
    );
    assert_eq!(second.ticket.base, repo.base()?);
    assert_eq!(team.sandbox.trips, trips + 2, "one draft and one main");
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(
        team.sandbox.trips,
        trips + 2,
        "paid again for a broken main"
    );
    intent::commit(&repo, MARK, Some("mended\n"))?;
    due(&repo)?;
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    assert_eq!((last.ticket.id, last.outcome), (id, Outcome::Ready));
    assert_eq!(last.ticket.base, repo.base()?, "stayed on a broken main");
    assert_eq!(team.model.calls, 5, "wrote the repair again");
    assert_eq!(team.sandbox.trips, trips + 4, "took the old proof on trust");
    Ok(())
}

fn round(
    repo: &Repo,
    team: &mut impl Workers,
    can_ask: bool,
) -> Result<Option<symbiote_engine::Record>> {
    let mut controller = Controller {
        repo,
        options: Options {
            can_ask,
            ..options()
        },
        emit: &mut |_| {},
    };
    controller.round(team)
}

fn says_so(repo: &Repo, id: u64) -> Result<()> {
    let run = repo.inspect(id, false)?;
    let tried = run["prior_attempts"].as_array().context("no attempts")?;
    let last = &tried.last().context("no check")?["meter"];
    assert_eq!(last["reason"], "broken_base");
    let why = last["summary"].as_str().context("no reason")?;
    assert!(why.starts_with("Waits for a newer main"), "{why}");
    assert!(why.contains("bun run typecheck"), "{why}");
    Ok(())
}

fn due(repo: &Repo) -> Result<()> {
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, 1, "no waiting repair");
    assert_eq!(repo.rows(Some(Kind::Fix), None)?.len(), 1);
    Ok(())
}
