# Symbiote

Follow `TIGER_STYLE.md` for all architecture and code decisions.

The economic model in `crates/core/src/economy` is the core of Symbiote. It learns which model and which step should get the money to fix bugs well. Every stage and variable is a knob for it to turn, so let it decide instead of fixing a choice in code.

## Rules

Omit all source comments, including doc comments. Omit conventional unit and smoke tests, WASM targets, and CI workflows. Keep API keys, transcripts, and product-specific code out of the repository. Avoid paid calls during development. Never publish or push without explicit instruction.

## Verification

Run `./tiger` on offline Linux with cached dependencies, Python 3.11+, Git, Bun, Rust,
rustfmt and Clippy. It runs these checks in order.

- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --test tiger_style`
- `cargo run --locked -- simulate --seed 42`
- `cargo run --locked -- simulate --fixture`
- `cargo run --locked -- simulate --fixture --runtime bun`
- `bun crates/app/web/tools/paper.ts check`

Repeat affected runtime-specific fixtures after targeted edits.

Prose by Antigravity CLI model gemini-4-neon-medium.
