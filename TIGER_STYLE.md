# Tiger Style

Symbiote is a standalone Rust software maintenance harness. Accuracy comes first. Every rule below targets a concrete failure mode in this repository.

## Bounds and Ownership

Bound every input, queue, retry counter, and external operation with named constants carrying explicit units, such as `MAX_QUEUE_DEPTH_ITEMS`, `MAX_RETRY_COUNT`, and `COMMAND_TIMEOUT_MS`. Reject malformed inputs and exhausted capacity with distinct typed errors.

Give every piece of mutable state a single owner. Forbid `Mutex`, `RwLock`, `Condvar`, and `unsafe` Rust across the workspace.

## Deterministic Core

Model each workflow stage as an enum variant holding only the data valid in that phase. Only the core decides state transitions, and every transition is deterministic. Shell layers execute side effects and return typed results to the core. Keep I/O, system clocks, and random state out of core modules. Keep project and language specifics outside core so the transition machine stays pure.

Assert invariants separately at write boundaries and at read boundaries. Check bounds and phase rules before persisting records, then verify those invariants again when loading state back from disk.

## Durable Execution

Persist intent and charge the operation budget before dispatching any external work. Write the planned action and deduct its cost before starting a subprocess or remote call. Treat interrupted work as uncertain. Reconcile durable state against observed external state on recovery, and never retry blindly.

Never allow a model to specify arbitrary local commands or file paths. Route all actions and targets through typed, allowlisted operations owned by the harness.

## Verification and Landing

Every functional bug fix requires a repeatable failing reproducer running inside an isolated sandbox. An independent judge confirms that the reproducer fails before the fix and passes afterward, alongside clean project checks. Verify the base revision before merging so changes land only against the verified base commit.

Exercise the transition machine inside a deterministic seeded simulator. Every new invariant needs a failing scenario or mutation that trips it. Every escaped bug keeps a permanent replay seed in the repository so the regression stays reproducible.
