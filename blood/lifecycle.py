import json
from pathlib import Path
import select
import shutil
import signal
import subprocess
import sys
import tempfile


def project(home):
    tools = home / "bin"
    tools.mkdir()
    (tools / "git").symlink_to(shutil.which("git"))
    state = home / ".symbiote"
    state.mkdir(mode=0o700)
    env = {
        "HOME": str(home), "SYMBIOTE_HOME": str(state), "PATH": str(tools),
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0", "LC_ALL": "C",
    }
    work = home / "project"
    work.mkdir()
    (work / "unit.py").write_text("def answer(): return 42\n")
    for args in [
        ["init", "-q", "-b", "main"],
        ["add", "unit.py"],
        ["-c", "user.name=Replay", "-c", "user.email=local@example.org", "commit", "-qm", "start"],
    ]:
        subprocess.run(["git", *args], cwd=work, env=env, check=True, timeout=10)
    return dict(cwd=work, env=env, stdin=subprocess.DEVNULL)


def event(child, name, limit):
    if not select.select([child.stdout], [], [], 10)[0]:
        raise RuntimeError("no event", name)
    line = child.stdout.readline()
    if not line:
        raise RuntimeError("controller exited before", name, child.poll())
    value = json.loads(line)
    wait = 86400 if name == "paused" else 0
    expected = (name, wait, limit, child.pid)
    keys = ("event", "wait_secs", "hunts_per_day", "pid")
    if tuple(value[k] for k in keys) != expected or value["since_ms"] <= 0:
        raise ValueError("unexpected controller event", value)
    return value


def scenario(home, pair):
    settings = project(home)
    rust, blood = pair

    def run(binary, *args, error=None):
        result = subprocess.run([binary, *args, "--json"], **settings,
                                capture_output=True, timeout=10)
        if error and result.returncode == 1 and error in result.stderr:
            return
        if error or result.returncode:
            raise RuntimeError(args, result.returncode, result.stderr[:500])
        return json.loads(result.stdout) if result.stdout else None

    def status(running, mark):
        current = run(blood, "status")
        if current != run(rust, "status") or current["controller"] != mark:
            raise ValueError("controller readback differs", current)
        if not current["paused"] or current["running"] != running:
            raise ValueError("unexpected controller state", current)
        if current["jobs"] or current["recent"] or current["hunts_today"]:
            raise ValueError("a paused project did work", current)

    if run(blood, "pause") != {"paused": True, "at_work": []}:
        raise ValueError("could not pause")
    status(False, None)
    for mode in ("once", "kill", "restart"):
        once = mode == "once"
        limit = 2**32 - 1 if once else 8
        args = ["--once"] if once else ["--hunts-per-day", "8", "--interval", "3600"]
        command = [blood, "attach", *args, "--json"]
        with subprocess.Popen(command, **settings, stdout=subprocess.PIPE, bufsize=0) as child:
            try:
                mark = event(child, "paused", limit)
                if not once:
                    status(True, mark)
                    run(blood, "attach", "--once", error=b"a controller is running")
                    for binary in pair:
                        run(binary, "notify")
                        mark = event(child, "paused", limit)
                        status(True, mark)
                    child.send_signal(signal.SIGKILL if mode == "kill" else signal.SIGTERM)
                if mode != "kill":
                    mark = event(child, "stopped", limit)
                code = child.wait(timeout=10)
                if code != (-signal.SIGKILL if mode == "kill" else 0) or child.stdout.read():
                    raise RuntimeError("unexpected exit", mode, code)
            finally:
                if child.poll() is None:
                    child.kill()
        status(False, mark)
        run(blood, "notify", error=b"no active controller")
        sockets = list((home / ".symbiote").glob("notice-*.sock"))
        if len(sockets) != int(mode == "kill"):
            raise ValueError("unexpected leftover socket", mode)
        print("ok paused attach", mode, flush=True)


def replay(pair):
    with tempfile.TemporaryDirectory(dir="/tmp") as temp:
        scenario(Path(temp), pair)


if __name__ == "__main__":
    if sys.platform != "linux" or len(sys.argv) != 3:
        raise SystemExit("use offline Linux: python3 lifecycle.py RUST BLOOD")
    pair = [Path(name).resolve(strict=True) for name in sys.argv[1:]]
    if pair[0].samefile(pair[1]):
        raise SystemExit("expected different binaries")
    replay(pair)
