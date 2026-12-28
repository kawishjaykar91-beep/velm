use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use velm_core::crc32::crc32;
use velm_core::{
    ActorId, ChangeNode, ChunkType, DEFAULT_MAX_CHUNK_BYTES, FileHeader, NodeHash, Op, RawChunk,
    Value, VelmDoc, decode_and_verify_with_limit, encode_chunk, encode_header, encode_node_body,
    encode_velm_file, encode_velm_file_with_checkpoints, sha256,
};

struct ValidVector {
    file: String,
    description: &'static str,
    bytes: Vec<u8>,
}

struct InvalidVector {
    file: String,
    description: &'static str,
    expected_rust_error: &'static str,
    strict_precedence: bool,
    bytes: Vec<u8>,
}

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

fn srem_op(key: &str, element: Value) -> Op {
    Op::OrSetRemove {
        key: key.to_owned(),
        element,
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&sha256(bytes))
}

fn raw_frame(chunk_type: u8, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).expect("fixture payload fits in u32");
    let mut out = Vec::with_capacity(1 + 4 + payload.len() + 4);
    out.push(chunk_type);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    let checksum = crc32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

fn valid_header() -> [u8; 16] {
    encode_header(&FileHeader::v0_1()).expect("valid v0.1 header")
}

fn header_with_crc(first_12: [u8; 12]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..12].copy_from_slice(&first_12);
    let checksum = crc32(&first_12);
    out[12..16].copy_from_slice(&checksum.to_le_bytes());
    out
}

fn node_body_prefix(lamport: u64, parents: &[NodeHash], op_count: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x11; 16]);
    out.extend_from_slice(&lamport.to_le_bytes());
    out.extend_from_slice(&(parents.len() as u16).to_le_bytes());
    for parent in parents {
        out.extend_from_slice(parent.as_bytes());
    }
    out.extend_from_slice(&op_count.to_le_bytes());
    out
}

fn build_valid_vectors() -> Vec<ValidVector> {
    let mut vectors = Vec::new();

    // 01: Empty 16-byte header only.
    let v01 = VelmDoc::new().to_bytes().expect("encode empty");
    vectors.push(ValidVector {
        file: "valid/01_empty.velm".to_owned(),
        description: "Empty document with valid 16-byte v0.1 header and zero chunks",
        bytes: v01,
    });

    // 02: Empty DAG with one canonical empty CHECKPOINT.
    let v02 = VelmDoc::new()
        .to_bytes_with_checkpoint()
        .expect("encode empty with checkpoint");
    vectors.push(ValidVector {
        file: "valid/02_empty_with_checkpoint.velm".to_owned(),
        description: "Empty document with one canonical empty CHECKPOINT (heads = [])",
        bytes: v02,
    });

    // 03: All 5 Value variants, edge numbers, raw bytes, multibyte UTF-8, and --flag strings.
    let mut d03 = VelmDoc::new();
    d03.commit_ops(
        actor(0x03),
        vec![
            set_op("null_val", Value::Null),
            set_op("bool_false", Value::Bool(false)),
            set_op("bool_true", Value::Bool(true)),
            set_op("i64_min", Value::I64(i64::MIN)),
            set_op("i64_zero", Value::I64(0)),
            set_op("i64_max", Value::I64(i64::MAX)),
            set_op("bytes_empty", Value::Bytes(vec![])),
            set_op("bytes_raw", Value::Bytes(vec![0x00, 0x01, 0xfe, 0xff])),
            set_op("str_empty", Value::Utf8String(String::new())),
            set_op("str_unicode", Value::Utf8String("héllo 🌍 नमस्ते".to_owned())),
            set_op("--flag-key", Value::Utf8String("--flag-value".to_owned())),
        ],
    )
    .expect("commit v03");
    vectors.push(ValidVector {
        file: "valid/03_all_value_types.velm".to_owned(),
        description: "All 5 Value variants including i64 extremes, raw bytes, multibyte UTF-8, and --flag strings",
        bytes: d03.to_bytes().expect("encode v03"),
    });

    // 04: All 4 LWW tie-break levels + tombstones + resurrection + concurrent set vs delete.
    let mut d04 = VelmDoc::new();
    // Level 1: lamport beats higher actor_id.
    let l1_old = d04
        .insert_node(ChangeNode {
            actor_id: actor(0xFF),
            lamport: 1,
            parents: vec![],
            ops: vec![set_op("tie_lamport", Value::I64(1))],
        })
        .expect("l1_old");
    d04.insert_node(ChangeNode {
        actor_id: actor(0x01),
        lamport: 2,
        parents: vec![l1_old],
        ops: vec![set_op("tie_lamport", Value::I64(2))],
    })
    .expect("l1_new");

    // Level 2: same lamport -> higher actor_id wins.
    d04.insert_node(ChangeNode {
        actor_id: actor(0x10),
        lamport: 5,
        parents: vec![],
        ops: vec![set_op("tie_actor", Value::Utf8String("low".to_owned()))],
    })
    .expect("l2_low");
    d04.insert_node(ChangeNode {
        actor_id: actor(0x20),
        lamport: 5,
        parents: vec![],
        ops: vec![set_op("tie_actor", Value::Utf8String("high".to_owned()))],
    })
    .expect("l2_high");

    // Level 3: same lamport and actor_id -> higher node_id wins.
    d04.insert_node(ChangeNode {
        actor_id: actor(0x30),
        lamport: 5,
        parents: vec![],
        ops: vec![set_op("tie_node", Value::I64(100))],
    })
    .expect("l3_a");
    d04.insert_node(ChangeNode {
        actor_id: actor(0x30),
        lamport: 5,
        parents: vec![],
        ops: vec![set_op("tie_node", Value::I64(200))],
    })
    .expect("l3_b");

    // Level 4: same node -> higher op_index wins (overwrite & set-then-delete).
    let base_tomb = d04
        .insert_node(ChangeNode {
            actor_id: actor(0x40),
            lamport: 1,
            parents: vec![],
            ops: vec![
                set_op("tie_op", Value::I64(1)),
                set_op("tie_op", Value::I64(2)),
                set_op("deleted_later", Value::Bool(true)),
                del_op("deleted_later"),
                set_op("resurrected", Value::I64(1)),
                set_op("concurrent_del", Value::I64(1)),
            ],
        })
        .expect("base_tomb");
    let del_res = d04
        .insert_node(ChangeNode {
            actor_id: actor(0x40),
            lamport: 2,
            parents: vec![base_tomb],
            ops: vec![del_op("resurrected")],
        })
        .expect("del_res");
    d04.insert_node(ChangeNode {
        actor_id: actor(0x40),
        lamport: 3,
        parents: vec![del_res],
        ops: vec![set_op("resurrected", Value::I64(99))],
    })
    .expect("re_res");
    // Concurrent set vs delete at lamport 2 (higher actor_id deletes).
    d04.insert_node(ChangeNode {
        actor_id: actor(0x50),
        lamport: 2,
        parents: vec![base_tomb],
        ops: vec![set_op("concurrent_del", Value::I64(2))],
    })
    .expect("c_set");
    d04.insert_node(ChangeNode {
        actor_id: actor(0x60),
        lamport: 2,
        parents: vec![base_tomb],
        ops: vec![del_op("concurrent_del")],
    })
    .expect("c_del");

    vectors.push(ValidVector {
        file: "valid/04_lww_tiebreaks_and_tombstones.velm".to_owned(),
        description: "All 4 LWW tie-break levels, tombstones, resurrection, and concurrent set vs delete",
        bytes: d04.to_bytes().expect("encode v04"),
    });

    // 05: Causal OR-Set namespace independence, all 5 Value types sorted, add-wins, re-add.
    let mut base05 = VelmDoc::new();
    base05
        .commit_ops(
            actor(0x01),
            vec![
                set_op("tags", Value::Utf8String("register-side".to_owned())),
                sadd_op("tags", Value::Utf8String("shared".to_owned())),
                sadd_op("all_types", Value::Utf8String("zeta".to_owned())),
                sadd_op("all_types", Value::Bytes(vec![0x01, 0x02])),
                sadd_op("all_types", Value::I64(-10)),
                sadd_op("all_types", Value::Bool(true)),
                sadd_op("all_types", Value::Null),
                sadd_op("drop_both", Value::Utf8String("a".to_owned())),
                sadd_op("drop_both", Value::Utf8String("b".to_owned())),
                // Intra-node sequences.
                sadd_op("intra", Value::Utf8String("add_rem".to_owned())),
                srem_op("intra", Value::Utf8String("add_rem".to_owned())),
                srem_op("intra", Value::Utf8String("rem_add".to_owned())),
                sadd_op("intra", Value::Utf8String("rem_add".to_owned())),
                sadd_op("intra", Value::Utf8String("add_rem_add".to_owned())),
                srem_op("intra", Value::Utf8String("add_rem_add".to_owned())),
                sadd_op("intra", Value::Utf8String("add_rem_add".to_owned())),
                sadd_op("readd", Value::I64(1)),
                sadd_op("win_then_drop", Value::Utf8String("w".to_owned())),
            ],
        )
        .expect("base05");

    let mut a05 = base05.clone();
    let mut b05 = base05;
    a05.commit_ops(
        actor(0x0A),
        vec![
            srem_op("tags", Value::Utf8String("shared".to_owned())),
            srem_op("win_then_drop", Value::Utf8String("w".to_owned())),
            srem_op("drop_both", Value::Utf8String("a".to_owned())),
            srem_op("readd", Value::I64(1)),
        ],
    )
    .expect("a05");
    b05.commit_ops(
        actor(0x0B),
        vec![
            sadd_op("tags", Value::Utf8String("shared".to_owned())),
            sadd_op("tags", Value::Utf8String("beta".to_owned())),
            sadd_op("win_then_drop", Value::Utf8String("w".to_owned())),
            srem_op("drop_both", Value::Utf8String("b".to_owned())),
        ],
    )
    .expect("b05");
    let mut d05 = a05.merge(&b05).expect("merge05");
    // Descendant remove after merge cancels both branches' "win_then_drop"; readd re-enters "readd".
    d05.commit_ops(
        actor(0x0C),
        vec![
            srem_op("win_then_drop", Value::Utf8String("w".to_owned())),
            sadd_op("readd", Value::I64(1)),
        ],
    )
    .expect("final05");
    vectors.push(ValidVector {
        file: "valid/05_or_set_add_wins_and_readd.velm".to_owned(),
        description: "OR-Set namespace independence, all 5 Value types, add-wins concurrency, descendant remove, and causal/intra-node re-adds",
        bytes: d05.to_bytes().expect("encode v05"),
    });

    // 06: Multi-actor fork + 2-parent merge commit with fresh CHECKPOINT.
    let mut base06 = VelmDoc::new();
    base06
        .commit_ops(
            actor(0x01),
            vec![
                set_op("title", Value::Utf8String("Living File".to_owned())),
                sadd_op("labels", Value::Utf8String("spec".to_owned())),
            ],
        )
        .expect("base06");
    let mut a06 = base06.clone();
    let mut b06 = base06;
    a06.commit_ops(
        actor(0x0A),
        vec![set_op("status", Value::Utf8String("review".to_owned()))],
    )
    .expect("a06");
    b06.commit_ops(
        actor(0x0B),
        vec![sadd_op("labels", Value::Utf8String("v0.1".to_owned()))],
    )
    .expect("b06");
    let mut d06 = a06.merge(&b06).expect("merge06");
    d06.commit_ops(actor(0x0A), vec![]).expect("merge node 06");
    vectors.push(ValidVector {
        file: "valid/06_fork_merge_and_checkpoint.velm".to_owned(),
        description: "Multi-actor fork and 2-parent empty merge commit with fresh CHECKPOINT chunk",
        bytes: d06
            .to_bytes_with_checkpoint()
            .expect("encode v06 with checkpoint"),
    });

    // 07: Non-empty DAG with empty CHECKPOINT + historical branch CHECKPOINT.
    let mut base07 = VelmDoc::new();
    base07
        .commit_ops(
            actor(0x01),
            vec![set_op("root", Value::Utf8String("yes".to_owned()))],
        )
        .expect("base07");
    let mut a07 = base07.clone();
    let mut b07 = base07;
    let ha07 = a07
        .commit_ops(actor(0x0A), vec![set_op("branch", Value::I64(1))])
        .expect("a07");
    b07.commit_ops(
        actor(0x0B),
        vec![sadd_op("items", Value::Utf8String("b".to_owned()))],
    )
    .expect("b07");
    let d07 = a07.merge(&b07).expect("merge07");
    let empty_cp = VelmDoc::new().checkpoint().expect("empty cp");
    let hist_cp = d07.checkpoint_at(&[ha07]).expect("hist cp");
    let nodes07: Vec<ChangeNode> = d07
        .topo_nodes()
        .into_iter()
        .map(|(_, n)| n.clone())
        .collect();
    vectors.push(ValidVector {
        file: "valid/07_historical_and_empty_checkpoint_in_dag.velm".to_owned(),
        description: "Non-empty forked DAG carrying both an empty CHECKPOINT and a historical branch CHECKPOINT",
        bytes: encode_velm_file_with_checkpoints(&nodes07, &[empty_cp, hist_cp])
            .expect("encode v07"),
    });

    // 08: Multi-root merge (two independent genesis roots).
    let mut r1 = VelmDoc::new();
    r1.commit_ops(actor(0x11), vec![set_op("from_r1", Value::Bool(true))])
        .expect("r1");
    let mut r2 = VelmDoc::new();
    r2.commit_ops(actor(0x22), vec![set_op("from_r2", Value::I64(2))])
        .expect("r2");
    let d08 = r1.merge(&r2).expect("merge08");
    vectors.push(ValidVector {
        file: "valid/08_multi_root_merge.velm".to_owned(),
        description: "Two independent genesis roots merged into one multi-root document",
        bytes: d08.to_bytes().expect("encode v08"),
    });

    // 09: Valid out-of-order chunks (child before parent) plus one duplicate CHANGE_NODE chunk.
    let mut d09 = VelmDoc::new();
    let p09 = d09
        .commit_ops(actor(0x01), vec![set_op("step", Value::I64(1))])
        .expect("p09");
    let c09 = d09
        .commit_ops(actor(0x01), vec![set_op("step", Value::I64(2))])
        .expect("c09");
    let parent_node = d09.get(&p09).expect("parent").clone();
    let child_node = d09.get(&c09).expect("child").clone();
    let v09 =
        encode_velm_file(&[child_node, parent_node.clone(), parent_node]).expect("encode v09");
    vectors.push(ValidVector {
        file: "valid/09_duplicate_and_out_of_order_chunks.velm".to_owned(),
        description: "Valid file with child chunk before parent chunk and one duplicate CHANGE_NODE chunk",
        bytes: v09,
    });

    vectors
}

fn build_invalid_vectors() -> Vec<InvalidVector> {
    let mut vectors = Vec::new();

    // Shared valid nodes/docs for constructing targeted invalid files.
    let root_node = ChangeNode {
        actor_id: actor(0x01),
        lamport: 1,
        parents: vec![],
        ops: vec![
            set_op("title", Value::Utf8String("VELM".to_owned())),
            sadd_op("tags", Value::Utf8String("rust".to_owned())),
        ],
    };
    let root_id = root_node.node_id().expect("root_id");
    let child_node = ChangeNode {
        actor_id: actor(0x02),
        lamport: 2,
        parents: vec![root_id],
        ops: vec![set_op("count", Value::I64(1))],
    };
    let child_id = child_node.node_id().expect("child_id");
    let mut valid_doc = VelmDoc::new();
    valid_doc.insert_node(root_node.clone()).expect("ins root");
    valid_doc
        .insert_node(child_node.clone())
        .expect("ins child");
    let valid_cp = valid_doc.checkpoint().expect("valid cp");
    let valid_file = valid_doc.to_bytes().expect("valid file");

    // 01: Truncated header (< 16 bytes).
    vectors.push(InvalidVector {
        file: "invalid/01_truncated_header.velm".to_owned(),
        description: "Header truncated to 12 bytes",
        expected_rust_error: "UnexpectedEof",
        strict_precedence: false,
        bytes: valid_header()[..12].to_vec(),
    });

    // 02: Bad magic bytes.
    let mut bad_magic = valid_header();
    bad_magic[0] = b'X';
    vectors.push(InvalidVector {
        file: "invalid/02_bad_magic.velm".to_owned(),
        description: "Invalid magic bytes (XELM instead of VELM)",
        expected_rust_error: "InvalidMagic",
        strict_precedence: false,
        bytes: bad_magic.to_vec(),
    });

    // 03: Unsupported version (with valid recomputed header CRC).
    let mut ver_prefix = [0u8; 12];
    ver_prefix[..4].copy_from_slice(b"VELM");
    ver_prefix[4] = 0x02;
    vectors.push(InvalidVector {
        file: "invalid/03_unsupported_version.velm".to_owned(),
        description: "Unsupported header version 0x02 with valid header CRC-32",
        expected_rust_error: "UnsupportedVersion",
        strict_precedence: false,
        bytes: header_with_crc(ver_prefix).to_vec(),
    });

    // 04: Non-zero header flags (with valid recomputed header CRC).
    let mut flags_prefix = [0u8; 12];
    flags_prefix[..4].copy_from_slice(b"VELM");
    flags_prefix[4] = 0x01;
    flags_prefix[5] = 0x01;
    vectors.push(InvalidVector {
        file: "invalid/04_nonzero_header_flags.velm".to_owned(),
        description: "Non-zero header flags byte 0x01 with valid header CRC-32",
        expected_rust_error: "UnsupportedFlags",
        strict_precedence: false,
        bytes: header_with_crc(flags_prefix).to_vec(),
    });

    // 05: Bad header CRC-32.
    let mut bad_hcrc = valid_header();
    bad_hcrc[12] ^= 0xFF;
    vectors.push(InvalidVector {
        file: "invalid/05_bad_header_crc.velm".to_owned(),
        description: "Header CRC-32 mismatch",
        expected_rust_error: "HeaderCrcMismatch",
        strict_precedence: false,
        bytes: bad_hcrc.to_vec(),
    });

    // 06: Reserved chunk type 0x03 (METADATA) with valid chunk CRC.
    let mut v06 = valid_header().to_vec();
    v06.extend_from_slice(
        &encode_chunk(&RawChunk {
            chunk_type: ChunkType::Metadata,
            payload: vec![1, 2, 3],
        })
        .expect("metadata chunk"),
    );
    vectors.push(InvalidVector {
        file: "invalid/06_reserved_chunk_type_0x03.velm".to_owned(),
        description: "Reserved chunk type 0x03 (METADATA) with valid chunk CRC-32",
        expected_rust_error: "UnsupportedChunkType",
        strict_precedence: false,
        bytes: v06,
    });

    // 07: Unknown chunk type 0xFE with valid chunk CRC.
    let mut v07 = valid_header().to_vec();
    v07.extend_from_slice(&raw_frame(0xFE, &[1, 2, 3]));
    vectors.push(InvalidVector {
        file: "invalid/07_unknown_chunk_type_0xfe.velm".to_owned(),
        description: "Unknown chunk type 0xFE with valid chunk CRC-32",
        expected_rust_error: "UnknownChunkType",
        strict_precedence: false,
        bytes: v07,
    });

    // 08: Bad chunk CRC-32 (flipped bit inside CHANGE_NODE payload).
    let mut v08 = valid_file.clone();
    v08[22] ^= 0x01;
    vectors.push(InvalidVector {
        file: "invalid/08_bad_chunk_crc.velm".to_owned(),
        description: "Bit flip inside CHANGE_NODE chunk payload causing CRC-32 mismatch",
        expected_rust_error: "ChunkCrcMismatch",
        strict_precedence: false,
        bytes: v08,
    });

    // 09: Truncated chunk payload.
    let mut v09 = valid_file.clone();
    v09.truncate(v09.len() - 5);
    vectors.push(InvalidVector {
        file: "invalid/09_truncated_chunk_payload.velm".to_owned(),
        description: "Chunk frame truncated before declared payload_len + CRC-32",
        expected_rust_error: "UnexpectedEof",
        strict_precedence: false,
        bytes: v09,
    });

    // 10: Trailing byte inside CHANGE_NODE body (valid chunk CRC).
    let mut trailing_body = encode_node_body(&root_node).expect("root body");
    trailing_body.push(0xAA);
    let mut v10 = valid_header().to_vec();
    v10.extend_from_slice(&raw_frame(0x01, &trailing_body));
    vectors.push(InvalidVector {
        file: "invalid/10_trailing_bytes_in_node_body.velm".to_owned(),
        description: "Valid chunk CRC wrapping a CHANGE_NODE body with 1 trailing byte",
        expected_rust_error: "TrailingBytes",
        strict_precedence: false,
        bytes: v10,
    });

    // 11: Unsorted/duplicate parents (valid chunk CRC).
    let unsorted_body = node_body_prefix(
        2,
        &[NodeHash::new([0x02; 32]), NodeHash::new([0x01; 32])],
        0,
    );
    let mut v11 = valid_header().to_vec();
    v11.extend_from_slice(&raw_frame(0x01, &unsorted_body));
    vectors.push(InvalidVector {
        file: "invalid/11_unsorted_or_duplicate_parents.velm".to_owned(),
        description: "CHANGE_NODE with unsorted parent hashes and valid chunk CRC-32",
        expected_rust_error: "UnsortedOrDuplicateParents",
        strict_precedence: false,
        bytes: v11,
    });

    // 12: Zero lamport timestamp (valid chunk CRC).
    let zero_lamport_body = node_body_prefix(0, &[], 0);
    let mut v12 = valid_header().to_vec();
    v12.extend_from_slice(&raw_frame(0x01, &zero_lamport_body));
    vectors.push(InvalidVector {
        file: "invalid/12_zero_lamport.velm".to_owned(),
        description: "CHANGE_NODE with lamport = 0 and valid chunk CRC-32",
        expected_rust_error: "InvalidLamport",
        strict_precedence: false,
        bytes: v12,
    });

    // 13: Invalid bool byte 0x02 (valid chunk CRC).
    let mut bad_bool = node_body_prefix(1, &[], 1);
    bad_bool.extend_from_slice(&[0x01, 0x01, 0x00, b'k', 0x01, 0x02]);
    let mut v13 = valid_header().to_vec();
    v13.extend_from_slice(&raw_frame(0x01, &bad_bool));
    vectors.push(InvalidVector {
        file: "invalid/13_invalid_bool_value.velm".to_owned(),
        description: "SET_REGISTER with invalid bool byte 0x02 and valid chunk CRC-32",
        expected_rust_error: "InvalidBoolByte",
        strict_precedence: false,
        bytes: v13,
    });

    // 14: Invalid UTF-8 key (valid chunk CRC).
    let mut bad_utf8 = node_body_prefix(1, &[], 1);
    bad_utf8.extend_from_slice(&[0x02, 0x02, 0x00, 0xFF, 0xFE]);
    let mut v14 = valid_header().to_vec();
    v14.extend_from_slice(&raw_frame(0x01, &bad_utf8));
    vectors.push(InvalidVector {
        file: "invalid/14_invalid_utf8_key.velm".to_owned(),
        description: "DELETE_REGISTER with invalid UTF-8 key bytes and valid chunk CRC-32",
        expected_rust_error: "InvalidUtf8",
        strict_precedence: false,
        bytes: v14,
    });

    // 15: Empty key (valid chunk CRC, followed by a second valid op so MIN_ENCODED_OP_LEN passes).
    let mut empty_key = node_body_prefix(1, &[], 2);
    empty_key.extend_from_slice(&[0x02, 0x00, 0x00]); // DELETE_REGISTER key_len = 0
    empty_key.extend_from_slice(&[0x01, 0x02, 0x00, b'o', b'k', 0x00]); // SET_REGISTER "ok" = null
    let mut v15 = valid_header().to_vec();
    v15.extend_from_slice(&raw_frame(0x01, &empty_key));
    vectors.push(InvalidVector {
        file: "invalid/15_empty_key.velm".to_owned(),
        description: "Properly framed DELETE_REGISTER with key_len = 0 (followed by a valid op) and valid chunk CRC-32",
        expected_rust_error: "EmptyKey",
        strict_precedence: false,
        bytes: v15,
    });

    // 16: Unknown/reserved opcode 0x05 (valid chunk CRC).
    let mut unknown_op = node_body_prefix(1, &[], 1);
    unknown_op.extend_from_slice(&[0x05, 0x01, 0x00, b'k']);
    let mut v16 = valid_header().to_vec();
    v16.extend_from_slice(&raw_frame(0x01, &unknown_op));
    vectors.push(InvalidVector {
        file: "invalid/16_unknown_opcode.velm".to_owned(),
        description: "Reserved/unimplemented opcode 0x05 with valid chunk CRC-32",
        expected_rust_error: "UnknownOpcode",
        strict_precedence: false,
        bytes: v16,
    });

    // 17: Missing parent hash (valid chunk CRC).
    let orphan = ChangeNode {
        actor_id: actor(0x01),
        lamport: 2,
        parents: vec![NodeHash::new([0xEE; 32])],
        ops: vec![],
    };
    vectors.push(InvalidVector {
        file: "invalid/17_missing_parent.velm".to_owned(),
        description: "CHANGE_NODE referencing a parent hash absent from the file",
        expected_rust_error: "MissingParent",
        strict_precedence: false,
        bytes: encode_velm_file(&[orphan]).expect("encode v17"),
    });

    // 18: Lamport equal to parent (valid chunk CRC).
    let high_parent = ChangeNode {
        actor_id: actor(0x01),
        lamport: 5,
        parents: vec![],
        ops: vec![set_op("p", Value::I64(1))],
    };
    let high_parent_id = high_parent.node_id().expect("high_parent_id");
    let eq_child = ChangeNode {
        actor_id: actor(0x02),
        lamport: 5,
        parents: vec![high_parent_id],
        ops: vec![],
    };
    vectors.push(InvalidVector {
        file: "invalid/18_lamport_equal_parent.velm".to_owned(),
        description: "Child node with lamport equal to parent lamport (5 == 5)",
        expected_rust_error: "LamportOrderViolation",
        strict_precedence: true,
        bytes: encode_velm_file(&[high_parent.clone(), eq_child]).expect("encode v18"),
    });

    // 19: Lamport strictly less than parent (valid chunk CRC, strict precedence!).
    let lt_child = ChangeNode {
        actor_id: actor(0x02),
        lamport: 3,
        parents: vec![high_parent_id],
        ops: vec![],
    };
    vectors.push(InvalidVector {
        file: "invalid/19_lamport_less_than_parent.velm".to_owned(),
        description: "Child node with lamport less than parent lamport (3 < 5); must report LamportOrderViolation over MissingParent",
        expected_rust_error: "LamportOrderViolation",
        strict_precedence: true,
        bytes: encode_velm_file(&[high_parent, lt_child]).expect("encode v19"),
    });

    // 20: CHECKPOINT with unsorted heads (valid chunk CRC).
    let mut cp_unsorted_heads = Vec::new();
    cp_unsorted_heads.extend_from_slice(&2u16.to_le_bytes());
    cp_unsorted_heads.extend_from_slice(&[0x02; 32]);
    cp_unsorted_heads.extend_from_slice(&[0x01; 32]);
    cp_unsorted_heads.extend_from_slice(&2u32.to_le_bytes());
    cp_unsorted_heads.extend_from_slice(&1u64.to_le_bytes());
    cp_unsorted_heads.extend_from_slice(&0u32.to_le_bytes());
    cp_unsorted_heads.extend_from_slice(&0u32.to_le_bytes());
    let mut v20 = valid_header().to_vec();
    v20.extend_from_slice(&raw_frame(0x02, &cp_unsorted_heads));
    vectors.push(InvalidVector {
        file: "invalid/20_checkpoint_unsorted_heads.velm".to_owned(),
        description: "CHECKPOINT payload with unsorted heads and valid chunk CRC-32",
        expected_rust_error: "UnsortedOrDuplicateCheckpointHeads",
        strict_precedence: false,
        bytes: v20,
    });

    // 21: CHECKPOINT with empty set entry (element_count == 0, valid chunk CRC).
    let mut cp_empty_set = Vec::new();
    cp_empty_set.extend_from_slice(&1u16.to_le_bytes());
    cp_empty_set.extend_from_slice(root_id.as_bytes());
    cp_empty_set.extend_from_slice(&1u32.to_le_bytes());
    cp_empty_set.extend_from_slice(&1u64.to_le_bytes());
    cp_empty_set.extend_from_slice(&0u32.to_le_bytes()); // register_count = 0
    cp_empty_set.extend_from_slice(&2u32.to_le_bytes()); // set_count = 2 so remaining >= 16
    cp_empty_set.extend_from_slice(&[0x01, 0x00, b'a', 0, 0, 0, 0]); // empty set "a" (7 bytes)
    cp_empty_set.extend_from_slice(&[0x02, 0x00, b'b', b'b', 1, 0, 0, 0, 0x00]); // valid set "bb" = {null} (9 bytes)
    let mut v21 = valid_file.clone();
    v21.extend_from_slice(&raw_frame(0x02, &cp_empty_set));
    vectors.push(InvalidVector {
        file: "invalid/21_checkpoint_empty_set.velm".to_owned(),
        description: "CHECKPOINT payload containing an OR-Set entry with element_count = 0",
        expected_rust_error: "EmptyCheckpointSet",
        strict_precedence: false,
        bytes: v21,
    });

    // 22: CHECKPOINT with empty heads and non-zero node_count (valid chunk CRC).
    let mut cp_empty_nz = Vec::new();
    cp_empty_nz.extend_from_slice(&0u16.to_le_bytes()); // head_count = 0
    cp_empty_nz.extend_from_slice(&1u32.to_le_bytes()); // node_count = 1 (invalid!)
    cp_empty_nz.extend_from_slice(&0u64.to_le_bytes());
    cp_empty_nz.extend_from_slice(&0u32.to_le_bytes());
    cp_empty_nz.extend_from_slice(&0u32.to_le_bytes());
    let mut v22 = valid_header().to_vec();
    v22.extend_from_slice(&raw_frame(0x02, &cp_empty_nz));
    vectors.push(InvalidVector {
        file: "invalid/22_checkpoint_empty_heads_nonzero.velm".to_owned(),
        description: "CHECKPOINT with heads = [] and non-zero node_count",
        expected_rust_error: "CheckpointEmptyHeadsNonZero",
        strict_precedence: false,
        bytes: v22,
    });

    // 23: CHECKPOINT referencing a head absent from the DAG (valid chunk CRC).
    let mut cp_missing = valid_cp.clone();
    cp_missing.heads = vec![NodeHash::new([0xCC; 32])];
    vectors.push(InvalidVector {
        file: "invalid/23_checkpoint_missing_head.velm".to_owned(),
        description: "CHECKPOINT referencing a head hash missing from the file's DAG",
        expected_rust_error: "CheckpointMissingHead",
        strict_precedence: false,
        bytes: encode_velm_file_with_checkpoints(
            &[root_node.clone(), child_node.clone()],
            &[cp_missing],
        )
        .expect("encode v23"),
    });

    // 24: CHECKPOINT with non-minimal heads (parent + child both listed, valid chunk CRC).
    let mut non_minimal_heads = vec![root_id, child_id];
    non_minimal_heads.sort();
    let mut cp_non_minimal = valid_cp.clone();
    cp_non_minimal.heads = non_minimal_heads;
    vectors.push(InvalidVector {
        file: "invalid/24_checkpoint_non_minimal_heads.velm".to_owned(),
        description: "CHECKPOINT listing both a parent and its descendant in heads",
        expected_rust_error: "CheckpointNonMinimalHeads",
        strict_precedence: false,
        bytes: encode_velm_file_with_checkpoints(
            &[root_node.clone(), child_node.clone()],
            &[cp_non_minimal],
        )
        .expect("encode v24"),
    });

    // 25: CHECKPOINT with tampered register value (valid chunk CRC).
    let mut cp_bad_reg = valid_cp.clone();
    cp_bad_reg
        .registers
        .insert("title".to_owned(), Value::Utf8String("TAMPERED".to_owned()));
    vectors.push(InvalidVector {
        file: "invalid/25_checkpoint_mismatch_registers.velm".to_owned(),
        description: "CHECKPOINT whose materialized registers do not match the DAG",
        expected_rust_error: "CheckpointMismatch(\"registers\")",
        strict_precedence: false,
        bytes: encode_velm_file_with_checkpoints(
            &[root_node.clone(), child_node.clone()],
            &[cp_bad_reg],
        )
        .expect("encode v25"),
    });

    // 26: CHECKPOINT with tampered OR-Set contents (valid chunk CRC).
    let mut cp_bad_set = valid_cp;
    cp_bad_set
        .sets
        .entry("tags".to_owned())
        .or_default()
        .insert(Value::Utf8String("tampered".to_owned()));
    vectors.push(InvalidVector {
        file: "invalid/26_checkpoint_mismatch_sets.velm".to_owned(),
        description: "CHECKPOINT whose materialized OR-Sets do not match the DAG",
        expected_rust_error: "CheckpointMismatch(\"sets\")",
        strict_precedence: false,
        bytes: encode_velm_file_with_checkpoints(&[root_node, child_node], &[cp_bad_set])
            .expect("encode v26"),
    });

    vectors
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn value_to_json(value: &Value) -> String {
    match value {
        Value::Null => "{\"type\": \"null\"}".to_owned(),
        Value::Bool(b) => format!("{{\"type\": \"bool\", \"value\": {b}}}"),
        Value::I64(n) => format!("{{\"type\": \"i64\", \"value\": \"{n}\"}}"),
        Value::Bytes(bytes) => {
            format!("{{\"type\": \"bytes\", \"hex\": \"{}\"}}", hex_lower(bytes))
        }
        Value::Utf8String(s) => format!("{{\"type\": \"string\", \"value\": {}}}", json_escape(s)),
    }
}

fn hash_list_to_json(hashes: &[NodeHash]) -> String {
    if hashes.is_empty() {
        return "[]".to_owned();
    }
    let items: Vec<String> = hashes.iter().map(|h| format!("\"{h}\"")).collect();
    format!("[{}]", items.join(", "))
}

fn registers_to_json(registers: &BTreeMap<String, Value>, indent: &str) -> String {
    if registers.is_empty() {
        return "{}".to_owned();
    }
    let mut out = String::from("{\n");
    let entries: Vec<(&String, &Value)> = registers.iter().collect();
    for (idx, (key, val)) in entries.iter().enumerate() {
        let comma = if idx + 1 < entries.len() { "," } else { "" };
        let _ = writeln!(
            &mut out,
            "{indent}  {}: {}{comma}",
            json_escape(key),
            value_to_json(val)
        );
    }
    let _ = write!(&mut out, "{indent}}}");
    out
}

fn sets_to_json(sets: &BTreeMap<String, BTreeSet<Value>>, indent: &str) -> String {
    if sets.is_empty() {
        return "{}".to_owned();
    }
    let mut out = String::from("{\n");
    let entries: Vec<(&String, &BTreeSet<Value>)> = sets.iter().collect();
    for (idx, (key, elems)) in entries.iter().enumerate() {
        let comma = if idx + 1 < entries.len() { "," } else { "" };
        let rendered: Vec<String> = elems.iter().map(value_to_json).collect();
        let _ = writeln!(
            &mut out,
            "{indent}  {}: [{}]{comma}",
            json_escape(key),
            rendered.join(", ")
        );
    }
    let _ = write!(&mut out, "{indent}}}");
    out
}

fn build_manifest(valid: &[ValidVector], invalid: &[InvalidVector]) -> String {
    let mut out = String::from("{\n");
    out.push_str("  \"format_version\": 1,\n");
    out.push_str("  \"spec\": \"v0.1-alpha\",\n");
    out.push_str("  \"valid\": [\n");

    for (idx, vec) in valid.iter().enumerate() {
        let (doc, report, _cps) = decode_and_verify_with_limit(&vec.bytes, DEFAULT_MAX_CHUNK_BYTES)
            .unwrap_or_else(|e| panic!("valid vector `{}` failed verification: {e}", vec.file));
        let registers = doc.materialize();
        let sets = doc.materialize_sets();
        let latest_cp_heads = match &report.latest_checkpoint_heads {
            None => "null".to_owned(),
            Some(heads) => hash_list_to_json(heads),
        };
        let comma = if idx + 1 < valid.len() { "," } else { "" };

        out.push_str("    {\n");
        let _ = writeln!(&mut out, "      \"file\": {},", json_escape(&vec.file));
        let _ = writeln!(
            &mut out,
            "      \"description\": {},",
            json_escape(vec.description)
        );
        let _ = writeln!(
            &mut out,
            "      \"sha256\": {},",
            json_escape(&sha256_hex(&vec.bytes))
        );
        let _ = writeln!(&mut out, "      \"byte_len\": {},", report.byte_len);
        let _ = writeln!(&mut out, "      \"chunk_count\": {},", report.chunk_count);
        let _ = writeln!(
            &mut out,
            "      \"unique_node_count\": {},",
            report.unique_node_count
        );
        let _ = writeln!(
            &mut out,
            "      \"duplicate_node_count\": {},",
            report.duplicate_node_count
        );
        let _ = writeln!(&mut out, "      \"total_ops\": {},", report.total_ops);
        let _ = writeln!(&mut out, "      \"max_lamport\": {},", report.max_lamport);
        let _ = writeln!(
            &mut out,
            "      \"checkpoint_count\": {},",
            report.checkpoint_count
        );
        let _ = writeln!(
            &mut out,
            "      \"roots\": {},",
            hash_list_to_json(&report.roots)
        );
        let _ = writeln!(
            &mut out,
            "      \"heads\": {},",
            hash_list_to_json(&report.heads)
        );
        let _ = writeln!(
            &mut out,
            "      \"latest_checkpoint_heads\": {latest_cp_heads},"
        );
        let _ = writeln!(
            &mut out,
            "      \"registers\": {},",
            registers_to_json(&registers, "      ")
        );
        let _ = writeln!(
            &mut out,
            "      \"sets\": {}",
            sets_to_json(&sets, "      ")
        );
        let _ = writeln!(&mut out, "    }}{comma}");
    }

    out.push_str("  ],\n");
    out.push_str("  \"invalid\": [\n");

    for (idx, vec) in invalid.iter().enumerate() {
        let err = decode_and_verify_with_limit(&vec.bytes, DEFAULT_MAX_CHUNK_BYTES).expect_err(
            &format!("invalid vector `{}` unexpectedly passed", vec.file),
        );
        let err_debug = format!("{err:?}");
        assert!(
            err_debug.contains(vec.expected_rust_error),
            "invalid vector `{}` produced `{err_debug}`, expected substring `{}`",
            vec.file,
            vec.expected_rust_error
        );
        let comma = if idx + 1 < invalid.len() { "," } else { "" };

        out.push_str("    {\n");
        let _ = writeln!(&mut out, "      \"file\": {},", json_escape(&vec.file));
        let _ = writeln!(
            &mut out,
            "      \"description\": {},",
            json_escape(vec.description)
        );
        let _ = writeln!(
            &mut out,
            "      \"sha256\": {},",
            json_escape(&sha256_hex(&vec.bytes))
        );
        let _ = writeln!(&mut out, "      \"byte_len\": {},", vec.bytes.len());
        let _ = writeln!(
            &mut out,
            "      \"expected_rust_error\": {},",
            json_escape(vec.expected_rust_error)
        );
        let _ = writeln!(
            &mut out,
            "      \"strict_precedence\": {}",
            vec.strict_precedence
        );
        let _ = writeln!(&mut out, "    }}{comma}");
    }

    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn vectors_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("spec")
        .join("vectors")
}

fn main() {
    let root = vectors_root();
    let valid_dir = root.join("valid");
    let invalid_dir = root.join("invalid");
    fs::create_dir_all(&valid_dir).expect("create spec/vectors/valid");
    fs::create_dir_all(&invalid_dir).expect("create spec/vectors/invalid");

    let valid = build_valid_vectors();
    let invalid = build_invalid_vectors();
    let manifest = build_manifest(&valid, &invalid);

    for vec in &valid {
        fs::write(root.join(&vec.file), &vec.bytes).expect("write valid fixture");
    }
    for vec in &invalid {
        fs::write(root.join(&vec.file), &vec.bytes).expect("write invalid fixture");
    }
    fs::write(root.join("manifest.json"), manifest.as_bytes()).expect("write manifest.json");

    println!(
        "generated {} valid and {} invalid conformance vectors in {}",
        valid.len(),
        invalid.len(),
        root.display()
    );
}
