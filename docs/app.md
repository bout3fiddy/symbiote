# The app

`symbiote app [TARGET] --port 7420` serves a live dashboard of one project on this computer and prints its address. `TARGET` is a checkout or an attached Git URL. The app only reads: it cannot start, stop, or land anything, and it runs beside a controller without touching it.

It listens on `127.0.0.1` and answers only requests addressed to `localhost`, `127.0.0.1`, or a `ts.net` name. To open it on a phone, share the port inside your own tailnet:

```
tailscale serve --bg --https=7443 http://127.0.0.1:7420
```

Everyone the tailnet lets through can read the code, claims, and proofs shown there. Never use `tailscale funnel` with it.

## The map

Nothing about a project is written down by hand. The files are the ones Symbiote may check. The map joins two files when

- one imports the other,
- commits of at most twelve files changed both, or
- a run traced both: the note it left names the file, the model asked to read it, or the fix changed it.

Files that pull on each other most become an area, nine at most. An area takes its name from the words its file names, folders, and notes share and other areas lack. The map is drawn again after every finished run and every new commit, so it sharpens as Symbiote works, at no cost. The same code and runs always give the same map.

Each block is a file, sized by its lines of code. Blue is being worked on and names its stage, orange has an open bug, green is checked, and grain is not checked yet. An arrow points from an area to the one or two areas it imports from most, and a thicker arrow means more imports. When two areas import from each other, the arrow follows the larger number.

## Design

`crates/app/web/tokens.json` holds every colour, size, and time. Each file in `crates/app/web/parts` is one component, used both by the app and by the Paper design file, so nothing is drawn twice. `design_components.json` lists them.

Change a part, then:

```
bun crates/app/web/tools/build.ts
bun crates/app/web/tools/paper.ts
```

The first writes `crates/app/dist`, which the binary carries. Install its tools first: copy `crates/app/web/tools/package.json` to `target/web` and run `bun install` there. The second sends changed parts to Paper on this computer. `./tiger` fails when parts, tokens, Paper, and `dist` disagree.
