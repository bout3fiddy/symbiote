# Symbiote CLI

`symbiote` runs verification rounds on local Git checkouts and remote Git URLs. `--json` writes one JSON object per line to stdout and errors to stderr. Project commands take an optional `TARGET` (default `.`), either a local Git checkout path or a supported URL.

## Targets and URLs

Supported URLs are `https://`, `ssh://`, `git@host:path`, and `file:///absolute/path`. Use standard Git credential helpers or SSH keys, and never embed credentials or tokens.

Local paths use current `HEAD` without fetch. URLs create or reuse a managed clone under `~/.symbiote/repos/` keyed by exact URL (override base with an absolute `SYMBIOTE_HOME`). Before each live round, Symbiote fetches and updates via fast-forward only without discarding local changes or divergence. `status`, `land`, and `acknowledge` accept the same path or URL.

## [Learning from repairs](learning.md)

`prepare` · `policy` · `learn` · `coverage` · `inbox` · `inspect` · `feedback` · `report`

## login

```sh
symbiote login
```

Install the `boat` CLI from [Boat](https://boat.dev/) and set `BOUNDLESS_API_KEY` from [Boundless](https://inference.boundless.network/). `login` is interactive without `--json`, checks the key locally, and runs `boat login` without contacting Boundless or saving the key. Authenticated Boat users can skip it.

## attach

```sh
symbiote attach . --dry-run
symbiote attach https://github.com/owner/project.git --dry-run
symbiote attach . --once --runtime rust
symbiote attach . --rounds-per-day 4 --interval 900
```

`attach [TARGET]` watches a checkout in the foreground on a named branch with at least one commit. The Git worktree stays untouched by default.

- `--dry-run` builds a temporary snapshot, prints the plan (showing runtime choices when ambiguous), and exits without file edits or provider calls. URL dry runs clone the default branch into a temporary directory, contact Git origin only, delete the clone afterward, and perform no remote writes.
- `--once` runs one round or skips if daily budget is spent.
- `--runtime NAME` overrides ambiguous detection (`bun`, `node`, `python`, `rust`, `go`, `zig`). Committed `.symbiote.json` must agree.
- `--interval SECONDS` waits after each round (default `900`, `60` to `86400`).
- `--rounds-per-day N` sets the UTC daily cap per checkout (default `6`, `1` to `48`). Rounds consume a slot before dispatch with no monetary cap, refund, or automatic replay.
- `--agent PATH` runs a trusted local executable after review branch creation.
- `--auto-land` fast-forwards a clean original branch at the base commit. Without `--agent`, the flag alone permits landing. With `--agent`, the agent must also reply `land`.

Otherwise, verified commits stay on `symbiote/<id>-<short-commit>`. Proposals and auto-land never push. `Ctrl-C`, failed baselines, and provider errors stop the loop. Interrupted work locks out new rounds until acknowledged.

## Runtimes and verification

Symbiote discovers Bun, Node.js (JavaScript and TypeScript), Python, Rust, Go, and Zig automatically, and reads committed `.symbiote.json` for custom projects. See [verification profiles](profiles.md) for detailed recipes and native probes.

Uploads include committed files only (excluding `.git`, history, staged edits, untracked files) up to 25,000 files and 128 MiB. Symlinks, submodules, `node_modules`, and credential filenames like `.env*` and `*.pem` are rejected. Path filtering cannot detect embedded secrets.

Symbiote prioritizes files unvisited at the current revision first, guided by recent changes, Git repair history, feedback, and outcomes. Each selection takes one main file up to 48 KiB and at most two companion files up to 48 KiB each. Command arrays run on Boat only inside disposable `boat run --no-env` sandboxes with network access using the full tracked snapshot. Passing baseline checks are cached by HEAD and runtime, except when replaying past repairs for the current target. Use trusted code cleared to share.

Symbiote uploads the full tracked committed snapshot to Boat, and path excludes do not redact that snapshot. Boundless receives the target file, an optional test file, up to 2 related source files, relevant rule text, outcome counts, and evidence. When runtime detection is ambiguous on a live round, Boundless may also receive runtime choices, manifest names, and file counts to pick one runtime, never shell commands. Rounds use up to 3 Boat runs and 5 Boundless requests including discovery, both billable.

A patch must fail the same native probe assertion 3 times on original code, pass the probe 3 times on the patch, pass checks, pass independent model judgment of the defect, and pass review by a model other than the author. The probe is excluded from the commit.

## status, land, and acknowledge

`status [TARGET]` prints checkout path, `state_dir`, `rounds_today`, `active`, and the 50 latest runs. With `--json`, `attach` emits `reserved`, `dispatch`, `finished` (`run.outcome`), and `budget`. Inspect proposals via `git show <commit>` (`run.proposal.commit`) and `proof-<id>.json` in `state_dir`.

```sh
symbiote status .
symbiote status https://github.com/owner/project.git
```

`land ID [TARGET]` fast-forwards a ready proposal permitted by current policy on a clean original branch at the base commit. For URLs, it checks the upstream tip again before landing. It never pushes.

```sh
symbiote land 7 .
```

`acknowledge ID [TARGET]` clears an interrupted run so `attach` can resume. Inspect `status`, local branches, and provider history first to distinguish a live run from an interrupted one. It never retries or refunds. Never use it to bypass uncertainty.

```sh
symbiote acknowledge 8 .
```

## Agent integration

```sh
symbiote attach . --once --agent /absolute/path/to/examples/hold
```

Symbiote runs the trusted executable in the project root after creating the review branch, writing one JSON object to stdin before closing it. Read stdin to EOF. The agent hook receives the run details, candidate, ordered companion path array, and guidance. One-based slots reference entries in that ordered companion path array.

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
symbiote simulate --seed 42 --runs 1000
symbiote simulate --fixture
symbiote simulate --fixture --runtime go
```

`simulate` runs offline with no provider calls. Defaults are `--seed 42` and `--runs 1000` (`1` to `1000000`). `--fixture` creates a disposable Git repository using scripted replies and real toolchains, defaulting to Python 3 and Git. Passing `--runtime` uses that profile's local compiler or runtime plus Python 3 and Git, separate from routine live run requirements.
