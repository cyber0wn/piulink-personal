use crate::{
    announce, keyboard,
    listener::HostAddress,
    media_udp::{Endpoint, MediaUdp},
    platform::{HostPlatformBackend, InputSink, VideoCaptureRequest, VideoCodec},
    portable_access_unit::AccessUnits,
    portable_audio_packet,
    portable_control::Control,
    portable_host::UdpVideoPacer,
    portable_video::{Codec, Packetizer},
    rtsp_setup_target::SetupChannel,
};
use anyhow::{ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use std::{
    collections::BTreeSet,
    io::{self, Read},
    net::SocketAddr,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

struct Input {
    sink: Box<dyn InputSink>,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
    scroll: i32,
}

impl Drop for Input {
    fn drop(&mut self) {
        for &key in &self.keys {
            self.sink.key_event(key, false);
        }
        for &button in &self.buttons {
            self.sink.mouse_button(false, button);
        }
    }
}

impl Input {
    fn handle(&mut self, body: &[u8]) -> bool {
        if body.len() < 8
            || u32::from_be_bytes(body[..4].try_into().unwrap()) as usize != body.len() - 4
        {
            return false;
        }
        let kind = u32::from_le_bytes(body[4..8].try_into().unwrap());
        let word = |i: usize| i16::from_be_bytes([body[i], body[i + 1]]);
        match (kind, body.len()) {
            (3 | 4, 14) => {
                let mut key = keyboard::Key {
                    code: 0,
                    release: false,
                    flags: 0,
                    modifiers: 0,
                };
                if !keyboard::pl_read_key(body.try_into().unwrap(), &mut key) {
                    return false;
                }
                let code = u16::from(key.code);
                if key.release {
                    self.keys.remove(&code);
                } else {
                    self.keys.insert(code);
                }
                self.sink.key_event(code, !key.release);
            }
            (5, 18) if word(14) > 0 && word(16) > 0 => {
                self.sink
                    .mouse_move_abs(word(8), word(10), word(14), word(16))
            }
            (7, 12) => self.sink.mouse_move_rel(word(8), word(10)),
            (8 | 9, 9) if (1..=5).contains(&body[8]) => {
                if kind == 8 {
                    self.buttons.insert(body[8]);
                } else {
                    self.buttons.remove(&body[8]);
                }
                self.sink.mouse_button(kind == 8, body[8]);
            }
            (10, 14) => {
                self.scroll += i32::from(word(8));
                let clicks = self.scroll / 120;
                self.scroll %= 120;
                if clicks != 0 {
                    self.sink.mouse_scroll(clicks as i16);
                }
            }
            _ => return false,
        }
        true
    }
}

pub(super) struct PortableStream {
    pub(super) stopped: Arc<AtomicBool>,
    client: HostAddress,
    pub(super) key: [u8; 16],
    key_id: u32,
    ping: String,
    token: u32,
    session: String,
    described: bool,
    channels: u8,
    offer: Option<announce::Offer>,
    last_request: Option<u32>,
    next_reply: u32,
    video: Option<Endpoint>,
    audio: Option<Endpoint>,
    control: Control,
    input_sender: mpsc::Sender<Box<dyn InputSink>>,
    started: bool,
    workers: Vec<thread::JoinHandle<()>>,
}

impl PortableStream {
    pub(super) fn new(
        network: &MediaUdp,
        local: SocketAddr,
        peer: SocketAddr,
        base: u16,
        key: [u8; 16],
        key_id: u32,
    ) -> Result<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let local = HostAddress::from(local);
        let client = HostAddress::from(peer);
        let ping = format!("{:016X}", OsRng.next_u64());
        let cookie = ping.as_bytes().try_into()?;
        let token = OsRng.next_u32();
        // Each session advertises these concrete bound endpoints via SETUP.
        let video = network.subscribe(local.with_port(base + 9), client, cookie, false)?;
        let audio = network.subscribe(local.with_port(base + 11), client, cookie, false)?;
        let (input_sender, input_receiver) = mpsc::channel();
        let control = Control::start_with_input(
            local.with_port(base + 10),
            client,
            token,
            key,
            stopped.clone(),
            Default::default(),
            move || {
                let mut input: Option<Input> = None;
                Ok(move |_, packet: &[u8]| {
                    if input.is_none() {
                        input = input_receiver.try_recv().ok().map(|sink| Input {
                            sink,
                            keys: BTreeSet::new(),
                            buttons: BTreeSet::new(),
                            scroll: 0,
                        });
                    }
                    Ok(input.as_mut().is_some_and(|input| input.handle(packet)))
                })
            },
        )?;
        Ok(Self {
            stopped,
            client,
            key,
            key_id,
            ping,
            token,
            session: format!("{:016X}", OsRng.next_u64()),
            described: false,
            channels: 0,
            offer: None,
            last_request: None,
            next_reply: 1,
            video: Some(video),
            audio: Some(audio),
            control,
            input_sender,
            started: false,
            workers: Vec::new(),
        })
    }

    pub(super) fn permits(&self, peer: SocketAddr) -> bool {
        self.client == HostAddress::from(peer) && !self.stopped.load(Ordering::Acquire)
    }

    pub(super) fn request(
        &mut self,
        sequence: u32,
        text: &str,
        platform: &dyn HostPlatformBackend,
    ) -> Result<(u32, String)> {
        ensure!(
            self.last_request.is_none_or(|last| sequence > last),
            "stale RTSP request"
        );
        self.last_request = Some(sequence);
        let reply = self.next_reply;
        self.next_reply = reply.checked_add(1).context("RTSP sequence exhausted")?;
        let (headers, body) = text
            .split_once("\r\n\r\n")
            .context("missing RTSP header terminator")?;
        let mut lines = headers.lines();
        let mut line = lines
            .next()
            .context("missing RTSP method")?
            .split_ascii_whitespace();
        let method = line.next().context("missing RTSP method")?;
        let target = line.next().context("missing RTSP target")?;
        ensure!(
            line.next() == Some("RTSP/1.0") && line.next().is_none(),
            "invalid RTSP request line"
        );
        let mut cseq = None;
        for header in lines {
            let (k, v) = header.split_once(':').context("invalid RTSP header")?;
            if k.eq_ignore_ascii_case("CSeq") {
                cseq = Some(v.trim().parse::<u32>()?);
            }
            if k.eq_ignore_ascii_case("Session") {
                ensure!(
                    v.trim().split(';').next() == Some(&self.session),
                    "wrong RTSP session"
                );
            }
        }
        let cseq = cseq.context("missing RTSP CSeq")?;
        let mut extra = String::new();
        let mut response_body = String::new();
        let status = match method {
            "OPTIONS" => 200,
            "DESCRIBE" => {
                self.described = true;
                response_body.push_str("a=x-ss-general.featureFlags:0\na=x-ss-general.encryptionSupported:7\na=x-ss-general.encryptionRequested:7\nsprop-parameter-sets=AAAAAU\n");
                extra.push_str("Content-Type: application/sdp\r\n");
                200
            }
            "SETUP" if self.described && !self.started => {
                let channel = match SetupChannel::from_target(target.as_bytes()) {
                    Some(SetupChannel::Video) => Some((
                        2,
                        self.video.as_ref().unwrap().socket().local_addr()?.port(),
                        format!("X-SS-Ping-Payload: {}", self.ping),
                    )),
                    Some(SetupChannel::Audio) => Some((
                        1,
                        self.audio.as_ref().unwrap().socket().local_addr()?.port(),
                        format!("X-SS-Ping-Payload: {}", self.ping),
                    )),
                    Some(SetupChannel::Control) => Some((
                        4,
                        self.control.local_addr().port(),
                        format!("X-SS-Connect-Data: {}", self.token),
                    )),
                    None => None,
                };
                if let Some((bit, port, info)) = channel {
                    self.channels |= bit;
                    extra = format!(
                        "Session: {};timeout = 90\r\nTransport: server_port={port}\r\n{info}\r\n",
                        self.session
                    );
                    200
                } else {
                    404
                }
            }
            "ANNOUNCE" if self.channels == 7 && !self.started => {
                self.offer = announce::parse(body.as_bytes()).filter(|o| {
                    let encryption = o.encryption | if o.nv_flags & 0x20 != 0 { 4 } else { 0 };
                    encryption & 7 == 7
                        && o.control == 13
                        && o.hdr == 0
                        && o.chroma == 0
                        && matches!(o.codec, 0 | 1)
                        && o.channels == 2
                        && matches!(o.packet_duration, 5 | 10 | 20)
                        && (256..=1472).contains(&o.packet_size)
                        && (0..=255).contains(&o.fec_min)
                        && (64..=8192).contains(&o.width)
                        && (64..=8192).contains(&o.height)
                        && o.width % 2 == 0
                        && o.height % 2 == 0
                        && (1..=240).contains(&o.fps)
                        && (1..=500_000).contains(&o.bitrate)
                });
                if self.offer.is_some() {
                    200
                } else {
                    461
                }
            }
            "PLAY" if self.offer.is_some() && !self.started => {
                self.started = true;
                if let Err(error) = self.play(platform) {
                    eprintln!("PiuLink media initialization failed: {error:#}");
                    self.stopped.store(true, Ordering::Release);
                    500
                } else {
                    self.control.activate(false);
                    200
                }
            }
            "SETUP" | "ANNOUNCE" | "PLAY" => 455,
            _ => 404,
        };
        extra.push_str(&format!("Content-Length: {}\r\n", response_body.len()));
        let reason = match status {
            200 => "OK",
            404 => "NOT FOUND",
            455 => "METHOD NOT VALID IN THIS STATE",
            461 => "UNSUPPORTED TRANSPORT",
            _ => "INTERNAL SERVER ERROR",
        };
        Ok((
            reply,
            format!("RTSP/1.0 {status} {reason}\r\nCSeq: {cseq}\r\n{extra}\r\n{response_body}"),
        ))
    }

    fn play(&mut self, platform: &dyn HostPlatformBackend) -> Result<()> {
        let offer = self.offer.context("missing ANNOUNCE")?;
        let codec = if offer.codec == 1 {
            VideoCodec::Hevc
        } else {
            VideoCodec::H264
        };
        let mut video = Packetizer::with_codec(
            &self.key,
            offer.packet_size as usize,
            20,
            offer.fec_min as u32,
            if offer.codec == 1 {
                Codec::Hevc
            } else {
                Codec::Avc
            },
        )?;
        let mut audio = portable_audio_packet::Packetizer::new(
            self.key,
            self.key_id,
            offer.packet_duration as u32,
            128_000,
        )?;
        let capture = ChildGuard(platform.spawn_ffmpeg_annexb(&VideoCaptureRequest {
            width: offer.width as u32,
            height: offer.height as u32,
            fps: offer.fps as u32,
            bitrate_kbps: offer.bitrate as u32,
            codec,
            display_id: None,
        })?);
        let ffmpeg = std::env::var_os("PIULINK_FFMPEG").unwrap_or_else(|| "ffmpeg".into());
        let monitor =
            std::env::var("PIULINK_AUDIO_MONITOR").unwrap_or_else(|_| "@DEFAULT_MONITOR@".into());
        let capture_audio = ChildGuard(
            Command::new(ffmpeg)
                .args([
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-f",
                    "pulse",
                    "-i",
                    &monitor,
                    "-map",
                    "0:a:0",
                    "-ar",
                    "48000",
                    "-ac",
                    "2",
                    "-c:a",
                    "libopus",
                    "-application",
                    "lowdelay",
                    "-vbr",
                    "off",
                    "-frame_duration",
                    &offer.packet_duration.to_string(),
                    "-b:a",
                    "128k",
                    "-f",
                    "data",
                    "-flush_packets",
                    "1",
                    "pipe:1",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut pacer = UdpVideoPacer::new();
        let stop = self.stopped.clone();
        let mut frame = 0u64;
        self.workers.push(start_worker(
            "piulink-linux-video",
            capture,
            self.video.take().unwrap(),
            self.stopped.clone(),
            move |pipe| {
                let mut units = AccessUnits::new(pipe, codec);
                move || units.next()
            },
            move |endpoint, peer, bytes| {
                // FFmpeg supplies an AUD delimiter for pipe framing. GameStream's
                // keyframe header is derived from the parameter set after it.
                let start = unsafe {
                    crate::annexb::pl_nal_leading(
                        bytes.as_ptr(),
                        bytes.len() as u32,
                        matches!(codec, VideoCodec::Hevc),
                    )
                };
                let picture = &bytes[start as usize..];
                if picture.is_empty() {
                    return Ok(());
                }
                let timestamp = (frame * 90_000 / offer.fps as u64) as u32;
                frame += 1;
                for packet in video.packetize(picture, timestamp)? {
                    if !pacer
                        .send_packet(&packet, &stop, |data| endpoint.socket().send_to(data, peer))?
                    {
                        break;
                    }
                }
                Ok(())
            },
        )?);
        let opus_bytes = audio.opus_bytes;
        self.workers.push(start_worker(
            "piulink-linux-audio",
            capture_audio,
            self.audio.take().unwrap(),
            self.stopped.clone(),
            move |mut pipe| {
                move || {
                    let mut packet = vec![0; opus_bytes];
                    pipe.read_exact(&mut packet)?;
                    Ok(Some(packet))
                }
            },
            move |endpoint, peer, bytes| {
                for packet in audio.packetize(bytes)? {
                    endpoint.socket().send_to(&packet, peer)?;
                }
                Ok(())
            },
        )?);
        self.input_sender
            .send(platform.open_input_sink([offer.width as u32, offer.height as u32]))
            .map_err(|_| anyhow::anyhow!("control channel closed before PLAY"))?;
        Ok(())
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_worker<F, R, S>(
    name: &str,
    mut child: ChildGuard,
    endpoint: Endpoint,
    stop: Arc<AtomicBool>,
    reader: F,
    mut send: S,
) -> Result<thread::JoinHandle<()>>
where
    F: FnOnce(ChildStdout) -> R + Send + 'static,
    R: FnMut() -> io::Result<Option<Vec<u8>>>,
    S: FnMut(&Endpoint, SocketAddr, &[u8]) -> Result<()> + Send + 'static,
{
    let pipe = child.0.stdout.take().context("missing encoder output")?;
    let worker = thread::Builder::new().name(name.into()).spawn(move || {
        let result = (|| -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(10);
            let peer = loop {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                if let Some(peer) = endpoint.wait(Duration::from_millis(40))? {
                    break peer;
                }
                ensure!(Instant::now() < deadline, "media endpoint timeout");
            };
            let (tx, rx) = mpsc::sync_channel(1);
            let read = thread::Builder::new()
                .name("piulink-encoder-read".into())
                .spawn(move || {
                    let mut next = reader(pipe);
                    while let Ok(Some(packet)) = next() {
                        if tx.send(packet).is_err() {
                            break;
                        }
                    }
                })?;
            let transfer = (|| -> Result<()> {
                while !stop.load(Ordering::Acquire) {
                    match rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(bytes) => send(&endpoint, peer, &bytes)?,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            anyhow::bail!("encoder output closed")
                        }
                    }
                }
                Ok(())
            })();
            drop(rx);
            drop(child);
            let _ = read.join();
            transfer
        })();
        if let Err(error) = result {
            eprintln!("PiuLink media stopped: {error:#}");
        }
        stop.store(true, Ordering::Release);
    })?;
    Ok(worker)
}

#[cfg(all(test, target_os = "linux"))]
#[path = "tests/portable_session.rs"]
mod tests;

impl Drop for PortableStream {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}
