import configparser
import fnmatch
import json
from pathlib import PurePosixPath
import shlex
import sys
import tomllib


def settings(files):
    for name, text in files:
        if name == "pyproject.toml":
            table = tomllib.loads(text).get("tool", {}).get("pytest")
            if table is not None:
                return table.get("ini_options", table)
        else:
            parser = configparser.RawConfigParser(strict=False, inline_comment_prefixes=("#",))
            parser.read_string(text)
            section = "tool:pytest" if name == "setup.cfg" else "pytest"
            if section in parser:
                return parser[section]
            if name.endswith("pytest.ini"):
                return {}
    return None


def patterns(options, name, default):
    value = options.get(name, default)
    return shlex.split(value) if isinstance(value, str) else value


def selected(files, paths):
    options = settings(files)
    if options is None:
        return None
    names = patterns(options, "python_files", ["test_*.py", "*_test.py"])
    roots = patterns(options, "testpaths", [])
    matches = []
    inside = set()
    for path in paths:
        file = PurePosixPath("/", path)
        explicit = any(file.match("/" + root) for root in roots)
        if explicit or any(p.match("/" + root) for root in roots for p in file.parents):
            inside.add(path)
        if explicit or any(fnmatch.fnmatchcase(file.name, name) for name in names):
            matches.append(path)
    tests = [path for path in matches if not inside or path in inside]
    proposed = {}
    simple = [name for name in names if len(name) <= 255 and name.count("*") == 1
              and name.endswith(".py") and not any(c in name for c in "/?[")]
    root = PurePosixPath(roots[0]) if roots and len(roots[0]) <= 1024 else None
    if root and (root.is_absolute() or ".." in root.parts or root.suffix == ".py"
                 or any(c in str(root) for c in "*?[")):
        root = None
    if simple and (inside or not roots or not tests):
        for path in set(paths).difference(tests):
            file = PurePosixPath(path)
            if roots and path not in inside:
                if not root:
                    continue
                file = root / file
            name = "test_" + file.name
            if not any(fnmatch.fnmatchcase(name, pattern) for pattern in names):
                name = simple[0].replace("*", file.stem)
            candidate = str(file.with_name(name))
            if len(candidate.encode()) <= 1022:
                proposed[path] = candidate
    return dict(tests=tests, proposed=proposed)


print(json.dumps(selected(*json.load(sys.stdin)), ensure_ascii=False))
