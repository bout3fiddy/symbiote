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
    found = False
    for index, path in enumerate(paths):
        file = PurePosixPath("/", path)
        explicit = any(file.match("/" + root) for root in roots)
        under = explicit or any(p.match("/" + root) for root in roots for p in file.parents)
        found |= under
        if explicit or any(fnmatch.fnmatchcase(file.name, name) for name in names):
            matches.append((index, under))
    return [index for index, under in matches if under or not found]


print(json.dumps(selected(*json.load(sys.stdin))))
