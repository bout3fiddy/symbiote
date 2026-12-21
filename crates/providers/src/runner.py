import ast
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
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
OUTPUT_BYTES_MAX = 12 * 1024
SETUP_SECS = 240
CHECK_SECS = 360
PROBE_SECS = 120
RECIPE = config["recipe"]


def command(args, seconds):
    return subprocess.run(
        args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, timeout=seconds
    ).returncode == 0


def prepend(directory):
    os.environ["PATH"] = str(directory) + os.pathsep + os.environ["PATH"]


def provision(runtime, work):
    program = {"rust": "cargo"}.get(runtime, runtime)
    if shutil.which(program):
        if runtime != "node" or command(["node", "-e",
                "const [a,b]=process.versions.node.split('.').map(Number);process.exit(+(a<22||a===22&&b<18))"], 10):
            return
    if os.environ.get("SYMBIOTE_OFFLINE") == "1":
        raise RuntimeError(program)
    url, digest = ARCHIVES[runtime]
    with urllib.request.urlopen(url, timeout=60) as response:
        body = response.read(DOWNLOAD_BYTES_MAX)
    if hashlib.sha256(body).hexdigest() != digest:
        raise ValueError("unexpected toolchain archive")
    if runtime == "bun":
        path = work / "bun"
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            path.write_bytes(archive.read("bun-linux-x64/bun"))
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
        if not command(["tar", "-xf", str(path), "--strip-components=1", "-C", str(work)], SETUP_SECS):
            raise RuntimeError("archive")
        prepend(work if runtime == "zig" else work / "bin")


def prepare(work):
    runtime = RECIPE["runtime"]
    if runtime in ARCHIVES:
        provision(runtime, work)
    if runtime == "python" and RECIPE["setup"]:
        if RECIPE["setup"][0][0] == "uv":
            if not shutil.which("uv"):
                if not command(["python3", "-m", "pip", "install", "--target", str(work), "uv"], SETUP_SECS):
                    raise RuntimeError("uv")
                prepend(work / "bin")
            prepend(Path.cwd() / ".venv/bin")
        else:
            if not command(["python3", "-m", "venv", str(work / "venv")], SETUP_SECS):
                raise RuntimeError("venv")
            prepend(work / "venv/bin")
    for args in RECIPE["setup"]:
        if not command(args, SETUP_SECS):
            raise RuntimeError("setup")
    if runtime == "python":
        os.environ["PYTHONPATH"] = os.pathsep.join(map(str, [Path.cwd(), Path.cwd() / "src"]))
        os.environ.pop("PYTHONOPTIMIZE", None)


def replay():
    with tempfile.TemporaryFile() as output:
        run = subprocess.run(
            RECIPE["probe_command"], stdin=subprocess.DEVNULL,
            stdout=output, stderr=subprocess.STDOUT, timeout=PROBE_SECS
        )
        output.seek(0)
        data = output.read(OUTPUT_BYTES_MAX + 1)
        if len(data) > OUTPUT_BYTES_MAX:
            data = b""
        return {"code": run.returncode, "output": data.decode("utf-8", "replace")}


def probe_runs(target, before):
    path = Path(RECIPE["probe_path"])
    text = config["probe"]
    if RECIPE["runtime"] == "python":
        try:
            tree = ast.parse(text)
        except SyntaxError:
            tree = None
        if not tree or not tree.body or not isinstance(tree.body[-1], ast.Assert):
            return [{"code": 2, "output": ""}] * config["replays"]
        text += '\nprint("SYMBIOTE_PASS")\n'
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as file:
        file.write(text)
    probes = []
    for _ in range(config["replays"]):
        probes.append(replay())
        if path.read_bytes() != text.encode() or target.read_bytes() != before:
            raise ValueError("replay changed input")
    return probes


def main():
    Path(__file__).unlink()
    os.environ["NO_COLOR"] = "1"
    os.environ.pop("FORCE_COLOR", None)
    target = Path(config["target"])
    before = target.read_bytes()
    if hashlib.sha256(before).hexdigest() != config["sha256"]:
        raise ValueError("unexpected source")
    with tempfile.TemporaryDirectory() as work:
        if not command(["git", "init", "-q"], SETUP_SECS):
            raise RuntimeError("git init")
        if not command(["git", "add", "-f", "."], SETUP_SECS):
            raise RuntimeError("git add")
        prepare(Path(work))
        checks = not config["suite"] or all(command(args, CHECK_SECS) for args in RECIPE["checks"])
        if target.read_bytes() != before:
            raise ValueError("source changed")
        probes = probe_runs(target, before) if config["probe"] is not None else []
    print("SYMBIOTE_RESULT=" + json.dumps({"checks": checks, "probes": probes}))


main()
