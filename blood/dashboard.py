import http.client
import json
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess
import time
from urllib.parse import urlsplit


def fetch(port, path, host="127.0.0.1", site="same-origin", method="GET"):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
    try:
        headers = {"Host": host, "Sec-Fetch-Site": site}
        connection.request(method, path, headers=headers)
        result = connection.getresponse()
        data = result.read()
        if result.getheader("Content-Type") == "application/json":
            data = json.loads(data)
        return result.status, result.getheader("Content-Type"), data
    finally:
        connection.close()


def yard(port, key):
    path = f"/api/yard?project={key}"

    def sheet(query=""):
        status, _, value = fetch(port, path + query)
        if status != 200 or not value:
            raise ValueError("unavailable yard", status)
        if not 0 < value["boot"] <= value.pop("now_ms") or value["version"] < 1:
            raise ValueError("invalid yard clock")
        return value

    for _ in range(150):
        full = sheet()
        if not full["reading"] and full["code"] and full["map"]:
            break
        time.sleep(0.1)
    else:
        raise ValueError("yard did not finish loading")
    if full["unread"] or not full["runs"] or full["project"] != key:
        raise ValueError("incomplete yard", full["unread"])
    proposals = []
    for run in full["runs"]:
        stages = run["earlier"] + run["steps"]
        writers = [s["model"] for s in stages
                   if s["action"] == "repair" and s["result"] == "proposed"]
        if writers:
            proposals.append((run["end"]["kind"], writers))
    expected = [(kind, ["first", "last"]) for kind in ("fixed", "failed", "lost")]
    if proposals != expected:
        raise ValueError("unexpected repair history", proposals)
    since = f'&since={full["version"]}'
    delta = sheet(since + f'&boot={full["boot"]}')
    if delta != dict(full, runs=[], code=None, map=None):
        raise ValueError("unchanged yard repeated updates")
    if sheet(since + "&boot=0") != full:
        raise ValueError("a restarted yard lost its history")
    full.pop("boot")
    return full


def snapshot(root, binary, env):
    args = [binary, "app", "--port", "0", "--json"]
    with subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.PIPE) as app:
        try:
            if not select.select([app.stdout], [], [], 15)[0]:
                raise RuntimeError("no dashboard address")
            url = urlsplit(json.loads(app.stdout.readline())["url"])
            if url.hostname != "127.0.0.1" or not url.port:
                raise ValueError(url)
            port = url.port
            key = root.name
            paths = ["/", "/app.js", "/app.css", "/api/projects",
                     f"/api/run?project={key}&id=1",
                     f"/api/invariants?project={key}",
                     f"/api/source?project={key}&path=unit%2Epy",
                     f"/api/file?project={key}&path=unit.py"]
            data = {path: fetch(port, path) for path in paths}
            for path, (code, _, body) in data.items():
                if code != 200 or body is None:
                    raise ValueError(path, code)
            if data["/api/projects"][2] != [key]:
                raise ValueError("unexpected set of projects")
            data["/api/yard"] = yard(port, key)
            data["host"] = fetch(port, "/api/projects", host="example.org")
            data["site"] = fetch(port, "/api/projects", site="cross-site")
            data["post"] = fetch(port, "/", method="POST")
            if [data[name][0] for name in ("host", "site", "post")] != [403, 403, 405]:
                raise ValueError("unexpected dashboard access")
            return data
        finally:
            app.send_signal(signal.SIGINT)
            try:
                app.wait(5)
            except subprocess.TimeoutExpired:
                app.kill()
                raise


def replay(root, pair, environment):
    paths = root.parent / "tools"
    paths.mkdir()
    (paths / "git").symlink_to(shutil.which("git"))
    bundled = Path(__file__).resolve().parents[1] / "crates/app/dist"
    assets = os.environ.get("SYMBIOTE_ASSETS", str(bundled))
    env = dict(environment, PATH=str(paths), SYMBIOTE_ASSETS=assets)
    rust, blood = (snapshot(root, binary, env) for binary in pair)
    for endpoint in rust:
        if rust[endpoint] != blood[endpoint]:
            raise ValueError("dashboard disagreement", endpoint)
        print("ok dashboard", endpoint, flush=True)
