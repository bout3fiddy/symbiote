import ast
import io
import signal
import subprocess
import sys
import tokenize
import tomllib
from pathlib import Path


SOURCE_BYTES_MAX = 2 * 1024 * 1024
CHECK_SECS_MAX = 60
SHELL_SECS_MAX = 10


def source_text(path):
    with path.open("rb") as source:
        data = source.read(SOURCE_BYTES_MAX + 1)
    if len(data) > SOURCE_BYTES_MAX:
        raise ValueError(f"{path} exceeds the source limit")
    return data.decode("utf-8")


def violations(source, shell=False):
    for line, text in enumerate(source.splitlines(), start=1):
        if len(text) > 100 or "\t" in text:
            yield line, "line wider than 100 columns or tab"
    if shell:
        return
    for token in tokenize.generate_tokens(io.StringIO(source).readline):
        if token.type == tokenize.COMMENT:
            if token.start == (1, 0) and token.string.startswith("#!"):
                continue
            yield token.start[0], "source comment"
        if token.type == tokenize.INDENT and len(token.string) % 4:
            yield token.start[0], "use four spaces"
    for node in ast.walk(ast.parse(source)):
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            continue
        if node.end_lineno - node.lineno + 1 > 70:
            yield node.lineno, f"{node.name} exceeds 70 lines"
        if node.name.lower() != node.name:
            yield node.lineno, "function name must use snake_case"
        for call in ast.walk(node):
            if not isinstance(call, ast.Call):
                continue
            func = call.func
            direct = isinstance(func, ast.Name) and func.id == node.name
            method = isinstance(func, ast.Attribute) and func.attr == node.name
            if direct or (method and isinstance(func.value, ast.Name) and func.value.id == "self"):
                yield call.lineno, f"recursive function {node.name}"


def manifest_errors(path, manifest):
    package = manifest["package"]["name"]
    allowed = {
        "symbiote-core": set(),
        "symbiote-engine": {"symbiote-core"},
        "symbiote-providers": {"symbiote-core", "symbiote-engine"},
        "symbiote-service": {"symbiote-core", "symbiote-engine", "symbiote-providers"},
        "symbiote-simulation": {
            "symbiote-core", "symbiote-engine", "symbiote-providers", "symbiote-service",
        },
        "symbiote-app": {"symbiote-core", "symbiote-engine"},
    }
    if manifest["lints"].get("workspace") is not True:
        yield "inherit the workspace lints"
    if package == "symbiote":
        lints = manifest["workspace"]["lints"]["rust"]
        if lints.get("unsafe_code") != "forbid" or lints.get("unused_must_use") != "deny":
            yield "unsafe_code and unused_must_use must stay enforced"
        return
    if package not in allowed or path.parent.name != package.removeprefix("symbiote-"):
        yield f"unreviewed crate boundary for {package}"
        return
    for group in [manifest, *manifest.get("target", {}).values()]:
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, spec in group.get(section, {}).items():
                if isinstance(spec, dict):
                    name = spec.get("package", name)
                if package == "symbiote-core" and name != "serde":
                    yield f"core dependency {name}"
                elif name.startswith("symbiote") and name not in allowed[package]:
                    yield f"{package} cannot depend on {name}"


def runner_errors(source):
    commands = {
        ("bun", "test"), ("bun", "run", "simulate"), ("node", "--test"),
        ("python3", "-m", "pytest"), ("cargo", "test"), ("go", "test"), ("zig", "test"),
    }
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            value = node.value.lower()
            if "boundless" in value or "api.osv.dev" in value or value in ("boat", "e2b"):
                yield node.lineno, "provider detail in the runner"
        if isinstance(node, (ast.List, ast.Tuple)):
            args = []
            for part in node.elts[:3]:
                if not isinstance(part, ast.Constant) or not isinstance(part.value, str):
                    break
                args.append(part.value)
                if tuple(args) in commands:
                    yield node.lineno, "construct test commands in the runtime profile"
                    break


def check(path):
    source = source_text(path)
    if path.name == "Cargo.toml":
        for issue in manifest_errors(path, tomllib.loads(source)):
            yield 1, issue
        return
    if path.name == "runner.py":
        yield from runner_errors(source)
    shell = path.suffix == ".sh" or source.startswith("#!/bin/sh")
    if shell:
        subprocess.run(["sh", "-n", str(path)], check=True, timeout=SHELL_SECS_MAX)
    yield from violations(source, shell)


def main():
    signal.alarm(CHECK_SECS_MAX)
    assert not list(violations("def f():" + "\n" * 69 + "    return '#'"))
    assert list(violations("def f():" + "\n" * 70 + "    return 0"))
    assert list(violations("def f():\n    return f()"))
    assert list(violations("def f(self):\n    return self.f()"))
    assert list(violations("x = 0  # example"))
    assert list(violations("def f():\n  pass"))
    assert not list(violations("x" * 100, shell=True))
    assert list(violations("x" * 101, shell=True))
    assert list(runner_errors('args = ["node", "--test", path]'))
    assert list(runner_errors('args = ("python3", "-m", "pytest")'))
    assert list(runner_errors('call(["boat", "run"])'))
    assert list(runner_errors('call(["e2b", "sandbox"])'))
    assert not list(runner_errors('call(plan["command"])'))
    assert not list(runner_errors('call(["node", "-e", version])'))
    core = Path("crates/core/Cargo.toml")
    manifest = tomllib.loads(source_text(core))
    manifest["dependencies"]["alias"] = {"package": "symbiote-engine"}
    assert list(manifest_errors(core, manifest))
    failed = False
    for name in sys.argv[1:]:
        for line, reason in check(Path(name)):
            print(f"{name}:{line}: {reason}", file=sys.stderr)
            failed = True
    sys.exit(int(failed))


if __name__ == "__main__":
    main()
