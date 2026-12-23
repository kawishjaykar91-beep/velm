# VELM — The Living Data Layer

**Master Project Blueprint & Technical Architecture (v0.1)**

*Architect: Kawish*

*Mission: Replace 1970s dead static files and rented cloud silos with an open, universal, self-merging, encrypted file standard.*

## 1. Executive Summary

Every modern computer, smartphone, and AI workflow still runs on a broken 50-year-old assumption: **that a file is a dead, static snapshot of bytes.**

Because files (`.docx`, `.pdf`, `.xlsx`, `.json`) cannot merge themselves when edited in two places, humanity was forced into a terrible trade-off:

1. **Use local files** and suffer from endless duplicates (`project_final_v2_REAL.docx`), lost edits, and broken sharing.

2. **Rent cloud silos** (Google Docs, Notion, Figma) where giant corporations hold your data hostage, charge monthly rent, and lock you out when your internet drops.

**VELM (The Living Data Layer)** is a pure-software, open-source foundational standard—the **"SQLite of Living Files."** Derived from *vellum* (durable historical parchment built to survive centuries and be layered over time), VELM defines a compact, binary file container (`.velm`) that carries its own conflict-free edit history, cryptographic security, and structured, AI-readable data inside the file itself.

Anyone can edit a `.velm` file completely offline on any device, share it over USB, WhatsApp, email, or peer-to-peer Wi-Fi, and drop two edited copies together to watch them **merge automatically with zero data loss and zero central servers.**

## 2. Why We Are Making This (The Global Gap)

### The 4 Fatal Flaws of Today's Digital World

* **Dead Files Fork Permanently:** Sending a file doesn't share it—it creates an orphan copy that can never cleanly rejoin the original.

* **Cloud Apps Are Rented Cages:** If a cloud company raises prices, bans your account, gets hacked, or shuts down, your life's work vanishes.

* **Apps Hold Data Hostage:** A note written in App A cannot easily be viewed as a table in App B or updated safely by an AI agent without brittle export/import conversions.

* **AI Struggles With Legacy Formats:** Formats like PDF were designed for paper printers in 1993. When AI tools read them, tables, reading order, and document structure collapse.

### Why This Can Become a World Dependency

* **Zero Gatekeepers:** Nobody can stop an open file format. Just like `.zip`, `.pdf`, Git, and SQLite, it requires zero permission from Apple, Google, or Microsoft.

* **The "Git Rule" (Day-1 Solo Value):** Even if only *one* person uses it on their laptop offline, it gives them an instant time machine, corruption-proof history, and effortless multi-device merging.

* **Network-Agnostic:** It works on a local hard drive, a USB stick, an email attachment, cheap cloud storage, *and* direct device-to-device (P2P) networks.

## 3. What We Are Making: The 5 Superpowers of a Living File

Every `.velm` Living File has five built-in capabilities:

1. **Self-Merging by Default:** Two people (or two of your own devices) can edit the same file offline for weeks. Merging them is mathematically guaranteed to converge to the exact same state—no manual conflict markers, no lost work.

2. **Built-In Time Machine:** Every edit is stored as a signed node in a compressed history graph. You can inspect who changed what, branch ideas, or rewind to any exact millisecond in history.

3. **App-Independent & AI-Readable:** Data is stored in clean, universal primitives (Rich Text, Maps, Lists, Tables, Counters) rather than secret proprietary blobs. A Markdown editor, a Kanban board, a spreadsheet viewer, and an AI assistant can all safely read and edit the *exact same file*.

4. **File-Level Cryptography:** Encryption and read/write permissions live *inside* the file. You can send a `.velm` file across untrusted chat apps or public servers without exposing your data.

5. **Tiny & Blazing Fast:** Columnar binary encoding and periodic snapshots ensure files stay compact (kilobytes to megabytes, not bloated gigabytes) and load in milliseconds.

## 4. How It Will Work (Deep Technical Architecture)

The engine is designed as five cleanly separated layers so each part can be tested, upgraded, and proven independently.

### Layer 1: Binary Container Format (`.velm`)

A single `.velm` file is a self-contained, append-friendly binary container:

* **Magic Header (16 bytes):** Identifies the file as VELM (`VELM\x01`), format version, and feature flags (e.g., encrypted vs. plaintext).

* **Snapshot Block:** A compressed, columnar representation of the current document state for instant loading (no need to replay 100,000 old edits just to open the file).

* **Delta / Operation Log:** A compact, content-addressed sequence of recent changes (operations) stored using varint encoding and Zstandard (`zstd`) compression.

* **Footer / Index:** Byte offsets and cryptographic checksums (BLAKE3) to detect disk corruption instantly.

### Layer 2: Causality & History (The Merkle DAG)

Instead of relying on unreliable wall-clock time (which drifts between laptops and phones), VELM tracks causality using a **Merkle Directed Acyclic Graph (DAG)**—the same core idea that makes Git indestructible:

* Every change (or batch of changes) has a unique **Change Hash** computed over its contents and the hashes of its parent changes.

* **Hybrid Logical Clocks (HLC) / Lamport Timestamps** provide a deterministic total ordering so every device resolves simultaneous edits identically.

* Syncing two files is simply a **set-reconciliation problem**: compare the tip hashes (heads) of both DAGs, exchange only the missing change nodes, and merge.

### Layer 3: Conflict-Free Data Engine (CRDTs)

At the heart of VELM is a set of **Conflict-Free Replicated Data Types (CRDTs)** that guarantee strong eventual consistency:

* **LWW-Register (Last-Write-Wins):** For simple fields (titles, settings, numbers), resolved deterministically via Lamport timestamp + Peer ID tie-breaker.

* **Map (Nested Key-Value):** Allows arbitrary JSON-like trees and structured schemas.

* **List / Rich Text (Fugue or RGA algorithm):** Handles concurrent character-by-character text editing without interleaving glitches (so two people typing at the same spot never produce scrambled words).

* **Counter (PN-Counter):** For inventories, votes, budgets, and metrics that increment/decrement safely offline.

* **Rich Text Marks:** Overlapping formatting ranges (bold, italic, comments, links) that merge cleanly even when applied offline.

### Layer 4: Security & Trust (File-Level Cryptography)

* **Identity & Signatures (`Ed25519`):** Every change node is signed by the author's cryptographic keypair, proving *who* made every edit and preventing tampering.

* **Confidentiality (`XChaCha20-Poly1305`):** Authenticated encryption (AEAD) protects the payload so untrusted relays or storage providers see only opaque ciphertext.

* **Local-First Permissions (Capability Keys):** Read/write access and key rotation are modeled directly in the DAG so groups can add or revoke collaborators without a central auth server.

### Layer 5: Open Schema & AI Interface

* **Additive Schema Evolution:** Apps never break older or newer versions of a `.velm` file. Unknown fields are preserved untouched during edits and merges.

* **Structured AI Access:** AI models can query the document's exact semantic tree (headings, tables, tasks) and propose changes as a **signed branch** that the human user can inspect and accept—or undo with one click.

## 5. The Optimal Tech Stack (Zero Budget, World-Class Performance)

To build a global standard from a single laptop, the stack must be **fast, memory-safe, zero-dependency at runtime, and compile to every platform on Earth.**

| Component | Chosen Technology | Why It Is the Best Choice | 
| ----- | ----- | ----- | 
| **Core Engine Language** | **Rust** | Zero garbage collector, C-level speed, memory safety, tiny binaries, and the #1 language for compiling to both native libraries and WebAssembly. | 
| **Hashing & Integrity** | **BLAKE3** | Cryptographically secure and dramatically faster than SHA-256 for content-addressing chunks and DAG nodes. | 
| **Signatures & Encryption** | **Ed25519** + **XChaCha20-Poly1305** | Industry-standard, fast, misuse-resistant modern cryptography with battle-tested Rust crates (`ed25519-dalek`, `chacha20poly1305`). | 
| **Compression** | **Zstandard (`zstd`)** + Columnar Run-Length Encoding | Massive compression ratios on repetitive edit logs with near-instant decompression. | 
| **Cross-Platform Bindings** | **WebAssembly (`wasm-bindgen` / WASI)**, **C-FFI**, **PyO3**, **UniFFI** | Write the core engine **once** in Rust, then ship native libraries for Web/JS/TS, Python, Swift (iOS/macOS), Kotlin (Android), and C/C++/Go. | 
| **Testing & Proof** | **`proptest`** (Fuzzing) + **`criterion`** (Benchmarks) | Property-based testing throws millions of random offline edits and merge orders at the engine to mathematically prove it never corrupts data. | 
| **Future P2P Sync (Phase 4)** | **Iroh (QUIC)** | Direct device-to-device syncing by public key with zero central server bills. | 

## 6. What It Will Be Used For (Real-World Impact)

1. **Students & Researchers:** Take notes across laptop and phone completely offline, share study guides via USB or chat, and merge group edits automatically without paying for cloud subscriptions.

2. **Writers, Creators & Small Teams:** Collaborate on scripts, spreadsheets, and project plans with built-in version history and zero `final_v3.docx` chaos.

3. **AI-Human Collaboration:** Hand an AI agent a `.velm` file; the AI reads clean structured data (no broken PDF parsing) and writes its edits on a signed, inspectable branch.

4. **Indie App Developers:** Embed the VELM engine in 5 lines of code to give any app instant offline support, undo/redo, time-travel history, and real-time collaboration—without building or paying for a backend database.

5. **Games & Personal Archives:** Cross-device save files, encrypted personal journals, and medical/financial records that remain readable 50 years from now.

## 7. Multi-Year Execution Roadmap

Because we are building a foundational standard—not a rushed weekend toy—we execute in four disciplined phases:

### Phase 1: The Minimal Kernel (Months 1–3)

* **Goal:** Prove the core math and binary format from scratch.

* **Deliverables:**

  * Formal v0.1 specification document.

  * Rust core library implementing: Lamport Clock, Merkle DAG, LWW-Register, Map, and RGA/Fugue Text CRDT.

  * Binary encoder/decoder (`.velm` read/write).

  * Property-based fuzz test suite proving **commutativity, associativity, and idempotence** ($A \cup B = B \cup A$) across 100,000+ randomized offline merge scenarios.

### Phase 2: The "Git-Style" CLI & Compaction (Months 3–6)

* **Goal:** Make VELM usable on your own laptop every single day.

* **Deliverables:**

  * Standalone `velm` CLI tool: `velm init`, `velm set`, `velm merge a.velm b.velm`, `velm log`, `velm diff`, `velm checkout <hash>`.

  * Columnar storage compaction and snapshot generation to keep file sizes tiny.

  * Benchmark suite measuring load time, memory usage, and merge speed on 100,000+ edit documents.

### Phase 3: Cryptography & The "Two-App" Proof (Months 6–12)

* **Goal:** Prove app-independence and file-level security.

* **Deliverables:**

  * Ed25519 change signing and XChaCha20-Poly1305 encryption baked into the `.velm` container.

  * WebAssembly (`wasm`) and Python bindings.

  * **Two distinct showcase apps** (e.g., an offline Markdown/Notes editor and a Structured Table/Task viewer) that both open, edit, and live-merge the **exact same `.velm` file**.

### Phase 4: Direct Sync & Global Ecosystem (Year 2+)

* **Goal:** Turn VELM into an open standard other developers adopt effortlessly.

* **Deliverables:**

  * Optional peer-to-peer live sync over QUIC (using Iroh).

  * Published open specification (RFC-style), documentation site, and 5-line SDKs for JS/TS, Python, Swift, and Kotlin.

  * Community adoption, security audits, and v1.0 stability guarantee (long-term backward compatibility).

## 8. The 4 Golden Rules of Project VELM

1. **Data Integrity Above Everything:** A file standard that corrupts user data once dies forever. Fuzz-test every single feature relentlessly.

2. **Zero Mandatory Cloud:** Every core feature must work 100% offline on a single laptop. Networking is strictly an optional layer on top.

3. **Boring, Rock-Solid Simplicity:** Keep the core spec small enough that another engineer can read it and implement a compatible reader in a week.

4. **Dogfood Early:** Move your own real notes, tasks, and project logs into `.velm` files by Month 3. Feeling every rough edge yourself is how great standards are forged.
