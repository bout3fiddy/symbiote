import fcntl
import hashlib
import json
import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path


POLL_SECS = 0.2
RELOAD_SECS = 360
NOTICE_BYTES = 128 * 1024
ADDRESS = os.path.join(os.environ["RUNTIME_DIRECTORY"], "reload")
stopping = False


def stop(signum, frame):
    global stopping
    stopping = True


def owner(notice):
    try:
        with notice.open("rb") as file:
            state = json.loads(file.read(NOTICE_BYTES))
        if state["event"] != "stopped" and isinstance(state["pid"], int):
            return state["pid"]
    except (OSError, ValueError, KeyError, TypeError):
        return None


def vacant(notice):
    try:
        with notice.with_name("controller.lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except FileNotFoundError:
        pass
    except OSError:
        return False
    return True


def start(command, workers):
    try:
        child = subprocess.Popen(command)
    except OSError as error:
        print(error, file=sys.stderr)
        return None
    workers[child.pid] = child
    return child


def watch(server, command):
    signal.signal(signal.SIGTERM, stop)
    project = hashlib.sha256(os.fsencode(command[1])).hexdigest()
    home = os.environ.get("SYMBIOTE_HOME")
    root = Path(home) if home is not None else Path(os.environ["HOME"], ".symbiote")
    if not root.is_absolute():
        raise ValueError("SYMBIOTE_HOME must be absolute")
    notice = root / "repos" / project / ".git/symbiote/service.json"
    Path(ADDRESS).unlink(missing_ok=True)
    server.bind(ADDRESS)
    server.listen(1)
    server.settimeout(POLL_SECS)
    active = subprocess.Popen(command)
    workers = {active.pid: active}
    while not stopping:
        workers = {pid: job for pid, job in workers.items() if job.poll() is None}
        if active is not None and active.pid not in workers:
            if not workers:
                return 1
            active = None
        if active is None and owner(notice) not in workers and vacant(notice):
            active = start(command, workers)
        try:
            client, _ = server.accept()
        except TimeoutError:
            continue
        with client:
            if stopping or owner(notice) not in workers:
                continue
            child = start([*command, "--take-over"], workers)
            if child is None:
                continue
            active = None
            deadline = time.monotonic() + RELOAD_SECS
            while not stopping and child.poll() is None:
                if owner(notice) == child.pid:
                    active = child
                    try:
                        client.sendall(b"1")
                    except OSError:
                        pass
                    break
                if time.monotonic() >= deadline:
                    break
                time.sleep(POLL_SECS)
    for process in workers.values():
        process.terminate()
    for process in workers.values():
        process.wait()
    return 0


with socket.socket(socket.AF_UNIX) as channel:
    if len(sys.argv) == 1:
        channel.settimeout(RELOAD_SECS)
        channel.connect(ADDRESS)
        sys.exit(0 if channel.recv(1) == b"1" else 1)
    sys.exit(watch(channel, sys.argv[1:]))
