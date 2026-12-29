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
