# Security

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on this repository's Security tab, so only the maintainer sees it. Say what an attacker can do, and give the smallest repository or input that shows it.

Fixes go to the newest version on `main`. Older versions get none.

## What Symbiote guards against

Symbiote reads code it does not trust, asks models it does not trust, and runs tests that both contributed to. It is built so that none of them can take over your computer.

| From | What stops it |
| --- | --- |
| A hostile project | Nothing from the project runs on this computer. Git runs without the project's hooks and file watchers. Filters from your own Git settings, such as Git LFS, still run on files the project specifies. Hidden repositories and odd paths are refused, and links and submodules are left out. Programs are only started from absolute folders in your `PATH`. |
| A model's answer | It is read as data. A model can ask to read files of the project, but it cannot run a command on this computer. The tests and fixes it writes run in the sandbox. It can only change files a round may touch. |
| A test's output | It is cut to a fixed size and read as data. |
| A web page you have open | The dashboard answers only to `localhost`, `127.0.0.1` and `ts.net` names, and changes nothing in your projects. While a page is open, it deletes sandboxes that a crashed Symbiote left behind. |
| Other accounts on this computer | Working copies are in folders only you can open. |

Your model key is read from the environment and is never saved, printed, or passed to another program. Conversations with models are not stored either.

## What it does not guard against

Decide for yourself whether you can accept these.

- Both services see your code. The sandbox service gets the committed files except those whose names are on a [fixed list](crates/engine/src/project/paths.rs) of typical secrets, and the model service gets your Markdown documents, TLA+ specs, and whatever else the models read. A password in any other file is sent too.
- Sandboxes can reach the internet, so code in a project or its dependencies, or a test or fix that a model wrote, can send out whatever is in its sandbox. Your keys are not in there.
- Code in the sandbox can lie: a hostile project or dependency can make a test look passed or failed. Someone should read a fix before it is merged, and you should use `--auto-land` or delivery to GitHub only where you trust the project's tests and dependencies.
- Your agent works on your computer, and `symbiote next` gives it a test that a model wrote. Read the test before you run it.
- The open dashboard has no password, so every account on this computer can read it while it runs.
- Symbiote trusts the Git settings of any checkout you give it, including a `.git` folder from somebody else. Clone a project yourself instead of unpacking one that came with its own `.git`.
- If you put a program of your own at `.git/symbiote/verify`, delivery to GitHub runs it as a check on this computer with the project's code.
- Two computers with the same name on one E2B account can mistake each other's sandboxes for leftovers and delete them.
