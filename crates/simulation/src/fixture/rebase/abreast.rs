use super::queued::{another, fill, propose};
use super::*;

const TAKE_OFF: usize = 3;

struct Field {
    repo: Repo,
    ids: [u64; 3],
    hosts: [MemHost; 3],
    probe: RebaseProbe,
}

impl Field {
    fn step(&mut self, nr: usize) -> Result<Value> {
        let told = deliver(
            &self.repo,
            self.ids[nr],
            &mut self.hosts[nr],
            &mut self.probe,
        )?;
        let main = self.hosts[nr].main.clone();
        if self.repo.base()?.head != main {
            self.repo.git(&["reset", "--hard", &main])?;
            for host in &mut self.hosts {
                host.main.clone_from(&main);
            }
        }
        assert!(self.hosts.iter().all(|host| host.main == main));
        Ok(told)
    }

    fn until(&mut self, nr: usize, is_there: impl Fn(&Value, &MemHost) -> bool) -> Result<Value> {
        for _ in 0..SETTLE_STEPS_MAX {
            let told = self.step(nr)?;
            if is_there(&told, &self.hosts[nr]) {
                return Ok(told);
            }
        }
        bail!("fix {nr} never came there")
    }

    fn lose(&mut self, told: &Value) -> Result<()> {
        let head = told["pending"]["phase"]["checking"].as_str();
        let head = head.context("missing head")?.to_owned();
        let pushed = self.hosts[0].published.len();
        self.hosts[0].told.insert(head, Gate::Missing);
        self.hosts[0].real = Some(Repo::open(&self.repo.root)?);
        for _ in 0..TAKE_OFF {
            assert!(is_checked(&self.step(0)?), "gave up at once");
        }
        let sent = "UPDATE line SET body = json_set(body, '$.sent_ms', 1)
            WHERE kind = 'approval' AND run = ?1";
        assert_eq!(self.repo.write(sent, [self.ids[0]])?, 1);
        self.until(0, |_, host| host.published.len() > pushed)?;
        Ok(())
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    for is_red in [false, true] {
        abreast(case, is_red).with_context(|| format!("two checks at once, red: {is_red}"))?;
    }
    unclear(case).context("behind a re-check that says nothing")?;
    unstarted(case).context("a check that never started")
}

fn is_checked(told: &Value) -> bool {
    told["pending"]["phase"]["checking"].is_string()
}

fn field(root: &Path, case: Sample) -> Result<Field> {
    let repo = init(root, case)?;
    let samples = [another(case, "other"), another(case, "third"), case];
    fill(&repo, &samples[..2])?;
    let mut ids = [0; 3];
    for (id, sample) in ids.iter_mut().zip(samples) {
        *id = propose(&repo, sample)?;
    }
    let main = repo.base()?.head;
    let host = |_| MemHost {
        main: main.clone(),
        ..Default::default()
    };
    Ok(Field {
        hosts: ids.map(host),
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
        ids,
    })
}

fn unclear(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let mut field = field(dir.path(), case)?;
    advance(&field.repo, case, Change::Overlap)?;
    let main = field.repo.base()?.head;
    for host in &mut field.hosts {
        host.main.clone_from(&main);
    }
    field.probe.twist = Some(Twist::Dirty);
    let mut told = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        told = field.step(0)?;
    }
    assert_eq!(field.probe.verify_calls, 1);
    field.lose(&told)?;
    field.probe.twist = None;
    field.until(1, |_, host| host.merges == 1)?;
    assert_eq!(field.hosts[0].merges, 0, "landed without an answer");
    field.until(0, |_, host| host.merges == 1)?;
    Ok(())
}

fn unstarted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let mut field = field(dir.path(), case)?;
    let told = field.until(0, |told, _| is_checked(told))?;
    field.lose(&told)?;
    let told = field.until(0, |_, host| host.merges == 1)?;
    assert_eq!(field.hosts[0].published.len(), 2);
    assert_eq!(told["pending"]["tries"], 0, "blamed for a lost check");
    Ok(())
}

fn abreast(case: Sample, is_red: bool) -> Result<()> {
    let dir = tempdir()?;
    let mut field = field(dir.path(), case)?;
    let main = field.hosts[0].main.clone();
    for host in &mut field.hosts {
        host.branch_running = true;
    }
    for _ in 0..TAKE_OFF {
        for nr in [0, 1] {
            field.step(nr)?;
        }
    }
    for nr in [0, 1] {
        assert!(is_checked(&field.step(nr)?), "one waits for the other");
        assert_eq!(field.hosts[nr].parent, main);
    }
    assert!(field.step(2).is_err(), "three checks at once");
    assert!(field.hosts[2].branch.is_none());
    if is_red {
        (field.hosts[1].branch_running, field.hosts[1].red) = (false, true);
        field.hosts[1].told.insert(main, Gate::Passed);
        let told = field.until(1, |told, _| told["outcome"].is_string())?;
        assert_eq!(told["outcome"], "rejected");
        field.until(2, |told, _| is_checked(told))?;
    }
    let other = 1 + usize::from(is_red);
    field.hosts[0].branch_running = false;
    field.until(0, |_, host| host.merges == 1)?;
    let landed = field.hosts[0].main.clone();
    field.hosts[other].branch_running = false;
    let told = field.until(other, |_, host| host.published.len() == 2)?;
    assert_eq!(
        field.hosts[other].merges, 0,
        "merged on a check of old main"
    );
    assert_eq!(told["pending"]["base"], landed);
    field.until(other, |_, host| host.merges == 1)?;
    assert_eq!(field.hosts[other].parent, landed, "lost the first fix");
    Ok(())
}
