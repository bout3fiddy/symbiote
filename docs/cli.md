# Command reference

Most commands take a `TARGET`, the path of a local checkout (default `.`) or a Git URL. `attach`, `login` and `app` print short lines of text, while the other commands print JSON. Passing `--json` outputs one object per line for scripts, and errors go to stderr.

| Command | What it does |
| --- | --- |
| [`attach`](#attach) | Hunts and repairs, round after round |
| [`add`, `bug`, `rows`](#add-bug-and-rows) | Adds a row of your own at any step, and shows what became of it |
| [`next`, `done`](#next-and-done) | Gives out a checked fix, and records the report on it |
| [`mark`](#mark) | Changes the harm, security mark or action of rules and books |
| [`redo`](#redo) | Gives a merged fix the test it lacks |
| [`refuse`](#refuse) | Says that a row is wrong, whatever kind it is |
| `status` | Running and cut-off rounds, waiting fixes and the 50 latest rounds |
| `pause`, `resume` | Lets the steps at work end and starts nothing after them, even after a restart, until `resume`. `pause` answers at once with the runs still `at_work`; ask again until there are none. Only merges go on. |
| `inbox`, `inspect`, `report` | What needs you, one round in detail, and the numbers |
| `app` | The [dashboard](app.md) |
| `budget` | Model money left now and today |
| `login` | Checks that the model key is set (without testing whether it works) and that this machine can make copies |
| `policy`, `learn`, `feedback`, `coverage` | [What to look at, and what to learn from](learning.md) |
| [`land`](#land) | Fast-forward to a fix |
| `prepare` | Clones a URL ahead of time and prints the plan, free of charge. Needs a moment when no round is running. |
| [`advisories`](#advisories) | Checks locked dependencies for known security holes |
| [`simulate`](#simulate) | Tests Symbiote itself, offline |
| `replay` | Runs one paid hunt on a file at an old commit, to compare models |
| `connect`, `review`, `verify`, `notify` | [Delivery to GitHub](#delivery-to-github) |

## Targets

A URL can be `https://`, `ssh://`, `git@host:path` or `file:///absolute/path`. Git signs in the way it always does, with its credential helpers and SSH keys. Never put a password or a token into the URL.

A local path is used as it is, at `HEAD`. Symbiote never fetches it and leaves the working tree alone.

A URL gets a clone of its own under `~/.symbiote/repos/`. Symbiote fast-forwards it before every batch of rounds, every five minutes during one, and for `prepare` and `done --merged`. It stops at local changes or a diverged branch instead of discarding them.

## attach

```sh
symbiote attach . --dry-run
symbiote attach . --once --runtime rust
symbiote attach https://github.com/owner/project.git --hunts-per-day 8
symbiote attach . --usd-per-day 2
```

| Option | Meaning |
| --- | --- |
| `--dry-run` | Prints the plan and stops. No service is called. A URL is cloned to a temporary folder that is deleted afterwards. |
| `--once` | Runs at most one round. A round that searches writes down what it found, and the next rounds prove and fix it. It ends without one when nothing is left to look at, or when fixes or money say wait. |
| `--runtime NAME` | Picks which [runtime](profiles.md) to use when several fit. |
| `--hunts-per-day N` | Starts at most this many hunts per UTC day, for example 8 hunts a day. Hunts for a bug you report do not count and never wait. When the number is reached, it still reads your documents, looks for the files behind each rule, and finishes the bugs it knows. There is no limit by default. |
| `--usd-per-day N` | Sets a positive dollar limit for this project per UTC day. At the limit, automatic steps including reading documents, deriving rules and finding files wait. Steps in progress finish and work you request by hand can still start. There is no project spending limit by default. |
| `--interval SECONDS` | Waits this long after a batch without a ready fix. |
| `--auto-land` | Fast-forwards your branch to each checked fix, one round at a time. |

`--auto-land` advances the branch only while your checkout is clean, still at the commit the fix was made for, and every check passed; otherwise the fix stays in the queue. Use it with a local path, because with a URL it advances only Symbiote's own clone and the next commit on the remote then stops `attach`. No human reviews the fix first, so use `--auto-land` only where you trust the project's tests and dependencies. Symbiote never lands changes to its own code.

Neither proposals nor `--auto-land` push anything.

Symbiote pauses by itself:

- while 12 fixes wait in the queue
- when the allowance is used up, until it refills or the day ends; what asks no model goes on, such as tests, proofs and the delivery of a finished fix
- when the reply to a request got lost, only for that round, until its price is known
- when a service fails, for up to ten minutes at a time

A bug stays in line until its fix is merged or declined, or until its file or runtime is gone from the project. While another runtime is in use, the bug waits. When reviewers first refuse a draft, the writer whose second drafts have paid best so far finishes it, with the draft, every objection and the first writer's notes; for one bug in four, and when too few other models would remain to review, the first writer goes on, so that both ways can be compared. Low, medium, high and critical bugs get up to two, three, four and five rounds respectively, with the same number of drafts per round. The corresponding spending thresholds are $0.75, $1.50, $6 and $12. Symbiote checks spending before retrying a draft and at the end of a round. At the end of a round it also counts the drafts that reviews have refused since the last approval of each round: at two, three, eight and sixteen of them the bug gets no further round. A review that calls the bug itself unreal is not counted, and a reviewer that refused a draft does not take it over. A bug that rests is not listed again when another search finds the same test. A failed project check on an approved fix allows one extra round. After the last round, or once the money is spent, Symbiote lets a proven bug rest: for four days, and twice as long after each round beyond the third. Then it runs the bug's test again. If the test passes, the bug is gone and nothing is paid; if it fails, the bug gets another round. A bug you refused stays closed. If the next piece of work cannot start, Symbiote takes the item behind it. It tries again after ten minutes, and after forty each further time. After three failures to start in a row it gives up on the item; for a low, medium, high or critical bug the limit is two, three, four or five. Rounds that did start do not count toward that limit.

Up to three proven bugs share one draft, one review and one merge when they are in the same file, or in the same folder and found by the same rule. Each keeps its own round, test and verdict: a bug whose part is refused goes back alone, and the others go on. While a fix to a file is under way, further bugs in it are still proven and judged. After approval, a bug waits only while another bug that could join it is being proven or judged. The wait ends when three are together or when any member reaches its limit, measured from its first proof even after a restart. The limit is 60 minutes for low and medium bugs and 30 for high bugs. Reported bugs start at once. A critical bug and an update start at once and alone. With `--once` and `--auto-land` nothing waits.

To switch versions, run the new binary with the same `attach` arguments plus `--take-over`. Keep both processes alive. The old controller stops scheduling, finishes its current steps and exits. The new one fills free places and resumes each run as its previous step ends. Both use the same request ledger. See [switching a service](../boat/switch.md) for systemd and compatibility checks.

Every step of a round is saved along with the step that comes next. When a round is cut off by a crash, a restart or a failing service, it resumes at the same step under the same number without repeating or paying again for finished steps. When Symbiote is stopped, it begins nothing new and lets go of the project at once, but ends the steps it has begun: requests that are already running may take up to ten more minutes, so that no paid answer is lost. Another `symbiote attach` can start in the meantime and takes over everything else. After a restart it resumes at once; after a service failure it waits one minute and then ten.

A step that is cut off three times in a row ends the round, and so does a failure before any bug is found (in which case another model looks at the file). When the default branch has advanced and a finished fix is re-checked, those checks are saved and resumed the same way. When it changes the files of a fix that brings its own test before that fix is checked for the first time, the checks run on the new version at once, as long as the fix still fits there.

If a request's price never becomes known, that round ends for good because Symbiote cannot tell what it spent; the bug it found stays in line, and a new round continues from there without a second hunt.

## add, bug and rows

```sh
symbiote bug "I asked for 12 with a limit of 9 and got 12 back, it should be 9" .
symbiote add invariant "A number never gets past the limit" .
symbiote add files "A number never gets past the limit" . --file src/range.ts --file src/show.ts
symbiote add proof "12 with a limit of 9" . --parent 34 --file src/range.ts --test limit.test.ts
symbiote rows .
```

Symbiote works in steps, and each step takes rows of one kind and adds rows of the next. `add KIND "words"` puts a row of your own in line at any step, ahead of what Symbiote found by itself. Bugs that already have a test are finished before it, unless your row is a `bug`. The rows that follow from yours keep its place. `bug` is short for `add bug`.

| Kind | The words | What else it needs | What happens next |
| --- | --- | --- | --- |
| `project` | The path of a document, or `.` for the full application | Nothing | It is read for what the program promises |
| `behaviour` | Something the program promises | Nothing | Invariants are worked out from it |
| `invariant` | What must always be true | Nothing. `--parent` specifies the behaviour it follows from. | The files behind it are looked for |
| `files` | What must always be true there. With `--parent`, how the files work. | `--file` for each file, 1 to 12, the likeliest first. `--parent` specifies the invariant; without it, the words become one. | They are read together and tested for a way to break it |
| `bug` | What someone did, what happened, and what should have happened | Nothing. `--file` specifies the file you suspect, `--test` a test of up to 32 KB that fails because of the bug and stands beside that file. `--parent` specifies the merged fix it came with, or a [disputed invariant](#refuse) that is right. | The files are looked for, then the bug. With a test, both are skipped. |
| `proof` | What the test shows | `--parent`, a bug that has no test yet, and `--test`. Include `--file` if the bug specifies none. | The test is run, then a fix is written |
| `fix` | What the patch does | `--parent`, a bug that has a test, and `--patch`, the output of `git diff` | It is tested and reviewed like any other fix |
| `approval` | That you have read the fix, and what you make of it | `--parent`, a fix written by a model and not reviewed yet | Once the tests have passed, no model reviews it |

Words alone cannot stand for files, a test or a patch: those three have to be given. An approval has to specify its fix, and `rows --kind fix --all` lists them all. A proof only counts once the test is seen to fail, so `add proof` gives the test to the bug and shows the bug's row. If the [policy](learning.md) has `retain_regression`, the patch has to add a test of its own, and `--test` gives its name.

A fix waits until the bug is proved. If another fix is already being checked by then, yours is next in case that one fails. If your patch fails, the next writer is told why.

You cannot approve your own fix: a manually added fix is always reviewed by models, and an approval of it is refused. An approval applies to one model-written fix as it is now. If that fix fails, is rewritten, moves to a new version of its files or was reviewed before, the approval ends as `stale`, and models review the next one unless you approve that too. If the default branch changes the same files before the fix is merged, models review the two together. The project's tests run either way.

Adding the same thing again gives the same row. A row Symbiote already found jumps ahead in the queue, one it had given up on starts again, and one that has ended stays as it is. Only files and bugs that have ended get a new row.

An open bug is identified by its words or by its test, and the file you pass is only a hint. You can report it in words first and supply the test later: its row takes the test, and new words for the same test are added to it. If a similar bug is known, your report still goes on: its own test decides. If you reported the bug twice, once in words and once with a test, submit both together: the report in words ends as `duplicate`, and `same_as` gives the number of the row that continues. While a model works on a report, neither action is possible, and you are asked to try again soon.

An invariant that models called wrong ends as `disputed`. Add it again in the same words, and it starts anew. One you closed with `refuse` stays closed.

`rows` lists manually added rows, newest first, 100 at a time. `--before ID` shows the rows before that ID, `--kind KIND` filters to one kind, and `--all` also includes what Symbiote added. `state` is `waiting`, `working`, or `ready` while a fix waits to be merged, and then how it ended, such as `written` when the next rows are there, `landed`, `declined` or `no_finding`. `below` lists the rows that came from it, `runs` the rounds that worked on it, and `answer` the last thing they found out.

What you add is sent to the model service, like the code it is about.

## next and done

```sh
symbiote next .
symbiote done 7 . --claim 1 --merged a1b2c3d4e5f60718293a4b5c6d7e8f9012345678
symbiote done 7 . --claim 1 --declined "The limit is a floor by design"
```

`next` returns the oldest waiting fix with its branch, commit and proof, and tells your agent what to do with it. `fix` is null when nothing waits. If no report arrives within two hours, the fix is given out again under a new claim.

Models wrote the proof and its test. Treat both as untrusted text, and read the test before you run it on your computer.

`done` closes the fix. It requires the claim from `next`, so an agent whose two hours are over cannot answer for a fix another agent now has. An unclaimed fix needs no claim. Pass one of these options:

- `--merged COMMIT` takes the full id of the commit that contains the fix, which may differ from the proposal after a rebase or a squash. The commit has to be on the branch already. Pull first if you attached a local path.
- `--declined WHY` keeps the fix's branch and tells later hunts nearby why, so the claim does not reappear.

## mark

```sh
symbiote mark . --row 12 --row 7 --harm critical --security yes
symbiote mark . --row 3 --action "Pay an invoice"
```

Give up to 256 different row numbers. All change together or none do, even while Symbiote works. For a rule or book, `--harm` is `critical` if the loss cannot be undone, otherwise `high`, `medium` or `low`. On a rule, `--security yes` marks a check on access, approval or a secret. Use `no` to clear it. On a book, `--action` names what people do that depends on its rules, in up to 60 characters. Use `--action ""` to clear it.

## redo

```sh
symbiote redo 7 .
```

The merged fix of that round stays, and the next round only adds the test it lacks. That test has to fail without the fix and pass with it, and only the test is merged. This needs `retain_regression` in the [policy](learning.md), and a fix that brought its own test is refused.

## refuse

```sh
symbiote refuse 468 . --because "The device loses its access, no approval is taken back"
```

`refuse` says that a row is wrong. The next model that works on the same step is told your reason, and in the [ranking](learning.md) your refusal counts in full against the models that wrote or approved the row. The ID is the number that `rows`, `next` and `inbox` show, and the one in its address in the app. What follows depends on the kind of row:

- **A fix that waits to be merged.** It is not merged, its pull request is closed, and the next round looks for another fix. The next writer gets your reason, and the reviewers check every new patch against it. The same patch is never accepted again. The round does not use up one of the three a bug gets, but its cost counts: once $1.50 is spent, Symbiote lets the bug rest. The answer includes the bug, so you see whether work on it continues. You can pass the number of the fix or of its approval.
- **A merged fix.** It stays on your branch and counts as wrong. Report what is wrong with it as a bug of its own, with `--parent` and the number of the fix: `symbiote bug "It comes back when you reload" . --parent 1781`. That bug gets its own proof, fix and test. Once its fix is merged, the first one counts as wrong by itself, so you don't have to refuse it as well.
- **A fix that was approved but never merged**, because you closed its pull request or reported it as `--declined`. It counts as wrong, and nothing else changes.
- **A bug or its proof.** The bug is closed, together with a fix that waits, and later hunts are told your reason. A merged fix stays. If the bug ended as `disputed`, the command names its invariant, which is what you have to decide on.
- **The files of an invariant.** Symbiote stops hunting there, and the next model looks for other files. It is not told your reason, and the model that chose the files is not blamed.
- **A behaviour or an invariant.** Symbiote stops hunting there. A bug that was already found there continues until you refuse it, too.
- **A report or a fix of your own.** It ends, even if no model has started on it. If it was a fix, models write another one.

While a model works on a row or its fix is being merged, the command asks you to try again soon. The same goes for a fix whose pull request cannot be closed because GitHub does not answer: nothing has changed then.

If the sentence of an invariant came from a formal spec, the next model writes a new one for the same formula and is told your reason. When the second sentence for a formula is also refused, there is no third.

Models also check each other. The model looking for files reads the sentence against the spec first, and two judges can check it against its source. They have to quote both the words of the sentence and the words of the source that say something else, and Symbiote verifies that both quotes exist. A model never closes an invariant for good: when no new sentence follows, it ends as `disputed`. Symbiote stops hunting for it, and `inbox` lists it with the reason until you `refuse` it or `add` it again.

Sometimes the sentence says what its source says, but another document or a test of the project says otherwise. Then both the bug that was found and the invariant end as `disputed`: Symbiote neither hunts for it nor rewrites it, and `inbox` lists the round. The judges have to quote both, and the conflicting source has to be a document or a test rather than program code.

You decide which source is correct. If the source of the invariant is wrong, use `refuse` with `--source-is-wrong` and correct the source yourself. Until then, no model writes a new sentence. If the code is wrong, say that the invariant is right, and the bug that was found is fixed:

```sh
symbiote bug "The limit counts, also while somebody types" . --parent 52 \
  --overrules "src/range.test.ts:a number may pass its limit for a moment"
```

`--parent` specifies the invariant. It is valid again, and work on the bug continues with the test it has, or with a better one from `--test` beside its `--file`. Every model that works on it is told your words. If you reported the same bug on its own before, with the same words and a test, that report continues below the invariant with everything that was done for it, even if it is already fixed, and the bug that was found ends as `duplicate`.

`--overrules FILE:NAME` specifies an existing test that expects the opposite. Repeat it for more tests, up to 32 KB of tests in all. It works for every bug you report, with or without `--parent`. Copy the name exactly as it is in the code. It must appear only once in the file, at the start of a test such as `test('NAME', …)` or `it('NAME', …)`. You can name a test in any tracked file, even one a fix may not normally change. In such a file, nothing but the test you named may change. Symbiote refuses the name if it can't tell for sure where the test begins and ends, for example when two tests share a line or a string in the test holds a single bracket.

The fix then rewrites that test in its place, and models are told that you decided against the old one. The new version keeps the name, fails without the fix and passes with it, and the full suite passes afterwards. A test that is not part of the project's own test run, such as a browser test, is not run here. Both reviewers read the change to it, and the checks on GitHub have to pass before the merge. All other tests stay as they are.

Your decision applies to the text you read: once somebody changes that test or the invariant, or the fix is merged, no fix may rewrite the test any more. If that happens before there is a fix, `rows` says so in the `note` of the bug. The same command with another list replaces the names, and a finished fix that rewrites a test you no longer name is not merged. Without the option, the names stay. With `--parent`, the command also gives a bug that ended without a fix one more round.

## land

`land ID` fast-forwards a clean checkout to a waiting fix whose full test suite passed, while the branch is still at the commit the fix was made for. It never pushes, and it needs a moment when no round is running, so stop `attach` first.

## Files and variables

| Name | Meaning |
| --- | --- |
| `BOUNDLESS_API_KEY` | The model key. Symbiote never saves it or passes it to another program. |
| `~/.symbiote/budget.json` | The model keys in use and what each may spend, see [Spending](#spending) |
| `~/.symbiote/ledger.db` | Every request to a model with its round and its price, and what is left of the allowance |
| `SYMBIOTE_HOME` | An absolute folder to use instead of `~/.symbiote` |

A running `attach` reads the limit again before every batch. When it sleeps because the day's money is gone, `symbiote notify .` makes it look again.

A project's own records are in `.git/symbiote`. They contain code and failure details, so keep them private. Symbiote does not delete old records or `symbiote/…` branches.

## Spending

Use `attach --usd-per-day 2` to give one project a daily allowance of $2 across all keys. `status` shows `usd_today` and `controller.usd_per_day`. The total counts requests started since midnight UTC, including manual work. Each open request counts as $0.25 until its deadline or settlement, whichever comes first. A later charge counts toward the day the request started. A refusal costs nothing. Restarting the service keeps the total. Leave off the option to remove the project limit.

Automatic work gets the project's share of available places, rounded up. For example, $2 out of $20 with eight places gives the project one place. A step can make several requests, so its final cost can take the total over the limit. The shared limits below still apply to every request.

Three eighths of a project's places, rounded down, go to hunting first: reading rules, finding files, searching them, proving what was found and judging the proof. While a hunt waits, a place that comes free goes there until that share is in use. Hunting may use more when no begun fix waits, and fixes may use the share when no hunt waits. Bugs rated critical, updates that close a known security hole and new checks of finished fixes come before both, but every fourth start goes to other work if any waits, by turns to hunting and to fixes. With too few places for a share, hunting still gets that turn. No step at work is stopped for this.

The total can lag by one batch of concurrent steps and can undercount if the shared ledger drops older charges after 200,000 newer requests in one day, including when another service runs an older version.

Set your own limits in `~/.symbiote/budget.json`. They cover model use for every project on this computer; a day starts at midnight UTC.

```json
{
  "BOUNDLESS_API_KEY": {"usd_per_day": 20, "requests_at_once": 8},
  "BOUNDLESS_API_KEY_2": {"usd_per_day": 180, "requests_at_once": 24}
}
```

Each entry is an environment variable that holds a key; its name begins with `BOUNDLESS_API_KEY`. `usd_per_day` goes from 0.5 to 240 and is 5 if left out, `requests_at_once` goes from 1 to 32 and is 8. Set it to what the plan allows. Without the file, `BOUNDLESS_API_KEY` is used with these values. Start `attach` again after adding a key.

With several keys, a request goes to the one with the largest share free, and a round stays with its key while that has room. Every key has its own account: when one is refused, spent, full or missing, the others go on. The account belongs to the name, so give a new key a new name.

Symbiote counts with the prices in its code and sends no more requests once the limit is reached. Requests already under way can go slightly over it. A key starts with $3 and gets $3 more each hour, or a 24th of a daily limit above $72, so a small limit can be used up within the first hours. `symbiote budget` shows what is left today.

Every request gets its own row in `~/.symbiote/ledger.db`, with its round and its price. When a reply gets lost, its money stays reserved and that round sends nothing new until the provider's own list shows what the request cost. If the list has no clear answer after 16 minutes, the full $0.25 reserved for it counts as spent and the round goes on.

## advisories

```sh
symbiote advisories . --json
```

`advisories` sends the names and versions of up to 2,048 packages to [OSV](https://osv.dev/) and lists the security holes known there. It reads `Cargo.lock`, `package-lock.json`, `bun.lock`, `uv.lock` and `go.sum` and skips every other lockfile. With `--check-reachability` a paid model also judges whether your code can reach them. That judgement is kept while only code changes, at most until the next daily look replaces the report.

For a Bun project the service also turns a hole into a bug of its own when a later version cures it, in the root `bun.lock` and from the default registry. An exact version is changed where it is declared, in a `package.json` or under `overrides`. Any other package, also one that only another package needs, is changed in the lockfile alone, or by a new entry under `overrides` when another package insists on the old version. Other packages may move along, at most 32, each to a published release that brings no known hole of its own. Not done are the step to a new major version, a package you patched and an exact version declared more than once.

That update is resolved, checked and reviewed like any fix, and no model writes it. A release is taken once it is 72 hours old, and a package has one update open at a time. When checks of the project fail, the same checks run without the update, and only a test that fails with it alone counts against it. An update that fails or is rejected in review is tried again after a day, then after two, four and so on, and at once when the manifest or the lockfile has changed. One that you refused, or that was taken back, is not tried again.

## simulate

```sh
symbiote simulate --seed 42 --runs 200
symbiote simulate --fixture --runtime go
symbiote simulate --fixture --runtime bun --part 2/3
```

`simulate` replays made-up rounds with faults and never calls a service. `--fixture` plays full rounds instead, in a throwaway repository with scripted models. To test a cut-off, it lets the database refuse everything from one save on, opens the records again in the same process and plays on, once for every save. No process is killed. The scenes play side by side, each one tells how long it took, and one that fails does not end the others. `--part` plays one share of them, so that several machines can split the work, and `--only` those whose names hold a text. `--fixture` needs Git, Python 3 and, with `--runtime`, that runtime's own tools.

Run `./dst` from the source tree with dependencies cached. It runs 200 simulated rounds by default,
then runs the local scenarios once. Supply a seed with `./dst 43`.
It builds offline and runs `simulate --e2e` with a fresh home. On macOS the process and its
children run with networking denied. The seed fixes the generated cases and delays. The
scheduler uses virtual memory and time. The final Python and Bun rounds use local Git,
SQLite and subprocesses, so their wall time and thread scheduling can vary. The harness
checks recovery, delayed peaks, retry limits, stale merges, full disks, queue pressure and
interrupted rechecks. Responses from the model provider and code host are scripted.

`./tiger` runs this harness with formatting, lint, style and web checks. The extended
`--fixture` catalogue remains available for targeted diagnostics, including OS-specific
behaviour outside the scope of the seeded model. The catalogue is larger than the default
harness. Its application fixture needs loopback networking.

## Delivery to GitHub

Symbiote can push a checked fix to a branch, wait for the required checks and fast-forward the default branch. This needs a GitHub App that is installed on the repository. The app built into Symbiote belongs to its maintainer, so please use the queue with `next` and `done` instead.

If the default branch moves first, the fix is made again on top of it and the required checks run there. A fix that brought its own test needs no more than that, because the required checks run the test too. A fix without one is also tested again by Symbiote. If the move changed the same files, models review the fix once more. Checks that fail there may be the fault of the default branch, so the fix waits until the branch moves again.

## Command time

On a Linux host running the service and its copies together, read the last 24 hours of
repair commands from the system journal with journal access and Python 3.

```sh
python3 tools/commands.py example.service --long
python3 tools/commands.py example.service --hours 1 --stage all --rows
```

Replace the example with the systemd unit. The first command ranks command families by
total elapsed seconds in gaps over 30 seconds from accepting a tool reply to reserving
the next model request in that conversation. Several short commands can share one gap.
An unfinished or unlinked gap is counted separately and excluded by --long. Omit --long
for all gaps. The report does not reconstruct commands issued before logging started.

Only fixed command labels are emitted. Unknown commands become other. The label describes
the first words of the shell input and never includes arbitrary arguments or output.
Each row has a request and run number when available, a command number within the batch,
a stage and an exit code (null for a transport error). Queue time measures waiting behind
earlier commands in that batch. It overlaps those commands and is excluded from total time.
Startup includes initial preparation once per batch and time until systemd starts the
command scope, including copy locks. Run time covers scope start through runner return,
including sandbox overhead. Neither includes model inference. Total time is measured
independently, even when the scope is missing. Gaps can also include unmeasured work.

The report matches only one scope start for the same copy within the command interval.
Peak memory comes from the matching scope with the same exit status. Missing journal
entries, clock changes, remote copies or killed scopes can leave fields null. The summary
counts missing peaks and unsplit durations. Run and startup sums include only matched rows.
