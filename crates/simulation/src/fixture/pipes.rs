use super::*;

const BYTES: usize = 2 * 1024 * 1024;
const FLOOD: &str = r#"import sys
out = sys.stdout.buffer
out.write(b'a' * 2097152)
out.flush()
data = sys.stdin.buffer.read()
out.write(data)
out.write(b'end')
"#;

pub(super) fn replay() -> Result<()> {
    let run = |cmd, input, kept| {
        process::ended(Command::new("python3").args(["-c", cmd]), input, kept, 60)
    };
    let input: Vec<_> = (0..BYTES).map(|i| (i % 251) as u8).collect();
    let ran = run(FLOOD, input.clone(), [7, BYTES + 3])?;
    assert_eq!(ran.code, 0);
    assert_eq!(ran.size, 2 * BYTES + 3);
    assert_eq!(ran.head, b"aaaaaaa");
    assert_eq!(&ran.tail[..BYTES], input);
    assert_eq!(&ran.tail[BYTES..], b"end");
    let small = run(FLOOD, vec![], [0, 5])?;
    assert_eq!(small.size, BYTES + 3);
    assert_eq!(small.tail, b"aaend");
    let killed = run("import os; os.kill(os.getpid(), 9)", vec![], [0, 0])?;
    assert_eq!(killed.code, process::KILLED);
    assert_eq!(killed.size, 0);
    let broken = run("import os; os.close(0)", input, [0, 0]);
    assert!(broken.is_err(), "lost input");
    let cases = [
        ("exec sleep 8", 0, "stdout timed out"),
        ("exec 1>&-; exec sleep 8", BYTES, "stdin timed out"),
        ("exec 1>&-; exec sleep 8", 0, "sh timed out"),
    ];
    abreast(&cases, |&(cmd, bytes, why)| {
        let mut shell = Command::new("sh");
        let ran = process::ended(shell.args(["-c", cmd]), vec![1; bytes], [0, 0], 1);
        let error = ran.err().context("missed deadline")?;
        assert!(format!("{error:#}").contains(why), "{error:#}");
        Ok(())
    })
    .map(drop)
}

pub(super) fn replaced() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let bin = tempdir()?;
    let first = bin.path().join("git");
    fs::write(&first, "#!/bin/sh\nrm \"$0\" || exit 1\nexec git \"$@\"\n")?;
    fs::set_permissions(&first, fs::Permissions::from_mode(0o755))?;
    let path = std::env::var_os("PATH").context("missing PATH")?;
    let dirs = std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&path));
    let mut child = Command::new(std::env::current_exe()?);
    child
        .arg("coverage")
        .arg(&repo.root)
        .args(["--runtime", "bun", "--json"])
        .env("SYMBIOTE_HOME", bin.path())
        .env("PATH", std::env::join_paths(dirs)?);
    let output = process::run(&mut child, vec![], FIXTURE_BYTES_MAX, 60)?;
    assert!(!first.try_exists()?, "the first git never ran");
    let report: Value = serde_json::from_slice(&output)?;
    assert_eq!(report["base"]["head"], repo.base()?.head);
    assert_eq!(report["provider_calls"], 0);
    Ok(())
}
