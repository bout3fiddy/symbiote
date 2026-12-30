use super::queued::{another, propose};
use super::*;

struct Overtaken<'a> {
    repo: &'a Repo,
    probe: RebaseProbe,
    next: (u64, MemHost),
    is_red: bool,
}

impl Workers for Overtaken<'_> {
    fn need(&self) -> f64 {
        self.probe.need()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        let (id, host) = &mut self.next;
        if matches!(step, Step::Review(_)) && !self.is_red {
            assert_eq!(host.merges, 0, "checked twice for one move");
            for _ in 0..SETTLE_STEPS_MAX {
                if host.merges == 0 {
                    self.repo
                        .accept_with(*id, ANY_TIME, || Ok(Some(&mut *host)))?;
                }
            }
            assert_eq!(host.merges, 1, "waited for another fix's re-check");
            self.repo.git(&["reset", "--hard", &host.main])?;
        }
        self.probe.execute(step, plan, snapshot, sheet)
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    red_main(case)?;
    dropped(case, false)?;
    dropped(case, true)?;
    waiting(case, false)?;
    waiting(case, true)?;
    let lives = [
        (Verdict::Approve, false, "landed"),
        (Verdict::Reject, false, "rejected"),
        (Verdict::Reject, true, "rejected"),
    ];
    abreast(&lives, |&(verdict, is_red, end)| {
        let dir = tempdir()?;
        let other = another(case, "other");
        let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
        fs::write(repo.root.join(other.path), other.source)?;
        repo.git(&["add", other.path])?;
        advance(&repo, case, Change::Overlap)?;
        let next = propose(&repo, other)?;
        let host = || {
            Ok::<_, anyhow::Error>(MemHost {
                main: repo.base()?.head,
                ..Default::default()
            })
        };
        let mut own = host()?;
        own.red = is_red;
        let mut team = Overtaken {
            repo: &repo,
            probe: RebaseProbe::new(case, verdict)?,
            next: (next, host()?),
            is_red,
        };
        let mut told = Value::Null;
        for _ in 0..SETTLE_STEPS_MAX {
            if let Some(fix) = repo.take_recheck(ANY_TIME, true, &|_| false) {
                fix.run(&repo, &mut team)??;
                own.main.clone_from(&team.next.1.main);
            } else if told["outcome"].is_null() {
                told = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut own)))?;
            }
        }
        assert_eq!(told["outcome"], end, "lost what the re-check said");
        assert_eq!(team.next.1.merges, u32::from(!is_red));
        assert_eq!(own.merges, u32::from(end == "landed"));
        if !is_red && end == "rejected" {
            assert!(own.published.is_empty(), "sent a refused fix");
            assert_ne!(repo.inspect(id, false)?["run"]["base"]["head"], own.main);
        }
        assert_eq!(
            team.probe.dispatches, 3,
            "repeated a check after a separate change"
        );
        Ok(())
    })
    .map(drop)
}

fn full_reviews(repo: &Repo, case: Sample) -> Result<()> {
    assert!(repo.is_recheck_due(ANY_TIME));
    assert!(repo.take_recheck(ANY_TIME, false, &|_| false).is_none());
    for nr in 0..symbiote_core::schedule::WORKERS_MAX {
        let mut bug = resume::found(case, None)?;
        bug.target = Some(format!("source{nr}.ts"));
        intent::hold(repo, repo.add_row(&bug.draft())?, Action::Review)?;
    }
    assert!(!repo.is_recheck_due(ANY_TIME), "review skipped its turn");
    let end = "UPDATE stage SET record = json_set(record, '$.duration_ms', 1) WHERE run > 90";
    assert!(repo.write(end, [])? > 0);
    Ok(())
}

fn waiting(case: Sample, touched: bool) -> Result<()> {
    let dir = tempdir()?;
    let samples = [another(case, "other"), another(case, "third"), case];
    let (run, ids) = shared::queue(dir.path(), &samples)?;
    let (first, ready) = (ids[2], ids[0]);
    let mut pair = shared::Pair { run, ids };
    let run = &mut pair.run;
    let repo = &run.repo.clone();
    assert_eq!(repo.write(shared::RATE, (first, "medium", 1))?, 1);
    assert_eq!(run.due()?, Some(first));
    advance(repo, case, Change::Overlap)?;
    run.host.main = repo.base()?.head;
    repo.accept(first, || Ok(&mut run.host))?;
    let split = "UPDATE line SET body = json_set(body, '$.split', json(?2))
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(split, (first, "true"))?, 1);
    assert_eq!(run.due()?, Some(first), "a split fix lost its turn");
    assert_eq!(repo.write(split, (first, "false"))?, 1);
    assert_eq!(run.due()?, Some(ready), "a check held up two ready fixes");
    assert_eq!(repo.write(shared::RATE, (first, "critical", 1))?, 1);
    assert_eq!(run.due()?, Some(first), "critical lost its turn");
    assert_eq!(repo.write(shared::RATE, (first, "medium", 1))?, 1);
    if !touched {
        let alone = "UPDATE line SET body = json_set(body, '$.refused', ?2)
            WHERE kind = 'approval' AND run = ?1";
        assert_eq!(repo.write(alone, (first, format!("{first:040x}")))?, 1);
    }
    let checks = if touched { 4 } else { 3 };
    for nr in 1..=checks {
        let fix = repo.take_recheck(ANY_TIME, true, &|_| false);
        let fix = fix.with_context(|| format!("no check while waiting at {nr}"))?;
        assert!(repo.accept(first, || Ok(&mut run.host)).is_err());
        fix.run(repo, &mut run.probe)??;
        assert_eq!(run.probe.dispatches, nr);
        if nr == 1 {
            if touched {
                let text = format!("export const changed = 2\n{}", case.source);
                alone::move_main(run, case.path, &text)?;
            } else {
                alone::move_main(run, "notes.md", "other work")?;
            }
            for _ in 0..2 {
                repo.accept(ready, || Ok(&mut run.host))?;
            }
            assert_eq!(run.host.published.len(), 1);
        }
        if nr + 1 == checks {
            assert_eq!(run.host.merges, 0);
            if !touched {
                full_reviews(repo, case)?;
            }
            repo.accept(ready, || Ok(&mut run.host))?;
            assert_eq!(run.host.merges, 1);
            repo.git(&["reset", "-q", "--hard", &run.host.main])?;
        }
    }
    assert_eq!(pair.run.host.merges, 1);
    pair.settle()?;
    assert_eq!(
        (pair.run.host.merges, pair.run.host.published.len()),
        (2, 2)
    );
    assert_eq!(pair.run.probe.dispatches, checks, "repeated a check");
    for nr in 0..3 {
        let receipt = pair.delivery(nr)?;
        assert_eq!(receipt["outcome"], "landed");
        assert_eq!(receipt["shared"] == true, nr < 2);
    }
    Ok(())
}

fn red_main(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [_, id]) = approved::two(dir.path(), case)?;
    let repo = &run.repo;
    fs::write(repo.state_dir.join("policy.json"), r#"{"max_files":2}"#)?;
    advance(repo, case, Change::RedMain)?;
    run.host.main = repo.base()?.head;
    repo.accept(id, || Ok(&mut run.host))?;
    for nr in 0..3 {
        if nr == 1 {
            let caller = "import { clampToMaximum } from './range'\n\
                export const limit = clampToMaximum(1, 2)\n";
            intent::commit(repo, "caller.ts", Some(caller))?;
            run.host.main = repo.base()?.head;
        }
        let fix = repo.take_recheck(ANY_TIME, false, &|_| false);
        fix.context("no free check")?.run(repo, &mut run.probe)??;
    }
    let waiting = repo.deliveries()?.pop().context("lost a waiting fix")?;
    assert_eq!(waiting.run, Some(id));
    assert!(waiting.approval()?.phase.sha().is_none());
    let trace = repo.inspect(id, false)?;
    assert_eq!(trace["companions"], json!(["caller.ts"]));
    assert_eq!(
        resume::told(&trace["prior_attempts"]),
        json!([
            ["prove", "reproduced"],
            ["prove", "reproduced"],
            ["verify", "checks_failed"]
        ])
    );
    assert!(run.host.published.is_empty());
    Ok(())
}

fn dropped(case: Sample, many: bool) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [other, id]) = approved::two(dir.path(), case)?;
    let policy = run.repo.state_dir.join("policy.json");
    fs::write(policy, r#"{"max_files":2}"#)?;
    if many {
        let names: Vec<_> = (0..63).map(|nr| format!("near{nr}.ts")).collect();
        for name in &names {
            fs::write(run.repo.root.join(name), "export const near = 1\n")?;
            run.repo.git(&["add", name])?;
        }
        let near = "UPDATE run SET record = json_set(record, '$.companions', json(?2))
            WHERE id = ?1";
        assert_eq!(run.repo.write(near, (id, json!(names).to_string()))?, 1);
    }
    let caller = "import { clampToMaximum } from './range'\n\
        export const limit = clampToMaximum(1, 2)\n";
    let source = format!("{}export const more = 1\n", another(case, "other").source);
    fs::write(run.repo.root.join("other.ts"), source)?;
    run.repo.git(&["add", "other.ts"])?;
    alone::move_main(&mut run, "caller.ts", caller)?;
    let repo = &run.repo;
    repo.accept(id, || Ok(&mut run.host))?;
    let trace = repo.inspect(id, false)?;
    let kept = trace["companions"].as_array().context("no companions")?;
    assert_eq!(kept[0], "caller.ts");
    assert_eq!(
        kept.len(),
        if many { 63 } else { 2 },
        "forgot what main changed"
    );
    let full = "UPDATE line SET body = body
        WHERE kind = 'approval' AND run = ?1 AND body ->> '$.split'";
    assert_eq!(repo.write(full, [id])?, usize::from(many));
    for nr in 1..=3 {
        if many {
            repo.accept(id, || Ok(&mut run.host))?;
        }
        let fix = repo.take_recheck(ANY_TIME, true, &|run| *run == other);
        fix.with_context(|| format!("landed without check {nr}"))?
            .run(repo, &mut run.probe)??;
    }
    assert_eq!(run.probe.dispatches, 3);
    assert_eq!(run.host.merges, 0);
    repo.accept(id, || Ok(&mut run.host))?;
    assert_eq!(run.host.published.len(), 1);
    Ok(())
}
