//! Session-owned Opus audio over the encrypted GameStream wire.
use crate::{media_udp::Endpoint, portable_audio_packet::Packetizer};
#[cfg(test)]
use crate::{audio_sender, media_crypto, portable_audio_packet::{CIPHER_BYTES, DATAGRAM_BYTES, REPAIR_BYTES, RTP_BYTES}};
use anyhow::{ensure, Context, Result};
use std::{
    borrow::Cow,
    io::{self, BufReader, Read},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod headless_tone;
mod opus;

const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct Audio {
    cancelled: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

pub(crate) enum AudioInput {
    SystemCapture(PathBuf),
    HeadlessTone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Layout {
    Stereo,
    Surround51,
    Surround71,
}

impl Layout {
    pub(crate) fn channels(self) -> usize {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }

    fn streams(self) -> (i32, i32) {
        match self {
            Self::Stereo => (1, 1),
            Self::Surround51 => (4, 2),
            Self::Surround71 => (5, 3),
        }
    }

    fn bitrate(self) -> u32 {
        // Whole bytes per millisecond keep the encrypted FEC shards uniform.
        match self {
            Self::Stereo => 128_000,
            Self::Surround51 => 256_000,
            Self::Surround71 => 448_000,
        }
    }

    pub(crate) fn negotiate(channels: i64, mask: i64, supported: usize) -> Option<Self> {
        match (channels, mask) {
            (2, _) => Some(Self::Stereo),
            (6, 0x003f) if supported >= 6 => Some(Self::Surround51),
            (8, 0x063f) if supported >= 8 => Some(Self::Surround71),
            _ => None,
        }
    }

    pub(crate) fn describe(supported: usize, sdp: &mut String) {
        // The normal-quality Moonlight decoder moves the last mapping to its LFE slot.
        if supported >= 6 {
            sdp.push_str("a=fmtp:97 surround-params=642012453\n");
        }
        if supported >= 8 {
            sdp.push_str("a=fmtp:97 surround-params=85301245673\n");
        }
    }
}

fn opus_library() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("libPiuLinkOpus.dylib");
    path.is_file().then_some(path)
}

pub(crate) fn supported_channels(capture: &Path, headless: bool) -> usize {
    if opus_library().is_none() {
        return 2;
    }
    if headless {
        return 8;
    }
    let Ok(mut child) = Command::new(capture.with_file_name("PiuLinkAudioCapture"))
        .arg("--surround-capabilities")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return 2;
    };
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return child
                    .wait_with_output()
                    .ok()
                    .and_then(|output| {
                        std::str::from_utf8(&output.stdout)
                            .ok()?
                            .trim()
                            .parse()
                            .ok()
                    })
                    .filter(|value| matches!(value, 6 | 8))
                    .unwrap_or(2)
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    2
}

impl Audio {
    pub(crate) fn start(
        input: AudioInput,
        endpoint: Endpoint,
        key: [u8; 16],
        key_id: u32,
        packet_ms: u32,
        layout: Layout,
        stop: Arc<AtomicBool>,
    ) -> Result<Self> {
        if let AudioInput::SystemCapture(helper) = &input {
            ensure!(
                helper.is_file(),
                "macOS system audio capture helper is missing"
            );
        }
        let mut packetizer = Packetizer::new(key, key_id, packet_ms, layout.bitrate())?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let running = cancelled.clone();
        let worker = thread::Builder::new()
            .name("piulink-macos-audio".into())
            .spawn(move || {
                let active = || !running.load(Ordering::Acquire) && !stop.load(Ordering::Acquire);
                let result = (|| {
                    let deadline = Instant::now() + ENDPOINT_TIMEOUT;
                    while active() {
                        if let Some(target) = endpoint.wait(Duration::from_millis(40))? {
                            return transmit(
                                input,
                                &endpoint,
                                target,
                                &mut packetizer,
                                layout,
                                &active,
                            );
                        }
                        ensure!(Instant::now() < deadline, "no authenticated audio endpoint");
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    eprintln!("Stream audio stopped: {error:#}");
                }
            })?;
        Ok(Self {
            cancelled,
            worker: Some(worker),
        })
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn transmit(
    input: AudioInput,
    endpoint: &Endpoint,
    target: SocketAddr,
    packetizer: &mut Packetizer,
    layout: Layout,
    active: &impl Fn() -> bool,
) -> Result<()> {
    let mut source = if layout == Layout::Stereo {
        match input {
            AudioInput::SystemCapture(helper) => Source::Capture(Capture::start(
                &helper,
                ["--packet-ms", &packetizer.milliseconds.to_string()],
                packetizer.opus_bytes,
                true,
            )?),
            AudioInput::HeadlessTone => Source::Tone(headless_tone::Tone::new(
                packetizer.milliseconds,
                packetizer.opus_bytes,
            )?),
        }
    } else {
        let path = opus_library().context("packaged libopus is missing")?;
        let encoder = opus::Encoder::open(
            &path,
            layout,
            packetizer.milliseconds,
            packetizer.opus_bytes,
        )?;
        let samples = packetizer.milliseconds as usize * 48 * layout.channels();
        let capture = match input {
            AudioInput::SystemCapture(helper) => Some(Capture::start(
                &helper,
                ["--surround-pcm", &layout.channels().to_string()],
                samples * 4,
                false,
            )?),
            AudioInput::HeadlessTone => None,
        };
        Source::Surround {
            capture,
            encoder,
            pcm: vec![0.0; samples],
            layout,
            phase: 0,
        }
    };
    let period = Duration::from_millis(u64::from(packetizer.milliseconds));
    let mut next = Instant::now();
    while active() {
        let Some(packet) = source.packet()? else {
            continue;
        };
        while active() {
            let delay = next.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                break;
            }
            thread::park_timeout(delay);
        }
        if !active() {
            break;
        }
        for datagram in packetizer.packetize(&packet)? {
            match endpoint.socket().send_to(&datagram, target) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
        let now = Instant::now();
        next += period;
        if next <= now {
            next = now + period;
        }
    }
    Ok(())
}

enum Source {
    Capture(Capture),
    Tone(headless_tone::Tone),
    Surround {
        capture: Option<Capture>,
        encoder: opus::Encoder,
        pcm: Vec<f32>,
        layout: Layout,
        phase: u32,
    },
}

impl Source {
    fn packet(&mut self) -> Result<Option<Cow<'_, [u8]>>> {
        match self {
            Self::Capture(capture) => capture.packet().map(|packet| packet.map(Cow::Owned)),
            Self::Tone(tone) => Ok(Some(Cow::Borrowed(tone.packet()))),
            Self::Surround {
                capture,
                encoder,
                pcm,
                layout,
                phase,
            } => {
                if let Some(capture) = capture {
                    let Some(bytes) = capture.packet()? else {
                        return Ok(None);
                    };
                    for (sample, value) in pcm.iter_mut().zip(bytes.chunks_exact(4)) {
                        *sample = f32::from_le_bytes(value.try_into().unwrap());
                        if !sample.is_finite() {
                            *sample = 0.0;
                        }
                    }
                } else {
                    headless_tone::surround_pcm(pcm, layout.channels(), phase);
                }
                Ok(Some(Cow::Borrowed(encoder.encode(pcm)?)))
            }
        }
    }
}

struct Capture {
    child: Child,
    frames: Option<mpsc::Receiver<Result<Vec<u8>>>>,
    reader: Option<JoinHandle<()>>,
}

impl Capture {
    fn start(helper: &Path, arguments: [&str; 2], bytes: usize, framed: bool) -> Result<Self> {
        let mut child = Command::new(helper)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("launch system audio capture")?;
        let stdout = child.stdout.take().expect("piped audio stdout");
        let (sender, frames) = mpsc::sync_channel(16);
        let reader = thread::Builder::new()
            .name("piulink-macos-opus".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                loop {
                    let packet = if framed {
                        read_packet(&mut stdout, bytes)
                    } else {
                        let mut data = vec![0; bytes];
                        stdout
                            .read_exact(&mut data)
                            .context("read multichannel PCM")
                            .map(|()| data)
                    };
                    let failed = packet.is_err();
                    if sender.send(packet).is_err() || failed {
                        break;
                    }
                }
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        };
        Ok(Self {
            child,
            frames: Some(frames),
            reader: Some(reader),
        })
    }

    fn packet(&mut self) -> Result<Option<Vec<u8>>> {
        match self
            .frames
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_millis(40))
        {
            Ok(packet) => packet.map(Some),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = self.child.try_wait()?;
                anyhow::bail!(
                    "audio capture ended{}",
                    status
                        .map(|status| format!(" with {status}"))
                        .unwrap_or_default()
                );
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Close both sides before joining, whether capture waits for the next
        // PCM buffer or its reader is blocked by a full queue.
        drop(self.frames.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_packet(input: &mut impl Read, bytes: usize) -> Result<Vec<u8>> {
    let mut prefix = [0; 4];
    input
        .read_exact(&mut prefix)
        .context("read Opus packet length")?;
    ensure!(
        u32::from_be_bytes(prefix) as usize == bytes,
        "unexpected Opus packet size"
    );
    let mut packet = vec![0; bytes];
    input.read_exact(&mut packet).context("read Opus packet")?;
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_requires_the_advertised_speaker_mask_and_equal_size_fec_shards() {
        let mut sdp = String::new();
        Layout::describe(2, &mut sdp);
        assert!(sdp.is_empty());
        Layout::describe(8, &mut sdp);
        assert_eq!(sdp, "a=fmtp:97 surround-params=642012453\na=fmtp:97 surround-params=85301245673\n");
        assert_eq!(Layout::negotiate(8, 0x3f, 8), None);
        assert_eq!(Layout::negotiate(8, 0x63f, 6), None);
        assert_eq!(Layout::negotiate(6, 0x3f, 8), Some(Layout::Surround51));
        let surround = Packetizer::new([0; 16], 1, 20, Layout::Surround71.bitrate()).unwrap();
        assert_eq!(surround.opus_bytes, 1120);
        assert!(surround.opus_bytes < CIPHER_BYTES);
    }

    #[test]
    fn headless_tone_uses_the_same_authenticated_udp_audio_path() -> Result<()> {
        use crate::media_udp::MediaUdp;
        use std::net::UdpSocket;

        let bind: SocketAddr = "127.0.0.1:0".parse()?;
        let receiver = UdpSocket::bind(bind)?;
        receiver.set_read_timeout(Some(Duration::from_secs(2)))?;
        let cookie = b"audio-fixture-01";
        let endpoint = MediaUdp::default().subscribe(bind, bind.into(), *cookie, false)?;
        let host = endpoint.socket().local_addr()?;
        let key = [7; 16];
        let key_id = 13;
        let duration = 5;
        let _audio = Audio::start(
            AudioInput::HeadlessTone,
            endpoint,
            key,
            key_id,
            duration,
            Layout::Stereo,
            Arc::new(AtomicBool::new(false)),
        )?;
        let mut ping = [0; 20];
        ping[..cookie.len()].copy_from_slice(cookie);
        receiver.send_to(&ping, host)?;
        let mut fixture = headless_tone::Tone::new(duration, 80)?;
        let mut buffer = [0; DATAGRAM_BYTES];
        for sequence in 0..4u16 {
            let (size, from) = receiver.recv_from(&mut buffer)?;
            assert_eq!(from, host);
            assert_eq!(&buffer[..2], &[0x80, 97]);
            assert_eq!(&buffer[2..4], &sequence.to_be_bytes());
            assert_eq!(
                &buffer[4..8],
                &(u32::from(sequence) * duration).to_be_bytes()
            );
            let encrypted = &buffer[RTP_BYTES..size];
            let mut iv = [0; 16];
            audio_sender::pl_audio_iv(&mut iv, key_id, sequence);
            let mut clear = [0; CIPHER_BYTES];
            let bytes = unsafe {
                media_crypto::pl_opus_crypt(
                    key.as_ptr(),
                    key.len(),
                    iv.as_ptr(),
                    false,
                    encrypted.as_ptr(),
                    encrypted.len(),
                    clear.as_mut_ptr(),
                    clear.len(),
                )
            };
            assert_eq!(bytes, 80);
            assert_eq!(&clear[..bytes as usize], fixture.packet());
        }
        for repair in 0..2 {
            let (size, from) = receiver.recv_from(&mut buffer)?;
            assert_eq!(from, host);
            assert_eq!(&buffer[..2], &[0x80, 127]);
            assert_eq!(&buffer[12..16], &[repair, 97, 0, 0]);
            assert_eq!(size, REPAIR_BYTES + 96);
        }
        Ok(())
    }

    #[test]
    fn encrypted_opus_data_and_repair_use_matching_shard_sizes() {
        let key = [8; 16];
        let mut packetizer = Packetizer::new(key, 99, 5, Layout::Stereo.bitrate()).unwrap();
        for sequence in 0..4u16 {
            let opus = vec![sequence as u8; 80];
            let datagrams = packetizer.packetize(&opus).unwrap();
            assert_eq!(datagrams.len(), if sequence == 3 { 3 } else { 1 });
            let encrypted = &datagrams[0][RTP_BYTES..];
            let mut iv = [0; 16];
            audio_sender::pl_audio_iv(&mut iv, 99, sequence);
            let mut clear = [0; CIPHER_BYTES];
            let bytes = unsafe {
                media_crypto::pl_opus_crypt(
                    key.as_ptr(),
                    key.len(),
                    iv.as_ptr(),
                    false,
                    encrypted.as_ptr(),
                    encrypted.len(),
                    clear.as_mut_ptr(),
                    clear.len(),
                )
            };
            assert_eq!(&clear[..bytes as usize], opus);
            assert_eq!(&datagrams[0][..4], &[128, 97, 0, sequence as u8]);
            for (index, repair) in datagrams[1..].iter().enumerate() {
                assert_eq!(repair.len(), REPAIR_BYTES + encrypted.len());
                assert_eq!(&repair[12..16], &[index as u8, 97, 0, 0]);
            }
        }
    }

    #[test]
    fn framed_opus_reader_rejects_bad_lengths_and_short_payloads() {
        assert_eq!(read_packet(&mut &b"\0\0\0\x02ab"[..], 2).unwrap(), b"ab");
        assert!(read_packet(&mut &b"\0\0\0\x03ab"[..], 2).is_err());
        assert!(read_packet(&mut &b"\0\0\0\x02a"[..], 2).is_err());
    }
}
