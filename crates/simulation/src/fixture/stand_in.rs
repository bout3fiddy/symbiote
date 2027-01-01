use super::*;
use sha2::{Digest, Sha256};
use symbiote_providers::sandbox::Local;

const KEPT: &str = "media/clip.mp4";
const FILM: &str = "media/film.mp4";
const LARGEST: usize = 256 * 1024;

const CHECK: &str = r#"from pathlib import Path
from subprocess import check_output
film = Path("media/film.mp4")
assert film.is_file() and film.stat().st_size == 0
assert Path("media/clip.mp4").stat().st_size == 256 * 1024
check_output(["git", "add", "-A"])
changed = check_output(["git", "diff", "--cached", "--name-only", "HEAD"], text=True)
assert not any(path.startswith("media/") for path in changed.splitlines()), changed
print("range.ts" in changed.splitlines())"#;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    assert!(plan.stand_ins().is_empty());
    let snapshot = repo.snapshot(&plan)?;
    Local(&FOLDERS, || false).prepare(&plan, &snapshot)?;
    assert!(is_unmarked(&plan)?, "set up again for nothing");
    fs::create_dir_all(dir.path().join("media"))?;
    fs::write(dir.path().join(KEPT), vec![1; LARGEST])?;
    fs::write(dir.path().join(FILM), vec![1; LARGEST + 1])?;
    repo.git(&["add", "-f", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "videos"])?;
    let inventory = repo.discover(Some(case.runtime))?;
    assert!(inventory.bytes < 2 * LARGEST, "a large video is counted");
    let plan = repo.plan(inventory, case.runtime)?;
    assert_eq!(plan.stand_ins(), [FILM]);
    let snapshot = repo.snapshot(&plan)?;
    assert_eq!(fs::metadata(snapshot.path().join(FILM))?.len(), 0);
    never_an_edit(&plan, &snapshot)?;
    never_a_change(&plan, &snapshot, case)
}

fn is_unmarked(plan: &Plan) -> Result<bool> {
    let undo = plan.undo.as_ref().map(|undo| &undo.commit);
    assert!(undo.is_none() && plan.installed.is_none());
    let same = json!([plan.base.head, plan.recipe.runtime, plan.recipe.setup, undo]);
    let name = format!("base-{:x}", Sha256::digest(serde_json::to_vec(&same)?));
    let bases = FOLDERS.names()?;
    let mut bases = bases.iter().filter(|name| name.starts_with("base-"));
    Ok(bases.any(|base| name.starts_with(base)))
}

fn never_an_edit(plan: &Plan, snapshot: &Snapshot) -> Result<()> {
    for paths in [&plan.editable, &plan.repairable, &plan.hardening] {
        assert!(!paths.contains_key(FILM));
    }
    assert!(plan.context.iter().all(|path| path != FILM));
    let header = format!("diff --git a/{FILM} b/{FILM}\n");
    let filled = format!(
        "{header}index e69de29..9daeafb 100644\n--- a/{FILM}\n+++ b/{FILM}\n@@ -0,0 +1 @@\n+test\n"
    );
    let change = snapshot.edits(plan, &filled)?;
    assert_eq!(change.len(), 1);
    let edit = whole(snapshot.path(), edits(&[[FILM, "", "test\n"]]))?;
    assert_eq!(edit.edits, change);
    let refused = snapshot.try_patched(plan, &edit).err();
    assert!(refused.is_some_and(|why| why.contains("not an editable")));
    let removed = format!("{header}deleted file mode 100644\nindex e69de29..0000000\n");
    assert!(snapshot.edits(plan, &removed).is_err());
    Ok(())
}

fn never_a_change(plan: &Plan, snapshot: &Snapshot, case: Sample) -> Result<()> {
    assert_eq!(case.path, "range.ts");
    let mut local = Local(&FOLDERS, || false);
    local.prepare(plan, snapshot)?;
    assert!(!is_unmarked(plan)?, "an older copy is reused");
    let fixed = case.source.replace(case.before, case.after);
    assert_ne!(fixed, case.source);
    fs::write(snapshot.path().join(case.path), fixed)?;
    fs::write(snapshot.path().join(RUNNER), CHECK)?;
    assert_eq!(local.run(plan, snapshot.path())?, b"True\n");
    Ok(())
}
