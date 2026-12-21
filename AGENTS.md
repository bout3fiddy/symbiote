# Symbiote

Follow `TIGER_STYLE.md` for all architecture and code decisions.

## Rules

Omit all source comments, including doc comments. Omit conventional unit and smoke tests, WASM targets, and CI workflows. Keep API keys, transcripts, and product-specific code out of the repository. Avoid paid calls during development. Never publish or push without explicit instruction.

## Verification

Validate changes with offline simulation, fixture replay, and these commands.

- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo run --locked -- simulate --seed 42`

Prose by Antigravity CLI model gemini-4-neon-medium.
