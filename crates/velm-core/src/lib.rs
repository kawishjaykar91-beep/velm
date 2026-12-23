pub const FORMAT_VERSION: u8 = 1;
pub const MAGIC_BYTES: &[u8; 4] = b"VELM";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_constants_match_v0_1_stub() {
        assert_eq!(FORMAT_VERSION, 1);
        assert_eq!(MAGIC_BYTES, b"VELM");

        let mut header_prefix = [0u8; 5];
        header_prefix[..4].copy_from_slice(MAGIC_BYTES);
        header_prefix[4] = FORMAT_VERSION;
        assert_eq!(&header_prefix, b"VELM\x01");
    }
}
