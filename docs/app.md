# The app

`symbiote app [PATH] --port 7420` serves a live dashboard on this computer and prints its address. It shows every project attached by URL, up to 16. A project attached by path only shows up when you give that path, or when no project is attached by URL and you start the app in its folder. If the app is already open on that port, the command prints its address and ends. The app finds projects when it starts, so start it again after attaching a new one.

It cannot start, stop, or land anything. It runs beside `attach`, and the only thing it ever writes is the small mark that says which agents somebody is watching.

It listens on `127.0.0.1` and answers only requests addressed to `localhost`, `127.0.0.1`, or a `ts.net` name. There is no password, so every account on this computer can read the code, claims, and proofs shown there while it is open. To open it on a phone, share the port inside your own tailnet:

```
tailscale serve --bg --https=7443 http://127.0.0.1:7420
```

Everyone the tailnet lets through can read it too. Never use `tailscale funnel` with it.

## Finding the way in

A project has four pages. `Home` shows how the code is doing, `Now` shows what is going on, `Invariants` holds what the project must always do, and `Bugs` lists every bug. `Now` is the pipeline, and everything else on it grows out of the line: the map with an agent on every file that is open, and whatever belongs to the station or the agent you press. On a phone, `Home` shows one part at a time, with tabs under the header that stay in reach while you scroll.

Nothing the app shows asks a model anything. It counts and draws from three things: the code in the repository, Symbiote's records, and the files Symbiote has already saved. It works the same with no model key and no agent running.

Everything else is one press deeper. Press an area, a file, a bug or a figure on `Home` and it opens in front of the page: an area shows its files and which of them have bugs, a file shows its bugs, where they are in it and what else makes it risky, and a bug shows its case file. A function that is hard to test is dark in the picture of its file and listed below it. Press one to see how many paths go through it, what makes them, and each line where it can turn: one path straight through, and one more for every `if`, loop, case, `catch`, `&&`, `||`, `??` and `? :`. The path at the top leads back up. Escape, the cross or a press beside it closes it, and the browser's back button works at every level.

The coloured faces on `Home` stand for parts of the code, not for agents:

- **Orange and cross**: a critical or high bug is open, or files with open bugs hold a tenth of the code or more.
- **Pale orange**: only lesser bugs are open.
- **Grey, eyes shut**: no open bug is known, but less than 40% was read since it last changed.
- **Green**: no open bug is known, and at least 40% was read.

The bar beside a face shows the same area by lines of code: files with open bugs, then files that were read, changed since, or never read.

`Invariants` shows everything the project must always do, in two ways. `Actions` goes from what people do with the project down to its rules: an action has books, a book is one promise the project makes, and its rules keep that promise. Beside each action stands its number of open bugs, and below it one square for each of its rules, in the colour of its state. The actions with the most open bugs come first, and an agent stands beside an action while one of its rules is being checked or a bug in it is being tested. Press an action for its books and a book for its tree: the promise on top, its rules below it, and under each broken rule the bugs that break it. On a phone each step takes the place of the one before. The left and right arrow keys turn to the book before or after. A book without an action stands under `No action yet`, and a project without actions starts at its books. In a project without books, each promise stands in the index by itself.

`Rules` lists every rule by itself, broken ones first, with the name of its book. The index beside it narrows the list to one state, to rules about security, to rules in no book, to reports without a rule or to closed rules. The search works from both: it looks in the names of actions and books, the words of the rules, the files that keep them and their bugs. A bug counts once a test proves it. A book without a name is titled by its promise, shortened by a fixed rule in `crates/app/web/invariants.ts`.

A bug's case file starts with where the bug belongs: its action, rule and file, the pile it waits in, the chunk it is fixed with, and the step it is at. A box is left out when there is nothing for it. In the pile and the chunk, the square with an edge is this bug. Below stand the claim, the time since the bug was found, the fixes written and the money spent, then every step so far, the turned down ones in red. Press a step to see what came out of it, which models worked on it, and the code, the test and the fix of that run. In the code, an agent with a magnifier says beside the marked lines why they are wrong, in the words of whoever found the bug; above the fix, one with a hard hat says what the fix makes true. Inside the fix, the one with a magnifier says why a line had to go, and one with a checklist says why the new code is right, in the words of the model that judged the bug and of a reviewer who approved the fix. A change without such a sentence has no bubble. A line the finder named without a reason is marked only. While the bug is open, `Failed tries` lists what did not work, the newest first: press one for its patch, why it failed, the ways to break it that were still open, and its tests. `Chunks it left` says at which step it left a chunk, and why. It is all put together from the records, without asking a model.

`Most likely to break` scores each file out of 100: up to 40 for open bugs, 30 for its hardest function and 30 for edits this month. `Holding up best` lists the files read most often with nothing open, and no change since. The rules for all of this are in `crates/app/web/care.ts`.

## On a slow connection

The page is made to open on a bad phone line. The first answer already holds the style, and the page asks for its code and its data at the same time. That first data is only what `Now` draws: the bugs that are open or rest, every run of theirs, and whatever ended in the last 26 hours, without the long texts. The rest of the code follows once something is on screen. `Home` and the other pages need the whole history, which is many times larger; until it is there they show the three figures of the pipeline. Opening the app with one project lands on `Now`, on a screen of any size, and asks for nothing more than that first data. `Home` asks for the whole history when you open it, on a phone too. On a phone, upright or on its side, `Now` fetches the history only when you ask for the map or open a bug. On a larger screen the page you land on does the same, whether the address names the project or not, and so does a run opened from it. Pressing the `Now` tab there brings the map by itself.

After that the app sends only the runs and bugs that changed. Answers are compressed, and one the browser already has is not sent again. A request is given up when nothing arrives for 15 seconds, not when it takes long, and is tried again after one second, then two, up to half a minute. What was shown stays on the page meanwhile, and the header says `Not connected`, or how long ago the app was last heard. When the app says nothing at all for 35 seconds, the page takes the line for lost and opens a new one. The waits are kept for each project and each kind of data by itself, and news of a change does not cut one short. Only a network that comes back, or a page that is opened again, brings the next try down to a second.

When the rest of the code does not arrive and the page you are on needs it, the page loads itself again once for each build of the app, as soon as the app answers. It no longer does so once the code arrives, `Retry` is pressed or another page is opened; if that page needs the code as well, the wait starts over. If the code is missing after that too, the page stays as it is, says that a part did not arrive and shows `Retry`. Code that arrives gives its build that one try back. A browser that keeps no session storage never loads the page again by itself. `Now` works without that code, and the first page then lists the projects by name with what each is doing. A page that was open while the app was replaced by a newer one has to be loaded again. When only the data comes from a newer start of the app, the page shows that at once and asks for the whole history again; `Home` shows the three figures until it is there.

The page takes its time from the app. That clock only moves forward: a late answer never turns it back, and an app whose own clock is set back is followed once the page is loaded again.

## Projects and home

The first page lists every project, the one with the most open bugs at the top. A project whose whole history is not there yet stands below them as a plain name with what it is doing, and leads to `Now`. Pressing a project opens its `Now`, and its `Home` is one tab away. With one project, the app opens `Now` at once. The first page and `Home` show counts and pictures from the records and leave the judging to you.

- **Proven bugs open**: a failing test has shown the bug is real, and no fix for it has been merged.
- **Not yet proven**: a bug that was found or handed in, with no failing test so far. It counts once, however many times it was tried.
- **Critical, High, Medium, Low**: how serious the finder rated the bug. A bug handed in by a person or an agent is **Not rated** until a finder has read it.
- **Open bugs**: every square is an open bug. `Piles` shows them as Symbiote works on them: each column is a pile, named by the folder, file or rule that ties its bugs, and each card in it is a chunk that is fixed together, with its agent and how far it is from `Repair` to `Merge`. The cards closest to `Merge` are at the top. Below them, bugs in a dashed card wait for that step. Bugs without a pile stand under `On their own`, `Being proved` or `Resting`. `Files` piles them up by the file they are in, under its area, and `Invariants` by the rule book they break, under its action; a bug that breaks two rules stands in both, and the piles with the worst bugs come first. `Steps` piles them up at the step they wait for. It has the colour of how serious the bug is, or is dotted while the bug is not yet proven. A blue edge means it is being worked on. A proven bug goes back to `Prove` when its test has to be written again.
- **Resting**: a bug that no agent can take before a set time. Its last round failed, its fix waits for the next try to be merged, or the bug leading its chunk waits. A bug that is fixed together with others rests until its own time and that of the bug leading the chunk have both passed; once an agent works on the chunk, only its own time counts. Until then it stands under `Resting` and not in the chunk, here, in its case file and on `Now`, and it goes back at the moment its time has passed. Only bugs still in the queue count: one whose last round has ended stands under `Given up`, even when its test is due again later.
- **Given up**: the last round has ended without a fix, and nothing waits in the queue for the bug. Its own page says whether Symbiote runs its test again by itself, and when; the [command line guide](cli.md) has the rule for how long that takes. If not, it starts again once the bug is reported again with `symbiote bug`. The pile is there only while it holds a bug.
- **Code read since last change**: the share of lines in files that Symbiote started to read after their last edit. Earlier days use today's file sizes.
- **Bugs fixed**: fixes that were merged, and bugs whose failing test passes by now.
- **Rules broken**: invariants with a proven bug that is still open. Bugs handed in without a rule are left out.
- **Fixes that came back**: bugs whose merged fix was marked wrong later.

The last part of a project's home is about Symbiote itself: what a merged fix costs, how many runs gave an answer, the slowest step, and the model that wrote the most merged fixes. Press one for the details. The three drawings behind the cost share the same seven days, and the large numbers beside them count the last 24 hours, or the day you touch.

- **Fixes merged**: rounds whose fix was merged, also when the fix was marked wrong later. A fix counts on the day Symbiote confirmed its merge on the main branch, which can be some hours after the merge itself. One fix that mends several bugs counts once. `Bugs fixed` further up counts bugs instead, so the two can differ.
- **Cents a merged fix**: everything spent on that day, divided by the fixes merged on that day. Searches that found nothing and refused fixes are in it. `Finding` is every step up to the failing test, `Fixing` every step after it. The dashed line is the goal of 10 cents. A day more than three times as dear as the middle one is cut off, with a gap near its top; its number is still the whole amount. A day with no merged fix has no number.
- **Repairs that get through**: of the rounds that wrote a fix and ended on that day, the share that was merged. Rounds that were cut off or still wait to be merged are left out.

Today is dotted, because it is not over yet.

`Models` shows what each model does at each step. `Work` is its share of the times a model was asked at that step, and the darkest bar did the most. `Answered` is how often its answer could be used, `Cost` what one time costs, and `Time` how long half of them take at most. Green is the best at that step, red is under 80%. Pale figures rest on fewer than 20 times and are not compared. A step that asks several models counts for each of them, a call that Symbiote stopped itself is not held against the model, and a vote it kept from before is left out. `Merged` counts the fixes a model wrote that were merged, out of those that ran to an end, and `Spent` is everything it cost.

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

A blue block with eyes is one of Symbiote's agents, and there is one for each run going on now. On the map an agent stands on the file it has open right now, outlined in blue. When it opens another one it hops there, and for a few seconds a flag says whether it is reading, searching, testing or writing. An agent that opens a test stands on the file that test is for. On the other pages the agents stand in the band at the top. Touch one there to open its run. It wears and holds what its work needs: glasses and a book while it reads, a lens while it searches, a pencil while it writes, goggles and a flask while it proves a bug, a stopwatch while it tests, and a clipboard while it reviews. One that is fixing keeps its hard hat on whatever it does, and takes out a soldering iron or a hammer when it changes the code. When nothing is being worked on, one grey agent sleeps there instead.

The page of a run that prepared something shows what came out of it: the rules it wrote, the files it found, or the promises in a document. The page of a document shows the rules that came from it.

An agent looks over the edge of an opened file or bug while Symbiote is working on that file.

The small agent under the tabs shows the page you are on. All of this stands still if the device asks for less motion.

Three figures stand above the pipeline:

- **Waiting**: bugs an agent could go on with now. The words below the number name the step most of them wait for. It turns red and says `backed up` when more bugs wait for one step than there are places for agents in all, or agents at work when the places are not known, while at least one agent is at work, and so does the number at that station. Bugs in `Piles` and at `Repair` wait for the same agents, so they count together.
- **At work**: the agents at work, and how many places there are for them.
- **Resting**: bugs in the queue that wait for a set time, such as the next round after one that failed. No agent can take them before that, so they stand at no station and count in no other number here. Press it to see which ones wake first and at which step each goes on. A bug whose time has come moves to `Waiting` by itself. A bug whose last round has ended has left the queue and does not count here.

Shut eyes mean the same everywhere: that bug rests, or that agent has nothing to do.

`The pipeline` is one line with a station for each step. The first three belong to the stage `Find` and the last four to `Fix`, each with the number of agents at work in it. Between them is the station `Piles`: a proven bug waits there, beside others in the same file, or with the same rule, so that one fix can mend them together. Its number is how many bugs wait there, and the arrow compares it with an hour ago. Under the station stand the largest piles, each with how many of its bugs still wait there, of all it has at any step, and last the bugs that are fixed `On their own`. The crowd above it is only the bugs whose repair has not begun. In the replay, waiting bugs are sorted only by file. The crowd at a station is the bugs that wait for that step, coloured by how serious each is, and it jostles more as it grows. The blue agents are at work there: a bug that is picked up moves over to them. Bugs that rest or are given up are left out, whatever their step. When a crowd is too large to draw, the number still counts all of it. The large number is how many bugs are at the step, those that wait and those being worked on, and the arrow how many more or fewer than an hour ago: more is red, or grey when nothing waits there, and fewer is green. A bug counts at one station only: once an agent takes it from the pile, it counts at `Repair`. At `Merge` the tick counts the bugs merged in the last hour and the arrow compares that with the hour before, so more is green. A dashed square means work waits and nobody is on it. The row of seats beside the title shows how many steps run at once and how many may. The chart under the line shows how many waited and how many were at work over the last 24 hours. Play it, or drag along it, to see the pipeline as it was. Every station keeps the room of its largest crowd of the day, so nothing around it moves. The past is worked out from the saved bugs and runs. Of each bug only its latest rest is saved, so a bug that rested before that counts as waiting then.

Press a station and a line runs down from it to what belongs there. A station with agents shows the map with only those agents, and one without lists the bugs that wait. `Read` adds the agents on the rules, `Piles` opens the piles, and `Merge` opens the last 24 hours and the latest events. On a phone the station opens in place, under itself, and lists its agents instead of drawing the map; the map stands at the end of the line, once you ask for it. Press the station again to close it.

Press an agent, on the line, on the map or in a list, to follow it. Its panel shows its life so far, a stop for each step with the time it took: red where it was turned down, grey where it was cut short. Under the current step hang the files it opened in that step, as small pages of the real code. Blue lines are those it read, green ones those it wrote, and a tick or a cross is how a test ended. The numbers are the same files on the map. Play it to see where it went. An agent that has not run a command yet is `Thinking`, and stands at its own file. `Code` opens the closer look: why the last fix was turned down, what it does now, and the bug with its test and its fix. During the replay of the last 24 hours only the life is known.

`Piles` has a row for each pile, first the ones with the most agents at work and then the largest. The bugs that still wait stand loose on the left. A frame holds the bugs that are repaired together, and stands at the step it has reached. A blue frame has its agent beside it, a grey one waits for an agent. The row moves with the replay as well. Bugs whose repair has begun are sorted by the file of that repair, or by their rule when they lie in several files.

An agent that is `preparing` is reading documents, writing down rules, running the simulator or looking for files, and is not in one of the seven stages yet. It stands under `Agents on the rules`, at the station `Read` on `Now`, beside the rule or document it is working on. While an agent writes a rule down, a card shows the sentence as it is being written, a few seconds late. When fewer are writing, the cards show the rules that were written last. A sentence on a card is a draft: Symbiote still checks it, and may refuse it.

Touch an agent under `Agents on the rules`, or `Code` in its panel, to look over its shoulder: the file it has open with those lines in blue, the command it runs, and where it has been. It follows the agent until you press an earlier place, and again when you ask it to.

Proven bugs wait for others like them, so that one repair can mend several. `Repo::piles` returns those piles as Symbiote would form them now, by the same rules it repairs by, and changes nothing. Each pile says what holds it together (`file`, for example, or `rule`) and the rule's row. Its bugs are those that wait and those already being repaired, each with its row, run, file, harm and the time it has waited since. `chunks` lists the runs repaired together, by the run that leads them. Beside the piles stand the half of the work each action belongs to, `find` or `fix`, and how many places are kept for finding when a project may use all of them.

The app learns the rest from the commands Symbiote saves for each run, and from the answer a model is giving, which Symbiote keeps in one small file per run and deletes when the answer is complete. It reads them every few seconds, only while somebody has the page open and only for runs going on now, so what you see is a few seconds late. The file it has open is shown as it was when the run started.

`Agents in the code` shows the code agents have open, with each agent standing at a line. The blue lines are the range its last command read, or the places that hold the words it searched for. The agent walks down them by itself, because Symbiote knows the range and not the line being read at that second. If the file is not in the commit the run started from, the card shows the last file that is. Once an agent has changed something, it stands at the last changed line of that file, with green lines added and orange lines taken out. Opening an agent shows all its changes. After each command of an agent somebody is watching, Symbiote compares its copy with the commit it started from, and keeps up to 64 KB of the difference in a small file that is deleted when the agent is done with the step. That takes about a fifth of a second a command. The app asks for it by touching a file beside it every few seconds, for at most six agents at a time, and Symbiote does nothing extra when nobody is looking. None of it is in the project before it has passed every check.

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
