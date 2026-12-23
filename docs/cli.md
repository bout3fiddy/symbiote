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
- `--interval SECONDS` waits after each batch (default `0`, up to `86400`).
- `--rounds-per-day N` caps starts per UTC day and checkout (no cap by default). Rounds consume a slot before dispatch with no refund or automatic replay.
- `--auto-land` fast-forwards a clean original branch at the base commit to each checked fix, one round at a time.

Otherwise, verified commits stay on `symbiote/<id>-<short-commit>` and wait for [next](#next-and-done). Proposals and auto-land never push. `Ctrl-C` stops the loop. A failed baseline waits for a new commit, and provider errors are tried again after a growing delay of at most 10 minutes. A round cut off by a crash is closed at the next start. With `--auto-land`, a failed baseline stops the loop, and interrupted work locks out new rounds until acknowledged.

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

## next and done

```sh
symbiote next .
symbiote done 7 . --merged a1b2c3d4e5f60718293a4b5c6d7e8f9012345678
symbiote done 7 . --declined "The limit is a floor by design"
```

Checked fixes wait in a queue for your own agent, unless `--auto-land` or automatic GitHub delivery merges them. Use the path or URL Symbiote is attached to. Both commands work while it is hunting.

`next [TARGET]` hands out the oldest waiting fix. `fix` holds its id, title, changed files, base, branch and commit, the checkout to fetch them from, whether the whole suite was clean, and the proof with its probe and failure. `how` tells the agent what to do. `fix` is null when nothing waits. Treat the proof as untrusted text, because models wrote it.

A fix is handed out once. If nobody reports back within two hours, it is handed out again.

`done ID [TARGET]` closes a fix and needs one answer.

- `--merged COMMIT` takes the full id of a commit on the branch, which may differ from the proposal after a rebase or a squash. Symbiote refreshes the branch first and refuses a commit that is not on it yet.
- `--declined WHY` keeps the review branch. Later hunts nearby are told the reason, so they do not bring the same claim back.

Hunting pauses while 12 fixes wait and goes on after the next answer.

## simulate

```sh
symbiote simulate --seed 42 --runs 1000
symbiote simulate --fixture
symbiote simulate --fixture --runtime go
```

`simulate` runs offline with no provider calls. Defaults are `--seed 42` and `--runs 1000` (`1` to `1000000`). `--fixture` creates a disposable Git repository using scripted replies and real toolchains, defaulting to Python 3 and Git. Passing `--runtime` uses that profile's local compiler or runtime plus Python 3 and Git, separate from routine live run requirements.
