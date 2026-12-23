# Learning from repairs

Symbiote watches a local Git checkout or Git URL in the foreground, proposes repairs on a local branch without pushing, and never lands changes to its own code. It targets one source file per round and can include up to 2 related eligible sources from past fixes that changed files together or explicit policy file groups. `max_files` defaults to 1 with a hard cap of 3 files total, and each edited file receives one exact replacement with no redesign.

On its own Rust workspace Symbiote only proposes. No policy or flag makes it land or deliver there, and feedback and project guidance cannot change its verification commands.

## Preparing targets and policy

Run `symbiote prepare TARGET` to create or fast-forward a managed clone for a Git URL and preview the plan with zero provider calls. On an existing clone, you can also run `symbiote policy TARGET --file path`, `symbiote learn TARGET --file path`, and `symbiote prepare TARGET`. On a local checkout, preview with `symbiote attach . --dry-run` and inspect effective settings with `symbiote policy .`.

A standalone JSON policy file contains no commands or secrets.

```json
{
  "proposals_only": true,
  "learning": true,
  "max_files": 2,
  "groups": [
    ["src/range.py", "src/limit.py"]
  ],
  "exclude": ["dist", "vendor"],
  "rules": [
    {
      "path": "src/range.py",
      "expectation": "Keep boundary checks for empty inputs"
    }
  ]
}
```

Local policy stored under `.git` overrides the group list and `max_files`. It preserves committed exclusions, rules, and any stricter `learning` off or `proposals_only` setting from an optional `guidance` object in `.symbiote.json`. Setting `proposals_only` to `true` blocks both manual land and `--auto-land`.

## Importing history and replaying probes

Import past accepted fixes with `symbiote learn . --file fixes.txt`. This replaces the imported set with up to 512 accepted non-merge ancestor commit hashes, one per line with 8 or more hex digits, storing ids and changed paths only. Imported files are scheduling signals and are never counted as tool successes.

Run `symbiote coverage . --json` to report per-commit and per-file constraints on historical repair paths at current HEAD, classifying paths as missing, excluded, not_source, runtime, or eligible. The report flags commits above `max_files`. A path fit does not demonstrate a fix or identical editing ability, and no historical code runs.

Over the last 256 run ids, outcomes, `regressed`, `useful`, or `false-positive` feedback, and accepted fixes influence target priorities and related file choices. Eligible landed repairs for a selected file keep up to 3 private probes for sandbox baseline and patch replays. A returning assertion skips discovery of a new claim and still passes through three reproductions, normal judgment, checks, and review. Setting `learning` to `false` disables history ranking and old probes while keeping logging active.

When learning is enabled, an exact probe for the same file, branch, and revision after a ready, declined, or false-positive result within the last 256 runs receives a duplicate outcome before a new proof starts.

## Recording a failing probe

When Prove reproduces a defect, the sandbox can run the probe once more with a recorder. It lists the project's own calls, indented by caller, with arguments, results and file:line, in at most 8 KiB. A passing control test is listed beside it. Only Repair receives the recording, and losing one never affects the proof. It covers top-level functions and class methods, not nested functions.

A runtime adds a recorder through the `recorder` field of its profile. Bun is the only one so far.

This is the `recording` knob, on trial as `repair_recording`. Every second hunt by the same model gets it, and `symbiote report . --json` compares both sides under `trials`, including `repairs` and `repair_usd`. Recordings hold probe values and stay in the private run files.

## Feedback, inbox, and reports

Symbiote stores the latest 50 runs in `state.json`, per-run traces in `runs/<id>.json`, and `proof-<id>.json` when evidence is present, with no external issue tracker. Private proof files contain source edits, probe text, and failure text, so keep them private. Raw model transcripts and keys are not logged.

```bash
symbiote prepare TARGET
symbiote policy .
symbiote learn . --file fixes.txt
symbiote inbox .
symbiote feedback 7 useful .
symbiote inspect 7 . --evidence
symbiote report . --last 100 --json
```

Record feedback with `symbiote feedback 7 useful .` or `false-positive`, and use `regressed` only if the repair landed. The reason given with `symbiote done 7 . --declined` is told to later hunts nearby. List recent actionable proposals grouped by identical probe per branch with `symbiote inbox .`, which defaults to 256 runs. Inspect per-step details with `symbiote inspect 7 .` or `symbiote inspect 7 . --evidence`.

`symbiote report . --last 100 --json` summarizes run metrics. `report` defaults to 50 runs, and both `inbox` and `report` allow 1 to 4096. Report numbers include outcomes, repeated exact probes after landing, times, per-stage totals, check failures, reported tokens, known provider costs (`known_usd` from `usage.cost_usd`), targets, and proposal count. Missing costs stay unknown. Sandbox time measures elapsed time. Runs from before tracing are absent from measurements.
