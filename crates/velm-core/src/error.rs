use std::error::Error;
use std::fmt;

use crate::NodeHash;

/// Errors returned by `velm-core` structural validation and binary codec operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VelmError {
    ClockOverflow,
    InvalidLamport,
    EmptyKey,
    KeyTooLong,
    TooManyParents,
    UnsortedOrDuplicateParents,
    TooManyOps,
    ValueTooLarge,
    InvalidMagic,
    UnsupportedVersion(u8),
    UnsupportedFlags(u8),
    NonZeroReservedHeader,
    HeaderCrcMismatch {
        expected: u32,
        actual: u32,
    },
    ChunkCrcMismatch {
        expected: u32,
        actual: u32,
    },
    UnexpectedEof,
    ChunkTooLarge {
        len: u32,
        max: u32,
    },
    UnknownChunkType(u8),
    UnsupportedChunkType(u8),
    UnknownOpcode(u8),
    UnknownValueTag(u8),
    InvalidBoolByte(u8),
    InvalidUtf8,
    TrailingBytes,
    MissingParent(NodeHash),
    LamportOrderViolation {
        node_lamport: u64,
        parent_lamport: u64,
    },
    NodeNotFound(NodeHash),
    InvalidNodePrefix(String),
    NodePrefixNotFound(String),
    AmbiguousNodePrefix(String),
    TooManyHeads,
    UnsortedOrDuplicateCheckpointHeads,
    UnsortedOrDuplicateCheckpointKeys,
    EmptyCheckpointSet,
    UnsortedOrDuplicateCheckpointElements,
    CheckpointEmptyHeadsNonZero,
    CheckpointMissingHead(NodeHash),
    CheckpointNonMinimalHeads,
    CheckpointMismatch(&'static str),
    TooManyEntries,
}

impl fmt::Display for VelmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClockOverflow => f.write_str("lamport clock overflow"),
            Self::InvalidLamport => f.write_str("lamport timestamp must be >= 1"),
            Self::EmptyKey => f.write_str("register key must not be empty"),
            Self::KeyTooLong => f.write_str("register key exceeds maximum length of u16::MAX bytes"),
            Self::TooManyParents => {
                f.write_str("parent count exceeds maximum length of u16::MAX entries")
            }
            Self::UnsortedOrDuplicateParents => {
                f.write_str("parent hashes must be strictly sorted ascending with no duplicates")
            }
            Self::TooManyOps => {
                f.write_str("operation count exceeds maximum length of u32::MAX entries")
            }
            Self::ValueTooLarge => {
                f.write_str("value byte length exceeds maximum length of u32::MAX bytes")
            }
            Self::InvalidMagic => f.write_str("invalid VELM file magic bytes"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported format version: {v:#04x}"),
            Self::UnsupportedFlags(flags) => write!(f, "unsupported header flags: {flags:#04x}"),
            Self::NonZeroReservedHeader => f.write_str("reserved header bytes must be zero"),
            Self::HeaderCrcMismatch { expected, actual } => write!(
                f,
                "header CRC-32 mismatch: expected {expected:#010x}, got {actual:#010x}"
            ),
            Self::ChunkCrcMismatch { expected, actual } => write!(
                f,
                "chunk CRC-32 mismatch: expected {expected:#010x}, got {actual:#010x}"
            ),
            Self::UnexpectedEof => f.write_str("unexpected end of input"),
            Self::ChunkTooLarge { len, max } => {
                write!(f, "chunk payload length {len} exceeds maximum {max} bytes")
            }
            Self::UnknownChunkType(t) => write!(f, "unknown chunk type: {t:#04x}"),
            Self::UnsupportedChunkType(t) => {
                write!(f, "unsupported chunk type in v0.1-alpha: {t:#04x}")
            }
            Self::UnknownOpcode(op) => write!(f, "unknown operation opcode: {op:#04x}"),
            Self::UnknownValueTag(tag) => write!(f, "unknown value tag: {tag:#04x}"),
            Self::InvalidBoolByte(b) => write!(f, "invalid boolean byte: {b:#04x}"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 sequence"),
            Self::TrailingBytes => f.write_str("unexpected trailing bytes in change node payload"),
            Self::MissingParent(parent) => write!(f, "missing parent node: {parent}"),
            Self::LamportOrderViolation {
                node_lamport,
                parent_lamport,
            } => write!(
                f,
                "lamport order violation: node lamport {node_lamport} must be > parent lamport {parent_lamport}"
            ),
            Self::NodeNotFound(id) => write!(f, "node not found: {id}"),
            Self::InvalidNodePrefix(prefix) => write!(
                f,
                "invalid node ID prefix `{prefix}`: expected 1..=64 hexadecimal characters"
            ),
            Self::NodePrefixNotFound(prefix) => {
                write!(f, "no node matches ID prefix `{prefix}`")
            }
            Self::AmbiguousNodePrefix(prefix) => {
                write!(f, "node ID prefix `{prefix}` matches multiple nodes")
            }
            Self::TooManyHeads => f.write_str("checkpoint head count exceeds u16::MAX"),
            Self::UnsortedOrDuplicateCheckpointHeads => f.write_str(
                "checkpoint heads must be strictly sorted ascending with no duplicates",
            ),
            Self::UnsortedOrDuplicateCheckpointKeys => {
                f.write_str("checkpoint keys must be strictly sorted ascending with no duplicates")
            }
            Self::EmptyCheckpointSet => {
                f.write_str("checkpoint OR-Set entry must contain at least one element")
            }
            Self::UnsortedOrDuplicateCheckpointElements => f.write_str(
                "checkpoint OR-Set elements must be strictly sorted ascending with no duplicates",
            ),
            Self::CheckpointEmptyHeadsNonZero => f.write_str(
                "checkpoint with empty heads must have zero node_count, max_lamport, registers, and sets",
            ),
            Self::CheckpointMissingHead(id) => {
                write!(f, "checkpoint head node not found in DAG: {id}")
            }
            Self::CheckpointNonMinimalHeads => {
                f.write_str("checkpoint heads are not minimal for the covered sub-document")
            }
            Self::CheckpointMismatch(field) => {
                write!(f, "checkpoint mismatch against DAG for `{field}`")
            }
            Self::TooManyEntries => f.write_str("checkpoint entry count exceeds u32::MAX"),
        }
    }
}

impl Error for VelmError {}
