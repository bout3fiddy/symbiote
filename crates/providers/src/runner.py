import ast
from contextlib import contextmanager, suppress
import ctypes
import errno
import hashlib
from itertools import islice
import os
from pathlib import Path
import re
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time

PATCHED_SOURCE_BYTES_MAX = 4 * 1024 * 1024
OUTPUT_BYTES_MAX = 12 * 1024
DIAGNOSTIC_BYTES_MAX = 16 * 1024
DIAGNOSTIC_HEAD_BYTES = 4 * 1024
DIAGNOSTIC_SIGNALS_BYTES = 4 * 1024
DIAGNOSTIC_TAIL_BYTES = 7 * 1024
DIAGNOSTIC_MARKS_BYTES = 64
SCAN_BYTES_MAX = 4 * 1024 * 1024
FAILED_TESTS_MAX = 128
PROBE_FAULTS_MAX = 12
FAILED_FIELD_BYTES_MAX = 256
SETUP_SECS = 240
DEADLINE = time.monotonic() + CHECK_SECS
STOPPED = {"code": 2, "timed_out": True, "output": f"The test did not end in {PROBE_SECS} s."}
SPARE_BYTES = 512 * 1024 * 1024
FILE_BYTES_MAX = 4 * 1024 * 1024 * 1024
SANDBOX_ENTRIES_MAX = 4096
SET_CHILD_SUBREAPER = 36
LEFT_ROUNDS_MAX = 100
KILLED = (-9, 137)
SIGNAL_CODES_MIN = 128
BUSY = (errno.EAGAIN, errno.ENOMEM, errno.EMFILE, errno.ENFILE)
FAULT = 75
RECIPE = config["recipe"]
TEST_FAILED = {
    "go": r"\s*--- FAIL: (\S+) .*",
    "node": r"\s*not ok \d+ - (.+)|\s*✖ (.+) \([\d.]+ms\)|\s*FAIL +(.+?)(?: \([\d.]+ m?s\))?"
    r"|\s+● (?!Console$)(.+)|\s+\d+\) (.+?):?",
    "python": r"(?:FAILED|ERROR) ([^\s:]+)::(.+?(?:\[.*?\])?)(?: - .*)?",
    "rust": r"(?:test )?(.+?)(?: \(line \d+\))? (?:\.\.\.|---) FAILED",
    "zig": r"\d+/\d+ (.+?)\.\.\.(?!OK$|SKIP$).*|error: (?:while executing test )?'(.+?)'"
    r"(?:, the following command terminated| failed:| leaked:| logged errors:).*",
}
SUITE_FAILED = {
    "bun": r" (\d+ errors?)",
    "go": r"FAIL\t(\S+(?: \[.+\])?)(?:\t[\d.]+s)?",
    "node": r"\s+Errors +(\d+ errors?)",
    "python": r"ERROR ([^\s:]+)(?: - .*)?",
    "rust": r"error: (?:doc)?test failed, to rerun pass `(.+)`"
    r"|\s+process didn't exit successfully: .+ \((.+)\)",
    "zig": r"error: the following command (.+?):?|(\d+ tests leaked memory)\.",
}
SUITE_ENDED = {
    "bun": r"Ran \d+ tests? across \d+ files?\..*",
    "go": r"FAIL",
    "node": r"[ℹ#] fail \d+|\s+Test Files .*\d+ failed.*|Test Suites: .*\d+ failed.*"
    r"|\s+\d+ failing",
    "python": r".*\d+ (?:failed|errors?)\b.* in [\d.]+s.*",
    "rust": r"error: \d+ targets? failed:",
    "zig": r"Build Summary: .*|\d+ passed; \d+ skipped; \d+ failed\.",
}


def fault(name, what=""):
    print(clip_bytes(" ".join(f"SYMBIOTE_FAULT={name} {what}".split()), FAILED_FIELD_BYTES_MAX))
    raise SystemExit(FAULT)


def launch(args, seconds, log, env, probe):
    opts = dict(stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, env=env)
    if not probe or sys.platform != "darwin":
        return subprocess.run(args, timeout=seconds, **opts).returncode
    with subprocess.Popen(args, start_new_session=True, **opts) as child:
        try:
            return child.wait(timeout=seconds)
        finally:
            with suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)


def ended(args, seconds, log=subprocess.DEVNULL, env=None, *, probe=False):
    seconds = min(seconds, DEADLINE - time.monotonic())
    if seconds <= 0:
        fault("timed_out")
    try:
        code = launch(args, seconds, log, env, probe)
    except subprocess.TimeoutExpired:
        code = None
    except OSError as error:
        fault("busy" if error.errno in BUSY else "not_started")
    if code in KILLED:
        fault("killed")
    if code != 0 and shutil.disk_usage(Path.cwd()).free < SPARE_BYTES:
        fault("disk_full")
    if code is None and not (probe and seconds == PROBE_SECS and time.monotonic() < DEADLINE):
        fault("timed_out", f"after {seconds:.0f} s: {' '.join(map(str, args[:3]))}")
    return code


def command(args, seconds):
    return ended(args, seconds) == 0


TIMINGS = []
CHECK_DIAGNOSTIC = []
FAILED_TESTS = []
SUITE_ONLY_FAIL = [False]


def clip_bytes(text, limit):
    raw = text.encode("utf-8", "replace")
    if len(raw) <= limit:
        return text
    return raw[:limit].decode("utf-8", "ignore")


def clean_field(value):
    text = "".join(ch for ch in value.strip() if not (ord(ch) < 32 or ord(ch) == 127))
    return clip_bytes(text, FAILED_FIELD_BYTES_MAX)


def scan_ranges(size):
    if size <= SCAN_BYTES_MAX:
        return [(0, size)]
    half = SCAN_BYTES_MAX // 2
    return [(0, half), (size - half, size)]


def is_signal(line):
    trimmed = line.lstrip()
    return (
        trimmed.startswith(
            (
                "(fail) ",
                "AssertionError:",
                "error:",
                "Error:",
                "FAIL ",
                "FAILED ",
                "--- FAIL:",
                "Expected:",
                "Received:",
                "actual:",
                "expected:",
                "not ok ",
                "assertion `",
                "left: ",
                "right: ",
            )
        )
        or "error TS" in line
        or "error[E" in line
        or " panicked at " in line
        or re.fullmatch(TEST_FAILED.get(RECIPE["runtime"], "(?!)"), line)
    )


def log_lines(log, start=0, end=None, more=lambda: True):
    log.seek(start)
    if start > 0:
        log.readline(OUTPUT_BYTES_MAX)
    while (end is None or log.tell() < end) and more():
        raw = log.readline(OUTPUT_BYTES_MAX)
        if not raw:
            break
        if not raw.endswith(b"\n") and len(raw) == OUTPUT_BYTES_MAX:
            while raw and not raw.endswith(b"\n"):
                raw = log.readline(OUTPUT_BYTES_MAX)
            continue
        yield raw.decode("utf-8", "replace")


def diagnostic_excerpt(log):
    size = log.seek(0, os.SEEK_END)
    if size == 0:
        return None
    is_whole = size <= DIAGNOSTIC_BYTES_MAX
    log.seek(0)
    head = log.read(size if is_whole else DIAGNOSTIC_HEAD_BYTES).decode("utf-8", "replace")
    spare = DIAGNOSTIC_BYTES_MAX - len(head.encode("utf-8")) - DIAGNOSTIC_MARKS_BYTES
    room = min(DIAGNOSTIC_SIGNALS_BYTES, spare)
    signals = []
    signal_bytes = 0
    last_signal = None
    is_panic = False
    for start, end in scan_ranges(size):
        for raw in log_lines(log, start, end, lambda: signal_bytes < room):
            line = raw.rstrip("\r\n")
            if line.lstrip() in ("Error:", "error:"):
                continue
            if is_panic or is_signal(line):
                is_panic = " panicked at " in line
                item = clip_bytes(line, 320)
                if item == last_signal:
                    continue
                last_signal = item
                cost = len(item.encode("utf-8")) + 1
                if signal_bytes + cost > room:
                    break
                signals.append(item)
                signal_bytes += cost
    parts = ["[failures]\n" + "\n".join(signals)] if signals else []
    if not is_whole:
        log.seek(max(0, size - DIAGNOSTIC_TAIL_BYTES))
        tail = log.read(DIAGNOSTIC_TAIL_BYTES).decode("utf-8", "replace")
        parts.append("...[tail]...\n" + tail)
    parts.append("...[head]...\n" + head if parts else head)
    return clip_bytes("\n".join(parts), DIAGNOSTIC_BYTES_MAX)


def extract_failures(log, runtime, code):
    signals = []
    names = []
    suites = []
    seen = {}
    has_ended = False

    def add(items, first, second):
        count = seen[first, second] = seen.get((first, second), 0) + 1
        item = [clean_field(first), clean_field(second if count == 1 else f"#{count} {second}")]
        if all(item) and len(items) < FAILED_TESTS_MAX:
            items.append(item)

    size = log.seek(0, os.SEEK_END)
    for start, end in scan_ranges(size):
        path = None
        summary = False
        for raw in log_lines(log, start, end, lambda: len(names) < FAILED_TESTS_MAX):
            line = raw.rstrip("\r\n")
            line = re.sub(r"\x1b\[[\d;]*m", "", line)
            if runtime != "bun" and len(signals) < FAILED_TESTS_MAX and re.match(
                r"(?i)(?:fail(?:ed|ure)?|error)[: ]+\S|.+?:\s*failed\b", line.strip()
            ):
                label = re.sub(r"\s+in [\d.]+\s*(?:ms|s|seconds?)$", "", line.strip())
                add(signals, f"exit {code}", label)
            if runtime not in SUITE_FAILED:
                continue
            has_ended = has_ended or bool(re.fullmatch(SUITE_ENDED[runtime], line))
            if match := re.fullmatch(SUITE_FAILED[runtime], line):
                add(suites, runtime, match[match.lastindex])
            elif runtime != "bun":
                if match := re.fullmatch(TEST_FAILED[runtime], line):
                    add(names, *[runtime, *filter(None, match.groups())][-2:])
            elif re.fullmatch(r"\d+ tests? (failed|skipped):", line):
                summary = True
            elif re.fullmatch(r"[^:\s]+\.(?:test|spec)\.[cm]?[jt]sx?:", line):
                path = line[:-1].removeprefix("./")
                summary = False
            elif not summary and line.startswith("(fail) "):
                title = re.sub(r" \[[\d.]+ms\]$", "", line[7:])
                add(names, path or "bun:test", title)
    if not names:
        complete = size <= SCAN_BYTES_MAX and len(signals) < FAILED_TESTS_MAX
        return signals if complete else [], False
    found = names + suites
    return found[:FAILED_TESTS_MAX], has_ended and len(found) < FAILED_TESTS_MAX


def measured(phase, index, function):
    start = time.monotonic_ns()
    result = function()
    code = result["code"] if isinstance(result, dict) else result
    TIMINGS.append({"phase": phase, "index": index, "code": code,
                    "duration_ms": (time.monotonic_ns() - start) // 1_000_000})
    return result


def bun_case(log, wanted):
    path = assertion = result = None
    summary = False
    kinds = set()
    found = 0
    for raw in log_lines(log):
        line = raw.rstrip()
        if line.startswith(("Unhandled error", "Unhandled rejection")):
            return None
        if re.fullmatch(r"\d+ tests? (failed|skipped):", line):
            summary = True
        elif re.fullmatch(r"[^:\s]+\.(?:test|spec)\.[cm]?[jt]sx?:", line):
            path, assertion = line[:-1].removeprefix("./"), None
            summary = False
        elif line.startswith(("AssertionError:", "error: expect(")):
            assertion = line[:240]
        elif assertion and line.strip().startswith(
            ("Expected:", "Received:", "actual:", "expected:", "operator:")
        ):
            assertion = (assertion + "\n" + line.strip())[:1024]
        elif not summary and line.startswith(("(fail) ", "(pass) ")):
            title = re.sub(r" \[[\d.]+ms\]$", "", line[7:])
            if wanted == [path, title]:
                found += 1
                result = assertion if line.startswith("(fail) ") else "passed"
            assertion = None
        elif match := re.fullmatch(r"\s*(\d+) (pass|fail|error|errors)", line):
            kind = match[2]
            if kind in kinds or kind.startswith("error") and int(match[1]):
                return None
            kinds.add(kind)
    return result if found == 1 else None


def group(phase, commands, timeout):
    for index, args in enumerate(commands):
        def run():
            with tempfile.TemporaryFile() as log:
                code = ended(args, timeout, log)
                if code != 0:
                    if not CHECK_DIAGNOSTIC and (note := diagnostic_excerpt(log)):
                        CHECK_DIAGNOSTIC.append(note)
                    extracted, is_clear = extract_failures(log, RECIPE["runtime"], code)
                    if not extracted and RECIPE["runtime"] == "bun":
                        extracted, is_clear = extract_failures(log, "node", code)
                    for item in extracted:
                        if item not in FAILED_TESTS and len(FAILED_TESTS) < FAILED_TESTS_MAX:
                            FAILED_TESTS.append(item)
                    if (
                        phase == "check"
                        and index + 1 == len(commands)
                        and code > 0
                        and is_clear
                    ):
                        SUITE_ONLY_FAIL[0] = True
                return code
        if measured(phase, index, run) != 0:
            return False
    return True


def read_bounded(stream, limit):
    data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError("input exceeds byte limit")
    return data


def source_bytes(path):
    if not path.is_file() or path.stat().st_size > PATCHED_SOURCE_BYTES_MAX:
        raise ValueError("invalid or oversized source")
    with path.open("rb") as source:
        return read_bounded(source, PATCHED_SOURCE_BYTES_MAX)


def unchanged():
    for path, digest in config["expected"].items():
        if hashlib.sha256(source_bytes(Path(path))).hexdigest() != digest:
            raise ValueError("unexpected source")


def prepend(directory):
    os.environ["PATH"] = str(directory) + os.pathsep + os.environ["PATH"]


def prepare():
    if RECIPE["runtime"] == "python" and RECIPE["setup"]:
        venv = Path.home() / "venv"
        if RECIPE["setup"][0][0] == "uv":
            venv = Path.cwd() / ".venv"
        elif not command(["python3", "-m", "venv", str(venv)], SETUP_SECS):
            raise RuntimeError("venv")
        prepend(venv / "bin")
    if not group("setup", RECIPE["setup"], SETUP_SECS):
        raise SystemExit(CHECK_DIAGNOSTIC[0] if CHECK_DIAGNOSTIC else "setup failed")


def bun_summary(output):
    output.seek(0)
    summary = bytearray()
    while line := output.readline(OUTPUT_BYTES_MAX + 1):
        keep = re.match(rb"\w*[eE]rror: |\(fail\) |Unhandled |Expected: |Received: ", line)
        if keep or re.fullmatch(rb"\s*\d+ (?:pass|fail|expect\(\) calls?)\s*", line):
            if len(summary) + len(line) > OUTPUT_BYTES_MAX:
                return b""
            summary.extend(line)
        while line and not line.endswith(b"\n"):
            line = output.readline(OUTPUT_BYTES_MAX + 1)
    return bytes(summary)


def replay_existing(case, code, log):
    runtime = RECIPE["runtime"]
    title = case["title"]
    if not 0 <= code < SIGNAL_CODES_MIN:
        return {"code": 2, "output": ""}
    if runtime == "bun":
        result = bun_case(log, [case["path"], title])
        code = 2 if result is None else int(result != "passed")
        return {"code": code, "output": result or ""}
    log.seek(0)
    text = log.read(OUTPUT_BYTES_MAX).decode("utf-8", "replace")
    return existing_verdict(runtime, title, code, text)


def existing_verdict(runtime, title, code, text):
    lines = text.splitlines()

    def failure(*markers):
        matches = (line.strip() for line in lines if any(mark in line for mark in markers))
        detail = next(matches, title)
        return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}

    if runtime == "node":
        if any(re.match(r"^\s*ok \d+ - " + re.escape(title) + r"$", l) for l in lines):
            return {"code": 0, "output": "passed"}
        if any(re.match(r"^\s*not ok \d+ - " + re.escape(title) + r"$", l) for l in lines):
            return failure("AssertionError", "ERR_ASSERTION")
    elif runtime == "python":
        if code == 0 and re.search(r"\b1 passed\b", text):
            return {"code": 0, "output": "passed"}
        if code == 1 and "AssertionError" in text:
            return failure("AssertionError")
    elif runtime == "go":
        if code == 0 and any(f"--- PASS: {title} " in l for l in lines):
            return {"code": 0, "output": "passed"}
        if code == 1 and any(f"--- FAIL: {title} " in l for l in lines):
            return failure("_test.go:")
    elif runtime == "rust":
        if code == 0 and "1 passed; 0 failed" in text:
            return {"code": 0, "output": "passed"}
        if code == 101 and "0 passed; 1 failed" in text:
            return failure("assertion", "panicked")
    elif runtime == "zig":
        if code == 0 and "All 1 tests passed." in text:
            return {"code": 0, "output": "passed"}
        if code == 1 and "1 failed." in text:
            return failure("expected", "FAIL")
    return {"code": 2, "output": ""}


def replay(args, case=None):
    with tempfile.TemporaryFile() as output:
        if sys.platform == "darwin":
            code = ended(args, PROBE_SECS, output, probe=True)
        else:
            prctl = ctypes.CDLL(None).prctl
            if prctl(SET_CHILD_SUBREAPER, 1, 0, 0, 0):
                fault("not_started")
            try:
                code = ended(args, PROBE_SECS, output, probe=True)
            finally:
                end_left()
                if prctl(SET_CHILD_SUBREAPER, 0, 0, 0, 0):
                    fault("busy")
        if code is None:
            return STOPPED
        if case is not None:
            return replay_existing(case, code, output)
        output.seek(0)
        data = output.read(OUTPUT_BYTES_MAX + 1)
        if len(data) > OUTPUT_BYTES_MAX:
            data = bun_summary(output) if RECIPE["runtime"] == "bun" else b""
        return {"code": code, "output": data.decode("utf-8", "replace")}


def told_of(path, log):
    log.seek(0)
    place = re.compile(r"[^\s'\"`(),:]*" + re.escape(path.name) + r"(?![\w-]|\.\w)")
    lines = []
    for raw in iter(lambda: log.readline(OUTPUT_BYTES_MAX), b""):
        line = raw.decode("utf-8", "replace").strip()
        names = [name for name in place.findall(line) if name != line]
        named = [re.sub(r"^(\.{0,2}/)*", "/", name) for name in names]
        if any(a.endswith(f"/{path}") or f"/{path}".endswith(a) for a in named):
            lines.append(clip_bytes(line, 320))
        if len(lines) == PROBE_FAULTS_MAX:
            break
    return "\n".join(lines)


def probe_checked(path):
    for index, args in enumerate(RECIPE["probe_checks"]):
        with tempfile.TemporaryFile() as log:
            code = measured("check", index, lambda: ended(args, CHECK_SECS, log))
            if code != 0 and (told := told_of(path, log)):
                CHECK_DIAGNOSTIC.append(" ".join(args) + "\n" + told)
                return


def probe_runs(text, count, guard=None):
    def repeat(run, path=None):
        probes = []
        for index in range(count):
            res = measured("probe" if guard is None else "guard",
                           index if guard is None else guard, run)
            unchanged()
            if path and source_bytes(path) != text.encode():
                raise ValueError("replay changed input")
            probes.append(res)
            if res is STOPPED:
                break
        return probes

    if isinstance(text, dict) and "title" in text:
        return repeat(lambda: replay(text["command"], text))
    if isinstance(text, dict):
        path, args, text = Path(text["path"]), text["command"], text["probe"]
    else:
        path, args = Path(RECIPE["probe_path"]), RECIPE["probe_command"]
    if RECIPE["runtime"] == "python":
        try:
            tree = ast.parse(text)
        except SyntaxError:
            tree = None
        if not tree or not tree.body or not isinstance(tree.body[-1], ast.Assert):
            text = None
        else:
            text += '\nprint("SYMBIOTE_PASS")\n'
    if text is None:
        return [{"code": 2, "output": ""}] * count
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as file:
        file.write(text)
    probes = repeat(lambda: replay(args), path)
    if config["proving"] and all(p["code"] and p is not STOPPED for p in probes):
        probe_checked(path)
    path.unlink(missing_ok=True)
    return probes


def seeds(first, count, template, mutant=False):
    def trial(start, size, steps):
        args = [
            part.replace("{start}", str(start)).replace("{count}", str(size))
            for part in template
        ]
        with tempfile.TemporaryFile() as output:
            env = {**os.environ, "SIM_JOBS": str(min(size, 3)), "STEPS": str(steps)}
            code = ended(args, CHECK_SECS, output, env)
            output.seek(0)
            failed = None
            passed = False
            while line := output.readline(OUTPUT_BYTES_MAX):
                text = line.decode("utf-8", "replace").strip()
                if failed is None and (match := re.match(r"seed (\d+) failed\b", text)):
                    failed = int(match[1])
                if re.fullmatch(rf"all {size} seeds? passed", text):
                    passed = True
                while line and not line.endswith(b"\n"):
                    line = output.readline(OUTPUT_BYTES_MAX)
            if code == 0 and failed is None and passed:
                return None
            if code and failed is not None and start <= failed < start + size:
                return failed
            if mutant and code != 0 and failed is None:
                return "skipped"
            raise ValueError("unconfirmed simulator result")
    failed = trial(first, count, 500)
    if failed == "skipped":
        return {"skipped": True}
    if failed is None:
        return {"passed":count}
    lo, hi = 1, 500
    while lo < hi:
        mid = (lo + hi) // 2
        if trial(failed, 1, mid) == failed:
            hi = mid
        else:
            lo = mid + 1
    if trial(failed, 1, lo) != failed:
        raise ValueError("unrepeatable simulator failure")
    return {"failed": failed, "steps": lo}


def main():
    Path(__file__).unlink()
    resource.setrlimit(resource.RLIMIT_FSIZE, (FILE_BYTES_MAX, FILE_BYTES_MAX))
    os.environ["NO_COLOR"] = "1"
    os.environ.pop("FORCE_COLOR", None)
    if "prepare" in config:
        return prepare()
    if "build" in config:
        os.environ["CARGO_NET_OFFLINE"] = "true"
        for args in config["build"]:
            if not command(args, config["seconds"]):
                raise RuntimeError("build")
        return
    if RECIPE["runtime"] == "python":
        os.environ["PYTHONPATH"] = os.pathsep.join(map(str, [Path.cwd(), Path.cwd() / "src"]))
        os.environ.pop("PYTHONOPTIMIZE", None)
    if "seeds" in config:
        is_mutant = bool(config.get("seeds_mutant"))
        found = seeds(*config["seeds"], config["seeds_command"], is_mutant)
        print("SEEDS=" + json.dumps(found))
        return
    unchanged()
    if not Path(".git").exists():
        if not command(["git", "init", "-q"], SETUP_SECS):
            raise RuntimeError("git init")
        if not command(["git", "add", "-f", "."], SETUP_SECS):
            raise RuntimeError("git add")
    elif not command(["git", "-c", "core.hooksPath=/dev/null", "add", "-A"], SETUP_SECS):
        raise RuntimeError("git add")
    extra = []
    stopped = None
    for nr, case in enumerate(config.get("extra", []), 1):
        with sandbox_copy():
            unchanged()
            probes = probe_runs(case, config["replays"])
        if probes[-1] is STOPPED:
            stopped = nr
            checks, guards = False, []
            break
        extra.append(probes)
        TIMINGS.clear()
    else:
        checks, probes, guards = verify()
    if stopped is not None:
        extra.clear()
    result = {
        "stopped": stopped,
        "checks": checks,
        "suite_only_fail": SUITE_ONLY_FAIL[0],
        "probes": probes,
        "extra": extra,
        "timings": TIMINGS,
        "guards": guards,
        "check_diagnostic": CHECK_DIAGNOSTIC[0] if CHECK_DIAGNOSTIC else None,
        "failed_tests": FAILED_TESTS[:FAILED_TESTS_MAX],
    }
    print("SYMBIOTE_RESULT=" + json.dumps(result))


def children():
    for pid in filter(str.isdigit, os.listdir("/proc")):
        with suppress(FileNotFoundError, ProcessLookupError):
            stat = Path("/proc", pid, "stat").read_bytes()
            if int(stat.rpartition(b")")[2].split()[1]) == os.getpid():
                yield int(pid)


def end_left():
    for _ in range(LEFT_ROUNDS_MAX):
        try:
            os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return
        for pid in list(children()):
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
    fault("busy")


@contextmanager
def sandbox_copy():
    project = Path.cwd()
    home = Path.home()
    tmp = Path(os.environ["SYMBIOTE_TMP"]).resolve(strict=True)
    if project.parent != home or tmp.is_relative_to(home) or home.is_relative_to(tmp):
        raise ValueError("invalid sandbox directories")
    with saved_contents(home), saved_contents(tmp):
        yield
    os.chdir(project)
    assert Path.cwd() == project


@contextmanager
def saved_contents(root):
    def entries():
        with os.scandir(root) as paths:
            found = [Path(p.path) for p in islice(paths, SANDBOX_ENTRIES_MAX + 1)]
        if len(found) > SANDBOX_ENTRIES_MAX:
            raise ValueError("too many sandbox entries")
        return [path for path in found if path != Path(temp)]

    assert root.is_absolute()
    with tempfile.TemporaryDirectory(dir=root, prefix=".saved-") as temp:
        saved, used = Path(temp, "saved"), Path(temp, "used")
        saved.mkdir()
        before, mode = entries(), root.stat().st_mode
        flags = ["-cR", "-p"] if sys.platform == "darwin" else ["-a", "--reflink=auto"]
        copy = ["/bin/cp", *flags, *before, saved]
        if before and not command(copy, SETUP_SECS):
            raise RuntimeError("copy sandbox")
        yield
        used.mkdir()
        for path in entries():
            path.rename(used / path.name)
        for path in before:
            (saved / path.name).rename(path)
        if root.stat().st_mode != mode:
            root.chmod(mode)
        assert set(entries()) == set(before)


def verify():
    probes = []
    if config["probe"] is not None:
        probes = probe_runs(config.get("existing") or config["probe"], config["replays"])
    checks = all(probe["code"] == 0 for probe in probes) or not config["suite"]
    if checks and config["suite"]:
        checks = group("check", RECIPE["checks"], CHECK_SECS)
    unchanged()
    guards = []
    if checks or SUITE_ONLY_FAIL[0]:
        for index, text in enumerate(config["guards"]):
            guards.extend(probe_runs(text, 1, index))
    return checks, probes, guards


main()
