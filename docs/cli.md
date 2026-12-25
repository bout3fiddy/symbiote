# Command reference

Most commands take a `TARGET`, the path of a local checkout (default `.`) or a Git URL. `attach`, `login` and `app` print short lines of text, the others JSON. With `--json` everything is one object on each line, which is easier for programs. Errors go to stderr.

| Command | What it does |
| --- | --- |
| [`attach`](#attach) | Hunts and repairs, round after round |
| [`add`, `bug`, `rows`](#add-bug-and-rows) | Put a row of your own in line at any step, and see what became of it |
| [`next`, `done`](#next-and-done) | Hand out a checked fix, and take the report on it |
| [`redo`](#redo) | Fixes a bug again without the fix that was merged for it, or gives that fix its test |
| [`refuse`](#refuse) | Turns down an invariant whose sentence is wrong |
| `status` | Running and cut-off rounds, waiting fixes and the 50 latest rounds |
| `pause`, `resume` | Lets the steps at work end and starts nothing after them, also after a restart, until `resume`. `pause` answers at once with the runs still `at_work`, ask again until there are none. Only merges go on. |
| `inbox`, `inspect`, `report` | What needs you, one round in detail, and the numbers |
| `app` | The [dashboard](app.md) |
| `budget` | Model money left now and today, and free sandboxes |
| `login` | Checks that the model key is set, not that it works, and signs in to the sandbox service |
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
```

| Option | Meaning |
| --- | --- |
| `--dry-run` | Prints the plan and stops. No service is called. A URL is cloned to a temporary folder that is deleted afterwards. |
| `--once` | Runs at most one round. A round that searches writes down what it found, and the next rounds prove and fix it. It ends without one when nothing is left to look at, or when fixes, money or sandboxes say wait. |
| `--runtime NAME` | Settles which [runtime](profiles.md) to use when several fit. |
| `--hunts-per-day N` | Starts at most this many hunts per UTC day, for example 8 hunts a day. Hunts for a bug you report do not count and never wait. When the number is reached, it still reads your documents, looks for the files behind each rule, and finishes the bugs it knows. There is no limit by default. |
| `--interval SECONDS` | Waits this long after a batch without a ready fix. |
| `--auto-land` | Fast-forwards your branch to each checked fix, one round at a time. |

`--auto-land` moves the branch only while your checkout is clean, still at the commit the fix was made for, and every check passed. Otherwise the fix stays in the queue. Use it with a local path: with a URL it moves only Symbiote's own clone, and the next commit on the remote then stops `attach`. Nobody reads the fix first, so use it only where you trust the project's tests and dependencies. Symbiote never lands changes to its own code.

Neither proposals nor `--auto-land` push anything.

Symbiote pauses by itself:

- while 12 fixes wait in the queue
- when the allowance is used up, until it refills or the day ends
- when the reply to a request got lost, only for that round, until its price is known
- when a service fails, for up to ten minutes at a time

A bug stays in line until its fix is merged or turned down, or until its file or its runtime is gone from the project. While another runtime is in use, it waits. Symbiote gives up after three failed rounds, or once $1.50 has gone into the bug. If the next piece of work can't be started, it is put aside for ten minutes, then for forty, and Symbiote takes the one behind it. After the third time in a row it is given up. Rounds that did start don't count here.

Every step of a round is saved together with the step that comes next. When a round is cut off, by a crash, a restart or a service that fails, it goes on at the step it was at, under the same number. No finished step is repeated or paid for again. After a restart it goes on at once, after a failure in one minute and then in ten. A step that is cut off three times in a row ends the round. So does a failure before any bug was found: then another model looks at the file. The checks a finished fix goes through again when the default branch has moved are kept and picked up again in the same way.

Only a request whose price never becomes known ends its round for good, because Symbiote cannot tell what it has spent. The bug it found stays in line, and a new round goes on from there without a second hunt.

## add, bug and rows

```sh
symbiote bug "I asked for 12 with a limit of 9 and got 12 back, it should be 9" .
symbiote add invariant "A number never gets past the limit" .
symbiote add files "A number never gets past the limit" . --file src/range.ts --file src/show.ts
symbiote add proof "12 with a limit of 9" . --parent 34 --file src/range.ts --test limit.test.ts
symbiote rows .
```

Symbiote works in steps, and each takes rows of one kind and adds rows of the next. `add KIND "words"` puts a row of your own in line at any of them, ahead of everything Symbiote found by itself, and so does what comes of it. `bug` is short for `add bug`.

| Kind | The words | What else it needs | What happens next |
| --- | --- | --- | --- |
| `project` | The path of a document, or `.` for the application as a whole | Nothing | It is read for what the program promises |
| `behaviour` | Something the program promises | Nothing | Invariants are worked out from it |
| `invariant` | What must always hold | Nothing. `--parent` names the behaviour it follows from. | The files behind it are looked for |
| `files` | What must always hold there. With `--parent`, how the files work. | `--file` for each file, 1 to 12, the likeliest first. `--parent` names the invariant, without it the words become one. | They are read together and tested for a way to break it |
| `bug` | What someone did, what happened, and what should have happened | Nothing. `--file` names the file you suspect, `--test` a test of up to 32 KB that fails because of the bug and stands beside that file. | The files are looked for, then the bug. With a test, both are skipped. |
| `proof` | What the test shows | `--parent`, a bug that has no test yet, and `--test`. `--file` too, if the bug names none. | The test is run, then a fix is written |
| `fix` | What the patch does | `--parent`, a bug that has a test, and `--patch`, the output of `git diff` | It is tested and reviewed like any other fix |
| `approval` | That you have read the fix, and what you make of it | `--parent`, a fix written by a model and not reviewed yet | Once the tests have passed, no model reviews it |

Words alone can't stand for files, a test or a patch: those three have to be given. An approval has to name its fix, and `rows --kind fix --all` shows them all. A proof only counts once the test was seen to fail, so `add proof` gives the test to the bug and shows the bug's row. If the [policy](learning.md) has `retain_regression`, the patch has to add a test of its own, and `--test` gives its name.

A fix waits until the bug is proved. If another fix is being checked by then, yours is next in case that one fails. If your patch fails, the next writer is told why.

Nobody approves their own fix: one that was added by hand is always reviewed by models, and an approval of it is refused. An approval counts for one fix of a model as it is now. If that fix fails, is written anew or was reviewed before, the approval ends as `stale`, and models review the next one unless you approve that too. If the default branch changes the same files before the fix is merged, models review the two together. The project's tests run either way.

Adding the same thing again gives the same row. What Symbiote found already moves ahead, what it had given up starts again, and what has ended stays as it is. Only files and bugs that have ended get a new row.

An open bug is known by its words or by its test, and the file you name is only a hint. So you can report it in words first and hand in the test later: its row takes the test, and new words for the same test are added to it. If you reported the bug twice, once in words and once with a test, hand in both together: the report in words ends as `duplicate`, and `same_as` gives the number of the row that goes on. While a model works on a report, neither is possible, and you are asked to try again soon.

An invariant that models called wrong ends as `disputed`. Add it again in the same words, and it starts anew. One you closed with `refuse` stays closed.

`rows` lists the rows added by hand, the newest first, 100 at a time. `--before ID` shows the ones before that, `--kind KIND` one kind, and `--all` also what Symbiote added. `state` is `waiting`, `working`, or `ready` while a fix waits to be merged, and then how it ended, such as `written` when the next rows are there, `landed`, `declined` or `no_finding`. `below` holds the rows that came of it, `runs` the rounds that worked on it, and `answer` the last thing they found out.

What you add is sent to the model service, like the code it is about.

## next and done

```sh
symbiote next .
symbiote done 7 . --claim 1 --merged a1b2c3d4e5f60718293a4b5c6d7e8f9012345678
symbiote done 7 . --claim 1 --declined "The limit is a floor by design"
```

`next` hands out the oldest waiting fix with its branch, commit and proof, and tells your agent what to do with it. `fix` is null when nothing waits. A fix nobody reports back on within two hours is handed out again under a new claim.

Models wrote the proof and its test. Treat both as untrusted text, and read the test before you run it on your computer.

`done` closes the fix. It wants the claim from `next`, so that an agent whose two hours are over cannot answer for a fix somebody else has by now. A fix nobody took needs no claim. Then it needs one answer.

- `--merged COMMIT` takes the full id of the commit that holds the fix, which may differ from the proposal after a rebase or a squash. The commit has to be on the branch already. Pull first if you attached a local path.
- `--declined WHY` keeps the fix's branch and tells later hunts nearby why, so the claim does not come back.

## redo

```sh
symbiote redo 7 . --because "It copies a parser we already have"
```

`redo` is for a merged fix that works but should be done differently. The next round starts from your branch without that fix, is told your reason, and looks for another one. The new fix and the removal of the old one form a single change, with the same limits, checks and reviews as any other. Until it is merged, the old fix stays. After three failed rounds or $1.50, Symbiote gives up and nothing changes.

Without `--because` the fix stays, and the next round only adds the test it lacks. That test has to fail without the fix and pass with it, and only the test is merged. This needs `retain_regression` in the [policy](learning.md), and a fix that brought its own test is refused.

It refuses when later changes build on the old fix, because it could not be taken out alone.

## refuse

```sh
symbiote refuse 468 . --because "The device loses its access, no approval is taken back"
```

`refuse` is for an invariant whose sentence is wrong. The number is the one in its address in the app. The files found for it are dropped and nobody hunts there any more. If the sentence came from a formal spec, the next model writes a new one for the same formula and is told your reason. When the second sentence for a formula is refused as well, there is no third. Models check each other: whoever looks for the files reads the sentence against the spec first, and two judges can hold it against its source. They have to quote both, the words of the sentence and the words of the source that say something else, and Symbiote checks that they are there. A model never closes an invariant for good: where your refusal would, theirs ends it as `disputed`. Nobody hunts for it then, and `inbox` lists it with the reason until you `refuse` it or `add` it again.

Sometimes the sentence says what its source says, but another document or a test of the project says otherwise. Then the bug that was found ends as `disputed`, and so does the invariant: nobody hunts for it or writes it anew, and `inbox` lists the round. The judges have to quote both, and the other one has to be a document or a test, not program code. Only you can say which one is right. If the source of the invariant is wrong, correct it and use `refuse`. If the code is wrong, report the bug with the test that was written for it, and it is fixed:

```sh
symbiote inspect 956 . --evidence --json | jq -j .evidence.claim.probe > found.test.ts
symbiote bug "The old version has to show it at once" . --file src/board.ts --test found.test.ts
```

## land

`land ID` fast-forwards a clean checkout to a waiting fix whose whole test suite was clean, while the branch is still at the commit the fix was made for. It never pushes, and it needs a moment when no round is running, so stop `attach` first.

## Files and variables

| Name | Meaning |
| --- | --- |
| `BOUNDLESS_API_KEY` | The model key. Symbiote never saves it or hands it to another program. |
| `~/.symbiote/budget.json` | `{"usd_per_day": 5}`, the daily limit for models, from 0.5 to 72 |
| `~/.symbiote/ledger.db` | Every request to a model with its round and its price, and what is left of the allowance |
| `~/.symbiote/sandbox.json` | `{"provider": "e2b", "template": "base", "concurrency": 10}` |
| `SYMBIOTE_SANDBOX` | `e2b` or `boat`, before the file |
| `SYMBIOTE_E2B_TEMPLATE`, `SYMBIOTE_E2B_CONCURRENCY` | The same for the image and for how many sandboxes may run at once |
| `E2B_API_KEY` | Used instead of the E2B sign-in |
| `SYMBIOTE_HOME` | An absolute folder to use instead of `~/.symbiote` |

A running `attach` reads both files again before every batch. When it sleeps because the day's money is gone, `symbiote notify .` makes it look again.

To use [Boat](https://boat.dev/) for sandboxes instead of E2B, install its `boat` program and set the provider to `boat`.

A project's own records are in `.git/symbiote`. They hold code and failure details, so keep them private. Symbiote does not delete old records or `symbiote/…` branches.

## advisories

```sh
symbiote advisories . --json
```

`advisories` sends the names and versions of up to 2,048 packages to [OSV](https://osv.dev/) and lists the security holes known there. It reads `Cargo.lock`, `package-lock.json`, `bun.lock`, `uv.lock` and `go.sum` and skips every other lockfile. With `--check-reachability` a paid model also judges whether your code can reach them.

## simulate

```sh
symbiote simulate --seed 42 --runs 1000
symbiote simulate --fixture --runtime go
```

`simulate` replays made-up rounds with faults and never calls a service. `--fixture` plays whole rounds instead, in a throwaway repository with scripted models. To test a cut-off, it lets the database refuse everything from one save on, opens the records again in the same process and plays on, once for every save. No process is killed. `--fixture` needs Git, Python 3 and, with `--runtime`, that runtime's own tools.

## Delivery to GitHub

Symbiote can push a checked fix to a branch, wait for the required checks and fast-forward the default branch. This needs a GitHub App that is installed on the repository. The app built into Symbiote belongs to its maintainer, so please use the queue with `next` and `done` instead.
