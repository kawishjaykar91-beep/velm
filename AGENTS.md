# VELM Engineering Guidelines (`AGENTS.md`)

Guidelines for contributors and AI-assisted coding sessions in this repository:

- **One small, verified task at a time:** Implement one small, testable module or change per prompt. Do not add speculative features or unrequested abstractions.
- **Minimal dependencies:** Avoid unnecessary external dependencies in `velm-core`. Justify every new crate before adding it.
- **Dual licensing:** All workspace crates must be licensed under `MIT OR Apache-2.0`.
- **Portable core:** Keep `velm-core` pure Rust with no CLI or OS-specific I/O assumptions so it can compile cleanly to WebAssembly and other targets later.
- **Verify changes:** Run `cargo test --workspace` and `cargo clippy --workspace` after every code change.
