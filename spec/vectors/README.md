# VELM `v0.1-alpha` Conformance Vectors

Deterministic binary `.velm` fixtures and expected verification/materialization outputs conforming to [spec/v0.1-format.md](../v0.1-format.md).

- `valid/` — **9** valid `.velm` files covering headers, all 5 `Value` types, LWW tie-breaks, tombstones, Causal Add-Wins OR-Sets, forks/merges, current/historical/empty `CHECKPOINT`s, multi-root merges, out-of-order chunks, and duplicate `CHANGE_NODE` chunks.
- `invalid/` — **26** malformed `.velm` files covering header, chunk framing, canonical `ChangeNode` body, DAG causality, and `CHECKPOINT` validation errors.
- `manifest.json` — SHA-256 checksums, byte lengths, expected report fields, materialized register/set state, and expected error expectations.

## Regenerating

```sh
cargo run -p velm-core --example gen_vectors
```

Generation is completely deterministic and overwrites `valid/`, `invalid/`, and `manifest.json` with identical bytes across runs.

## Typed JSON Value Schema

To preserve exact `i64` precision and arbitrary raw byte slices across Python, JavaScript/TypeScript, and Go JSON parsers, `manifest.json` encodes every `Value` as a tagged object:

| VELM `Value` | JSON Representation |
| --- | --- |
| `Null` | `{"type": "null"}` |
| `Bool(b)` | `{"type": "bool", "value": true \| false}` |
| `I64(n)` | `{"type": "i64", "value": "<base-10 string>"}` |
| `Bytes(b)` | `{"type": "bytes", "hex": "<lowercase hex>"}` |
| `Utf8String(s)` | `{"type": "string", "value": "<utf8>"}` |

## Validating External Decoders

1. **Valid vectors:** Verify each file's `sha256` and `byte_len`, decode and verify the full `.velm` file (including any embedded `CHECKPOINT` chunks), and assert exact equality on `chunk_count`, `unique_node_count`, `duplicate_node_count`, `total_ops`, `max_lamport`, `checkpoint_count`, `roots`, `heads`, `latest_checkpoint_heads`, `registers`, and `sets` (elements ordered by `(tag, payload)`).
2. **Invalid vectors:** Verify each file's `sha256` and `byte_len`, and confirm your decoder rejects it.
   - When `strict_precedence` is `false`, any valid rejection satisfies conformance (specific error ordering among overlapping structural errors is implementation-defined).
   - When `strict_precedence` is `true` (e.g., `18_lamport_equal_parent.velm` and `19_lamport_less_than_parent.velm`), decoders SHOULD report the Lamport-order violation rather than `MissingParent` by validating parent existence and strict Lamport order across the complete unique node set before ordered insertion.
