use std::collections::BTreeMap;

use crate::{
    ChangeNode, ChunkType, DEFAULT_MAX_CHUNK_BYTES, FileHeader, HEADER_LEN, NodeHash, VelmDoc,
    VelmError, decode_chunk, decode_header, decode_node_body,
};

/// Summary produced by deep binary and DAG verification of a `.velm` byte stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub byte_len: usize,
    pub header: FileHeader,
    pub chunk_count: usize,
    pub unique_node_count: usize,
    pub duplicate_node_count: usize,
    pub total_ops: usize,
    pub active_key_count: usize,
    pub max_lamport: u64,
    pub roots: Vec<NodeHash>,
    pub heads: Vec<NodeHash>,
}

/// Verifies a `.velm` byte stream using `DEFAULT_MAX_CHUNK_BYTES`.
pub fn verify_velm_bytes(bytes: &[u8]) -> Result<VerifyReport, VelmError> {
    verify_velm_bytes_with_limit(bytes, DEFAULT_MAX_CHUNK_BYTES)
}

/// Verifies header, every TLV chunk frame, canonical node encoding, content hashes,
/// parent references, and strict Lamport ordering for a `.velm` byte stream.
pub fn verify_velm_bytes_with_limit(
    bytes: &[u8],
    max_chunk_bytes: u32,
) -> Result<VerifyReport, VelmError> {
    let header = decode_header(bytes)?;

    let mut offset = HEADER_LEN;
    let mut chunk_count = 0usize;
    let mut unique_nodes: BTreeMap<NodeHash, ChangeNode> = BTreeMap::new();

    while offset < bytes.len() {
        let (chunk, consumed) = decode_chunk(&bytes[offset..], max_chunk_bytes)?;
        if chunk.chunk_type != ChunkType::ChangeNode {
            return Err(VelmError::UnsupportedChunkType(chunk.chunk_type as u8));
        }

        let node = decode_node_body(&chunk.payload)?;
        let node_id = node.node_id()?;
        chunk_count += 1;
        unique_nodes.entry(node_id).or_insert(node);
        offset += consumed;
    }

    let unique_node_count = unique_nodes.len();
    let duplicate_node_count = chunk_count - unique_node_count;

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

    let active_key_count = doc.materialize().len();
    let roots = doc.roots();
    let heads = doc.heads();

    Ok(VerifyReport {
        byte_len: bytes.len(),
        header,
        chunk_count,
        unique_node_count,
        duplicate_node_count,
        total_ops,
        active_key_count,
        max_lamport,
        roots,
        heads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActorId, Op, RawChunk, Value, encode_chunk, encode_node_body, encode_velm_file};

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

    fn build_forked_merged_doc() -> (VelmDoc, NodeHash, Vec<NodeHash>) {
        let mut base = VelmDoc::new();
        let root = base
            .commit_ops(
                actor(0x01),
                vec![
                    set_op("title", Value::Utf8String("VELM".to_owned())),
                    set_op("temp", Value::I64(1)),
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
        bob.commit_ops(actor(0x0B), vec![set_op("owner", Value::Bool(true))])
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
        // root: 2 ops, alice: 2 ops, bob: 1 op, merge: 0 ops -> 5 total ops.
        assert_eq!(report.total_ops, 5);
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
        assert_eq!(report.total_ops, 5);
        assert_eq!(report.active_key_count, 2);
        assert_eq!(report.roots, vec![root]);
        assert_eq!(report.heads, heads);
    }

    #[test]
    fn exhaustive_single_byte_bit_flip_rejects_every_position() {
        let (doc, _, _) = build_forked_merged_doc();
        let original = doc.to_bytes().unwrap();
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
        let bytes = doc.to_bytes().unwrap();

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
}
