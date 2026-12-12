use crate::{
    recovery::pl_video_encode,
    video_cipher::VideoCipher,
    video_sender::{pl_video_shard, pl_video_source},
};
use std::io;

const CRYPTO_HEADER_SIZE: usize = 32;
const PACKET_HEADER_SIZE: usize = 32;
const PAYLOAD_START: usize = CRYPTO_HEADER_SIZE + PACKET_HEADER_SIZE;

/// One GameStream frame block. The caller chooses the layout and packet pace.
pub struct Block {
    pub sequence: u32,
    pub timestamp: u32,
    pub frame: u32,
    pub index: u8,
    pub last_index: u8,
    pub source_count: u32,
    pub repair_count: u32,
    pub repair_percent: u32,
    pub payload_capacity: usize,
    pub payload_offset: usize,
}

impl Block {
    /// Produces source and repair packets in wire order, ready for UDP.
    pub fn encode(
        &self,
        frame_header: &[u8; 8],
        access_unit: &[u8],
        cipher: &mut VideoCipher,
    ) -> io::Result<Vec<Vec<u8>>> {
        let sources = self.source_count as usize;
        let capacity = self.payload_capacity;
        let last_payload_offset = sources
            .checked_sub(1)
            .and_then(|last| last.checked_mul(capacity))
            .and_then(|offset| offset.checked_add(self.payload_offset));
        if !(1..=1023).contains(&self.source_count)
            || self.repair_count > 255_u32.saturating_sub(self.source_count)
            || self.repair_percent > 255
            || self.index > self.last_index
            || self.last_index > 3
            || !(1..=u16::MAX as usize - PAYLOAD_START - 8).contains(&capacity)
            || last_payload_offset
                .is_none_or(|offset| offset >= frame_header.len() + access_unit.len())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid video block layout",
            ));
        }

        let count = self.source_count;
        let parity = self.repair_count;
        let mut shards = vec![vec![0; PAYLOAD_START + capacity]; (count + parity) as usize];
        for (index, packet) in shards[..sources].iter_mut().enumerate() {
            let (header, payload) = packet[CRYPTO_HEADER_SIZE..].split_at_mut(PACKET_HEADER_SIZE);
            pl_video_source(
                header.try_into().unwrap(),
                self.sequence,
                index as u32,
                count,
                self.frame,
                self.index,
                self.last_index,
            );
            copy_video_payload(
                payload,
                self.payload_offset + index * capacity,
                frame_header,
                access_unit,
            );
        }
        if parity != 0 {
            let buffers: Vec<_> = shards
                .iter_mut()
                .map(|packet| packet[CRYPTO_HEADER_SIZE..].as_mut_ptr())
                .collect();
            // Each pointer covers its own initialized packet header and payload.
            let status = unsafe {
                pl_video_encode(
                    buffers.as_ptr(),
                    count,
                    parity,
                    (PACKET_HEADER_SIZE + capacity) as u32,
                )
            };
            if status != 0 {
                return Err(io::Error::other("encoding video repair shards"));
            }
        }
        for (index, packet) in shards.iter_mut().enumerate() {
            let (prefix, body) = packet.split_at_mut(CRYPTO_HEADER_SIZE);
            pl_video_shard(
                (&mut body[..PACKET_HEADER_SIZE]).try_into().unwrap(),
                self.sequence,
                index as u32,
                self.timestamp,
                self.frame,
                count,
                self.repair_percent,
                self.index,
                self.last_index,
            );
            if !cipher.seal(self.frame, prefix.try_into().unwrap(), body) {
                return Err(io::Error::other("video seal failed"));
            }
        }
        Ok(shards)
    }
}

fn copy_video_payload(destination: &mut [u8], offset: usize, header: &[u8; 8], au: &[u8]) {
    // The short header and the access unit form one logical byte stream.
    let header_tail = header.get(offset..).unwrap_or_default();
    let header_len = header_tail.len().min(destination.len());
    let (prefix, payload) = destination.split_at_mut(header_len);
    prefix.copy_from_slice(&header_tail[..header_len]);

    let start = (offset + header_len).saturating_sub(header.len());
    let end = (start + payload.len()).min(au.len());
    payload[..end - start].copy_from_slice(&au[start..end]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_payload_matches_contiguous_frame_at_shard_boundaries() {
        let header = [1, 2, 3, 4, 5, 6, 7, 8];
        let access_unit = [9, 10, 11, 12, 13, 14, 15, 16, 17];
        for au_len in 0..=access_unit.len() {
            let au = &access_unit[..au_len];
            let frame = [&header[..], au].concat();
            for capacity in 1..=frame.len() + 1 {
                for (index, expected) in frame.chunks(capacity).enumerate() {
                    let mut shard = vec![0; capacity];
                    copy_video_payload(&mut shard, index * capacity, &header, au);
                    assert_eq!(&shard[..expected.len()], expected);
                    assert!(shard[expected.len()..].iter().all(|&byte| byte == 0));
                }
            }
        }
    }
}
