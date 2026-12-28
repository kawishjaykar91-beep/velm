# VELM Engineering Guidelines (`AGENTS.md`)

Permanent engineering invariants for contributors and AI-assisted sessions in this repository:

- **Repository architecture:**
  - `crates/velm-core/` — Pure-Rust protocol kernel (`MIT OR Apache-2.0`), zero external crate dependencies, pure `std` only. No OS/filesystem/clock/env/io/net/process calls, no `HashMap`/`HashSet` (keep iteration deterministic with `BTreeMap`/`BTreeSet`), no `unsafe`, and keep it `wasm32`-ready.
  - `crates/velm-cli/` — Command-line binary `velm` (`MIT OR Apache-2.0`), zero external dependencies unless explicitly approved.
- **One small, verified task at a time:** Keep edits strictly within task scope. Do not add speculative features or unrequested abstractions.
- **Spec-first rule:** Any change to binary framing, opcodes, canonical ordering, merge semantics, or checkpoint validation updates `spec/v0.1-format.md` first, before editing code.
- **Encoding & hygiene:** Write all text files in UTF-8 without BOM with LF line endings (`*.velm binary` per `.gitattributes`). Keep formatting clean with `cargo fmt --all`.
- **Verification gate before finishing any code task:** Run:
  1. `cargo fmt --all -- --check`
  2. `cargo test --workspace`
  3. `cargo clippy --workspace --all-targets -- -D warnings`
- **Commit safety:** Do NOT run `git commit`, `git tag`, or `git push` unless explicitly instructed.
- **Interop isolation:** Cross-language conformance decoders and experiments live under isolated directories (e.g., `interop/<lang>/`) and consume `spec/v0.1-format.md` and `spec/vectors/` without modifying `velm-core`.
