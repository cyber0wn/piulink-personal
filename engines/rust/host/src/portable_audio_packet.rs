use crate::{audio_sender, media_crypto, recovery::pl_audio_encode};
use anyhow::{ensure, Result};
use zeroize::Zeroizing;

pub(crate) const DATAGRAM_BYTES: usize = 1400;
pub(crate) const RTP_BYTES: usize = 12;
pub(crate) const REPAIR_BYTES: usize = 24;
pub(crate) const CIPHER_BYTES: usize = (DATAGRAM_BYTES - REPAIR_BYTES) / 16 * 16;

pub(crate) struct Packetizer {
    key: Zeroizing<[u8; 16]>,
    key_id: u32,
    pub(crate) milliseconds: u32,
    pub(crate) opus_bytes: usize,
    sequence: u16,
    timestamp: u32,
    shards: [[u8; CIPHER_BYTES]; 6],
}

impl Packetizer {
    pub(crate) fn new(key: [u8; 16], key_id: u32, milliseconds: u32, bitrate: u32) -> Result<Self> {
        ensure!(
            matches!(milliseconds, 5 | 10 | 20 | 40 | 60),
            "unsupported Opus packet duration"
        );
        let opus_bytes = (bitrate / 8_000 * milliseconds) as usize;
        ensure!(
            opus_bytes < CIPHER_BYTES,
            "Opus packet exceeds the audio datagram size"
        );
        Ok(Self {
            key: Zeroizing::new(key),
            key_id,
            milliseconds,
            opus_bytes,
            sequence: 0,
            timestamp: 0,
            shards: [[0; CIPHER_BYTES]; 6],
        })
    }

    pub(crate) fn packetize(&mut self, opus: &[u8]) -> Result<Vec<Vec<u8>>> {
        ensure!(opus.len() == self.opus_bytes, "unexpected Opus packet size");
        let sequence = self.sequence;
        let timestamp = self.timestamp;
        let mut iv = [0; 16];
        audio_sender::pl_audio_iv(&mut iv, self.key_id, sequence);
        let shard = &mut self.shards[usize::from(sequence % 4)];
        // These valid and nonoverlapping buffers are fully owned by this worker.
        let length = unsafe {
            media_crypto::pl_opus_crypt(
                self.key.as_ptr(),
                self.key.len(),
                iv.as_ptr(),
                true,
                opus.as_ptr(),
                opus.len(),
                shard.as_mut_ptr(),
                shard.len(),
            )
        };
        ensure!(length > 0, "Opus packet encryption failed");
        let length = length as usize;
        let mut header = [0; RTP_BYTES];
        let repair = audio_sender::pl_audio_data(
            &mut header,
            &mut self.sequence,
            &mut self.timestamp,
            self.milliseconds,
        );
        let mut data = Vec::with_capacity(RTP_BYTES + length);
        data.extend_from_slice(&header);
        data.extend_from_slice(&shard[..length]);
        let mut packets = vec![data];
        if repair {
            let pointers = self.shards.each_mut().map(|shard| shard.as_mut_ptr());
            // All six distinct shards contain at least length bytes.
            ensure!(
                unsafe { pl_audio_encode(pointers.as_ptr(), length as u32) } == 0,
                "audio FEC failed"
            );
            for index in 0..2 {
                let mut header = [0; REPAIR_BYTES];
                audio_sender::pl_audio_parity(
                    &mut header,
                    sequence,
                    timestamp,
                    self.milliseconds,
                    index,
                );
                let mut packet = Vec::with_capacity(REPAIR_BYTES + length);
                packet.extend_from_slice(&header);
                packet.extend_from_slice(&self.shards[4 + usize::from(index)][..length]);
                packets.push(packet);
            }
        }
        Ok(packets)
    }
}
