# Symbiote CLI

`symbiote` runs verification rounds on local Bun repositories. `--json` writes one JSON object per line to stdout and errors to stderr. Project commands take an optional `PATH` inside a Git checkout (default `.`).

## login

```sh
symbiote login
```

Install the `boat` CLI from [Boat](https://boat.dev/) and set `BOUNDLESS_API_KEY` from [Boundless](https://inference.boundless.network/). `login` checks the key locally and runs `boat login` interactively without contacting Boundless or saving the key. Authenticated Boat users can skip it.

## attach

```sh
symbiote attach . --dry-run
symbiote attach . --once
symbiote attach . --rounds-per-day 4 --interval 900
```

`attach [PATH]` watches a checkout in the foreground on a named branch with at least one commit. The Git worktree stays untouched by default.

- `--dry-run` builds a temporary snapshot, prints the plan, and exits without file changes or provider calls.
- `--once` runs one round or skips if daily budget is spent.
- `--interval SECONDS` waits after each round (default `900`, `60` to `86400`).
- `--rounds-per-day N` sets the UTC daily cap per checkout (default `6`, `1` to `48`). Rounds consume a slot before dispatch with no monetary cap, refund, or automatic replay.
- `--agent PATH` runs a trusted local executable after review branch creation.
- `--auto-land` fast-forwards a clean original branch at the base commit. Without `--agent`, the flag alone permits landing. With `--agent`, the agent must also reply `land`.

Otherwise, verified commits stay on `symbiote/<id>-<short-commit>`. Symbiote never pushes or writes to GitHub. `Ctrl-C`, failed baselines, and provider errors stop the loop. Interrupted work locks out new rounds until acknowledged.

## Repo rules and verification

Bun projects only. Checkouts need a root `package.json` with `bun.lock` or `bun.lockb`, `bunfig.toml`, a Bun `packageManager`, or a `test` script starting with `bun test`. Dependencies require a lockfile.

Uploads include committed files only (excluding `.git`, history, staged edits, untracked files) up to 25,000 files and 128 MiB. Symlinks, submodules, `node_modules`, and credential filenames like `.env*` and `*.pem` are rejected. Path filtering cannot detect embedded secrets.

Each round picks one JS or TS file up to 48 KiB, preferring the last commit then `src/`, rotating per `HEAD`, and skipping test and config paths. The snapshot runs in a disposable `boat run --no-env` sandbox with network access. Use trusted code cleared to share. Checks run `bun install --frozen-lockfile` when locked, `typecheck` if present, then `test` or `bun test`, caching passing baselines by `HEAD`.

Boundless receives only the target file, an optional neighboring test, and evidence. Rounds use up to 3 Boat runs and 4 Boundless requests, both billable. A patch must fail the same assertion 3 times on original code, pass the probe 3 times on the patch, pass checks, pass independent model judgment of the defect, and pass review by a model other than the author. The probe is excluded from the commit.

## status, land, and acknowledge

`status [PATH]` prints `state_dir`, `rounds_today`, `active`, and the 50 latest runs. With `--json`, `attach` emits `reserved`, `dispatch`, `finished` (`run.outcome`), and `budget`. Inspect proposals via `git show <commit>` (`run.proposal.commit`) and `proof-<id>.json` in `state_dir`.

```sh
symbiote status .
```

`land ID [PATH]` fast-forwards a ready proposal from the 50 latest runs on a clean original branch at the base commit. It never pushes or writes to GitHub.

```sh
symbiote land 7 .
```

`acknowledge ID [PATH]` clears an interrupted run so `attach` can resume. Inspect `status`, local branches, and provider history first to distinguish a live run from an interrupted one. It never retries or refunds. Never use it to bypass uncertainty.

```sh
symbiote acknowledge 8 .
```

## Agent integration

```sh
symbiote attach . --once --agent /absolute/path/to/examples/hold
```

Symbiote runs the trusted executable in the project root after creating the review branch, writing one JSON object to stdin before closing it. Read stdin to EOF.

Example input (shortened IDs).

```json
{
  "version": 1,
  "event": "proposal",
  "run": {
    "id": 7,
    "base": {
      "branch": "main",
      "head": "a1b2c3d"
    },
    "target": "range.ts",
    "proposal": {
      "title": "clampToMaximum returns the larger input",
      "branch": "symbiote/7-e4f5a6b",
      "commit": "e4f5a6b"
    }
  },
  "candidate": {
    "proof": {
      "claim": {
        "title": "clampToMaximum returns the larger input",
        "probe": "import { test, expect } from \"bun:test\"\nimport { clampToMaximum } from \"./range\"\ntest(\"limit\", () => expect(clampToMaximum(12, 9)).toBe(9))"
      },
      "failure": "expect(received).toBe(expected)\n\nExpected: 9\nReceived: 12"
    },
    "edit": {
      "before": "Math.max",
      "after": "Math.min"
    }
  }
}
```

Treat candidate content as untrusted. Write exactly one JSON object to stdout within 120 seconds and 4096 bytes matching `run.id`.

```json
{"id": 7, "decision": "hold"}
```

- `hold` leaves the proposal ready.
- `decline` keeps the review branch and closes the run.
- `land` permits landing with `--auto-land`.

Invalid replies mark the run interrupted. Pass the absolute path of [examples/hold](../examples/hold) to `--agent` to use the included example.

## simulate

```sh
symbiote simulate --seed 42 --runs 1000 --fixture
```

`simulate` runs offline with no provider calls. Defaults are `--seed 42` and `--runs 1000` (`1` to `1000000`). `--fixture` creates a disposable Git repo using `python3`, local Bun, and scripted replies.
