# Verification profiles

Symbiote builds the command list from committed files on the current HEAD. Run `symbiote attach . --dry-run` to see the selected commands or runtime choices, and check the [CLI guide](cli.md) for available flags and options.

## Profile selection

Detection prefers manifests over file extensions. Live Boundless runs can choose among detected runtime IDs using manifest filenames and source counts, and Symbiote never accepts command input from the model. Each round uses one runtime, and repeated runs on the same HEAD reuse that choice.

Each round uses one profile and requires at least one eligible source. Targets have a 48 KiB limit, and usual test, config, and generated paths are skipped. Pin a profile with committed `.symbiote.json` or `--runtime rust` for ambiguity. Both must agree when supplied.

## Built-in profiles

| ID | Detection | Setup | Checks | Probe |
| --- | --- | --- | --- | --- |
| `bun` | `package.json` with `bun.lock`, `bun.lockb`, `bunfig.toml`, Bun `packageManager`, or `bun test` | Frozen lock install or Bun install | `typecheck`, then `test` or `bun test` | `bun:test` |
| `node` | `package.json` without Bun signals | `npm ci`, Corepack pnpm/Yarn, or `npm install` | `typecheck`, then `test` or `node --test` | `node:test` |
| `python` | `pyproject.toml`, `requirements.txt`, `setup.py`, `uv.lock`, or `.py` | `uv sync --frozen` or pip install | `pytest` or `compileall` | Top-level `.py` script |
| `go` | Root `go.mod` | None | `go test -count=1 ./...` | Sibling `TestSymbiote` |
| `rust` | Root `Cargo.toml` | None | `cargo test --workspace` | Crate `tests/` probe |
| `zig` | `build.zig` or `.zig` | None | `zig build test` or `zig test` | Sibling `zig test` |

Bun targets JSX and TSX too. Native Node TypeScript supports erasable syntax only, with Node 22.18+ recommended. Frozen installs run for lockfiles, using `npm ci` for `package-lock.json` and Corepack for pnpm and Yarn. Bun or `npm install` runs for dependencies without a lockfile. `typecheck` runs when defined.

Python uses `uv sync --frozen` for `uv.lock`, else pip requirements or project install, and runs `pytest` for detected tests or `compileall` otherwise. Probes are top-level scripts with one final assertion, a stable message, and repo root and `src` on `PYTHONPATH`.

Rust adds `--locked` with `Cargo.lock` and puts integration probes under `tests/` in the nearest crate using the public library API. Binary-only code without a usable public API may need a custom profile. Without `build.zig`, Zig tries `zig test` on a common entry point or target.

## Sandbox execution

Setup, checks, and probes run only in fresh remote Boat sandboxes with network access. Previews never run project commands. Linux x86_64 installers supply missing Bun, Node, Go, Zig, and Rust. Trust code before uploading. A pass requires 3 identical assertion failures, judge approval, checks, 3 passes, and review. Compile failures do not establish a defect.

## Configuring .symbiote.json

Commit an optional `.symbiote.json` at the repository root. Never put secrets in config. See [Learning from repairs](learning.md) for the optional `guidance` object.

For built-in profiles, `setup` and `checks` replace defaults as argv vectors without shell expansion. `setup` is optional with up to 6 commands. `checks` takes 1 to 8 commands.

```json
{
  "runtime": "rust",
  "checks": [
    ["cargo", "check", "--workspace"],
    ["cargo", "test", "--workspace"]
  ]
}
```

For other stacks, set `runtime` to `custom` and supply tools through the sandbox image or `setup`. List `extensions` without leading dots. Pass literal `{probe}` as a separate argument in `probe_command` to resolve the sibling probe path.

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

Custom probes must print one line `SYMBIOTE_PASS` and exit 0 on pass, or print one line `SYMBIOTE_FAIL <stable expected and actual>` and exit 1 on failure.
