use super::*;
#[test]
fn crc_table_matches_scalar_polynomial() {
    let computed = table();
    for (byte, &word) in computed.iter().enumerate() {
        let mut v = byte as u32;
        for _ in 0..8 {
            v = if v & 1 == 0 {
                v >> 1
            } else {
                (v >> 1) ^ 0x82f63b78
            };
        }
        assert_eq!(word, v);
        assert_eq!(CRC[byte], v);
    }
}
