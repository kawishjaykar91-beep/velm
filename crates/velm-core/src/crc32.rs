/// Precomputed IEEE 802.3 CRC-32 lookup table (reflected polynomial `0xEDB88320`).
const CRC32_TABLE: [u32; 256] = make_table();

const fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

/// Computes the standard IEEE 802.3 CRC-32 checksum over `data`.
///
/// Parameters: reflected polynomial `0xEDB88320`, init `0xFFFFFFFF`, final XOR `0xFFFFFFFF`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        let index = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[index];
    }
    crc ^ 0xFFFF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_standard_check_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn crc32_empty_slice() {
        assert_eq!(crc32(b""), 0x0000_0000);
    }

    #[test]
    fn crc32_v0_1_header_prefix() {
        let prefix = [
            0x56, 0x45, 0x4C, 0x4D, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let checksum = crc32(&prefix);
        assert_eq!(checksum, 0x687D_8FCE);
        assert_eq!(checksum.to_le_bytes(), [0xCE, 0x8F, 0x7D, 0x68]);
    }
}
