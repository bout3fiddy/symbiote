import ast
import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import urllib.request
import zipfile

ARCHIVES = {
    "bun": (
        "https://github.com/oven-sh/bun/releases/download/bun-v1.3.5/bun-linux-x64.zip",
        "7051d86a924aefea3e0b96213b5fd8f79c0793f9cae6534233e627e5c3db4669",
    ),
    "go": (
        "https://go.dev/dl/go1.27.5.linux-amd64.tar.gz",
        "174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91",
    ),
    "zig": (
        "https://ziglang.org/download/0.15.2/zig-x86_64-linux-0.15.2.tar.xz",
        "02aa270f183da276e5b5920b1dac44a63f1a49e55050ebde3aecc9eb82f93239",
    ),
    "node": (
        "https://nodejs.org/dist/v24.24.0/node-v24.24.0-linux-x64.tar.xz",
        "e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17",
    ),
    "rust": (
        "https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init",
        "dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13",
    ),
}
DOWNLOAD_BYTES_MAX = 128 * 1024 * 1024
EXECUTABLE_BYTES_MAX = 256 * 1024 * 1024
PATCHED_SOURCE_BYTES_MAX = 1024 * 1024
DOWNLOAD_TIMEOUT_SECS = 60
NEIGHBORS_MAX = 6
MUTANTS_MAX = 3
OUTPUT_BYTES_MAX = 12 * 1024
DIAGNOSTIC_BYTES_MAX = 16 * 1024
DIAGNOSTIC_HEAD_BYTES = 4 * 1024
DIAGNOSTIC_SIGNALS_BYTES = 4 * 1024
DIAGNOSTIC_TAIL_BYTES = 7 * 1024
SCAN_BYTES_MAX = 4 * 1024 * 1024
FAILED_TESTS_MAX = 32
FAILED_FIELD_BYTES_MAX = 256
SETUP_SECS = 240
CHECK_SECS = 720
PROBE_SECS = 120
RECIPE = config["recipe"]


def command(args, seconds):
    return subprocess.run(
        args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, timeout=seconds
    ).returncode == 0


TIMINGS = []
FAILURES = []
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


def diagnostic_excerpt(log):
    size = log.seek(0, os.SEEK_END)
    if size == 0:
        return None
    if size <= DIAGNOSTIC_BYTES_MAX:
        log.seek(0)
        return clip_bytes(log.read(size).decode("utf-8", "replace"), DIAGNOSTIC_BYTES_MAX)
    log.seek(0)
    head = log.read(DIAGNOSTIC_HEAD_BYTES).decode("utf-8", "replace")
    signals = []
    signal_bytes = 0
    last_signal = None
    for start, end in scan_ranges(size):
        log.seek(start)
        if start > 0:
            log.readline(OUTPUT_BYTES_MAX)
        while log.tell() < end and signal_bytes < DIAGNOSTIC_SIGNALS_BYTES:
            raw = log.readline(OUTPUT_BYTES_MAX)
            if not raw:
                break
            if not raw.endswith(b"\n") and len(raw) == OUTPUT_BYTES_MAX:
                while raw and not raw.endswith(b"\n"):
                    raw = log.readline(OUTPUT_BYTES_MAX)
                continue
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            trimmed = line.lstrip()
            if trimmed in ("Error:", "error:"):
                continue
            if (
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
                    )
                )
                or "error TS" in line
                or "error[E" in line
                or " ... FAILED" in line
            ):
                item = clip_bytes(line, 320)
                if item == last_signal:
                    continue
                last_signal = item
                cost = len(item.encode("utf-8")) + 1
                if signal_bytes + cost > DIAGNOSTIC_SIGNALS_BYTES:
                    break
                signals.append(item)
                signal_bytes += cost
    log.seek(max(0, size - DIAGNOSTIC_TAIL_BYTES))
    tail = log.read(DIAGNOSTIC_TAIL_BYTES).decode("utf-8", "replace")
    parts = [head]
    if signals:
        parts.append("...[failures]...\n" + "\n".join(signals))
    parts.append("...[tail]...\n" + tail)
    return clip_bytes("\n".join(parts), DIAGNOSTIC_BYTES_MAX)


def extract_failures(log, runtime):
    found = []
    seen = set()

    def add(first, second):
        a = clean_field(first)
        b = clean_field(second)
        if a and b and (a, b) not in seen and len(found) < FAILED_TESTS_MAX:
            seen.add((a, b))
            found.append([a, b])

    size = log.seek(0, os.SEEK_END)
    for start, end in scan_ranges(size):
        log.seek(start)
        if start > 0:
            log.readline(OUTPUT_BYTES_MAX)
        path = None
        summary = False
        while log.tell() < end and len(found) < FAILED_TESTS_MAX:
            raw = log.readline(OUTPUT_BYTES_MAX)
            if not raw:
                break
            if not raw.endswith(b"\n") and len(raw) == OUTPUT_BYTES_MAX:
                while raw and not raw.endswith(b"\n"):
                    raw = log.readline(OUTPUT_BYTES_MAX)
                continue
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            if runtime == "bun":
                if re.fullmatch(r"\d+ tests? (failed|skipped):", line):
                    summary = True
                elif re.fullmatch(r"[^:\s]+\.(?:test|spec)\.[cm]?[jt]sx?:", line):
                    path = line[:-1].removeprefix("./")
                    summary = False
                elif not summary and line.startswith("(fail) "):
                    title = re.sub(r" \[[\d.]+ms\]$", "", line[7:])
                    add(path or "bun:test", title)
            elif runtime == "node":
                if match := re.match(r"^\s*not ok \d+ - (.+)$", line):
                    add("node:test", match[1])
            elif runtime == "python":
                if match := re.match(r"^FAILED ([^\s:]+)::(.+?)(?: - .*)?$", line):
                    add(match[1], match[2])
            elif runtime == "rust":
                if match := re.match(r"^test (\S+) \.\.\. FAILED$", line):
                    add("cargo", match[1])
            elif runtime == "go":
                if match := re.match(r"^--- FAIL: (\S+)", line):
                    add("go", match[1])
            elif runtime == "zig":
                if match := re.match(r"^\d+/\d+ ([^.]+\.[^.]+\.[^.\s]+)\.\.\.FAIL", line):
                    add("zig", match[1])
    return found


def measured(phase, index, function):
    start = time.monotonic_ns()
    try:
        result = function()
        code = result["code"] if isinstance(result, dict) else result
    except subprocess.TimeoutExpired:
        code = 124
        result = {"code": code, "output": ""} if phase == "probe" else code
    except OSError:
        code = 127
        result = {"code": code, "output": ""} if phase == "probe" else code
    TIMINGS.append({"phase": phase, "index": index, "code": code,
                    "duration_ms": (time.monotonic_ns() - start) // 1_000_000})
    return result


def bun_case(log, code, wanted=None):
    log.seek(0)
    path = assertion = failure = wanted_result = None
    summary = False
    counts = {}
    found = 0
    while raw := log.readline(OUTPUT_BYTES_MAX):
        if not raw.endswith(b"\n") and len(raw) == OUTPUT_BYTES_MAX:
            while raw and not raw.endswith(b"\n"):
                raw = log.readline(OUTPUT_BYTES_MAX)
            continue
        line = raw.decode("utf-8", "replace").rstrip()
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
            is_fail = line.startswith("(fail) ")
            if wanted:
                if wanted == [path, title]:
                    found += 1
                    if is_fail:
                        wanted_result = [path, title, assertion] if assertion else None
                    else:
                        wanted_result = "passed"
            elif is_fail:
                if not failure and path and assertion and title and len(title) <= 160:
                    failure = [path, title, assertion]
            assertion = None
        elif match := re.fullmatch(r"\s*(\d+) (pass|fail|error|errors)", line):
            kind = match[2]
            if kind in counts or kind.startswith("error") and int(match[1]):
                return None
            counts[kind] = int(match[1])
    if wanted:
        return wanted_result if found == 1 else None
    if code == 0 and not failure and counts.get("fail") == 0 and counts.get("pass", 0):
        return "passed"
    if code == 1 and failure and "pass" in counts:
        return failure
    return None


def group(phase, commands, timeout):
    for index, args in enumerate(commands):
        def run():
            with tempfile.TemporaryFile() as log:
                try:
                    code = subprocess.run(
                        args,
                        stdin=subprocess.DEVNULL,
                        stdout=log,
                        stderr=subprocess.STDOUT,
                        timeout=timeout,
                    ).returncode
                except subprocess.TimeoutExpired:
                    code = 124
                if code != 0:
                    if (
                        phase == "check"
                        and RECIPE["runtime"] == "bun"
                        and args in (["bun", "test"], ["bun", "run", "test"])
                        and code == 1
                        and (failure := bun_case(log, code))
                    ):
                        FAILURES.append(failure[:2])
                    if not CHECK_DIAGNOSTIC:
                        note = diagnostic_excerpt(log)
                        if not note and code == 124:
                            note = f"{phase}[{index}] timed out after {timeout}s"
                        if note:
                            CHECK_DIAGNOSTIC.append(note)
                    extracted = extract_failures(log, RECIPE["runtime"])
                    for item in extracted:
                        if item not in FAILED_TESTS and len(FAILED_TESTS) < FAILED_TESTS_MAX:
                            FAILED_TESTS.append(item)
                    if (
                        phase == "check"
                        and index + 1 == len(commands)
                        and code not in (124, 127)
                        and extracted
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


def provision(runtime, work):
    program = {"rust": "cargo"}.get(runtime, runtime)
    if shutil.which(program):
        version = (
            "const [a,b]=process.versions.node.split('.').map(Number);"
            "process.exit(+(a<22||a===22&&b<18))"
        )
        if runtime != "node" or command(["node", "-e", version], 10):
            return
    if os.environ.get("SYMBIOTE_OFFLINE") == "1":
        raise RuntimeError(program)
    url, digest = ARCHIVES[runtime]
    with urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECS) as response:
        body = read_bounded(response, DOWNLOAD_BYTES_MAX)
    if hashlib.sha256(body).hexdigest() != digest:
        raise ValueError("unexpected toolchain archive")
    if runtime == "bun":
        path = work / "bun"
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            with archive.open("bun-linux-x64/bun") as executable:
                path.write_bytes(read_bounded(executable, EXECUTABLE_BYTES_MAX))
        path.chmod(0o700)
        prepend(work)
    elif runtime == "rust":
        path = work / "rustup-init"
        path.write_bytes(body)
        path.chmod(0o700)
        if not command([str(path), "-y", "--profile", "minimal", "--no-modify-path"], SETUP_SECS):
            raise RuntimeError("rustup")
        prepend(Path.home() / ".cargo/bin")
    else:
        path = work / "archive"
        path.write_bytes(body)
        args = ["tar", "-xf", str(path), "--strip-components=1", "-C", str(work)]
        if not command(args, SETUP_SECS):
            raise RuntimeError("archive")
        prepend(work if runtime == "zig" else work / "bin")


def prepare(work):
    runtime = RECIPE["runtime"]
    if runtime in ARCHIVES:
        provision(runtime, work)
    if runtime == "python" and RECIPE["setup"]:
        if RECIPE["setup"][0][0] == "uv":
            if not shutil.which("uv"):
                args = ["python3", "-m", "pip", "install", "--target", str(work), "uv"]
                if not command(args, SETUP_SECS):
                    raise RuntimeError("uv")
                prepend(work / "bin")
            prepend(Path.cwd() / ".venv/bin")
        else:
            if not command(["python3", "-m", "venv", str(work / "venv")], SETUP_SECS):
                raise RuntimeError("venv")
            prepend(work / "venv/bin")
    if not group("setup", RECIPE["setup"], SETUP_SECS):
        return False
    if runtime == "python":
        os.environ["PYTHONPATH"] = os.pathsep.join(map(str, [Path.cwd(), Path.cwd() / "src"]))
        os.environ.pop("PYTHONOPTIMIZE", None)
    return True


def bun_summary(output):
    import re
    output.seek(0)
    summary = bytearray()
    while line := output.readline(OUTPUT_BYTES_MAX + 1):
        keep = line.startswith((b"error: ", b"(fail) ", b"Unhandled "))
        if keep or re.fullmatch(rb"\s*\d+ (?:pass|fail|expect\(\) calls?)\s*", line):
            if len(summary) + len(line) > OUTPUT_BYTES_MAX:
                return b""
            summary.extend(line)
        while line and not line.endswith(b"\n"):
            line = output.readline(OUTPUT_BYTES_MAX + 1)
    return bytes(summary)


def replay_existing(case):
    runtime = RECIPE["runtime"]
    path, title = case[0], case[1]
    if runtime == "bun":
        with tempfile.TemporaryFile() as log:
            code = subprocess.run(
                ["bun", "test", "./" + path],
                stdout=log,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                timeout=PROBE_SECS,
            ).returncode
            result = bun_case(log, code, case)
            if result == "passed":
                return {"code": 0, "output": "passed"}
            if isinstance(result, list):
                return {"code": 1, "output": result[2]}
            return {"code": 2, "output": ""}
    if runtime == "node":
        args = ["node", "--test", "--test-reporter=tap", "./" + path]
    elif runtime == "python":
        args = ["python3", "-m", "pytest", "-q", "./" + path, "-k", title]
    elif runtime == "go":
        pkg = "./" + path.rsplit("/", 1)[0] if "/" in path else "."
        args = ["go", "test", "-count=1", "-v", "-run", "^" + re.escape(title) + "$", pkg]
    elif runtime == "rust":
        args = ["cargo", "test", "--quiet", title, "--", "--exact"]
    elif runtime == "zig":
        args = ["zig", "test", "./" + path, "--test-filter", title]
    else:
        return {"code": 2, "output": ""}
    with tempfile.TemporaryFile() as log:
        code = subprocess.run(
            args,
            stdout=log,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            timeout=PROBE_SECS,
        ).returncode
        log.seek(0)
        text = log.read(OUTPUT_BYTES_MAX).decode("utf-8", "replace")
    return existing_verdict(runtime, title, code, text)


def existing_verdict(runtime, title, code, text):
    lines = text.splitlines()
    if runtime == "node":
        if any(re.match(r"^\s*ok \d+ - " + re.escape(title) + r"$", l) for l in lines):
            return {"code": 0, "output": "passed"}
        if any(re.match(r"^\s*not ok \d+ - " + re.escape(title) + r"$", l) for l in lines):
            detail = next(
                (line.strip() for line in lines if "AssertionError" in line
                 or "ERR_ASSERTION" in line),
                title,
            )
            return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}
    elif runtime == "python":
        if code == 0 and re.search(r"\b1 passed\b", text):
            return {"code": 0, "output": "passed"}
        if code == 1 and "AssertionError" in text:
            detail = next((l.strip() for l in lines if "AssertionError" in l), title)
            return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}
    elif runtime == "go":
        if code == 0 and any(f"--- PASS: {title} " in l for l in lines):
            return {"code": 0, "output": "passed"}
        if code == 1 and any(f"--- FAIL: {title} " in l for l in lines):
            detail = next((l.strip() for l in lines if "_test.go:" in l), title)
            return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}
    elif runtime == "rust":
        if code == 0 and "1 passed; 0 failed" in text:
            return {"code": 0, "output": "passed"}
        if code == 101 and "0 passed; 1 failed" in text:
            detail = next((l.strip() for l in lines if "assertion" in l or "panicked" in l), title)
            return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}
    elif runtime == "zig":
        if code == 0 and "All 1 tests passed." in text:
            return {"code": 0, "output": "passed"}
        if code == 1 and "1 failed." in text:
            detail = next((l.strip() for l in lines if "expected" in l or "FAIL" in l), title)
            return {"code": 1, "output": clip_bytes("AssertionError: " + detail, 1024)}
    return {"code": 2, "output": ""}


def replay(existing=False):
    if existing:
        return replay_existing(config["existing"])
    with tempfile.TemporaryFile() as output:
        run = subprocess.run(
            RECIPE["probe_command"], stdin=subprocess.DEVNULL,
            stdout=output, stderr=subprocess.STDOUT, timeout=PROBE_SECS
        )
        output.seek(0)
        data = output.read(OUTPUT_BYTES_MAX + 1)
        if len(data) > OUTPUT_BYTES_MAX:
            data = bun_summary(output) if RECIPE["runtime"] == "bun" else b""
        return {"code": run.returncode, "output": data.decode("utf-8", "replace")}


def probe_runs(text, count, guard=None):
    if guard is None and config.get("existing"):
        probes = []
        for index in range(count):
            res = measured("probe", index, lambda: replay(True))
            probes.append(res)
            unchanged()
        return probes
    path = Path(RECIPE["probe_path"])
    if RECIPE["runtime"] == "python":
        try:
            tree = ast.parse(text)
        except SyntaxError:
            tree = None
        if not tree or not tree.body or not isinstance(tree.body[-1], ast.Assert):
            return [{"code": 2, "output": ""}] * count
        text += '\nprint("SYMBIOTE_PASS")\n'
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as file:
        file.write(text)
    probes = []
    for index in range(count):
        res = measured("probe" if guard is None else "guard",
                       index if guard is None else guard, replay)
        probes.append(res)
        unchanged()
        if source_bytes(path) != text.encode():
            raise ValueError("replay changed input")
    path.unlink()
    return probes


def seeds(first, count, cmd_template=None, mutant=False):
    import re
    template = cmd_template or ["bun", "run", "simulate", "{start}", "{count}"]

    def trial(start, size, steps):
        args = [
            part.replace("{start}", str(start)).replace("{count}", str(size))
            for part in template
        ]
        with tempfile.TemporaryFile() as output:
            result = subprocess.run(
                args,
                stdout=output,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                env={**os.environ, "SIM_JOBS": str(min(size, 3)), "STEPS": str(steps)},
                timeout=CHECK_SECS,
            )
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
            if result.returncode == 0 and failed is None and passed:
                return None
            if result.returncode and failed is not None and start <= failed < start + size:
                return failed
            if mutant and result.returncode != 0 and failed is None:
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


def run_mutant_probe(text):
    if config.get("existing"):
        return replay(True)
    path = Path(RECIPE["probe_path"])
    if RECIPE["runtime"] == "python":
        text = text + '\nprint("SYMBIOTE_PASS")\n'
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as file:
        file.write(text)
    try:
        return replay(False)
    finally:
        path.unlink(missing_ok=True)


def run_neighbor(path):
    runtime = RECIPE["runtime"]
    if not path or not Path(path).is_file():
        return True
    if runtime == "bun":
        args = ["bun", "test", "./" + path]
    elif runtime == "node":
        args = ["node", "--test", "./" + path]
    elif runtime == "python":
        args = ["python3", "-m", "pytest", "-q", "./" + path]
    elif runtime == "go":
        pkg = "./" + path.rsplit("/", 1)[0] if "/" in path else "."
        args = ["go", "test", "-count=1", pkg]
    elif runtime == "zig":
        args = ["zig", "test", "./" + path]
    else:
        return True
    return group("check", [args], PROBE_SECS)


def run_mutations():
    mutant_total = 0
    mutant_kills = 0
    for item in (config.get("mutants") or [])[:MUTANTS_MAX]:
        mpath = Path(item["path"])
        if not mpath.is_file():
            continue
        saved_bytes = source_bytes(mpath)
        try:
            mpath.write_text(item["contents"], encoding="utf-8")
            res = run_mutant_probe(config["probe"])
            mutant_total += 1
            if res["code"] != 0:
                mutant_kills += 1
        finally:
            mpath.write_bytes(saved_bytes)
    unchanged()
    return mutant_total, mutant_kills


def emit_results(checks, probes, guards, mutant_total, mutant_kills):
    print(
        "SYMBIOTE_RESULT="
        + json.dumps(
            {
                "checks": checks,
                "suite_only_fail": SUITE_ONLY_FAIL[0],
                "mutant_total": mutant_total,
                "mutant_kills": mutant_kills,
                "probes": probes,
                "timings": TIMINGS,
                "guards": guards,
                "failure": FAILURES[0] if FAILURES else None,
                "check_diagnostic": CHECK_DIAGNOSTIC[0] if CHECK_DIAGNOSTIC else None,
                "failed_tests": FAILED_TESTS[:FAILED_TESTS_MAX],
            }
        )
    )


def main():
    Path(__file__).unlink()
    os.environ["NO_COLOR"] = "1"
    os.environ.pop("FORCE_COLOR", None)
    if "seeds" in config:
        with tempfile.TemporaryDirectory() as work:
            if not prepare(Path(work)):
                raise ValueError("simulator setup failed")
            print(
                "SEEDS="
                + json.dumps(
                    seeds(
                        *config["seeds"],
                        config.get("seeds_command"),
                        bool(config.get("seeds_mutant")),
                    )
                )
            )
        return
    unchanged()
    with tempfile.TemporaryDirectory() as work:
        if not command(["git", "init", "-q"], SETUP_SECS):
            raise RuntimeError("git init")
        if not command(["git", "add", "-f", "."], SETUP_SECS):
            raise RuntimeError("git add")
        ready = prepare(Path(work))
        guards_only = bool(config.get("guards_only"))
        quick = bool(config.get("quick_check"))
        run_suite = bool(config["suite"]) and not guards_only and not quick
        probes = []
        probe_passed = True
        if config["probe"] is not None:
            probes = (
                probe_runs(config["probe"], config["replays"])
                if ready
                else [{"code": 2, "output": ""}] * config["replays"]
            )
            probe_passed = all(p["code"] == 0 for p in probes)
        if quick:
            fast_cmds = RECIPE["checks"][:1] if len(RECIPE["checks"]) > 1 else []
            checks = ready and probe_passed and (
                not fast_cmds or group("check", fast_cmds, PROBE_SECS)
            )
            if checks:
                neighbors = config.get("neighbor_paths") or (
                    [config["neighbor_path"]] if config.get("neighbor_path") else []
                )
                for npath in neighbors[:NEIGHBORS_MAX]:
                    if not run_neighbor(npath):
                        checks = False
                        break
        elif run_suite and config["probe"] is not None and not probe_passed:
            checks = False
        else:
            checks = ready and (not run_suite or group("check", RECIPE["checks"], CHECK_SECS))
        unchanged()
        mutant_total = 0
        mutant_kills = 0
        if quick and checks and probe_passed and config.get("probe") is not None:
            mutant_total, mutant_kills = run_mutations()
        guards = []
        if ready and (guards_only or (run_suite and (checks or SUITE_ONLY_FAIL[0]))):
            for index, text in enumerate(config["guards"]):
                guards.extend(probe_runs(text, 1, index))
    emit_results(checks, probes, guards, mutant_total, mutant_kills)


main()
