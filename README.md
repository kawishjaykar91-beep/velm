# VELM — The Living Data Layer

An open, self-merging binary file standard (`.velm`) with planned file-level cryptography.

> **Status:** **Phase 1 Complete / Phase 2 Complete** (`v0.1.0-dev`, format `v1`). Both workspace crates (`velm-core` and `velm-cli`) are pure Rust with zero external dependencies. Format and APIs are not yet stable for production data. Phase 3 features (`TEXT_INSERT`/`TEXT_DELETE` `0x05`/`0x06`, history-pruning compaction, `Ed25519` signing, and `XChaCha20-Poly1305` encryption) are **not implemented yet**.

## Why VELM?

Today's software forces a bad trade-off:

- **Static local files** (`.docx`, `.pdf`, `.xlsx`, `.json`) cannot merge themselves, so editing offline across devices or collaborators forks them into conflicting duplicates.
- **Cloud apps** solve collaboration by locking user data on corporate servers, behind subscriptions, accounts, and internet access.

VELM aims to be a compact, self-contained binary file format whose edit history, merge logic, and cryptography live inside the file itself—working 100% offline and merging cleanly whenever two copies meet.

## Core Properties

- **Self-merging (CRDTs):** LWW-Registers (with tombstones) and Causal Add-Wins OR-Sets guarantee concurrent offline edits converge deterministically without lost work.
- **Merkle DAG history:** Content-addressed (`SHA-256`), causally ordered change history with Lamport timestamps, supporting branching, time-travel, history inspection, and diffing.
- **Integrity & snapshots:** IEEE CRC-32 header/chunk framing, deep DAG verification (`velm verify`), crash-safe atomic writes, and verifiable `CHECKPOINT` snapshots (`chunk_type = 0x02`).
- **Planned file-level cryptography:** `Ed25519` signatures and `XChaCha20-Poly1305` AEAD encryption inside the file container (Phase 3, not yet implemented).

## Repository Layout

- `docs/` — Architecture notes and design documentation (`docs/blueprint.md`).
- `spec/` — Format specifications (`spec/v0.1-format.md`).
- `crates/velm-core/` — Pure Rust core library (no CLI or OS-specific I/O assumptions, zero external dependencies).
- `crates/velm-cli/` — Command-line tool (`velm`) for creating, editing, inspecting, verifying, and merging `.velm` files.

## Quickstart

Requires Rust 1.85+ (`edition = "2024"`). Both workspace crates have zero external dependencies.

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

### Causal OR-Sets & Offline Add-Wins Merge

Register keys and OR-Set keys live in independent namespaces. On concurrent offline edits, add wins over remove.

```sh
# Start from a shared base file
cargo run --bin velm -- create base.velm
cargo run --bin velm -- sadd base.velm tags rust --actor 01010101010101010101010101010101
cargo run --bin velm -- sadd base.velm tags crdt --actor 01010101010101010101010101010101

# Copy into two offline replicas (use `copy` on Windows cmd or `cp` in PowerShell/bash)
cp base.velm alice.velm
cp base.velm bob.velm

# Edit both copies independently offline
cargo run --bin velm -- srem alice.velm tags crdt --actor 0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a
cargo run --bin velm -- sadd bob.velm tags crdt --actor 0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b
cargo run --bin velm -- sadd bob.velm tags binary --actor 0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b

# Merge in either order -> byte-for-byte identical output
cargo run --bin velm -- merge alice.velm bob.velm -o merged.velm
cargo run --bin velm -- show merged.velm
# set tags = {"binary", "crdt", "rust"}
```

### Time-Travel, History & Diffing

Replace `<prefix_a>` / `<prefix_b>` with short hex node prefixes printed by `set`, `del`, `sadd`, `srem`, or `history`.

```sh
cargo run --bin velm -- history merged.velm --limit 5
cargo run --bin velm -- history merged.velm --reverse
cargo run --bin velm -- show merged.velm --at <prefix_a>
cargo run --bin velm -- diff alice.velm bob.velm
cargo run --bin velm -- diff merged.velm --from <prefix_a> --to <prefix_b>
```

### Integrity Verification & Checkpoints

`velm checkpoint` appends a canonical, DAG-verified `CHECKPOINT` snapshot (`chunk_type = 0x02`). `set`/`del`/`sadd`/`srem`/`merge` continue writing `CHANGE_NODE`-only files so stale snapshots are never carried forward.

```sh
cargo run --bin velm -- checkpoint merged.velm
cargo run --bin velm -- inspect merged.velm
cargo run --bin velm -- verify merged.velm
cargo run --bin velm -- verify merged.velm --max-chunk-bytes 1048576
```

## Command Reference

Run `cargo run --bin velm -- --help` for full usage notes.

| Command | Usage | Summary |
| --- | --- | --- |
| `create` | `velm create <path>` | Create a new empty `.velm` file (refuses to overwrite). |
| `set` | `velm set <path> <key> [<value>] [--type string\|i64\|bool\|null\|hex] [--actor <32-hex-chars>]` | Set an LWW-Register key (`string` default; `<value>` optional for `null`). |
| `del` | `velm del <path> <key> [--actor <32-hex-chars>]` | Write a tombstone deleting an LWW-Register key. |
| `sadd` | `velm sadd <path> <key> [<element>] [--type string\|i64\|bool\|null\|hex] [--actor <32-hex-chars>]` | Add an element to a Causal OR-Set. |
| `srem` | `velm srem <path> <key> [<element>] [--type string\|i64\|bool\|null\|hex] [--actor <32-hex-chars>]` | Remove causally observed element(s) from a Causal OR-Set. |
| `show` | `velm show <path> [--at <node-prefix>]` | Display materialized registers and OR-Sets at HEAD or a historical node. |
| `history` | `velm history <path> [--limit <n>] [--reverse]` | Print topological DAG history (newest-first by default). |
| `diff` | `velm diff <file_a> <file_b>` / `velm diff <path> --from <prefix_a> --to <prefix_b>` | Diff materialized register and OR-Set states between files or nodes. |
| `inspect` | `velm inspect <path>` | Show file size, format version, roots, heads, checkpoint summary, and node list. |
| `merge` | `velm merge <file_a> <file_b> -o <output>` | Merge two `.velm` DAGs deterministically into a `CHANGE_NODE`-only file. |
| `verify` | `velm verify <path> [--max-chunk-bytes <n>]` | Deep-verify header/chunk CRCs, node hashes, DAG invariants, and checkpoints. |
| `checkpoint` | `velm checkpoint <path>` | Rewrite file atomically with a canonical `CHECKPOINT` snapshot chunk. |

Global flags: `-h` / `--help`, `-V` / `--version`.

## Roadmap

1. **Phase 1 — Minimal Kernel (Complete):** `v0.1-alpha` binary spec, pure-Rust IEEE CRC-32 and FIPS 180-4 SHA-256, TLV codec, Merkle DAG, LWW-Register merge with tombstones, and initial CLI.
2. **Phase 2 — Git-Style CLI, OR-Sets & Checkpoints (Complete):** `velm` binary naming and `.gitattributes`, time-travel (`show --at`), `history`, `diff`, deep `verify` audit and crash-safe atomic writes, Causal Add-Wins OR-Sets (`0x03`/`0x04`), and verifiable `CHECKPOINT` snapshots (`0x02`).
3. **Phase 3 — Conformance, Text CRDT & Cryptography (Planned):** Golden cross-language conformance vectors and independent decoders, fuzzing and `wasm32` build verification, sequence/text CRDT (`TEXT_INSERT`/`TEXT_DELETE`, `0x05`/`0x06`), history-pruning compaction, `Ed25519` signatures, and `XChaCha20-Poly1305` encryption.
4. **Phase 4 — Direct Sync & Ecosystem (Planned):** Optional peer-to-peer sync (QUIC), published open specification, multi-language SDKs, and `v1.0` stability guarantees.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option (`MIT OR Apache-2.0`).

<br/>

<p align="center">
  <img src="https://capsule-render.vercel.app/api?type=waving&color=0:F97316,100:DC2626&height=110&section=footer" width="100%" alt="footer banner" />
</p>

<p align="center"><sub>made with &lt;3 by kawish · thanks for stopping by</sub></p>
