use super::alone::move_main;
use super::approved::two;
use super::queued::{Burst, another, fill};
use super::*;
use crate::fixture::hardening::switch_on;
use crate::fuse::{self, Cut, SAVES_MAX};

const TURNS_MAX: usize = 8 * SETTLE_STEPS_MAX;
const WRITES: u32 = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Passes,
    RedCheck,
    RedMain,
    Overlaps,
    RiderRefused,
    LeadRefused,
    RefusedLate,
    Pushed,
    PartMerged,
    NewPolicy,
    Verifier,
    Behind,
    Touched,
    PartRed,
    FirstRed,
    Lost,
    Crowded,
    UpdateLead,
    UpdateRider,
    TriedLead,
    TriedRider,
    LostWhole,
    RedMoved,
    RedUnsure,
    Unmade,
}

pub(super) struct Pair {
    pub(super) run: Burst,
    pub(super) ids: Vec<u64>,
}

pub(super) fn replay(case: Sample) -> Result<()> {
    occupied(case, false)?;
    occupied(case, true)?;
    let all: [fn(Sample) -> Result<()>; 5] = [two_in_one, several_in_one, untested, lost, |case| {
        every_save(case, false)
    }];
    abreast(&all, |part| part(case)).map(drop)
}

fn occupied(case: Sample, rerun: bool) -> Result<()> {
    use symbiote_core::accept::CHECK_MS_MAX;
    use symbiote_core::pace::DAY_MS;
    let dir = tempdir()?;
    let mut pair = pair(dir.path(), case)?;
    let repo = pair.run.repo.clone();
    repo.write("DROP TABLE spell", [])?;
    let index = "SELECT json_quote(name) FROM pragma_index_info('spell_ended')";
    assert_eq!(repo.read::<String>(index, [])?, ["ended_ms"]);
    let old = "INSERT INTO spell VALUES (1, 6, 2, 1, 1)";
    assert_eq!(repo.write(old, [])?, 1);
    let mut lane = symbiote_engine::acceptance::Lane::default();
    let start = 3 * DAY_MS;
    lane.observe(&repo, 1)?;
    assert_eq!(merge_counts(&repo)?, [2, 0]);
    let tip = pair.push()?;
    let park = "UPDATE line SET body = json_set(body, '$.blocked_ms', ?1)
        WHERE kind = 'approval' AND body ->> '$.phase.checking' IS NOT NULL";
    assert_eq!(repo.write(park, [Some(start)])?, 1);
    lane.observe(&repo, start - 300)?;
    assert_eq!(merge_counts(&repo)?, [0, 0]);
    assert_eq!(repo.write(park, [None::<u64>])?, 1);
    lane.observe(&repo, start)?;
    assert_eq!(merge_counts(&repo)?, [0, 2]);
    lane.observe(&repo, start + 11)?;
    let sql = "SELECT json_array(busy_ms, units) FROM spell ORDER BY rowid";
    if rerun {
        pair.run.host.told.insert(tip, Gate::Failed);
        assert_eq!(pair.step(pair.ids[0])?["rerun"], true);
        lane.observe(&repo, start + 31)?;
        assert_eq!(merge_counts(&repo)?, [2, 0]);
        assert_eq!(repo.read::<[u64; 2]>(sql, [])?, [[31, 0]]);
        pair.push()?;
        lane.observe(&repo, start + DAY_MS)?;
        assert_eq!(merge_counts(&repo)?, [1, 1]);
        pair.settle()?;
        lane.observe(&repo, start + 2 * DAY_MS)?;
        assert_eq!(
            repo.read::<[u64; 2]>(sql, [])?,
            [[31, 0], [CHECK_MS_MAX, 1]]
        );
    } else {
        pair.settle()?;
        lane.observe(&repo, start + 31)?;
        assert_eq!(repo.read::<[u64; 2]>(sql, [])?, [[31, 2]]);
        paused_check(case, false)?;
        paused_check(case, true)?;
    }
    Ok(())
}

fn paused_check(case: Sample, apart: bool) -> Result<()> {
    let dir = tempdir()?;
    let mut pair = pair(dir.path(), case)?;
    let tip = pair.push()?;
    let repo = pair.run.repo.clone();
    let mut lane = symbiote_engine::acceptance::Lane::default();
    let spells = "SELECT json_array(busy_ms, units) FROM spell
        WHERE slot = 6 AND pool = 2 ORDER BY rowid";
    lane.observe(&repo, 100)?;
    assert_eq!(merge_counts(&repo)?, [0, 2]);
    overlapping_actions(&repo, pair.ids[0])?;
    let pause = "UPDATE line SET state = ?1,
        body = json_set(body, '$.blocked_ms', ?2, '$.proven_on', ?3)
        WHERE kind = 'approval' AND body ->> '$.phase.checking' IS NOT NULL";
    let state = if apart { "taken" } else { "waiting" };
    let values = (state, (!apart).then_some(111), apart.then_some(tip));
    assert_eq!(repo.write(pause, values)?, 1);
    lane.observe(&repo, 111)?;
    assert_eq!(merge_counts(&repo)?, [0, 0]);
    assert_eq!(repo.read::<[u64; 2]>(spells, [])?, [[11, 0]]);
    if apart {
        active_recheck(&repo, pair.ids[0])?;
    }
    let resume = ("waiting", None::<u64>, None::<String>);
    assert_eq!(repo.write(pause, resume)?, 1);
    lane.observe(&repo, 200)?;
    assert_eq!(merge_counts(&repo)?, [0, 2]);
    pair.settle()?;
    assert_eq!(pair.run.host.merges, 1);
    lane.observe(&repo, 219)?;
    assert_eq!(merge_counts(&repo)?, [0, 0]);
    assert_eq!(repo.read::<[u64; 2]>(spells, [])?, [[11, 0], [19, 2]]);
    Ok(())
}

fn overlapping_actions(repo: &Repo, run: u64) -> Result<()> {
    let begin = "INSERT INTO attempt VALUES (?1, ?2, json_object('action', ?3))";
    for (nr, action) in ["publish", "verify", "verify", "repair"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(repo.write(begin, (run, nr, action))?, 1);
    }
    let flow = approval_flow(repo)?;
    assert_eq!(flow.rechecks, 1);
    assert_eq!(flow.counts[6], [0, 2]);
    assert_eq!(flow.counts[4], [0, 0]);
    assert_eq!(flow.counts[3], [0, 1]);
    assert_eq!(repo.write("DELETE FROM attempt WHERE run = ?1", [run])?, 4);
    Ok(())
}

fn active_recheck(repo: &Repo, run: u64) -> Result<()> {
    let begin = "INSERT INTO attempt VALUES (?1, 0, json_object('action', ?2))";
    let end = "DELETE FROM attempt WHERE run = ?1 AND nr = 0";
    for (action, slot) in [("prove", 1), ("verify", 4), ("review", 5)] {
        assert_eq!(repo.write(begin, (run, action))?, 1);
        let flow = approval_flow(repo)?;
        assert_eq!(flow.counts[6], [0, 0]);
        let check = usize::from(action != "review");
        assert_eq!(flow.counts[slot], [0, 1 - check], "{action}");
        assert_eq!(flow.rechecks, check);
        assert_eq!(flow.counts[slot][1] + flow.rechecks, 1, "{action}");
        assert_eq!(repo.write(end, [run])?, 1);
    }
    Ok(())
}

fn merge_counts(repo: &Repo) -> Result<[usize; 2]> {
    Ok(approval_flow(repo)?.counts[6])
}

fn approval_flow(repo: &Repo) -> Result<symbiote_engine::Flow> {
    let mut emit = |_| {};
    let mut control = intent::controller(repo, &mut emit);
    control.options.checks = Some(true);
    control.options.can_ask = false;
    control.options.flow = Some(Default::default());
    assert!(control.pick(&mut Held::new(), &[])?.is_none());
    let flow = control
        .options
        .flow
        .and_then(|sample| sample.into_inner())
        .context("missing flow")?;
    assert_eq!(flow.counts[0], [0, 0]);
    Ok(flow)
}

fn two_in_one(case: Sample) -> Result<()> {
    for (nr, path) in [(0, "range.ts"), (1, "other.ts"), (1, "helper.ts")] {
        let dir = tempdir()?;
        let mut pair = pair(dir.path(), case)?;
        let extra = "INSERT INTO run (id, record, written)
            SELECT 99, json_set(record, '$.run.id', 99, '$.run.target', ?2,
                '$.companions', json_array('other.ts')), 99 FROM run WHERE id = ?1";
        if path == "helper.ts" {
            assert_eq!(pair.run.repo.write(extra, (pair.ids[nr], path))?, 1);
        }
        let listed = "UPDATE run SET proof = json_set(proof, '$.proof.rest',
            json_array(json_object('run', 99, 'target', ?2))) WHERE id = ?1";
        assert_eq!(pair.run.repo.write(listed, (pair.ids[nr], path))?, 1);
        let tip = pair.push()?;
        let parent = pair.run.repo.git(&["rev-parse", &format!("{tip}^")])?;
        assert_eq!(parent, pair.run.repo.base()?.head);
    }
    let events = [
        Event::Passes,
        Event::RedCheck,
        Event::RedMain,
        Event::Overlaps,
        Event::RiderRefused,
        Event::LeadRefused,
        Event::RefusedLate,
        Event::Pushed,
        Event::PartMerged,
        Event::NewPolicy,
        Event::Verifier,
    ];
    abreast(&events, |&event| {
        meets(case, event).with_context(|| format!("two fixes in one check, {event:?}"))
    })
    .map(drop)
}

fn update_turn(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, ids) = many(dir.path(), case, Event::UpdateLead)?;
    let file = run.repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
    policy["checks"] = json!([]);
    fs::write(file, serde_json::to_vec(&policy)?)?;
    let other = another(case, "other");
    let text = format!("export const changed = 1\n{}", other.source);
    move_main(&mut run, other.path, &text)?;
    assert_eq!(run.due()?, Some(ids[0]));
    let next = run.repo.accept(ids[0], || Ok(&mut run.host))?;
    assert!(next["pending"]["proven_on"].is_string());
    assert_eq!(run.due()?, Some(ids[0]), "an update lost its turn");
    Ok(())
}

fn several_in_one(case: Sample) -> Result<()> {
    update_turn(case)?;
    let events = [
        Event::Passes,
        Event::Behind,
        Event::Touched,
        Event::RedCheck,
        Event::PartRed,
        Event::FirstRed,
        Event::Lost,
        Event::Crowded,
        Event::UpdateLead,
        Event::UpdateRider,
        Event::TriedLead,
        Event::TriedRider,
        Event::LostWhole,
        Event::RedMoved,
        Event::RedUnsure,
        Event::Unmade,
    ];
    abreast(&events, |&event| {
        several(case, event).with_context(|| format!("several fixes in one check, {event:?}"))
    })
    .map(drop)
}

fn lost(case: Sample) -> Result<()> {
    let turns: Vec<_> = (1..=WRITES).collect();
    abreast(&turns, |&turn| {
        let dir = tempdir()?;
        cut(pair(dir.path(), case)?, false, SAVES_MAX, turn)
            .with_context(|| format!("lost write {turn}"))
    })
    .map(drop)
}

pub(super) fn every_save(case: Sample, is_behind: bool) -> Result<()> {
    let dir = tempdir()?;
    let (source, case, ids) = prepare_queue(dir.path(), &[another(case, "other"), case])?;
    let play = |saves| {
        let dir = tempdir()?;
        let run = burst(duplicate(&source.root, dir.path())?, case)?;
        let ids = ids.clone();
        cut(Pair { run, ids }, is_behind, saves, 0)
    };
    let (is_cut, left) = play(SAVES_MAX)?;
    let saves = SAVES_MAX - left;
    assert!(!is_cut);
    assert!((1..SAVES_MAX).contains(&saves));
    let cuts: Vec<_> = (0..=saves).collect();
    abreast(&cuts, |&nr| {
        let (is_cut, left) = play(nr).with_context(|| format!("behind {is_behind}, save {nr}"))?;
        ensure!(nr < saves || left == 0, "last save never reached");
        ensure!(
            is_cut == (nr < saves),
            "unexpected cut at {nr} of {saves}, {is_behind}"
        );
        Ok(())
    })
    .map(drop)
}

pub(super) fn pair(root: &Path, case: Sample) -> Result<Pair> {
    let (run, ids) = queue(root, &[another(case, "other"), case])?;
    Ok(Pair { run, ids })
}

impl Pair {
    pub(super) fn step(&mut self, id: u64) -> Result<Value> {
        let told = self.run.step(id);
        let main = &self.run.host.main;
        self.run.repo.git(&["reset", "-q", "--hard", main])?;
        told
    }

    pub(super) fn settle(&mut self) -> Result<()> {
        for _ in 0..TURNS_MAX {
            let Some(id) = self.run.due()? else {
                ensure!(self.run.repo.approvals()?.is_empty(), "left a fix behind");
                return Ok(());
            };
            self.step(id)?;
        }
        bail!("never settled")
    }

    pub(super) fn push(&mut self) -> Result<String> {
        let told = self.step(self.ids[0])?;
        let head = told["pending"]["phase"]["checking"].as_str();
        Ok(head.context("not pushed")?.to_owned())
    }

    pub(super) fn delivery(&self, nr: usize) -> Result<Value> {
        Ok(self.run.repo.inspect(self.ids[nr], false)?["delivery"].clone())
    }

    fn touched(&self, nr: usize) -> Result<String> {
        let receipt = self.delivery(nr)?;
        let merged = receipt["merged"].as_str().context("not merged")?;
        let range = format!("{merged}^..{merged}");
        self.run.repo.git(&["diff", "--name-only", &range])
    }

    pub(super) fn blamed(&self) -> Result<u64> {
        let sql = "SELECT json_quote(coalesce(max((body ->> '$.tries')
            + json_array_length(body, '$.failed')), 0)) FROM line WHERE kind = 'approval'";
        let blamed = self.run.repo.read::<u64>(sql, [])?.pop();
        blamed.context("no approval")
    }

    fn row(&self, nr: usize) -> Result<u64> {
        let open = self.run.repo.approvals()?;
        let row = open.iter().find(|row| row.run == Some(self.ids[nr]));
        Ok(row.context("not open")?.id)
    }

    pub(super) fn refuse(&mut self, nr: usize) -> Result<()> {
        let row = self.row(nr)?;
        let host = &mut self.run.host;
        self.run
            .repo
            .refuse(row, ("not this", false), || Ok(host))?;
        Ok(())
    }
}

fn strike(pair: &mut Pair, event: Event, tip: &str) -> Result<()> {
    let rider = pair.run.repo.git(&["rev-parse", &format!("{tip}^")])?;
    let verifier = pair.run.repo.state_dir.join("reject-verify");
    match event {
        Event::Passes | Event::Overlaps | Event::Verifier => {}
        Event::RedCheck => {
            pair.run.host.told.insert(tip.to_owned(), Gate::Failed);
        }
        Event::RedMain => pair.run.host.denied = true,
        Event::RiderRefused => {
            pair.refuse(1)?;
            assert!(pair.run.host.cancelled.iter().any(|sha| sha == tip));
        }
        Event::LeadRefused => pair.refuse(0)?,
        Event::Pushed => move_main(&mut pair.run, "notes.md", "someone else\n")?,
        Event::PartMerged => {
            pair.run.host.merged.push(rider.clone());
            pair.run.host.main = rider;
            let main = &pair.run.host.main;
            pair.run.repo.git(&["reset", "-q", "--hard", main])?;
        }
        Event::NewPolicy => {
            let file = pair.run.repo.state_dir.join("github.json");
            let mut policy: Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
            policy["app_id"] = json!(policy["app_id"].as_u64().context("no app")? + 1);
            fs::write(file, serde_json::to_vec(&policy)?)?;
        }
        _ => bail!("only for several fixes"),
    }
    if verifier.exists() {
        fs::remove_file(verifier)?;
    }
    Ok(())
}

fn meets(case: Sample, event: Event) -> Result<()> {
    let dir = tempdir()?;
    let mut pair = pair(dir.path(), case)?;
    if event == Event::Overlaps {
        let shared = "UPDATE run SET record =
            json_set(record, '$.companions', json_array('other.ts')) WHERE id = ?1";
        assert_eq!(pair.run.repo.write(shared, [pair.ids[1]])?, 1);
    }
    let tip = pair.push()?;
    let rider = pair.run.repo.git(&["rev-parse", &format!("{tip}^")])?;
    let is_shared = rider != pair.run.repo.base()?.head;
    assert_eq!(is_shared, event != Event::Overlaps);
    if is_shared {
        assert_eq!(pair.run.due()?, Some(pair.ids[0]));
        let alone = pair.step(pair.ids[1]);
        assert!(alone.is_err(), "a rider went its own way");
    }
    if event == Event::Verifier {
        fs::write(pair.run.repo.state_dir.join("reject-verify"), "1")?;
        pair.step(pair.ids[0])?;
        assert_eq!(pair.blamed()?, 0, "blamed for what another may have done");
        assert_eq!(pair.run.repo.approvals()?.len(), 2);
    }
    if event == Event::RefusedLate {
        return overtaken(pair);
    }
    strike(&mut pair, event, &tip)?;
    if event == Event::RedCheck {
        assert_eq!(pair.step(pair.ids[0])?["rerun"], true);
        assert_eq!(pair.blamed()?, 0, "blamed for a shared check");
        assert!(pair.run.host.branch.is_none(), "left its branch behind");
    }
    if event == Event::RedMain {
        pair.step(pair.ids[0])?;
        pair.run.host.told.insert(tip.clone(), Gate::Failed);
    }
    pair.settle()?;
    ended(&pair, event, (&tip, &rider))
}

fn overtaken(mut pair: Pair) -> Result<()> {
    let row = pair.row(1)?;
    let merging = "UPDATE line SET body = json_set(body, '$.phase',
            json_object('merging', body ->> '$.phase.checking'))
        WHERE kind = 'approval' AND body ->> '$.group' IS NOT NULL";
    assert_eq!(pair.run.repo.write(merging, [])?, 1);
    let host = &mut pair.run.host;
    let late = pair.run.repo.refuse(row, ("not this", false), || Ok(host));
    let why = late.err().context("refused what is being merged")?;
    assert!(why.to_string().contains("being merged"), "{why:#}");
    assert_eq!(pair.run.repo.approvals()?.len(), 2, "lost one of them");
    Ok(())
}

fn ended(pair: &Pair, event: Event, (tip, rider): (&str, &str)) -> Result<()> {
    let receipts = [pair.delivery(0)?, pair.delivery(1)?];
    let refused = match event {
        Event::LeadRefused => Some(0),
        Event::RiderRefused => Some(1),
        _ => None,
    };
    for (nr, receipt) in receipts.iter().enumerate() {
        let outcome = if refused == Some(nr) {
            "rejected"
        } else {
            "landed"
        };
        assert_eq!(receipt["outcome"], outcome, "{receipt}");
    }
    let pushes = pair.run.host.published.len();
    let expected = match event {
        Event::Passes | Event::RedMain => (1, 1),
        Event::RedCheck => (3, 2),
        Event::Overlaps => (2, 2),
        Event::RiderRefused | Event::LeadRefused => (2, 1),
        _ => (pushes, pair.run.host.merges),
    };
    assert!(event != Event::PartMerged || pair.run.host.merges == 1);
    assert_eq!((pushes, pair.run.host.merges), expected);
    if matches!(event, Event::Passes | Event::RedMain) {
        assert_eq!(receipts[0]["merged"], tip);
        assert_eq!(receipts[1]["merged"], rider);
        assert_eq!(pair.touched(0)?, "other.test.ts\nother.ts");
        assert_eq!(pair.touched(1)?, "range.test.ts\nrange.ts");
    }
    if event == Event::PartMerged {
        assert_eq!(receipts[1]["merged"], rider, "a landed fix called stale");
    }
    let kept = "SELECT id FROM line WHERE kind = 'approval' AND body ->> '$.group' IS NOT NULL";
    let kept = pair.run.repo.read::<u64>(kept, [])?;
    assert!(kept.is_empty(), "the older program can't read this");
    assert!(pair.run.host.branch.is_none(), "left a branch behind");
    let came_back = &pair.run.repo.report(200)?["north_star"]["came_back"];
    assert_eq!(*came_back, 0, "one of them blamed without proof");
    if event == Event::RedMain {
        for receipt in receipts {
            assert_eq!([&receipt["gate"], &receipt["own"]], ["failed", "failed"]);
            assert_eq!(receipt["shared"], true);
        }
        assert!(pair.run.repo.good_merges()?.is_empty());
    }
    Ok(())
}

pub(super) fn tested(repo: &Repo, case: Sample) -> Result<u64> {
    let path = case.path.replace(".ts", ".test.ts");
    let fix = [case.path, case.before, case.after];
    let mut edit = edits(&[fix, [&path, "", case.probe]]);
    let name = case.probe.split("test(").nth(1).context("no test")?;
    let name = name.split(['\'', '"']).nth(1).context("no name")?;
    edit["test"] = json!(name);
    edit["invariant"] = json!(format!("The lower number wins in {}.", case.path));
    pair::waiting(repo, case)?;
    repo.add_row(&resume::found(case, None)?.draft())?;
    let model = redone::model(case, edit, false);
    queued::rest(repo, gates::waiting_part(repo, case, model)?)
}

fn untested(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [lead, _]) = two(dir.path(), case)?;
    let apart = "UPDATE run SET record = json_set(record, '$.companions', json_array())";
    assert!(run.repo.write(apart, [])? > 1);
    let told = run.step(lead)?;
    assert!(told["pending"]["phase"]["checking"].is_string());
    assert!(told["pending"]["group"].is_null(), "shared without a test");
    Ok(())
}

fn several(case: Sample, event: Event) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, ids) = many(dir.path(), case, event)?;
    let mut links = vec![];
    for _ in 0..TURNS_MAX {
        let Some(id) = run.due()? else {
            break;
        };
        let pushed = run.host.published.len();
        let stepped = run.step(id);
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
        if run.host.published.len() > pushed {
            let sql = "SELECT json_quote(id) FROM line
                WHERE run = ?1 AND body ->> '$.refused' IS NOT NULL";
            let marked = run.repo.read::<u64>(sql, [id])?;
            assert!(marked.is_empty(), "stays alone for good");
        }
        if links.is_empty() && (stepped.is_err() || run.host.published.len() == 1) {
            links = stack_of(&run, ids[0])?;
            interfere(&mut run, event, &links)?;
            let settled = match event {
                Event::Crowded => Some(3),
                Event::UpdateRider | Event::TriedRider => Some(2),
                Event::UpdateLead | Event::TriedLead => Some(0),
                _ => None,
            };
            if let Some(count) = settled {
                assert_eq!(links.len(), count, "{event:?}");
                return Ok(());
            }
        } else {
            stepped?;
        }
        if matches!(event, Event::RedMoved | Event::RedUnsure) {
            let sql = "SELECT json_quote(id) FROM line WHERE kind = 'approval'
                AND body ->> '$.phase' = 'preparing' AND body ->> '$.refused' IS NULL
                AND id NOT IN (SELECT value ->> '$.row' FROM line, json_each(body, '$.group'))";
            let free = run.repo.read::<u64>(sql, [])?;
            assert!(
                links.is_empty() || free.is_empty(),
                "shares before its check"
            );
        }
    }
    landed(&run, event, &ids, &links)
}

pub(super) fn queue(root: &Path, samples: &[Sample]) -> Result<(Burst, Vec<u64>)> {
    let (repo, case, ids) = prepare_queue(root, samples)?;
    Ok((burst(repo, case)?, ids))
}

fn prepare_queue(root: &Path, samples: &[Sample]) -> Result<(Repo, Sample, Vec<u64>)> {
    let (last, more) = samples.split_last().context("no fix")?;
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..*last
    };
    let others = ["other", "third", "fourth"].map(|name| another(bun(), name));
    assert_eq!(*last, bun());
    assert_eq!(more, &others[..more.len()]);
    let name = format!("tested-{}", samples.len());
    let (repo, ids) = prepared(root, &name, |dir| {
        let repo = init(dir, case)?;
        fill(&repo, more)?;
        switch_on(&repo)?;
        samples
            .iter()
            .map(|sample| tested(&repo, *sample))
            .collect()
    })?;
    assert_eq!(ids.len(), samples.len());
    Ok((repo, case, ids))
}

fn burst(repo: Repo, case: Sample) -> Result<Burst> {
    Ok(Burst {
        host: MemHost {
            main: repo.base()?.head,
            real: Some(Repo::open(&repo.root)?),
            ..Default::default()
        },
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    })
}

fn many(root: &Path, case: Sample, event: Event) -> Result<(Burst, Vec<u64>)> {
    let mut samples = vec![another(case, "other"), another(case, "third"), case];
    if event == Event::RedCheck {
        samples.insert(2, another(case, "fourth"));
    }
    let (mut run, ids) = queue(root, &samples)?;
    if matches!(event, Event::Behind | Event::Touched) {
        let (path, text) = match event {
            Event::Touched => (
                case.path,
                format!("export const unrelated = 1\n{}", case.source),
            ),
            _ => ("notes.md", "someone else\n".into()),
        };
        move_main(&mut run, path, &text)?;
    }
    prepare(&mut run, event, &ids)?;
    Ok((run, ids))
}

fn prepare(run: &mut Burst, event: Event, ids: &[u64]) -> Result<()> {
    let rider = ids[1];
    if matches!(event, Event::UpdateLead | Event::UpdateRider) {
        let update = json!({"ids": [], "package": "zod", "from": "1.0.0", "to": "1.0.1",
            "lockfile": "bun.lock", "manifest": "package.json", "section": "", "lock": ""});
        let filed = "UPDATE line
            SET body = json_set(body, '$.update', json(json_set(?2,
                '$.manifest', run.record ->> '$.run.target')))
            FROM run WHERE run.id = ?1 AND line.id = run.record ->> '$.run.bug'";
        let of = ids[usize::from(event == Event::UpdateRider)];
        let filed = run.repo.write(filed, (of, update.to_string()))?;
        assert_eq!(filed, 1, "no bug row");
    }
    if matches!(event, Event::Lost | Event::LostWhole | Event::Unmade) {
        run.host.lost_writes = 2;
    }
    if matches!(event, Event::TriedLead | Event::TriedRider) {
        let tried = "UPDATE line SET body = json_set(body, '$.tries', 1)
            WHERE kind = 'approval' AND run = ?1";
        let of = ids[usize::from(event == Event::TriedRider)];
        assert_eq!(run.repo.write(tried, [of])?, 1);
    }
    if event == Event::Crowded {
        let later = "UPDATE line SET id = id + 1000 WHERE kind = 'approval' AND run >= ?1";
        assert_eq!(run.repo.write(later, [rider])?, 2);
        let runs = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < 8)
            INSERT INTO run (id, record, proof, written)
            SELECT 100 + n, json_set(record, '$.run.id', 100 + n), proof, 100 + n
            FROM nr, run WHERE id = ?1";
        assert_eq!(run.repo.write(runs, [rider])?, 8);
        let refused = "INSERT INTO line (id, kind, same, words, added_by, run, body)
            SELECT 400 + run.id, kind, run.id, words, added_by, run.id,
                json_set(body, '$.left.id', run.id, '$.refused', format('%040x', run.id),
                    '$.branch', format('symbiote/%d-%.12s', run.id, body ->> '$.commit'))
            FROM line, run WHERE kind = 'approval' AND line.run = ?1 AND run.id > 100";
        assert_eq!(run.repo.write(refused, [rider])?, 8);
    }
    Ok(())
}

fn stack_of(run: &Burst, lead: u64) -> Result<Vec<String>> {
    let sql = "SELECT json_quote(value ->> '$.sha') FROM line, json_each(line.body, '$.group')
        WHERE kind = 'approval' AND run = ?1 ORDER BY key";
    run.repo.read::<String>(sql, [lead])
}

fn interfere(run: &mut Burst, event: Event, links: &[String]) -> Result<()> {
    let at = match event {
        Event::PartRed => Some(&links[1]),
        Event::FirstRed | Event::Lost => Some(&links[0]),
        Event::LostWhole => links.last(),
        _ => None,
    };
    if event == Event::RedUnsure {
        run.host.told.insert(run.host.main.clone(), Gate::Missing);
    }
    if matches!(event, Event::RedMoved | Event::RedUnsure) {
        move_main(run, "notes.md", "someone else\n")?;
    }
    let is_red = [
        Event::RedCheck,
        Event::PartRed,
        Event::FirstRed,
        Event::RedMoved,
        Event::RedUnsure,
    ];
    if is_red.contains(&event) {
        let tip = links.last().context("no group")?.clone();
        run.host.told.insert(tip, Gate::Failed);
    }
    if let Some(at) = at {
        run.host.main.clone_from(at);
        run.repo.git(&["reset", "-q", "--hard", at])?;
    }
    if matches!(event, Event::Lost | Event::LostWhole | Event::Unmade) {
        run.host.lost_writes = 0;
        waited(&run.repo)?;
    }
    Ok(())
}

fn landed(run: &Burst, event: Event, ids: &[u64], links: &[String]) -> Result<()> {
    assert!(run.repo.approvals()?.is_empty(), "left a fix behind");
    let mut receipts = vec![];
    for id in ids {
        let trace = run.repo.inspect(*id, false)?;
        assert_eq!(
            trace["outcome"], "landed",
            "{event:?} {id} of {ids:?}: {}",
            trace["delivery"]
        );
        receipts.push(trace["delivery"].clone());
    }
    let merges = match event {
        Event::Touched => {
            assert_eq!(run.probe.dispatches, 2, "the rider must finish its check");
            assert_eq!(run.probe.inner.model.reviews, 0);
            assert!(receipts.iter().all(|receipt| receipt["shared"] == true));
            1
        }
        Event::FirstRed => 2,
        Event::RedCheck => 2,
        Event::LostWhole => 0,
        Event::RedMoved | Event::RedUnsure | Event::Unmade => 3,
        _ => 1,
    };
    assert_eq!(run.host.merges, merges, "{:?}", run.host.published);
    if event == Event::PartRed {
        for (receipt, sha) in receipts[1..].iter().zip(links) {
            assert_eq!(receipt["merged"], **sha, "a landed fix called stale");
            assert_eq!(receipt["shared"], true, "blamed alone for what two brought");
        }
    }
    if matches!(event, Event::FirstRed | Event::Lost) {
        assert_eq!(
            receipts[1]["merged"], *links[0],
            "a landed fix called stale"
        );
    }
    if event == Event::LostWhole {
        assert_eq!(receipts[0]["merged"], links[2], "a landed lead forgotten");
    }
    check_merge_seen(&run.repo, ids, false)
}

fn cut(mut pair: Pair, is_behind: bool, saves: u64, lost: u32) -> Result<(bool, u64)> {
    if is_behind {
        move_main(&mut pair.run, "notes.md", "someone else\n")?;
    }
    pair.run.host.lost_writes = lost;
    pair.run.host.frail = Some(Repo::open(&pair.run.repo.root)?);
    fuse::light(&pair.run.repo.store(), &crash::TABLES, Cut::AtSave)?;
    fuse::refuel(&pair.run.repo.store(), saves)?;
    let mut is_cut = false;
    for _ in 0..TURNS_MAX {
        let Some(id) = pair.run.due()? else {
            break;
        };
        if let Err(why) = pair.step(id) {
            is_cut = fuse::left(&pair.run.repo.store())? == 0;
            let failed = why.to_string() == "GitHub transport failed";
            ensure!(
                is_cut || pair.run.host.lost_writes > 0 && failed,
                "broke off: {why:#}"
            );
            fuse::refuel(&pair.run.repo.store(), SAVES_MAX)?;
            pair.run.host.lost_writes = 0;
            pair.run.repo = Repo::open(&pair.run.repo.root)?;
            assert!(pair.run.repo.recover_workers()?.is_empty());
            waited(&pair.run.repo)?;
        }
    }
    ensure!(pair.run.repo.approvals()?.is_empty(), "left a fix behind");
    for nr in [0, 1] {
        ensure!(pair.delivery(nr)?["outcome"] == "landed", "lost a fix");
    }
    ensure!(
        pair.run.host.lost_write_seen == (lost != 0),
        "missed lost write {lost}"
    );
    ensure!(pair.run.host.merges <= 2, "merged twice");
    ensure!(
        lost == 4 || pair.run.host.branch.is_none(),
        "left a branch behind"
    );
    check_merge_seen(&pair.run.repo, &pair.ids, false)?;
    Ok((is_cut, fuse::left(&pair.run.repo.store())?))
}

pub(super) const RATE: &str = "UPDATE line SET body = json_set(body, '$.harm', ?2), added_ms = ?3
    FROM run WHERE run.id = ?1 AND line.id = run.record ->> '$.run.bug'";

pub(super) fn severity(case: Sample) -> Result<()> {
    let cases: [fn(Sample) -> Result<()>; 11] = [
        |case| flaky(case, "(fail) short lines"),
        |case| flaky(case, ""),
        |case| overdue(case, Gate::Failed),
        |case| overdue(case, Gate::Missing),
        |case| missing(case, Gate::Passed),
        moved_retry,
        taken,
        parked,
        |case| missing(case, Gate::Running),
        |case| missing(case, Gate::Missing),
        moved_missing,
    ];
    abreast(&cases, |play| play(case))?;
    isolated_turn(case, false)?;
    isolated_turn(case, true)?;
    oldest(case)?;
    successors(case)?;
    let dir = tempdir()?;
    let (mut run, ids) = many(dir.path(), case, Event::Passes)?;
    let repo = &run.repo;
    for (&id, harm) in ids.iter().zip(["low", "high", "critical"]) {
        assert_eq!(repo.write(RATE, (id, harm, id))?, 1);
    }
    let due = || repo.due_delivery(ANY_TIME, &|_| false);
    let age = "UPDATE line SET added_ms = 1 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(age, [ids[0]])?, 1);
    assert_eq!(due()?, Some(ids[2]), "old approval overtook critical");
    let rest = "UPDATE run SET proof = json_set(proof, '$.candidate.proof.rest',
        json_array(json_object('run', ?2))) WHERE id = ?1";
    assert_eq!(repo.write(rest, (ids[0], ids[2]))?, 1);
    assert_eq!(due()?, Some(ids[0]), "lost a critical companion");
    let drop = "UPDATE run SET proof = json_remove(proof, '$.candidate.proof.rest')
        WHERE id = ?1";
    assert_eq!(repo.write(drop, [ids[0]])?, 1);
    assert_eq!(due()?, Some(ids[2]), "kept a removed companion");
    assert_eq!(repo.write(RATE, (ids[2], "high", 0))?, 1);
    assert_eq!(due()?, Some(ids[2]), "used the age of the approval");
    assert_eq!(repo.write(RATE, (ids[2], "critical", 0))?, 1);
    let lead = due()?.context("nothing due")?;
    run.step(lead)?;
    let order = "SELECT json_quote(rider.run) FROM line AS lead, json_each(lead.body, '$.group')
        JOIN line AS rider ON rider.id = value ->> '$.row'
        WHERE lead.kind = 'approval' AND lead.run = ?1 ORDER BY key";
    let stack = run.repo.read::<u64>(order, [lead])?;
    assert!(stack.is_empty(), "critical waited for a group");
    Ok(())
}

fn flaky(case: Sample, log: &'static str) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    run.step(first)?;
    let known = "UPDATE run SET record = json_set(record, '$.flaky', json_array('short lines'))
        WHERE id = ?1";
    assert_eq!(run.repo.write(known, [first])?, 1);
    let head = run.host.candidate.clone();
    run.host.told.insert(head.clone(), Gate::Failed);
    run.host.faults.insert(head, vec![("integration", log)]);
    assert_eq!(
        run.step(first)?["pending"]["tries"],
        1,
        "refused a known flake"
    );
    Ok(())
}

fn overdue(case: Sample, gate: Gate) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    run.step(first)?;
    let head = run.host.candidate.clone();
    let main = run.host.main.clone();
    let is_shared = gate == Gate::Failed;
    let on_main = if is_shared {
        Gate::Running
    } else {
        Gate::Missing
    };
    for (sha, gate) in [(&head, gate), (&main, on_main)] {
        run.host.told.insert(sha.clone(), gate);
        if is_shared {
            let shared = vec![("integration", "(fail) short lines")];
            run.host.faults.insert(sha.clone(), shared);
        }
    }
    assert_eq!(run.repo.write(lost::SENT, [first])?, 1);
    let wait = run.step(first)?;
    assert!(wait["pending"]["blocked_ms"].is_number(), "{wait}");
    assert_eq!(wait["pending"]["tries"], 0);
    assert_eq!(run.host.candidate, head, "sent the same check again");
    Ok(())
}

fn missing(case: Sample, next: Gate) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    run.step(first)?;
    let head = run.host.candidate.clone();
    run.host.told.insert(head.clone(), Gate::Failed);
    run.host
        .faults
        .insert(head, vec![("integration", "(fail) short lines")]);
    run.host.told.insert(run.host.main.clone(), Gate::Missing);
    let wait = run.step(first)?;
    assert!(
        wait["pending"]["blocked_ms"].is_number(),
        "blamed on an older green"
    );
    assert_eq!(wait["pending"]["tries"], 0);
    run.host.told.insert(run.host.main.clone(), next);
    if next == Gate::Missing {
        assert_eq!(run.repo.write(lost::SENT, [first])?, 1);
        assert_eq!(
            run.step(first)?["pending"]["tries"],
            1,
            "waited past overdue"
        );
    } else {
        assert_eq!(
            run.step(first)?["outcome"],
            "rejected",
            "ignored a finished job"
        );
    }
    Ok(())
}

fn moved_missing(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    run.step(first)?;
    run.host
        .told
        .insert(run.host.candidate.clone(), Gate::Failed);
    run.host.told.insert(run.host.main.clone(), Gate::Missing);
    assert!(run.step(first)?["pending"]["blocked_ms"].is_number());
    assert_eq!(run.repo.write(lost::AGE, [first])?, 1);
    move_main(&mut run, "notes.txt", "moved")?;
    let moved = run.step(first)?;
    assert_eq!(moved["pending"]["base"], run.host.main);
    assert_eq!(moved["pending"]["tries"], 1);
    assert_eq!(moved["pending"]["failed"], json!(["short lines"]));
    assert!(moved["pending"]["batch"].is_null());
    assert_eq!(run.due()?, Some(second));
    assert_eq!(run.host.cancelled.len(), 1, "parked again on an old parent");
    Ok(())
}

fn moved_retry(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, ids) = many(dir.path(), case, Event::Passes)?;
    let (first, second) = (ids[0], ids[1]);
    assert_eq!(run.repo.write(RATE, (first, "critical", 1))?, 1);
    assert_eq!(run.repo.write(RATE, (second, "high", 0))?, 1);
    assert_eq!(run.due()?, Some(first));
    run.step(first)?;
    run.host.red = true;
    assert!(run.step(first)?["pending"]["blocked_ms"].is_number());
    move_main(&mut run, "notes.txt", "moved")?;
    let moved = run.step(first)?;
    assert_eq!(moved["pending"]["base"], run.host.main);
    assert_eq!(run.due()?, Some(second), "lost failure on move");
    Ok(())
}

fn rate_chunk(repo: &Repo, id: u64, added_ms: u64, grouped: bool) -> Result<()> {
    let sql = "SELECT json_quote(value ->> '$.run') FROM run,
        json_each(proof, '$.candidate.proof.rest') WHERE run.id = ?1";
    let rest = repo.read::<u64>(sql, [id])?;
    assert_eq!(rest.len(), usize::from(grouped));
    assert!(!rest.contains(&id));
    for run in std::iter::once(id).chain(rest) {
        assert_eq!(repo.write(RATE, (run, "medium", added_ms))?, 1);
    }
    Ok(())
}

fn isolated_turn(case: Sample, grouped: bool) -> Result<()> {
    let dir = tempdir()?;
    let prepare = if grouped { approved::grouped } else { two };
    let (mut run, ids @ [first, second]) = prepare(dir.path(), case)?;
    for id in ids {
        rate_chunk(&run.repo, id, 1, grouped)?;
    }
    run.step(first)?;
    let head = run.host.candidate.clone();
    let parent = run.host.main.clone();
    for sha in [&head, &parent] {
        run.host.told.insert(sha.clone(), Gate::Failed);
        let shared = vec![("integration", "(fail) short lines")];
        run.host.faults.insert(sha.clone(), shared);
    }
    let wait = run.step(first)?;
    assert!(wait["pending"]["blocked_ms"].is_number());
    assert_eq!(wait["pending"]["tries"], 0);
    move_main(&mut run, "notes.txt", "moved")?;
    let moved = run.step(first)?;
    let job = &moved["pending"];
    assert_eq!(job["phase"], "preparing");
    assert_eq!(job["base"], run.host.main);
    assert_eq!(job["tries"], 0);
    assert!(job["blocked_ms"].is_null());
    run.repo = Repo::open(dir.path())?;
    let open = run.repo.deliveries()?;
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].run, Some(first));
    assert_eq!(job["batch"], open[0].id);
    let sent = job["sent_ms"].as_u64().context("missing send time")?;
    assert!(sent >= open[0].added_ms);
    let now = sent + symbiote_core::pace::HOUR_MS;
    let age = "UPDATE line SET added_ms = ?2 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(run.repo.write(age, (second, now - 1_000))?, 1);
    rate_chunk(&run.repo, second, now - 1_000, grouped)?;
    assert!(open.iter().all(|row| row.after_ms < now));
    isolated_guards(&run.repo, ids, now)?;
    let due = run.repo.due_delivery(now, &|_| false)?;
    assert_eq!(
        due,
        Some(first),
        "fresh approval {second} starved isolated {first}"
    );
    let jobs = gate_failures(&run.repo, first, &head, &parent)?;
    let mut expected = jobs["parent"].clone();
    expected[0]["parent_status"] = json!("failed");
    expected[0]["regression"] = json!(false);
    assert_eq!(jobs["candidate"], expected);
    assert_eq!(jobs["candidate"][0]["name"], "integration");
    assert_eq!(run.host.merges, 0);
    land_isolated(&mut run, first, &head)?;
    assert_eq!(fixes(&run.repo, false)?, [second]);
    Ok(())
}

fn isolated_guards(repo: &Repo, [first, second]: [u64; 2], now: u64) -> Result<()> {
    let due = |when| repo.due_delivery(when, &|_| false);
    let starts = "UPDATE delivery_starts SET starts = ?1";
    assert_eq!(repo.write(starts, [2])?, 1);
    assert_eq!(due(now)?, Some(second), "took a fast turn");
    assert_eq!(repo.write(starts, [3])?, 1);
    assert_eq!(due(now - 1)?, Some(second), "used the age of the bug");
    let age = "UPDATE line SET added_ms = ?2 WHERE kind = 'approval' AND run = ?1";
    let sent = now - symbiote_core::pace::HOUR_MS;
    assert_eq!(repo.write(age, (first, sent + 1))?, 1);
    assert_eq!(due(now)?, Some(second), "ignored the approval time");
    assert_eq!(repo.write(age, (first, sent - 1))?, 1);
    assert_eq!(due(now - 1)?, Some(second), "ignored the latest send");
    let defer = "UPDATE line SET after_ms = ?2 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(defer, (first, now + 1))?, 1);
    assert_eq!(due(now)?, Some(second), "ignored a retry delay");
    assert_eq!(repo.write(defer, (first, 0))?, 1);
    let tries = "UPDATE line SET body = json_set(body, '$.tries', ?2)
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(tries, (first, 1))?, 1);
    assert_eq!(due(now)?, Some(second), "promoted a failed retry");
    assert_eq!(repo.write(tries, (first, 0))?, 1);
    assert_eq!(repo.write(RATE, (second, "critical", now - 1_000))?, 1);
    assert_eq!(due(now)?, Some(second), "overtook critical");
    assert_eq!(repo.write(RATE, (second, "medium", now - 1_000))?, 1);
    assert_eq!(repo.write(RATE, (first, "critical", 1))?, 1);
    assert_eq!(
        due(now)?,
        Some(first),
        "fresh medium overtook isolated critical"
    );
    let isolate = "UPDATE line SET body = json_set(body, '$.batch', id, '$.sent_ms', ?2),
        added_ms = ?2 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(isolate, (second, sent - 1))?, 1);
    assert_eq!(
        due(now)?,
        Some(first),
        "older isolated medium overtook critical"
    );
    assert_eq!(repo.write(RATE, (first, "medium", 1))?, 1);
    assert_eq!(
        due(now)?,
        Some(second),
        "ignored the older isolated approval"
    );
    let restore = "UPDATE line SET body = json_remove(json_set(body, '$.sent_ms', 0), '$.batch'),
        added_ms = ?2 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(restore, (second, now - 1_000))?, 1);
    let phase = "UPDATE line SET body = json_set(body,
        '$.phase', json_object(?2, body ->> '$.commit'), '$.sent_ms', ?3,
        '$.merged_nr', iif(?2 = 'monitoring', 1, null))
        WHERE kind = 'approval' AND run = ?1";
    for name in ["checking", "monitoring", "publishing"] {
        assert_eq!(repo.write(phase, (second, name, now - 1))?, 1);
        assert_eq!(due(now)?, Some(second), "overtook {name}");
    }
    assert_eq!(repo.write(phase, (second, "checking", now - 1))?, 1);
    assert_eq!(repo.write(tries, (second, 1))?, 1);
    assert_eq!(due(now)?, Some(second), "overtook an active recheck");
    assert_eq!(repo.write(tries, (second, 0))?, 1);
    let reset = "UPDATE line SET body = json_set(body,
        '$.phase', 'preparing', '$.sent_ms', 0, '$.merged_nr', null)
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(reset, [second])?, 1);
    Ok(())
}

fn gate_failures(repo: &Repo, id: u64, head: &str, parent: &str) -> Result<Value> {
    let sql = "SELECT jobs FROM gate_failure WHERE run = ?1 AND head = ?2 AND parent = ?3";
    let rows = repo.read::<Value>(sql, (id, head, parent))?;
    assert_eq!(rows.len(), 1);
    let jobs = &rows[0];
    for side in ["candidate", "parent"] {
        let job = &jobs[side][0];
        let digest = job["fingerprint"].as_str().context("missing fingerprint")?;
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!jobs[side].to_string().contains("(fail)"));
    }
    Ok(rows.into_iter().next().expect("one comparison"))
}

fn land_isolated(run: &mut Burst, first: u64, old: &str) -> Result<()> {
    run.host.branch_running = true;
    for _ in 0..SETTLE_STEPS_MAX {
        let next = run.step(first)?;
        assert_eq!(run.host.merges, 0);
        if next["gate"] == "running" && run.host.candidate != old {
            break;
        }
    }
    let head = run.host.candidate.clone();
    assert_ne!(head, old);
    assert_eq!(run.step(first)?["gate"], "running");
    assert_eq!(run.host.merges, 0);
    run.host.told.insert(head.clone(), Gate::Passed);
    for _ in 0..SETTLE_STEPS_MAX {
        if run.step(first)?["outcome"] == "landed" {
            break;
        }
    }
    assert_eq!(run.repo.inspect(first, false)?["outcome"], "landed");
    assert_eq!(run.host.merges, 1);
    assert_eq!(run.host.merged, [head]);
    assert!(run.probe.verify_calls > 0);
    Ok(())
}

fn taken(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let mut pair = pair(dir.path(), case)?;
    pair.push()?;
    let sql = "UPDATE line SET state = 'taken' WHERE kind = 'approval' AND run = ?1";
    assert_eq!(pair.run.repo.write(sql, [pair.ids[0]])?, 1);
    assert!(pair.refuse(1).is_err());
    assert!(
        pair.run.host.cancelled.is_empty(),
        "cancelled a taken carrier"
    );
    assert!(pair.run.host.branch.is_some());
    Ok(())
}

fn parked(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    run.step(first)?;
    let (branch, head) = run.host.branch.take().context("missing branch")?;
    let version = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (host, calls) =
        crate::gateway::checks::parked(branch, head, run.host.main, version.clone());
    for (update, expected) in [(0, 13), (0, 3), (1, 11), (1, 3), (2, 11), (3, 10), (3, 3)] {
        version.store(update, std::sync::atomic::Ordering::Relaxed);
        let now = symbiote_engine::now_ms()?;
        let wait = run
            .repo
            .accept_with(first, ANY_TIME, || Ok(Some(host.clone())))?;
        let row = run
            .repo
            .deliveries()?
            .into_iter()
            .find(|row| row.run == Some(first));
        let delay = row.context("lost parked fix")?.after_ms - now;
        assert!(delay >= 300_000);
        assert!(wait["pending"]["blocked_ms"].is_number());
        let asks = calls
            .try_iter()
            .filter(|ask| ask.contains("api.github.com"))
            .collect::<Vec<_>>();
        let runs = asks.iter().filter(|ask| ask.contains("/actions/runs?"));
        assert_eq!(runs.count(), if expected == 3 { 0 } else { 2 });
        assert_eq!(asks.len(), expected, "host calls while parked at {update}");
    }
    Ok(())
}

fn oldest(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [low, high]) = two(dir.path(), case)?;
    let hour = symbiote_core::pace::HOUR_MS;
    let now = symbiote_engine::now_ms()? + hour;
    assert_eq!(run.repo.write(RATE, (low, "low", now - hour))?, 1);
    assert_eq!(run.repo.write(RATE, (high, "high", now - 1))?, 1);
    run.host.naming = Naming::Each;
    for remaining in (1..=3).rev() {
        let due = if remaining == 3 { high } else { low };
        assert_eq!(run.repo.due_delivery(now, &|_| false)?, Some(due));
        run.step(high)?;
        run.host.failures = remaining;
        let retry = run.step(high)?;
        assert_eq!(retry["pending"]["tries"], 4 - remaining);
    }
    let repo = Repo::open(dir.path())?;
    let due = |when| repo.due_delivery(when, &|_| false);
    assert_eq!(due(now - 1)?, Some(low), "a retry went first");
    assert_eq!(due(now)?, Some(low), "a small fix starved");
    assert_eq!(repo.write(RATE, (high, "critical", now))?, 1);
    assert_eq!(due(now)?, Some(low), "a critical retry went first");
    run.step(high)?;
    run.host.failures = 4;
    assert_eq!(run.step(high)?["pending"]["tries"], 4);
    assert_eq!(repo.write(RATE, (high, "high", now))?, 1);
    assert_eq!(due(now)?, Some(low), "critical consumed the oldest turn");
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ahead {
    Green(Gate),
    Retrying,
    Regression(bool),
    Passed,
    Failed,
    Withdrawn,
    Moved,
    Critical,
    UrgentAfterMerge,
    Chain,
    Slow,
    Stuck,
    Refused,
    Restart,
    Upgrade,
    Group,
    Alone,
}

fn successors(case: Sample) -> Result<()> {
    use Ahead::*;
    let events = [
        Green(Gate::Missing),
        Retrying,
        Green(Gate::Running),
        Green(Gate::Failed),
        Regression(false),
        Regression(true),
        Passed,
        Failed,
        Withdrawn,
        Moved,
        Critical,
        UrgentAfterMerge,
        Chain,
        Slow,
        Stuck,
        Refused,
        Restart,
        Upgrade,
        Group,
        Alone,
    ];
    abreast(&events, |&event| {
        successor(case, event).with_context(|| format!("checking ahead, {event:?}"))
    })
    .map(drop)
}

fn successor(case: Sample, event: Ahead) -> Result<()> {
    let dir = tempdir()?;
    let mut samples = vec![another(case, "other"), case];
    let group = matches!(event, Ahead::Group | Ahead::Green(Gate::Running));
    if group
        || matches!(
            event,
            Ahead::Critical | Ahead::UrgentAfterMerge | Ahead::Chain
        )
    {
        samples.insert(1, another(case, "third"));
    }
    let (run, ids) = queue(dir.path(), &samples)?;
    let (first, next) = (ids[0], ids[1]);
    let mut pair = Pair { run, ids };
    let repo = &pair.run.repo;
    let hold = "UPDATE line SET after_ms = ?1 WHERE kind = 'approval' AND run <> ?2";
    assert!(repo.write(hold, (ANY_TIME, first))? > 0);
    let base = pair.run.host.main.clone();
    let head = pair.push()?;
    pair.run.host.told.insert(head.clone(), Gate::Running);
    let repo = &pair.run.repo;
    let wake = "UPDATE line SET after_ms = 0 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(wake, [next])?, 1);
    if group {
        assert_eq!(repo.write(wake, [pair.ids[2]])?, 1);
    }
    if matches!(event, Ahead::Alone | Ahead::Retrying) {
        let refused = "UPDATE line SET body = json_set(body, '$.refused', ?2, '$.tries', 1)
            WHERE kind = 'approval' AND run = ?1";
        let retry = if event == Ahead::Alone { next } else { first };
        assert_eq!(repo.write(refused, (retry, format!("{retry:040x}")))?, 1);
    }
    if event == Ahead::Upgrade {
        let saved = "UPDATE line SET body = json_remove(body, '$.on', '$.group', '$.blocked_ms')
            WHERE kind = 'approval'";
        assert_eq!(repo.write(saved, [])?, 2);
        pair.run.repo = Repo::open(dir.path())?;
    }
    let repo = &pair.run.repo;
    let now = symbiote_engine::now_ms()?;
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(next), "{event:?}");
    let host = &mut pair.run.host;
    let sent = repo.accept_with(next, now, || Ok(Some(&mut *host)))?;
    let tip = sent["pending"]["phase"]["checking"]
        .as_str()
        .context("not checked")?;
    if event == Ahead::Retrying {
        assert_eq!(host.parent, base, "fresh fix stacked on a failure");
        assert!(sent["pending"]["on"].is_null());
        return Ok(());
    }
    let parent = if group { "^^" } else { "^" };
    assert_eq!(repo.git(&["rev-parse", &format!("{tip}{parent}")])?, head);
    assert_eq!(host.published.len(), 2);
    assert_eq!(host.main, base);
    if event == Ahead::Slow {
        assert_eq!(repo.write(super::lost::SENT, [next])?, 1);
        host.told.insert(tip.to_owned(), Gate::Missing);
    }
    if event == Ahead::Restart {
        let lost = "UPDATE line SET state = 'taken', body = json_set(body, '$.phase',
            json_object('publishing', body ->> '$.phase.checking'))
            WHERE kind = 'approval' AND run = ?1";
        assert_eq!(repo.write(lost, [next])?, 1);
        pair.run.repo = Repo::open(dir.path())?;
        assert!(pair.run.repo.recover_workers()?.is_empty());
    }
    finish_ahead(pair, event, &head, tip)
}

fn finish_ahead(mut pair: Pair, event: Ahead, head: &str, tip: &str) -> Result<()> {
    let run = &mut pair.run;
    let now = symbiote_engine::now_ms()?;
    let early = run
        .repo
        .accept_with(pair.ids[1], now, || Ok(Some(&mut run.host)));
    assert!(early.is_err(), "passed its predecessor");
    assert_eq!(run.host.merges, 0);
    if let Ahead::Green(gate) = event {
        let first = pair.ids[0];
        pair.run.host.told.insert(head.into(), gate);
        if gate == Gate::Running {
            let file = pair.run.repo.state_dir.join("verify");
            let script = fixture_bytes(&file)?;
            pair.run.host.withdraw_verifier = Some(file.clone());
            let result = pair.step(first);
            assert!(!file.exists());
            assert_eq!(
                pair.run.host.merges, 0,
                "landed without the sealed verifier"
            );
            assert!(result.is_err());
            fs::write(file, script)?;
        }
        if gate == Gate::Missing {
            pair.run.host.lost_writes = MERGE_ANSWER;
            assert!(pair.step(first).is_err());
            pair.run.host.lost_writes = 0;
        } else {
            pair.step(first)?;
        }
        assert!(!pair.run.host.checked.iter().any(|sha| sha == head));
        assert_eq!(pair.run.host.main, tip, "green above {gate:?}");
        pair.settle()?;
        assert_eq!(pair.run.host.merges, 1);
        assert_eq!(pair.delivery(0)?["merged"], head);
        assert_eq!(pair.delivery(1)?["merged"], tip);
        if pair.ids.len() == 3 {
            assert_eq!(pair.delivery(2)?["outcome"], "landed");
        }
        return check_merge_seen(&pair.run.repo, &pair.ids, gate != Gate::Missing);
    }
    if !matches!(event, Ahead::Slow | Ahead::Chain | Ahead::Critical) {
        pair.run.host.told.insert(tip.into(), Gate::Running);
    }
    if let Ahead::Regression(same) = event {
        return regression(pair, head, same);
    }
    if matches!(
        event,
        Ahead::Critical | Ahead::UrgentAfterMerge | Ahead::Chain
    ) {
        return preempt(pair, head, tip, event);
    }
    check_lower(pair, event, head, tip)
}

fn check_lower(mut pair: Pair, event: Ahead, head: &str, tip: &str) -> Result<()> {
    let (first, next) = (pair.ids[0], pair.ids[1]);
    let stuck = matches!(event, Ahead::Stuck | Ahead::Refused);
    if matches!(event, Ahead::Failed | Ahead::Withdrawn) {
        if event == Ahead::Failed {
            pair.run.host.told.insert(head.to_owned(), Gate::Failed);
            assert_eq!(pair.step(first)?["pending"]["tries"], 1);
        } else {
            pair.refuse(0)?;
        }
    } else if stuck {
        expire(&mut pair, head, event)?;
    } else {
        pair.run.host.told.insert(head.to_owned(), Gate::Passed);
        pair.step(first)?;
        assert_eq!(pair.run.host.main, head);
        if event == Ahead::Moved {
            move_main(&mut pair.run, "notes.md", "another change")?;
        }
    }
    if event != Ahead::Slow {
        pair.run.host.told.remove(tip);
    }
    let before = pair.run.host.main.clone();
    if stuck || matches!(event, Ahead::Failed | Ahead::Withdrawn | Ahead::Moved) {
        pair.run.host.told.insert(tip.to_owned(), Gate::Failed);
        let backed = pair.step(next)?;
        assert_eq!(backed["pending"]["tries"], 0);
        if event == Ahead::Withdrawn {
            assert!(
                pair.run.host.cancelled.iter().any(|sha| sha == tip),
                "did not cancel"
            );
        }
        assert_eq!(backed["pending"]["phase"], "preparing");
        assert!(backed["pending"]["refused"].is_string(), "may ride again");
        for _ in 0..3 {
            if pair.run.host.main == before {
                pair.step(next)?;
            }
        }
        assert_eq!(pair.run.host.published.len(), 3);
        assert_ne!(pair.run.host.main, tip);
        assert_eq!(pair.run.probe.dispatches, 0);
        assert_eq!(pair.run.repo.git(&["rev-parse", "HEAD^"])?, before);
    } else {
        let expected = pair.run.host.candidate.clone();
        if matches!(event, Ahead::Restart | Ahead::Slow) {
            assert_eq!(pair.step(next)?["pending"]["phase"]["checking"], tip);
            pair.run.host.told.insert(tip.into(), Gate::Passed);
        } else {
            let repo = &pair.run.repo;
            assert_eq!(
                repo.due_delivery(symbiote_engine::now_ms()?, &|_| false)?,
                Some(next)
            );
        }
        pair.step(next)?;
        assert_eq!(pair.run.host.main, expected);
        assert_eq!(pair.run.host.published.len(), 2);
    }
    pair.settle()?;
    assert!(pair.run.host.branch.is_none());
    assert_eq!(pair.delivery(1)?["outcome"], "landed");
    Ok(())
}

fn regression(mut pair: Pair, head: &str, same: bool) -> Result<()> {
    let host = &mut pair.run.host;
    let base = host.main.clone();
    host.told.insert(base.clone(), Gate::Failed);
    let job = if same { "integration" } else { "platform" };
    host.faults
        .insert(base.clone(), vec![(job, "(fail) slow benchmark")]);
    host.faults
        .insert(head.into(), vec![("integration", "(fail) short lines")]);
    host.told.insert(head.into(), Gate::Failed);
    let first = pair.ids[0];
    let ended = pair.step(first)?;
    assert_eq!(
        ended["outcome"], "rejected",
        "blamed main for another failure"
    );
    assert!(
        pair.run.repo.inspect(first, false)?["stages"]
            .to_string()
            .contains("short lines")
    );
    let jobs = gate_failures(&pair.run.repo, first, head, &base)?;
    assert_eq!(jobs["candidate"][0]["name"], "integration");
    assert_eq!(jobs["parent"][0]["name"], job);
    assert_ne!(
        jobs["candidate"][0]["fingerprint"],
        jobs["parent"][0]["fingerprint"]
    );
    assert_eq!(pair.run.host.published.len(), 2);
    Ok(())
}

fn expire(pair: &mut Pair, head: &str, event: Ahead) -> Result<()> {
    let (first, next) = (pair.ids[0], pair.ids[1]);
    pair.run.repo.wake_deliveries()?;
    assert_eq!(pair.run.repo.write(super::lost::SENT, [first])?, 1);
    if event == Ahead::Refused {
        pair.run.host.told.insert(head.into(), Gate::Passed);
        pair.run.host.refused = Some(head.into());
        for _ in 0..2 {
            let why = pair.step(first).unwrap_err();
            assert!(why.to_string().contains("refused the merge"));
        }
        check_merge_seen(&pair.run.repo, &[], false)?;
    } else {
        assert_eq!(pair.step(first)?["gate"], "running");
    }
    let now = symbiote_engine::now_ms()?;
    assert_eq!(pair.run.repo.due_delivery(now, &|_| false)?, Some(next));
    Ok(())
}

fn preempt(mut pair: Pair, head: &str, tip: &str, event: Ahead) -> Result<()> {
    let landed = event == Ahead::UrgentAfterMerge;
    if landed {
        pair.run.host.told.insert(head.to_owned(), Gate::Passed);
        pair.step(pair.ids[0])?;
        assert_eq!(pair.run.host.main, head);
    }
    pair.run.host.told.remove(tip);
    let (repo, host) = (&pair.run.repo, &mut pair.run.host);
    let id = pair.ids[2];
    let now = symbiote_engine::now_ms()?;
    let wake = "UPDATE line SET after_ms = 0 WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(wake, [id])?, 1);
    let next = if landed { pair.ids[1] } else { id };
    assert_eq!(repo.due_delivery(now, &|_| false)?, Some(next));
    if event == Ahead::Chain {
        repo.accept_with(id, now, || Ok(Some(&mut *host)))?;
        assert_eq!(host.parent, tip);
        assert_eq!(host.merges, 0);
    } else {
        assert_eq!(repo.write(RATE, (id, "critical", now))?, 1);
        assert_eq!(repo.due_delivery(now, &|_| false)?, Some(id));
        repo.accept_with(id, now, || Ok(Some(&mut *host)))?;
        if landed {
            let now = symbiote_engine::now_ms()?;
            repo.accept_with(id, now, || Ok(Some(&mut *host)))?;
        }
        assert_eq!(host.parent, host.main);
        let expected = host.candidate.clone();
        pair.step(id)?;
        assert_eq!(pair.run.host.main, expected);
    }
    assert_eq!(pair.run.host.published.len(), 3);
    pair.run.host.told.insert(head.to_owned(), Gate::Passed);
    pair.settle()?;
    for nr in 0..3 {
        assert_eq!(pair.delivery(nr)?["outcome"], "landed");
    }
    Ok(())
}

pub(super) fn dozen(case: Sample, name: Option<&'static str>) -> Result<()> {
    let dir = tempdir()?;
    let case = tested::with_tests(case);
    let (repo, ids) = prepared(dir.path(), "dozen", |root| {
        let repo = init(root, case)?;
        let other = another(case, "other");
        let samples = (1..=11).map(|nr| {
            let name = format!("other{nr}");
            Sample {
                path: format!("{name}.ts").leak(),
                source: other.source.replace("other", &name).leak(),
                probe: other.probe.replace("other", &name).leak(),
                ..other
            }
        });
        let mut samples: Vec<_> = samples.collect();
        fill(&repo, &samples)?;
        switch_on(&repo)?;
        samples.push(case);
        samples.into_iter().map(|one| tested(&repo, one)).collect()
    })?;
    let mut pair = Pair {
        run: burst(repo, case)?,
        ids,
    };
    pair.push()?;
    assert_eq!(stack_of(&pair.run, pair.ids[0])?.len(), 12);
    check_dozen(pair, dir.path(), name)
}

fn check_dozen(mut pair: Pair, root: &Path, name: Option<&'static str>) -> Result<()> {
    assert_eq!(pair.ids.len(), 12);
    let bad = name == Some("other2 clamp");
    if let Some(name) = name {
        pair.run.host.fail(name);
        pair.step(pair.ids[0])?;
        pair.run.repo = Repo::open(root)?;
        pair.run.repo.recover_workers()?;
        let suspect = pair.ids[1];
        for _ in 0..=usize::from(bad) {
            let sent = pair.step(suspect)?;
            assert!(sent["pending"]["phase"]["checking"].is_string());
            assert!(sent["pending"]["group"].is_null());
            if bad {
                pair.run.host.fail(name);
                pair.step(suspect)?;
            }
        }
    }
    pair.settle()?;
    assert_eq!(pair.run.host.merges, 1 + u32::from(name.is_some() && !bad));
    assert_eq!(pair.run.host.merged.len(), 12 - usize::from(bad));
    for nr in 0..12 {
        let receipt = pair.delivery(nr)?;
        if bad && nr == 1 {
            assert_eq!(receipt["outcome"], "rejected");
            assert_eq!(receipt["is_sent_back"], true);
            let trace = pair.run.repo.inspect(pair.ids[nr], false)?;
            let last = trace["stages"].as_array().and_then(|stages| stages.last());
            assert_eq!(
                last.context("no failure")?["meter"]["summary"],
                "unit:\n(fail) other2 clamp"
            );
        } else {
            assert_eq!(receipt["outcome"], "landed");
            assert_eq!(receipt["shared"] == true, name.is_none() || nr != 1);
        }
    }
    Ok(())
}
