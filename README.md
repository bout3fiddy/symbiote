# Symbiote

Symbiote finds bugs in a Git repository, proves each one with a failing test, and writes a fix that is ready to merge.

It reads your documents and TLA+ specs, writes down what the project promises, and converts each promise into rules that must always be true. For each rule, it locates the files that implement it and tries to break it there. Mostly when no rule is waiting, it also checks single files for broken behavior and security gaps.

A find counts only after a test fails three times in a fresh copy of the project because of it. Next, a second model judges whether the bug should be fixed, a fix is written, your project's own checks run on it, and two more models have to approve it. Approved fixes wait on their own branch, with their proof, until you or your coding agent merge them.

It supports Bun, Node.js, Python, Rust, Go and Zig, and accepts other stacks through a [small config file](docs/profiles.md).

## Know this first

- Your code goes to the model service. It gets your Markdown documents and TLA+ specs (which Symbiote reads for what the project promises), the file being checked with its recent Git history, its imports and nearest test, the start of `AGENTS.md` and `CLAUDE.md`, your policy, notes from earlier rounds, test output, the names of all files models may read, and whatever a model prints from its copy of the committed files. The `exclude` setting in a [policy](docs/learning.md) keeps folders away from it.
- Secrets stay out of the copies only if their file name indicates a secret, such as `.env`, `*.pem` or `secrets.yml`. The [full list](crates/engine/src/project/paths.rs) is fixed, and the dry run below lists what it finds. A model can read a secret in any other file, so attach only code you may share with the model service.
- Running Symbiote spends money. Models may use up to $5 a day until you [change that](#spending).
- Models run commands. Give Symbiote a Linux machine of its own, with nothing else on it. Every model works in a throwaway copy of your project there, as a user without keys and without internet. Only installing a project's dependencies can reach the internet.

[SECURITY.md](SECURITY.md) says what Symbiote guards against and what it does not.

## Install

You need macOS or Linux, Git 2.38 or newer, Rust 1.90 or newer, a C compiler, and npm for the sandbox service's sign-in. The build takes about a minute on a machine with 4 GB of memory. 512 MB is not enough.

```sh
git clone https://github.com/bout3fiddy/symbiote.git
cd symbiote
./install
```

The program goes to `~/.cargo/bin`. Add that folder to your `PATH` if your shell cannot find `symbiote`.

## First steps

### 1. Preview with a dry run

A dry run is free of charge. It shows how many files Symbiote would hunt in, what it would do first, and which checks would run, without calling any service or changing anything.

```sh
symbiote attach https://github.com/owner/project.git --dry-run
symbiote attach . --dry-run
```

```
Files       84
First       Read: README.md
Runtime     rust
Setup       none
Checks      cargo test --quiet --locked --workspace --no-fail-fast
Sandbox     gets 2.03 MB of files
Stays here  config/prod.env, named like a secret
Nothing was sent or changed. Add --json for every detail.
```

### 2. Prepare the machine

Models run on [Boundless](https://inference.boundless.network/), which has to offer you the models listed in [catalog.rs](crates/providers/src/catalog.rs). Everything else runs on one Ubuntu machine with at least 8 GB of memory and 45 GB of free disk. The [setup](docs/profiles.md#the-machine) makes a user `symbiote` there, and a user `agent` for the commands of the models.

```sh
export BOUNDLESS_API_KEY=...
symbiote login
symbiote budget
```

`symbiote login` checks that the key is set and that the machine can make copies.

### 3. Run one round, then keep going

`Ctrl-C` stops it.

```sh
symbiote attach . --once
symbiote attach .
```

### 4. Merge what it found

Give your coding agent one sentence, with the path or URL Symbiote is attached to.

> Run `symbiote next .`, merge that fix the way this project merges, then report back with `symbiote done`.

### 5. Submit a bug you already know

Plain words are enough, and it goes first in line.

```sh
symbiote bug "Asking for 12 with a limit of 9 gives 12, it should be 9" .
```

### Watch live progress

`symbiote app` opens a [live dashboard](docs/app.md), and the [command reference](docs/cli.md) has the rest.

## Spending

Set your own limit in `~/.symbiote/budget.json`, from 0.5 to 72 dollars a day. It covers model use for every project on this computer and starts over at midnight UTC.

```json
{"usd_per_day": 20}
```

Symbiote counts with the prices in its code and sends no more requests once the limit is reached. Requests already under way can go slightly over it. It starts with $3 and gets $3 more each hour, so a small daily limit can be used up within the first hours. `symbiote budget` shows what is left today.

Every request gets its own row in `~/.symbiote/ledger.db`, with its round and its price. When a reply gets lost, its money stays reserved and that round sends nothing new until the provider's own list shows what the request cost. If the list has no clear answer after 16 minutes, the full $0.25 reserved for it counts as spent and that round ends.

As a guide from our own use, a round that finds nothing costs about $0.12 and one that ends in a merged fix about $0.40. All rounds together come to about $0.90 for each merged fix.

## How a round works

| Step | What happens |
| --- | --- |
| Read | A model writes down what a document promises to the people who use the project. |
| Derive | A model converts each promise, and each property that a TLA+ spec checks, into rules. Application-wide rules come from all documents together. |
| Find | A model looks for the files that implement a rule. |
| Hunt | A model reads those files together, or a single file. It follows them into others, tries things out in its copy, and claims a bug with a test that shows it. |
| Prove | The test runs three times in a fresh copy and has to fail the same way each time. |
| Judge | A model from another family decides whether the bug is real and should be fixed. |
| Repair | A model writes the smallest fix in its copy, at most 100 lines longer than before. What it changed there is the fix. |
| Verify | The test has to pass three times, and no check of your project may break. If one does, the writer gets the output and goes on. With [delivery to GitHub](docs/cli.md#delivery-to-github) only the first check and the nearest tests run here, and the checks GitHub requires decide before the merge. |
| Review | Two models have to approve, neither from the finder's family nor from that of anyone who wrote part of the fix. |
| Queue | The fix is committed to a `symbiote/…` branch and joins the queue. |

Every model has a command line in its copy and may read, build and test there, but nobody makes it. A conversation is saved after every turn, so a restart goes on where it stopped, and it is deleted once no later step can use it.

Four documents are read and four hunts run at once. The other steps have two slots each, counting Prove with Judge and Verify with Review. Work closest to a merged fix goes first, then what would hurt people most, and a step pauses while the next one has enough to do.

Changed files are checked again alongside files that have not been checked yet. Files also get another look after a fix for their rule is merged, and one by another model when nothing else is waiting.

Outcomes teach Symbiote, so please use `symbiote done`. The dashboard shows every rule with its files and bugs.

Everything it learns stays in `.git/symbiote`, including the promises it read in your documents, code and failure details. Nothing there is pushed, but later rounds send parts of it to the model service.

## More

- [Command reference](docs/cli.md)
- [Runtimes, checks and the machine](docs/profiles.md)
- [Policy and learning](docs/learning.md)
- [Dashboard](docs/app.md)
- [Security](SECURITY.md) and [contributing](CONTRIBUTING.md)

## License

Symbiote is under the [Apache License 2.0](LICENSE). The fonts and libraries in `crates/app/dist` keep their own licenses, which are beside them.
