from argparse import ArgumentParser
from collections import Counter
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
import json
import math
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile


MISSING = object()


def children(a, b, path):
    if isinstance(a, dict):
        for key in sorted(a.keys() | b.keys()):
            yield a.get(key, MISSING), b.get(key, MISSING), f"{path}.{key}"
    else:
        for i, (left, right) in enumerate(zip(a, b)):
            yield left, right, f"{path}[{i}]"


def mismatches(a, b, path=""):
    stack = [iter([(a, b, path)])]
    while stack:
        item = next(stack[-1], None)
        if item is None:
            stack.pop()
            continue
        a, b, path = item
        if a is MISSING or b is MISSING:
            yield path, a is not MISSING, b is not MISSING
        elif type(a) is not type(b):
            yield path, type(a).__name__, type(b).__name__
        elif isinstance(a, (dict, list)):
            if isinstance(a, list) and len(a) != len(b):
                yield f"{path}.length", len(a), len(b)
            stack.append(children(a, b, path))
        elif isinstance(a, float):
            if not math.isclose(a, b, rel_tol=1e-14, abs_tol=0.0):
                yield path, a, b
        elif a != b:
            yield path, a, b


def jobs(database):
    db = sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)
    try:
        runs = [str(row[0]) for row in db.execute("SELECT id FROM run ORDER BY id")]
    finally:
        db.close()
    yield ["status"]
    yield ["report"]
    yield ["inbox"]
    yield ["rows", "--all"]
    yield ["policy"]
    yield ["coverage"]
    yield ["attach", "--dry-run"]
    for run in runs:
        yield ["inspect", run, "--evidence"]
        yield ["review", run]


def result(binary, command, root, env):
    run = subprocess.run([binary, *command, "--json"], cwd=root, env=env, capture_output=True,
                         timeout=900 if command[0] == "attach" else 60)
    if run.returncode == 101:
        message = run.stderr.decode().split("panicked at ", 1)
        if len(message) == 2:
            return {"panic": message[1].splitlines()[1]}
    if run.returncode not in (0, 1):
        raise RuntimeError(binary.name, command, run.returncode, root.name)
    if run.returncode == 1:
        return {"error": run.stderr.decode().strip()}
    return {"output": json.loads(run.stdout)}


def databases(group):
    for path in sorted(group.rglob(".git/symbiote/symbiote.db")):
        if path.resolve() != path or not path.is_file():
            raise ValueError("unsafe fixture path")
        yield path


def with_statistics(root, home):
    folder = Path(tempfile.mkdtemp(dir=home)) / root.name
    shutil.copytree(root, folder, symlinks=True)
    state = folder / ".git/symbiote/symbiote.db"
    with closing(sqlite3.connect(state)) as db:
        db.execute("ANALYZE")
        original = (root / state.relative_to(folder)).as_uri() + "?mode=ro"
        db.execute("ATTACH DATABASE ? AS original", [original])
        tables = "SELECT name FROM original.sqlite_master WHERE type='table'"
        for name, in db.execute(tables):
            if name.startswith("sqlite_"):
                continue
            if not name.replace("_", "").isalnum():
                raise ValueError("unexpected table name")
            for a, b in [("main", "original"), ("original", "main")]:
                sql = f"SELECT * FROM {a}.{name} EXCEPT SELECT * FROM {b}.{name} LIMIT 1"
                if db.execute(sql).fetchone() is not None:
                    raise ValueError(f"{name} changed during ANALYZE")
    return folder


def replay(group, pair, env, analyze):
    compared = Counter()
    failures = Counter()
    samples = {}
    count = 0
    rejected = optimized = 0
    for database in databases(group):
        root = database.parents[2]
        count += 1
        for command in jobs(database):
            project = root
            if analyze and command[0] == "attach" and database.stat().st_size >= 8 * 1024**2:
                project = with_statistics(root, env["HOME"])
                optimized += 1
            left, right = (result(exe, command, project, env) for exe in pair)
            compared[command[0]] += 1
            if (left.get("panic") == "one run is approved twice"
                    and right.get("error") == "Error: " + left["panic"]):
                rejected += 1
                continue
            issue = next(mismatches(left, right), None)
            if issue is None:
                continue
            field, _, _ = issue
            key = f"{command[0]}{field}"
            failures[key] += 1
            samples.setdefault(key, [str(root.relative_to(group)), command])
    return dict(scene=group.name, projects=count, checked=compared,
                failed=failures, first=samples, rejected_panics=rejected, analyzed=optimized)


def check_group(group, pair, clock, analyze):
    if group.is_symlink() or not group.is_dir():
        raise ValueError("expected a scene directory")
    moment = (group / "complete").stat().st_mtime + 1
    instant = datetime.fromtimestamp(moment, timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
    with tempfile.TemporaryDirectory() as home:
        env = dict(PATH="/usr/bin:/bin", HOME=home, SYMBIOTE_HOME=home, LC_ALL="C",
                   GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", TZ="UTC",
                   LD_PRELOAD=str(clock), FAKETIME_DONT_FAKE_MONOTONIC="1", FAKETIME=instant)
        return replay(group, pair, env, analyze)


def main():
    parser = ArgumentParser()
    parser.add_argument("archive", type=Path)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("--scene", action="append")
    parser.add_argument("--analyze-large", action="store_true",
                        help="run SQLite ANALYZE on disposable copies for previews over 8 MiB")
    parser.add_argument("--clock", type=Path, required=True)
    args = parser.parse_args()
    pair = [path.resolve(strict=True) for path in (args.rust, args.blood)]
    if sys.platform != "linux" or pair[0].samefile(pair[1]):
        raise SystemExit("use offline Linux with two different binaries")
    cases = args.archive.resolve(strict=True)
    groups = sorted(folder for folder in cases.iterdir() if (folder / "complete").is_file())
    if args.scene:
        groups = [folder for folder in groups if folder.name in args.scene]
        if len(groups) != len(set(args.scene)):
            raise ValueError("missing scene")
    elif len(groups) != 58:
        raise ValueError("expected all 40 workflow scenes and 18 delivery scenes")
    checked = failed = rejected = projects = optimized = 0
    clock = args.clock.resolve(strict=True)
    if not clock.name.startswith("libfaketime"):
        raise ValueError("use the Linux libfaketime shared library")
    with ThreadPoolExecutor(max_workers=3) as pool:
        results = pool.map(lambda g: check_group(g, pair, clock, args.analyze_large), groups)
        for record in results:
            print(json.dumps(record), flush=True)
            checked += sum(record["checked"].values())
            failed += sum(record["failed"].values())
            rejected += record["rejected_panics"]
            projects += record["projects"]
            optimized += record["analyzed"]
    print(json.dumps(dict(scenes=len(groups), projects=projects, checked=checked,
                          failed=failed, rejected_panics=rejected, analyzed=optimized)))
    if not checked or failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
