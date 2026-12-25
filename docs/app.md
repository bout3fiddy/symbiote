# The app

`symbiote app [PATH] --port 7420` serves a live dashboard on this computer and prints its address. It shows every project attached by URL, up to 16. A project attached by path only shows up when you give that path, or when no project is attached by URL and you start the app in its folder. If the app is already open on that port, the command prints its address and ends. The app finds projects when it starts, so start it again after attaching a new one.

It cannot start, stop, or land anything, and it runs beside `attach` without touching it. While a page is open, it asks the sandbox service every 45 seconds how much room is left. That also clears away sandboxes that a crashed Symbiote left behind on this computer.

It listens on `127.0.0.1` and answers only requests addressed to `localhost`, `127.0.0.1`, or a `ts.net` name. There is no password, so every account on this computer can read the code, claims, and proofs shown there while it is open. To open it on a phone, share the port inside your own tailnet:

```
tailscale serve --bg --https=7443 http://127.0.0.1:7420
```

Everyone the tailnet lets through can read it too. Never use `tailscale funnel` with it.

## Projects and home

The first page lists every project, with the project most in need of a person at the top. With one project, the app opens its home at once. Home lists what to look at, most important first:

1. Symbiote has stopped.
2. A bug it cannot fix: two or more attempts failed. The first three are listed one by one.
3. Fixes that passed every test over an hour ago and are not merged.
4. Open bugs that may be gone: the newest test passes, or a fix landed in the same file later.
5. Runs from the last day that stopped when the allowance ran out.
6. The three riskiest files with over 20 edits this month that have not been checked.

A line is there only while it is true. The rules are in `crates/app/web/focus.ts`.

## The map

Nothing about a project is written down manually. The files are the ones Symbiote may check. The map joins two files when

- one imports the other,
- at least two commits changed both, not counting commits that touched more than twelve files, or
- a run traced both: the note it left mentions the file, the model asked to read it, or the fix changed it.

Files that pull on each other most become an area, nine at most. An area takes its name from the words its file names, folders, and notes share and other areas lack. The map is drawn again after every finished run and every new commit, so it sharpens as Symbiote works, at no cost. The same code and runs always give the same map.

Each block is a file, sized by its lines of code. Blue is being worked on and shows its stage, orange has an open bug, green is checked, and grain is not checked yet. An arrow points from an area to the one or two areas it imports from most, and a thicker arrow means more imports. When two areas import from each other, the arrow follows the larger number. Very weak links get no arrow.

Text is shown the way it was written: bold, lists and code blocks are formatted, and names from the code are set as code even without marks. Code is coloured by its language. Behind a line, orange means trouble or taken out, and green means added or right. The words that changed within a line are bold.

## Design

`crates/app/web/tokens.json` contains every colour, size, and time. Each file in `crates/app/web/parts` is one component, used both by the app and by the Paper design file, so nothing is drawn twice. `design_components.json` lists them.

Change a part, then:

```
bun crates/app/web/tools/build.ts
bun crates/app/web/tools/paper.ts
```

The first writes `crates/app/dist`, which the binary embeds. Install its tools first: copy `crates/app/web/tools/package.json` to `target/web` and run `bun install` there.

The second sends changed parts to the design file in [Paper](https://paper.design/) and needs its desktop app, write access to that file, and the file's ID in `PAPER_FILE`. `./tiger` fails when parts, tokens, Paper, and `dist` disagree. Without access, open the pull request anyway and say so; a maintainer will update the design file.
