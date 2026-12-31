# Symbiote

Follow `TIGER_STYLE.md` for all architecture and code decisions.

The economic model in `crates/core/src/economy` is the core of Symbiote. It learns which model and which step should get the money to fix bugs well. Every stage and variable is a knob for it to turn, so let it decide instead of fixing a choice in code.

## Rules

Omit all source comments, including doc comments. Omit conventional unit and smoke tests, WASM targets, and CI workflows. Keep API keys, transcripts, and product-specific code out of the repository. Avoid paid calls during development. Never publish or push without explicit instruction.

## Verification

Run `./tiger` on an offline Mac or Linux host with cached dependencies, Python 3.11+, Git, Bun, Rust,
rustfmt and Clippy. It runs these checks in order.

- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --test tiger_style`
- `./dst` (200 seeded rounds and offline end-to-end checks)
- `bun crates/app/web/tools/paper.ts check`

Keep all automated behavior checks in ./dst. Individual fixtures are optional diagnostics.

Prose by Antigravity CLI model gemini-4-neon-medium.
