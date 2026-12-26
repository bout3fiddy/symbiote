import hashlib
import json
import os
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile

import dashboard
import handoff
import history


def environment(root):
    return {
        "HOME": str(root.parent),
        "SYMBIOTE_HOME": str(root.parent / ".symbiote"),
        "PATH": os.environ["PATH"],
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0",
        "LC_ALL": "C",
    }


def run(root, *args, status=0):
    env = environment(root)
    result = subprocess.run(args, cwd=root, env=env, capture_output=True, timeout=180)
    if result.returncode != status:
        raise RuntimeError(args, result.returncode, result.stderr[:1000])
    return result.stdout if not status else result.stderr


def compare(root, pair, *args, exact=False, status=0):
    rust, blood = (run(root, exe, *args, status=status) for exe in pair)
    if exact or status:
        same = rust == blood
    else:
        same = json.loads(rust) == json.loads(blood)
    if not same:
        raise ValueError(args, rust[:500], blood[:500])
    print("ok", *args, flush=True)


def simulated(root, pair):
    for seed, count in [(0, 1), (42, 1000), (1, 103), (2, 10000), (2**64 - 1, 1)]:
        compare(root, pair, "simulate", "--seed", str(seed), "--runs", str(count),
                "--json", exact=True)
    for count in ["0", "1000001", "NaN"]:
        compare(root, pair, "simulate", "--runs", count, status=2)


def verifier(root, pair):
    directory = root / ".git/symbiote"
    directory.mkdir(mode=0o700, exist_ok=True)
    policy = directory / "github.json"
    verify = directory / "verify"
    checks = [
        (b"tar -tf - | grep -qx unit.py && echo verified", 0),
        (b"cat >/dev/null; echo rejected; echo 'a failing assertion'", 1),
        (b"cat >/dev/null; echo rejected", 1),
        (b"cat >/dev/null; echo unknown", 1),
    ]
    for script, status in checks:
        verify.write_bytes(script)
        policy.write_text(json.dumps({
            "repository": "example/demo", "repository_id": 1, "branch": "main",
            "app_id": 1, "checks": ["unit"],
            "verifier_sha256": hashlib.sha256(script).hexdigest(),
        }))
        compare(root, pair, "verify", "--json", status=status)
    verify.write_bytes(b"echo verified")
    compare(root, pair, "verify", status=1)
    verify.unlink()
    policy.unlink()


def github(root, pair):
    directory = root.parent / ".symbiote"
    lock = directory / "github.lock"
    session = directory / "github-session.json"
    compare(root, pair, "connect", "github", "--status", exact=True)
    compare(root, pair, "connect", "github", "--status", "--json")
    if directory.stat().st_mode & 0o077:
        raise ValueError("expected private application state")
    session.write_text('"Refreshing"')
    session.chmod(0o600)
    compare(root, pair, "connect", "github", "--status", "--json")
    session.write_text("invalid")
    compare(root, pair, "connect", "github", "--status", status=1)
    session.chmod(0o644)
    compare(root, pair, "connect", "github", "--status", status=1)
    session.chmod(0o600)
    for expected, binary in enumerate(pair, 1):
        session.write_text('"Refreshing"')
        run(root, binary, "connect", "github", "--forget")
        if session.exists() or lock.read_bytes() != expected.to_bytes(8, "big"):
            raise ValueError("failed to invalidate saved login")
    compare(root, pair, "connect", "github", "--forget", exact=True)


def documents(root, pair):
    project = root.parent / "documents"
    project.mkdir()
    run(project, "git", "init", "-q", "-b", "main")
    identity = ["git", "-c", "user.name=Replay", "-c", "user.email=local@example.org"]
    (project / "unit.py").write_text("def answer(): return 42\n")
    (project / "README.md").write_text("The answer is always a number.\n")
    run(project, "git", "add", ".")
    run(project, *identity, "commit", "-qm", "start")
    run(project, pair[0], "add", "project", "README.md")
    compare(project, pair, "prepare", "--json")
    state = project / ".git/symbiote/symbiote.db"
    if not state.is_file():
        raise ValueError("missing project queue")
    db = sqlite3.connect(state)
    try:
        with db:
            result = db.execute("UPDATE line SET state='done',outcome='read' WHERE kind='project'")
            if result.rowcount != 1:
                raise ValueError("expected one document")
    finally:
        db.close()
    run(project, "git", "mv", "README.md", "MANUAL.md")
    run(project, *identity, "commit", "-qm", "rename")
    compare(project, pair, "prepare", "--json")
    (project / "MANUAL.md").write_text("The answer can also be empty.\n")
    run(project, *identity, "commit", "-qam", "edit")
    compare(project, pair, "prepare", "--json")


def repository(root, pair):
    rust, blood = pair
    compare(root, pair, "login", status=1)
    github(root, pair)
    documents(root, pair)
    run(root, "git", "init", "-q", "-b", "main")
    (root / "unit.py").write_text("def answer(): return 42\n")
    run(root, "git", "add", "unit.py")
    run(root, "git", "-c", "user.name=Replay", "-c", "user.email=local@example.org",
        "commit", "-qm", "start")
    compare(root, pair, "attach", "--dry-run", exact=True)
    compare(root, pair, "attach", "--dry-run", "--json")
    compare(root, pair, "prepare", "--json")
    compare(root, pair, "status", "--json")
    compare(root, pair, "inspect", "1", status=1)
    verifier(root, pair)
    (root / "commits").write_bytes(run(root, "git", "rev-parse", "HEAD"))
    run(root, blood, "learn", "--file", "commits")
    compare(root, pair, "coverage", "--json")
    (root / "policy").write_text('{"proposals_only":true,"max_files":2}')
    run(root, blood, "policy", "--file", "policy")
    compare(root, pair, "policy", "--json")
    run(root, blood, "pause")
    compare(root, pair, "status", "--json")
    run(root, rust, "resume")
    compare(root, pair, "status", "--json")
    run(root, blood, "add", "behaviour", "The result is a number")
    run(root, blood, "add", "invariant", "Return 42", "--parent", "1")
    run(root, blood, "add", "files", "Check the return", "--parent", "2", "--file", "unit.py")
    for exe in pair:
        run(root, exe, "bug", "An empty result", "--file", "unit.py")
    rows = json.loads(run(root, rust, "rows", "--json"))["rows"]
    if len(rows) != 4 or rows[0]["kind"] != "bug":
        raise ValueError("a repeated report must keep one bug")
    for command in ["rows", "status", "report", "inbox"]:
        compare(root, pair, command, "--json")
    compare(root, pair, "rows", "--all", "--before", "3", "--json")
    compare(root, pair, "rows", "--kind", "bug", "--json")
    run(root, blood, "resume")
    compare(root, pair, "notify", status=1)
    compare(root, pair, "next", status=1)
    (root / "commits").unlink()
    (root / "policy").unlink()
    handoff.replay(root, pair, run, compare)
    history.replay(root, pair, run, compare)
    dashboard.replay(root, pair, environment(root))


def main():
    if sys.platform != "linux" or len(sys.argv) != 3:
        raise SystemExit("use offline Linux with loopback: python3 parity.py RUST BLOOD")
    pair = [Path(name).resolve(strict=True) for name in sys.argv[1:]]
    if pair[0].samefile(pair[1]):
        raise SystemExit("expected different binaries")
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "work"
        root.mkdir()
        repository(root, pair)
        simulated(root, pair)


if __name__ == "__main__":
    main()
