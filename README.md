# Symbiote

**Autonomous bug hunting and verified repair for Git repositories.**

Symbiote reads your docs, specs and code, proves every bug with a failing test, writes a minimal fix, runs the bug's test and the tests near the change, and gets two different models to review it, at least one of them with no hand in it, before your project's CI confirms the merge.

![Symbiote's pipeline: about 20¢ and 44 min of work per merged fix over the last 30 repairs (searching and failed tries included, waiting not counted), 87% pass rate, 124 merged in 24 hours](docs/images/pipeline.png)

## Why Symbiote

- **Proof before repair.** No bug enters the queue until a failing test reproduces it three times in a fresh copy of your repository.
- **Small steps, independent gates.** One model hunts, another judges, a third writes the patch, the bug's test and nearby tests run, two different models review it, at least one of them with no hand in it, and your repository's CI runs the full suite before merge.
- **Priced by results.** Every step picks the model with the best merge odds for its price. Over the last 30 repairs on a live production codebase, tuning brought a merged fix down from $1.35 to about 20¢ (searching and failed tries included) and cut work from 92 to 44 minutes (waiting not counted).
- **Works on real stacks.** Automatic support for Rust, TypeScript/JavaScript (Bun & Node.js), Python, Go and Zig, plus custom stacks via `.symbiote.json`.

![Cost and work per merged fix over time: cost dropping from 172¢ to 20¢, work dropping from 149 min to 44 min](docs/images/cost-and-speed.png)

## Live dashboard, facts only

Run `symbiote app` to open a local dashboard showing open proven bugs by severity, a map of your code, how much of the code it has read since the last edit, and rule status.

![Symbiote live dashboard home page shown with sample project data](docs/images/dashboard.png)

*Shown with sample project data (`sample-ledger`).*

## For your coding agent

Agents can read the codebase and [`docs/`](docs/cli.md) for full details. These are the basics to get started:

```sh
# Install (macOS or Linux, Git 2.38+, Rust 1.90+, C compiler)
git clone https://github.com/bout3fiddy/symbiote.git
cd symbiote && ./install

# Preview free of charge (local checkout or Git URL)
symbiote attach . --dry-run

# Authenticate and start watching (models run on Boundless)
export BOUNDLESS_API_KEY=...
symbiote login
symbiote attach .

# Hand off a known bug
symbiote bug "Limit of 9 returned 12" .

# Open the live dashboard
symbiote app
```

To let your coding agent merge approved fixes:

> Run `symbiote next .`, merge that fix the way this project merges, then report back with `symbiote done`.

## Before you run it

- **Code sharing:** Symbiote sends source files, docs, specs and test output to [Boundless](https://inference.boundless.network/). Files named like secrets (`.env`, `*.pem`, etc.) stay local; see [SECURITY.md](SECURITY.md).
- **Isolation:** Models run commands in throwaway copies without keys or internet (except dependency install). Run Symbiote on a dedicated Linux machine.
- **Spending:** Capped at $5/day by default; configure `~/.symbiote/budget.json` (`{"BOUNDLESS_API_KEY": {"usd_per_day": 20}}`) and inspect with `symbiote budget`. See [spending rules](docs/cli.md#spending).

## Docs

[Command reference](docs/cli.md) · [Runtimes & machine setup](docs/profiles.md) · [Policy & learning](docs/learning.md) · [Dashboard](docs/app.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## License

[Apache License 2.0](LICENSE). Fonts and libraries in `crates/app/dist` keep their own licenses beside them.
