import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import urllib.request
import zipfile

BUN_URL = "https://github.com/oven-sh/bun/releases/download/bun-v1.3.5/bun-linux-x64.zip"
BUN_SHA256 = "7051d86a924aefea3e0b96213b5fd8f79c0793f9cae6534233e627e5c3db4669"
DOWNLOAD_BYTES_MAX = 96 * 1024 * 1024
OUTPUT_BYTES_MAX = 12 * 1024
SETUP_SECS = 240
CHECK_SECS = 360
PROBE_SECS = 45


def runtime(work):
    installed = shutil.which("bun")
    if installed:
        return installed
    with urllib.request.urlopen(BUN_URL, timeout=60) as response:
        body = response.read(DOWNLOAD_BYTES_MAX)
    if hashlib.sha256(body).hexdigest() != BUN_SHA256:
        raise ValueError("unexpected Bun archive")
    path = Path(work) / "bun"
    with zipfile.ZipFile(io.BytesIO(body)) as archive:
        path.write_bytes(archive.read("bun-linux-x64/bun"))
    path.chmod(0o700)
    os.environ["PATH"] = work + os.pathsep + os.environ["PATH"]
    return str(path)


def command(args, seconds):
    return subprocess.run(
        args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, timeout=seconds
    ).returncode == 0


def suite(bun):
    if config["typecheck"] and not command([bun, "run", "typecheck"], CHECK_SECS):
        return False
    args = [bun, "run", "test"] if config["test_script"] else [bun, "test"]
    return command(args, CHECK_SECS)


def replay(bun, path):
    with tempfile.TemporaryFile() as output:
        run = subprocess.run(
            [bun, "test", "./" + str(path)], stdin=subprocess.DEVNULL,
            stdout=output, stderr=subprocess.STDOUT, timeout=PROBE_SECS
        )
        output.seek(0)
        data = output.read(OUTPUT_BYTES_MAX + 1)
        if len(data) > OUTPUT_BYTES_MAX:
            data = b""
        return {"code": run.returncode, "output": data.decode("utf-8", "replace")}


def main():
    Path(__file__).unlink()
    os.environ["NO_COLOR"] = "1"
    os.environ.pop("FORCE_COLOR", None)
    target = Path(config["target"])
    before = target.read_bytes()
    if hashlib.sha256(before).hexdigest() != config["sha256"]:
        raise ValueError("unexpected source")
    probes = []
    with tempfile.TemporaryDirectory() as work:
        bun = runtime(work)
        if not command(["git", "init", "-q"], SETUP_SECS):
            raise RuntimeError("git init")
        if not command(["git", "add", "-f", "."], SETUP_SECS):
            raise RuntimeError("git add")
        if config["frozen"] and not command([bun, "install", "--frozen-lockfile"], SETUP_SECS):
            raise RuntimeError("dependency install")
        checks = not config["suite"] or suite(bun)
        if config["probe"] is not None:
            path = Path(config["probe_path"])
            with path.open("x", encoding="utf-8") as file:
                file.write(config["probe"])
            for _ in range(config["replays"]):
                probes.append(replay(bun, path))
                if path.read_text(encoding="utf-8") != config["probe"]:
                    raise ValueError("probe changed")
        if target.read_bytes() != before:
            raise ValueError("source changed")
    print("SYMBIOTE_RESULT=" + json.dumps({"checks": checks, "probes": probes}))


main()
