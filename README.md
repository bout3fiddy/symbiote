# Symbiote

Symbiote is a private Rust CLI that watches a local Git checkout or Git URL in the foreground and proposes focused repairs on a local branch. It never lands changes to its own code. Each round targets one source file plus up to 2 related eligible files, applying one exact replacement per edited file with no redesign, while keeping policy, run traces, private probes, and failure evidence locally under Git's private symbiote directory.

It discovers Bun, Node.js (JavaScript and TypeScript), Python, Rust, Go, and Zig automatically, and supports committed `.symbiote.json` for custom projects. See [verification profiles](docs/profiles.md).

## Install

Requires Rust 1.90+, a C compiler, CMake, Git, and macOS or Linux.

```sh
git clone https://github.com/bout3fiddy/symbiote.git
cd symbiote
./install
```

## Quick start

Dry-run a local repository or remote URL without provider calls or file edits.

```sh
symbiote attach . --dry-run
symbiote attach https://github.com/owner/project.git --dry-run
```

URLs accept `https://`, `ssh://`, `git@host:path`, or `file:///absolute/path`. Use normal Git credential helpers or SSH keys, and never embed credentials or tokens. A URL dry run clones the default branch into a temporary directory, deletes it afterward, contacts Git origin only, and writes nothing remotely.

Run the offline simulator with scripted replies.

```sh
symbiote simulate --seed 42
symbiote simulate --fixture
symbiote simulate --fixture --runtime go
```

Default fixture mode uses Python 3 and Git in a disposable folder. Passing `--runtime` adds that profile's local compiler or runtime plus Python 3 and Git, separate from routine live run requirements.

## Private repair history

Symbiote stores repair history under Git's private symbiote directory, typically `.git/symbiote`, with no external issue tracker. It keeps the latest 50 runs in `state.json`, per-run traces in `runs/<id>.json`, and `proof-<id>.json` when evidence is present. Keep this data private because evidence includes code and failure details. Run outcomes, feedback, and imported fix commits guide priorities, related file choices, and up to 3 private probes per eligible landed file. Review runs with `symbiote inbox .`, `symbiote report . --last 100 --json`, and `symbiote inspect 7 . --evidence`.

[Learning from repairs](docs/learning.md)

`symbiote app` opens a [live dashboard](docs/app.md) of every attached project and what needs you in each.

## Live runs

Symbiote uploads the full tracked committed snapshot to the configured sandbox provider (E2B by default, or Boat), and path excludes do not redact that snapshot. Boundless receives the target file, an optional test file, up to 2 related source files, relevant rule text, outcome counts, and evidence. Both services can incur charges. Use only trusted code approved for sharing.

Install the `e2b` CLI (or `boat` CLI when using Boat) and set `BOUNDLESS_API_KEY` from [Boundless](https://inference.boundless.network/). Select the sandbox provider in `~/.symbiote/sandbox.json` (`{"provider": "e2b", "template": "base", "concurrency": 10}` or `{"provider": "boat"}`) or via `SYMBIOTE_SANDBOX`, `SYMBIOTE_E2B_TEMPLATE`, and `SYMBIOTE_E2B_CONCURRENCY`. Build an E2B template from [the example Dockerfile](examples/e2b.Dockerfile) when project tests need system tools such as `lsof`. Run `symbiote login` interactively to check the key and log in to the selected sandbox provider, or skip it if already authenticated.

```sh
symbiote budget --json
symbiote attach . --once
symbiote status .
symbiote report . --json
symbiote attach https://github.com/owner/project.git
```

Local paths use current `HEAD` without fetching. URL runs create or reuse a managed clone under `~/.symbiote/repos/` keyed by exact URL (override base with an absolute `SYMBIOTE_HOME`), fetching and fast-forwarding only before rounds without discarding changes or divergence.

The watcher waits 15 minutes after each round, caps starts at 6 per UTC day per checkout, and stops on `Ctrl-C`, failed baselines, or provider errors. Interrupted work locks out new rounds until acknowledged.

## Round lifecycle

Symbiote prioritizes files unvisited at the current revision first, guided by recent changes, Git repair history, feedback, and outcomes. Each selection takes one main file up to 48 KiB and at most two companion files up to 48 KiB each. Passing baseline checks are cached by HEAD and runtime, except when replaying past repairs for the current target. Symbiote reproduces a native probe failure 3 times on original code. When runtimes are ambiguous, a live round may ask Boundless to choose among detected runtimes using manifest names and file counts, never shell commands.

An independent model judges the original defect. Symbiote applies one exact replacement per edited file, runs checks in the sandbox, passes the probe 3 times on the patch, and reviews it with a different model than the author.

Pass `--agent` to delegate landing, or `--auto-land` to fast-forward a clean original branch at the base commit (with `--agent`, the agent must also reply `land`). Local proposals and auto-land never push, even when attached to a URL.

## Docs

See [verification profiles](docs/profiles.md), the [CLI guide](docs/cli.md), and [Tiger Style](TIGER_STYLE.md).
