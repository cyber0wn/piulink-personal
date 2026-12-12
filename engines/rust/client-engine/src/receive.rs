use std::array;

use piulink_wire::{recovery, video_cipher::VideoCipher, video_header};

use crate::Codec;

const RTP: usize = 12;
const NV: usize = 16;
const EXTENSION: usize = 4;
const PREFIX: usize = RTP + NV + EXTENSION;
const ENCRYPTION: usize = 32;
const MAX_DATAGRAM: usize = 4096;
const MAX_BLOCKS: usize = 4;
const END: u8 = 2;
const START: u8 = 4;

pub const BUFFER_TYPE_PICDATA: i32 = 0;
pub const BUFFER_TYPE_SPS: i32 = 1;
pub const BUFFER_TYPE_PPS: i32 = 2;
pub const BUFFER_TYPE_VPS: i32 = 3;

pub const FRAME_TYPE_PFRAME: i32 = 0;
pub const FRAME_TYPE_IDR: i32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub struct AccessUnit {
    pub number: u32,
    pub timestamp_90khz: u32,
    pub host_latency_100us: u16,
    pub keyframe: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReceiveEvent {
    Pending,
    Discarded,
    NeedKeyframe,
    Frame(AccessUnit),
}

pub struct VideoReceiver {
    cipher: Option<VideoCipher>,
    version: [i32; 4],
    shard_size: usize,
    frame: Option<Frame>,
    completed: Option<u32>,
    assembled: Option<u32>,
    needs_keyframe: bool,
    legacy_codec: Option<Codec>,
}

impl VideoReceiver {
    pub fn for_codec(
        key: Option<&[u8; 16]>,
        packet_size: u32,
        version: [i32; 4],
        codec: Codec,
    ) -> Option<Self> {
        let shard_size = packet_size as usize + RTP + EXTENSION;
        if !(PREFIX + 8..=MAX_DATAGRAM - ENCRYPTION).contains(&shard_size) {
            return None;
        }
        let [major, minor, patch, _] = version;
        let legacy_codec = ((major, minor, patch) < (7, 1, 431)).then_some(codec);
        Some(Self {
            cipher: key.and_then(|k| VideoCipher::new(k)),
            version,
            shard_size,
            frame: None,
            completed: None,
            assembled: None,
            needs_keyframe: true,
            legacy_codec,
        })
    }

    pub fn latest_seen_frame(&self) -> Option<u32> {
        self.frame.as_ref().map(|f| f.number).or(self.completed)
    }

    pub(crate) fn last_assembled(&self) -> Option<u32> {
        self.assembled
    }

    pub fn require_keyframe(&mut self) {
        self.needs_keyframe = true;
    }

    pub fn push(&mut self, datagram: &mut [u8]) -> ReceiveEvent {
        if datagram.len() > MAX_DATAGRAM {
            return ReceiveEvent::Discarded;
        }
        let clear = match &self.cipher {
            Some(c) if c.open(datagram) => &datagram[ENCRYPTION..],
            Some(_) => return ReceiveEvent::Discarded,
            None => &datagram[..],
        };
        let Some(packet) = Shard::parse(clear, self.shard_size, self.legacy_codec.is_some()) else {
            return ReceiveEvent::Discarded;
        };
        if self.completed.is_some_and(|n| !ahead(packet.number, n)) {
            return ReceiveEvent::Discarded;
        }
        let mut loss = false;
        if self
            .frame
            .as_ref()
            .is_some_and(|f| ahead(f.number, packet.number))
        {
            return ReceiveEvent::Discarded;
        }
        if self
            .frame
            .as_ref()
            .is_some_and(|f| f.number != packet.number)
        {
            self.frame = None;
            self.needs_keyframe = true;
            loss = true;
        }
        if let Some(prev) = self.completed {
            if self.frame.is_none() && packet.number != prev.wrapping_add(1) {
                self.needs_keyframe = true;
                loss = true;
            }
        }
        let frame = self.frame.get_or_insert_with(|| Frame::new(&packet));
        if !frame.insert(packet, clear) {
            return ReceiveEvent::Discarded;
        }
        if !frame.ready(self.shard_size) {
            return if loss {
                ReceiveEvent::NeedKeyframe
            } else {
                ReceiveEvent::Pending
            };
        }
        let frame = self.frame.take().expect("frame");
        self.completed = Some(frame.number);
        let Some(unit) = frame.finish(&self.version, self.legacy_codec) else {
            self.needs_keyframe = true;
            return ReceiveEvent::NeedKeyframe;
        };
        self.assembled = Some(unit.number);
        if unit.keyframe {
            self.needs_keyframe = false;
        }
        if self.needs_keyframe {
            ReceiveEvent::NeedKeyframe
        } else {
            ReceiveEvent::Frame(unit)
        }
    }
}

/// Splits a completed H.264 / HEVC / AV1 access unit into the exact buffer slices expected
/// by `MediaCodecDecoderRenderer.submitDecodeUnit`:
/// - AV1: single `BUFFER_TYPE_PICDATA`
/// - H.264 / HEVC P-frame: single `BUFFER_TYPE_PICDATA` (with leading AUD stripped)
/// - H.264 / HEVC IDR: individual `VPS` / `SPS` / `PPS` Annex-B NALs followed by merged `PICDATA`
pub fn split_for_mediacodec(
    codec: Codec,
    keyframe: bool,
    bytes: &[u8],
    preserve_hevc_sei: bool,
) -> Vec<(i32, Vec<u8>)> {
    if codec == Codec::Av1 {
        return vec![(BUFFER_TYPE_PICDATA, bytes.to_vec())];
    }
    let hevc = codec == Codec::Hevc;
    if !keyframe {
        let skip = unsafe {
            piulink_wire::annexb::pl_nal_leading_policy(
                bytes.as_ptr(),
                bytes.len() as u32,
                hevc,
                preserve_hevc_sei,
            ) as usize
        };
        let slice = bytes.get(skip..).unwrap_or(&[]);
        if slice.is_empty() {
            return Vec::new();
        }
        return vec![(BUFFER_TYPE_PICDATA, slice.to_vec())];
    }

    let mut units = Vec::new();
    let mut pic_data = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let rem = &bytes[cursor..];
        let pfx = annexb_prefix(rem);
        let next_rel = annexb_next(rem);
        if pfx == 0 {
            cursor += next_rel;
            continue;
        }
        let nal = &rem[..next_rel];
        let Some(&hdr) = nal.get(pfx) else {
            cursor += next_rel;
            continue;
        };
        if hevc {
            match (hdr >> 1) & 63 {
                32 => units.push((BUFFER_TYPE_VPS, nal.to_vec())),
                33 => units.push((BUFFER_TYPE_SPS, nal.to_vec())),
                34 => units.push((BUFFER_TYPE_PPS, nal.to_vec())),
                35 => {} // strip AUD
                39 if !preserve_hevc_sei => {}
                _ => pic_data.extend_from_slice(nal),
            }
        } else {
            match hdr & 31 {
                7 => units.push((BUFFER_TYPE_SPS, nal.to_vec())),
                8 => units.push((BUFFER_TYPE_PPS, nal.to_vec())),
                6 | 9 => {} // strip SEI and AUD for H.264 CSD/IDR
                _ => pic_data.extend_from_slice(nal),
            }
        }
        cursor += next_rel;
    }
    if !pic_data.is_empty() {
        units.push((BUFFER_TYPE_PICDATA, pic_data));
    }
    units
}

fn annexb_prefix(bytes: &[u8]) -> usize {
    match bytes {
        [0, 0, 0, 1, _, ..] => 4,
        [0, 0, 1, _, ..] => 3,
        _ => 0,
    }
}

fn annexb_next(bytes: &[u8]) -> usize {
    let start = annexb_prefix(bytes);
    let mut pos = start;
    while pos + 3 < bytes.len() {
        if annexb_prefix(&bytes[pos..]) != 0 {
            return pos;
        }
        pos += 1;
    }
    bytes.len()
}

fn ahead(candidate: u32, reference: u32) -> bool {
    let delta = candidate.wrapping_sub(reference);
    delta != 0 && delta < (1 << 31)
}

struct Shard {
    number: u32,
    timestamp: u32,
    base: u16,
    block: usize,
    last: usize,
    sources: usize,
    repairs: usize,
    index: usize,
    payload_at: usize,
}

impl Shard {
    fn parse(packet: &[u8], max_size: usize, legacy: bool) -> Option<Self> {
        let tag = *packet.first()?;
        if tag >> 6 != 2 || tag & 0x0f != 0 || packet.len() > max_size {
            return None;
        }
        let header = if tag & 0x10 != 0 {
            RTP + EXTENSION
        } else {
            RTP
        };
        let nv = packet.get(header..header + NV)?;
        let fec = u32::from_le_bytes(nv[12..16].try_into().ok()?);
        let index = ((fec >> 12) & 0x3ff) as usize;
        let sources = (fec >> 22) as usize;
        let repairs = (sources * ((fec >> 4) & 0xff) as usize).div_ceil(100);
        let block_flags = if legacy { 0 } else { nv[11] };
        let block = ((block_flags >> 4) & 3) as usize;
        let last = (block_flags >> 6) as usize;
        if sources == 0
            || block > last
            || index >= sources + repairs
            || (repairs != 0 && sources + repairs > 255)
        {
            return None;
        }
        if index < sources {
            let last_source = index + 1 == sources;
            if (nv[8] & START != 0) != (index == 0)
                || (nv[8] & END != 0) != last_source
                || (packet.len() != max_size && !(block == last && last_source))
            {
                return None;
            }
        }
        let sequence = u16::from_be_bytes(packet[2..4].try_into().ok()?);
        Some(Self {
            number: u32::from_le_bytes(nv[4..8].try_into().ok()?),
            timestamp: u32::from_be_bytes(packet[4..8].try_into().ok()?),
            base: sequence.wrapping_sub(index as u16),
            block,
            last,
            sources,
            repairs,
            index,
            payload_at: header + NV,
        })
    }
}

struct Frame {
    number: u32,
    timestamp: u32,
    last: usize,
    payload_at: usize,
    blocks: [Option<Block>; MAX_BLOCKS],
}

impl Frame {
    fn new(packet: &Shard) -> Self {
        Self {
            number: packet.number,
            timestamp: packet.timestamp,
            last: packet.last,
            payload_at: packet.payload_at,
            blocks: array::from_fn(|_| None),
        }
    }

    fn insert(&mut self, shard: Shard, packet: &[u8]) -> bool {
        if shard.last != self.last
            || shard.timestamp != self.timestamp
            || shard.payload_at != self.payload_at
        {
            return false;
        }
        let block = self.blocks[shard.block].get_or_insert_with(|| Block::new(&shard));
        if block.base != shard.base
            || block.sources != shard.sources
            || block.slots.len() != shard.sources + shard.repairs
            || block.slots[shard.index].is_some()
        {
            return false;
        }
        block.slots[shard.index] = Some(packet.to_vec());
        block.received += 1;
        true
    }

    fn ready(&mut self, size: usize) -> bool {
        self.blocks[..=self.last]
            .iter_mut()
            .all(|b| b.as_mut().is_some_and(|b| b.complete(size)))
    }

    fn finish(self, version: &[i32; 4], legacy_codec: Option<Codec>) -> Option<AccessUnit> {
        let total_sources: usize = self.blocks[..=self.last]
            .iter()
            .flatten()
            .map(|b| b.sources)
            .sum();
        let mut slots = self
            .blocks
            .into_iter()
            .take(self.last + 1)
            .flatten()
            .flat_map(|b| b.slots.into_iter().take(b.sources))
            .peekable();
        let first = slots.peek()?.as_ref()?;
        let (header, frame_type, latency, final_len) =
            video_header::decode_header(first.get(self.payload_at..)?, version)?;
        let legacy_annex_b = matches!(legacy_codec, Some(Codec::H264 | Codec::Hevc));
        let shard_body = first.len().saturating_sub(self.payload_at);
        let mut payload = Vec::with_capacity(total_sources.saturating_mul(shard_body));
        let mut prefix = self.payload_at + header;
        while let Some(shard) = slots.next() {
            let shard = shard?;
            let tail = if !legacy_annex_b && slots.peek().is_none() && final_len != 0 {
                self.payload_at + final_len as usize
            } else {
                shard.len()
            };
            payload.extend_from_slice(shard.get(prefix..tail)?);
            prefix = self.payload_at;
        }
        if payload.is_empty() {
            return None;
        }
        let [major, minor, patch, _] = *version;
        let keyframe = if (major, minor, patch) < (7, 1, 350) && legacy_annex_b {
            legacy_codec.is_some_and(|c| legacy_random_access(&payload, c))
        } else {
            frame_type == 2
        };
        Some(AccessUnit {
            number: self.number,
            timestamp_90khz: self.timestamp,
            host_latency_100us: latency,
            keyframe,
            bytes: payload,
        })
    }
}

fn legacy_random_access(payload: &[u8], codec: Codec) -> bool {
    let nal_units = payload.windows(4).filter_map(|seq| {
        (seq[..3] == [0, 0, 1] && seq[3] < 0x80).then_some(seq[3])
    });
    match codec {
        Codec::H264 => {
            let mut types = nal_units
                .map(|h| h & 0x1f)
                .filter(|k| !matches!(k, 6 | 9));
            types.next() == Some(7) && types.find(|k| (1..=5).contains(k)) == Some(5)
        }
        Codec::Hevc => {
            let mut types = nal_units
                .map(|h| (h & 0x7e) >> 1)
                .filter(|k| !matches!(k, 35 | 39));
            types.next() == Some(32)
                && types
                    .find(|k| *k <= 31)
                    .is_some_and(|k| (16..=21).contains(&k))
        }
        Codec::Av1 => false,
    }
}

struct Block {
    base: u16,
    sources: usize,
    received: usize,
    slots: Vec<Option<Vec<u8>>>,
}

impl Block {
    fn new(shard: &Shard) -> Self {
        Self {
            base: shard.base,
            sources: shard.sources,
            received: 0,
            slots: vec![None; shard.sources + shard.repairs],
        }
    }

    fn complete(&mut self, size: usize) -> bool {
        if self.received < self.sources {
            return false;
        }
        if self.slots[..self.sources].iter().all(Option::is_some) {
            return true;
        }
        let marks: Vec<u8> = self
            .slots
            .iter()
            .map(|s| u8::from(s.is_none()))
            .collect();
        let mut storage: Vec<Vec<u8>> = self
            .slots
            .iter()
            .map(|s| {
                let mut padded = s.clone().unwrap_or_default();
                padded.resize(size, 0);
                padded
            })
            .collect();
        let addresses: Vec<*mut u8> = storage.iter_mut().map(Vec::as_mut_ptr).collect();
        let status = unsafe {
            recovery::pl_video_recover(
                addresses.as_ptr(),
                marks.as_ptr(),
                self.sources as u32,
                (self.slots.len() - self.sources) as u32,
                size as u32,
            )
        };
        if status < 0 {
            return false;
        }
        for (slot, recovered) in self.slots[..self.sources].iter_mut().zip(storage) {
            if slot.is_none() {
                *slot = Some(recovered);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_hevc_and_h264_idr_into_csd_and_picdata() {
        let hevc_idr = [
            0, 0, 0, 1, 0x40, 0x01, 0xaa, // VPS (type 32)
            0, 0, 0, 1, 0x42, 0x01, 0xbb, // SPS (type 33)
            0, 0, 0, 1, 0x44, 0x01, 0xcc, // PPS (type 34)
            0, 0, 0, 1, 0x26, 0x01, 0xdd, // IDR_W_RADL (type 19)
        ];
        let out = split_for_mediacodec(Codec::Hevc, true, &hevc_idr, false);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].0, BUFFER_TYPE_VPS);
        assert_eq!(out[1].0, BUFFER_TYPE_SPS);
        assert_eq!(out[2].0, BUFFER_TYPE_PPS);
        assert_eq!(out[3].0, BUFFER_TYPE_PICDATA);
        assert_eq!(out[3].1, vec![0, 0, 0, 1, 0x26, 0x01, 0xdd]);
    }
}
