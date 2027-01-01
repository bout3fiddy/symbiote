use super::*;
use symbiote_core::schedule::Slot;

struct SplitVerify {
    hands: Hands,
    fail_verify: Vec<usize>,
    whole_fail: bool,
    failed: bool,
}

impl Workers for SplitVerify {
    fn models(&self) -> &'static [&'static str] {
        MODELS
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if let Step::Verify(_) = step
            && !self.failed
            && (self.whole_fail || !self.fail_verify.is_empty())
        {
            self.failed = true;
            let titles = told(step);
            self.hands.seen.push((Verify, titles.len()));
            sheet.correction = Some(json!({"check_diagnostic": WHY}));
            sheet.refused = self
                .fail_verify
                .iter()
                .map(|nr| (*nr, String::new(), WHY.to_owned()))
                .collect();
            sheet.meter.checks = vec![Check {
                phase: "check".into(),
                index: 0,
                code: 1,
                duration_ms: 1,
                test: None,
            }];
            assert!(sheet.refused.len() <= titles.len());
            assert_eq!(self.whole_fail, sheet.refused.is_empty());
            return Ok(Reply::Verify {
                checks: false,
                probes: [const { Observation::Pass }; REPLAYS],
            });
        }
        self.hands.execute(step, plan, snapshot, sheet)
    }
}

fn proof_rows(repo: &Repo, run: u64) -> Result<Vec<Row>> {
    let sql = "SELECT record FROM line WHERE kind = 'proof' AND run = ?1 ORDER BY id";
    let rows = repo.read::<Row>(sql, [run])?;
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row.run == Some(run)));
    Ok(rows)
}

fn open_proof(repo: &Repo, run: u64) -> Result<Row> {
    let open: Vec<_> = proof_rows(repo, run)?
        .into_iter()
        .filter(|row| row.state != Progress::Done)
        .collect();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].body.kind(), Kind::Proof);
    Ok(open.into_iter().next().expect("one open proof"))
}

fn age_run(repo: &Repo, run: u64, ms: u64) -> Result<()> {
    assert!(run > 0 && ms > 0);
    let sql = "UPDATE line SET added_ms = added_ms - ?2
        WHERE kind = 'proof' AND state = 'waiting' AND run = ?1";
    assert_eq!(repo.write(sql, (run, ms))?, 1);
    Ok(())
}

fn set_age_ms(repo: &Repo, run: u64, age_ms: u64) -> Result<()> {
    assert!(run > 0 && age_ms > 0);
    let now = symbiote_engine::now_ms()?;
    let sql = "UPDATE line SET added_ms = ?1
        WHERE kind = 'proof' AND state = 'waiting' AND run = ?2";
    assert_eq!(repo.write(sql, (now.saturating_sub(age_ms), run))?, 1);
    Ok(())
}

pub(crate) fn collection_deadline() -> Result<()> {
    lone_asked_and_boundaries()?;
    supplied_and_gather_veto()?;
    collection_reservation()?;
    requested_only_protection()
}

fn lone_asked_and_boundaries() -> Result<()> {
    for asked in [false, true] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", Severity::High)])?;
        if asked {
            let ask = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug'";
            assert_eq!(repo.write(ask, [])?, 1);
        }
        let pile = repo.piles()?.piles.remove(0);
        let due = pile.repair_due_ms();
        assert_eq!(pile.why, Why::Early);
        assert_eq!(due, pile.leaves_ms);
        assert_eq!(due - pile.bugs[0].since_ms, 300_000);
        assert!(due < u64::MAX);
        assert_eq!(repo.unfinished()?[0].after_ms, due);
        assert!(offered_repairs(&repo, due - 1)?.is_empty());
        assert_eq!(offered_repairs(&repo, due)?, [1]);
        assert_eq!(offered_repairs(&repo, due + 1)?, [1]);
        let mut ctl = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        assert!(ctl.pick(&mut Held::new(), MODELS)?.is_none());
        let now = symbiote_engine::now_ms()?;
        let set_exact = "UPDATE line SET added_ms = ?1 WHERE kind = 'proof' AND run = 1";
        assert_eq!(repo.write(set_exact, [now.saturating_sub(240_000)])?, 1);
        assert!(ctl.pick(&mut Held::new(), MODELS)?.is_none());
        assert_eq!(repo.write(set_exact, [now.saturating_sub(300_000)])?, 1);
        let expired = repo.piles()?.piles.remove(0);
        assert_eq!((expired.why, expired.repair_due_ms()), (Why::Due, 0));
        assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
        assert_eq!(left(&repo)?[0].why, Why::Due);
    }
    let dir = tempdir()?;
    let repo = proven(
        dir.path(),
        &[("one", Severity::High), ("two", Severity::High)],
    )?;
    let ask = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'one'";
    assert_eq!(repo.write(ask, [])?, 1);
    let pair = repo.piles()?.piles.remove(0);
    assert_eq!((pair.why, pair.repair_due_ms()), (Why::Asked, 0));
    assert_eq!(first_with(&repo, collecting())?, (Repair, 2));
    assert_eq!(left(&repo)?[0].why, Why::Asked);
    Ok(())
}

fn supplied_and_gather_veto() -> Result<()> {
    for harm in [Severity::High, Severity::Medium] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", harm)])?;
        let bug = listed(&repo, Kind::Bug)?[0].id;
        let edit = Edit {
            invariant: Some("upper bound".into()),
            test: None,
            edits: vec![FileEdit {
                path: "range.ts".into(),
                before: "export const one = 1\n".into(),
                after: "export const one = 10\n".into(),
            }],
            parts: vec![],
        };
        repo.add_row(&Draft {
            parent: Some(bug),
            words: "supplied fix".into(),
            body: Body::Fix(json!(edit)),
            added_by: symbiote_engine::line::AGENT.into(),
            run: None,
        })?;
        let pile = repo.piles()?.piles.remove(0);
        assert_eq!((pile.why, pile.repair_due_ms()), (Why::Early, 0));
        let mut ctl = Controller {
            repo: &repo,
            options: collecting(),
            emit: &mut |_| {},
        };
        let task = ctl
            .pick(&mut Held::new(), MODELS)?
            .context("supplied delayed")?;
        assert_eq!(task.run, 1);
        assert_eq!(repo.working()?[0].action, Repair);
    }
    let dir = tempdir()?;
    let repo = project(
        dir.path(),
        SOURCE,
        &[("one", Severity::High), ("two", Severity::Medium)],
    )?;
    commit(&repo, "other.ts", Some(SOURCE))?;
    let move_two = "UPDATE line SET body = json_set(body, '$.target', 'other.ts')
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(move_two, [])?, 1);
    prove(&repo, &mut Hands::default(), 2)?;
    age_run(&repo, 2, 61 * 60_000)?;
    commit(&repo, "other_symbiote.test.ts", Some("export {}\n"))?;
    unmatched(&repo)?;
    age_run(&repo, 1, 300_000)?;
    assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
    assert_eq!(
        repo.piles()?.chunks.get(&1).map(Vec::as_slice),
        Some(&[1][..])
    );
    assert_eq!(left(&repo)?[0].why, Why::Due);
    Ok(())
}

fn setup_reservation(root: &Path, harm: Severity) -> Result<Repo> {
    let repo = project(root, SOURCE, &[("one", harm)])?;
    commit(&repo, "b/other.ts", Some(SOURCE))?;
    commit(&repo, "c/third.ts", Some(SOURCE))?;
    prove(&repo, &mut Hands::default(), 1)?;
    tell(&repo, SOURCE, &[("two", Severity::High)])?;
    let move_two = "UPDATE line SET body = json_set(body, '$.target', 'b/other.ts')
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(move_two, [])?, 1);
    prove(&repo, &mut Hands::default(), 2)?;
    age_run(&repo, 2, 300_000)?;
    assert_eq!(first_with(&repo, collecting())?, (Repair, 1));
    let rule = Draft {
        parent: None,
        words: "Keep third bounded.".into(),
        body: Body::rule(None, Severity::Medium, vec![]),
        added_by: symbiote_engine::line::SYMBIOTE.into(),
        run: None,
    };
    let rule = repo.add_row(&rule)?;
    let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(done, [rule])?, 1);
    let place = Place {
        path: "c/third.ts".into(),
        oid: repo.git(&["rev-parse", "HEAD:c/third.ts"])?,
        why: "Third file.".into(),
    };
    repo.add_row(&Draft {
        parent: Some(rule),
        words: "Keep third bounded.".into(),
        body: Body::Files(Files {
            how: "Read third.".into(),
            files: vec![place],
            read: None,
        }),
        added_by: MODELS[0].into(),
        run: None,
    })?;
    assert_eq!(listed(&repo, Kind::Fix)?.len(), 1);
    assert_eq!(listed(&repo, Kind::Files)?.len(), 1);
    Ok(repo)
}

fn pick_balanced(repo: &Repo, balance: usize) -> Result<(Action, symbiote_engine::Flow)> {
    assert!(balance > 0);
    let mut ctl = Controller {
        repo,
        options: Options {
            hunts: Hunts::Balance(balance),
            hunts_per_day: 9,
            flow: Some(Default::default()),
            ..collecting()
        },
        emit: &mut |_| {},
    };
    let task = ctl
        .pick(&mut Held::new(), MODELS)?
        .context("nothing picked")?;
    let action = repo.working()?[0].action;
    assert!(task.run > 0);
    let flow = ctl
        .options
        .flow
        .and_then(|cell| cell.into_inner())
        .context("missing flow")?;
    Ok((action, flow))
}

fn collection_reservation() -> Result<()> {
    let base = tempdir()?;
    let high_repo = setup_reservation(base.path(), Severity::High)?;
    let dir1 = tempdir()?;
    let c1 = duplicate(&high_repo.root, dir1.path())?;
    let (action, flow) = pick_balanced(&c1, 1)?;
    assert_eq!(action, Verify);
    assert_eq!(flow.counts[Slot::Repair as usize][0], 0);
    let dir2 = tempdir()?;
    let c2 = duplicate(&high_repo.root, dir2.path())?;
    let (action, _) = pick_balanced(&c2, 2)?;
    assert_eq!(action, Action::Hunt);
    let med_dir = tempdir()?;
    let med_repo = setup_reservation(med_dir.path(), Severity::Medium)?;
    let (action, _) = pick_balanced(&med_repo, 1)?;
    assert_eq!(action, Action::Hunt);
    let dir3 = tempdir()?;
    let c3 = duplicate(&high_repo.root, dir3.path())?;
    age_run(&c3, 1, 300_000)?;
    let (_, flow) = pick_balanced(&c3, 1)?;
    assert_eq!(flow.counts[Slot::Repair as usize][0], 1);
    assert_eq!(offered_repairs(&c3, symbiote_engine::now_ms()?)?, [1]);
    let dir4 = tempdir()?;
    let c4 = duplicate(&high_repo.root, dir4.path())?;
    let drop_high = "UPDATE line SET state = 'done', outcome = 'declined'
        WHERE kind = 'proof' AND run = 1";
    assert_eq!(c4.write(drop_high, [])?, 1);
    let (action, _) = pick_balanced(&c4, 1)?;
    assert_eq!(action, Action::Hunt);
    Ok(())
}

fn requested_only_protection() -> Result<()> {
    let base = tempdir()?;
    let repo = proven(
        base.path(),
        &[("one", Severity::High), ("two", Severity::Medium)],
    )?;
    let ask_one = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'one'";
    assert_eq!(repo.write(ask_one, [])?, 1);
    age_run(&repo, 1, 360_000)?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            only_requested: true,
            flow: Some(Default::default()),
            ..collecting()
        },
        emit: &mut |_| {},
    };
    assert!(ctl.pick(&mut Held::new(), MODELS)?.is_none());
    let flow = ctl
        .options
        .flow
        .and_then(|cell| cell.into_inner())
        .context("missing flow")?;
    assert_eq!(flow.counts[Slot::Repair as usize][0], 0);
    assert!(repo.piles()?.chunks.is_empty());
    assert!(left(&repo)?.is_empty());
    let dir_both = tempdir()?;
    let both = duplicate(&repo.root, dir_both.path())?;
    let ask_two = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(both.write(ask_two, [])?, 1);
    let opts = Options {
        only_requested: true,
        ..collecting()
    };
    assert_eq!(first_with(&both, opts)?, (Repair, 2));
    let dir_open = tempdir()?;
    let open = duplicate(&repo.root, dir_open.path())?;
    assert_eq!(first_with(&open, collecting())?, (Repair, 2));
    requested_only_revalidation(&repo)
}

fn requested_only_revalidation(source: &Repo) -> Result<()> {
    let dir = tempdir()?;
    let repo = duplicate(&source.root, dir.path())?;
    let ask_two = "UPDATE line SET added_by = 'agent' WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(ask_two, [])?, 1);
    commit(&repo, "other.ts", Some(SOURCE))?;
    let move_two = "UPDATE line SET body = json_set(body, '$.target', 'other.ts')
        WHERE kind = 'bug' AND words = 'two'";
    assert_eq!(repo.write(move_two, [])?, 1);
    let order = ".git/order";
    let mut pipe = Command::new("mkfifo");
    process::run(pipe.current_dir(dir.path()).arg(order), vec![], 128, 5)?;
    repo.git(&["config", "diff.orderFile", order])?;
    let flip = r#"import os, sqlite3, sys
with open(".git/order", "w"):
    os.unlink(".git/order")
    open(".git/order", "w").close()
    db = sqlite3.connect(".git/symbiote/symbiote.db", timeout=1)
    sql = "UPDATE line SET added_by = ? WHERE kind = 'bug' AND words = 'two'"
    assert db.execute(sql, [sys.argv[1]]).rowcount == 1
    db.commit()"#;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            only_requested: true,
            ..collecting()
        },
        emit: &mut |_| {},
    };
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut cmd = Command::new("python3");
            let cmd = cmd.current_dir(dir.path()).args(["-c", flip, MODELS[0]]);
            process::run(cmd, vec![], 128, 15)
        });
        let picked = ctl.pick(&mut Held::new(), MODELS);
        assert!(writer.join().expect("writer stopped")?.is_empty());
        assert!(picked?.is_none(), "mixed pile slipped past revalidation");
        assert!(repo.piles()?.chunks.is_empty());
        assert!(left(&repo)?.is_empty());
        Ok(())
    })
}

pub(crate) fn singleton_recovery() -> Result<()> {
    verify_pair_member(&[1], 360_000)?;
    verify_pair_member(&[1], 120_000)?;
    verify_pair_member(&[0], 360_000)?;
    verify_solo_and_controls()
}

fn verify_pair_member(fail_verify: &[usize], rider_age: u64) -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(
        dir.path(),
        &[("one", Severity::High), ("two", Severity::High)],
    )?;
    age_run(&repo, 1, 360_000)?;
    set_age_ms(&repo, 2, rider_age)?;
    let lead_before = open_proof(&repo, 1)?;
    let rider_before = open_proof(&repo, 2)?;
    let mut workers = SplitVerify {
        hands: Hands {
            is_split: true,
            ..Hands::default()
        },
        fail_verify: fail_verify.to_vec(),
        whole_fail: false,
        failed: false,
    };
    drive_as(&repo, &mut workers, collecting(), |_| Ok(()))?;
    if fail_verify == [1] {
        let rider_rows = proof_rows(&repo, 2)?;
        assert_eq!(rider_rows.len(), 1);
        assert_eq!(rider_rows[0].id, rider_before.id);
        assert_eq!(rider_rows[0].added_ms, rider_before.added_ms);
        if rider_age < 300_000 {
            let pile = repo.piles()?.piles.remove(0);
            let due = pile.repair_due_ms();
            assert_eq!(
                (pile.why, due),
                (Why::Early, rider_before.added_ms + 300_000)
            );
            assert!(offered_repairs(&repo, due - 1)?.is_empty());
            assert_eq!(offered_repairs(&repo, due)?, [2]);
            assert_eq!(repo.unfinished()?[0].after_ms, due);
            age_run(&repo, 2, 300_000 - rider_age)?;
            drive_as(&repo, &mut workers, collecting(), |_| Ok(()))?;
        }
        assert_no_duplicate_settlement(&repo, 2)?;
        return Ok(());
    }
    let lead_all = proof_rows(&repo, 1)?;
    assert_eq!(lead_all.len(), 2);
    assert_eq!(lead_all[0].id, lead_before.id);
    assert_eq!(lead_all[0].state, Progress::Done);
    assert_eq!(lead_all[0].outcome, Some(Outcome::Regression));
    let lead_new = open_proof(&repo, 1)?;
    assert_ne!(lead_new.id, lead_before.id);
    assert_eq!(lead_new.parent, lead_before.parent);
    assert!(lead_new.added_ms > lead_before.added_ms);
    assert_eq!(listed(&repo, Kind::Bug)?[1].outcome, Some(Outcome::Landed));
    finish_refreshed_lead(&repo, &mut workers, &lead_new)
}

fn finish_refreshed_lead(repo: &Repo, workers: &mut SplitVerify, lead_new: &Row) -> Result<()> {
    let pile = repo.piles()?.piles.remove(0);
    let due = pile.repair_due_ms();
    assert_eq!((pile.why, due), (Why::Early, pile.leaves_ms));
    assert!(offered_repairs(repo, due - 1)?.is_empty());
    assert_eq!(offered_repairs(repo, due)?, [1]);
    assert_eq!(repo.unfinished()?[0].after_ms, due);
    repo.recover_workers()?;
    wake(repo)?;
    let kept = open_proof(repo, 1)?;
    assert_eq!((kept.id, kept.added_ms), (lead_new.id, lead_new.added_ms));
    assert_eq!(repo.piles()?.piles[0].leaves_ms, due);
    age_run(repo, 1, 300_000)?;
    drive_as(repo, workers, collecting(), |_| Ok(()))?;
    assert_no_duplicate_settlement(repo, 2)
}

fn assert_no_duplicate_settlement(repo: &Repo, landed: usize) -> Result<()> {
    let bugs = listed(repo, Kind::Bug)?;
    assert_eq!(bugs.len(), landed);
    assert!(bugs.iter().all(|bug| bug.outcome == Some(Outcome::Landed)));
    let approvals = repo.approvals()?;
    assert!(approvals.is_empty());
    let mut ctl = Controller {
        repo,
        options: collecting(),
        emit: &mut |_| {},
    };
    assert!(ctl.pick(&mut Held::new(), MODELS)?.is_none());
    Ok(())
}

fn verify_solo_and_controls() -> Result<()> {
    let dir = tempdir()?;
    let repo = proven(dir.path(), &[("one", Severity::High)])?;
    age_run(&repo, 1, 360_000)?;
    let before = open_proof(&repo, 1)?;
    let mut workers = SplitVerify {
        hands: Hands::default(),
        fail_verify: vec![],
        whole_fail: true,
        failed: false,
    };
    drive_as(&repo, &mut workers, collecting(), |_| Ok(()))?;
    let after = open_proof(&repo, 1)?;
    assert_ne!(after.id, before.id);
    assert!(after.added_ms > before.added_ms);
    let all = proof_rows(&repo, 1)?;
    assert_eq!(
        (all[0].state, all[0].outcome),
        (Progress::Done, Some(Outcome::Regression))
    );
    repo.recover_workers()?;
    wake(&repo)?;
    assert_eq!(open_proof(&repo, 1)?.id, after.id);
    age_run(&repo, 1, 300_000)?;
    drive_as(&repo, &mut workers, collecting(), |_| Ok(()))?;
    assert_no_duplicate_settlement(&repo, 1)?;
    non_refresh_controls()
}

fn non_refresh_controls() -> Result<()> {
    let dir = tempdir()?;
    let pair = proven(
        dir.path(),
        &[("one", Severity::High), ("two", Severity::High)],
    )?;
    age_run(&pair, 1, 360_000)?;
    let before = open_proof(&pair, 1)?;
    let mut workers = SplitVerify {
        hands: Hands::default(),
        fail_verify: vec![],
        whole_fail: true,
        failed: false,
    };
    drive_as(&pair, &mut workers, collecting(), |_| Ok(()))?;
    assert_eq!(proof_rows(&pair, 1)?.len(), 1);
    assert_eq!(proof_rows(&pair, 1)?[0].id, before.id);
    assert_no_duplicate_settlement(&pair, 2)?;
    for kind in ["no_repair", "review"] {
        let dir = tempdir()?;
        let repo = proven(dir.path(), &[("one", Severity::High)])?;
        age_run(&repo, 1, 61 * 60_000)?;
        let before = open_proof(&repo, 1)?;
        let mut hands = match kind {
            "no_repair" => Hands {
                no_repair: Some(1),
                ..Hands::default()
            },
            _ => Hands {
                is_hard: true,
                ..picky(&["one"], 1)
            },
        };
        drive_as(&repo, &mut hands, collecting(), |_| Ok(()))?;
        let rows = proof_rows(&repo, 1)?;
        assert_eq!(rows.len(), 1, "{kind} created extra proof");
        assert_eq!((rows[0].id, rows[0].added_ms), (before.id, before.added_ms));
    }
    severity_controls()
}

fn severity_controls() -> Result<()> {
    let med_dir = tempdir()?;
    let medium = proven(
        med_dir.path(),
        &[("one", Severity::Medium), ("two", Severity::Medium)],
    )?;
    age_run(&medium, 1, 61 * 60_000)?;
    let med_before = open_proof(&medium, 1)?;
    let mut med_workers = SplitVerify {
        hands: Hands {
            is_split: true,
            ..Hands::default()
        },
        fail_verify: vec![0],
        whole_fail: false,
        failed: false,
    };
    drive_as(&medium, &mut med_workers, collecting(), |_| Ok(()))?;
    assert!(med_workers.failed);
    let med_rows = proof_rows(&medium, 1)?;
    assert_eq!(med_rows.len(), 1, "medium created extra proof");
    assert_eq!(
        (med_rows[0].id, med_rows[0].added_ms),
        (med_before.id, med_before.added_ms)
    );
    assert_eq!(
        listed(&medium, Kind::Bug)?[1].outcome,
        Some(Outcome::Landed)
    );
    let crit_dir = tempdir()?;
    let critical = proven(crit_dir.path(), &[("one", Severity::Critical)])?;
    age_run(&critical, 1, 360_000)?;
    let crit_before = open_proof(&critical, 1)?;
    let mut crit_workers = SplitVerify {
        hands: Hands::default(),
        fail_verify: vec![],
        whole_fail: true,
        failed: false,
    };
    drive_as(&critical, &mut crit_workers, collecting(), |_| Ok(()))?;
    assert!(crit_workers.failed);
    let crit_rows = proof_rows(&critical, 1)?;
    assert_eq!(crit_rows.len(), 1, "critical created extra proof");
    assert_eq!(
        (crit_rows[0].id, crit_rows[0].added_ms),
        (crit_before.id, crit_before.added_ms)
    );
    assert_no_duplicate_settlement(&critical, 1)
}
