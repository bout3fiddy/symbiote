import re
import subprocess
import urllib.parse
import urllib.request
from pathlib import Path

ANSWER_BYTES_MAX = 64 * 1024 * 1024
ANSWER_SECS = 60


def refuse(why):
    print(why)
    raise SystemExit(1)


def release(name, version):
    url = config["registry"] + "/" + urllib.parse.quote(name, safe="@")
    asked = urllib.request.Request(url, headers={"Accept": "application/json"})
    with urllib.request.urlopen(asked, timeout=ANSWER_SECS) as answer:
        body = answer.read(ANSWER_BYTES_MAX + 1)
    if len(body) > ANSWER_BYTES_MAX:
        refuse("the registry's answer is too large")
    told = json.loads(body)
    times = told.get("time") if isinstance(told, dict) else None
    published = times.get(version) if isinstance(times, dict) else None
    if not isinstance(published, str):
        refuse(f"the registry does not say when {name} {version} was published")
    listed = told.get("versions")
    entry = listed.get(version) if isinstance(listed, dict) else None
    dist = entry.get("dist") if isinstance(entry, dict) else None
    dist = dist if isinstance(dist, dict) else {}
    found = {key: dist.get(key) for key in ("integrity", "tarball")} | {"published": published}
    if not all(isinstance(value, str) for value in found.values()):
        refuse(f"the registry does not say what {name} {version} holds")
    return found


def force():
    manifest = Path(config["manifest"])
    due = manifest.read_bytes()
    told = json.loads(due)
    told.setdefault("overrides", {})[config["package"]] = config["version"]
    manifest.write_text(json.dumps(told))
    install()
    manifest.write_bytes(due)
    install()


def install():
    code = subprocess.run(
        config["command"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, timeout=config["seconds"], check=False
    ).returncode
    if code != 0:
        refuse(f"the package manager ended with {code}")


def main():
    Path(__file__).unlink()
    lockfile = Path(config["lockfile"])
    own = (config["package"], config["version"])
    held = set(lockfile.read_text().splitlines())
    found = {own: release(*own)}
    force()
    entry = re.compile(r'\s*"[^"]+": \["([^"]+)@([^"@]+)", ')
    moved = {entry.match(line) for line in lockfile.read_text().splitlines() if line not in held}
    moved = {told.groups() for told in moved if told} - {own}
    found |= {one: release(*one) for one in sorted(moved)[:config["moved_max"]]}
    print(json.dumps({"@".join(one): told for one, told in found.items()}))
    print(lockfile.read_text(), end="")


main()
