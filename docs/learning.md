# Policy and learning

You steer Symbiote with a policy. The rest it learns from its own rounds and from what you report back.

## Policy

```sh
symbiote policy . --file policy.json
symbiote policy .
```

The first command stores a policy in `.git/symbiote`, the second shows what applies. Storing one needs a moment when no round is running, so stop `attach` first. The same goes for `feedback` and `learn` below.

```json
{
  "max_files": 2,
  "include": ["src"],
  "references": ["docs/protocol.md"],
  "exclude": ["src/vendor"],
  "rules": [
    {"path": "src/range.py", "expectation": "An empty input gives an empty range, never an error"}
  ],
  "areas": [
    {"path": "src/auth", "weight": 4, "focus": "Sessions end when a user is removed. Attack: a token that outlives its user."}
  ],
  "groups": [["src/range.py", "src/limit.py"]]
}
```

| Setting | Meaning | Default |
| --- | --- | --- |
| `include` | Folders and files to hunt in. A fix may change nothing else, so leave out only what must stay as it is. | Everything |
| `exclude` | Never hunted, changed or shown to a model, unless `references` or `hardening_paths` also covers it. The sandbox still gets them. | None |
| `references` | Files models may read but not change | None |
| `rules` | What must hold in a file or folder, up to 64. The first 8 that match a file count. | None |
| `areas` | `weight` from 1 to 5 brings a file or folder up more often. `focus` tells every model what matters there, and the first matching area with a focus counts. `files` names files that belong to it. | None |
| `groups` | Files that belong together and may be fixed together | None |
| `max_files` | How many files one fix may change, up to 64 | 1 |
| `proposals_only` | Blocks `land` and `--auto-land` | `false` |
| `learning` | `false` turns off everything described under [Learning](#learning), but rounds are still recorded | `true` |
| `retain_regression` | Commits the test for the bug along with the fix | `false` |
| `hardening_paths` | Test files and formal specs a fix may add to, but only after their last line of code. Naming one also lets models read every other test file. | None |
| `mutation_verify` | A command to run in the sandbox when a fix adds to those files | None |

A rule or focus can be up to 320 bytes. Short and concrete works best, with what must hold and how someone could break it.

A rule can also name a test that starts your real server. Hunters then copy its setup and attack from outside, as a stranger or a guest would.

To share a policy with everyone who works on the project, commit it as the `guidance` object in `.symbiote.json`. A stored policy then replaces it, except that `exclude` and `rules` add up and the stricter `learning` and `proposals_only` win.

On its own code Symbiote only proposes. No policy or option changes that.

## Learning

Symbiote looks back over up to 2,048 rounds.

- **Where to look.** Changed files come first, except where Symbiote's own fixes changed them. After that, files with more bugs per hunt come up more often, and older results fade. Every fourth round ignores recent changes and visits a neglected file.
- **What to look for.** Each hunt looks for broken behavior or for security gaps. If the file still waits for the other kind, the same conversation goes on to that.
- **Where else.** Once a bug is confirmed, its hunter searches your other files for the same mistake. What turns up there goes first, the most serious before the rest.
- **Which model does what.** No model has a fixed job. Those that find more real bugs hunt more often. Judges and reviewers are ranked by how much bad work they stopped and how much good work they let through. Price only decides between models whose results are equally good, as far as the numbers can tell. What counts is what became of the fix later. A result counts half as much after a week, and the second vote now and then goes to a model with few tries, so new ones get their chance. When a model fails in the middle of its work, the next best one takes over. Only who writes the fix is still set in `knobs.rs`, until the trial under [Recorded calls](#recorded-calls) is over.
- **What is known.** Hunters are told what was fixed here, what was refused and why, and what is still open. The same claim is not brought twice.
- **What must stay fixed.** The tests of earlier fixes, up to 24 for a file, run again before Symbiote looks at that file and with every new fix there. A test that gave no result twice in a row is left out.

### Reporting back

`symbiote done` is the most useful report. For anything else there is `feedback`:

```sh
symbiote feedback 7 useful .
symbiote feedback 7 false-positive .
symbiote feedback 7 regressed .
```

`regressed` is for a merged fix that broke something.

### Learning from your history

```sh
symbiote learn . --file fixes.txt
symbiote coverage . --json
```

`learn` takes up to 512 commit ids of earlier bug fixes, one on each line, and remembers which files they changed. Files that needed fixes before come up more often. `coverage` shows which of those files Symbiote could work on today and why it could not touch the others. Neither calls a service.

## Records

```sh
symbiote inbox .
symbiote inspect 7 . --evidence
symbiote report . --last 100 --json
```

`inbox` lists what needs you, `inspect` shows one round step by step, and `report` adds up outcomes, times, tokens and cost. Unknown costs stay unknown. Under `standings` it lists for each job and model how many tries were right and what all of them cost, failed ones included. That covers only the rounds you ask for with `--last`. The choice of a model goes by the whole record, where recent rounds count most.

Everything is in one SQLite database, `.git/symbiote/symbiote.db`: what is under way, every round with each of its steps, and the test, the failure and the fix. Any SQLite tool can read it. Conversations with models and keys are never written to disk.

### Recorded calls

When a bug is proven, the sandbox can run the test once more and record the project's own calls. The recording lists them indented by caller, with arguments, results and places in the code, in at most 8 KiB. The calls of a case that passes are listed beside them. Only the model that writes the fix sees the recording, and losing one never changes the proof. It covers top-level functions and class methods, but no functions inside functions.

Bun is the only runtime that records so far. Another one gets it through the `recorder` field of its profile.

This is the `recording` knob, on trial as `repair_recording`. Every second hunt by the same model gets a recording, and `symbiote report . --json` compares both sides under `trials`, including `repairs` and `repair_usd`. Recordings hold values from the test and stay in the round's private file.
