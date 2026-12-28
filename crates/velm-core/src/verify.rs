use std::collections::BTreeMap;

use crate::{
    ChangeNode, Checkpoint, ChunkType, DEFAULT_MAX_CHUNK_BYTES, FileHeader, HEADER_LEN, NodeHash,
    VelmDoc, VelmError, decode_checkpoint_payload, decode_chunk, decode_header, decode_node_body,
};

/// Summary produced by deep binary and DAG verification of a `.velm` byte stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub byte_len: usize,
    pub header: FileHeader,
    pub chunk_count: usize,
    pub unique_node_count: usize,
    pub duplicate_node_count: usize,
    pub checkpoint_count: usize,
    pub latest_checkpoint_heads: Option<Vec<NodeHash>>,
    pub total_ops: usize,
    pub active_key_count: usize,
    pub max_lamport: u64,
    pub roots: Vec<NodeHash>,
    pub heads: Vec<NodeHash>,
}

/// Validates header, chunk CRCs, and decodes all `CHECKPOINT` payloads without
/// reconstructing or verifying the full `CHANGE_NODE` DAG.
pub fn read_checkpoints(bytes: &[u8]) -> Result<Vec<Checkpoint>, VelmError> {
    let _header = decode_header(bytes)?;
    let mut offset = HEADER_LEN;
    let mut checkpoints = Vec::new();

    while offset < bytes.len() {
        let (chunk, consumed) = decode_chunk(&bytes[offset..], DEFAULT_MAX_CHUNK_BYTES)?;
        match chunk.chunk_type {
            ChunkType::ChangeNode => {}
            ChunkType::Checkpoint => {
                checkpoints.push(decode_checkpoint_payload(&chunk.payload)?);
            }
            other => {
                return Err(VelmError::UnsupportedChunkType(other as u8));
            }
        }
        offset += consumed;
    }

    Ok(checkpoints)
}

/// Verifies a `.velm` byte stream using `DEFAULT_MAX_CHUNK_BYTES`.
pub fn verify_velm_bytes(bytes: &[u8]) -> Result<VerifyReport, VelmError> {
    verify_velm_bytes_with_limit(bytes, DEFAULT_MAX_CHUNK_BYTES)
}

/// Verifies header, every TLV chunk frame, canonical node and checkpoint encodings,
/// content hashes, parent references, strict Lamport ordering, and every checkpoint
/// against the reconstructed `VelmDoc`.
pub fn verify_velm_bytes_with_limit(
    bytes: &[u8],
    max_chunk_bytes: u32,
) -> Result<VerifyReport, VelmError> {
    let (_doc, report, _checkpoints) = decode_and_verify_with_limit(bytes, max_chunk_bytes)?;
    Ok(report)
}

/// Streams, deduplicates, and verifies a `.velm` byte stream in a single pass,
/// returning the reconstructed `VelmDoc`, `VerifyReport`, and decoded `CHECKPOINT`s.
pub fn decode_and_verify_with_limit(
    bytes: &[u8],
    max_chunk_bytes: u32,
) -> Result<(VelmDoc, VerifyReport, Vec<Checkpoint>), VelmError> {
    let header = decode_header(bytes)?;

    let mut offset = HEADER_LEN;
    let mut chunk_count = 0usize;
    let mut node_chunk_count = 0usize;
    let mut checkpoints: Vec<Checkpoint> = Vec::new();
    let mut unique_nodes: BTreeMap<NodeHash, ChangeNode> = BTreeMap::new();

    while offset < bytes.len() {
        let (chunk, consumed) = decode_chunk(&bytes[offset..], max_chunk_bytes)?;
        chunk_count += 1;
        match chunk.chunk_type {
            ChunkType::ChangeNode => {
                let node = decode_node_body(&chunk.payload)?;
                let node_id = node.node_id()?;
                node_chunk_count += 1;
                unique_nodes.entry(node_id).or_insert(node);
            }
            ChunkType::Checkpoint => {
                let cp = decode_checkpoint_payload(&chunk.payload)?;
                checkpoints.push(cp);
            }
            other => {
                return Err(VelmError::UnsupportedChunkType(other as u8));
            }
        }
        offset += consumed;
    }

    let unique_node_count = unique_nodes.len();
    let duplicate_node_count = node_chunk_count - unique_node_count;

    // Check parent existence and strict Lamport order across the full unique set first so
    // `child.lamport < parent.lamport` reports `LamportOrderViolation` rather than `MissingParent`.
    for node in unique_nodes.values() {
        for parent in &node.parents {
            let parent_node = unique_nodes
                .get(parent)
                .ok_or(VelmError::MissingParent(*parent))?;
            if node.lamport <= parent_node.lamport {
                return Err(VelmError::LamportOrderViolation {
                    node_lamport: node.lamport,
                    parent_lamport: parent_node.lamport,
                });
            }
        }
    }

    let total_ops = unique_nodes.values().map(|n| n.ops.len()).sum();
    let max_lamport = unique_nodes.values().map(|n| n.lamport).max().unwrap_or(0);

    let mut ordered: Vec<(NodeHash, ChangeNode)> = unique_nodes.into_iter().collect();
    ordered.sort_by_key(|(id, node)| (node.lamport, *id));

    let mut doc = VelmDoc::new();
    for (_, node) in ordered {
        doc.insert_node(node)?;
    }

    let mut verified_cache: BTreeMap<&[NodeHash], &Checkpoint> = BTreeMap::new();
    for cp in &checkpoints {
        if let Some(cached) = verified_cache.get(cp.heads.as_slice()) {
            cp.validate_structure()?;
            if cp.node_count != cached.node_count {
                return Err(VelmError::CheckpointMismatch("node_count"));
            }
            if cp.max_lamport != cached.max_lamport {
                return Err(VelmError::CheckpointMismatch("max_lamport"));
            }
            if cp.registers != cached.registers {
                return Err(VelmError::CheckpointMismatch("registers"));
            }
            if cp.sets != cached.sets {
                return Err(VelmError::CheckpointMismatch("sets"));
            }
        } else {
            cp.verify_against_doc(&doc)?;
            verified_cache.insert(cp.heads.as_slice(), cp);
        }
    }

    let checkpoint_count = checkpoints.len();
    let latest_checkpoint_heads = checkpoints.last().map(|cp| cp.heads.clone());
    let active_key_count = doc.materialize().len();
    let roots = doc.roots();
    let heads = doc.heads();

    let report = VerifyReport {
        byte_len: bytes.len(),
        header,
        chunk_count,
        unique_node_count,
        duplicate_node_count,
        checkpoint_count,
        latest_checkpoint_heads,
        total_ops,
        active_key_count,
        max_lamport,
        roots,
        heads,
    };

    Ok((doc, report, checkpoints))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ActorId, Op, RawChunk, Value, encode_chunk, encode_node_body, encode_velm_file,
        encode_velm_file_with_checkpoints,
    };

    fn actor(byte: u8) -> ActorId {
        ActorId::new([byte; 16])
    }

    fn set_op(key: &str, value: Value) -> Op {
        Op::SetRegister {
            key: key.to_owned(),
            value,
        }
    }

    fn del_op(key: &str) -> Op {
        Op::DeleteRegister {
            key: key.to_owned(),
        }
    }

    fn sadd_op(key: &str, element: Value) -> Op {
        Op::OrSetAdd {
            key: key.to_owned(),
            element,
        }
    }

    fn build_forked_merged_doc() -> (VelmDoc, NodeHash, Vec<NodeHash>) {
        let mut base = VelmDoc::new();
        let root = base
            .commit_ops(
                actor(0x01),
                vec![
                    set_op("title", Value::Utf8String("VELM".to_owned())),
                    set_op("temp", Value::I64(1)),
                    sadd_op("tags", Value::Utf8String("rust".to_owned())),
                ],
            )
            .unwrap();

        let mut alice = base.clone();
        let mut bob = base;
        alice
            .commit_ops(
                actor(0x0A),
                vec![
                    set_op("title", Value::Utf8String("VELM v0.1".to_owned())),
                    del_op("temp"),
                ],
            )
            .unwrap();
        bob.commit_ops(
            actor(0x0B),
            vec![
                set_op("owner", Value::Bool(true)),
                sadd_op("tags", Value::Utf8String("crdt".to_owned())),
            ],
        )
        .unwrap();

        let mut merged = alice.merge(&bob).unwrap();
        let merge_head = merged.commit_ops(actor(0x0A), vec![]).unwrap();
        (merged, root, vec![merge_head])
    }

    #[test]
    fn verifies_empty_velm_file() {
        let bytes = VelmDoc::new().to_bytes().unwrap();
        let report = verify_velm_bytes(&bytes).unwrap();

        assert_eq!(
            report,
            VerifyReport {
                byte_len: HEADER_LEN,
                header: FileHeader::v0_1(),
                chunk_count: 0,
                unique_node_count: 0,
                duplicate_node_count: 0,
                checkpoint_count: 0,
                latest_checkpoint_heads: None,
                total_ops: 0,
                active_key_count: 0,
                max_lamport: 0,
                roots: vec![],
                heads: vec![],
            }
        );
    }

    #[test]
    fn verifies_forked_merged_doc_report_fields() {
        let (doc, root, heads) = build_forked_merged_doc();
        let bytes = doc.to_bytes().unwrap();
        let report = verify_velm_bytes(&bytes).unwrap();

        assert_eq!(report.byte_len, bytes.len());
        assert_eq!(report.header, FileHeader::v0_1());
        assert_eq!(report.chunk_count, 4);
        assert_eq!(report.unique_node_count, 4);
        assert_eq!(report.duplicate_node_count, 0);
        assert_eq!(report.checkpoint_count, 0);
        assert_eq!(report.latest_checkpoint_heads, None);
        // root: 3 ops, alice: 2 ops, bob: 2 ops, merge: 0 ops -> 7 total ops.
        assert_eq!(report.total_ops, 7);
        // Active keys: title, owner (temp is deleted).
        assert_eq!(report.active_key_count, 2);
        assert_eq!(report.max_lamport, 3);
        assert_eq!(report.roots, vec![root]);
        assert_eq!(report.heads, heads);
    }

    #[test]
    fn detects_duplicate_change_node_chunks() {
        let (doc, root, heads) = build_forked_merged_doc();
        let mut bytes = doc.to_bytes().unwrap();

        let root_node = doc.get(&root).unwrap();
        let dup_chunk = encode_chunk(&RawChunk {
            chunk_type: ChunkType::ChangeNode,
            payload: encode_node_body(root_node).unwrap(),
        })
        .unwrap();
        bytes.extend_from_slice(&dup_chunk);

        let report = verify_velm_bytes(&bytes).unwrap();
        assert_eq!(report.byte_len, bytes.len());
        assert_eq!(report.chunk_count, 5);
        assert_eq!(report.unique_node_count, 4);
        assert_eq!(report.duplicate_node_count, 1);
        assert_eq!(report.checkpoint_count, 0);
        assert_eq!(report.total_ops, 7);
        assert_eq!(report.active_key_count, 2);
        assert_eq!(report.roots, vec![root]);
        assert_eq!(report.heads, heads);
    }

    #[test]
    fn verifies_embedded_current_and_historical_checkpoints() {
        let (doc, root, heads) = build_forked_merged_doc();
        let cp_current = doc.checkpoint().unwrap();
        let cp_bytes = doc.to_bytes_with_checkpoint().unwrap();

        let report = verify_velm_bytes(&cp_bytes).unwrap();
        assert_eq!(report.checkpoint_count, 1);
        assert_eq!(report.latest_checkpoint_heads, Some(heads.clone()));
        assert_eq!(report.chunk_count, 5);
        assert_eq!(report.unique_node_count, 4);
        assert_eq!(report.duplicate_node_count, 0);

        let extracted = read_checkpoints(&cp_bytes).unwrap();
        assert_eq!(extracted, vec![cp_current.clone()]);

        // Historical checkpoint at root alongside current checkpoint.
        let cp_root = doc.checkpoint_at(&[root]).unwrap();
        let nodes: Vec<ChangeNode> = doc
            .topo_nodes()
            .into_iter()
            .map(|(_, n)| n.clone())
            .collect();
        let multi_cp_bytes =
            encode_velm_file_with_checkpoints(&nodes, &[cp_root, cp_current]).unwrap();
        let multi_report = verify_velm_bytes(&multi_cp_bytes).unwrap();
        assert_eq!(multi_report.checkpoint_count, 2);
        assert_eq!(multi_report.latest_checkpoint_heads, Some(heads));
        assert_eq!(multi_report.chunk_count, 6);
    }

    #[test]
    fn rejects_valid_crc_checkpoint_semantic_failures() {
        let (doc, root, heads) = build_forked_merged_doc();
        let nodes: Vec<ChangeNode> = doc
            .topo_nodes()
            .into_iter()
            .map(|(_, n)| n.clone())
            .collect();
        let valid_cp = doc.checkpoint().unwrap();

        // Missing head.
        let missing = NodeHash::new([0xCC; 32]);
        let mut missing_cp = valid_cp.clone();
        missing_cp.heads = vec![missing];
        let missing_bytes = encode_velm_file_with_checkpoints(&nodes, &[missing_cp]).unwrap();
        assert_eq!(
            verify_velm_bytes(&missing_bytes),
            Err(VelmError::CheckpointMissingHead(missing))
        );

        // Non-minimal heads (parent root + descendant head).
        let mut non_minimal_heads = vec![root, heads[0]];
        non_minimal_heads.sort();
        let mut non_minimal_cp = valid_cp.clone();
        non_minimal_cp.heads = non_minimal_heads;
        let non_minimal_bytes =
            encode_velm_file_with_checkpoints(&nodes, &[non_minimal_cp]).unwrap();
        assert_eq!(
            verify_velm_bytes(&non_minimal_bytes),
            Err(VelmError::CheckpointNonMinimalHeads)
        );

        // Mismatched node_count.
        let mut bad_count = valid_cp.clone();
        bad_count.node_count += 1;
        let bad_count_bytes = encode_velm_file_with_checkpoints(&nodes, &[bad_count]).unwrap();
        assert_eq!(
            verify_velm_bytes(&bad_count_bytes),
            Err(VelmError::CheckpointMismatch("node_count"))
        );

        // Mismatched max_lamport.
        let mut bad_lamport = valid_cp.clone();
        bad_lamport.max_lamport += 1;
        let bad_lamport_bytes = encode_velm_file_with_checkpoints(&nodes, &[bad_lamport]).unwrap();
        assert_eq!(
            verify_velm_bytes(&bad_lamport_bytes),
            Err(VelmError::CheckpointMismatch("max_lamport"))
        );

        // Mismatched registers.
        let mut bad_regs = valid_cp.clone();
        bad_regs
            .registers
            .insert("tampered".to_owned(), Value::Bool(true));
        let bad_regs_bytes = encode_velm_file_with_checkpoints(&nodes, &[bad_regs]).unwrap();
        assert_eq!(
            verify_velm_bytes(&bad_regs_bytes),
            Err(VelmError::CheckpointMismatch("registers"))
        );

        // Mismatched sets.
        let mut bad_sets = valid_cp;
        bad_sets
            .sets
            .entry("tags".to_owned())
            .or_default()
            .insert(Value::Utf8String("tampered".to_owned()));
        let bad_sets_bytes = encode_velm_file_with_checkpoints(&nodes, &[bad_sets]).unwrap();
        assert_eq!(
            verify_velm_bytes(&bad_sets_bytes),
            Err(VelmError::CheckpointMismatch("sets"))
        );
    }

    #[test]
    fn exhaustive_single_byte_bit_flip_with_checkpoint_rejects_every_position() {
        let (doc, _, _) = build_forked_merged_doc();
        let original = doc.to_bytes_with_checkpoint().unwrap();
        assert!(verify_velm_bytes(&original).is_ok());

        for idx in 0..original.len() {
            let mut mutated = original.clone();
            mutated[idx] ^= 0x01;
            assert!(
                verify_velm_bytes(&mutated).is_err(),
                "expected corruption error when flipping byte at index {idx} of {}",
                original.len()
            );
        }
    }

    #[test]
    fn truncation_sweep_rejects_header_and_mid_chunk_cuts() {
        let (doc, _, _) = build_forked_merged_doc();
        let bytes = doc.to_bytes_with_checkpoint().unwrap();

        // Any truncation inside the 16-byte header must fail.
        for len in 0..HEADER_LEN {
            assert!(
                verify_velm_bytes(&bytes[..len]).is_err(),
                "expected error for header truncation at len {len}"
            );
        }

        // Compute exact frame end offsets so we only expect Ok right on frame boundaries.
        let mut frame_ends = vec![HEADER_LEN];
        let mut offset = HEADER_LEN;
        while offset < bytes.len() {
            let (_, consumed) = decode_chunk(&bytes[offset..], DEFAULT_MAX_CHUNK_BYTES).unwrap();
            offset += consumed;
            frame_ends.push(offset);
        }

        for len in (HEADER_LEN + 1)..bytes.len() {
            if frame_ends.contains(&len) {
                continue;
            }
            assert!(
                verify_velm_bytes(&bytes[..len]).is_err(),
                "expected error for mid-chunk truncation at len {len}"
            );
        }
    }

    #[test]
    fn rejects_valid_crc_missing_parent_and_lamport_violations() {
        let missing = NodeHash::new([0xEE; 32]);
        let orphan = ChangeNode {
            actor_id: actor(0x01),
            lamport: 2,
            parents: vec![missing],
            ops: vec![],
        };
        let orphan_bytes = encode_velm_file(&[orphan]).unwrap();
        assert_eq!(
            verify_velm_bytes(&orphan_bytes),
            Err(VelmError::MissingParent(missing))
        );

        let parent = ChangeNode {
            actor_id: actor(0x01),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("p", Value::I64(1))],
        };
        let parent_id = parent.node_id().unwrap();

        let equal_child = ChangeNode {
            actor_id: actor(0x02),
            lamport: 5,
            parents: vec![parent_id],
            ops: vec![],
        };
        let equal_bytes = encode_velm_file(&[parent.clone(), equal_child]).unwrap();
        assert_eq!(
            verify_velm_bytes(&equal_bytes),
            Err(VelmError::LamportOrderViolation {
                node_lamport: 5,
                parent_lamport: 5,
            })
        );

        let lower_child = ChangeNode {
            actor_id: actor(0x02),
            lamport: 3,
            parents: vec![parent_id],
            ops: vec![],
        };
        let lower_bytes = encode_velm_file(&[parent, lower_child]).unwrap();
        assert_eq!(
            verify_velm_bytes(&lower_bytes),
            Err(VelmError::LamportOrderViolation {
                node_lamport: 3,
                parent_lamport: 5,
            })
        );
    }

    #[test]
    fn respects_max_chunk_bytes_limit() {
        let (doc, _, _) = build_forked_merged_doc();
        let bytes = doc.to_bytes().unwrap();

        assert!(matches!(
            verify_velm_bytes_with_limit(&bytes, 16),
            Err(VelmError::ChunkTooLarge { .. })
        ));
    }

    #[test]
    fn repeated_checkpoints_use_cache_and_catch_tampered_duplicates() {
        let (doc, _, heads) = build_forked_merged_doc();
        let nodes: Vec<ChangeNode> = doc
            .topo_nodes()
            .into_iter()
            .map(|(_, n)| n.clone())
            .collect();
        let cp = doc.checkpoint().unwrap();

        // Duplicate identical valid checkpoint chunks succeed cleanly.
        let dup_cp_bytes =
            encode_velm_file_with_checkpoints(&nodes, &[cp.clone(), cp.clone()]).unwrap();
        let (decoded_doc, report, cps) =
            decode_and_verify_with_limit(&dup_cp_bytes, DEFAULT_MAX_CHUNK_BYTES).unwrap();
        assert_eq!(decoded_doc, doc);
        assert_eq!(report.checkpoint_count, 2);
        assert_eq!(report.latest_checkpoint_heads, Some(heads));
        assert_eq!(cps.len(), 2);

        // Tampered second checkpoint sharing the same `heads` reports exact mismatch variants.
        let mut bad_count = cp.clone();
        bad_count.node_count += 1;
        let bytes = encode_velm_file_with_checkpoints(&nodes, &[cp.clone(), bad_count]).unwrap();
        assert_eq!(
            decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::CheckpointMismatch("node_count"))
        );

        let mut bad_lamport = cp.clone();
        bad_lamport.max_lamport += 1;
        let bytes = encode_velm_file_with_checkpoints(&nodes, &[cp.clone(), bad_lamport]).unwrap();
        assert_eq!(
            decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::CheckpointMismatch("max_lamport"))
        );

        let mut bad_regs = cp.clone();
        bad_regs
            .registers
            .insert("tampered".to_owned(), Value::Bool(true));
        let bytes = encode_velm_file_with_checkpoints(&nodes, &[cp.clone(), bad_regs]).unwrap();
        assert_eq!(
            decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::CheckpointMismatch("registers"))
        );

        let mut bad_sets = cp.clone();
        bad_sets
            .sets
            .entry("tags".to_owned())
            .or_default()
            .insert(Value::Utf8String("tampered".to_owned()));
        let bytes = encode_velm_file_with_checkpoints(&nodes, &[cp, bad_sets]).unwrap();
        assert_eq!(
            decode_and_verify_with_limit(&bytes, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::CheckpointMismatch("sets"))
        );
    }

    #[test]
    fn from_bytes_matches_verify_on_lower_child_lamport_and_duplicate_nodes() {
        let parent = ChangeNode {
            actor_id: actor(0x01),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("p", Value::I64(1))],
        };
        let parent_id = parent.node_id().unwrap();
        let lower_child = ChangeNode {
            actor_id: actor(0x02),
            lamport: 3,
            parents: vec![parent_id],
            ops: vec![],
        };
        let bad_bytes = encode_velm_file(&[parent.clone(), lower_child]).unwrap();

        let expected_err = VelmError::LamportOrderViolation {
            node_lamport: 3,
            parent_lamport: 5,
        };
        assert_eq!(verify_velm_bytes(&bad_bytes), Err(expected_err.clone()));
        assert_eq!(VelmDoc::from_bytes(&bad_bytes), Err(expected_err));

        // Repeated duplicate CHANGE_NODE chunks still decode and verify accurately.
        let dup_bytes = encode_velm_file(&[parent.clone(), parent.clone(), parent]).unwrap();
        let (doc, report, cps) =
            decode_and_verify_with_limit(&dup_bytes, DEFAULT_MAX_CHUNK_BYTES).unwrap();
        assert_eq!(doc.len(), 1);
        assert_eq!(report.chunk_count, 3);
        assert_eq!(report.unique_node_count, 1);
        assert_eq!(report.duplicate_node_count, 2);
        assert!(cps.is_empty());
        assert_eq!(VelmDoc::from_bytes(&dup_bytes).unwrap(), doc);
    }
}
