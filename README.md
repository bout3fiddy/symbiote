# Symbiote

Symbiote watches a local Bun repository, hunts for a defect in one committed JS or TS file per round, and verifies a single-file fix in an isolated sandbox. Verified repairs land on `symbiote/<id>-<short-commit>`, leaving the Git worktree untouched by default. It runs in the foreground, never pushes or writes to GitHub, and installs no background service.

## Install

Requires Rust 1.90+, a C compiler, CMake, Git, and macOS or Linux.

```sh
git clone https://github.com/bout3fiddy/symbiote.git
cd symbiote
cargo install --path . --locked
```

## Offline first run

Run the offline simulator before connecting providers.

```sh
symbiote simulate --seed 42
symbiote simulate --fixture
```

Fixture mode requires Git, Python 3, and Bun, running a temporary repository with a real failure and scripted replies.

Next, dry-run a Bun repository without calling providers or changing files.

```sh
cd /path/to/bun-project
symbiote attach . --dry-run
```

## Live runs

Live rounds upload committed files to fresh Boat sandboxes and send the target file, optional matching test, and evidence to Boundless. Both services can incur charges. Use only trusted code approved for sharing.

Install the `boat` CLI from [Boat](https://boat.dev/) and set `BOUNDLESS_API_KEY` from [Boundless](https://inference.boundless.network/). Run `symbiote login` to check the key and invoke `boat login`, or skip it if already authenticated.

```sh
symbiote attach . --once
symbiote status
symbiote attach .
```

The watcher waits 15 minutes after each round, caps starts at 6 per UTC day per checkout, and stops on Ctrl-C or failed baselines. Interrupted work locks out new rounds until acknowledged.

## Round lifecycle

At each `HEAD`, Symbiote checks the baseline, scans one file, and reproduces a probe failure 3 times on original code. An independent model judges the original defect. Symbiote applies one exact replacement, runs checks, passes the probe 3 times on the patch, and reviews it with a different model than the author.

Pass `--agent` to delegate landing. Pass `--auto-land` to fast-forward a clean original branch at the base commit. Without `--agent`, `--auto-land` alone permits landing. With `--agent`, the agent must also reply `land`.

## Docs

See the [CLI guide](docs/cli.md) and [Tiger Style](TIGER_STYLE.md).
