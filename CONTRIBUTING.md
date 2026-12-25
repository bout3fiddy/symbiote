# Contributing

Small, focused changes are welcome. For anything big, please open an issue first. Security problems go [another way](SECURITY.md).

Read [TIGER_STYLE.md](TIGER_STYLE.md) before you write code. These rules apply across the codebase:

- No comments and no unit tests. Names and assertions say what the code means.
- Every new rule needs a scenario in `crates/simulation` that fails without it.
- Everything has a limit: loops, queues, reads and waits.
- Functions stay within 70 lines, and each crate averages two assertions per function.
- Model names belong only in `crates/providers/src/catalog.rs`, and settings are in `crates/core/src/knobs.rs`.
- Nothing that belongs to one project, and no key or transcript, goes into the repository.

Where things go:

| Crate | What it contains |
| --- | --- |
| `core` | Which step follows which. It never reads the clock or a file. |
| `engine` | Git, projects, stored state and running programs |
| `providers` | Models, project copies and GitHub |
| `service` | The loop that starts rounds, waits, and delivers fixes |
| `app` | The dashboard |
| `simulation` | Made-up rounds with faults, and scripted full rounds |
| `src` | The command line |

Before you open a pull request, run every check on Linux. It needs Rust with rustfmt and Clippy, Python 3.11 or newer, Git and [Bun](https://bun.sh/). It uses no network and calls no model.

```sh
cargo fetch --locked
./tiger
```

Symbiote checks its own fixes the same way. The [machine](docs/profiles.md#the-machine) already has the tools for that.

After a change in `vm/`, run `vm/setup.sh` on a machine and then `vm/check.sh` as the user `symbiote`. It tries to break out of a copy, to reach the internet, and to fill the memory and the disk.
