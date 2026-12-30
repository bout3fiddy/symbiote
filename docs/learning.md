# Policy and learning

You steer Symbiote with a policy. The rest it learns from its own rounds and from what you report back.

## Policy

```sh
symbiote policy . --file policy.json
symbiote policy .
```

The first command stores a policy in `.git/symbiote`, and the second shows what applies. Storing one needs a moment when no round is running, so stop `attach` first. Only new `starts` go in at any time. `learn` below needs that moment too.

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
  ]
}
```

| Setting | Meaning | Default |
| --- | --- | --- |
| `include` | Folders and files to hunt in. A fix may change nothing else, so leave out only what must stay as it is. Inside them it may change program files in any language. | Everything |
| `exclude` | Never hunted, changed or shown to a model, unless `references` or `hardening_paths` also covers it. The project copies still hold them. | None |
| `references` | Files models may read but not change | None |
| `rules` | What must stay true in a file or folder, up to 64. The first 8 that match a file count. | None |
| `areas` | `weight` from 1 to 5 puts a file or folder ahead of others that come up at the same time. `focus` tells every model what to watch for there, and the first matching area with a focus counts. `files` lists files that belong to it. | None |
| `max_files` | How many files one fix may change, up to 64. A test it brings along doesn't count. | 1 |
| `proposals_only` | Blocks `land` and `--auto-land` | `false` |
| `learning` | `false` disables everything described under [Learning](#learning), though rounds are still recorded | `true` |
| `retain_regression` | Asks the author of a fix for a test named after the rule the bug broke, in your own test files. That test has to fail without the fix and pass with it, or the fix goes back to its author. A fix goes without one if the runtime can't run a single test by name, if a test you already have shows the bug, or if no test file may be changed. The run then says so. A fix without a test from before you switched this on ends when your default branch moves, and its bug is open again. Also lets models read your test files. | `false` |
| `hardening_paths` | Test files and formal specs a fix may add to, but only after their last line of code. Only a test you [overruled](cli.md#refuse) is rewritten in its place. Listing one also lets models read every other test file. | None |
| `mutation_verify` | A command to run in the final check when a fix adds to those files | None |
| `after` | A command to run once a step is done, for example `{"repair": ["bun", "run", "format"]}`. So far only `repair` takes one. It runs on a fix before that is checked, and what it changes in the files of the fix is kept. If it fails, takes longer than two minutes, or breaks a rule for fixes, the fix stays as its author wrote it. Only a stored policy can set it. | None |
| `idle` | A command to run whenever the machine has room, for example `["make", "stress"]`. While the service works or rests, it runs one time after another, one run at a time on the machine, in a copy of the newest commit and without network. A run starts when two processor cores are idle, 3.5 GB of memory are available and no check runs, and it may use 2 GB. A check, less than 1.5 GB of available memory, a pause or a stop ends it. The run, the replay and making their copies have four minutes together. It ends with 0 if it found nothing. To report a bug, it ends with 1 and prints a JSON object as its last line, with these fields and no others: `key` (what broke and where), `words` (what went wrong), `replay` (a command that shows it again), and `commit` if you like. If `replay` then ends with 1 and the same `key` in a fresh copy, the bug joins the line, once for each `key`. Up to 12 of them wait at a time, and they take turns with other work. Any other end of the command or `replay` makes it rest for an hour, or until the command or your default branch changes, and `status` says `idle_broken`. Only 75 counts as neither: the machine ends a run it takes back with that. Only a stored policy can set it. | None |
| `starts` | What you expect of a model before it has a record, for example `{"repair": {"deepseek/deepseek-v4.1-flash-1214": [8, 10]}}`: 8 of 10 tries right, 100 tries at most. It counts like tries of its own that never grow old, so real results soon outweigh it. Only a stored policy can set it. | None |

A rule or focus can be up to 320 bytes. Keep it short and concrete: state what must stay true and how someone could break it.

A rule can also specify a test that starts your real server. Hunters then copy its setup and attack from outside, as a stranger or a guest would.

To share a policy with everyone who works on the project, commit it as the `guidance` object in `.symbiote.json`. A stored policy then replaces it, except that `exclude` and `rules` add up and the stricter `learning` and `proposals_only` win.

On its own code Symbiote only proposes. No policy or option changes that.

## Learning

Symbiote looks back over up to 2,048 rounds.

### Where to look

Every source file gets one look for broken behavior and one for security gaps. When a file changes, both come up again, including after Symbiote's own fixes.

Symbiote works through the queue in this order:

1. Project rules that have not been checked yet, then those whose files changed or that have places left, ordered by impact, then by recent changes, then by wait time. Every rule gets its first look before any gets a second, and a long list for one rule does not keep others from getting theirs.
2. Changed files for the two general looks.
3. Files that have not had the two general looks yet, along with the second look at a rule whose bug was just fixed.
4. Another pass by other models when nothing else is left, starting where files were left unread or a look was cut off.

In a project with more than 12 source files that has no rulebooks yet, Symbiote reads the code once your documents are read and lists up to 12 things people do there, with the lines where each begins. A model then looks for what must never go wrong in each, which gives at most four rules an action. Nobody promised these rules, so their searches wait in 3, behind every rule that comes from you, your documents or a fix. If your documents, tests or comments clearly want what the code does, the guess is dropped without asking you.

As long as both 2 and 3 have something waiting, they take turns, so in a project that changes all the time no file stays unread for ever.

What you asked for goes before all of these the first time. Another look at it waits its turn like any other.

First looks go to [critical rules](cli.md#mark), then to high ones, then to the rest. After that, Symbiote takes turns between critical rules and the rest when hunting. A search you asked for takes neither turn, and when only one side has work it keeps going. A fresh look still comes before an unchanged repeat. Among rules with the same share of looks and the same harm, security comes first.

Once every model has looked, Symbiote rests and spends nothing.

Once a fix is merged, the rule that the bug broke joins your invariants, unless it was one already. Symbiote then looks for every other place that has to keep it and hunts there for the same mistake.

### Which model does what

No model has a fixed job. Models that find more real bugs hunt more often. Judges are ranked by how much of what they approved stayed valid and how much good work they let through, reviewers by how many faulty drafts they stopped and how many good ones they let through, and hunters and writers by how many of their finds and fixes stayed valid.

Two models of different families have to approve a fix. One of them may be related to the model that found the bug or wrote the fix, since a model often sees its own mistakes once it reads them in a new conversation. The other had no hand in it. The two read at the same time and are asked different things: the first lists everything that the fix changes and looks for what works less well with it, the second looks for a way that still leads to the failure, also backwards from the failure itself. If one of them shows such a fault, the fix goes back to the writer, whatever the other says. Over anything else a third reads both answers and decides. Whoever found a bug never judges it.

However many drafts a model writes in one round, only its last one counts, and it counts as wrong if another model's draft was merged instead. Whoever reads a document, derives an invariant or picks its files is ranked by what comes of it: a bug below it that got fixed counts for each of them. If the bug broke another rule, it counts for the hunter alone. A look without a find says nothing about them. A rule that is refused counts only against the model that wrote it, even if a bug below it was fixed. If you say that its source is wrong, it counts for that model.

A model also has to be worth its price: what a try costs is weighed by how many fixes the same money brings, so ten cents count for little while a fix costs a dollar and for much once it costs twenty cents. For everything but a hunt, a minute of the model's own time counts as one more cent. What tests, a merged fix or you have shown counts in full, the word of a single model about an invariant counts a quarter, and so does a draft that the reviewers refused together: whoever saw it coming was right, whoever approved it was wrong. A refusal that stood alone earns nobody anything, so no model rises by refusing. Other votes do not count. What a fix costs is reckoned from the latest rounds: each counts half as much once 64 newer ones have ended. Everything else counts half as much after a week, and not at all once Symbiote itself works in a very different way.

The first draft of a fix, the first vote on a find and the second vote on a fix are drawn by lot. Each model's chance is about as high as the chance that it is the best one, as far as its tries can tell, so new ones get their turn and a model that keeps failing loses it. The first vote on a find can decide alone, so it goes only to models that have already caught a wrong one. Until one of them has a proven result, they take turns. The first draft that reviewers refuse goes to the writer whose drafts after a first refusal have paid best so far, which can be the same one. For one bug in four, and when too few other models would remain to review, its first writer goes on, so that both ways can be compared. Later drafts stay with whoever wrote last, and no reviewer that refused a draft takes it over. A low, medium, high or critical bug gets up to two, three, four or five drafts in a round. Then the round ends, and the bug starts over in a new one or rests, as the [command line guide](cli.md) says. Symbiote reads the ranking again before every vote and every draft, and a draft that failed counts at once. When a model fails in the middle of its work, the next-ranked model takes over; for a draft that is the ranking of drafts after as many refusals.

### Earlier findings and fixes

Hunters are told what was fixed here, what was refused and why, and what is still open. The same claim is not brought twice.

The tests of earlier fixes, up to 24 for a file, run again before Symbiote looks at that file and with every new fix there. A test that gave no result twice in a row is left out.

### Reporting back

Use `symbiote done` as your main report. If something is wrong, [`refuse`](cli.md#refuse) it and give your reason. For anything else, use `feedback`:

```sh
symbiote feedback 7 useful .
symbiote feedback 7 regressed .
```

`regressed` is for a merged fix that broke something and has no row of its own, because an older version made it.

### Learning from your history

```sh
symbiote learn . --file fixes.txt
symbiote coverage . --json
```

`learn` takes up to 512 commit ids of earlier bug fixes, one on each line, and remembers which files they changed. `coverage` shows which of those files Symbiote could work on today and why it could not touch the others. Neither calls a service.

## Records

```sh
symbiote inbox .
symbiote inspect 7 . --evidence
symbiote report . --last 100 --json
```

`inbox` lists what needs you, `inspect` shows one round step by step, and `report` adds up outcomes, times, tokens and cost. Unknown costs stay unknown.

Under `standings`, `report` lists for each job and model how many tries were right and what all of them cost, failed ones included. `open` counts the work that only votes have approved so far, also in rounds that are still running, and requests that failed. A hunt counts once for each find it reported, and as one wrong try if it found nothing. A find is wrong when its test doesn't fail on the commit it was found on. A bug that was already known counts as open.

What `read`, `derive` and `find` wrote down counts one by one, too: right when a fix came of it, and wrong when you refused it. While a rule waits for your word, because two sources of your project disagree or models refused it twice, no model gains or loses by it. After that only your word counts: `refuse` makes its writer wrong, and `refuse` with `--source-is-wrong` makes its writer right. If you say that the invariant is right, it counts like any other rule again. Everything else counts as a quarter of a try: right for a rule that a model of another family verified against its source before it looked for the files, wrong for one that models refused, open for the rest. That covers only the rounds you ask for with `--last`, while model selection uses the full record, where recent rounds have more weight.

`tools/quality.py` prints what became of each model's results, step by step, next to what they cost: led to a merged fix, kept, corrected, refused, or nothing. A vote is corrected when the panel gave the other answer. The last two columns count the votes with a no for which the panel gave the reason in the heading.

Everything is in one SQLite database, `.git/symbiote/symbiote.db`: what is under way, every round with each of its steps, and the test, the failure and the fix. Any SQLite tool can read it. Conversations with models and keys are never written to disk.
