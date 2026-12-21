# Symbiote

Symbiote is a standalone Rust CLI that watches a local Git working tree or remote Git URL, hunts for a defect in one committed source file per round, and verifies a single-file fix in an isolated sandbox. Verified repairs land on `symbiote/<id>-<short-commit>`, leaving the worktree untouched by default. It runs in the foreground, never pushes, and installs no background service.

It discovers Bun, Node.js (JavaScript and TypeScript), Python, Rust, Go, and Zig automatically, and supports committed `.symbiote.json` for custom projects. See [verification profiles](docs/profiles.md).

## Install

Requires Rust 1.90+, a C compiler, CMake, Git, and macOS or Linux.

```sh
git clone https://github.com/bout3fiddy/symbiote.git
cd symbiote
cargo install --path . --locked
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

## Live runs

Live rounds upload a full tracked snapshot to fresh Boat sandboxes and send the target file, an optional matching test, and evidence to Boundless. Both services can incur charges. Use only trusted code approved for sharing.

Install the `boat` CLI from [Boat](https://boat.dev/) and set `BOUNDLESS_API_KEY` from [Boundless](https://inference.boundless.network/). Run `symbiote login` interactively to check the key and invoke `boat login`, or skip it if already authenticated.

```sh
symbiote attach . --once
symbiote status .
symbiote attach https://github.com/owner/project.git
```

Local paths use current `HEAD` without fetching. URL runs create or reuse a managed clone under `~/.symbiote/repos/` keyed by exact URL (override base with an absolute `SYMBIOTE_HOME`), fetching and fast-forwarding only before rounds without discarding changes or divergence.

The watcher waits 15 minutes after each round, caps starts at 6 per UTC day per checkout, and stops on `Ctrl-C`, failed baselines, or provider errors. Interrupted work locks out new rounds until acknowledged.

## Round lifecycle

At each `HEAD`, Symbiote checks the baseline (cached by `HEAD` and runtime), scans one file up to 48 KiB, and reproduces a native probe failure 3 times on original code. When runtimes are ambiguous, a live round may ask Boundless to choose among detected runtimes using manifest names and file counts, never shell commands.

An independent model judges the original defect. Symbiote applies one exact replacement, runs checks in Boat, passes the probe 3 times on the patch, and reviews it with a different model than the author.

Pass `--agent` to delegate landing, or `--auto-land` to fast-forward a clean original branch at the base commit (with `--agent`, the agent must also reply `land`). Local proposals and auto-land never push, even when attached to a URL.

## Docs

See [verification profiles](docs/profiles.md), the [CLI guide](docs/cli.md), and [Tiger Style](TIGER_STYLE.md).
