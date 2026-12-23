# VELM — The Living Data Layer

An open, encrypted, self-merging binary file standard (`.velm`).

> **Status:** Early Design & Phase 1 Kernel Development (`v0.1.0-dev`). Not yet stable for production data.

## Why VELM?

Today's software forces a bad trade-off:

- **Static local files** (`.docx`, `.pdf`, `.xlsx`, `.json`) cannot merge themselves, so editing offline across devices or collaborators forks them into conflicting duplicates.
- **Cloud apps** solve collaboration by locking user data on corporate servers, behind subscriptions, accounts, and internet access.

VELM aims to be a compact, self-contained binary file format whose edit history, merge logic, and cryptography live inside the file itself—working 100% offline and merging cleanly whenever two copies meet.

## Core Properties

- **Self-merging (CRDTs):** Conflict-free replicated data types guarantee concurrent offline edits converge without lost work or manual conflict markers.
- **Merkle DAG history:** Content-addressed, causally ordered change history inspired by Git, enabling branching, inspection, and delta-based syncing.
- **App-independent structured data:** Universal primitives (registers, maps, lists, rich text, counters) readable and editable across apps and AI tools.
- **Planned file-level cryptography:** Ed25519 signatures and AEAD encryption (XChaCha20-Poly1305) stored inside the file container itself.

## Repository Layout

- `docs/` — Architecture notes and design documentation.
- `spec/` — Format specifications (drafts and versioned RFCs).
- `crates/velm-core/` — Pure Rust core library (no CLI or OS-specific I/O assumptions).
- `crates/velm-cli/` — Command-line interface for inspecting and manipulating `.velm` files.

## Roadmap

1. **Phase 1 — Minimal Kernel:** Formal `v0.1` spec, Lamport clocks, Merkle DAG, core CRDTs, binary `.velm` encoder/decoder, and property-based merge tests.
2. **Phase 2 — Git-Style CLI & Compaction:** `velm` CLI commands (`init`, `set`, `merge`, `log`, `diff`, `checkout`), snapshots/compaction, and benchmarks.
3. **Phase 3 — Cryptography & Two-App Proof:** Ed25519 signing, XChaCha20-Poly1305 encryption, WebAssembly/Python bindings, and two distinct apps sharing the same `.velm` file.
4. **Phase 4 — Direct Sync & Ecosystem:** Optional peer-to-peer sync (QUIC), published open specification, multi-language SDKs, and `v1.0` stability guarantees.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option (`MIT OR Apache-2.0`).
