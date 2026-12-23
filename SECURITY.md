# Security

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on this repository's Security tab, so only the maintainer sees it. Say what an attacker can do, and give the smallest repository or input that shows it.

Fixes go to the newest version on `main`. Older versions get none.

## What Symbiote guards against

Symbiote reads code it does not trust, asks models it does not trust, and runs tests that both had a hand in. It is built so that none of them can take over your computer.

| From | What stops it |
| --- | --- |
| A hostile project | Nothing from the project runs on this computer. Git runs without the project's hooks, converters and file watchers. Hidden repositories and odd paths are refused, links and submodules are left out. Programs are only started from absolute folders in your `PATH`. |
| A model's answer | It is read as data. A model can ask to read files of the project, but it cannot run a command. It can only change files a round may touch. |
| A test's output | It is cut to a fixed size and read as data. |
| A web page you have open | The dashboard answers only on this computer, only to its own address, and changes nothing. |
| Other accounts on this computer | Working copies are in folders only you can open. |

Your model key is read from the environment. It is never saved, printed or handed to another program. Conversations with models are not stored either.

## What it does not guard against

Decide for yourself whether you can live with these.

- **Both services see your code.** The sandbox service gets every committed file except those named like secrets. The model service gets what the models read. A password inside an ordinary file goes with it.
- **Sandboxes can reach the internet.** Code in a project, or in one of its dependencies, can send away what is in its sandbox. Your keys are not in there.
- **Code in the sandbox can lie.** A hostile project or dependency can make a test look passed or failed. Someone should read a fix before it is merged. Use `--auto-land` or delivery to GitHub only where you trust the project's tests and dependencies.
- **Your agent works on your computer.** `symbiote next` hands it a test that a model wrote. Read it before you run it.
- **The open dashboard has no password.** While it runs, every account on this computer can read it.
- **A `.git` folder from somebody else.** Symbiote trusts the Git settings of a checkout you give it. Clone a project yourself instead of unpacking one that came with its own `.git`.
- **Your own delivery check.** If you put a program at `.git/symbiote/verify`, delivery to GitHub runs it on this computer with the project's code.
- **Two computers with one name on one E2B account.** They can take each other's sandboxes for leftovers and delete them.
