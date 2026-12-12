use crate::{
    audio::Audio,
    control::{wildcard, Control, NegotiatedControl},
    input::TextTransfer,
    BitrateSample, Channel, Decoder, Decoder444, Input, Nv12Frame, P010Decoder,
    P010Frame, Packed444Format, Packed444Frame, ReceiveEvent, SetupRequest, VideoProfile,
    VideoReceiver,
};
use std::{
    io,
    net::UdpSocket,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const VIDEO_TIMEOUT: Duration = Duration::from_secs(20);
const MEDIA_POLL: Duration = Duration::from_millis(1);
const MEDIA_PING: Duration = Duration::from_millis(500);
const RETRY_IDR: Duration = Duration::from_millis(650);
const RATE_SAMPLE: Duration = Duration::from_secs(1);
const HDR_STATUS: u16 = 0x010e;

#[derive(Clone, Copy)]
pub enum StartupPhase {
    Negotiating,
    WaitingForVideo,
}

pub trait PlaybackHooks {
    fn frame(&mut self, frame: Nv12Frame) -> io::Result<()>;

    fn yuv444_supported(&self) -> bool {
        false
    }

    fn yuv444_frame(&mut self, _frame: Packed444Frame) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "YUV 4:4:4 presentation is unavailable",
        ))
    }

    fn hdr_supported(&self) -> bool {
        false
    }

    fn hdr_frame(&mut self, _frame: P010Frame) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "HDR presentation is unavailable",
        ))
    }

    fn startup(&mut self, _phase: StartupPhase) {}
    fn negotiated_video(&mut self, _profile: VideoProfile) {}
    fn wants_foundation_microphone(&self) -> bool { false }
    fn negotiated_microphone(&mut self, _port: Option<u16>) {}
    fn service_presentation(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn bitrate_sample(&mut self, _sample: BitrateSample) {}

    fn muted(&self) -> bool {
        false
    }

    fn control(&mut self, _kind: u16, _payload: &[u8]) {}

    fn input(&mut self) -> Option<Input> {
        None
    }
}

/// Run negotiated media on a worker thread. The supplied callbacks own presentation.
pub fn play(
    request: &SetupRequest<'_>,
    stopped: &AtomicBool,
    hooks: &mut impl PlaybackHooks,
) -> io::Result<()> {
    let profile = request.video_profile()?;
    if profile.packed_444().is_some() && !hooks.yuv444_supported() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The local player cannot present YUV 4:4:4",
        ));
    }
    if request.hdr && !hooks.hdr_supported() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The local display cannot present the requested HDR stream",
        ));
    }
    let mut decoder = SessionDecoder::open(profile, request, true).map_err(|error| {
        if profile.packed_444().is_some() {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("No compatible Windows 4:4:4 decoder: {error}"),
            )
        } else {
            io::Error::other(error)
        }
    })?;
    hooks.startup(StartupPhase::Negotiating);
    let setup = crate::rtsp::negotiate_with_microphone(request, stopped, hooks.wants_foundation_microphone())?;
    hooks.negotiated_microphone(setup.microphone_port);
    hooks.negotiated_video(setup.video_profile);
    let hdr = setup.video_profile.bit_depth() == 10;
    let control_protocol = NegotiatedControl::select(request.version, setup.encryption)?;
    let mut video = MediaSocket::open(setup.video, false)?;
    let mut audio = MediaSocket::open(setup.audio, true)?;
    let mut audio_output = Audio::open(
        request.channels,
        &setup.audio_payload,
        (setup.encryption & 4 != 0).then_some((request.key, request.key_id)),
    )?;
    video.ping()?;
    audio.ping()?;
    let modern = request.version[3] < 0;
    let mut control = Control::connect(
        setup.control,
        setup.control_data,
        request.key,
        request.key_id,
        control_protocol,
        stopped,
    )?;
    let key = (setup.encryption & 2 != 0).then_some(request.key);
    let mut receiver =
        VideoReceiver::for_codec(key, setup.packet_size, request.version, profile.codec())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid negotiated media size")
            })?;
    control.enable_haptics()?;
    hooks.startup(StartupPhase::WaitingForVideo);

    let started = Instant::now();
    let mut last_frame = None;
    let mut last_ping = started;
    let mut last_idr = started;
    let mut rate_sample = started;
    let mut decode_duration = Duration::ZERO;
    let mut decode_count = 0;
    let mut needs_idr = true;
    let mut host_hdr = None;
    let mut clock = Timeline::default();
    let mut video_data = [0; 4096];
    let mut audio_data = [0; 4096];
    let mut text = None::<TextTransfer>;
    while !stopped.load(Ordering::Acquire) {
        hooks.service_presentation()?;
        if !control.service(|kind, payload| {
            if hdr && kind == HDR_STATUS {
                if let Some(enabled) = payload.first() {
                    host_hdr = Some(*enabled != 0);
                }
            }
            hooks.control(kind, payload);
        })? {
            return Ok(());
        }
        if hdr && host_hdr == Some(false) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The host capture display is not in HDR mode",
            ));
        }
        let now = Instant::now();
        let elapsed = now.duration_since(rate_sample);
        if elapsed >= RATE_SAMPLE {
            let mut sample = receiver.take_bitrate_metrics().sample(elapsed);
            sample.decode_ms = (decode_count > 0)
                .then(|| decode_duration.as_secs_f32() * 1000.0 / decode_count as f32);
            sample.rtt_ms = control.round_trip_time_ms();
            rate_sample = now;
            decode_duration = Duration::ZERO;
            decode_count = 0;
            hooks.bitrate_sample(sample);
        }
        let mut sent_control = false;
        let mut pending_mouse: Option<Input> = None;
        for _ in 0..128 {
            if let Some(transfer) = text.as_mut() {
                if !transfer.pump(&mut control, now)? {
                    sent_control = true;
                    break;
                }
                sent_control = true;
                text = None;
            }
            let Some(input) = hooks.input() else { break };
            match (&mut pending_mouse, input) {
                (Some(Input::Relative { x: acc_x, y: acc_y }), Input::Relative { x, y }) => {
                    *acc_x = acc_x.saturating_add(x);
                    *acc_y = acc_y.saturating_add(y);
                }
                (Some(prev @ Input::Position { .. }), next @ Input::Position { .. }) => {
                    *prev = next;
                }
                (slot @ None, mov @ (Input::Relative { .. } | Input::Position { .. })) => {
                    *slot = Some(mov);
                }
                (slot, other) => {
                    if let Some(mouse) = slot.take() {
                        mouse.send(&mut control, modern, request.version[0])?;
                        sent_control = true;
                    }
                    match other {
                        Input::Text(data) if !data.is_empty() => text = Some(TextTransfer::new(data)),
                        Input::Text(_) => {}
                        other => {
                            other.send(&mut control, modern, request.version[0])?;
                            sent_control = true;
                        }
                    }
                }
            }
        }
        if let Some(mouse) = pending_mouse {
            mouse.send(&mut control, modern, request.version[0])?;
            sent_control = true;
        }
        if last_ping.elapsed() >= MEDIA_PING {
            video.ping()?;
            audio.ping()?;
            last_ping = Instant::now();
        }
        if needs_idr && last_idr.elapsed() >= RETRY_IDR {
            control.request_keyframe()?;
            sent_control = true;
            last_idr = Instant::now();
        }
        if sent_control {
            control.flush();
        }
        for _ in 0..8 {
            let Some(size) = audio.receive(&mut audio_data)? else {
                break;
            };
            audio_output.push(&audio_data[..size], hooks.muted());
        }
        if let Some(first_size) = video.receive(&mut video_data)? {
            video.set_burst_nonblocking(true)?;
            let mut first = Some(first_size);
            let mut burst_err: Option<io::Error> = None;
            for _ in 0..96 {
                let size = match first.take() {
                    Some(size) => size,
                    None => match video.receive(&mut video_data) {
                        Ok(Some(size)) => size,
                        Ok(None) => break,
                        Err(error) => { burst_err = Some(error); break; }
                    },
                };
                let event = receiver.push(&mut video_data[..size]);
                let complete = match &event {
                    ReceiveEvent::Frame(unit) => Some(unit.number),
                    _ => None,
                };
                control.observe_video(receiver.latest_seen_frame(), complete);
                let mut completed_frame = false;
                match event {
                    ReceiveEvent::Frame(unit) if unit.keyframe || !needs_idr => {
                        completed_frame = true;
                        if unit.keyframe {
                            needs_idr = false;
                        }
                        let timestamp = clock.sample(unit.timestamp_90khz);
                        let decode_started = Instant::now();
                        let decoded = match decoder.push(&unit.bytes, timestamp) {
                            Ok(decoded) => {
                                decode_duration += decode_started.elapsed();
                                decode_count += 1;
                                decoded
                            }
                            Err(error) if profile.packed_444().is_some()
                                && error.code() == windows::Win32::Media::MediaFoundation::MF_E_UNSUPPORTED_FORMAT =>
                            {
                                burst_err = Some(io::Error::new(io::ErrorKind::Unsupported, error));
                                break;
                            }
                            Err(_) if decoder.uses_d3d11() => {
                                // A stream profile or device state can fail after MFT setup.
                                match SessionDecoder::open(profile, request, false) {
                                    Ok(sw) => {
                                        decoder = sw;
                                        needs_idr = true;
                                        if let Err(err) = control.request_keyframe() {
                                            burst_err = Some(err);
                                            break;
                                        }
                                        control.flush();
                                        last_idr = Instant::now();
                                        DecodedFrames::None
                                    }
                                    Err(err) => {
                                        burst_err = Some(io::Error::other(err));
                                        break;
                                    }
                                }
                            }
                            Err(error) => {
                                burst_err = Some(io::Error::other(error));
                                break;
                            }
                        };
                        match decoded.present(hooks, host_hdr == Some(true)) {
                            Ok(true) => {
                                control.mark_video_decoded();
                                last_frame = Some(Instant::now());
                            }
                            Ok(false) => {}
                            Err(err) => {
                                burst_err = Some(err);
                                break;
                            }
                        }
                    }
                    ReceiveEvent::NeedKeyframe => needs_idr = true,
                    ReceiveEvent::Frame(_) | ReceiveEvent::Pending | ReceiveEvent::Discarded => {}
                }
                if completed_frame {
                    break;
                }
            }
            let _ = video.set_burst_nonblocking(false);
            if let Some(err) = burst_err {
                return Err(err);
            }
        }
        if last_frame.map_or(started.elapsed() >= STARTUP_TIMEOUT, |frame| {
            frame.elapsed() >= VIDEO_TIMEOUT
        }) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                if hdr && host_hdr.is_none() {
                    "The host did not confirm that HDR capture is active"
                } else {
                    "The host did not deliver a decodable video frame"
                },
            ));
        }
    }
    Ok(())
}

enum SessionDecoder {
    Sdr(Decoder),
    Hdr(P010Decoder),
    Yuv444(Decoder444),
}

impl SessionDecoder {
    fn open(
        profile: VideoProfile,
        request: &SetupRequest<'_>,
        prefer_gpu: bool,
    ) -> windows::core::Result<Self> {
        let codec = profile.codec();
        let (width, height, fps) = (request.width, request.height, request.fps);
        if let Some(format) = profile.packed_444() {
            let open = if prefer_gpu {
                Decoder444::open
            } else {
                Decoder444::open_software
            };
            open(codec, format, width, height, fps).map(Self::Yuv444)
        } else if profile.bit_depth() == 10 {
            let open = if prefer_gpu {
                P010Decoder::open
            } else {
                P010Decoder::open_software
            };
            open(codec, width, height, fps).map(Self::Hdr)
        } else {
            let open = if prefer_gpu {
                Decoder::open
            } else {
                Decoder::open_software
            };
            open(codec, width, height, fps).map(Self::Sdr)
        }
    }

    fn uses_d3d11(&self) -> bool {
        match self {
            Self::Sdr(decoder) => decoder.uses_d3d11(),
            Self::Hdr(decoder) => decoder.uses_d3d11(),
            Self::Yuv444(decoder) => decoder.uses_d3d11(),
        }
    }

    fn push(&mut self, sample: &[u8], timestamp: i64) -> windows::core::Result<DecodedFrames> {
        match self {
            Self::Sdr(decoder) => decoder.push(sample, timestamp).map(DecodedFrames::Sdr),
            Self::Hdr(decoder) => decoder.push(sample, timestamp).map(DecodedFrames::Hdr),
            Self::Yuv444(decoder) => decoder.push(sample, timestamp).map(DecodedFrames::Yuv444),
        }
    }
}

enum DecodedFrames {
    None,
    Sdr(Vec<Nv12Frame>),
    Hdr(Vec<P010Frame>),
    Yuv444(Vec<Packed444Frame>),
}

impl DecodedFrames {
    fn present(self, hooks: &mut impl PlaybackHooks, host_hdr: bool) -> io::Result<bool> {
        match self {
            Self::Sdr(frames) => deliver(frames, |frame| hooks.frame(frame)),
            Self::Hdr(frames) if host_hdr => deliver(frames, |frame| hooks.hdr_frame(frame)),
            Self::Yuv444(frames)
                if host_hdr
                    || frames
                        .first()
                        .is_some_and(|frame| frame.format == Packed444Format::Ayuv) =>
            {
                deliver(frames, |frame| hooks.yuv444_frame(frame))
            }
            Self::Yuv444(_) | Self::Hdr(_) | Self::None => Ok(false),
        }
    }
}

fn deliver<T>(frames: Vec<T>, mut present: impl FnMut(T) -> io::Result<()>) -> io::Result<bool> {
    let ready = !frames.is_empty();
    for frame in frames {
        present(frame)?;
    }
    Ok(ready)
}

struct MediaSocket {
    socket: UdpSocket,
    payload: Option<[u8; 16]>,
    sequence: u32,
}

impl MediaSocket {
    fn open(channel: Channel, nonblocking: bool) -> io::Result<Self> {
        let socket = UdpSocket::bind(wildcard(channel.peer))?;
        socket.connect(channel.peer)?;
        if nonblocking {
            socket.set_nonblocking(true)?;
        } else {
            socket.set_read_timeout(Some(MEDIA_POLL))?;
        }
        Ok(Self {
            socket,
            payload: channel.ping,
            sequence: 0,
        })
    }

    fn ping(&mut self) -> io::Result<()> {
        if let Some(payload) = self.payload {
            self.sequence = self.sequence.wrapping_add(1);
            let mut ping = [0; 20];
            ping[..16].copy_from_slice(&payload);
            ping[16..].copy_from_slice(&self.sequence.to_be_bytes());
            self.socket.send(&ping)?;
        } else {
            self.socket.send(b"PING")?;
        }
        Ok(())
    }

    fn set_burst_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.socket.set_nonblocking(nonblocking)?;
        if !nonblocking {
            self.socket.set_read_timeout(Some(MEDIA_POLL))?;
        }
        Ok(())
    }

    fn receive(&self, buffer: &mut [u8]) -> io::Result<Option<usize>> {
        match self.socket.recv(buffer) {
            Ok(0) => Ok(None),
            Ok(size) => Ok(Some(size)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) || error.raw_os_error() == Some(10040) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

#[derive(Default)]
struct Timeline {
    last: Option<u32>,
    ticks: u64,
}

impl Timeline {
    fn sample(&mut self, timestamp: u32) -> i64 {
        if let Some(previous) = self.last {
            let distance = timestamp.wrapping_sub(previous);
            if distance < (1 << 31) {
                self.ticks += u64::from(distance);
            }
        }
        self.last = Some(timestamp);
        (u128::from(self.ticks) * 10_000_000 / 90_000).min(i64::MAX as u128) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Codec;

    #[test]
    fn default_hooks_reject_hdr_before_opening_media() {
        struct SdrOnly;

        impl PlaybackHooks for SdrOnly {
            fn frame(&mut self, _: Nv12Frame) -> io::Result<()> {
                panic!("No frames should arrive without a supported presentation target");
            }
        }

        let request = SetupRequest {
            peer: "127.0.0.1:9".parse().unwrap(),
            session_url: "rtspenc://127.0.0.1:9",
            key: &[0; 16],
            key_id: 0,
            version: [7, 1, 450, -1],
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 6500,
            channels: 2,
            codec: Codec::Hevc,
            hdr: true,
            yuv444: false,
            server_codec_modes: Some(0x0200),
            local: true,
            full_color_range: false,
        };
        let error = play(&request, &AtomicBool::new(false), &mut SdrOnly).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            "The local display cannot present the requested HDR stream"
        );
    }

    #[test]
    #[ignore = "requires the Windows HEVC decoder"]
    fn decoded_p010_is_withheld_until_host_hdr_is_active_and_never_calls_sdr_hook() {
        #[derive(Default)]
        struct HdrOnly {
            frames: usize,
        }

        impl PlaybackHooks for HdrOnly {
            fn frame(&mut self, _: Nv12Frame) -> io::Result<()> {
                panic!("An HDR frame must reach the P010 callback");
            }
            fn hdr_frame(&mut self, frame: P010Frame) -> io::Result<()> {
                assert_eq!(
                    (frame.width, frame.height, frame.timestamp),
                    (640, 360, Some(12345))
                );
                self.frames += 1;
                Ok(())
            }
        }

        let mut hooks = HdrOnly::default();
        for host_hdr in [false, true] {
            let mut decoder = P010Decoder::open(Codec::Hevc, 640, 360, 30).unwrap();
            let fixture = include_bytes!("../test-data/white-pq-640x360.hevc");
            let mut frames = decoder.push(fixture, 12345).unwrap();
            frames.extend(decoder.finish().unwrap());
            assert_eq!(frames.len(), 1);
            assert_eq!(
                DecodedFrames::Hdr(frames)
                    .present(&mut hooks, host_hdr)
                    .unwrap(),
                host_hdr
            );
            assert_eq!(hooks.frames, usize::from(host_hdr));
        }
    }
}
