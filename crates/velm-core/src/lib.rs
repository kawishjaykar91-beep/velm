pub mod checkpoint;
pub mod codec;
pub mod crc32;
pub mod dag;
pub mod diff;
pub mod error;
pub mod node;
pub mod op;
pub mod sha256;
pub mod types;
pub mod value;
pub mod verify;

pub use checkpoint::Checkpoint;
pub use codec::{
    ChunkType, FileHeader, RawChunk, decode_checkpoint_payload, decode_chunk, decode_header,
    decode_node_body, decode_velm_chunks, decode_velm_file, encode_checkpoint_payload,
    encode_chunk, encode_header, encode_node_body, encode_velm_file,
    encode_velm_file_with_checkpoints,
};
pub use dag::VelmDoc;
pub use diff::{DiffEntry, SetDiff, diff_sets, diff_states};
pub use error::VelmError;
pub use node::ChangeNode;
pub use op::Op;
pub use sha256::sha256;
pub use types::{ActorId, LamportClock, NodeHash};
pub use value::Value;
pub use verify::{
    VerifyReport, decode_and_verify_with_limit, read_checkpoints, verify_velm_bytes,
    verify_velm_bytes_with_limit,
};

pub const FORMAT_VERSION: u8 = 1;
pub const MAGIC_BYTES: &[u8; 4] = b"VELM";
pub const HEADER_LEN: usize = 16;
pub const DEFAULT_MAX_CHUNK_BYTES: u32 = 64 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_constants_match_v0_1_stub() {
        assert_eq!(FORMAT_VERSION, 1);
        assert_eq!(MAGIC_BYTES, b"VELM");
        assert_eq!(HEADER_LEN, 16);
        assert_eq!(DEFAULT_MAX_CHUNK_BYTES, 67_108_864);

        let mut header_prefix = [0u8; 5];
        header_prefix[..4].copy_from_slice(MAGIC_BYTES);
        header_prefix[4] = FORMAT_VERSION;
        assert_eq!(&header_prefix, b"VELM\x01");
    }
}
