use super::*;

#[test]
fn binding_records_keep_their_identity() {
    for i in [0, 9, 4095, u32::MAX] {
        for generation in [0, 1, 12345, u32::MAX] {
            let mut r = Record {
                i,
                generation,
                carried: [0; 5],
            };
            assert_eq!(carried_entry(&r), None);
            assert_eq!(carried_bytes(&r), None);
            for address in [0, 1, 1u64 << 32, 0x1234_5678_90ab_cdef, u64::MAX] {
                for len in [0, 1, 64, u32::MAX] {
                    r.carried = bytes_words(&r, address, len);
                    assert_eq!(
                        r.carried[..4],
                        [len, address as u32, (address >> 32) as u32, 0xffff_fd00]
                    );
                    assert_eq!(carried_bytes(&r), Some((address, len)));
                    assert_eq!(carried_entry(&r), None);
                    r.carried[4] ^= 2;
                    assert_eq!(carried_bytes(&r), None);
                }
            }
            r.carried = entry_words(&r, 55, 123);
            assert_eq!(r.carried[..4], [55, 123, 0, 0xffff_fe00]);
            assert_eq!(carried_entry(&r), Some((55, 123)));
            assert_eq!(carried_bytes(&r), None);
            r.generation ^= 1;
            assert_eq!(carried_entry(&r), None);
        }
    }
}
