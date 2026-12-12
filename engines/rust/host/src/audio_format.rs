// WAVEFORMATEXTENSIBLE on Windows is packed and little-endian.
pub fn candidates(channels: u8, wanted_bits: u16) -> Vec<Vec<u8>> {
    const STEREO: [(u16, u16, u32); 5] = [
        (32, 24, 1),
        (24, 24, 1),
        (16, 16, 1),
        (32, 32, 3),
        (32, 32, 1),
    ];
    const SURROUND: [(u16, u16, u32); 5] = [
        (32, 32, 3),
        (32, 32, 1),
        (32, 24, 1),
        (24, 24, 1),
        (16, 16, 1),
    ];
    let (forms, masks): (_, &[u32]) = match channels {
        2 => (&STEREO, &[3]),
        6 => (&SURROUND, &[0x3f, 0x60f]),
        8 => (&SURROUND, &[0x63f]),
        _ => return Vec::new(),
    };
    let mut result = Vec::new();
    for &(container, valid, subtype) in forms {
        if valid != wanted_bits {
            continue;
        }
        let align = u16::from(channels) * container / 8;
        for mask in masks {
            let mut bytes = Vec::with_capacity(40);
            bytes.extend(0xfffeu16.to_le_bytes());
            bytes.extend(u16::from(channels).to_le_bytes());
            bytes.extend(48000u32.to_le_bytes());
            bytes.extend((48000 * u32::from(align)).to_le_bytes());
            bytes.extend(align.to_le_bytes());
            bytes.extend(container.to_le_bytes());
            bytes.extend(22u16.to_le_bytes());
            bytes.extend(valid.to_le_bytes());
            bytes.extend(mask.to_le_bytes());
            bytes.extend(subtype.to_le_bytes());
            bytes.extend([0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
            result.push(bytes);
        }
    }
    result
}

pub fn valid_bits(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 18
        || bytes.len() != 18 + usize::from(u16::from_le_bytes([bytes[16], bytes[17]]))
    {
        return None;
    }
    let offset = if bytes.starts_with(&[0xfe, 0xff]) {
        if bytes.len() < 40 {
            return None;
        }
        18
    } else {
        14
    };
    Some(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]))
}
