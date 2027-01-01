use super::*;
use crate::fixture::Case as _;
use crate::fixture::rebase::{MemHost, SETTLE_STEPS_MAX, counted_preflight, deliver};
use symbiote_core::Severity;
use symbiote_core::pace::DAY_MS;
use symbiote_engine::BudgetStop;
use symbiote_engine::line::Progress;
use symbiote_providers::Updating;
use symbiote_providers::boundless::{decode, encode};

#[derive(Clone, Copy, PartialEq)]
enum Says {
    Cut,
    Yes,
    No,
}

#[derive(Clone)]
struct Reviewer {
    says: Says,
    asked: usize,
    told_passed: bool,
}

impl Model for Reviewer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        self.asked += 1;
        assert!(self.asked < 64, "the reviewers never finished");
        let request = encode(input)?;
        let text = request.to_string();
        for told in ["stops working with this version", "GHSA-zod", "4.6.6"] {
            assert!(text.contains(told), "a reviewer was not told {told}");
        }
        assert!(!text.contains("RAW PROPOSED"), "asked about a model's fix");
        self.told_passed |= text.contains(r#"\"passed\":["#);
        if self.says == Says::Cut {
            return Err(BudgetStop("paused").into());
        }
        let messages = request["messages"].as_array().context("no messages")?;
        let ran = messages.iter().filter(|one| one["role"] == "tool");
        let ran: String = ran.filter_map(|one| one["content"].as_str()).collect();
        if ran.is_empty() {
            let look = json!({"command": "cat node_modules/zod/package.json package.json"});
            return decode(input.profile, response(look));
        }
        assert!(ran.contains("4.6.6"), "not the installed copy: {ran}");
        assert!(!ran.contains("4.3.6"), "shown the old files: {ran}");
        let approve = self.says == Says::Yes;
        let reason = ["regression", "supported"][usize::from(approve)];
        let vote = json!({"approve": approve, "reason": reason, "summary": "a.ts:1"});
        decode(input.profile, response(vote))
    }
}

fn listed(repo: &Repo) -> Result<u64> {
    let rows = looked(repo, &[CURED])?;
    let row = rows.first().context("no row")?;
    let claim = row.bug()?.claim.as_ref().context("no claim")?;
    assert_eq!(claim.title, "Update zod to 4.6.6");
    assert_eq!(claim.severity, Some(Severity::High));
    Ok(row.id)
}

fn worked(repo: &Repo, says: Says, holes: &[Hole]) -> Result<symbiote_engine::Record> {
    ran(repo, &mut team(says, holes))
}

fn ran(
    repo: &Repo,
    team: &mut Updating<Reviewer, Local, Known>,
) -> Result<symbiote_engine::Record> {
    let mut ignored = |_| {};
    let mut controller = intent::controller(repo, &mut ignored);
    let run = controller.round(team)?.context("no round")?;
    assert_eq!(run.ticket.target, "package.json");
    Ok(run)
}

fn stages(repo: &Repo, id: u64) -> Result<Vec<String>> {
    let run = repo.inspect(id, false)?;
    let stages = run["stages"].as_array().context("no stages")?;
    let results = stages.iter().map(|stage| stage["result"].as_str());
    Ok(results.flatten().map(str::to_owned).collect())
}

fn configured(repo: &Repo) -> Result<()> {
    let checks = vec![["bun", "test"]; 8];
    let config = json!({"checks": checks, "guidance": {"max_files": 1}});
    fs::write(repo.root.join(".symbiote.json"), config.to_string())?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "config"])?;
    let lock = fs::metadata(repo.root.join("bun.lock"))?;
    assert!(lock.len() > 1024 * 1024);
    Ok(())
}

fn shut_out(repo: &Repo, id: u64) -> Result<()> {
    let policy = repo.state_dir.join("policy.json");
    fs::write(&policy, r#"{"exclude":["bun.lock"]}"#)?;
    let error = repo.review(id).err().context("delivered past the policy")?;
    assert!(format!("{error:#}").contains("policy"), "{error:#}");
    let here = repo.land_run(id).err().context("landed past the policy")?;
    assert!(format!("{here:#}").contains("policy"), "{here:#}");
    fs::remove_file(policy)?;
    Ok(())
}

fn sealed(repo: &Repo) -> Result<()> {
    configured(repo)?;
    let row = listed(repo)?;
    let cut = worked(repo, Says::Cut, &[CURED])?;
    assert_eq!(cut.outcome, Outcome::Interrupted);
    wake(repo)?;
    let run = worked(repo, Says::Yes, &[CURED])?;
    assert_eq!(run.ticket.id, cut.ticket.id, "the run started again");
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    let due = ["resolved", "passed", "approved", "completed"];
    assert_eq!(stages(repo, id)?, due);
    let proof = repo.inspect(id, true)?["evidence"]["candidate"]["proof"].clone();
    let change = &proof["update"];
    assert_eq!(change["update"]["ids"], json!(["GHSA-zod"]));
    assert_eq!(change["integrity"], "sha512-new");
    assert_eq!(change["published"], "2026-01-01T00:00:00Z");
    assert_eq!(change["resolved"].as_str().map(str::len), Some(64));
    shut_out(repo, id)?;
    let review = repo.review(id)?;
    assert_eq!(review["proposals_only"], false, "{review}");
    let next = repo.next(now_ms()?)?.context("nothing waits")?;
    assert_eq!(next["clean_suite"], true);
    let files = repo.git(&["diff", "--name-only", "HEAD", commit(&next)?])?;
    assert_eq!(files, "bun.lock\npackage.json");
    repo.git(&["merge", "-q", "--ff-only", commit(&next)?])?;
    let merged = repo.git(&["rev-parse", "HEAD"])?;
    repo.done(
        id,
        next["claim"].as_u64().map(|claim| claim as u32),
        Some(&merged),
        None,
    )?;
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    assert!(lock.contains("zod@4.6.6\", \"\""));
    assert_eq!(repo.above(row)?[0].outcome, Some(Outcome::Landed));
    let error = repo.redo(id).err().context("redid an update")?;
    assert!(format!("{error:#}").contains("not redone"), "{error:#}");
    assert!(looked(repo, &[CURED])?.is_empty());
    repo.git(&["revert", "--no-edit", "HEAD"])?;
    touch(repo)?;
    assert!(looked(repo, &[CURED])?.is_empty(), "undid a reversal");
    declared_elsewhere(repo, &merged)
}

fn declared_elsewhere(repo: &Repo, merged: &str) -> Result<()> {
    for file in ["package.json", "bun.lock"] {
        let path = repo.root.join(file);
        let text = fixture_text(&path)?;
        fs::write(path, text.replace("dependencies", "devDependencies"))?;
    }
    repo.git(&["commit", "-qam", "development"])?;
    let dev = looked(repo, &[CURED])?
        .pop()
        .context("lost another section")?;
    let dev = dev.bug()?.update.as_ref().context("no update")?;
    assert_eq!(dev.section, "devDependencies");
    let files = [
        "restore",
        "--source",
        merged,
        "--",
        "package.json",
        "bun.lock",
    ];
    repo.git(&files)?;
    let pin = json!({"name":"a", "dependencies":{"zod":"4.3.6"}});
    let path = repo.root.join("bun.lock");
    let lock = fixture_text(&path)?;
    assert!(lock.contains("zod@4.6.6"));
    let workspace = format!(r#""workspaces":{{"a":{pin},"#);
    let lock = lock.replace(r#""workspaces":{"#, &workspace);
    let old = r#""a/zod": ["zod@4.3.6", "", {}, "sha512-old"],"#;
    fs::write(
        path,
        lock.replace("\n\"zod\": [", &format!("\n{old}\n\"zod\": [")),
    )?;
    fs::create_dir(repo.root.join("a"))?;
    fs::write(repo.root.join("a/package.json"), pin.to_string())?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["commit", "-qm", "workspace"])?;
    let row = looked(repo, &[CURED])?
        .pop()
        .context("lost another workspace")?;
    let update = row.bug()?.update.as_ref().context("no update")?;
    assert_eq!(update.manifest, "a/package.json");
    assert_eq!(update.section, "dependencies");
    Ok(())
}

fn commit(next: &Value) -> Result<&str> {
    let commit = next["proposal"]["commit"].as_str().context("no commit")?;
    assert!(!commit.is_empty());
    assert!(commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
    Ok(commit)
}

fn turned_down(case: Case, says: Says, end: Outcome, due: &[&str]) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    let row = listed(&repo)?;
    if end == Outcome::Regression {
        counted_preflight(&repo)?;
    }
    let run = worked(&repo, says, &[CURED])?;
    assert_eq!(run.outcome, end, "{}", case.variant);
    assert!(!repo.state_dir.join("verify-count").exists());
    assert_eq!(stages(&repo, run.ticket.id)?, due, "handed to a writer");
    assert!(repo.approvals()?.is_empty());
    assert_eq!(repo.above(row)?[0].outcome, Some(end), "left to try again");
    keyed_before(&repo)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "tried twice");
    fs::create_dir_all(repo.root.join("tool"))?;
    fs::write(repo.root.join("tool/go.sum"), "x.test/y v1.0.0 h1:z\n")?;
    repo.git(&["add", "-f", "tool"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "tool"])?;
    assert!(
        looked(&repo, &[CURED])?.is_empty(),
        "tried for another lock"
    );
    age(&repo, run.ticket.id, DAY_MS)?;
    assert!(listed(&repo)? > row, "rests for ever");
    let again = worked(&repo, says, &[CURED])?;
    assert_eq!(again.outcome, end);
    age(&repo, again.ticket.id, DAY_MS)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "rested no longer");
    touch(&repo)?;
    listed(&repo)?;
    repo.git(&["revert", "--no-edit", "HEAD"])?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "tried at once");
    ranged(&repo)?;
    let next = listed(&repo)?;
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    let error = repo.refuse(row, ("not this one", false), unsent).err();
    let error = error.context("hid the attempt that goes on")?;
    assert!(
        format!("{error:#}").contains(&format!("row {next}")),
        "{error:#}"
    );
    assert!(looked(&repo, &[CURED])?.is_empty(), "asked again");
    repo.refuse(row, ("not this one", false), unsent)?;
    Ok(())
}

fn age(repo: &Repo, run: u64, by_ms: u64) -> Result<()> {
    let earlier = "UPDATE run SET record = json_set(record, '$.finished_ms',
        record ->> '$.finished_ms' - ?1) WHERE id = ?2";
    assert!(by_ms > 0);
    assert_eq!(repo.write(earlier, (by_ms, run))?, 1);
    Ok(())
}

fn touch(repo: &Repo) -> Result<()> {
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    let touched = lock.replace("left@1.0.0", "left@1.0.1");
    assert_ne!(touched, lock);
    fs::write(repo.root.join("bun.lock"), touched)?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "touched"])?;
    Ok(())
}

fn ranged(repo: &Repo) -> Result<()> {
    for file in ["package.json", "bun.lock"] {
        let text = fixture_text(repo.root.join(file))?;
        let ranged = text.replace(r#""zod":"4.3.6""#, r#""zod":"^4.0.0""#);
        assert_ne!(ranged, text);
        fs::write(repo.root.join(file), ranged)?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "ranged"])?;
    Ok(())
}

fn keyed_before(repo: &Repo) -> Result<()> {
    let older = "UPDATE line SET same = json_array(body ->> '$.update.manifest',
        body ->> '$.update.section', body ->> '$.update.package')
        WHERE body ->> '$.update' IS NOT NULL";
    assert!(repo.write(older, [])? > 0);
    Ok(())
}

fn kept_rows() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let two = [CURED, ("GHSA-two", "4.2.0", "4.6.6")];
    let row = looked(&repo, &two)?.swap_remove(0);
    let update = row.bug()?.update.clone().context("no update")?;
    assert_eq!(update.ids.len(), 2);
    keyed_before(&repo)?;
    touch(&repo)?;
    let renewed = looked(&repo, &[CURED])?.swap_remove(0);
    let next = renewed.bug()?.update.clone().context("no update")?;
    assert_eq!((renewed.id, next.ids.len()), (row.id, 1));
    assert_ne!(next.lock, update.lock);
    let again = again(&repo, &[])?.swap_remove(0);
    assert_eq!(again, renewed, "a cached look changed the row");
    assert!(looked(&repo, &[])?.is_empty(), "kept a closed hole");
    let row = listed(&repo)?;
    let cut = worked(&repo, Says::Cut, &[CURED])?;
    assert_eq!(cut.outcome, Outcome::Interrupted);
    let held = repo.above(row)?.swap_remove(0);
    assert_eq!(held.state, Progress::Taken);
    keyed_before(&repo)?;
    let beside = "INSERT INTO line (kind, words, body, added_by, same) SELECT kind, words,
        json_set(body, '$.update.manifest', 'a/package.json'), added_by, 'a' FROM line
        WHERE id = ?1";
    assert_eq!(repo.write(beside, [row])?, 1);
    let lock = fixture_text(repo.root.join("bun.lock"))?;
    fs::write(repo.root.join("bun.lock"), lock.replace("1.0.1", "1.0.2"))?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "moved"])?;
    assert_eq!(looked(&repo, &[CURED])?, [held], "replaced a taken row");
    Ok(())
}

fn old_update(repo: &Repo) -> Result<()> {
    let old = listed(repo)?;
    let high = "INSERT INTO line (kind, words, body, added_by, same) SELECT kind, words,
        json_set(body, '$.claim.severity', 'high', '$.update.package', 'left'),
        added_by, 'left' FROM line WHERE id = ?1";
    assert_eq!(repo.write(high, [old])?, 1);
    let low = "UPDATE line SET added_ms = 1, body = json_set(body, '$.claim.severity', 'low')
        WHERE id = ?1";
    assert_eq!(repo.write(low, [old])?, 1);
    let ordinary = "INSERT INTO line (kind, words, body, added_by, same, added_ms)
        SELECT kind, 'ordinary', json_remove(body, '$.update'), added_by, 'ordinary', 0
        FROM line WHERE same = 'left'";
    assert_eq!(repo.write(ordinary, [])?, 1);
    let offered = repo.offered(now_ms()?)?;
    assert_ne!(offered[0].id, old);
    assert!(offered[0].is_urgent());
    assert!(
        offered
            .iter()
            .any(|row| !row.is_urgent() && row.added_ms == 0)
    );
    let mut ignored = |_| {};
    let mut controller = intent::controller(repo, &mut ignored);
    controller.options.turn = symbiote_core::schedule::ordinary_turn(3);
    let team = team(Says::Yes, &[CURED]);
    let first = controller
        .pick(&mut Held::new(), team.models())?
        .context("no update")?;
    assert_eq!(
        repo.above(old)?[0].run,
        Some(first.run),
        "the old update starved"
    );
    Ok(())
}

fn shared_lock(repo: &Repo) -> Result<()> {
    let row = listed(repo)?;
    let mut ignored = |_| {};
    let mut controller = intent::controller(repo, &mut ignored);
    let mut team = team(Says::Yes, &[CURED]);
    let first = controller
        .pick(&mut Held::new(), team.models())?
        .context("no update")?;
    assert_eq!(repo.above(row)?[0].run, Some(first.run));
    let beside = "INSERT INTO line (kind, words, body, added_by, same) SELECT kind, words,
        json_set(body, '$.update.manifest', ?3, '$.update.package', 'left',
            '$.target', ?3, '$.update.lockfile', ?2), added_by, ?2
        FROM line WHERE id = ?1";
    for (lock, manifest) in [
        ("bun.lock", "a/package.json"),
        ("second.lock", "package.json"),
        ("other.lock", "a/package.json"),
    ] {
        assert_eq!(repo.write(beside, (row, lock, manifest))?, 1);
    }
    let ready = || -> Result<usize> {
        let offered = repo.offered(now_ms()?)?;
        Ok(offered.iter().filter(|row| row.kind == Kind::Bug).count())
    };
    assert_eq!(ready()?, 1, "only the independent lock is free");
    assert!(controller.work(first, &mut team)?.is_break());
    assert_eq!(ready()?, 3, "a deferred update still holds the lock");
    Ok(())
}

fn waits(variant: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), Case { variant, ..PLAIN })?;
    let row = listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Interrupted, "{variant}");
    let row = repo.above(row)?.swap_remove(0);
    assert_eq!(row.outcome, None, "{variant} counted as an attempt");
    let is_late = row.after_ms > 30_000_000_000_000;
    assert_eq!(is_late, variant == "young", "{}", row.after_ms);
    Ok(())
}

const LATER: Hole = ("GHSA-zod", "4.0.0", "4.6.7");

fn recent() -> Result<()> {
    use symbiote_core::pace::HOUR_MS;
    let closed = ("MAL-urgent", "4.0.0", "4.6.6");
    let urgent = [CURED, closed];
    let remaining = [CURED, ("MAL-urgent", "3.0.0", "4.6.6")];
    let open = [CURED, ("MAL-urgent", "4.0.0", UNFIXED)];
    for (name, holes) in [
        ("recent", &[CURED][..]),
        ("recent", &open),
        ("recent", &remaining),
        ("recent-along", &urgent),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), variant(name))?;
        let row = listed(&repo)?;
        let run = worked(&repo, Says::Yes, holes)?;
        assert_eq!(run.outcome, Outcome::Interrupted);
        let until = repo.above(row)?[0].after_ms;
        assert!((69 * HOUR_MS..=70 * HOUR_MS).contains(&(until - now_ms()?)));
        assert_eq!(again(&repo, &[])?[0].after_ms, until);
    }
    let dir = tempdir()?;
    let repo = project(dir.path(), variant("recent"))?;
    listed(&repo)?;
    let unrelated = [CURED, closed, ("MAL-other", "3.0.0", "4.0.0")];
    assert_eq!(
        worked(&repo, Says::Yes, &unrelated)?.outcome,
        Outcome::Ready
    );
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    listed(&repo)?;
    assert_eq!(
        worked(&repo, Says::Yes, &remaining)?.outcome,
        Outcome::Ready
    );
    let dir = tempdir()?;
    let repo = project(dir.path(), variant("recent"))?;
    let row = looked(&repo, &urgent)?.swap_remove(0);
    assert_eq!(
        row.bug()?.claim.as_ref().context("no claim")?.severity,
        Some(Severity::Critical)
    );
    let held = worked(&repo, Says::Yes, &open)?;
    assert_eq!(held.outcome, Outcome::Interrupted);
    let until = repo.above(row.id)?[0].after_ms;
    assert!(until > now_ms()?);
    assert_eq!(again(&repo, &[])?[0].after_ms, until);
    let old = "UPDATE stage SET record = json_set(record, '$.meter.reason', 'operation_failed')
        WHERE run = ?1 AND record ->> '$.action' = 'prove'";
    assert_eq!(repo.write(old, [held.ticket.id])?, 1);
    let repo = Repo::open(dir.path())?;
    let retry = again(&repo, &[])?.swap_remove(0);
    assert_eq!((retry.id, retry.after_ms), (row.id, 0));
    assert_eq!(worked(&repo, Says::Yes, &urgent)?.outcome, Outcome::Ready);
    Ok(())
}

fn scheduled() -> Result<()> {
    use symbiote_engine::advisory::scan;
    use symbiote_service::{LOOK_AGAIN_MS, Look};
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let mut look = Look::default();
    let mut turn = |at| {
        let signal = look.turn(&repo, || Known(vec![]), &|| at, &|| false)?;
        assert!(!look.is_looking(), "fetched instead of reading the report");
        Ok::<_, anyhow::Error>(signal)
    };
    scan(&repo, &mut Known(vec![]), None, None, true)?;
    let now = now_ms()?;
    assert!(!turn(now)?);
    scan(&repo, &mut Known(vec![CURED]), None, None, true)?;
    assert!(turn(now + LOOK_AGAIN_MS)?, "missed a replacement report");
    assert!(!turn(now + 2 * LOOK_AGAIN_MS)?, "woke twice");
    let run = worked(&repo, Says::No, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Rejected);
    let at = now + 5 * LOOK_AGAIN_MS;
    let ended = "UPDATE run SET record = json_set(record, '$.finished_ms', ?1) WHERE id = ?2";
    assert_eq!(repo.write(ended, (at - DAY_MS, run.ticket.id))?, 1);
    assert!(!turn(now + 3 * LOOK_AGAIN_MS)?);
    assert!(!turn(at - 1)?, "retried early");
    assert!(turn(at)?, "missed the retry deadline");
    assert!(!turn(at + LOOK_AGAIN_MS)?, "repeated a wake");
    Ok(())
}

fn retired() -> Result<()> {
    let dir = tempdir()?;
    let young = Case {
        variant: "young",
        ..PLAIN
    };
    let repo = project(dir.path(), young)?;
    let row = listed(&repo)?;
    worked(&repo, Says::Yes, &[CURED])?;
    let until = repo.above(row)?[0].after_ms;
    assert!(until > now_ms()?);
    let next = looked(&repo, &[LATER])?.swap_remove(0);
    assert!(next.id != row && next.after_ms == 0, "inherited the wait");
    let row = listed(&repo)?;
    assert_eq!(
        repo.above(row)?[0].after_ms,
        until,
        "forgot the release age"
    );
    assert!(looked(&repo, &[])?.is_empty(), "kept a young closed hole");
    let moved = listed(&repo)?;
    ranged(&repo)?;
    let row = listed(&repo)?;
    assert_ne!(row, moved, "rewrote where a waiting row is declared");
    assert!(looked(&repo, &[])?.is_empty());
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    repo.refuse(row, ("not this one", false), unsent)?;
    assert_eq!(looked(&repo, &[LATER])?.len(), 1);
    assert!(looked(&repo, &[CURED])?.is_empty(), "kept a replaced row");
    Ok(())
}

fn survivors() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    looked(&repo, &[CURED, ("GHSA-two", "4.2.0", "4.6.6")])?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let proof = repo.inspect(run.ticket.id, true)?;
    let proof = &proof["evidence"]["candidate"]["proof"];
    assert_eq!(proof["update"]["update"]["ids"], json!(["GHSA-zod"]));
    Ok(())
}

fn partly() -> Result<()> {
    for other in [
        ("GHSA-open", "4.0.0", UNFIXED),
        ("GHSA-far", "4.0.0", "5.0.0"),
    ] {
        let dir = tempdir()?;
        let repo = project(dir.path(), PLAIN)?;
        let holes = [other, CURED];
        let row = looked(&repo, &holes)?.swap_remove(0);
        let update = row.bug()?.update.clone().context("no update")?;
        assert_eq!(
            (update.ids, &*update.to),
            (vec!["GHSA-zod".into()], "4.6.6")
        );
        let run = worked(&repo, Says::Yes, &holes)?;
        assert_eq!(run.outcome, Outcome::Ready, "{other:?}");
    }
    Ok(())
}

fn elsewhere(case: Case, due: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    let row = looked(&repo, &[CURED])?.pop().context("not listed")?;
    let mut team = team(Says::Yes, &[CURED]);
    let mut ignored = |_| {};
    let run = intent::controller(&repo, &mut ignored).round(&mut team)?;
    let run = run.context("no round")?;
    assert_eq!(run.outcome, Outcome::Ready, "{} {due}", case.variant);
    let main = repo.base()?.head;
    let mut host = MemHost::at(main.clone());
    let told = sent(&repo, run.ticket.id, &mut host)?;
    assert_eq!(told["outcome"], "landed", "{told}");
    let changed = repo.git(&["diff", "--name-only", &main, &host.merged[0]])?;
    assert_eq!(changed, due);
    let lock = repo.git(&["show", &format!("{}:bun.lock", host.merged[0])])?;
    assert!(!lock.contains("zod@4.3.6"), "{} is still held", row.id);
    Ok(())
}

fn twice() -> Result<()> {
    let dir = tempdir()?;
    let twice = Case {
        variant: "twice",
        ..PLAIN
    };
    let repo = project(dir.path(), twice)?;
    let row = looked(&repo, &[CURED])?.swap_remove(0);
    let first = row.bug()?.update.as_ref().context("no update")?;
    assert_eq!(first.from, "4.3.6", "the declared version wins a tie");
    let both = [
        ("GHSA-zod", "4.3.1", "4.6.6"),
        ("MAL-urgent", "4.2.0", "4.3.0"),
    ];
    let urgent = looked(&repo, &both)?.swap_remove(0);
    let change = urgent.bug()?.update.as_ref().context("no update")?;
    assert_eq!((&*change.from, &*change.to), ("4.2.0", "4.3.0"));
    let later = now_ms()? + DAY_MS;
    let wait = "UPDATE line SET after_ms = ?1 WHERE id = ?2";
    assert_eq!(repo.write(wait, (later, urgent.id))?, 1);
    let row = again(&repo, &both)?.swap_remove(0);
    assert_eq!(row.bug()?.update.as_ref(), Some(first));
    assert_eq!(row.after_ms, 0);
    assert_eq!(again(&repo, &both)?, std::slice::from_ref(&row));
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    repo.refuse(row.id, ("not this one", false), unsent)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "asked for its sibling");
    Ok(())
}

fn refusal_kept() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let fix = repo.approvals()?.swap_remove(0);
    ranged(&repo)?;
    assert_eq!(looked(&repo, &[])?.len(), 1, "retired a waiting approval");
    let row = looked(&repo, &[LATER])?.swap_remove(0);
    let kept = row.bug()?.update.as_ref().context("no update")?;
    assert_eq!(kept.to, "4.6.6", "rewrote a row awaiting approval");
    assert_eq!(row.state, Progress::Taken);
    let unsent = || -> Result<&mut MemHost> { bail!("nothing was sent") };
    repo.refuse(fix.id, ("not now", false), unsent)?;
    keyed_before(&repo)?;
    touch(&repo)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "asked again");
    let other = fixture_text(repo.root.join("bun.lock"))?.replace("zod@4.3.6", "zod@4.3.5");
    fs::write(repo.root.join("bun.lock"), other)?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "other"])?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "asked for a sibling");
    age(&repo, run.ticket.id, 99 * DAY_MS)?;
    assert!(looked(&repo, &[CURED])?.is_empty(), "a refusal expired");
    Ok(())
}

fn locally(repo: &Repo) -> Result<()> {
    counted_preflight(repo)?;
    let path = repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fixture_bytes(&path)?)?;
    (policy["checks"], policy["default_checks"]) = (json!([]), json!([]));
    fs::write(path, serde_json::to_vec(&policy)?)?;
    assert!(repo.github_policy()?.required("main").is_empty());
    Ok(())
}

fn moved(file: &str, change: fn(&str) -> String, end: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let is_local = file == "local.ts";
    match is_local {
        true => locally(&repo)?,
        false => crate::delivery::preflight(&repo)?,
    }
    listed(&repo)?;
    let cut = worked(&repo, Says::Cut, &[CURED])?;
    wake(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.ticket.id, cut.ticket.id);
    let due = ["bun.lock", "package.json"].map(|path| {
        let at = format!("{}:{path}", run.ticket.proposal.as_ref()?.commit);
        repo.git(&["show", &at]).ok()
    });
    let text = fixture_text(repo.root.join(file)).unwrap_or_default();
    let next = change(&text);
    if next == text {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(repo.root.join(file), mode)?;
    }
    fs::write(repo.root.join(file), next)?;
    repo.git(&["add", "-f", file])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "moved"])?;
    let main = repo.base()?.head;
    let mut host = MemHost::at(main.clone());
    host.failures = u32::from(end == "rejected") * 5;
    let checks = || -> Result<u64> {
        let sql = "SELECT '' || count(*) FROM attempt WHERE record ->> '$.action' = 'verify'";
        Ok(repo.read(sql, [])?[0])
    };
    let before = checks()?;
    let told = sent(&repo, run.ticket.id, &mut host)?;
    assert_eq!(told["outcome"], end, "{file}: {told}");
    if is_local {
        assert_eq!(crate::fixture::rebase::verifier_calls(&repo)?, 2);
    }
    let is_again = !looked(&repo, &[CURED])?.is_empty();
    assert_eq!(is_again, end == "stale", "{file}");
    assert!(
        end == "stale" || checks()? == before + u64::from(is_local),
        "{file}: checked anew or not at all"
    );
    let Some(merged) = host.merged.first() else {
        assert_ne!(end, "landed");
        return Ok(());
    };
    let changed = repo.git(&["diff", "--name-only", &main, merged])?;
    assert_eq!(changed, "bun.lock\npackage.json");
    for (path, due) in ["bun.lock", "package.json"].into_iter().zip(due) {
        assert_eq!(repo.git(&["show", &format!("{merged}:{path}")]).ok(), due);
    }
    Ok(())
}

fn sent(repo: &Repo, id: u64, host: &mut MemHost) -> Result<Value> {
    let mut team = team(Says::Yes, &[]);
    let mut told = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        if told["outcome"].is_string() || told["gate"] == "failed" {
            break;
        }
        told = deliver(repo, id, host, &mut team)?;
    }
    assert_eq!(team.team.model.asked, 0, "asked about it again");
    Ok(told)
}

fn team(says: Says, holes: &[Hole]) -> Updating<Reviewer, Local, Known> {
    Updating {
        team: Team {
            model: Reviewer {
                says,
                asked: 0,
                told_passed: false,
            },
            sandbox: Local(&REGISTRY, || false),
        },
        source: Known(holes.to_vec()),
    }
}

fn everywhere() -> Result<()> {
    let ranged = Case {
        requirement: "^4.0.0",
        tested: "^4.0.0",
        ..PLAIN
    };
    let (alone, both) = ("bun.lock", "bun.lock\npackage.json");
    elsewhere(ranged, alone)?;
    let forced = Case {
        variant: "forced",
        ..ranged
    };
    elsewhere(forced, both)?;
    let indirect = Case {
        variant: "indirect",
        tested: "none",
        ..PLAIN
    };
    elsewhere(indirect, alone)?;
    for variant in ["held", "held-empty", "held-other"] {
        elsewhere(
            Case {
                variant,
                ..indirect
            },
            both,
        )?;
    }
    let along = Case {
        variant: "along",
        ..PLAIN
    };
    elsewhere(along, both)?;
    let nested = Case {
        folder: "packages/a",
        ..PLAIN
    };
    let inside = "bun.lock\npackages/a/package.json";
    elsewhere(nested, inside)?;
    let doubled = Case {
        variant: "doubled",
        ..nested
    };
    elsewhere(doubled, inside)
}

pub(in super::super) fn replay() -> Result<()> {
    parts(&[
        broken_after_move,
        || sealed(&project(tempdir()?.path(), variant("big"))?),
        kept_rows,
        || old_update(&project(tempdir()?.path(), PLAIN)?),
        || shared_lock(&project(tempdir()?.path(), variant("young"))?),
        retired,
        recent,
        scheduled,
        survivors,
        refusal_kept,
        partly,
        twice,
        everywhere,
        || waits("young"),
        || waits("unpublished"),
        || waits("rewrites"),
        || moved("other.ts", |_| "export const extra = 1\n".into(), "landed"),
        || moved("local.ts", |_| "export const extra = 1\n".into(), "landed"),
        || {
            moved(
                "bun.lock",
                |lock| lock.replace("left@1.0.0", "left@1.0.1"),
                "stale",
            )
        },
        || moved("bun.lock", str::to_owned, "stale"),
        || moved("new.test.ts", |_| HELD.into(), "rejected"),
        rejected,
        || set_up(variant("own-setup")),
        installed_anew,
        broken_before,
        compared,
    ])
}

fn variant(variant: &'static str) -> Case {
    Case { variant, ..PLAIN }
}

fn rejected() -> Result<()> {
    let broken = Case {
        tested: "4.3.6",
        ..PLAIN
    };
    let failed = ["resolved", "checks_failed"];
    for case in [broken, variant("stale"), variant("impostor")] {
        turned_down(case, Says::Yes, Outcome::Regression, &failed)?;
    }
    let refused = ["checks_failed"];
    turned_down(variant("foreign"), Says::Yes, Outcome::NoRepair, &refused)?;
    let due = ["resolved", "passed", "rejected"];
    turned_down(PLAIN, Says::No, Outcome::Rejected, &due)?;
    Ok(())
}

fn broken_after_move() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    crate::delivery::preflight(&repo)?;
    listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    fs::write(repo.root.join(".symbiote.json"), TYPED)?;
    repo.git(&["add", "-f", ".symbiote.json"])?;
    intent::commit(&repo, "types.ts", Some("process.exit(1)\n"))?;
    let mut host = MemHost::at(repo.base()?.head);
    host.red = true;
    let parked = sent(&repo, id, &mut host)?;
    assert!(parked["pending"]["blocked_ms"].is_number());
    let prior = "INSERT INTO run (id, record, proof, written)
        SELECT 101, json_set(record, '$.run.id', 101), proof, 101 FROM run WHERE id = ?1";
    assert_eq!(repo.write(prior, [id])?, 1);
    let watching = "INSERT INTO line (kind, same, words, added_by, run, body)
        SELECT kind, '101', words, added_by, 101, json_set(body, '$.merged_nr', 1,
            '$.phase', json_object('monitoring', body ->> '$.base'), '$.base', ?2,
            '$.left.id', 101, '$.blocked_ms', NULL, '$.proven_on', NULL,
            '$.branch', format('symbiote/101-%.12s', body ->> '$.commit'))
        FROM line WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(watching, (id, run.ticket.base.head))?, 1);
    for running in [false, true, true] {
        host.main_running = running;
        let held = sent(&repo, id, &mut host)?;
        assert!(held["pending"]["blocked_ms"].is_number(), "{held}");
        assert_eq!(held["pending"]["tries"], 0);
        assert!(host.merged.is_empty());
    }
    let prior = repo.inspect(id, false)?["prior_attempts"].clone();
    assert!(prior.is_null(), "checked anew: {prior}");
    intent::commit(&repo, "types.ts", Some("process.exit(0)\n"))?;
    let mut clean = MemHost::at(repo.base()?.head);
    assert_eq!(sent(&repo, id, &mut clean)?["outcome"], "landed");
    assert_eq!(clean.merged.len(), 1);
    Ok(())
}

fn broken_before() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    fs::write(repo.root.join(".symbiote.json"), TYPED)?;
    fs::write(repo.root.join("types.ts"), "process.exit(1)\n")?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "types"])?;
    let row = listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Interrupted, "blamed the update");
    assert_eq!(repo.above(row)?[0].outcome, None);
    wake(&repo)?;
    repo.write("DELETE FROM baseline", [])?;
    let mut controller = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    let waiting = controller.pick(&mut Held::new(), team(Says::Yes, &[CURED]).models())?;
    assert!(waiting.is_none(), "retried on the broken base");
    let fix = repo.rows(Some(Kind::Fix), None)?.remove(0);
    assert_eq!(fix.state, Progress::Waiting);
    assert!(fix.after_ms > now_ms()?);
    intent::commit(&repo, "types.ts", Some("process.exit(0)\n"))?;
    controller.options.only_requested = true;
    assert!(controller.pick(&mut Held::new(), &[])?.is_none());
    assert_eq!(repo.above(row)?[0].state, Progress::Waiting);
    repo.feedback(run.ticket.id, symbiote_core::Feedback::Useful)?;
    assert_eq!(repo.above(row)?[0].state, Progress::Waiting, "closed again");
    let fresh = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(fresh.outcome, Outcome::Ready);
    assert_eq!(fresh.ticket.bug, Some(row));
    assert_ne!(fresh.ticket.id, run.ticket.id);
    assert_eq!(fresh.ticket.base, repo.base()?);
    assert_eq!(stages(&repo, fresh.ticket.id)?[0], "resolved");
    let retired = repo.above(fix.id)?.remove(0);
    assert_eq!(retired.outcome, Some(Outcome::Stale));
    assert_eq!(retired.takes, fix.takes, "tried the old candidate");
    Ok(())
}

const BROKEN: &str = "import { appendFileSync } from 'node:fs'
import { expect, test } from 'bun:test'
test('broken here', () => {
  appendFileSync('SEEN', '.')
  expect(1).toBe(2)
})
";
const MANY: &str = "import { expect, test } from 'bun:test'
for (let at = 0; at < 60; at++) test('broken ' + at, () => expect(1).toBe(2))
";
const BUSY: &str = "import { existsSync, writeFileSync } from 'node:fs'
import { expect, test } from 'bun:test'
test('busy', async () => {
  const held = await Bun.file('node_modules/zod/package.json').json()
  const first = held.version === '4.6.6' && !existsSync('SEEN-busy')
  if (first) writeFileSync('SEEN-busy', '')
  expect(first).toBe(false)
})
";
const HELD: &str = "import { expect, test } from 'bun:test'
test('held', async () => {
  const held = await Bun.file('node_modules/zod/package.json').json()
  expect(held.version).toBe('4.3.6')
})
";
const TYPES: &str = "const held = await Bun.file('node_modules/zod/package.json').json()
process.exit(held.version === '4.3.6' ? 0 : 1)
";
const TYPED: &str = r#"{"checks":[["bun","types.ts"],["bun","test"]]}"#;

const GENERATED: &str = "import { expect, test } from 'bun:test'
test('set up', async () => {
  expect(await Bun.file('generated').text()).toContain('4.6.6')
  expect(await Bun.file('old').exists()).toBe(false)
})
";

fn added(files: &[(&str, &str)], end: Outcome) -> Result<()> {
    let dir = tempdir()?;
    let crowded = Case {
        variant: "crowded",
        ..PLAIN
    };
    let repo = project(dir.path(), crowded)?;
    crate::delivery::preflight(&repo)?;
    let seen = dir.path().join(".git/seen");
    let seen = seen.to_str().context("odd path")?;
    for (path, text) in files {
        fs::write(repo.root.join(path), text.replace("SEEN", seen))?;
    }
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "added"])?;
    listed(&repo)?;
    let mut team = team(Says::Yes, &[CURED]);
    let run = ran(&repo, &mut team)?;
    assert_eq!(run.outcome, end, "{files:?}");
    let asked = team.team.model.asked;
    assert_eq!(asked > 0, end == Outcome::Ready, "{files:?}");
    assert!(!team.team.model.told_passed, "a comparison called passed");
    let id = run.ticket.id;
    let trace = repo.inspect(id, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    let verify = stages.iter().find(|stage| stage["action"] == "verify");
    let meter = &verify.context("unverified")?["meter"];
    let is_compared = meter["differential_pass"] == true;
    assert_eq!(is_compared, end == Outcome::Ready, "{files:?}");
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let known = repo.baseline(&plan)?;
    if files.iter().any(|(path, _)| *path == "env.test.ts") {
        let old = [["env.test.ts", "broken here"], ["moved.test.ts", "moved"]];
        let old = old.map(|test| test.map(str::to_owned));
        assert_eq!(known, Some(old.to_vec()), "not the project before");
        let runs = if files.len() == 1 { ".." } else { "..." };
        assert_eq!(fixture_text(seen)?, runs, "unexpected full suite count");
    }
    if end == Outcome::Ready {
        assert!(repo.land_run(id).is_err(), "landed on a comparison");
        let is_red = files.len() > 1;
        let mut host = MemHost::at(repo.base()?.head);
        host.red = is_red;
        let told = sent(&repo, id, &mut host)?;
        let is_landed = told["outcome"] == "landed" && host.merged.len() == 1;
        let is_held = told["gate"] == "failed" && host.merged.is_empty();
        assert!([is_landed, is_held][usize::from(is_red)], "{told}");
    }
    Ok(())
}

fn compared() -> Result<()> {
    added(&[("env.test.ts", BROKEN)], Outcome::Ready)?;
    added(&[("many.test.ts", MANY)], Outcome::Ready)?;
    let crowded = [("env.test.ts", BROKEN), ("busy.test.ts", BUSY)];
    added(&crowded, Outcome::Ready)?;
    added(&[("held.test.ts", HELD)], Outcome::Regression)?;
    let typed = [("types.ts", TYPES), (".symbiote.json", TYPED)];
    added(&typed, Outcome::Regression)
}

fn set_up(case: Case) -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), case)?;
    let own = "git diff --quiet && cp package.json generated && \
        (grep -q 4.6.6 package.json || touch old)";
    let own = json!({"setup": [["sh", "-c", own]]}).to_string();
    fs::write(repo.root.join(".symbiote.json"), own)?;
    fs::write(repo.root.join("generated.test.ts"), GENERATED)?;
    repo.git(&["add", "-f", "-A"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "setup"])?;
    listed(&repo)?;
    let run = worked(&repo, Says::Yes, &[CURED])?;
    assert_eq!(run.outcome, Outcome::Ready);
    let landed = repo.land_run(run.ticket.id)?;
    assert_eq!(landed.outcome, Outcome::Landed);
    assert!(fixture_text(repo.root.join("bun.lock"))?.contains("zod@4.6.6"));
    Ok(())
}

fn installed_anew() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path(), PLAIN)?;
    let inventory = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inventory, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    Local(&REGISTRY, || false).prepare(&plan, &snapshot)?;
    listed(&repo)?;
    assert_eq!(worked(&repo, Says::Yes, &[CURED])?.outcome, Outcome::Ready);
    Ok(())
}
