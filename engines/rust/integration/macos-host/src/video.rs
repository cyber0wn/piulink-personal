//! Frame packetization for a negotiated GameStream video session.
use std::io;

pub(crate) const MAX_ACCESS_UNIT_BYTES: u32 = 32 * 1024 * 1024;

pub(crate) fn has_nal(data: &[u8]) -> bool {
    matches!(data, [0, 0, 1, _, ..] | [0, 0, 0, 1, _, ..])
}

use crate::{
    annexb::pl_nal_idr, video_block::Block, video_cipher::VideoCipher, video_fec::FrameLayout,
    video_header::pl_write_header,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Avc,
    Hevc,
    HevcMain10,
    Hevc444,
    Hevc444Main10,
    Av1,
}

impl Codec {
    pub fn capture_arg(self) -> &'static str {
        match self {
            Self::Avc => "h264",
            Self::Hevc => "hevc",
            Self::HevcMain10 => "hevc-main10",
            Self::Hevc444 => "hevc-444",
            Self::Hevc444Main10 => "hevc-444-main10",
            Self::Av1 => "av1",
        }
    }

    pub fn is_hevc(self) -> bool {
        matches!(
            self,
            Self::Hevc | Self::HevcMain10 | Self::Hevc444 | Self::Hevc444Main10
        )
    }

    pub fn is_hdr(self) -> bool {
        matches!(self, Self::HevcMain10 | Self::Hevc444Main10)
    }
}

/// Inspect one low-overhead AV1 temporal unit from the SDR, single-layer capture
/// backend. Require self-delimiting OBUs and a complete picture. A shown key
/// picture is independently decodable only when its sequence header precedes it.
pub fn av1_random_access(mut unit: &[u8]) -> io::Result<bool> {
    let malformed = || invalid("invalid AV1 access unit");
    let mut sequence = false;
    let mut picture = None;
    let mut expects_tiles = false;
    let mut has_tiles = false;
    let mut obus = 0;
    while let Some((&header, rest)) = unit.split_first() {
        obus += 1;
        if obus > 1024 || header & 0x83 != 0x02 {
            return Err(malformed());
        }
        unit = rest;
        if header & 0x04 != 0 {
            let (&extension, rest) = unit.split_first().ok_or_else(malformed)?;
            if extension != 0 {
                return Err(malformed());
            }
            unit = rest;
        }
        let (payload, remaining) = av1_obu_payload(unit).ok_or_else(malformed)?;
        unit = remaining;
        match (header >> 3) & 0x0f {
            // seq_profile = Main, still_picture = 0, reduced_still_picture_header = 0.
            1 if !sequence
                && picture.is_none()
                && payload.first().is_some_and(|b| b & 0xf8 == 0) =>
            {
                sequence = true;
            }
            2 if obus == 1 && payload.is_empty() => {}
            // Non-reduced uncompressed_header starts with show_existing_frame,
            // frame_type (two bits), and show_frame for a newly coded frame.
            kind @ (3 | 6) if picture.is_none() && !payload.is_empty() => {
                let frame = payload[0];
                let show_existing = frame & 0x80 != 0;
                if kind == 6 && (show_existing || payload.len() < 2) {
                    return Err(malformed());
                }
                picture = Some(sequence && frame & 0xf0 == 0x10);
                expects_tiles = kind == 3 && !show_existing;
            }
            4 if expects_tiles && !payload.is_empty() => has_tiles = true,
            5 | 15 => {}
            7 if expects_tiles && !payload.is_empty() => {}
            _ => return Err(malformed()),
        }
    }
    picture
        .filter(|_| !expects_tiles || has_tiles)
        .ok_or_else(malformed)
}

fn av1_obu_payload(mut unit: &[u8]) -> Option<(&[u8], &[u8])> {
    // AV1 permits up to eight LEB128 bytes and a value no larger than u32.
    let mut size = 0u64;
    for shift in (0..56).step_by(7) {
        let (&byte, rest) = unit.split_first()?;
        unit = rest;
        size |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            let size = u32::try_from(size).ok()? as usize;
            return (size <= unit.len()).then(|| unit.split_at(size));
        }
    }
    None
}

pub struct Packetizer {
    codec: Codec,
    cipher: VideoCipher,
    payload_capacity: usize,
    fec_percent: u32,
    min_fec: u32,
    sequence: u32,
    frame: u32,
}

impl Packetizer {
    /// Creates a stream with the remote client's negotiated packet size and FEC
    /// settings. The video key belongs to this stream and must not be reused by
    /// another packetizer, because the packet nonce starts at zero.
    pub fn new(
        video_key: &[u8; 16],
        packet_size: usize,
        fec_percent: u32,
        min_fec: u32,
    ) -> io::Result<Self> {
        Self::with_codec(video_key, packet_size, fec_percent, min_fec, Codec::Avc)
    }

    pub fn with_codec(
        video_key: &[u8; 16],
        packet_size: usize,
        fec_percent: u32,
        min_fec: u32,
        codec: Codec,
    ) -> io::Result<Self> {
        // GameStream's negotiated size excludes part of the 64-byte wire header.
        let payload_capacity = packet_size
            .checked_sub(16)
            .filter(|capacity| (1..=65507 - 64).contains(capacity))
            .ok_or_else(|| invalid("invalid negotiated video packet size"))?;
        if fec_percent > 255 {
            return Err(invalid("invalid negotiated FEC percentage"));
        }
        let cipher = VideoCipher::new(video_key).ok_or_else(|| invalid("invalid video key"))?;
        Ok(Self {
            codec,
            cipher,
            payload_capacity,
            fec_percent,
            min_fec,
            sequence: 0,
            frame: 1,
        })
    }

    /// Packetizes a complete access unit from the capture backend.
    /// Timestamp is in 90 kHz RTP clock units.
    pub fn packetize(&mut self, access_unit: &[u8], timestamp: u32) -> io::Result<Vec<Vec<u8>>> {
        if access_unit.len() > MAX_ACCESS_UNIT_BYTES as usize {
            return Err(invalid("video access unit exceeds size limit"));
        }
        let keyframe = if self.codec == Codec::Av1 {
            av1_random_access(access_unit)?
        } else {
            if !has_nal(access_unit) {
                return Err(invalid("invalid Annex-B access unit"));
            }
            // AV1 has its own picture header. H.26x uses the parameter NALs
            // emitted by the capture helper ahead of random-access pictures.
            unsafe {
                pl_nal_idr(
                    access_unit.as_ptr(),
                    access_unit.len() as u32,
                    self.codec.is_hevc(),
                    false,
                )
            }
        };
        let next_frame = self
            .frame
            .checked_add(1)
            .ok_or_else(|| invalid("frame counter exhausted"))?;
        let capacity = self.payload_capacity;
        let mut header = [0; 8];
        if !pl_write_header(
            &mut header,
            access_unit.len(),
            capacity as u32,
            keyframe,
            false,
            0,
        ) {
            return Err(invalid("invalid video frame header"));
        }
        let frame_bytes = header.len() + access_unit.len();
        let packet_count = frame_bytes.div_ceil(capacity);
        let layout = FrameLayout::new(
            frame_bytes + 32 * packet_count,
            capacity + 32,
            self.fec_percent,
        )
        .ok_or_else(|| invalid("encoded frame exceeds GameStream limit"))?;
        let block_capacity = layout.source_per_block * capacity;
        let estimated_repair = (packet_count * self.fec_percent as usize).div_ceil(100)
            + layout.blocks * self.min_fec as usize;
        let mut result = Vec::with_capacity(packet_count + estimated_repair);
        for (index, offset) in (0..frame_bytes).step_by(block_capacity).enumerate() {
            let source_count = (frame_bytes - offset)
                .min(block_capacity)
                .div_ceil(capacity) as u32;
            let (repair_count, repair_percent) = layout.repair(source_count, self.min_fec);
            let block = Block {
                sequence: self.sequence,
                timestamp,
                frame: self.frame,
                index: index as u8,
                last_index: (layout.blocks - 1) as u8,
                source_count,
                repair_count,
                repair_percent,
                payload_capacity: capacity,
                payload_offset: offset,
            };
            result.extend(block.encode(&header, access_unit, &mut self.cipher)?);
            self.sequence = self.sequence.wrapping_add(source_count + repair_count);
        }
        self.frame = next_frame;
        Ok(result)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AV1_SEQUENCE: &[u8] = &[
        0x0a, 0x0b, 0x00, 0x00, 0x00, 0x2d, 0x4c, 0xff, 0xb3, 0xc4, 0xaf, 0x90, 0x04,
    ];

    #[test]
    fn av1_requires_a_complete_shown_key_picture_and_sequence_header() {
        let key = &[0x32, 2, 0x10, 0];
        let sequence_and_key = [&[0x12, 0], AV1_SEQUENCE, key].concat();
        assert!(av1_random_access(&sequence_and_key).unwrap());
        assert!(!av1_random_access(key).unwrap());
        for picture_header in [0x30, 0x50, 0x70, 0x00] {
            assert!(
                !av1_random_access(&[AV1_SEQUENCE, &[0x32, 2, picture_header, 0]].concat())
                    .unwrap()
            );
        }
        assert!(!av1_random_access(&[AV1_SEQUENCE, &[0x1a, 1, 0x80]].concat()).unwrap());
        assert!(
            av1_random_access(&[AV1_SEQUENCE, &[0x1a, 1, 0x10, 0x22, 1, 0xff]].concat()).unwrap()
        );

        for invalid in [
            AV1_SEQUENCE,
            &[0x12, 0, 0x30, 1, 0x10], // omitted size flag
            &[0x32, 3, 0x10],          // size exceeds remaining bytes
            &[0x32, 0xff, 0xff, 0xff, 0xff, 0x10, 0x00], // size exceeds u32
            &[0x32, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00], // too many LEB bytes
            &[0x1a, 1, 0x10],          // frame header needs tile group
            &[0x32, 0],                // missing frame header
            &[0xb2, 1, 0x10],          // forbidden header bit
            &[0x36, 0x01, 1, 0x10],    // extension reserved bit
            &[0x0a, 1, 0x18, 0x32, 1, 0x10], // reduced still picture header
            &[0x32, 2, 0x10, 0, 0x32, 2, 0x30, 0], // two pictures
            &[0x32, 2, 0x10, 0, 0x12, 0], // delimiter after the picture
        ] {
            assert!(av1_random_access(invalid).is_err(), "{invalid:x?}");
        }
    }

    #[test]
    fn av1_frame_header_signals_independence_and_exact_payload_tail() {
        let key = [0x84; 16];
        let mut sender = Packetizer::with_codec(&key, 1024, 20, 1, Codec::Av1).unwrap();
        let receiver = VideoCipher::new(&key).unwrap();
        let access_unit = [AV1_SEQUENCE, &[0x32, 0xdc, 0x0b, 0x10]].concat();
        let mut access_unit = access_unit;
        access_unit.resize(AV1_SEQUENCE.len() + 3 + 1500, 0xa5);
        let mut packets = sender.packetize(&access_unit, 0).unwrap();
        assert_eq!(packets.len(), 3);
        assert!(receiver.open(&mut packets[0]));
        assert!(receiver.open(&mut packets[1]));
        let header = &packets[0][64..72];
        let capacity = 1024 - 16;
        let tail = u16::from_le_bytes([header[4], header[5]]) as usize;
        assert_eq!(header[3], 2);
        assert_eq!(tail, access_unit.len() + 8 - capacity);
        let actual = [&packets[0][72..64 + capacity], &packets[1][64..64 + tail]].concat();
        assert_eq!(actual, access_unit);

        let mut packet = sender
            .packetize(&[0x32, 2, 0x30, 0], 3000)
            .unwrap()
            .remove(0);
        assert!(receiver.open(&mut packet));
        assert_eq!(packet[67], 1);
    }

    #[test]
    fn hevc_vps_marks_the_frame_as_random_access() {
        let key = [0x84; 16];
        let mut packetizer = Packetizer::with_codec(&key, 1024, 0, 0, Codec::Hevc).unwrap();
        let receiver = VideoCipher::new(&key).unwrap();
        let access_unit = [0, 0, 0, 1, 0x40, 1, 0x12, 0, 0, 0, 1, 0x26, 1, 0x32];
        let mut packet = packetizer.packetize(&access_unit, 0).unwrap().remove(0);
        assert!(receiver.open(&mut packet));
        assert_eq!(packet[67], 2);

        let predicted = [0, 0, 0, 1, 0x02, 1, 0x42];
        let mut packet = packetizer.packetize(&predicted, 3000).unwrap().remove(0);
        assert!(receiver.open(&mut packet));
        assert_eq!(packet[67], 1);
    }

    #[test]
    fn encrypted_shards_reconstruct_a_capture_access_unit() {
        let mut access_unit = vec![
            0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xAB, 0, 0, 0, 1, 0x65,
        ];
        access_unit.extend_from_slice(&[0x55; 2400]);
        let key = [0x42; 16];
        let mut sender = Packetizer::new(&key, 1024, 20, 1).unwrap();
        let mut packets = sender.packetize(&access_unit, 9000).unwrap();
        assert_eq!(packets.len(), 4);

        let receiver = VideoCipher::new(&key).unwrap();
        for (sequence, packet) in packets.iter_mut().enumerate() {
            assert!(receiver.open(packet));
            assert_eq!(&packet[34..36], &(sequence as u16).to_be_bytes());
            assert_eq!(&packet[36..40], &9000u32.to_be_bytes());
        }
        assert_eq!(packets[0][67], 2, "the receiver sees an IDR frame");
        assert_eq!(packets[0][56], 5, "first packet starts the frame");
        assert_eq!(packets[2][56], 3, "third packet ends the frame");
        // Drop the middle encrypted datagram and recover its payload from the
        // other two source shards and the repair shard. Final RTP fields are
        // outside this payload range and do not participate in its recovery.
        packets[1][64..].fill(0);
        let buffers: Vec<_> = packets
            .iter_mut()
            .map(|packet| packet[64..].as_mut_ptr())
            .collect();
        let marks = [0, 1, 0, 0];
        // All four buffer pointers cover separate equal 1008-byte slices.
        assert_eq!(
            unsafe {
                crate::recovery::pl_video_recover(buffers.as_ptr(), marks.as_ptr(), 3, 1, 1008)
            },
            1
        );
        let payload: Vec<u8> = packets[..3]
            .iter()
            .flat_map(|packet| packet[64..].iter().copied())
            .collect();
        assert_eq!(&payload[8..access_unit.len() + 8], access_unit);

        let later = [0, 0, 0, 1, 0x41, 0x42];
        let mut packet = sender.packetize(&later, 18000).unwrap().remove(0);
        assert!(receiver.open(&mut packet));
        assert_eq!(&packet[34..36], &4u16.to_be_bytes());
        assert_eq!(&packet[52..56], &2u32.to_le_bytes());
        assert_eq!(packet[67], 1, "the second access unit is an interframe");
    }
}
