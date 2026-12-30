use super::queued::{another, fill};
use super::shared::tested;
use super::*;
use crate::fixture::hardening::switch_on;
use crate::fixture::service::{BAD, RIVAL, Upstream};
use std::os::unix::fs::PermissionsExt;
use symbiote_engine::{Connection, now_ms};

const SOON_MS: u64 = 6_000;
const TURNS_MAX: usize = 8 * SETTLE_STEPS_MAX;
const FIXES: usize = 3;
const NOTHING: &str = "0000000000000000000000000000000000000000";
const HELD: [&str; 3] = ["ls-remote", "origin", "refs/heads/symbiote/*"];
const HOOK: &str = "#!/bin/sh\necho \"$*\" >> pushed\ncase \"$1\" in refs/heads/main) ";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Server {
    Takes,
    Moves,
    Protects,
    TakesOne,
    Dislikes,
    Breaks(usize),
}

struct Run {
    dir: tempfile::TempDir,
    connected: Connection,
    ids: Vec<u64>,
}

pub(super) fn replay() -> Result<()> {
    let servers = [
        Server::Takes,
        Server::Moves,
        Server::Protects,
        Server::TakesOne,
        Server::Dislikes,
        Server::Breaks(0),
        Server::Breaks(1),
        Server::Breaks(2),
    ];
    abreast(&servers, |&server| {
        lands(server).with_context(|| format!("a real server, {server:?}"))
    })
    .map(drop)
}

pub(in crate::fixture) fn queue(root: &Path, bad: Option<usize>) -> Result<(Connection, Vec<u64>)> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..bun()
    };
    let mut samples = [another(case, "other"), another(case, "third"), case];
    assert_eq!(samples.len(), FIXES);
    if let Some(bad) = bad {
        let fits = "0 + (n > limit ? limit : n)";
        samples[bad].after = [fits, fits, "0 + Math.min"][bad];
        assert!(samples[bad].after.contains(BAD));
    }
    let (work, bare) = (root.join("work"), root.join("bare"));
    fs::create_dir(&work)?;
    let origin = init(&work, case)?;
    fill(&origin, &samples[..2])?;
    let url = format!("file://{}", bare.display());
    origin.git(&["clone", "-q", "--bare", ".", &url["file://".len()..]])?;
    let deny = ["config", "receive.denyNonFastForwards", "true"];
    origin.git(&[&["--git-dir", &url["file://".len()..]], &deny[..]].concat())?;
    rule(root, "")?;
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    repo.git(&["config", "user.name", "Host"])?;
    repo.git(&["config", "user.email", "host@localhost"])?;
    counted_preflight(repo)?;
    switch_on(repo)?;
    let ids = samples.iter().map(|sample| tested(repo, *sample));
    let ids = ids.collect::<Result<_>>()?;
    Ok((connected, ids))
}

fn rule(root: &Path, refuses: &str) -> Result<()> {
    let hooks = root.join("bare/hooks");
    fs::create_dir_all(&hooks)?;
    let hook = hooks.join("update");
    fs::write(&hook, format!("{HOOK}{refuses};; esac\n"))?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub(in crate::fixture) fn pushed(root: &Path) -> Result<Vec<String>> {
    let pushed = fixture_text(root.join("bare/pushed"))?;
    assert!(!pushed.is_empty());
    let gone_twice = format!("{NOTHING} {NOTHING}");
    let pushed = pushed.lines().filter(|push| !push.ends_with(&gone_twice));
    Ok(pushed.map(str::to_owned).collect())
}

pub(in crate::fixture) fn check_landed(repo: &Repo, ids: &[u64]) -> Result<()> {
    repo.git(&["fetch", "-q", "origin"])?;
    let mut merged = vec![];
    for id in ids {
        let trace = repo.inspect(*id, false)?;
        assert_eq!(trace["delivery"]["outcome"], "landed", "{trace}");
        let commit = trace["delivery"]["merged"].as_str();
        let commit = commit.context("no commit")?;
        repo.git(&["merge-base", "--is-ancestor", commit, "origin/main"])?;
        let files = repo.git(&["show", "--format=", "--name-only", commit])?;
        assert_eq!(json!(Vec::from_iter(files.lines())), trace["changed"]);
        merged.push(commit.to_owned());
    }
    merged.sort();
    merged.dedup();
    assert_eq!(merged.len(), ids.len(), "two fixes in one commit");
    Ok(())
}

impl Run {
    fn settle(&self) -> Result<u32> {
        let (repo, mut errors) = (&self.connected.repo, 0);
        for _ in 0..TURNS_MAX {
            let at_ms = now_ms()? + SOON_MS;
            let again = repo.take_recheck(at_ms, true, &|_| false);
            assert!(again.is_none(), "checked an approved fix again");
            let Some(id) = repo.due_delivery(at_ms, &|_| false)? else {
                return Ok(errors);
            };
            let told = repo.accept_with(id, at_ms, || Ok(Some(Upstream::new(repo))));
            errors += u32::from(told.is_err());
        }
        bail!("never settled")
    }

    fn pushes(&self) -> Result<Vec<String>> {
        let mut pushed = pushed(self.dir.path())?;
        pushed.retain(|push| push.starts_with("refs/heads/main "));
        Ok(pushed)
    }

    fn blamed(&self) -> Result<Vec<u64>> {
        let sql = "SELECT json_quote(run) FROM line WHERE kind = 'approval'
            AND (body ->> '$.tries' > 0 OR json_array_length(body, '$.failed') > 0
                OR outcome IS NOT NULL AND outcome <> 'landed')";
        self.connected.repo.read(sql, [])
    }
}

fn rival(repo: &Repo, taken: &[u64]) -> Result<()> {
    let rival = ["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "another"];
    repo.git(&["update-ref", RIVAL, &repo.git(&rival)?])?;
    for id in taken {
        let trace = repo.inspect(*id, false)?;
        let branch = trace["run"]["proposal"]["branch"].as_str();
        let to = format!("{RIVAL}:refs/heads/{}", branch.context("no branch")?);
        repo.git(&["push", "-q", "origin", &to])?;
    }
    Ok(())
}

fn lands(server: Server) -> Result<()> {
    let dir = tempdir()?;
    let bad = match server {
        Server::Breaks(nr) => Some(nr),
        _ => None,
    };
    let (connected, ids) = queue(dir.path(), bad)?;
    let mut run = Run {
        dir,
        connected,
        ids,
    };
    let repo = &run.connected.repo;
    let base = repo.base()?.head;
    let refuses = match server {
        Server::Protects => "exit 1",
        Server::TakesOne => "[ \"$(git rev-parse \"$3^\")\" = \"$2\" ] || exit 1",
        Server::Dislikes => "git diff --quiet \"$2\" \"$3\" -- third.ts || exit 1",
        _ => "",
    };
    rule(run.dir.path(), refuses)?;
    if server == Server::Moves {
        rival(repo, &run.ids[1..])?;
    }
    let held = repo.git(&HELD)?;
    let errors = run.settle()?;
    let (pushes, left) = (run.pushes()?.len(), repo.approvals()?.len());
    let expected = match server {
        Server::Takes => (1, 0, 0),
        Server::Moves => (2, 0, 0),
        Server::Protects => (4, FIXES, 3),
        Server::TakesOne => (4, 0, 0),
        Server::Dislikes => (4, 1, 1),
        Server::Breaks(1) => (1, 0, 0),
        Server::Breaks(_) => (2, 0, 0),
    };
    assert_eq!((pushes, left, errors), expected, "{:?}", run.pushes()?);
    if left > 0 {
        assert!(
            run.blamed()?.is_empty(),
            "blamed for what the server refuses"
        );
        rule(run.dir.path(), "")?;
        repo.wake_deliveries()?;
        run.settle()?;
        assert!(repo.approvals()?.is_empty(), "forgot a refused fix");
    }
    let bad = bad.map(|nr| run.ids.remove(nr));
    assert_eq!(run.blamed()?, Vec::from_iter(bad));
    check_landed(repo, &run.ids)?;
    let range = format!("{base}..origin/main");
    let count = repo.git(&["rev-list", "--count", "--first-parent", &range])?;
    let expected = run.ids.len() + usize::from(server == Server::Moves);
    assert_eq!(count, expected.to_string(), "lost or doubled a commit");
    assert_eq!(repo.git(&HELD)?, held, "touched someone's branch");
    Ok(())
}
