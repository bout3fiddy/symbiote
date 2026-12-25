# Runtimes, checks and sandbox images

Symbiote reads the committed files at `HEAD` and works out how to install, check and test the project. `symbiote attach . --dry-run` shows what it chose.

When several runtimes fit, pin one with `--runtime rust` or in `.symbiote.json`; if both are given, they have to agree. Without either, Symbiote picks the runtime with the most source files. A model never supplies a command.

## Built-in runtimes

| ID | Found by | Setup | Checks | Test for a bug |
| --- | --- | --- | --- | --- |
| `bun` | `bun.lock`, `bun.lockb`, `bunfig.toml`, or `package.json` specifying Bun | Frozen lockfile install, else `bun install` | `typecheck` if there is one, then `test` or `bun test` | `bun:test` file |
| `node` | `package.json`, a lockfile, `tsconfig.json`, or plain JS and TS files, without signs of Bun | `npm ci`, pnpm or Yarn through Corepack, else `npm install` | `typecheck` if there is one, then `test` or `node --test` | `node:test` file |
| `python` | `pyproject.toml`, `requirements.txt`, `setup.py`, `setup.cfg`, `pytest.ini`, `uv.lock`, or `.py` files | `uv sync --frozen` with `uv.lock`, else pip | `pytest` if there are tests, else `compileall` | Script beside the project |
| `go` | `go.mod` at the root | None | `go test -count=1 ./...` | `TestSymbiote` beside the source |
| `rust` | `Cargo.toml` at the root | None | `cargo test --workspace --no-fail-fast`, with `--locked` if there is a `Cargo.lock` | File in the nearest crate's `tests/` |
| `zig` | `build.zig`, `build.zig.zon`, or `.zig` files | None | `zig build test`, or `zig test` on an entry point | `zig test` beside the source |

Node runs TypeScript directly, which only works with syntax it can erase. Use Node 22.18 or newer.

A project can have up to 25,000 files totaling 128 MB, with individual source files up to 512 KiB. Tests, config and generated files are never picked as targets. Symbolic links, submodules and committed `node_modules` folders stay out of the sandbox, and a fix leaves them as they are.

## What counts as passing

A new test has to fail three times with the same message on the original code. On the fixed code it has to pass three times, and then your checks run.

If a check fails on the fixed code, Symbiote also runs it on the original code. A failure only blocks the fix if the fix introduced it and it fails again on a second try. That requires identifying individual failures by name, which Symbiote supports for the last check of a built-in runtime when there are fewer than 32 failures in the output of:

- `bun test`, `node --test`, Vitest, Jest and Mocha
- `pytest`, `go test`, `zig test` and `zig build test`
- `cargo test` with `--no-fail-fast`, which the built-in check has

Any other check that already fails on your main branch blocks every fix: a type check, another test runner, and everything in a `custom` project. Get those clean first, since each blocked fix still costs money. A runner that stops at its first failure also hides what it would have run next.

## Sandbox image

Setup, checks and tests only run in a fresh sandbox. Missing Bun, Node, Go, Zig or Rust is downloaded at the start of each run, for Linux on x86_64. Each setup command may take 4 minutes, each check 12, and a full run 20.

E2B's standard image has 2 cores and 512 MB of memory. An image of your own is faster and rarely runs out of memory. Start from [the example](../examples/e2b.Dockerfile), add what your tests need, and build it:

```sh
e2b template create my-project --dockerfile examples/e2b.Dockerfile --cpu-count 4 --memory-mb 4096
```

Then set it in `~/.symbiote/sandbox.json`:

```json
{"provider": "e2b", "template": "my-project"}
```

The image has to keep `sh`, `tar`, Git, Python 3 and the user `user` from E2B's base image.

## .symbiote.json

Commit this file at the root to change the commands or include a [`guidance`](learning.md#policy) object. Never put secrets in it.

For a built-in runtime, `setup` and `checks` replace the defaults. Each command is a list of words and no shell expands it. There can be up to 6 setup commands and 1 to 8 checks.

```json
{
  "runtime": "rust",
  "checks": [
    ["cargo", "check", "--workspace"],
    ["cargo", "test", "--workspace", "--no-fail-fast"]
  ]
}
```

For any other stack, set `runtime` to `custom` and bring the tools in through the image or `setup`. List `extensions` without dots. `{probe}` stands for the path of the generated test and has to be a word of its own.

```json
{
  "runtime": "custom",
  "extensions": ["py"],
  "setup": [],
  "checks": [["python3", "-m", "compileall", "-q", "src"]],
  "probe_suffix": ".check.py",
  "probe_command": ["python3", "{probe}"],
  "probe_format": "Generate a sibling Python file that imports the target, prints one line SYMBIOTE_PASS and exits 0 on pass, or prints SYMBIOTE_FAIL <stable expected and actual> and exits 1 on failure."
}
```

A custom test must print only `SYMBIOTE_PASS` and exit with 0, or print only one line `SYMBIOTE_FAIL <expected and got>` and exit with 1. Any other output, errors and warnings included, makes it invalid.
