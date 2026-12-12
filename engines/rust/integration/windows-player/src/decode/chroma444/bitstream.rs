use super::{Codec, Packed444Format};

/// A decoded packed media type can also be an upsampled 4:2:0 source.
/// Verify the source format on the first and every subsequent sequence header.
pub(super) fn validate(
    codec: Codec,
    format: Packed444Format,
    sample: &[u8],
    verified: bool,
) -> Option<bool> {
    let color_depth = match format {
        Packed444Format::Ayuv => 8,
        Packed444Format::Y410 => 10,
    };
    let mut saw_header = verified;
    match codec {
        Codec::Hevc => {
            let mut starts = sample
                .windows(3)
                .enumerate()
                .filter(|(_, prefix)| *prefix == [0, 0, 1])
                .map(|(at, _)| at)
                .peekable();
            while let Some(start) = starts.next() {
                let nal = sample.get(start + 3..starts.peek().copied().unwrap_or(sample.len()))?;
                if nal.first().is_some_and(|header| (header >> 1) & 63 == 33) {
                    if hevc_depth(nal.get(2..)?)? != color_depth {
                        return None;
                    }
                    saw_header = true;
                }
            }
        }
        Codec::Av1 => {
            let mut bytes = sample;
            while let Some((&header, rest)) = bytes.split_first() {
                if header & 0x81 != 0 {
                    return None;
                }
                let payload = if header & 4 != 0 {
                    rest.get(1..)?
                } else {
                    rest
                };
                let (unit, next) = if header & 2 != 0 {
                    let (length, payload) = leb128(payload)?;
                    payload.split_at_checked(length)?
                } else {
                    (payload, &[][..])
                };
                if (header >> 3) & 15 == 1 {
                    if av1_depth(unit)? != color_depth {
                        return None;
                    }
                    saw_header = true;
                }
                bytes = next;
            }
        }
        Codec::H264 => return None,
    }
    Some(saw_header)
}

// ITU-T H.265, 7.3.2.2.1 and 7.3.3: sequence parameters and profile_tier_level.
fn hevc_depth(nal: &[u8]) -> Option<u32> {
    let mut rbsp = Vec::with_capacity(nal.len().min(128));
    let mut zeros = 0;
    for &byte in nal.iter().take(512) {
        if zeros == 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        rbsp.push(byte);
    }
    let mut bits = Bits::new(&rbsp);
    bits.skip(4)?;
    let sublayers = bits.read(3)? as usize;
    if sublayers > 6 {
        return None;
    }
    bits.skip(1 + 88 + 8)?;
    let mut flags = [0; 6];
    for value in &mut flags[..sublayers] {
        *value = bits.read(2)?;
    }
    if sublayers > 0 {
        bits.skip(2 * (8 - sublayers))?;
    }
    for value in flags[..sublayers].iter().copied() {
        bits.skip(if value & 2 != 0 { 88 } else { 0 })?;
        bits.skip(if value & 1 != 0 { 8 } else { 0 })?;
    }
    bits.ue()?;
    if bits.ue()? != 3 {
        return None;
    }
    bits.skip(1)?;
    bits.ue()?;
    bits.ue()?;
    if bits.flag()? {
        for _ in 0..4 {
            bits.ue()?;
        }
    }
    let luma = bits.ue()?;
    let chroma = bits.ue()?;
    (luma == chroma && luma <= 2).then_some(luma + 8)
}

// AV1 5.5: seq_profile 1 requires three unsubsampled color planes.
fn av1_depth(header: &[u8]) -> Option<u32> {
    let mut bits = Bits::new(header);
    if bits.read(3)? != 1 {
        return None;
    }
    bits.skip(1)?;
    let reduced = bits.flag()?;
    if reduced {
        bits.skip(5)?;
    } else {
        let mut decoder_delay_bits = None;
        if bits.flag()? {
            bits.skip(64)?;
            if bits.flag()? {
                bits.ue()?;
            }
            if bits.flag()? {
                decoder_delay_bits = Some(bits.read(5)? as usize + 1);
                bits.skip(42)?;
            }
        }
        let initial_display_delay = bits.flag()?;
        for _ in 0..=bits.read(5)? {
            bits.skip(12)?;
            if bits.read(5)? > 7 {
                bits.skip(1)?;
            }
            if let Some(delay) = decoder_delay_bits {
                if bits.flag()? {
                    bits.skip(2 * delay + 1)?;
                }
            }
            if initial_display_delay && bits.flag()? {
                bits.skip(4)?;
            }
        }
    }
    let width_bits = bits.read(4)? as usize + 1;
    let height_bits = bits.read(4)? as usize + 1;
    bits.skip(width_bits + height_bits)?;
    if !reduced && bits.flag()? {
        bits.skip(7)?;
    }
    bits.skip(3)?;
    if !reduced {
        bits.skip(4)?;
        let order_hint = bits.flag()?;
        if order_hint {
            bits.skip(2)?;
        }
        let screen_content_tools = bits.flag()? || bits.flag()?;
        if screen_content_tools && !bits.flag()? {
            bits.skip(1)?;
        }
        if order_hint {
            bits.skip(3)?;
        }
    }
    bits.skip(3)?;
    Some(if bits.flag()? { 10 } else { 8 })
}

fn leb128(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let mut value = 0u64;
    for (index, &byte) in bytes.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((usize::try_from(value).ok()?, &bytes[index + 1..]));
        }
    }
    None
}

struct Bits<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        let next = self.offset + count;
        if next > self.bytes.len() * 8 {
            return None;
        }
        self.offset = next;
        Some(())
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        let start = self.offset;
        self.skip(count)?;
        let mut value = 0;
        for index in start..self.offset {
            value = (value << 1) | u32::from((self.bytes[index / 8] >> (7 - index % 8)) & 1);
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? != 0)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut leading = 0;
        while !self.flag()? {
            leading += 1;
            if leading >= 32 {
                return None;
            }
        }
        Some((1 << leading) - 1 + self.read(leading)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_subsampled_sequences_and_color_depth_switches() {
        for (codec, packed_eight, packed_ten, plain_ten) in [
            (
                Codec::Hevc,
                &include_bytes!("../../../test-data/chroma444-8.hevc")[..],
                &include_bytes!("../../../test-data/chroma444-10.hevc")[..],
                &include_bytes!("../../../test-data/white-pq-640x360.hevc")[..],
            ),
            (
                Codec::Av1,
                &include_bytes!("../../../test-data/chroma444-8.obu")[..],
                &include_bytes!("../../../test-data/chroma444-10.obu")[..],
                &include_bytes!("../../../test-data/white-pq-640x360.obu")[..],
            ),
        ] {
            for (format, packed) in [
                (Packed444Format::Ayuv, packed_eight),
                (Packed444Format::Y410, packed_ten),
            ] {
                assert_eq!(
                    validate(codec, format, packed, false),
                    Some(true),
                    "{codec:?} {format:?}"
                );
                assert_eq!(validate(codec, format, plain_ten, false), None);
                assert_eq!(validate(codec, format, plain_ten, true), None);
                assert_eq!(validate(codec, format, &[], false), Some(false));
                assert_eq!(validate(codec, format, &[], true), Some(true));
            }
            assert_eq!(
                validate(codec, Packed444Format::Ayuv, packed_ten, true),
                None
            );
            assert_eq!(
                validate(codec, Packed444Format::Y410, packed_eight, true),
                None
            );
        }
    }
}
