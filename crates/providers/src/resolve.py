import subprocess
import time
import urllib.parse
import urllib.request
from datetime import datetime
from pathlib import Path

LOG_TAIL_BYTES = 2000
ANSWER_BYTES_MAX = 64 * 1024 * 1024
ANSWER_SECS = 60


def refuse(why):
    print(why)
    raise SystemExit(1)


def release():
    name, version = config["package"], config["version"]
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
    moment = datetime.fromisoformat(published)
    if moment.tzinfo is None or time.time() - moment.timestamp() < config["age_secs"]:
        refuse(f"{name} {version} was published too recently")
    listed = told.get("versions")
    entry = listed.get(version) if isinstance(listed, dict) else None
    dist = entry.get("dist") if isinstance(entry, dict) else None
    dist = dist if isinstance(dist, dict) else {}
    found = {key: dist.get(key) for key in ("integrity", "tarball")} | {"published": published}
    if not all(isinstance(value, str) for value in found.values()):
        refuse(f"the registry does not say what {name} {version} holds")
    return found


def install():
    with Path(".resolve.log").open("w+b") as log:
        code = subprocess.run(
            config["command"], stdin=subprocess.DEVNULL, stdout=log,
            stderr=subprocess.STDOUT, timeout=config["seconds"], check=False
        ).returncode
        if code != 0:
            log.seek(max(0, log.tell() - LOG_TAIL_BYTES))
            refuse(log.read(LOG_TAIL_BYTES).decode("utf-8", "replace"))


def main():
    Path(__file__).unlink()
    found = release()
    install()
    print(json.dumps(found))
    print(Path(config["lockfile"]).read_text(), end="")


main()
