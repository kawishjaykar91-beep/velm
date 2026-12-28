use crate::crc32::crc32;
use crate::{
    ActorId, ChangeNode, DEFAULT_MAX_CHUNK_BYTES, FORMAT_VERSION, HEADER_LEN, MAGIC_BYTES,
    NodeHash, Op, Value, VelmError,
};

const CHUNK_FRAME_OVERHEAD: usize = 1 + 4 + 4;
const ACTOR_ID_LEN: usize = 16;
const NODE_HASH_LEN: usize = 32;
const MIN_ENCODED_OP_LEN: usize = 1 + 2 + 1;

/// Parsed representation of the 16-byte `.velm` File Header (Section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileHeader {
    pub version: u8,
    pub flags: u8,
}

impl FileHeader {
    pub const fn v0_1() -> Self {
        Self {
            version: FORMAT_VERSION,
            flags: 0,
        }
    }
}

/// Chunk frame type identifiers (Section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ChunkType {
    ChangeNode = 0x01,
    Checkpoint = 0x02,
    Metadata = 0x03,
    Extension = 0xFF,
}

impl TryFrom<u8> for ChunkType {
    type Error = VelmError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::ChangeNode),
            0x02 => Ok(Self::Checkpoint),
            0x03 => Ok(Self::Metadata),
            0xFF => Ok(Self::Extension),
            other => Err(VelmError::UnknownChunkType(other)),
        }
    }
}

/// Raw TLV chunk frame payload paired with its validated `ChunkType`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChunk {
    pub chunk_type: ChunkType,
    pub payload: Vec<u8>,
}

/// Encodes a `v0.1-alpha` 16-byte File Header.
pub fn encode_header(header: &FileHeader) -> Result<[u8; HEADER_LEN], VelmError> {
    if header.version != FORMAT_VERSION {
        return Err(VelmError::UnsupportedVersion(header.version));
    }
    if header.flags != 0 {
        return Err(VelmError::UnsupportedFlags(header.flags));
    }

    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(MAGIC_BYTES);
    out[4] = header.version;
    out[5] = header.flags;
    // out[6..12] remain 0x00 (reserved).
    let checksum = crc32(&out[0..12]);
    out[12..16].copy_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Decodes and validates a `v0.1-alpha` 16-byte File Header.
pub fn decode_header(bytes: &[u8]) -> Result<FileHeader, VelmError> {
    if bytes.len() < HEADER_LEN {
        return Err(VelmError::UnexpectedEof);
    }
    if &bytes[0..4] != MAGIC_BYTES {
        return Err(VelmError::InvalidMagic);
    }
    let version = bytes[4];
    if version != FORMAT_VERSION {
        return Err(VelmError::UnsupportedVersion(version));
    }
    let flags = bytes[5];
    if flags != 0 {
        return Err(VelmError::UnsupportedFlags(flags));
    }
    if bytes[6..12].iter().any(|&b| b != 0) {
        return Err(VelmError::NonZeroReservedHeader);
    }

    let expected = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let actual = crc32(&bytes[0..12]);
    if actual != expected {
        return Err(VelmError::HeaderCrcMismatch { expected, actual });
    }

    Ok(FileHeader { version, flags })
}

/// Encodes a single TLV chunk frame: `[chunk_type][payload_len LE][payload][chunk_crc32 LE]`.
pub fn encode_chunk(chunk: &RawChunk) -> Result<Vec<u8>, VelmError> {
    let payload_len = u32::try_from(chunk.payload.len()).map_err(|_| VelmError::ChunkTooLarge {
        len: u32::MAX,
        max: u32::MAX,
    })?;

    let total_len = CHUNK_FRAME_OVERHEAD
        .checked_add(chunk.payload.len())
        .ok_or(VelmError::ChunkTooLarge {
            len: payload_len,
            max: u32::MAX,
        })?;

    let mut out = Vec::with_capacity(total_len);
    out.push(chunk.chunk_type as u8);
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&chunk.payload);
    let checksum = crc32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Decodes and validates a single TLV chunk frame from the start of `input`.
///
/// Returns `(chunk, bytes_consumed)`. Rejects `payload_len > max_chunk_bytes`
/// before allocating any payload buffer.
pub fn decode_chunk(input: &[u8], max_chunk_bytes: u32) -> Result<(RawChunk, usize), VelmError> {
    if input.len() < CHUNK_FRAME_OVERHEAD {
        return Err(VelmError::UnexpectedEof);
    }

    let chunk_type = ChunkType::try_from(input[0])?;
    let payload_len = u32::from_le_bytes([input[1], input[2], input[3], input[4]]);
    if payload_len > max_chunk_bytes {
        return Err(VelmError::ChunkTooLarge {
            len: payload_len,
            max: max_chunk_bytes,
        });
    }

    let payload_len_usize = usize::try_from(payload_len).map_err(|_| VelmError::UnexpectedEof)?;
    let total_len = CHUNK_FRAME_OVERHEAD
        .checked_add(payload_len_usize)
        .ok_or(VelmError::UnexpectedEof)?;
    if input.len() < total_len {
        return Err(VelmError::UnexpectedEof);
    }

    let payload_end = 5 + payload_len_usize;
    let expected = u32::from_le_bytes([
        input[payload_end],
        input[payload_end + 1],
        input[payload_end + 2],
        input[payload_end + 3],
    ]);
    let actual = crc32(&input[..payload_end]);
    if actual != expected {
        return Err(VelmError::ChunkCrcMismatch { expected, actual });
    }

    let payload = input[5..payload_end].to_vec();
    Ok((
        RawChunk {
            chunk_type,
            payload,
        },
        total_len,
    ))
}

/// Encodes a `ChangeNode` into its canonical byte body (Sections 5 & 6).
pub fn encode_node_body(node: &ChangeNode) -> Result<Vec<u8>, VelmError> {
    node.validate_structure()?;

    let parent_count = u16::try_from(node.parents.len()).map_err(|_| VelmError::TooManyParents)?;
    let op_count = u32::try_from(node.ops.len()).map_err(|_| VelmError::TooManyOps)?;

    let mut out = Vec::new();
    out.extend_from_slice(node.actor_id.as_bytes());
    out.extend_from_slice(&node.lamport.to_le_bytes());
    out.extend_from_slice(&parent_count.to_le_bytes());
    for parent in &node.parents {
        out.extend_from_slice(parent.as_bytes());
    }
    out.extend_from_slice(&op_count.to_le_bytes());
    for op in &node.ops {
        encode_op(op, &mut out)?;
    }

    Ok(out)
}

fn encode_op(op: &Op, out: &mut Vec<u8>) -> Result<(), VelmError> {
    out.push(op.opcode());
    let key = op.key();
    let key_len = u16::try_from(key.len()).map_err(|_| VelmError::KeyTooLong)?;
    out.extend_from_slice(&key_len.to_le_bytes());
    out.extend_from_slice(key.as_bytes());

    match op {
        Op::SetRegister { value, .. } => encode_value(value, out)?,
        Op::OrSetAdd { element, .. } | Op::OrSetRemove { element, .. } => {
            encode_value(element, out)?;
        }
        Op::DeleteRegister { .. } => {}
    }

    Ok(())
}

fn encode_value(value: &Value, out: &mut Vec<u8>) -> Result<(), VelmError> {
    out.push(value.tag());
    match value {
        Value::Null => {}
        Value::Bool(b) => out.push(u8::from(*b)),
        Value::I64(n) => out.extend_from_slice(&n.to_le_bytes()),
        Value::Bytes(bytes) => {
            let len = u32::try_from(bytes.len()).map_err(|_| VelmError::ValueTooLarge)?;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(bytes);
        }
        Value::Utf8String(s) => {
            let len = u32::try_from(s.len()).map_err(|_| VelmError::ValueTooLarge)?;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
    }
    Ok(())
}

/// Decodes and validates a canonical `ChangeNode` byte body (Sections 5 & 6).
pub fn decode_node_body(bytes: &[u8]) -> Result<ChangeNode, VelmError> {
    let mut cursor = Cursor::new(bytes);

    let actor_id = ActorId::new(cursor.read_array::<ACTOR_ID_LEN>()?);
    let lamport = cursor.read_u64()?;
    let parent_count = usize::from(cursor.read_u16()?);

    let parents_bytes = parent_count
        .checked_mul(NODE_HASH_LEN)
        .ok_or(VelmError::UnexpectedEof)?;
    if cursor.remaining().len() < parents_bytes {
        return Err(VelmError::UnexpectedEof);
    }

    let mut parents = Vec::with_capacity(parent_count);
    for _ in 0..parent_count {
        parents.push(NodeHash::new(cursor.read_array::<NODE_HASH_LEN>()?));
    }

    let op_count = usize::try_from(cursor.read_u32()?).map_err(|_| VelmError::UnexpectedEof)?;
    let min_ops_bytes = op_count
        .checked_mul(MIN_ENCODED_OP_LEN)
        .ok_or(VelmError::UnexpectedEof)?;
    if cursor.remaining().len() < min_ops_bytes {
        return Err(VelmError::UnexpectedEof);
    }

    let mut ops = Vec::with_capacity(op_count);
    for _ in 0..op_count {
        ops.push(decode_op(&mut cursor)?);
    }

    if !cursor.is_empty() {
        return Err(VelmError::TrailingBytes);
    }

    let node = ChangeNode {
        actor_id,
        lamport,
        parents,
        ops,
    };
    node.validate_structure()?;
    Ok(node)
}

fn decode_op(cursor: &mut Cursor<'_>) -> Result<Op, VelmError> {
    let opcode = cursor.read_u8()?;
    match opcode {
        0x01 => {
            let key = decode_key(cursor)?;
            let value = decode_value(cursor)?;
            Ok(Op::SetRegister { key, value })
        }
        0x02 => {
            let key = decode_key(cursor)?;
            Ok(Op::DeleteRegister { key })
        }
        0x03 => {
            let key = decode_key(cursor)?;
            let element = decode_value(cursor)?;
            Ok(Op::OrSetAdd { key, element })
        }
        0x04 => {
            let key = decode_key(cursor)?;
            let element = decode_value(cursor)?;
            Ok(Op::OrSetRemove { key, element })
        }
        other => Err(VelmError::UnknownOpcode(other)),
    }
}

fn decode_key(cursor: &mut Cursor<'_>) -> Result<String, VelmError> {
    let key_len = usize::from(cursor.read_u16()?);
    if key_len == 0 {
        return Err(VelmError::EmptyKey);
    }
    cursor.read_utf8(key_len)
}

fn decode_value(cursor: &mut Cursor<'_>) -> Result<Value, VelmError> {
    let tag = cursor.read_u8()?;
    match tag {
        0x00 => Ok(Value::Null),
        0x01 => match cursor.read_u8()? {
            0x00 => Ok(Value::Bool(false)),
            0x01 => Ok(Value::Bool(true)),
            other => Err(VelmError::InvalidBoolByte(other)),
        },
        0x02 => Ok(Value::I64(cursor.read_i64()?)),
        0x03 => {
            let len = usize::try_from(cursor.read_u32()?).map_err(|_| VelmError::UnexpectedEof)?;
            Ok(Value::Bytes(cursor.read_slice(len)?.to_vec()))
        }
        0x04 => {
            let len = usize::try_from(cursor.read_u32()?).map_err(|_| VelmError::UnexpectedEof)?;
            Ok(Value::Utf8String(cursor.read_utf8(len)?))
        }
        other => Err(VelmError::UnknownValueTag(other)),
    }
}

/// Encodes a complete `v0.1-alpha` `.velm` file (header + `CHANGE_NODE` chunks).
pub fn encode_velm_file(nodes: &[ChangeNode]) -> Result<Vec<u8>, VelmError> {
    let header = encode_header(&FileHeader::v0_1())?;
    let mut out = Vec::from(header);

    for node in nodes {
        let payload = encode_node_body(node)?;
        let chunk = encode_chunk(&RawChunk {
            chunk_type: ChunkType::ChangeNode,
            payload,
        })?;
        out.extend_from_slice(&chunk);
    }

    Ok(out)
}

/// Decodes a complete `v0.1-alpha` `.velm` file using `DEFAULT_MAX_CHUNK_BYTES`.
pub fn decode_velm_file(bytes: &[u8]) -> Result<Vec<ChangeNode>, VelmError> {
    let _header = decode_header(bytes)?;
    let mut offset = HEADER_LEN;
    let mut nodes = Vec::new();

    while offset < bytes.len() {
        let (chunk, consumed) = decode_chunk(&bytes[offset..], DEFAULT_MAX_CHUNK_BYTES)?;
        if chunk.chunk_type != ChunkType::ChangeNode {
            return Err(VelmError::UnsupportedChunkType(chunk.chunk_type as u8));
        }
        nodes.push(decode_node_body(&chunk.payload)?);
        offset += consumed;
    }

    Ok(nodes)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.bytes[self.offset..]
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], VelmError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(VelmError::UnexpectedEof)?;
        if end > self.bytes.len() {
            return Err(VelmError::UnexpectedEof);
        }
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], VelmError> {
        let slice = self.read_slice(N)?;
        let mut buf = [0u8; N];
        buf.copy_from_slice(slice);
        Ok(buf)
    }

    fn read_u8(&mut self) -> Result<u8, VelmError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, VelmError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, VelmError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, VelmError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_i64(&mut self) -> Result<i64, VelmError> {
        Ok(i64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_utf8(&mut self, len: usize) -> Result<String, VelmError> {
        let slice = self.read_slice(len)?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| VelmError::InvalidUtf8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN_HEADER: [u8; HEADER_LEN] = [
        0x56, 0x45, 0x4C, 0x4D, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xCE, 0x8F, 0x7D,
        0x68,
    ];

    fn sample_node_all_values() -> ChangeNode {
        ChangeNode {
            actor_id: ActorId::new([0x11; 16]),
            lamport: 42,
            parents: vec![NodeHash::new([0x01; 32]), NodeHash::new([0x02; 32])],
            ops: vec![
                Op::SetRegister {
                    key: "null".to_owned(),
                    value: Value::Null,
                },
                Op::SetRegister {
                    key: "bool_t".to_owned(),
                    value: Value::Bool(true),
                },
                Op::SetRegister {
                    key: "bool_f".to_owned(),
                    value: Value::Bool(false),
                },
                Op::SetRegister {
                    key: "i64_min".to_owned(),
                    value: Value::I64(i64::MIN),
                },
                Op::SetRegister {
                    key: "i64_max".to_owned(),
                    value: Value::I64(i64::MAX),
                },
                Op::SetRegister {
                    key: "i64_neg".to_owned(),
                    value: Value::I64(-123_456),
                },
                Op::SetRegister {
                    key: "bytes".to_owned(),
                    value: Value::Bytes(vec![0x00, 0xde, 0xad, 0xbe, 0xef]),
                },
                Op::SetRegister {
                    key: "str".to_owned(),
                    value: Value::Utf8String("hello vélm".to_owned()),
                },
                Op::DeleteRegister {
                    key: "old_key".to_owned(),
                },
            ],
        }
    }

    #[test]
    fn header_matches_golden_bytes_and_round_trips() {
        let header = FileHeader::v0_1();
        let encoded = encode_header(&header).unwrap();
        assert_eq!(encoded, GOLDEN_HEADER);

        let decoded = decode_header(&encoded).unwrap();
        assert_eq!(decoded, header);
    }

    #[test]
    fn header_rejects_invalid_inputs() {
        assert_eq!(
            encode_header(&FileHeader {
                version: 2,
                flags: 0,
            }),
            Err(VelmError::UnsupportedVersion(2))
        );
        assert_eq!(
            encode_header(&FileHeader {
                version: FORMAT_VERSION,
                flags: 0x01,
            }),
            Err(VelmError::UnsupportedFlags(0x01))
        );

        assert_eq!(
            decode_header(&GOLDEN_HEADER[..15]),
            Err(VelmError::UnexpectedEof)
        );

        let mut bad_magic = GOLDEN_HEADER;
        bad_magic[0] = b'X';
        assert_eq!(decode_header(&bad_magic), Err(VelmError::InvalidMagic));

        let mut bad_version = GOLDEN_HEADER;
        bad_version[4] = 0x02;
        assert_eq!(
            decode_header(&bad_version),
            Err(VelmError::UnsupportedVersion(0x02))
        );

        let mut bad_flags = GOLDEN_HEADER;
        bad_flags[5] = 0x02;
        assert_eq!(
            decode_header(&bad_flags),
            Err(VelmError::UnsupportedFlags(0x02))
        );

        let mut bad_reserved = GOLDEN_HEADER;
        bad_reserved[11] = 0x01;
        assert_eq!(
            decode_header(&bad_reserved),
            Err(VelmError::NonZeroReservedHeader)
        );

        let mut bad_crc = GOLDEN_HEADER;
        bad_crc[12] ^= 0xFF;
        assert_eq!(
            decode_header(&bad_crc),
            Err(VelmError::HeaderCrcMismatch {
                expected: u32::from_le_bytes([
                    bad_crc[12],
                    bad_crc[13],
                    bad_crc[14],
                    bad_crc[15],
                ]),
                actual: 0x687D_8FCE,
            })
        );
    }

    #[test]
    fn chunk_round_trip_and_rejection_cases() {
        let chunk = RawChunk {
            chunk_type: ChunkType::ChangeNode,
            payload: vec![1, 2, 3, 4, 5],
        };
        let encoded = encode_chunk(&chunk).unwrap();
        assert_eq!(encoded.len(), CHUNK_FRAME_OVERHEAD + chunk.payload.len());

        let (decoded, consumed) = decode_chunk(&encoded, DEFAULT_MAX_CHUNK_BYTES).unwrap();
        assert_eq!(decoded, chunk);
        assert_eq!(consumed, encoded.len());

        // Flipped payload byte -> CRC mismatch.
        let mut flipped = encoded.clone();
        flipped[6] ^= 0x01;
        assert!(matches!(
            decode_chunk(&flipped, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::ChunkCrcMismatch { .. })
        ));

        // Oversized payload_len exceeding max_chunk_bytes.
        assert_eq!(
            decode_chunk(&encoded, 4),
            Err(VelmError::ChunkTooLarge { len: 5, max: 4 })
        );

        // Truncated frame.
        assert_eq!(
            decode_chunk(&encoded[..encoded.len() - 1], DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::UnexpectedEof)
        );
        assert_eq!(
            decode_chunk(&encoded[..8], DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::UnexpectedEof)
        );

        // Unknown chunk type.
        let mut unknown = encoded;
        unknown[0] = 0x77;
        assert_eq!(
            decode_chunk(&unknown, DEFAULT_MAX_CHUNK_BYTES),
            Err(VelmError::UnknownChunkType(0x77))
        );
    }

    #[test]
    fn node_body_round_trip_all_variants_and_empty_merge_node() {
        let node = sample_node_all_values();
        let encoded = encode_node_body(&node).unwrap();
        let decoded = decode_node_body(&encoded).unwrap();
        assert_eq!(decoded, node);

        let empty_merge = ChangeNode {
            actor_id: ActorId::new([0xAA; 16]),
            lamport: 99,
            parents: vec![NodeHash::new([0x0A; 32]), NodeHash::new([0x0B; 32])],
            ops: vec![],
        };
        let encoded_empty = encode_node_body(&empty_merge).unwrap();
        assert_eq!(decode_node_body(&encoded_empty).unwrap(), empty_merge);
    }

    #[test]
    fn node_body_rejects_malformed_inputs_without_panicking() {
        let base_prefix = |lamport: u64, parents: &[u8], op_count: u32| -> Vec<u8> {
            let mut buf = Vec::new();
            buf.extend_from_slice(&[0x11; 16]);
            buf.extend_from_slice(&lamport.to_le_bytes());
            buf.extend_from_slice(&((parents.len() / 32) as u16).to_le_bytes());
            buf.extend_from_slice(parents);
            buf.extend_from_slice(&op_count.to_le_bytes());
            buf
        };

        // Invalid bool byte (0x02).
        let mut bad_bool = base_prefix(1, &[], 1);
        bad_bool.extend_from_slice(&[0x01, 0x01, 0x00, b'k', 0x01, 0x02]);
        assert_eq!(
            decode_node_body(&bad_bool),
            Err(VelmError::InvalidBoolByte(0x02))
        );

        // Unknown opcode.
        let mut bad_op = base_prefix(1, &[], 1);
        bad_op.extend_from_slice(&[0x05, 0x01, 0x00, b'k']);
        assert_eq!(decode_node_body(&bad_op), Err(VelmError::UnknownOpcode(0x05)));

        // Unknown value tag.
        let mut bad_tag = base_prefix(1, &[], 1);
        bad_tag.extend_from_slice(&[0x01, 0x01, 0x00, b'k', 0x09]);
        assert_eq!(
            decode_node_body(&bad_tag),
            Err(VelmError::UnknownValueTag(0x09))
        );

        // Invalid UTF-8 key.
        let mut bad_utf8_key = base_prefix(1, &[], 1);
        bad_utf8_key.extend_from_slice(&[0x02, 0x02, 0x00, 0xFF, 0xFE]);
        assert_eq!(decode_node_body(&bad_utf8_key), Err(VelmError::InvalidUtf8));

        // Invalid UTF-8 string value.
        let mut bad_utf8_val = base_prefix(1, &[], 1);
        bad_utf8_val.extend_from_slice(&[0x01, 0x01, 0x00, b'k', 0x04, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE]);
        assert_eq!(decode_node_body(&bad_utf8_val), Err(VelmError::InvalidUtf8));

        // Empty key.
        let mut empty_key = base_prefix(1, &[], 1);
        empty_key.extend_from_slice(&[0x02, 0x00, 0x00, 0x00]);
        assert_eq!(decode_node_body(&empty_key), Err(VelmError::EmptyKey));

        // Lamport == 0.
        let zero_lamport = base_prefix(0, &[], 0);
        assert_eq!(
            decode_node_body(&zero_lamport),
            Err(VelmError::InvalidLamport)
        );

        // Unsorted and duplicate parents.
        let mut unsorted_parents = Vec::new();
        unsorted_parents.extend_from_slice(&[0x02; 32]);
        unsorted_parents.extend_from_slice(&[0x01; 32]);
        assert_eq!(
            decode_node_body(&base_prefix(2, &unsorted_parents, 0)),
            Err(VelmError::UnsortedOrDuplicateParents)
        );

        let mut dup_parents = Vec::new();
        dup_parents.extend_from_slice(&[0x05; 32]);
        dup_parents.extend_from_slice(&[0x05; 32]);
        assert_eq!(
            decode_node_body(&base_prefix(2, &dup_parents, 0)),
            Err(VelmError::UnsortedOrDuplicateParents)
        );

        // Trailing garbage bytes.
        let mut trailing = base_prefix(1, &[], 0);
        trailing.push(0xAA);
        assert_eq!(decode_node_body(&trailing), Err(VelmError::TrailingBytes));

        // Absurd op_count must fail with UnexpectedEof instead of allocating/panicking.
        let absurd_ops = base_prefix(1, &[], u32::MAX);
        assert_eq!(decode_node_body(&absurd_ops), Err(VelmError::UnexpectedEof));

        // Absurd parent_count must fail with UnexpectedEof instead of allocating/panicking.
        let mut absurd_parents = Vec::new();
        absurd_parents.extend_from_slice(&[0x11; 16]);
        absurd_parents.extend_from_slice(&1u64.to_le_bytes());
        absurd_parents.extend_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(
            decode_node_body(&absurd_parents),
            Err(VelmError::UnexpectedEof)
        );
    }

    #[test]
    fn velm_file_round_trip_and_rejects_reserved_chunk_type() {
        let empty = encode_velm_file(&[]).unwrap();
        assert_eq!(empty.as_slice(), &GOLDEN_HEADER);
        assert_eq!(decode_velm_file(&empty).unwrap(), vec![]);

        let nodes = vec![
            ChangeNode {
                actor_id: ActorId::new([0x01; 16]),
                lamport: 1,
                parents: vec![],
                ops: vec![Op::SetRegister {
                    key: "title".to_owned(),
                    value: Value::Utf8String("Doc".to_owned()),
                }],
            },
            sample_node_all_values(),
        ];
        let encoded = encode_velm_file(&nodes).unwrap();
        assert_eq!(decode_velm_file(&encoded).unwrap(), nodes);

        // Header followed by a valid reserved Checkpoint chunk must be rejected in v0.1-alpha.
        let mut with_checkpoint = Vec::from(GOLDEN_HEADER);
        let checkpoint_chunk = encode_chunk(&RawChunk {
            chunk_type: ChunkType::Checkpoint,
            payload: vec![1, 2, 3],
        })
        .unwrap();
        with_checkpoint.extend_from_slice(&checkpoint_chunk);
        assert_eq!(
            decode_velm_file(&with_checkpoint),
            Err(VelmError::UnsupportedChunkType(0x02))
        );
    }

    #[test]
    fn node_body_round_trip_and_malformed_or_set_ops() {
        let mixed = ChangeNode {
            actor_id: ActorId::new([0x22; 16]),
            lamport: 7,
            parents: vec![NodeHash::new([0x01; 32])],
            ops: vec![
                Op::SetRegister {
                    key: "tags".to_owned(),
                    value: Value::Utf8String("register-namespace".to_owned()),
                },
                Op::OrSetAdd {
                    key: "tags".to_owned(),
                    element: Value::Null,
                },
                Op::OrSetAdd {
                    key: "tags".to_owned(),
                    element: Value::Bool(true),
                },
                Op::OrSetAdd {
                    key: "tags".to_owned(),
                    element: Value::I64(-99),
                },
                Op::OrSetAdd {
                    key: "tags".to_owned(),
                    element: Value::Bytes(vec![0xca, 0xfe]),
                },
                Op::OrSetAdd {
                    key: "tags".to_owned(),
                    element: Value::Utf8String("local-first".to_owned()),
                },
                Op::OrSetRemove {
                    key: "tags".to_owned(),
                    element: Value::Bool(false),
                },
                Op::OrSetRemove {
                    key: "tags".to_owned(),
                    element: Value::Null,
                },
                Op::OrSetRemove {
                    key: "tags".to_owned(),
                    element: Value::I64(123),
                },
                Op::OrSetRemove {
                    key: "tags".to_owned(),
                    element: Value::Bytes(vec![0x01]),
                },
                Op::OrSetRemove {
                    key: "tags".to_owned(),
                    element: Value::Utf8String("obsolete".to_owned()),
                },
                Op::DeleteRegister {
                    key: "old".to_owned(),
                },
            ],
        };

        let encoded = encode_node_body(&mixed).unwrap();
        let decoded = decode_node_body(&encoded).unwrap();
        assert_eq!(decoded, mixed);

        // Malformed OR-Set ops: invalid bool byte, unknown value tag, invalid UTF-8 element.
        let base_prefix = |op_count: u32| -> Vec<u8> {
            let mut buf = Vec::new();
            buf.extend_from_slice(&[0x11; 16]);
            buf.extend_from_slice(&1u64.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&op_count.to_le_bytes());
            buf
        };

        let mut bad_add_bool = base_prefix(1);
        bad_add_bool.extend_from_slice(&[0x03, 0x01, 0x00, b's', 0x01, 0x02]);
        assert_eq!(
            decode_node_body(&bad_add_bool),
            Err(VelmError::InvalidBoolByte(0x02))
        );

        let mut bad_rem_tag = base_prefix(1);
        bad_rem_tag.extend_from_slice(&[0x04, 0x01, 0x00, b's', 0x09]);
        assert_eq!(
            decode_node_body(&bad_rem_tag),
            Err(VelmError::UnknownValueTag(0x09))
        );

        let mut bad_rem_utf8 = base_prefix(1);
        bad_rem_utf8.extend_from_slice(&[
            0x04, 0x01, 0x00, b's', 0x04, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE,
        ]);
        assert_eq!(decode_node_body(&bad_rem_utf8), Err(VelmError::InvalidUtf8));

        let mut empty_key_add = base_prefix(1);
        empty_key_add.extend_from_slice(&[0x03, 0x00, 0x00, 0x00]);
        assert_eq!(decode_node_body(&empty_key_add), Err(VelmError::EmptyKey));
    }
}
