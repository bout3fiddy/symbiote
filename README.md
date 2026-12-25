# Symbiote

Symbiote finds bugs in a Git repository, proves each one with a failing test, and writes a fix that is ready to merge.

It reads your documents and TLA+ specs, writes down what the project promises, and turns each promise into rules that must always hold. For each rule it finds the files that carry it and tries to break it there. It also takes single files, mostly when no rule is waiting, and looks for broken behavior and security gaps. A find only counts once a test has failed three times in a sandbox because of it. Then a second model judges whether the bug matters, a fix is written, your project's own checks run on it, and two more models have to approve it. What passes waits on its own branch, with its proof, until you or your coding agent merge it.

It knows Bun, Node.js, Python, Rust, Go and Zig, and takes other stacks through a [small config file](docs/profiles.md).

## Know this first

- **Your code leaves this computer.** The sandbox service gets the committed files. The model service gets your Markdown documents and TLA+ specs, which Symbiote reads for what the project promises. It also gets the file being checked with its recent Git history, its imports and nearest test, the start of `AGENTS.md` and `CLAUDE.md`, your policy, notes from earlier rounds, test output, the names of all files models may read, and any of those files a model asks for. The setting `exclude` in a [policy](docs/learning.md) keeps folders away from it.
- **Secrets stay here only if their file name says so**, such as `.env`, `*.pem` or `secrets.yml`. The [whole list](crates/engine/src/project/paths.rs) is fixed, and the dry run below names what it finds. A secret in any other file is sent. Attach only code you may share with both services.
- **It spends money.** Models may use up to $5 a day until you [change that](#spending). The sandbox service bills its machines separately.
- **Your project runs in throwaway sandboxes**, not on this computer. They can reach the internet.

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

**1. Look, free of charge.** A dry run shows how many files Symbiote would hunt in, what it would do first, and which checks would run. It calls no service and changes nothing.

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

**2. Connect two services.** Models run on [Boundless](https://inference.boundless.network/), which has to offer you the models listed in [catalog.rs](crates/providers/src/catalog.rs). Sandboxes run on [E2B](https://e2b.dev/).

```sh
export BOUNDLESS_API_KEY=...
npm install -g @e2b/cli
symbiote login
symbiote budget
```

E2B's standard machine has 512 MB of memory, too little for many test suites. [Build a bigger one](docs/profiles.md#sandbox-image) before the first live round.

**3. Run one round, then let it go on.** `Ctrl-C` stops it.

```sh
symbiote attach . --once
symbiote attach .
```

**4. Merge what it found.** Give your coding agent one sentence, with the path or URL Symbiote is attached to.

> Run `symbiote next .`, merge that fix the way this project merges, then report back with `symbiote done`.

**5. Hand it a bug you already know.** Plain words are enough. It goes first in line.

```sh
symbiote bug "Asking for 12 with a limit of 9 gives 12, it should be 9" .
```

`symbiote app` opens a [live dashboard](docs/app.md), and the [command reference](docs/cli.md) has the rest.

## Spending

Set your own limit in `~/.symbiote/budget.json`, from 0.5 to 72 dollars a day. It covers model use for every project on this computer and starts over at midnight UTC.

```json
{"usd_per_day": 20}
```

Symbiote counts with the prices in its code and sends no more requests once the limit is reached. Requests already under way can go slightly over it. It starts with $3 and gets $3 more each hour, so a small daily limit can be used up within the first hours. `symbiote budget` shows what is left today.

Every request gets its own row in `~/.symbiote/ledger.db`, with its round and its price. When a reply gets lost, its money stays reserved and that round sends nothing new until the provider's own list shows what the request cost. If the list has no clear answer after 16 minutes, the full $0.25 held for it counts as spent and that round ends.

As a guide from our own use, a round that finds nothing costs about $0.12 and one that ends in a merged fix about $0.40. All rounds together come to about $0.90 for each merged fix.

## How a round works

| Step | What happens |
| --- | --- |
| Read | A model writes down what a document promises to the people who use the project. |
| Derive | A model turns each promise, and each property that a TLA+ spec checks, into rules. Those of the whole application come from all documents together. |
| Find | A model looks for the files that carry a rule. |
| Hunt | A model reads those files together, or a single file. It follows them into others, tries things out in the sandbox, and claims a bug with a test that shows it. |
| Prove | The test runs three times in a sandbox and has to fail the same way each time. |
| Judge | A model from another family decides whether the bug is real and worth fixing. |
| Repair | A model writes the smallest fix, at most 100 lines longer than before. |
| Verify | The test has to pass three times, and no check of your project may break. If one does, the writer gets the output and goes on. With [delivery to GitHub](docs/cli.md#delivery-to-github) only the first check and the nearest tests run here, and the checks GitHub requires decide before the merge. |
| Review | Two models, neither from the finder's nor the author's family, have to approve. |
| Hand over | The fix is committed to a `symbiote/…` branch and joins the queue. |

Four documents are read and four hunts run at once. The other steps have two places each, counting Prove with Judge and Verify with Review. What is closest to a merged fix goes first, then what would hurt people most. A step rests while the next one has enough to do. A file that changed is looked at again, in line with those nobody has looked at yet. Files also get another look after a fix for their rule is merged, and one by another model when nothing else waits. Outcomes teach it, so please use `symbiote done`. The dashboard shows every rule with its files and bugs.

Everything it learns stays in `.git/symbiote`, including the promises it read in your documents, code and failure details. Nothing there is pushed, but later rounds send parts of it to the model service.

## More

- [Command reference](docs/cli.md)
- [Runtimes, checks and sandbox images](docs/profiles.md)
- [Policy and learning](docs/learning.md)
- [Dashboard](docs/app.md)
- [Security](SECURITY.md) and [contributing](CONTRIBUTING.md)

## License

Symbiote is under the [Apache License 2.0](LICENSE). The fonts and libraries in `crates/app/dist` keep their own licenses, which are beside them.
