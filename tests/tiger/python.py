import ast
import io
import subprocess
import sys
import tokenize
import tomllib
from pathlib import Path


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
        "symbiote-simulation": {"symbiote-core", "symbiote-engine", "symbiote-providers"},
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


def check(path):
    source = path.read_text(encoding="utf-8")
    if path.name == "Cargo.toml":
        for issue in manifest_errors(path, tomllib.loads(source)):
            yield 1, issue
        return
    shell = path.suffix == ".sh" or source.startswith("#!/bin/sh")
    if shell:
        subprocess.run(["sh", "-n", str(path)], check=True, timeout=10)
    yield from violations(source, shell)


def main():
    assert not list(violations("def f():" + "\n" * 69 + "    return '#'"))
    assert list(violations("def f():" + "\n" * 70 + "    return 0"))
    assert list(violations("def f():\n    return f()"))
    assert list(violations("def f(self):\n    return self.f()"))
    assert list(violations("x = 0  # example"))
    assert list(violations("def f():\n  pass"))
    assert not list(violations("x" * 100, shell=True))
    assert list(violations("x" * 101, shell=True))
    core = Path("crates/core/Cargo.toml")
    manifest = tomllib.loads(core.read_text(encoding="utf-8"))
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
