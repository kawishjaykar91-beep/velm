# VELM — The Living Data Layer

An open, encrypted, self-merging binary file standard (`.velm`).

> **Status:** Phase 1 Complete / Phase 2 In Progress (`v0.1.0-dev`). Core kernel and CLI are functional for local `.velm` files; format and APIs are not yet stable for production data. Encryption and Ed25519 signatures are planned for Phase 3 and are not implemented yet.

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

## Quickstart

Requires Rust 1.85+ (`edition = "2024"`). Both workspace crates currently have zero external dependencies.

### Create, Edit, and Inspect a `.velm` File

```sh
cargo run --bin velm -- create demo.velm
cargo run --bin velm -- set demo.velm title "Field Notes"
cargo run --bin velm -- set demo.velm count 42 --type i64
cargo run --bin velm -- set demo.velm draft true --type bool
cargo run --bin velm -- set demo.velm temp "scratch"
cargo run --bin velm -- del demo.velm temp
cargo run --bin velm -- show demo.velm
cargo run --bin velm -- inspect demo.velm
```

### Offline Fork & Deterministic Merge

```sh
# Start from a shared base file
cargo run --bin velm -- create base.velm
cargo run --bin velm -- set base.velm status "draft" --actor 01010101010101010101010101010101

# Copy into two offline replicas (use `copy` on Windows cmd or `cp` in PowerShell/bash)
cp base.velm alice.velm
cp base.velm bob.velm

# Edit both copies independently offline
cargo run --bin velm -- set alice.velm status "alice" --actor 0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a
cargo run --bin velm -- set alice.velm alice_note "hi" --actor 0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a

cargo run --bin velm -- set bob.velm status "bob" --actor 0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b
cargo run --bin velm -- set bob.velm bob_note "hey" --actor 0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b

# Merge in either order -> byte-for-byte identical output
cargo run --bin velm -- merge alice.velm bob.velm -o merged.velm
cargo run --bin velm -- show merged.velm
```

## Roadmap

1. **Phase 1 — Minimal Kernel (Complete):** `v0.1-alpha` binary format spec (`spec/v0.1-format.md`), zero-dependency pure-Rust `velm-core` (Lamport clocks, IEEE CRC-32, FIPS 180-4 SHA-256, TLV codec, Merkle DAG, LWW-Register merge with tombstones, randomized property tests), and a working `velm` CLI.
2. **Phase 2 — Git-Style CLI & Compaction (In Progress):** CLI polish, additional commands (`log`, `diff`, `checkout`), snapshots/compaction (`CHECKPOINT` chunks), and benchmarks.
3. **Phase 3 — Cryptography & Two-App Proof (Planned):** Ed25519 signing, XChaCha20-Poly1305 encryption, WebAssembly/Python bindings, and two distinct apps sharing the same `.velm` file.
4. **Phase 4 — Direct Sync & Ecosystem (Planned):** Optional peer-to-peer sync (QUIC), published open specification, multi-language SDKs, and `v1.0` stability guarantees.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option (`MIT OR Apache-2.0`).
