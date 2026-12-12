use crate::{audio_sender, media_crypto, recovery};
use opus_decoder::OpusMultistreamDecoder;
use std::{array, io, ptr};
use windows::{
    core::GUID,
    Win32::{
        Media::Audio::*,
        System::Com::{CoCreateInstance, CLSCTX_ALL},
    },
};
use zeroize::Zeroizing;

const RATE: u32 = 48000;
const MAX_PACKET: usize = 2048;
const SOURCE: usize = 4;
const REPAIRS: usize = 2;
const IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

pub(crate) struct Audio {
    pending: Option<Block>,
    codec: OpusMultistreamDecoder,
    output: Option<Output>,
    next_output_attempt: std::time::Instant,
    key: Option<(Zeroizing<[u8; 16]>, u32)>,
    samples: Vec<f32>,
    channels: usize,
    started: bool,
}

impl Audio {
    pub(crate) fn open(
        channels: u8,
        description: &str,
        key: Option<(&[u8; 16], u32)>,
    ) -> io::Result<Self> {
        let (streams, coupled, mapping) = audio_format(channels, description)?;
        let codec = OpusMultistreamDecoder::new(RATE, usize::from(channels), streams, coupled, &mapping)
            .map_err(io::Error::other)?;
        let channels = usize::from(channels);
        // Headless sessions and machines with no default render device can still display video.
        let output = Output::open(channels as u16).ok();
        Ok(Self {
            next_output_attempt: std::time::Instant::now() + std::time::Duration::from_secs(1),
            pending: None, codec, output, key: key.map(|(key, id)| (Zeroizing::new(*key), id)),
            samples: vec![0.0; 5760 * channels], channels, started: false,
        })
    }

    pub(crate) fn push(&mut self, packet: &[u8], muted: bool) {
        let Some(shard) = Shard::parse(packet) else { return };
        if let Some(frame) = &self.pending {
            let distance = shard.base.wrapping_sub(frame.base);
            if distance >= (1 << 15) { return; }
            if distance != 0 {
                let mut old = self.pending.take().unwrap();
                old.recover();
                self.emit(&mut old, true, muted);
            }
        }
        let frame = self.pending.get_or_insert_with(|| Block::new(shard.base));
        if frame.slots[shard.index].is_none() {
            frame.slots[shard.index] = Some(shard.bytes.to_owned());
        }
        let mut current = self.pending.take().unwrap();
        current.recover();
        self.emit(&mut current, false, muted);
        self.pending = Some(current);
    }

    fn emit(&mut self, block: &mut Block, allow_plc: bool, muted: bool) {
        while block.next < SOURCE {
            let index = block.next;
            let packet = block.slots[index].as_deref();
            if packet.is_none() && !allow_plc { break; }
            block.next += 1;
            let seq = block.base.wrapping_add(index as u16);
            let mut clear_buffer = [0; MAX_PACKET];
            let clear = match (packet, &self.key) {
                (Some(encrypted), Some((key, id))) => {
                    let mut iv = [0; 16];
                    audio_sender::pl_audio_iv(&mut iv, *id, seq);
                    let decrypted = unsafe { media_crypto::pl_opus_crypt(
                        key.as_ptr(), key.len(), iv.as_ptr(), false, encrypted.as_ptr(),
                        encrypted.len(), clear_buffer.as_mut_ptr(), clear_buffer.len(),
                    ) };
                    if decrypted > 0 { &clear_buffer[..decrypted as usize] } else { &[] }
                }
                (Some(clear), None) => clear,
                _ => &[],
            };
            if clear.is_empty() && !self.started { continue; }
            let Ok(frames) = self.codec.decode_float(clear, &mut self.samples, false) else { continue };
            self.started |= !clear.is_empty();
            if muted { continue; }
            if self.output.is_none() && std::time::Instant::now() >= self.next_output_attempt {
                self.output = Output::open(self.channels as u16).ok();
                self.next_output_attempt = std::time::Instant::now() + std::time::Duration::from_secs(1);
            }
            if let Some(output) = &self.output {
                if output.write(&self.samples[..frames * self.channels]).is_err() {
                    self.output = None;
                }
            }
        }
    }
}

fn audio_format(channels: u8, description: &str) -> io::Result<(usize, usize, Vec<u8>)> {
    if channels == 2 { return Ok((1, 1, vec![0, 1])); }
    if !matches!(channels, 6 | 8) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid channel count"));
    }
    let prefix = format!("a=fmtp:97 surround-params={channels}");
    let counts = usize::from(channels);
    let layout = description.lines().filter_map(|line| line.strip_prefix(&prefix))
        .find_map(|text| {
            let bytes = text.as_bytes().get(..counts + 2)?;
            if !bytes.iter().all(u8::is_ascii_digit) { return None; }
            let streams = usize::from(bytes[0] - b'0');
            let coupled = usize::from(bytes[1] - b'0');
            let mut mapping: Vec<u8> = bytes[2..].iter().map(|byte| byte - b'0').collect();
            if streams == 0 || coupled > streams || streams + coupled != counts
                || mapping.iter().any(|&channel| usize::from(channel) >= counts)
            { return None; }
            // The GameStream SDP uses LFE last, while the Windows speaker mask uses slot 3.
            mapping[3..].rotate_right(1);
            Some((streams, coupled, mapping))
        });
    layout.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Host did not publish the requested Opus layout"))
}

struct Shard<'a> { base: u16, index: usize, bytes: &'a [u8] }

impl<'a> Shard<'a> {
    fn parse(packet: &'a [u8]) -> Option<Self> {
        if packet.len() <= 12 || packet.len() > MAX_PACKET || packet[0] != 0x80 { return None; }
        match packet[1] & 0x7f {
            97 => {
                let sequence = u16::from_be_bytes(packet[2..4].try_into().ok()?);
                Some(Self { base: sequence & !3, index: usize::from(sequence % 4), bytes: &packet[12..] })
            }
            127 if packet.len() > 24 && packet[12] < 2 && packet[13] == 97 => {
                let base = u16::from_be_bytes(packet[14..16].try_into().ok()?);
                (base % 4 == 0).then_some(Self { base, index: SOURCE + usize::from(packet[12]), bytes: &packet[24..] })
            }
            _ => None,
        }
    }
}

struct Block { base: u16, next: usize, slots: [Option<Vec<u8>>; SOURCE + REPAIRS] }

impl Block {
    fn new(base: u16) -> Self { Self { base, next: 0, slots: array::from_fn(|_| None) } }

    fn recover(&mut self) {
        if self.next >= SOURCE || self.slots[..SOURCE].iter().all(Option::is_some)
            || self.slots.iter().flatten().count() < SOURCE
        { return; }
        let Some(sample) = self.slots.iter().flatten().next() else { return };
        let size = sample.len();
        if self.slots.iter().flatten().any(|slot| slot.len() != size) { return; }
        let marks = self.slots.each_ref().map(|slot| u8::from(slot.is_none()));
        let mut storage = self.slots.each_ref().map(|slot| slot.clone().unwrap_or_else(|| vec![0; size]));
        let pointers = storage.each_mut().map(Vec::as_mut_ptr);
        // All six buffers are distinct and at least size bytes long.
        if unsafe { recovery::pl_audio_recover(pointers.as_ptr(), marks.as_ptr(), size as u32) } < 0 { return; }
        for (slot, recovered) in self.slots[..SOURCE].iter_mut().zip(storage) {
            if slot.is_none() { *slot = Some(recovered); }
        }
    }
}

struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    capacity: u32,
    channels: u16,
}

impl Output {
    fn open(channels: u16) -> windows::core::Result<Self> {
        let mask = match channels { 6 => 0x3f, 8 => 0x63f, _ => 3 };
        let block_align = channels * 4;
        let format = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: 0xfffe, nChannels: channels, nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * u32::from(block_align),
                nBlockAlign: block_align, wBitsPerSample: 32, cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: mask,
            SubFormat: IEEE_FLOAT,
        };
        // The playback thread has already initialized COM for Media Foundation.
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoint = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                300_000, 0, ptr::addr_of!(format.Format), None)?;
            let capacity = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            Ok(Self { client, render, capacity, channels })
        }
    }

    fn write(&self, pcm: &[f32]) -> windows::core::Result<()> {
        let channels = usize::from(self.channels);
        unsafe {
            let frames = ((pcm.len() / channels) as u32)
                .min(self.capacity.saturating_sub(self.client.GetCurrentPadding()?));
            if frames == 0 { return Ok(()); }
            let output = self.render.GetBuffer(frames)?;
            ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), output, frames as usize * channels * std::mem::size_of::<f32>());
            self.render.ReleaseBuffer(frames, 0)
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe { let _ = self.client.Stop(); }
    }
}
