# Tiger Style

This document adapts [TigerStyle](https://tigerstyle.dev/) and the original TigerBeetle
[guide](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md), which is under
the Apache License 2.0, for Symbiote.
Use these rules to design and review changes. Existing code may still violate them.

Decide in order of **safety, performance, then developer experience**. Never trade correctness
for speed or convenience.

## Who decides what

- Keep the design simple and resolve known failure modes before shipping.
- Only `core` decides state transitions, including retries, verification and delivery. Represent
  each phase as an enum variant with only the data valid in that phase. Given the same inputs,
  the next action must be identical. Pass in time and observations as data. Keep I/O, clocks,
  randomness, language syntax and project-specific logic outside the core.
- Let `engine` persist intent, dispatch work, recover after interruptions and store evidence.
- Have `providers` perform external I/O and return typed observations. A timeout is an observation.
  Whether to retry is a decision for `core`.
- Use `simulation` to exercise the production transitions with scripted inputs and faults.
- Keep the CLI responsible for parsing options, wiring components and presenting results.
- Give each piece of mutable state one owner. Pass observations to that owner to apply changes.
- Forbid `unsafe` Rust, `Mutex`, `RwLock`, and `Condvar`.
- Keep control flow in the parent function. Use pure helpers to compute the changes it applies.
- Build small typed interfaces. Separate diagnostic data, control signals, and metering.

## Provider boundaries

- Wire concrete model, sandbox and advisory adapters in the [factory](crates/providers/src/factory.rs).
  Keep vendor protocols, authentication, retries on the wire and billing details in the adapter.
  Pass typed messages and usage across the model interface. Resolve each model's family, tool
  support, rates and reasoning settings through the [catalog](crates/providers/src/catalog.rs).
- Keep capacity reporting independent of sandbox execution. Skip capacity queries when a task
  only needs inference. Keep persisted budget records readable across upgrades and rollbacks.
- Let the [runtime profile](crates/engine/src/profile/factory.rs) select test discovery rules,
  commands and probe verdicts. Give the sandbox a prepared plan to execute.
- Have the engine own advisory storage. Cache dependency results by source and lockfile digest.
  Bind reviews to the revision and runtime selection. Keep the last complete result if a refresh
  fails.
- Exercise each boundary with an offline substitute. Verify that callers work without credentials,
  network access or a change to the workflow engine.

## Safety, bounds and assertions

- Bound every input, queue, concurrency level, loop, retry count, allocation, and external
  operation with named constants that include explicit units. Check sizes before reading or
  allocating. Give external calls a deadline and cap the total work across retries.
- Use explicit iteration instead of recursion. Split compound branches into simple conditions.
  Handle both sides of each decision, including unexpected input.
- Pace long-lived loops with bounded ticks and explicit stop conditions.
- Adapt static allocation rules to Rust by allowing bounded dynamic allocation. Enforce an explicit
  upper limit on every dynamic buffer, collection, and payload.
- Use explicit integer widths such as `u32`, `u64`, and `i64`. Adapt to Rust by allowing checked
  `usize` only for slice indexing and platform APIs.
- Keep zero-based index, item count, and byte size distinct in types and names. Make rounding
  direction explicit whenever dividing or aligning.
- Handle every error explicitly. Return distinct typed errors for invalid input and resource
  exhaustion.
- Separate programmer failures from operational errors. Crash immediately on broken invariants and
  handle expected runtime faults through typed return values.
- Average at least two meaningful invariant assertions per function across each crate. Count
  release assertions that catch programmer errors. Exclude input validation and duplicate checks.
- Assert what must be true and what must never happen. For example, a completed job must have an
  outcome and must be absent from the active queue.
- Split compound assertions into separate statements so a failure pinpoints the exact broken check.
- Assert preconditions on function entry and postconditions before return.
- Validate compile-time constants and layout assumptions with compile-time assertions.
- Check bounds, identity and phase invariants before each durable write. Validate them again on
  load. Reject corrupt records before they can drive work.
- Keep assertions active in release builds.

## Dispatch and recovery

- Persist intent and debit the operation budget before starting any subprocess or remote call.
- Treat a dropped reply or a crash after dispatch as an unknown outcome. Reconcile the saved
  intent against external state before a retry. If the outcome stays unknown, preserve the
  reservation and stop that operation. Never assume that a missing reply means no charge.
- Retain each attempt and its cost, including failed attempts and rebase reviews. Keep the latest
  verified evidence separate from the history used to calculate cost per durable fix. Report
  findings, approvals and pending proposals separately from fixes that were merged and stayed
  fixed.
- Allowlist typed operations and targets. Never allow models to select arbitrary local commands or
  file paths. Resolve file slots against the verified snapshot. Keep private evidence, credentials
  and product-specific configuration out of the repository.

## Verification and landing

- Require a repeatable failing reproducer in an isolated sandbox for every functional fix.
- Require an independent judge to confirm the defect. Run the same probe repeatedly before and
  after the edit. Require consistent failure on the base, consistent success on the patch and
  clean project checks. Report pre-existing failures separately. A differential pass alone does
  not establish a clean suite.
- Require independent review of the patch and the evidence. Verify the base and candidate
  revisions immediately before merging. Reverify after every rebase. Stop if either revision
  changes after verification.
- Test state transitions and failure paths through deterministic seeded simulation.
- Include negative cases and mid-operation interruptions in simulation runs.
- For every new invariant, add a scenario or mutation that fails if the invariant is broken.
- Keep a permanent replay seed in the repository for each escaped bug. Use synthetic fixtures
  when the original evidence is private.

## Performance

- Write brief performance sketches before designing new mechanisms. Estimate network, disk, memory,
  and CPU costs across latency, bandwidth, and frequency.
- Optimize the largest measured or sketched costs first.
- Batch related work to reduce per-item overhead.
- Borrow large values and reuse buffers within their limits. Minimize copies and repeated
  serialization across boundaries.
- Separate control decisions from hot loops.
- Keep concurrency bounded by explicit limits.
- Prefer the standard library and existing tools. For each new dependency, justify its value,
  build cost and ongoing maintenance in the change description.

## Developer experience

- Limit every function to a hard maximum of 70 lines, from the first line of the signature
  through the closing brace. Include blank lines and simulation code. Split by responsibility.
  Keep the decision visible in one place.
- Limit source lines to 100 columns and indent with four spaces.
- Format Rust with `rustfmt`. Treat compiler and Clippy warnings as errors.
- Put the entry point before its helpers. Declare variables close to use and keep scopes small.
  Avoid duplicate mutable copies of the same fact.
- Use descriptive `snake_case` for files, functions and variables. Avoid abbreviations. Put
  units and qualifiers last, as in `timeout_ms_max` and `payload_bytes_max`.
- Use an options struct when positional arguments could be confused. Set important library
  options explicitly at the call site.
- Follow the local rule in [AGENTS.md](AGENTS.md) and omit source comments, including doc
  comments. Explain design decisions and tradeoffs in documentation and commit messages.
  Give each scenario a name that identifies the behavior and failure it covers.

## Enforcement

Run `./tiger` locally. The [structural check](tests/tiger_style.rs) runs mutations against
itself before scanning the workspace. It uses `syn` to measure Rust functions, including
methods and trait defaults. It checks the 70-line and 100-column limits, source comments,
direct recursion, forbidden primitives and common unbounded reads and channels.

The [architecture checks](tests/tiger/architecture.rs) look for concrete provider names, service
URLs, model identifiers and runtime branches outside their assigned modules. They also check
where workers are built and keep JSON out of the model interface. Replay both forbidden references
and allowed wiring. Review indirect calls and dynamically constructed names by hand.

The check counts distinct `assert!`, `assert_eq!` and `assert_ne!` expressions within each
function, including compile-time assertions in the crate totals. It counts the CLI and
checker separately. It excludes debug assertions and validation macros. The count measures
source expressions. Human review must confirm that they express meaningful invariants.

[Python checks](tests/tiger/python.py) inspect syntax and tokens, check shell syntax and
line widths, and verify crate dependencies and workspace lints. Review indirect calls,
effects, evidence, work bounds and performance by hand. These checks run locally without CI.

## Review checklist

Use the verification commands in [AGENTS.md](AGENTS.md) and replay the affected fixtures offline.
Formatting and linting alone cannot establish compliance. Check the following during review.

- Who owns each decision and each write? What happens at a limit or an interrupted dispatch?
- Which replay catches the failure? Can a retry or rebase lose evidence or hide spend?
- Do the functions, lines and assertions meet the numeric limits? Are the costs bounded?
