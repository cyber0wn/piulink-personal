/// GameStream app IDs use the signed decimal form of the absolute CRC-32.
/// The media engine appends either a validated image digest or its fallback path
/// to the name. Only a duplicate ID uses the catalog index as an extra suffix.
pub fn application_ids(name_and_image: &[u8], index: i32) -> [i32; 2] {
    let base = crc32(name_and_image);
    let indexed = !update_crc32(!base, index.to_string().as_bytes());
    [base, indexed].map(|crc| (crc as i32).wrapping_abs())
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    !update_crc32(u32::MAX, bytes)
}

fn update_crc32(mut crc: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let polynomial = if crc & 1 == 0 { 0 } else { 0xedb8_8320 };
            crc = (crc >> 1) ^ polynomial;
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_id_and_standard_crc_vector() {
        assert_eq!(application_ids(b"Desktop", 0)[0], 958645192);
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
        assert_eq!(application_ids(b"Desktop", 1)[1], application_ids(b"Desktop1", 0)[0]);
    }

    #[test]
    fn ids_preserve_the_original_signed_crc_boundaries() {
        for (data, crc, id) in [
            ([0x9d, 0x0a, 0xd9, 0x6d], 0, 0),
            ([0x2c, 0x70, 0xca, 0xa4], 0x7fff_ffff, i32::MAX),
            ([0x4e, 0x85, 0xec, 0x36], 0x8000_0000, i32::MIN),
            ([0x0f, 0x83, 0x9d, 0xed], 0x8000_0001, i32::MAX),
            ([0xff; 4], 0xffff_ffff, 1),
        ] {
            assert_eq!(crc32(&data), crc);
            assert_eq!(application_ids(&data, 10)[0], id);
        }
    }
}
