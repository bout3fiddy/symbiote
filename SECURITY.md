# Security

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on this repository's Security tab, so only the maintainer sees it. Say what an attacker can do, and give the smallest repository or input that shows it.

Fixes go to the newest version on `main`. Older versions get none.

## What Symbiote guards against

Symbiote reads code it does not trust, asks models it does not trust, and runs tests that both contributed to. It is built so that none of them can take over your computer.

| From | What stops it |
| --- | --- |
| A hostile project | What runs from the project runs in a copy, as the user `agent`: without keys, without a view of Symbiote's files or of other copies, and without internet. Git runs without the project's hooks and file watchers. Filters from your own Git settings, such as Git LFS, still run on files the project specifies. Hidden repositories and odd paths are refused, and links and submodules are left out. Programs are only started from absolute folders in your `PATH`. |
| A model's answer | Its commands run in a copy of its own that is thrown away. Only the difference to the commit it started from is taken from there, and only in files a round may touch. Tests and fixes are checked in a fresh copy that no model has touched. |
| A test's output | It is cut to a fixed size and read as data. |
| A web page you have open | The dashboard answers only to `localhost`, `127.0.0.1` and `ts.net` names, and changes nothing in your projects. |
| Other accounts on this computer | Working copies are in folders only you can open. |

Your model key is read from the environment and is never saved, printed, or passed to another program. A conversation with a model is stored in the project's own records until no later step can go on with it, and then deleted.

## What it does not guard against

Decide for yourself whether you can accept these.

- The model service sees your code: your Markdown documents, TLA+ specs, and whatever else the models read. Files whose names are on a [fixed list](crates/engine/src/project/paths.rs) of typical secrets are never in a copy. A password in any other file can be sent.
- Installing the dependencies of a project runs with internet, so their code can send out whatever is in that copy. Your keys are not in there, and nothing a model wrote runs with internet.
- A copy is walled off with Linux namespaces, and all copies share one kernel. A hole in the kernel can let a command out, so keep nothing else on the machine.
- Code in a copy can lie: a hostile project or dependency can make a test look passed or failed. Someone should read a fix before it is merged, and you should use `--auto-land` or delivery to GitHub only where you trust the project's tests and dependencies.
- Your agent works on your computer, and `symbiote next` gives it a test that a model wrote. Read the test before you run it.
- The open dashboard has no password, so every account on this computer can read it while it runs.
- Symbiote trusts the Git settings of any checkout you give it, including a `.git` folder from somebody else. Clone a project yourself instead of unpacking one that came with its own `.git`.
- If you put a program of your own at `.git/symbiote/verify`, delivery to GitHub runs it as a check on this computer with the project's code.
