use std::{array, io};

use opus_decoder::OpusMultistreamDecoder;
use piulink_wire::{audio_sender, media_crypto, recovery};
use zeroize::Zeroizing;

use crate::rtsp::NegotiatedOpus;

const MAX_PACKET: usize = 2048;
const SOURCE: usize = 4;
const REPAIRS: usize = 2;

pub struct AudioReceiver {
    pending: Option<Block>,
    codec: OpusMultistreamDecoder,
    key: Option<(Zeroizing<[u8; 16]>, u32)>,
    pcm_buf: Vec<i16>,
    channels: usize,
    started: bool,
}

impl AudioReceiver {
    pub fn open(opus: &NegotiatedOpus, key: Option<(&[u8; 16], u32)>) -> io::Result<Self> {
        let codec = OpusMultistreamDecoder::new(
            opus.sample_rate,
            opus.channels,
            opus.streams,
            opus.coupled,
            &opus.mapping[..opus.channels],
        )
        .map_err(io::Error::other)?;
        Ok(Self {
            pending: None,
            codec,
            key: key.map(|(k, id)| (Zeroizing::new(*k), id)),
            pcm_buf: vec![0i16; 5760 * opus.channels],
            channels: opus.channels,
            started: false,
        })
    }

    pub fn push(&mut self, packet: &[u8], mut on_pcm: impl FnMut(&[i16])) {
        let Some(shard) = Shard::parse(packet) else {
            return;
        };
        if let Some(frame) = &self.pending {
            let distance = shard.base.wrapping_sub(frame.base);
            if distance >= (1 << 15) {
                return;
            }
            if distance != 0 {
                let mut old = self.pending.take().unwrap();
                old.recover();
                self.emit(&mut old, true, &mut on_pcm);
            }
        }
        let frame = self.pending.get_or_insert_with(|| Block::new(shard.base));
        if frame.slots[shard.index].is_none() {
            frame.slots[shard.index] = Some(shard.bytes.to_owned());
        }
        let mut current = self.pending.take().unwrap();
        current.recover();
        self.emit(&mut current, false, &mut on_pcm);
        self.pending = Some(current);
    }

    fn emit(&mut self, block: &mut Block, allow_plc: bool, on_pcm: &mut impl FnMut(&[i16])) {
        while block.next < SOURCE {
            let index = block.next;
            let packet = block.slots[index].as_deref();
            if packet.is_none() && !allow_plc {
                break;
            }
            block.next += 1;
            let seq = block.base.wrapping_add(index as u16);
            let mut clear_buffer = [0u8; MAX_PACKET];
            let clear = match (packet, &self.key) {
                (Some(encrypted), Some((key, id))) => {
                    let mut iv = [0u8; 16];
                    audio_sender::pl_audio_iv(&mut iv, *id, seq);
                    let decrypted = unsafe {
                        media_crypto::pl_opus_crypt(
                            key.as_ptr(),
                            key.len(),
                            iv.as_ptr(),
                            false,
                            encrypted.as_ptr(),
                            encrypted.len(),
                            clear_buffer.as_mut_ptr(),
                            clear_buffer.len(),
                        )
                    };
                    if decrypted > 0 {
                        &clear_buffer[..decrypted as usize]
                    } else {
                        &[]
                    }
                }
                (Some(clear), None) => clear,
                _ => &[],
            };
            if clear.is_empty() && !self.started {
                continue;
            }
            let Ok(frames) = self.codec.decode(clear, &mut self.pcm_buf, false) else {
                continue;
            };
            self.started |= !clear.is_empty();
            if frames > 0 {
                on_pcm(&self.pcm_buf[..frames * self.channels]);
            }
        }
    }
}

struct Shard<'a> {
    base: u16,
    index: usize,
    bytes: &'a [u8],
}

impl<'a> Shard<'a> {
    fn parse(packet: &'a [u8]) -> Option<Self> {
        if packet.len() <= 12 || packet.len() > MAX_PACKET || packet[0] != 0x80 {
            return None;
        }
        match packet[1] & 0x7f {
            97 => {
                let seq = u16::from_be_bytes(packet[2..4].try_into().ok()?);
                Some(Self {
                    base: seq & !3,
                    index: usize::from(seq % 4),
                    bytes: &packet[12..],
                })
            }
            127 if packet.len() > 24 && packet[12] < 2 && packet[13] == 97 => {
                let base = u16::from_be_bytes(packet[14..16].try_into().ok()?);
                (base % 4 == 0).then_some(Self {
                    base,
                    index: SOURCE + usize::from(packet[12]),
                    bytes: &packet[24..],
                })
            }
            _ => None,
        }
    }
}

struct Block {
    base: u16,
    next: usize,
    slots: [Option<Vec<u8>>; SOURCE + REPAIRS],
}

impl Block {
    fn new(base: u16) -> Self {
        Self {
            base,
            next: 0,
            slots: array::from_fn(|_| None),
        }
    }

    fn recover(&mut self) {
        if self.next >= SOURCE
            || self.slots[..SOURCE].iter().all(Option::is_some)
            || self.slots.iter().flatten().count() < SOURCE
        {
            return;
        }
        let Some(sample) = self.slots.iter().flatten().next() else {
            return;
        };
        let size = sample.len();
        if self.slots.iter().flatten().any(|s| s.len() != size) {
            return;
        }
        let marks = self.slots.each_ref().map(|s| u8::from(s.is_none()));
        let mut storage = self
            .slots
            .each_ref()
            .map(|s| s.clone().unwrap_or_else(|| vec![0; size]));
        let ptrs = storage.each_mut().map(Vec::as_mut_ptr);
        if unsafe { recovery::pl_audio_recover(ptrs.as_ptr(), marks.as_ptr(), size as u32) } < 0 {
            return;
        }
        for (slot, recovered) in self.slots[..SOURCE].iter_mut().zip(storage) {
            if slot.is_none() {
                *slot = Some(recovered);
            }
        }
    }
}
