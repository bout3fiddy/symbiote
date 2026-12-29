# Runtimes, checks and the machine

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

A project can have up to 25,000 files totaling 128 MB, with individual source files up to 512 KiB. Tests, config and generated files are never picked as targets. Symbolic links, submodules and committed `node_modules` folders stay out of the copies, and a fix leaves them as they are.

## What counts as passing

A new test has to fail three times with the same message on the original code. On the fixed code it has to pass three times, and then your checks run.

If a check fails on the fixed code, Symbiote also runs it on the original code. A failure only blocks the fix if the fix introduced it and it fails again on a second try. That requires identifying individual failures by name, which Symbiote supports for the last check of a built-in runtime when there are fewer than 128 failures in the output of:

- `bun test`, `node --test`, Vitest, Jest and Mocha
- `pytest`, `go test`, `zig test` and `zig build test`
- `cargo test` with `--no-fail-fast`, which the built-in check has

Any other check that already fails on your main branch blocks every fix: a type check, another test runner, and everything in a `custom` project. Get those clean first, since each blocked fix still costs money. A runner that stops at its first failure also hides what it would have run next.

## The machine

Symbiote runs on one Ubuntu machine that has systemd, Git, Python 3, `uv`, Go, Rust, `btrfs-progs`, `bubblewrap` and `nftables`. Run the setup there as root. It adds Bun, Node and Zig, a 24 GB disk for the copies (or as many GB as you say), and the two users:

```sh
sudo vm/setup.sh 24
sudo -iu symbiote sh /path/to/vm/check.sh
```

The second command proves that the walls hold: it reports everything that gets through.

A project with long checks can have its copies on a second machine, so that they don't slow the others down. Set that machine up the same way, and give the user `symbiote` there a key that opens nothing but the copies, as one line of `~/.ssh/authorized_keys`:

```
restrict,command="/usr/local/sbin/door" ssh-ed25519 AAAA…
```

`door` is `vm/door`. On the first machine, describe the way there in `~/.ssh/sandbox`, an SSH configuration with a host `sandbox`, and start that project's service with `SYMBIOTE_AWAY` set to the full path of `vm/away`. If the line breaks, the step is tried again later. Keys and saved work stay on the first machine.

A project is prepared once for each commit and set of dependencies, with internet. Every model and every check then gets its own copy of that within a second, without internet. A copy takes only the space of what is changed in it. Prepared projects are kept; when less than 8 GB are free, the oldest that no step needs go first.

A command of a model may take 2 minutes unless it asks for more, preparing a project 25, and a full check 50. Symbiote keeps 1.5 GB of the memory for itself, the checks have a quarter of the whole, and the models get the rest. Two full checks of a project run at once, but only one if the project has to be compiled. A check also goes first at the processors, so busy models don't make a test miss its time limit. When projects run as separate systemd services, each has its own processor share. To give the service `hunt-small` less, run `sudo systemctl set-property agents-hunt_small.slice CPUWeight=25`; the default is 100, and the name has `_` for everything but letters and digits. Services whose names differ only in that share one, so give them clearly different names. A check that runs out of time, memory or disk says nothing about a fix, so the step is tried again later.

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
