# The app

`symbiote app [PATH] --port 7420` serves a live dashboard on this computer and prints its address. It shows every project attached by URL, up to 16. A project attached by path only shows up when you give that path, or when no project is attached by URL and you start the app in its folder. If the app is already open on that port, the command prints its address and ends. The app finds projects when it starts, so start it again after attaching a new one.

It cannot start, stop, or land anything, and it runs beside `attach` without touching it.

It listens on `127.0.0.1` and answers only requests addressed to `localhost`, `127.0.0.1`, or a `ts.net` name. There is no password, so every account on this computer can read the code, claims, and proofs shown there while it is open. To open it on a phone, share the port inside your own tailnet:

```
tailscale serve --bg --https=7443 http://127.0.0.1:7420
```

Everyone the tailnet lets through can read it too. Never use `tailscale funnel` with it.

## Projects and home

The first page lists every project, the one with the most open bugs at the top. With one project, the app opens its home at once. Both pages show counts and pictures from the records and leave the judging to you.

- **Proven bugs open**: a failing test has shown the bug is real, and no fix for it has been merged.
- **Not yet proven**: a bug that was found or handed in, with no failing test so far. It counts once, however many times it was tried.
- **Critical, High, Medium, Low**: how serious the finder rated the bug. A bug handed in by a person or an agent is **Not rated** until a finder has read it.
- **Open bugs by step**: every square is an open bug, piled up at the step it waits for. It has the colour of how serious the bug is, or is dotted while the bug is not yet proven. A blue edge means it is being worked on. The time says how long the one that has waited longest has been there. A proven bug goes back to `Prove` when its test has to be written again.
- **Resting**: a proven bug whose rounds have all failed so far. Symbiote runs its test again by itself after a rest, and the time says when the next one is due. The [command line guide](cli.md) has the rule for how long.
- **Given up**: Symbiote has stopped trying, and the bug is not coming back by itself. It starts again once the bug is reported again with `symbiote bug`. The pile is there only while it holds a bug.
- **Code read since last change**: the share of lines in files that Symbiote started to read after their last edit. Earlier days use today's file sizes.
- **Bugs fixed**: fixes that were merged, and bugs whose failing test passes by now.
- **Rules broken**: invariants with a proven bug that is still open. Bugs handed in without a rule are left out.
- **Fixes that came back**: bugs whose merged fix was marked wrong later.

The last part of a project's home is about Symbiote itself. Its three drawings share the same seven days, and the large numbers beside them count the last 24 hours, or the day you touch.

- **Fixes merged**: rounds whose fix was merged, also when the fix was marked wrong later. A fix counts on the day Symbiote confirmed its merge on the main branch, which can be some hours after the merge itself. `Bugs fixed` further up counts bugs instead, so the two can differ.
- **Cents a merged fix**: everything spent on that day, divided by the fixes merged on that day. Searches that found nothing and refused fixes are in it. `Finding` is every step up to the failing test, `Fixing` every step after it. The dashed line is the goal of 10 cents. A day more than three times as dear as the middle one is cut off, with a gap near its top; its number is still the whole amount. A day with no merged fix has no number.
- **Repairs that get through**: of the rounds that wrote a fix and ended on that day, the share that was merged. Rounds that were cut off or still wait to be merged are left out.

Today is dotted, because it is not over yet.

Touch a pile to see its bugs, and a day in a chart to read its figures. Days begin at midnight on the device that shows the page. In the picture of the code, a file with an open bug has the colour of its most serious one, and a file with only unproven bugs is dotted orange.

`Waiting for you` is there only while something waits:

1. A rule Symbiote cannot judge: two sources of the project disagree, or models called the rule wrong.
2. Fixes to approve, in a project that does not merge by itself.
3. Today's allowance is used up.

The counts are in `crates/app/web/health.ts`, the waiting list in `crates/app/web/focus.ts`.

## The map

Nothing about a project is written down manually. The files are the ones Symbiote may check. The map joins two files when

- one imports the other,
- at least two commits changed both, not counting commits that touched more than twelve files, or
- a run traced both: the note it left mentions the file, the model asked to read it, or the fix changed it.

Files that pull on each other most become an area, nine at most. An area takes its name from the words its file names, folders, and notes share and other areas lack. The map is drawn again after every finished run and every new commit, so it sharpens as Symbiote works, at no cost. The same code and runs always give the same map.

Each block is a file, sized by its lines of code. Pale blue is being worked on, with an agent on it that shows its stage, orange has an open bug, green is checked, and grain is not checked yet. An arrow points from an area to the one or two areas it imports from most, and a thicker arrow means more imports. When two areas import from each other, the arrow follows the larger number. Very weak links get no arrow.

Text is shown the way it was written: bold, lists and code blocks are formatted, and names from the code are set as code even without marks. Code is coloured by its language. Behind a line, orange means trouble or taken out, and green means added or right. The words that changed within a line are bold.

## The agents

A blue block with eyes is one of Symbiote's agents, and there is one for each run going on now. On the map an agent stands on its file and hops to the next one when it is done. On the other pages the agents stand in the band at the top. Touch one there, or on the large map, to open its run. How it moves follows its stage: it looks from side to side while it reads, and bobs while it writes. When nothing is being worked on, one grey agent sleeps there instead.

The small agent under the tabs shows the page you are on. All of this stands still if the device asks for less motion.

The number at the top of the live page counts those agents. An agent that is `preparing` is reading documents, writing down rules, running the simulator or looking for files, and is not in one of the seven stages yet.

`Being worked on` is never taller than the map. When more files are going on than fit, the list scrolls and says how many are below.

## Design

`crates/app/web/tokens.json` contains every colour, size, and time. Each file in `crates/app/web/parts` is one component, used both by the app and by the Paper design file, so nothing is drawn twice. `design_components.json` lists them.

Change a part, then:

```
bun crates/app/web/tools/build.ts
bun crates/app/web/tools/paper.ts
```

The first writes `crates/app/dist`, which the binary embeds. Install its tools first: copy `crates/app/web/tools/package.json` to `target/web` and run `bun install` there.

The second sends changed parts to the design file in [Paper](https://paper.design/) and needs its desktop app, write access to that file, and the file's ID in `PAPER_FILE`. `./tiger` fails when parts, tokens, Paper, and `dist` disagree. Without access, open the pull request anyway and say so; a maintainer will update the design file.
