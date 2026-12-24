use super::*;
use symbiote_engine::Record;
use symbiote_providers::catalog::{ERGO, FIXER};

const MODELS: &[&str] = &[ERGO, FIXER];

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    for (name, bytes, lines) in [("a", 6_000, 1), ("b", 20, 300)] {
        let line = format!("export const {name} = '{}'\n", "x".repeat(bytes));
        fs::write(dir.path().join(format!("{name}.ts")), line.repeat(lines))?;
    }
    let repo = fixture_repo(dir.path())?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"areas":[{"path":"a.ts","weight":3}]}"#)?;
    repo.policy(Some(&policy))?;
    for (run, expected) in [(5, "b.ts"), (6, "b.ts"), (7, "b.ts"), (8, "a.ts")] {
        let next = pick(&repo, run, &["b.ts"])?;
        assert_eq!(next, expected, "sweep failed at run {run}");
    }
    fs::write(&policy, "{}")?;
    repo.policy(Some(&policy))?;
    assert_eq!(pick(&repo, 8, &[])?, "a.ts");
    let runs = repo.state_dir.join("runs");
    fs::create_dir_all(&runs)?;
    for (id, expected) in [(1, "a.ts"), (3, "a.ts"), (5, "b.ts")] {
        let missed = durability::interrupted(&repo.base()?, id, ERGO, "incomplete_inference");
        assert_eq!(missed["lens"], "guards");
        fs::write(runs.join(format!("{id}.json")), missed.to_string())?;
        let next = pick(&repo, 8, &[])?;
        assert_eq!(next, expected, "wrong look after run {id} failed");
    }
    Ok(())
}

fn pick(repo: &Repo, run: u64, changes: &[&str]) -> Result<String> {
    let base = repo.base()?;
    let revision = format!("{}:Bun", base.head);
    let mut state = repo.state()?;
    state.sequence = run - 1;
    state.changes = changes.iter().map(|path| (*path).to_owned()).collect();
    state.changes_break.clone_from(&state.changes);
    state.recent = changes
        .iter()
        .map(|path| Record {
            ticket: symbiote_engine::Ticket {
                id: 1,
                base: base.clone(),
                target: (*path).to_owned(),
                proposal: None,
                undo: None,
            },
            outcome: Outcome::Interrupted,
        })
        .collect();
    repo.save(&state)?;
    let found = repo.discover(Some(Runtime::Bun))?;
    let now = 1_700_000_020_000;
    let plan = repo.plan_with_hunters(found, Runtime::Bun, &revision, 0, (MODELS, MODELS), now)?;
    assert_eq!(plan.lens, symbiote_core::Lens::Guards);
    Ok(plan.target)
}
