use std::borrow::Cow;

/// Rewrite Annex-B H.264 SPS NAL units that omit `bitstream_restriction_flag`
/// so Windows Media Foundation (`CMSH264DecoderMFT`) outputs frames immediately
/// (`max_num_reorder_frames = 0`) instead of buffering a 16-frame reorder DPB.
pub(super) fn ensure_low_latency_sps(access_unit: &[u8]) -> Cow<'_, [u8]> {
    let spans = annex_b_nals(access_unit);
    if spans.is_empty() {
        return Cow::Borrowed(access_unit);
    }
    let mut needs_rewrite = false;
    for &(sc_start, nal_start, nal_end) in &spans {
        let _ = sc_start;
        let nal = &access_unit[nal_start..nal_end];
        if is_sps_nal(nal) && rewrite_sps_nal(nal).is_some() {
            needs_rewrite = true;
            break;
        }
    }
    if !needs_rewrite {
        return Cow::Borrowed(access_unit);
    }

    let mut out = Vec::with_capacity(access_unit.len() + 32);
    let first_sc = spans[0].0;
    if first_sc > 0 {
        out.extend_from_slice(&access_unit[..first_sc]);
    }
    for &(sc_start, nal_start, nal_end) in &spans {
        out.extend_from_slice(&access_unit[sc_start..nal_start]);
        let nal = &access_unit[nal_start..nal_end];
        if is_sps_nal(nal) {
            if let Some(rewritten) = rewrite_sps_nal(nal) {
                out.extend_from_slice(&rewritten);
                continue;
            }
        }
        out.extend_from_slice(nal);
    }
    Cow::Owned(out)
}

fn is_sps_nal(nal: &[u8]) -> bool {
    nal.first()
        .is_some_and(|&header| header & 0x80 == 0 && (header & 0x1f) == 7)
}

fn annex_b_nals(bytes: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut nals = Vec::new();
    let len = bytes.len();
    let mut i = 0;
    let mut current: Option<(usize, usize)> = None;
    while i + 3 <= len {
        if bytes[i] == 0 && bytes[i + 1] == 0 {
            if bytes[i + 2] == 1 {
                if let Some((sc, start)) = current.take() {
                    nals.push((sc, start, i));
                }
                current = Some((i, i + 3));
                i += 3;
                continue;
            }
            if i + 4 <= len && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                if let Some((sc, start)) = current.take() {
                    nals.push((sc, start, i));
                }
                current = Some((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    if let Some((sc, start)) = current {
        nals.push((sc, start, len));
    }
    nals
}

fn unescape_rbsp(ebsp: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(ebsp.len());
    let mut zeros = 0usize;
    for &b in ebsp {
        if zeros == 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        rbsp.push(b);
    }
    rbsp
}

fn escape_rbsp(nal_header: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + rbsp.len() + 8);
    out.push(nal_header);
    let mut zeros = 0usize;
    for &b in rbsp {
        if zeros == 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

fn rewrite_sps_nal(nal: &[u8]) -> Option<Vec<u8>> {
    if nal.len() < 4 || nal.len() > 1024 {
        return None;
    }
    let nal_header = nal[0];
    let rbsp = unescape_rbsp(&nal[1..]);
    let mut bits = BitReader::new(&rbsp);

    let profile_idc = bits.read(8)?;
    let constraints = bits.read(8)?;
    let _level_idc = bits.read(8)?;
    // Baseline / Constrained Baseline already forbids frame reordering.
    if profile_idc == 66 || (constraints & 0x40 != 0 && matches!(profile_idc, 66 | 77)) {
        return None;
    }
    let _sps_id = bits.ue()?;

    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma_format_idc = bits.ue()?;
        if chroma_format_idc == 3 {
            bits.skip(1)?;
        }
        let _bit_depth_luma = bits.ue()?;
        let _bit_depth_chroma = bits.ue()?;
        bits.skip(1)?;
        if bits.flag()? {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if bits.flag()? {
                    skip_scaling_list(&mut bits, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }

    let _log2_max_frame_num_minus4 = bits.ue()?;
    let pic_order_cnt_type = bits.ue()?;
    match pic_order_cnt_type {
        0 => {
            let _log2_max_poc_lsb_minus4 = bits.ue()?;
        }
        1 => {
            bits.skip(1)?;
            let _offset_non_ref = bits.se()?;
            let _offset_top_bottom = bits.se()?;
            let cycle = bits.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                let _ = bits.se()?;
            }
        }
        2 => {}
        _ => return None,
    }

    let max_num_ref_frames = bits.ue()?;
    bits.skip(1)?; // gaps_in_frame_num_value_allowed_flag
    let _pic_width_in_mbs_minus1 = bits.ue()?;
    let _pic_height_in_map_units_minus1 = bits.ue()?;
    let frame_mbs_only = bits.flag()?;
    if !frame_mbs_only {
        bits.skip(1)?;
    }
    bits.skip(1)?; // direct_8x8_inference_flag
    if bits.flag()? {
        for _ in 0..4 {
            let _ = bits.ue()?;
        }
    }

    let vui_flag_pos = bits.offset;
    let vui_present = bits.flag()?;
    let max_dec_buffering = max_num_ref_frames.max(1);

    if !vui_present {
        let mut writer = BitWriter::from_prefix(&rbsp, vui_flag_pos);
        writer.bit(true); // vui_parameters_present_flag = 1
        writer.bits(0, 8); // aspect_ratio..pic_struct_present_flag = 0
        write_zero_reorder_restriction(&mut writer, max_dec_buffering);
        writer.rbsp_trailing_bits();
        return Some(escape_rbsp(nal_header, &writer.finish()));
    }

    // VUI is present: advance to bitstream_restriction_flag while preserving existing VUI fields.
    if bits.flag()? && bits.read(8)? == 255 {
        bits.skip(32)?;
    }
    if bits.flag()? {
        bits.skip(1)?;
    }
    if bits.flag()? {
        bits.skip(4)?;
        if bits.flag()? {
            bits.skip(24)?;
        }
    }
    if bits.flag()? {
        let _ = bits.ue()?;
        let _ = bits.ue()?;
    }
    if bits.flag()? {
        bits.skip(65)?;
    }
    let nal_hrd = bits.flag()?;
    if nal_hrd {
        skip_hrd_parameters(&mut bits)?;
    }
    let vcl_hrd = bits.flag()?;
    if vcl_hrd {
        skip_hrd_parameters(&mut bits)?;
    }
    if nal_hrd || vcl_hrd {
        bits.skip(1)?;
    }
    bits.skip(1)?; // pic_struct_present_flag

    let restriction_flag_pos = bits.offset;
    let restriction_present = bits.flag()?;
    if restriction_present {
        return None;
    }

    let mut writer = BitWriter::from_prefix(&rbsp, restriction_flag_pos);
    write_zero_reorder_restriction(&mut writer, max_dec_buffering);
    writer.rbsp_trailing_bits();
    Some(escape_rbsp(nal_header, &writer.finish()))
}

fn write_zero_reorder_restriction(writer: &mut BitWriter, max_dec_frame_buffering: u32) {
    writer.bit(true); // bitstream_restriction_flag = 1
    writer.bit(true); // motion_vectors_over_pic_boundaries_flag = 1
    writer.ue(0); // max_bytes_per_pic_denom = 0
    writer.ue(0); // max_bits_per_mb_denom = 0
    writer.ue(16); // log2_max_mv_length_horizontal = 16
    writer.ue(16); // log2_max_mv_length_vertical = 16
    writer.ue(0); // max_num_reorder_frames = 0
    writer.ue(max_dec_frame_buffering);
}

fn skip_scaling_list(bits: &mut BitReader<'_>, size: usize) -> Option<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = bits.se()?;
            next_scale = (last_scale + delta + 256).rem_euclid(256);
        }
        last_scale = if next_scale == 0 { last_scale } else { next_scale };
    }
    Some(())
}

fn skip_hrd_parameters(bits: &mut BitReader<'_>) -> Option<()> {
    let cpb_cnt_minus1 = bits.ue()?;
    if cpb_cnt_minus1 > 31 {
        return None;
    }
    bits.skip(8)?;
    for _ in 0..=cpb_cnt_minus1 {
        let _ = bits.ue()?;
        let _ = bits.ue()?;
        bits.skip(1)?;
    }
    bits.skip(20)
}

struct BitReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        let next = self.offset.checked_add(count)?;
        if next > self.bytes.len() * 8 {
            return None;
        }
        self.offset = next;
        Some(())
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        let start = self.offset;
        self.skip(count)?;
        let mut value = 0u32;
        for idx in start..self.offset {
            value = (value << 1) | u32::from((self.bytes[idx / 8] >> (7 - idx % 8)) & 1);
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? != 0)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut leading = 0usize;
        while !self.flag()? {
            leading += 1;
            if leading >= 31 {
                return None;
            }
        }
        let suffix = if leading == 0 { 0 } else { self.read(leading)? };
        Some(((1u32 << leading) - 1).checked_add(suffix)?)
    }

    fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let mag = ((code + 1) / 2) as i32;
        Some(if code & 1 != 0 { mag } else { -mag })
    }
}

struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    fn from_prefix(source: &[u8], bit_count: usize) -> Self {
        let full_bytes = bit_count / 8;
        let rem_bits = bit_count % 8;
        let mut bytes = Vec::with_capacity(full_bytes + 16);
        bytes.extend_from_slice(&source[..full_bytes]);
        if rem_bits > 0 {
            let mask = !((1u8 << (8 - rem_bits)) - 1);
            bytes.push(source[full_bytes] & mask);
        }
        Self {
            bytes,
            bit_len: bit_count,
        }
    }

    fn bit(&mut self, one: bool) {
        let byte_idx = self.bit_len / 8;
        let bit_idx = 7 - (self.bit_len % 8);
        if byte_idx == self.bytes.len() {
            self.bytes.push(0);
        }
        if one {
            self.bytes[byte_idx] |= 1u8 << bit_idx;
        }
        self.bit_len += 1;
    }

    fn bits(&mut self, value: u32, count: usize) {
        for shift in (0..count).rev() {
            self.bit(((value >> shift) & 1) != 0);
        }
    }

    fn ue(&mut self, value: u32) {
        let code = u64::from(value) + 1;
        let bits = 64 - code.leading_zeros() as usize;
        let leading_zeros = bits - 1;
        for _ in 0..leading_zeros {
            self.bit(false);
        }
        for shift in (0..bits).rev() {
            self.bit(((code >> shift) & 1) != 0);
        }
    }

    fn rbsp_trailing_bits(&mut self) {
        self.bit(true);
        while self.bit_len % 8 != 0 {
            self.bit(false);
        }
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_zero_reorder_vui_into_videotoolbox_main_profile_sps() {
        // Exact Apple M4 VideoToolbox H.264 Main Profile 1280x720 SPS + PPS access unit prefix.
        let au = [
            0x00, 0x00, 0x00, 0x01, 0x27, 0x4d, 0x00, 0x1f, 0xab, 0x40, 0x50, 0x17, 0xfc, 0xa8,
            0x00, 0x00, 0x00, 0x01, 0x28, 0xee, 0x3c, 0x80,
        ];
        let rewritten = ensure_low_latency_sps(&au);
        assert!(matches!(rewritten, Cow::Owned(_)));
        // Second pass must recognize bitstream_restriction_flag == 1 and be idempotent.
        let second = ensure_low_latency_sps(&rewritten);
        assert!(matches!(second, Cow::Borrowed(_)));
    }

    #[test]
    fn leaves_baseline_sps_untouched() {
        let baseline = [
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x5b, 0x01, 0x10, 0, 0, 0x03, 0,
            0x10, 0, 0, 0x03, 0x03, 0xc8, 0xf1, 0x22, 0x64, 0x80,
        ];
        assert!(matches!(ensure_low_latency_sps(&baseline), Cow::Borrowed(_)));
    }
}
