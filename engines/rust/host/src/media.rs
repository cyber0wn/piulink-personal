use crate::colorspace::{Colorspace, WgcMode};
use crate::{
    codec::{vendor_frames::VendorFrames, Codec},
    control_transport::{Endpoint, Incoming},
    encoded_frame::EncodedFrame,
    encoder_policy::{Backend, Selection},
    video_cipher::VideoCipher,
    video_control::RateRequest,
    video_header::pl_write_header,
    video_sender::{pl_video_shard, pl_video_source},
};
use anyhow::{ensure, Context, Result};
use std::{
    io::{self, BufReader, Read, Write},
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{atomic::Ordering, mpsc, Arc},
    thread,
    time::{Duration, Instant},
};
mod cursor;
mod hdr;
mod live_capture;
mod rate_control;
pub(crate) use live_capture::{Change, LiveCapture};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnnounceFailure {
    BadRequest,
    Forbidden,
}

impl std::fmt::Display for AnnounceFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BadRequest => "invalid RTSP announcement",
            Self::Forbidden => "mandatory stream encryption missing",
        })
    }
}

impl std::error::Error for AnnounceFailure {}

pub(crate) fn announce_failure_code(error: &anyhow::Error) -> u16 {
    match error.downcast_ref::<AnnounceFailure>() {
        Some(AnnounceFailure::BadRequest) => 400,
        Some(AnnounceFailure::Forbidden) => 403,
        None => 461,
    }
}

#[derive(Clone, Copy)]
pub struct Mode {
    control_v13: bool,
    adaptive: bool,
    codec: Codec,
    encoder: Backend,
    encoder_options: crate::engine_config::EncoderOptions,
    width: u32,
    height: u32,
    fps: u32,
    rate: crate::frame_rate::FrameRate,
    packet: usize,
    min_fec: u32,
    fec_percentage: u32,
    reference_limit: u32,
    csc: u32,
    main10: bool,
    chroma444: bool,
    bitrate_kbps: u32,
    link_kbps: u32,
    audio_ms: u32,
    audio_bps: i32,
    audio_layout: crate::stream_budget::AudioLayout,
    video_qos: bool,
    audio_qos: bool,
}
impl Mode {
    pub fn with_encoder_options(mut self, options: crate::engine_config::EncoderOptions) -> Self {
        self.encoder_options = options;
        self
    }

    fn set_bitrate(&mut self, kbps: u32) {
        self.bitrate_kbps = kbps;
        let with_fec = (u64::from(kbps) * u64::from(100 + self.fec_percentage)) / 100;
        self.link_kbps = u32::try_from(with_fec)
            .unwrap_or(u32::MAX)
            .saturating_add((self.audio_bps as u32).div_ceil(1000));
    }
    pub fn check_launch(self, requested: Option<&str>) -> Result<Self> {
        if let Some(mode) = requested {
            let exact = format!("{}x{}x{}", self.width, self.height, self.fps);
            let aligned_matches = {
                let mut parts = mode.split('x');
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some(w), Some(h), Some(f), None) => match (w.parse::<u32>(), h.parse::<u32>(), f.parse::<u32>()) {
                        (Ok(w), Ok(h), Ok(f)) => w == self.width && (h & !1) == self.height && f == self.fps,
                        _ => false,
                    },
                    _ => false,
                }
            };
            ensure!(
                mode == exact || aligned_matches,
                "announced mode differs from launch"
            );
        }
        Ok(self)
    }
    pub fn negotiate(
        s: &str,
        host: Option<&str>,
        custom: Option<crate::stream_budget::AudioLayout>,
        encoder: Selection,
        fec_percentage: u32,
    ) -> Result<Self> {
        let offer = crate::announce::parse(s.as_bytes())
            .context(AnnounceFailure::BadRequest)?;
        ensure!(
            (1..=240).contains(&offer.fps),
            "unsupported video frame rate"
        );
        let codec = match offer.codec {
            0 => Codec::Avc,
            1 if encoder.support.hevc >= 2 => Codec::Hevc,
            2 if encoder.support.av1 >= 2 => Codec::Av1,
            _ => anyhow::bail!("unsupported video codec"),
        };
        let main10 = match codec {
            Codec::Avc => false,
            Codec::Hevc => encoder.support.hevc >= 3,
            Codec::Av1 => encoder.support.av1 >= 3,
        };
        ensure!(
            offer.hdr == 0 || (offer.hdr == 1 && offer.control == 13 && main10),
            "unsupported 10-bit video mode"
        );
        let yuv444 = if offer.hdr == 1 {
            encoder.support.yuv444_10[codec.index()]
        } else {
            encoder.support.yuv444[codec.index()]
        };
        ensure!(
            offer.chroma == 0 || (offer.chroma == 1 && yuv444),
            "unsupported chroma sampling mode"
        );
        let encryption = offer.encryption | if offer.nv_flags & 0x20 != 0 { 4 } else { 0 };
        if encryption & 7 != 7 {
            return Err(anyhow::Error::new(AnnounceFailure::Forbidden)
                .context("encrypted control, video and audio required"));
        }
        ensure!((1..=255).contains(&fec_percentage), "invalid FEC percentage");
        let budget = crate::stream_budget::StreamBudget::from_offer(
            &offer,
            host,
            custom,
            fec_percentage,
        )
        .context("unsupported audio channel count")?;
        let m = Self {
            control_v13: offer.control == 13,
            adaptive: false,
            codec,
            encoder: encoder.backend,
            encoder_options: Default::default(),
            width: offer.width.try_into()?,
            height: offer.height.try_into()?,
            fps: offer.fps.try_into()?,
            rate: crate::frame_rate::FrameRate::negotiated(
                offer.fps.try_into()?,
                offer.refresh.try_into()?,
            ),
            audio_ms: offer.packet_duration.try_into()?,
            bitrate_kbps: budget.video_kbps.try_into()?,
            link_kbps: if offer.configured > 0 {
                offer.configured.try_into()?
            } else {
                u32::try_from(
                    u64::try_from(budget.video_kbps)? * u64::from(100 + fec_percentage) / 100,
                )?
            },
            audio_bps: budget.audio_bps,
            audio_layout: budget.layout,
            video_qos: offer.video_qos != 0,
            audio_qos: offer.audio_qos != 0,
            csc: offer.colorspace.try_into()?,
            main10: offer.hdr == 1,
            chroma444: offer.chroma == 1,
            packet: offer.packet_size.try_into()?,
            min_fec: offer.fec_min.try_into()?,
            fec_percentage,
            reference_limit: offer.refs.try_into()?,
        };
        crate::audio::packet_duration_samples(m.audio_ms)?;
        ensure!(
            (64..=3840).contains(&m.width)
                && (64..=2160).contains(&m.height)
                && (100..=500_000).contains(&m.bitrate_kbps)
                && m.csc <= if m.main10 { 5 } else { 3 }
                && m.width % 2 == 0
                && m.height % 2 == 0
                && (256..=1472).contains(&m.packet),
            "unsupported video dimensions or packet size"
        );
        Ok(m)
    }

    #[cfg(test)]
    fn from_sdp(
        s: &str,
        host: Option<&str>,
        custom: Option<crate::stream_budget::AudioLayout>,
    ) -> Result<Self> {
        Self::negotiate(
            s,
            host,
            custom,
            Selection {
                backend: Backend::Nvenc,
                support: crate::codec_support::CodecSupport {
                    hevc: 3,
                    av1: 3,
                    yuv444: [true; 3],
                    yuv444_10: [true; 3],
                    invalidate: true,
                },
            },
            crate::stream_budget::DEFAULT_FEC_PERCENT,
        )
    }
}

pub fn encoder_path() -> Result<PathBuf> {
    let path = match std::env::var_os("PIULINK_FFMPEG").filter(|_| {
        std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--installed"))
    }) {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?
            .with_file_name("codecs")
            .join("ffmpeg.exe"),
    };
    ensure!(
        path.is_absolute() && path.is_file(),
        "missing Windows FFmpeg executable in codecs"
    );
    Ok(path)
}

#[derive(Clone)]
enum DesktopSource {
    Native {
        method: &'static str,
        index: u32,
        monitor: usize,
    },
    GraphicsCapture {
        index: u32,
        monitor: usize,
        color: WgcMode,
    },
    Duplication {
        index: u32,
        monitor: usize,
        scrgb: bool,
        pq: bool,
    },
    Gdi {
        monitor: usize,
        name: [u16; 32],
    },
}

impl DesktopSource {
    fn route(&self) -> &'static str {
        match self {
            Self::Native { method, .. } => method,
            Self::GraphicsCapture { color, .. } => color.method(),
            Self::Duplication { pq: true, .. } => "scrgb-pq",
            Self::Duplication { scrgb: true, .. } => "scrgb",
            Self::Duplication { .. } => "ddx",
            Self::Gdi { .. } => "gdi",
        }
    }

    fn color(&self, mode: Mode) -> Colorspace {
        let pq = matches!(self.route(), "wgc-pq" | "scrgb-pq");
        Colorspace::from_client(mode.csc as i32, i32::from(mode.main10), pq)
    }

    fn input(
        &self,
        command: &mut Command,
        mode: Mode,
        executable: &std::path::Path,
        metadata: &crate::colorspace::CodecColor,
        cursor_visible: bool,
        wake_idle_desktop: bool,
        secure_desktop: bool,
    ) -> Result<DesktopWorker> {
        let mut args: Vec<String> = Vec::new();
        let (format, width, height) = match self {
            Self::Native { .. } => anyhow::bail!("native NVENC owns its capture surface"),
            Self::GraphicsCapture { index, monitor, .. } | Self::Duplication { index, monitor, .. } => {
                args.extend([
                    index.to_string(),
                    mode.width.to_string(),
                    mode.height.to_string(),
                    mode.rate.to_string(),
                    mode.csc.to_string(),
                    monitor.to_string(),
                ]);
                match self {
                    Self::GraphicsCapture { color, .. } => {
                        args.push(format!("--{}", color.method()));
                    }
                    Self::Duplication { pq: true, .. } => { args.push("--scrgb-pq".into()); }
                    Self::Duplication { scrgb: false, .. } => { args.push("--bgra".into()); }
                    _ => {}
                }
                if mode.main10 {
                    args.push("--main10".into());
                }
                if mode.chroma444 {
                    args.push("--444".into());
                }
                (crate::codec::pixel_format(mode.main10, mode.chroma444), mode.width, mode.height)
            }
            Self::Gdi { monitor, name } => {
                let display =
                    crate::display::current_mode(name).context("capture output disappeared")?;
                args.extend([
                    "--gdi".to_owned(),
                    monitor.to_string(),
                    display.dmPelsWidth.to_string(),
                    display.dmPelsHeight.to_string(),
                    mode.rate.to_string(),
                ]);
                ("bgra", display.dmPelsWidth, display.dmPelsHeight)
            }
        };
        let env = [
            ("PIULINK_CAPTURE_CURSOR", if cursor_visible { "1" } else { "0" }),
            ("PIULINK_CAPTURE_WAKE", if wake_idle_desktop { "1" } else { "0" }),
            (
                "PIULINK_NVENC_REALTIME_HAGS",
                if mode.encoder_options.nvenc_realtime_hags { "1" } else { "0" },
            ),
        ];
        let mut worker = DesktopWorker(
            spawn_dxgi_sdr_helper(
                &executable.with_file_name("piulink-dxgi-sdr.exe"),
                &args,
                &env,
                secure_desktop,
                None,
                None,
            )
            .context("starting Rust desktop capture")?,
        );
        command.stdin(
            worker
                .0
                .take_stdout_stdio()
                .context("missing desktop pixel pipe")?,
        );
        command.args([
            "-f",
            "rawvideo",
            "-pixel_format",
            format,
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &mode.rate.to_string(),
        ]);
        if format != "bgra" {
            // The encoder needs explicit metadata on the raw YUV input.
            command.args([
                "-color_range",
                &metadata.range.to_string(),
                "-colorspace",
                &metadata.matrix.to_string(),
                "-color_primaries",
                &metadata.primaries.to_string(),
                "-color_trc",
                &metadata.transfer.to_string(),
            ]);
        }
        command.args(["-i", "pipe:0"]);
        Ok(worker)
    }
}

enum PipeRead {
    ChildOut(std::process::ChildStdout),
    ChildErr(std::process::ChildStderr),
    File(std::fs::File),
}

impl Read for PipeRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::ChildOut(out) => out.read(buf),
            Self::ChildErr(err) => err.read(buf),
            Self::File(file) => file.read(buf),
        }
    }
}

enum CaptureChild {
    Local(Child),
    Brokered(crate::secure_capture_client::BrokeredProcess),
}

impl CaptureChild {
    #[allow(dead_code)]
    fn id(&self) -> u32 {
        match self {
            Self::Local(child) => child.id(),
            Self::Brokered(brokered) => brokered.id(),
        }
    }

    fn stdin_mut(&mut self) -> Option<&mut dyn Write> {
        match self {
            Self::Local(child) => child.stdin.as_mut().map(|pipe| pipe as &mut dyn Write),
            Self::Brokered(brokered) => brokered.stdin.as_mut().map(|pipe| pipe as &mut dyn Write),
        }
    }

    fn take_stdout(&mut self) -> Option<PipeRead> {
        match self {
            Self::Local(child) => child.stdout.take().map(PipeRead::ChildOut),
            Self::Brokered(brokered) => brokered.stdout.take().map(PipeRead::File),
        }
    }

    fn take_stderr(&mut self) -> Option<PipeRead> {
        match self {
            Self::Local(child) => child.stderr.take().map(PipeRead::ChildErr),
            Self::Brokered(brokered) => brokered.stderr.take().map(PipeRead::File),
        }
    }

    fn take_stdout_stdio(&mut self) -> Option<Stdio> {
        match self {
            Self::Local(child) => child.stdout.take().map(Stdio::from),
            Self::Brokered(brokered) => brokered.stdout.take().map(Stdio::from),
        }
    }

    fn kill(&mut self) -> io::Result<()> {
        match self {
            Self::Local(child) => child.kill(),
            Self::Brokered(brokered) => brokered.kill(),
        }
    }

    fn wait(&mut self) -> io::Result<()> {
        match self {
            Self::Local(child) => child.wait().map(|_| ()),
            Self::Brokered(brokered) => brokered.wait(),
        }
    }

    fn stop_gracefully(&mut self) {
        match self {
            Self::Local(child) => crate::shared_capture::stop_worker(child),
            Self::Brokered(brokered) => {
                let _ = brokered.kill();
                let _ = brokered.wait();
            }
        }
    }
}

pub(crate) fn session_locked() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::RemoteDesktop::{
            WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
            WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
        };
        let mut buffer = std::ptr::null_mut();
        let mut bytes = 0u32;
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        ) == 0
            || buffer.is_null()
        {
            return false;
        }
        let locked = if (bytes as usize) >= std::mem::size_of::<WTSINFOEXW>() {
            let info = &*(buffer as *const WTSINFOEXW);
            info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
        } else {
            false
        };
        WTSFreeMemory(buffer.cast());
        locked
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(crate) fn secure_desktop_active() -> bool {
    #[cfg(windows)]
    unsafe {
        if session_locked() {
            return true;
        }
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED};
        use windows_sys::Win32::System::StationsAndDesktops::{
            CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS,
            UOI_NAME,
        };
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if hdesk.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut bytes = 0u32;
        GetUserObjectInformationW(hdesk, UOI_NAME, std::ptr::null_mut(), 0, &mut bytes);
        let mut is_winlogon = false;
        if bytes > 0 {
            let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
            if GetUserObjectInformationW(
                hdesk,
                UOI_NAME,
                buf.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            ) != 0
            {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let name = String::from_utf16_lossy(&buf[..len]);
                is_winlogon = name.eq_ignore_ascii_case("Winlogon");
            }
        }
        CloseDesktop(hdesk);
        is_winlogon
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn spawn_dxgi_sdr_helper(
    helper: &std::path::Path,
    args: &[String],
    env: &[(&str, &str)],
    secure_desktop: bool,
    feed_token: Option<&str>,
    nvenc_options: Option<crate::engine_config::NvencOptions>,
) -> Result<CaptureChild> {
    if secure_desktop
        && feed_token.is_none()
        && std::env::var_os("PIULINK_PROFILE_LOCALAPPDATA").is_none()
        && crate::secure_capture_client::configured()
    {
        let mut owned_env: Vec<(&str, String)> =
            env.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        if let Some(opts) = nvenc_options {
            if let Some(preset) = opts.preset {
                owned_env.push(("PIULINK_CAPTURE_NVENC_PRESET", preset.to_string()));
            }
            if let Some(multipass) = opts.multipass {
                owned_env.push(("PIULINK_CAPTURE_NVENC_MULTIPASS", multipass.to_owned()));
            }
            if let Some(split) = opts.split {
                owned_env.push(("PIULINK_CAPTURE_NVENC_SPLIT", split.to_owned()));
            }
        }
        let borrowed: Vec<(&str, &str)> =
            owned_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        return Ok(CaptureChild::Brokered(
            crate::secure_capture_client::spawn(args, &borrowed)?,
        ));
    }

    use std::os::windows::process::CommandExt;
    let mut command = Command::new(helper);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000);
    command.env_remove("PIULINK_CAPTURE_FEED");
    for (k, v) in env {
        command.env(k, v);
    }
    if let Some(token) = feed_token {
        command.env("PIULINK_CAPTURE_FEED", token);
    }
    if let Some(opts) = nvenc_options {
        crate::codec::configure_nvenc_worker(&mut command, opts);
    }
    Ok(CaptureChild::Local(command.spawn()?))
}

struct DesktopWorker(CaptureChild);
impl Drop for DesktopWorker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const CAPTURE_START_TIMEOUT: Duration = Duration::from_secs(3);

struct NativeFeed {
    registry: Arc<crate::shared_capture::CaptureFeeds>,
    publisher: Arc<crate::shared_capture::Publisher>,
}

#[derive(Clone, Copy, Default)]
enum EncoderInput<'a> {
    #[default]
    Standard,
    Shared(&'a Arc<crate::shared_capture::CaptureFeeds>),
    Hardware(VendorFrames),
}

struct Capture {
    child: CaptureChild,
    last_sent: Option<crate::video_control::SentPictures>,
    rate_request: Option<(RateRequest, Instant, mpsc::Sender<Result<bool>>)>,
    desktop: Option<DesktopWorker>,
    shared: Option<NativeFeed>,
    hardware: Option<VendorFrames>,
    cursor_visible: bool,
    secure_desktop: bool,
    source: DesktopSource,
    output_id: Option<String>,
    hdr: Option<hdr::Metadata>,
    first: Option<EncodedFrame>,
    clock: Option<(Duration, Instant)>,
    frames: crate::capture_queue::Receiver,
}
impl Drop for Capture {
    fn drop(&mut self) {
        if self.shared.is_some() {
            self.child.stop_gracefully();
        } else {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
impl Capture {
    fn sync_cursor(&mut self) {
        let visible = cursor::visible();
        if visible == self.cursor_visible {
            return;
        }
        if let Some(feed) = &self.shared {
            feed.publisher.set_cursor(visible);
            self.cursor_visible = visible;
            return;
        }
        let stdin = match &mut self.desktop {
            Some(raw) => raw.0.stdin_mut(),
            None => self.child.stdin_mut(),
        };
        if let Some(pipe) = stdin {
            if let Err(error) = writeln!(pipe, "cursor {}", u8::from(visible)) {
                eprintln!("Capture cursor update failed: {error}");
            }
        }
        self.cursor_visible = visible;
    }

    fn sent(&mut self, frame: &EncodedFrame, next_wire: u32) {
        self.last_sent = frame.native_index.map(|index| {
            crate::video_control::SentPictures::record(self.last_sent, next_wire - 1, index)
        });
    }
    fn native_rate(&self) -> bool {
        matches!(self.source, DesktopSource::Native { .. })
    }
    fn request_rate(&mut self, request: RateRequest, reply: mpsc::Sender<Result<bool>>) {
        if !matches!(self.source, DesktopSource::Native { .. }) {
            let _ = reply.send(Ok(false));
            return;
        }
        let result = self
            .child
            .stdin_mut()
            .context("missing NVENC control pipe")
            .and_then(|pipe| {
                Ok(match request {
                    RateRequest::Manual(target) => writeln!(pipe, "rate {target}")?,
                    RateRequest::Adaptive(on) => writeln!(pipe, "adaptive {}", u8::from(on))?,
                })
            });
        match result {
            Ok(()) => self.rate_request = Some((request, Instant::now(), reply)),
            Err(err) => {
                let _ = reply.send(Err(err));
            }
        }
    }
    fn rate_applied(&mut self, ack: (RateRequest, u32), mode: &mut Mode) -> Result<()> {
        let (request, _, reply) = self
            .rate_request
            .take()
            .context("unexpected NVENC rate reply")?;
        ensure!(
            ack.0 == request && (ack.1 == 0 || ack.1 == request.confirmed()),
            "mismatched NVENC rate reply"
        );
        if ack.1 != 0 {
            match request {
                RateRequest::Manual(kbps) => mode.set_bitrate(kbps),
                RateRequest::Adaptive(on) => mode.adaptive = on,
            }
            let _ = reply.send(Ok(true));
        } else {
            let _ = reply.send(Err(anyhow::anyhow!("NVENC declined the target")));
        }
        Ok(())
    }
    fn presentation_time(&mut self, pts: Option<Duration>) -> Option<Instant> {
        let pts = pts?;
        let now = Instant::now();
        let (first, origin) = self.clock.get_or_insert((pts, now));
        if pts < *first {
            *first = pts;
            *origin = now;
            return Some(now);
        }
        let delta = pts - *first;
        if let Some(candidate_origin) = now.checked_sub(delta) {
            if candidate_origin < *origin {
                *origin = candidate_origin;
            }
        }
        Some(origin.checked_add(delta)?.min(now))
    }

    fn start(
        m: Mode,
        output: Option<&str>,
        capture: Option<&str>,
        adapter: Option<&str>,
        deadline: Option<Instant>,
        feeds: Option<&Arc<crate::shared_capture::CaptureFeeds>>,
    ) -> Result<(Self, crate::input::PointerTarget)> {
        Self::start_with_notice(m, output, capture, adapter, deadline, true, feeds, |_| Ok(()))
    }

    fn start_with_notice(
        m: Mode,
        output: Option<&str>,
        capture: Option<&str>,
        adapter: Option<&str>,
        deadline: Option<Instant>,
        wake_idle_desktop: bool,
        feeds: Option<&Arc<crate::shared_capture::CaptureFeeds>>,
        notify_hdr: impl FnOnce(Option<hdr::Metadata>) -> Result<()>,
    ) -> Result<(Self, crate::input::PointerTarget)> {
        use windows::core::Interface;
        use windows::Win32::Graphics::Dxgi::{
            Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, IDXGIOutput6,
        };
        if wake_idle_desktop {
            crate::display_power::wake();
            let _ = crate::secure_input_client::wake_display();
        }
        let mut target = crate::display::capture_target(output, adapter)?;
        let wake_delay = Duration::from_millis(500);
        if target.is_none()
            && wake_idle_desktop
            && deadline.is_none_or(|until| Instant::now() + wake_delay < until)
        {
            crate::display_power::wake();
            let _ = crate::secure_input_client::wake_display();
            thread::sleep(wake_delay);
            target = crate::display::capture_target(output, adapter)?;
        }
        let (index, selected) = target.context("no active output matches the capture selection")?;
        let desc = selected.desc;
        let output_id = output.map(str::to_owned).or_else(|| {
            let id = crate::display::unique_id_for_name(
                &crate::capture_topology::utf16_text(&desc.DeviceName),
            )?;
            crate::capture_topology::ensure_current(&selected.factory).ok()?;
            Some(id)
        });
        let space = selected.output
            .cast::<IDXGIOutput6>()
            .and_then(|o| unsafe { o.GetDesc1() })
            .ok();
        let hdr = space.filter(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        let pq = m.main10 && hdr.is_some();
        let wgc_color = WgcMode::for_output(hdr.is_some(), m.main10);
        let primary = DesktopSource::GraphicsCapture {
            index,
            monitor: desc.Monitor.0 as usize,
            color: wgc_color,
        };
        ensure!(
            !m.main10 || space.is_some(),
            "display color space unavailable"
        );
        let duplication = DesktopSource::Duplication {
            index,
            monitor: desc.Monitor.0 as usize,
            scrgb: hdr.is_some(),
            pq,
        };
        let gdi = DesktopSource::Gdi {
            monitor: desc.Monitor.0 as usize,
            name: desc.DeviceName,
        };
        let secure_desktop = secure_desktop_active();
        let automatic = [&primary, &duplication, &gdi];
        let unknown = [&primary, &gdi];
        let sources = match capture {
            _ if secure_desktop => &automatic[1..],
            None | Some("") if space.is_none() => &unknown[..],
            None | Some("") => &automatic[..],
            Some("ddx") => &automatic[1..2],
            Some("wgc") => &automatic[..1],
            Some(other) => anyhow::bail!("unsupported Windows capture setting: {other}"),
        };
        let native_wgc = DesktopSource::Native {
            method: wgc_color.method(),
            index,
            monitor: desc.Monitor.0 as usize,
        };
        let native_duplication = DesktopSource::Native {
            method: if m.main10 && hdr.is_some() {
                "scrgb-pq"
            } else if hdr.is_some() {
                "scrgb"
            } else {
                "ddx"
            },
            index,
            monitor: desc.Monitor.0 as usize,
        };
        let mut ordered = Vec::new();
        for source in sources {
            if m.encoder == Backend::Nvenc {
                match source {
                    DesktopSource::GraphicsCapture { .. } => ordered.push(&native_wgc),
                    DesktopSource::Duplication { .. } => ordered.push(&native_duplication),
                    _ => {}
                }
            }
            if !(m.main10 || m.chroma444)
                || (m.encoder != Backend::Nvenc && !matches!(source, DesktopSource::Gdi { .. }))
                || (secure_desktop && matches!(source, DesktopSource::Gdi { .. }))
            {
                ordered.push(*source);
            }
        }
        let metadata = hdr.filter(|_| m.main10).map(|desc| {
            hdr::Metadata::from_luminance(
                desc.MaxLuminance,
                desc.MinLuminance,
                desc.MaxFullFrameLuminance,
            )
        });
        if m.control_v13 {
            // Publish enabled or disabled before opening the encoder so the
            // receiver can set its display mode before the first picture.
            notify_hdr(metadata)?;
        }
        let mut capture = Self::try_sources(
            m, &encoder_path()?, &ordered, deadline, wake_idle_desktop, secure_desktop, feeds,
        )?;
        eprintln!("Video capture output: {index}");
        capture.output_id = output_id;
        capture.hdr = metadata;
        capture.secure_desktop = secure_desktop;
        Ok((
            capture,
            crate::input::PointerTarget {
                monitor: desc.Monitor.0 as usize,
                video: [m.width, m.height],
            },
        ))
    }

    fn try_sources(
        m: Mode,
        executable: &std::path::Path,
        sources: &[&DesktopSource],
        deadline: Option<Instant>,
        wake_idle_desktop: bool,
        secure_desktop: bool,
        feeds: Option<&Arc<crate::shared_capture::CaptureFeeds>>,
    ) -> Result<Self> {
        let vendor = crate::codec::hardware_frames(
            m.encoder, m.codec, m.main10, m.chroma444, m.encoder_options,
        );
        for (source_idx, &capture_source) in sources.iter().enumerate() {
            // A live display change must preserve the client's confirmed encoder mode,
            // except when falling back to GDI on a protected/secure desktop.
            if m.adaptive
                && !matches!(capture_source, DesktopSource::Native { .. })
                && !(secure_desktop && matches!(capture_source, DesktopSource::Gdi { .. }))
            {
                continue;
            }
            let spawn_mode = if matches!(capture_source, DesktopSource::Gdi { .. }) && m.adaptive {
                let mut non_adaptive = m;
                non_adaptive.adaptive = false;
                non_adaptive
            } else {
                m
            };
            let preferred = match capture_source {
                DesktopSource::Native { .. } => (!secure_desktop)
                    .then_some(feeds)
                    .flatten()
                    .map(EncoderInput::Shared),
                DesktopSource::GraphicsCapture { .. } | DesktopSource::Duplication { .. } => {
                    vendor.map(EncoderInput::Hardware)
                }
                DesktopSource::Gdi { .. } => None,
            };
            let has_later_source = source_idx + 1 < sources.len();
            let max_attempts = if secure_desktop && has_later_source && !matches!(capture_source, DesktopSource::Gdi { .. }) {
                3
            } else {
                1
            };
            for attempt in 0..max_attempts {
                if attempt > 0 {
                    if deadline.is_some_and(|end| end.saturating_duration_since(Instant::now()) <= Duration::from_millis(2000)) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                for input in preferred.clone().into_iter().chain([EncoderInput::Standard]) {
                    ensure!(
                        deadline.is_none_or(|end| Instant::now() < end),
                        "capture request expired"
                    );
                    let mut capture = match Self::spawn(
                        spawn_mode, executable, capture_source, wake_idle_desktop, secure_desktop, input, deadline,
                    ) {
                        Ok(capture) => capture,
                        Err(error) => {
                            eprintln!("Starting desktop encoder: {error}");
                            continue;
                        }
                    };
                    let timeout = deadline.map_or(CAPTURE_START_TIMEOUT, |end| {
                        let remaining = end.saturating_duration_since(Instant::now());
                        let per_source = if secure_desktop && has_later_source {
                            remaining
                                .saturating_sub(Duration::from_millis(1200))
                                .max(Duration::from_millis(800))
                                .min(Duration::from_millis(2200))
                        } else {
                            CAPTURE_START_TIMEOUT
                        };
                        // Leave time to open the same source with legacy input if
                        // this resolution fails despite a successful hardware probe.
                        per_source.min(if matches!(input, EncoderInput::Hardware(_)) {
                            remaining / 2
                        } else {
                            remaining
                        })
                    });
                    if let Ok(frame) = capture.frames.recv_timeout(timeout) {
                        capture.first = Some(frame);
                        eprintln!("Video encoder selected: {} {}", m.encoder.name(), m.codec.format());
                        let color = capture_source.color(m);
                        eprintln!(
                            "Video capture route: {} ({}) / {:?}, {}-bit, {} range",
                            capture_source.route(),
                            if matches!(input, EncoderInput::Shared(_)) {
                                "shared GPU"
                            } else if matches!(capture_source, DesktopSource::Native { .. }) {
                                "local GPU"
                            } else {
                                "raw capture"
                            },
                            color.standard,
                            color.bit_depth,
                            if color.full_range { "full" } else { "limited" },
                        );
                        if let Some(hardware) = capture.hardware {
                            eprintln!("FFmpeg hardware frame input: {hardware:?}");
                        }
                        return Ok(capture);
                    }
                }
            }
        }
        anyhow::bail!(
            "Windows screen capture could not start {} encoding",
            m.codec.format()
        )
    }

    fn spawn(
        m: Mode,
        executable: &std::path::Path,
        source: &DesktopSource,
        wake_idle_desktop: bool,
        secure_desktop: bool,
        input: EncoderInput<'_>,
        deadline: Option<Instant>,
    ) -> Result<Self> {
        let cursor_visible = cursor::visible();
        if let DesktopSource::Native {
            method,
            index,
            monitor,
        } = source
        {
            ensure!(m.encoder == Backend::Nvenc, "native capture requires NVENC");
            let helper = executable.with_file_name("piulink-dxgi-sdr.exe");
            let shared = if let EncoderInput::Shared(registry) = input {
                let output = crate::shared_capture::Output { method, index: *index, monitor: *monitor };
                let start_limit = Instant::now() + CAPTURE_START_TIMEOUT;
                let deadline = deadline.map_or(start_limit, |end| end.min(start_limit));
                let publisher =
                    registry.acquire(&helper, output, cursor_visible, wake_idle_desktop, deadline)?;
                Some(NativeFeed { registry: registry.clone(), publisher })
            } else {
                None
            };
            let format = match m.codec {
                Codec::Avc => "0",
                Codec::Hevc => "1",
                Codec::Av1 => "2",
            };
            let mut args = vec![
                "--nvenc".to_owned(),
                (*method).to_owned(),
                index.to_string(),
                monitor.to_string(),
                m.width.to_string(),
                m.height.to_string(),
                m.rate.to_string(),
                m.csc.to_string(),
                format.to_owned(),
                m.bitrate_kbps.to_string(),
                m.reference_limit.to_string(),
            ];
            if m.main10 {
                args.push("--main10".into());
            }
            if m.chroma444 {
                args.push("--444".into());
            }
            if m.adaptive {
                args.push("--adaptive".into());
            }
            let env = [
                ("PIULINK_CAPTURE_CURSOR", if cursor_visible { "1" } else { "0" }),
                ("PIULINK_CAPTURE_WAKE", if wake_idle_desktop { "1" } else { "0" }),
                (
                    "PIULINK_NVENC_REALTIME_HAGS",
                    if m.encoder_options.nvenc_realtime_hags { "1" } else { "0" },
                ),
            ];
            let child = spawn_dxgi_sdr_helper(
                &helper,
                &args,
                &env,
                secure_desktop,
                shared.as_ref().map(|s| s.publisher.token()),
                Some(m.encoder_options.nvenc),
            )?;
            let mut capture = Self::launch_child(child, m, source, None, cursor_visible, secure_desktop)?;
            capture.shared = shared;
            return Ok(capture);
        }
        let color = source.color(m);
        let metadata = color.codec();
        let range = if color.full_range { "pc" } else { "tv" };
        let matrix = if metadata.swscale == 1 {
            "bt709"
        } else {
            "smpte170m"
        };
        let mut command = Command::new(crate::codec::ffmpeg_for_backend(executable, m.encoder));
        command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if let EncoderInput::Hardware(vendor) = input {
            vendor.device(&mut command);
        }
        let desktop = source.input(
            &mut command,
            m,
            executable,
            &metadata,
            cursor_visible,
            wake_idle_desktop,
            secure_desktop,
        )?;
        command.args([
            "-an",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:90000",
        ]);
        if let EncoderInput::Hardware(vendor) = input {
            vendor.upload(&mut command);
        } else if matches!(source, DesktopSource::Gdi { .. }) {
            let pix_fmt = crate::codec::pixel_format(m.main10, m.chroma444);
            let filter = format!(
                "scale={w}:{h}:flags=fast_bilinear:force_original_aspect_ratio=decrease:force_divisible_by=2:out_range={range}:out_color_matrix={matrix},format={pix_fmt},pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1",
                w=m.width, h=m.height
            );
            command.args(["-vf", &filter, "-pix_fmt", pix_fmt]);
        } else if m.encoder == Backend::Software && m.codec == Codec::Av1 {
            let format = if m.main10 { "yuv420p10le" } else { "yuv420p" };
            command.args(["-pix_fmt", format]);
        }
        command.args([
            "-color_range",
            &metadata.range.to_string(),
            "-colorspace",
            &metadata.matrix.to_string(),
            "-color_primaries",
            &metadata.primaries.to_string(),
            "-color_trc",
            &metadata.transfer.to_string(),
            "-g",
            &m.fps.to_string(),
            "-b:v",
            &format!("{}k", m.bitrate_kbps),
            "-maxrate",
            &format!("{}k", m.bitrate_kbps),
        ]);
        ensure!(
            m.encoder.configure(
                &mut command, m.codec, m.bitrate_kbps, m.fps, m.reference_limit, m.encoder_options,
            ),
            "selected encoder does not support the requested codec"
        );
        command.args([
            "-map",
            "0:v:0",
            "-stats_mux_pre",
            "pipe:2",
            "-stats_mux_pre_fmt",
            "PLFRAME {size} {key} {pts} {tb}",
            "-flush_packets",
            "1",
            "-f",
            "data",
            "pipe:1",
        ]);
        let mut capture = Self::launch(command, m, source, Some(desktop), cursor_visible, secure_desktop)?;
        if let EncoderInput::Hardware(vendor) = input {
            capture.hardware = Some(vendor);
        }
        Ok(capture)
    }
    fn launch(
        mut command: Command,
        m: Mode,
        source: &DesktopSource,
        desktop: Option<DesktopWorker>,
        cursor_visible: bool,
        secure_desktop: bool,
    ) -> Result<Self> {
        command.stderr(Stdio::piped()).stdout(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = CaptureChild::Local(command.spawn()?);
        Self::launch_child(child, m, source, desktop, cursor_visible, secure_desktop)
    }

    fn launch_child(
        mut child: CaptureChild,
        m: Mode,
        source: &DesktopSource,
        desktop: Option<DesktopWorker>,
        cursor_visible: bool,
        secure_desktop: bool,
    ) -> Result<Self> {
        let mut output = child.take_stdout().context("capture pipe unavailable")?;
        let mut meta = BufReader::new(
            child
                .take_stderr()
                .context("capture metadata unavailable")?,
        );
        let (tx, frames) = crate::capture_queue::channel(3);
        thread::spawn(move || {
            let max = 4092 * (m.packet - 16) - 8;
            loop {
                match EncodedFrame::read(&mut meta, &mut output, max) {
                    Ok(Some(frame)) => {
                        if !tx.push(frame) {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        eprintln!("Reading encoded frame: {error}");
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child,
            last_sent: None,
            rate_request: None,
            desktop,
            shared: None,
            hardware: None,
            cursor_visible,
            secure_desktop,
            source: source.to_owned(),
            output_id: None,
            hdr: None,
            frames,
            first: None,
            clock: None,
        })
    }
}

struct Sender {
    source: std::net::IpAddr,
    timer: crate::network_send::Timer,
    next_frame_start: Instant,
    epoch: Instant,
    last_presentation: Instant,
    seq: u32,
    frame: u32,
    cipher: VideoCipher,
    slab: Vec<u8>,
    uso_supported: Option<bool>,
}

// The FFmpeg subprocess cannot invalidate references or force a picture type
// on a queued frame. Race a fresh encoder's IDR against the active GOP. Keep
// sending the active stream until an independently decodable picture is ready.
#[derive(Default)]
struct Refresh {
    pending: Option<Capture>,
    attempted: Option<Instant>,
    range: Option<(i64, i64)>,
    last_invalidation: Option<u32>,
}
impl Refresh {
    fn invalidate(&mut self, first: i64, last: i64) {
        self.range = Some(match self.range {
            Some((a, b)) if a <= b && first <= last => (a.min(first), b.max(last)),
            Some(_) => (1, 0),
            None => (first, last),
        });
    }

    fn apply_range(&mut self, mode: Mode, active: &mut Capture) {
        let Some((first, last)) = self.range else {
            return;
        };
        if active.native_rate()
            && active.last_sent.is_some()
            && self.last_invalidation == active.last_sent.map(|p| p.wire)
        {
            return;
        }
        self.range = None;
        if let Some((f, l)) = active.last_sent.and_then(|p| p.encoder_range(first, last)) {
            if let Some(pipe) = active.child.stdin_mut() {
                if writeln!(pipe, "invalidate {f} {l}").is_ok() {
                    self.last_invalidation = active.last_sent.map(|p| p.wire);
                    return;
                }
            }
        }
        self.client_request(mode, active);
    }
    fn client_request(&mut self, mode: Mode, active: &mut Capture) {
        if !matches!(active.source, DesktopSource::Native { .. }) {
            self.request(mode, active);
        } else if self.can_request() {
            if let Some(pipe) = active.child.stdin_mut() {
                self.request_native_idr(pipe);
            }
        }
    }
    fn request_native_idr(&mut self, pipe: &mut (impl Write + ?Sized)) {
        self.attempted = Some(Instant::now());
        let _ = writeln!(pipe, "idr");
    }
    fn recover_native_queue(
        &mut self,
        frames: &crate::capture_queue::Receiver,
        pipe: &mut (impl Write + ?Sized),
    ) {
        // After overflow the queue discards every interframe until an IDR arrives.
        // Request it once per gap. The native encoder already coalesces close IDRs.
        if frames.take_keyframe_request() {
            self.request_native_idr(pipe);
        }
    }
    fn can_request(&self) -> bool {
        self.pending.is_none()
            && self.attempted.is_none_or(|t| t.elapsed() >= Duration::from_millis(300))
    }
    fn request(&mut self, mode: Mode, active: &Capture) {
        if !self.can_request() {
            return;
        }
        self.attempted = Some(Instant::now());
        match encoder_path()
            .and_then(|exe| {
                let input = active.shared.as_ref().map(|feed| EncoderInput::Shared(&feed.registry))
                    .or_else(|| active.hardware.map(EncoderInput::Hardware))
                    .unwrap_or_default();
                Capture::spawn(mode, &exe, &active.source, false, active.secure_desktop, input, None)
            })
        {
            Ok(mut next) => {
                next.output_id = active.output_id.clone();
                next.hdr = active.hdr;
                self.pending = Some(next);
            }
            Err(err) => eprintln!("Starting keyframe encoder: {err}"),
        }
    }

    fn poll(&mut self, active: &mut Capture) {
        let Some(next) = self.pending.as_mut() else {
            return;
        };
        match next.frames.try_recv() {
            Ok(au) if au.key => {
                next.first = Some(au);
                std::mem::swap(active, next);
            }
            Ok(_) | Err(mpsc::TryRecvError::Empty)
                if self
                    .attempted
                    .is_some_and(|t| t.elapsed() < CAPTURE_START_TIMEOUT) =>
            {
                return
            }
            _ => {}
        }
        self.pending.take();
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
    let copied = end - start;
    payload[..copied].copy_from_slice(&au[start..end]);
    payload[copied..].fill(0);
}

impl Sender {
    fn send(
        &mut self,
        sock: &UdpSocket,
        to: SocketAddr,
        frame: &EncodedFrame,
        captured: Option<Instant>,
        m: Mode,
    ) -> Result<()> {
        let au = &frame.data;
        self.frame = self
            .frame
            .checked_add(frame.skipped_before)
            .context("frame counter exhausted")?;
        let capacity = m.packet - 16;
        let mut header = [0; 8];
        let idr = frame.key;
        ensure!(
            pl_write_header(
                &mut header,
                au.len(),
                capacity as u32,
                idr,
                frame.recovered,
                captured.map_or(0, |t| t.elapsed().as_micros().min(i64::MAX as u128) as i64)
            ),
            "invalid header"
        );
        let frame_len = header.len() + au.len();
        let packets = frame_len.div_ceil(capacity);
        let layout = crate::video_fec::FrameLayout::new(
            frame_len + 32 * packets,
            capacity + 32,
            m.fec_percentage,
        )
        .context("encoded frame exceeds GameStream limit")?;
        let blocks = layout.blocks;
        let presented = captured
            .unwrap_or(self.next_frame_start)
            .max(self.last_presentation);
        self.last_presentation = presented;
        let elapsed = presented.duration_since(self.epoch).as_nanos();
        let pts = ((elapsed * 90_000 + 500_000_000) / 1_000_000_000) as u32;
        let start = Instant::now().max(self.next_frame_start);
        let block_capacity = layout.source_per_block * capacity;
        let block_starts = (0..frame_len).step_by(block_capacity);
        let source_count = |offset: usize| {
            (frame_len - offset).min(block_capacity).div_ceil(capacity) as u32
        };
        let total_shards = block_starts
            .clone()
            .map(source_count)
            .map(|count| count + layout.repair(count, m.min_fec).0)
            .sum();
        // The legacy pacing limits the sender to a fast LAN. Subdivide each
        // batch so a slower negotiated link doesn't receive a 64 KiB burst.
        let link = crate::network_send::LinkPacing::new(
            capacity + 64 + 28,
            total_shards,
            m.link_kbps,
            m.fps,
        );
        let mut link_due = start;
        let mut pacing = crate::video_sender::Pacing::default();
        ensure!(
            crate::video_sender::pl_pacing_init(&mut pacing, capacity + 32),
            "invalid video shard size"
        );
        let stride = 64 + capacity;
        for (b, offset) in block_starts.enumerate() {
            let count = source_count(offset);
            let (parity, percent) = layout.repair(count, m.min_fec);
            let total = (count + parity) as usize;
            let needed = total * stride;
            if self.slab.len() < needed {
                self.slab.resize(needed, 0);
            }
            for i in 0..count as usize {
                let packet = &mut self.slab[i * stride..(i + 1) * stride];
                pl_video_source(
                    (&mut packet[32..64]).try_into()?,
                    self.seq,
                    i as u32,
                    count,
                    self.frame,
                    b as u8,
                    (blocks - 1) as u8,
                );
                copy_video_payload(&mut packet[64..], offset + i * capacity, &header, au);
            }
            if parity != 0 {
                let mut buffers = [std::ptr::null_mut(); 255];
                let base = self.slab.as_mut_ptr();
                for (i, slot) in buffers[..total].iter_mut().enumerate() {
                    *slot = unsafe { base.add(i * stride + 32) };
                }
                // Each pointer covers a distinct initialized header and payload.
                ensure!(
                    unsafe {
                        crate::recovery::pl_video_encode(
                            buffers.as_ptr(),
                            count,
                            parity,
                            (32 + capacity) as u32,
                        )
                    } == 0,
                    "encoding video repair shards"
                );
            }
            for i in 0..total {
                let packet = &mut self.slab[i * stride..(i + 1) * stride];
                pl_video_shard(
                    (&mut packet[32..64]).try_into()?,
                    self.seq,
                    i as u32,
                    pts,
                    self.frame,
                    count,
                    percent,
                    b as u8,
                    (blocks - 1) as u8,
                );
                let (prefix, ciphertext) = packet.split_at_mut(32);
                ensure!(
                    self.cipher.seal(self.frame, prefix.try_into()?, ciphertext),
                    "video seal failed"
                );
            }
            let uniform_lengths = [stride; 64];
            let mut first = 0;
            for end in 1..=total {
                let mut offset = -1;
                if crate::video_sender::pl_pacing_due(
                    &mut pacing,
                    (end - first) as u32,
                    end == total,
                    &mut offset,
                ) {
                    if offset >= 0 {
                        self.timer
                            .wait_until(start + Duration::from_nanos(offset as u64))?;
                    }
                    let mut batch_start = first;
                    while batch_start < end {
                        let batch_len = (end - batch_start).min(link.batch_size).min(64);
                        self.timer.wait_until(link_due)?;
                        let dispatched = Instant::now();
                        crate::network_send::send_slab(
                            sock,
                            self.source,
                            to,
                            &self.slab[batch_start * stride..(batch_start + batch_len) * stride],
                            stride,
                            &uniform_lengths[..batch_len],
                            &mut self.uso_supported,
                        )?;
                        // Preserve the timeline on short timer overshoots. Limit
                        // catch-up after a long FEC computation to one millisecond.
                        link_due = link_due.max(dispatched - Duration::from_millis(1))
                            + link.interval * batch_len as u32;
                        batch_start += batch_len;
                    }
                    first = end;
                }
            }
            self.seq = self.seq.wrapping_add(count + parity);
        }
        self.next_frame_start = link_due
            .max(start + Duration::from_nanos(crate::video_sender::pl_pacing_end(&pacing) as u64));
        if self.frame == 1 {
            eprintln!(
                "Sent desktop frame 1: {}x{} {}, {packets} data packets, protected={}",
                m.width,
                m.height,
                m.codec.format(),
                layout.percent != 0
            );
        }
        self.frame = self
            .frame
            .checked_add(1)
            .context("frame counter exhausted")?;
        Ok(())
    }
}

struct VideoTxJob {
    completion: Option<mpsc::Sender<()>>,
    to: SocketAddr,
    frame: EncodedFrame,
    captured: Option<Instant>,
    mode: Mode,
}

struct VideoTx {
    tx: Option<mpsc::SyncSender<VideoTxJob>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    error: Arc<std::sync::Mutex<Option<String>>>,
    frame: u32,
    worker: Option<thread::JoinHandle<()>>,
}

impl VideoTx {
    fn spawn(mut sender: Sender, sock: UdpSocket) -> Result<Self> {
        let initial_frame = sender.frame;
        let (tx, rx) = mpsc::sync_channel::<VideoTxJob>(2);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let error = Arc::new(std::sync::Mutex::new(None));
        let worker_error = Arc::clone(&error);
        let worker = thread::Builder::new()
            .name("piulink-video-tx".into())
            .spawn(move || {
                #[cfg(windows)]
                unsafe {
                    let _ = windows_sys::Win32::System::Threading::SetThreadPriority(
                        windows_sys::Win32::System::Threading::GetCurrentThread(),
                        windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST,
                    );
                }
                while !worker_stop.load(Ordering::Acquire) {
                    let Ok(job) = rx.recv() else { break };
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Err(err) = sender.send(&sock, job.to, &job.frame, job.captured, job.mode) {
                        if let Ok(mut slot) = worker_error.lock() {
                            if slot.is_none() {
                                *slot = Some(format!("{err:#}"));
                            }
                        }
                        break;
                    }
                    if let Some(completion) = job.completion {
                        let _ = completion.send(());
                    }
                }
            })
            .context("spawning video transmit worker")?;
        Ok(Self {
            tx: Some(tx),
            stop,
            error,
            frame: initial_frame,
            worker: Some(worker),
        })
    }

    fn next_wire_frame(&self, frame: &EncodedFrame) -> Result<u32> {
        self.frame
            .checked_add(frame.skipped_before)
            .and_then(|v| v.checked_add(1))
            .context("frame counter exhausted")
    }

    fn enqueue(
        &mut self,
        to: SocketAddr,
        frame: EncodedFrame,
        captured: Option<Instant>,
        mode: Mode,
        confirm_send: bool,
    ) -> Result<()> {
        if let Ok(slot) = self.error.lock() {
            if let Some(err) = slot.as_deref() {
                anyhow::bail!("video transmit worker failed: {err}");
            }
        }
        let next = self.next_wire_frame(&frame)?;
        let tx = self.tx.as_ref().context("video transmit worker closed")?;
        let (completion, receipt) = if confirm_send {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        if tx.send(VideoTxJob { to, frame, captured, mode, completion }).is_err() {
            if let Ok(slot) = self.error.lock() {
                if let Some(err) = slot.as_deref() {
                    anyhow::bail!("video transmit worker failed: {err}");
                }
            }
            anyhow::bail!("video transmit worker exited");
        }
        if let Some(receipt) = receipt {
            receipt.recv().context("video transmit worker did not send the frame")?;
        }
        self.frame = next;
        Ok(())
    }
}

impl Drop for VideoTx {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct CaptureRecovery {
    worker: Option<thread::JoinHandle<()>>,
    last_attempt: Option<Instant>,
}

impl CaptureRecovery {
    fn schedule(&mut self, live: &Arc<LiveCapture>, deadline: Instant, display_changed: bool) -> Result<()> {
        let now = Instant::now();
        ensure!(now < deadline, "desktop capture did not recover");
        if self.worker.as_ref().is_none_or(|job| job.is_finished())
            && self.last_attempt.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(300))
        {
            self.last_attempt = Some(now);
            let live = live.clone();
            let attempt_deadline = deadline.min(
                now + Duration::from_secs(if display_changed || secure_desktop_active() {
                    6
                } else {
                    5
                }),
            );
            match thread::Builder::new()
                .name("capture-recovery".into())
                .spawn(move || match live.recover(attempt_deadline, display_changed) {
                    Ok(()) => eprintln!("Desktop capture recovered on the same display"),
                    Err(error) => eprintln!("Reopening desktop capture: {error:#}"),
                })
            {
                Ok(job) => self.worker = Some(job),
                Err(error) => eprintln!("Capture recovery worker could not start: {error}"),
            }
        }
        Ok(())
    }
}

pub fn stream(
    local_ip: std::net::IpAddr,
    audio: crate::media_udp::Endpoint,
    mut audio_route: Option<crate::audio_route::Route>,
    key_id: u32,
    control: Endpoint,
    video: crate::media_udp::Endpoint,
    key: &[u8; 16],
    mut mode: Mode,
    output: Option<&str>,
    capture_method: Option<&str>,
    capture_adapter: Option<&str>,
    input_settings: crate::input::Settings,
    prepared_display: bool,
    desktop: Option<&crate::session::DesktopLease>,
    live: Arc<LiveCapture>,
    changes: mpsc::Receiver<Change>,
    termination: &crate::teardown_watchdog::SessionStop,
    diagnostics: &crate::diagnostics::Diagnostics,
    ping_timeout: Duration,
) -> Result<()> {
    let video_socket = video.socket();
    let mut capture = None;
    let mut capture_generation = 0;
    let mut first_sent = false;
    let mut audio_socket = Some(audio);
    let mut sound = None;
    let mut connected = false;
    let mut input = crate::input::SessionInput::new(input_settings);
    let mut display_switch: Option<thread::JoinHandle<()>> = None;
    let mut capture_recovery = CaptureRecovery::default();
    let mut refresh = Refresh::default();
    let mut rates = rate_control::RateControl::default();
    let mut dest = None;
    let mut _video_qos = None;
    // Arm before input, capture and audio destructors can block on their workers.
    let _teardown = termination.on_teardown();
    let stop = termination.flag();
    let session_started = Instant::now();
    let mut last = crate::session_timeout::Deadline::at(session_started, ping_timeout);
    let mut received_frame = Instant::now();
    let mut last_desktop_check = Instant::now();
    let epoch = Instant::now();
    let loop_timer = crate::network_send::Timer::open()?;
    let sender = Sender {
        source: local_ip,
        timer: crate::network_send::Timer::open()?,
        next_frame_start: epoch,
        epoch,
        last_presentation: epoch,
        seq: 0,
        frame: 1,
        cipher: VideoCipher::new(key).context("invalid video key")?,
        slab: Vec::with_capacity(255 * 1472),
        uso_supported: None,
    };
    let mut video_tx = VideoTx::spawn(
        sender,
        video_socket.try_clone().context("cloning video socket")?,
    )?;
    let feeds = desktop.map(crate::session::DesktopLease::feeds);
    let spawn_prewarm = |gen: u64, prewarm_mode: Mode| {
        let (tx, rx) = mpsc::sync_channel(1);
        let prewarm_output = output.map(str::to_owned);
        let prewarm_method = capture_method.map(str::to_owned);
        let prewarm_adapter = capture_adapter.map(str::to_owned);
        let prewarm_feeds = feeds.cloned();
        thread::Builder::new()
            .name("piulink-capture-prewarm".into())
            .spawn(move || {
                let result = Capture::start_with_notice(
                    prewarm_mode,
                    prewarm_output.as_deref(),
                    prewarm_method.as_deref(),
                    prewarm_adapter.as_deref(),
                    None,
                    true,
                    prewarm_feeds.as_ref(),
                    |_| Ok(()),
                );
                let _ = tx.send(result);
            })
            .ok()
            .map(|_| (gen, rx))
    };
    let mut prewarm: Option<(u64, mpsc::Receiver<Result<(Capture, crate::input::PointerTarget)>>)> =
        match feeds {
            Some(f) => f.try_display_generation()?.map(|g| *g),
            None => Some(0),
        }
        .and_then(|gen| spawn_prewarm(gen, mode));
    let mut cursor = cursor::Session::begin();
    while !stop.load(Ordering::Acquire) && !last.expired() {
        while !stop.load(Ordering::Acquire) {
            let Some(event) = control.poll() else { break };
            match event {
                Incoming::Connected => {
                    connected = true;
                    eprintln!("Control connected");
                }
                Incoming::Disconnected => return Ok(()),
                Incoming::Aborted => anyhow::bail!("control route aborted"),
                Incoming::Packet(mut packet) => {
                    use crate::video_control::VideoRequest;
                    match input.receive_in_place(key, &mut packet)? {
                        Some(VideoRequest::Extension { operation, value }) => {
                            if mode.control_v13 {
                                rates.receive(operation, value, &mut cursor, &control, key)?;
                            }
                        }
                        Some(VideoRequest::Invalidate { first, last }) => {
                            refresh.invalidate(first, last)
                        }
                        Some(VideoRequest::Keyframe) => {
                            if let Some(active) = &mut capture {
                                refresh.client_request(mode, active);
                            }
                        }
                        None => {}
                    }
                }
            }
            last = crate::session_timeout::Deadline::new(ping_timeout);
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        // Skip separately batched input if the route was aborted as we finished
        // draining. SessionInput's destructor still releases held input.
        ensure!(!control.is_aborted(), "control route aborted");
        input.flush_input()?;
        if input.take_cursor_toggle() {
            let visible = cursor::toggle_manually();
            eprintln!("Stream cursor visible: {visible}");
        }
        if let Some(operation) = cursor.take_revoked() {
            rates.reply(operation, 2, &control, key)?;
        }
        if prepared_display {
            // A prepared route has its own authorized display control.
            input.take_display_shortcut();
        } else if first_sent && display_switch.as_ref().is_none_or(|job| job.is_finished()) {
            if let Some((index, change)) = input.take_display_shortcut().and_then(|index| {
                desktop?.begin_capture_change().map(|change| (index, change))
            }) {
                let live = live.clone();
                let worker = thread::Builder::new()
                    .name("display-shortcut".into())
                    .spawn(move || {
                        let result = crate::display::shortcut_output(index).and_then(|output| {
                            live.select(&output)?;
                            change.switched(output);
                            Ok(())
                        });
                        match result {
                            Ok(()) => eprintln!("Display shortcut applied: {index}"),
                            Err(error) => eprintln!("Display shortcut could not switch: {error:#}"),
                        }
                    });
                match worker {
                    Ok(job) => display_switch = Some(job),
                    Err(error) => eprintln!("Display shortcut worker could not start: {error}"),
                }
            }
        }
        input.poll_keyboard()?;
        input.poll_mouse()?;
        input.poll_pointers();
        if connected && first_sent {
            while let Some(feedback) = input.gamepads.feedback() {
                let (kind, bytes, size) = feedback.payload();
                rates.send(kind, &bytes[..size], &control, key)?;
            }
            rates.poll(
                &live,
                capture.as_ref().is_some_and(Capture::native_rate),
                &control,
                key,
            )?;
        }
        if let Some(addr) = video.poll()? {
            if dest.is_none() {
                _video_qos = crate::traffic_qos::Flow::enable(
                    video_socket, addr, crate::traffic_qos::Traffic::Video, mode.video_qos,
                );
            }
            dest = Some(addr);
            last = crate::session_timeout::Deadline::new(ping_timeout);
        }
        if let Some(addr) = dest.filter(|_| connected) {
            let generation_guard = match feeds {
                Some(feeds) => match feeds.try_display_generation()? {
                    Some(guard) => Some(guard),
                    None => {
                        loop_timer.wait_until(Instant::now() + Duration::from_millis(1))?;
                        continue;
                    }
                },
                None => None,
            };
            let display_generation = generation_guard.as_deref().copied().unwrap_or_default();
            if capture.is_none() {
                let mut ready_capture = None;
                if let Some((gen, rx)) = prewarm.take() {
                    if gen == display_generation {
                        match rx.try_recv() {
                            Ok(result) => {
                                let (started, target) = result?;
                                if mode.control_v13 {
                                    rates.hdr(started.hdr, &control, key)?;
                                    control.flush();
                                }
                                ready_capture = Some((started, target));
                            }
                            Err(mpsc::TryRecvError::Empty) => {
                                prewarm = Some((gen, rx));
                                drop(generation_guard);
                                loop_timer.wait_until(Instant::now() + Duration::from_millis(1))?;
                                continue;
                            }
                            Err(mpsc::TryRecvError::Disconnected) => {}
                        }
                    } else if let Some(respawned) = spawn_prewarm(display_generation, mode) {
                        prewarm = Some(respawned);
                        drop(generation_guard);
                        loop_timer.wait_until(Instant::now() + Duration::from_millis(1))?;
                        continue;
                    }
                } else if let Some(respawned) = spawn_prewarm(display_generation, mode) {
                    prewarm = Some(respawned);
                    drop(generation_guard);
                    loop_timer.wait_until(Instant::now() + Duration::from_millis(1))?;
                    continue;
                }
                let (started, target) = match ready_capture {
                    Some(pair) => pair,
                    None => Capture::start_with_notice(
                        mode,
                        output,
                        capture_method,
                        capture_adapter,
                        None,
                        true,
                        feeds,
                        |hdr| {
                            rates.hdr(hdr, &control, key)?;
                            control.flush();
                            Ok(())
                        },
                    )?,
                };
                input.select_target(target)?;
                capture = Some(started);
                capture_generation = display_generation;
                if let Some(route) = audio_route.take() {
                    sound = crate::audio::Worker::start(
                        audio_socket.take().context("missing audio socket")?,
                        key,
                        key_id,
                        mode.audio_ms,
                        mode.audio_bps,
                        mode.audio_layout,
                        route,
                        mode.audio_qos,
                        crate::session_timeout::Deadline::at(session_started, ping_timeout),
                    )
                    .map_err(|e| eprintln!("Audio: worker could not start: {e}"))
                    .ok();
                } else {
                    eprintln!("Audio: disabled by stream_audio");
                }
                received_frame = Instant::now();
            }
            if let Some(Err(error)) = sound.as_mut().map(crate::audio::Worker::check) {
                eprintln!("Audio: worker stopped: {error}");
                sound = None;
            }
            let capture = capture.as_mut().unwrap();
            match changes.try_recv() {
                Ok(Change::Rate { request, reply }) => {
                    if capture_generation == display_generation {
                        refresh = Refresh::default();
                        capture.request_rate(request, reply);
                    } else {
                        let _ = reply.send(Err(anyhow::anyhow!("desktop capture is being rebuilt")));
                    }
                }
                Ok(Change::Replace(change)) => change.apply(display_generation, |mut next, target, next_mode| {
                    ensure!(!stop.load(Ordering::Acquire), "session ended");
                    let keyframe = next.first.take().context("missing switch keyframe")?;
                    let captured = next.presentation_time(keyframe.pts);
                    if next_mode.control_v13 && next.hdr != capture.hdr {
                        rates.hdr(next.hdr, &control, key)?;
                        control.flush();
                    }
                    let next_wire = video_tx.next_wire_frame(&keyframe)?;
                    let target_update = keyframe.target_update;
                    next.sent(&keyframe, next_wire);
                    video_tx.enqueue(addr, keyframe, captured, next_mode, true)?;
                    if let Some(kbps) = target_update {
                        rates.reply(1, kbps, &control, key)?;
                    }
                    mode = next_mode;
                    refresh = Refresh::default();
                    *capture = next;
                    input.select_target(target)?;
                    received_frame = Instant::now();
                    if capture_generation != display_generation {
                        eprintln!("Desktop capture replaced after display settings changed");
                        capture_generation = display_generation;
                    }
                    Ok(())
                })?,
                Err(_) => {}
            }
            if last_desktop_check.elapsed() >= Duration::from_millis(250) {
                last_desktop_check = Instant::now();
                let now_secure = secure_desktop_active();
                if capture.secure_desktop != now_secure {
                    crate::display_power::wake();
                    let _ = crate::secure_input_client::wake_display();
                    capture_recovery.schedule(&live, Instant::now() + Duration::from_secs(8), true)?;
                }
            }
            if capture_generation != display_generation {
                capture_recovery.schedule(&live, received_frame + Duration::from_secs(8), true)?;
                drop(generation_guard);
                loop_timer.wait_until(Instant::now() + Duration::from_millis(1))?;
                continue;
            }
            if capture
                .rate_request
                .as_ref()
                .is_some_and(|(_, started, _)| started.elapsed() >= Duration::from_secs(4))
            {
                // A late driver reply cannot change the live session after failure.
                let _ = capture.child.kill();
                capture.rate_request.take();
                capture.first = None;
                refresh.request(mode, capture);
            }
            refresh.poll(capture);
            capture.sync_cursor();
            refresh.apply_range(mode, capture);
            if capture.native_rate() {
                if let Some(pipe) = capture.child.stdin_mut() {
                    refresh.recover_native_queue(&capture.frames, pipe);
                }
            } else if refresh.can_request() && capture.frames.take_keyframe_request() {
                refresh.request(mode, capture);
            }
            match capture
                .first
                .take()
                .map_or_else(|| capture.frames.try_recv(), Ok)
            {
                Ok(frame) => {
                    let captured = capture.presentation_time(frame.pts);
                    let next_wire = video_tx.next_wire_frame(&frame)?;
                    let rate_ack = frame.rate_ack;
                    let target_update = frame.target_update;
                    let is_key = frame.key;
                    capture.sent(&frame, next_wire);
                    video_tx.enqueue(addr, frame, captured, mode, !first_sent)?;
                    if let Some(ack) = rate_ack {
                        if capture.rate_request.is_some() {
                            capture.rate_applied(ack, &mut mode)?;
                        }
                    }
                    if let Some(kbps) = target_update {
                        rates.reply(1, kbps, &control, key)?;
                    }
                    if !first_sent {
                        live.initialized(
                            capture.output_id.as_deref(), mode, capture_method, capture_adapter, feeds,
                        );
                        first_sent = true;
                        if let Some(desktop) = desktop {
                            desktop.first_frame_sent();
                        }
                        diagnostics.record(crate::diagnostics::Event::FirstVideoFrameSent);
                    }
                    if refresh.pending.is_some() && is_key {
                        refresh.pending.take();
                    }
                    received_frame = Instant::now();
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let wait = Duration::from_secs(if secure_desktop_active() { 15 } else { 8 });
                    let deadline = received_frame + wait;
                    if !first_sent || capture.output_id.is_none() {
                        ensure!(Instant::now() < deadline, "desktop capture did not recover");
                        refresh.request(mode, capture);
                    } else {
                        capture_recovery.schedule(&live, deadline, false)?;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // WGC may emit nothing on a completely stationary desktop.
                    // Obtain a fresh keyframe before the client's video timeout.
                    if capture.rate_request.is_none()
                        && received_frame.elapsed() >= Duration::from_secs(3)
                    {
                        refresh.request(mode, capture);
                    }
                    let timeout = Duration::from_secs(if secure_desktop_active() { 15 } else { 10 });
                    ensure!(
                        received_frame.elapsed() < timeout,
                        "desktop capture timed out"
                    );
                }
            }
        }
        loop_timer
            .wait_until(Instant::now() + Duration::from_micros(500))?;
    }
    if connected && stop.load(Ordering::Acquire) {
        // GameStream's graceful termination reason is big endian inside the control record.
        let reason = 0x80030023_u32.to_be_bytes();
        if let Err(error) = rates.send(0x0109, &reason, &control, key) {
            eprintln!("Control termination could not be sent: {error}");
        }
        control.flush();
    }
    Ok(())
}

#[cfg(test)]
pub(crate) const TEST_STEREO_SDP: &str = "a=x-nv-audio.surround.channelMask:3\r\na=x-nv-audio.surround.AudioQuality:0\r\na=x-nv-video[0].maxNumReferenceFrames:1\r\na=x-nv-video[0].videoEncoderSlicesPerFrame:1\r\na=x-nv-vqos[0].bw.maximumBitrateKbps:8000\r\na=x-nv-vqos[0].bitStreamFormat:0\r\na=x-ss-general.encryptionEnabled:7\r\na=x-nv-aqos.packetDuration:5\r\na=x-nv-audio.surround.numChannels:2\r\na=x-nv-video[0].clientViewportWd:1280\r\na=x-nv-video[0].clientViewportHt:720\r\na=x-nv-video[0].maxFPS:30\r\na=x-nv-video[0].encoderCscMode:3\r\na=x-nv-video[0].packetSize:1024\r\n";

#[cfg(test)]
mod tests {
    use super::{TEST_STEREO_SDP as SDP, *};

    #[test]
    fn video_tx_confirms_socket_write_before_committing_keyframe() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = UdpSocket::bind("127.0.0.1:0").unwrap();
        target.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let epoch = Instant::now();
        let sender = Sender {
            source: socket.local_addr().unwrap().ip(),
            timer: crate::network_send::Timer::open().unwrap(),
            next_frame_start: epoch,
            epoch,
            last_presentation: epoch,
            seq: 0,
            frame: 1,
            cipher: VideoCipher::new(&[0u8; 16]).unwrap(),
            slab: Vec::new(),
            uso_supported: None,
        };
        let mut tx = VideoTx::spawn(sender, socket).unwrap();
        let mode = Mode::from_sdp(SDP, None, None).unwrap();
        let frame = || EncodedFrame {
            data: vec![0, 0, 1, 0x65, 1],
            key: true,
            recovered: false,
            native_index: None,
            skipped_before: 0,
            pts: None,
            rate_ack: None,
            target_update: None,
        };
        tx.enqueue(target.local_addr().unwrap(), frame(), None, mode, true).unwrap();
        assert!(target.recv(&mut [0u8; 1472]).unwrap() > 0);
        let previous = tx.frame;
        assert!(tx.enqueue("[::1]:1".parse().unwrap(), frame(), None, mode, true).is_err());
        assert_eq!(tx.frame, previous);
    }

    #[test]
    fn native_queue_overflow_requests_one_idr_during_client_cooldown() {
        let (producer, frames) = crate::capture_queue::channel(1);
        let frame = |key| EncodedFrame {
            data: vec![0],
            key,
            recovered: false,
            native_index: None,
            skipped_before: 0,
            pts: None,
            rate_ack: None,
            target_update: None,
        };
        let mut control = vec![];
        let mut refresh = Refresh::default();
        refresh.request_native_idr(&mut control);
        producer.push(frame(true));
        producer.push(frame(false));
        assert!(!refresh.can_request());
        refresh.recover_native_queue(&frames, &mut control);
        producer.push(frame(false));
        refresh.recover_native_queue(&frames, &mut control);
        assert_eq!(control, b"idr\nidr\n");
        producer.push(frame(true));
        assert_eq!(frames.try_recv().unwrap().skipped_before, 3);
    }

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

    #[test]
    fn announce_failure_statuses_are_typed_and_keep_unsupported_at_461() {
        assert_eq!(announce_failure_code(&anyhow::Error::new(AnnounceFailure::BadRequest)), 400);
        assert_eq!(announce_failure_code(&anyhow::Error::new(AnnounceFailure::Forbidden)), 403);
        assert_eq!(announce_failure_code(&anyhow::anyhow!("unsupported codec")), 461);
    }

    #[test]
    #[ignore = "requires a Windows desktop, NVENC and FFmpeg with trace_headers"]
    fn h264_sequence_respects_announced_reference_limit() {
        let dir = tempfile::tempdir().unwrap();
        let sample = dir.path().join("desktop.h264");
        for limit in [1, 3] {
            let sdp = SDP.replace(
                "maxNumReferenceFrames:1",
                &format!("maxNumReferenceFrames:{limit}"),
            );
            let mode = Mode::from_sdp(&sdp, None, None).unwrap();
            let (mut capture, _) = Capture::start(mode, None, Some("wgc"), None, None, None).unwrap();
            assert!(matches!(capture.source, DesktopSource::Native { .. }));
            std::fs::write(&sample, capture.first.take().unwrap().data).unwrap();
            drop(capture);
            let result = Command::new(encoder_path().unwrap())
                .args(["-hide_banner", "-f", "h264", "-i"])
                .arg(&sample)
                .args(["-c:v", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(result.status.success());
            let log = String::from_utf8_lossy(&result.stderr);
            for field in ["max_num_ref_frames", "max_dec_frame_buffering"] {
                let mut observed = log
                    .lines()
                    .filter(|line| line.split_whitespace().any(|word| word == field))
                    .map(|line| {
                        line.split_whitespace()
                            .last()
                            .unwrap()
                            .parse::<u32>()
                            .unwrap()
                    });
                let first = observed.next().expect("missing H.264 header field");
                assert_eq!(first, limit);
                assert!(observed.all(|value| value == first));
                println!("H264_REFERENCE_LIMIT {limit} {field} {first}");
            }
        }
    }

    #[test]
    #[ignore = "requires an HDR desktop on output 0, NVENC AV1 and the installed capture helper"]
    fn native_av1_sequence_header_carries_negotiated_sdr_colors() {
        let dir = tempfile::tempdir().unwrap();
        let sample = dir.path().join("desktop.obu");
        for csc in 0..4 {
            let sdp = SDP
                .replace("encoderCscMode:3", &format!("encoderCscMode:{csc}"))
                .replace("Format:0", "Format:2");
            let mode = Mode::from_sdp(&sdp, None, None).unwrap();
            let (mut capture, _) = Capture::start(mode, None, Some("ddx"), None, None, None).unwrap();
            assert!(matches!(
                capture.source,
                DesktopSource::Duplication { .. }
                    | DesktopSource::Native {
                        method: "scrgb",
                        ..
                    }
            ));
            let frame = capture.first.take().unwrap();
            drop(capture);
            std::fs::write(&sample, frame.data).unwrap();
            let result = Command::new(encoder_path().unwrap())
                .args(["-hide_banner", "-f", "obu", "-i"])
                .arg(&sample)
                .args(["-c:v", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(result.status.success());
            let log = String::from_utf8_lossy(&result.stderr);
            let standard = if csc < 2 { 6 } else { 1 };
            for (field, value) in [
                ("color_primaries", standard),
                ("transfer_characteristics", standard),
                ("matrix_coefficients", standard),
                ("color_range", csc & 1),
            ] {
                let values: Vec<_> = log
                    .lines()
                    .filter(|l| l.split_whitespace().any(|s| s == field))
                    .map(|l| l.split_whitespace().last().unwrap())
                    .collect();
                assert!(
                    !values.is_empty() && values.iter().all(|&v| v == value.to_string()),
                    "CSC {csc}: {field} = {values:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and the bundled FFmpeg"]
    fn refresh_starts_a_decodable_gop_on_the_selected_desktop() {
        let mode = Mode::from_sdp(
            &SDP.replace("encoderCscMode:3", "encoderCscMode:2"),
            None,
            None,
        )
        .unwrap();
        let (mut capture, _) = Capture::start(mode, None, None, None, None, None).unwrap();
        assert!(capture.first.take().unwrap().key);
        let old_pid = capture.child.id();
        let mut refresh = Refresh::default();
        refresh.request(mode, &capture);
        let pending = refresh.pending.as_ref().unwrap().child.id();
        refresh.request(mode, &capture);
        assert_eq!(refresh.pending.as_ref().unwrap().child.id(), pending);
        let deadline = Instant::now() + Duration::from_secs(3);
        while capture.child.id() == old_pid && Instant::now() < deadline {
            refresh.poll(&mut capture);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(capture.child.id(), pending);
        assert!(capture.first.take().unwrap().key);
        let next = capture.frames.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!next.key);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop, WGC and native NVENC"]
    fn saturated_desktop_capture_resumes_with_an_independent_picture() {
        for format in ["1", "2"] {
            let mode = Mode::from_sdp(
                &SDP.replace("bitStreamFormat:0", &format!("bitStreamFormat:{format}"))
                    .replace("encoderCscMode:3", "encoderCscMode:2"),
                None,
                None,
            )
            .unwrap();
            let (mut capture, _) = Capture::start(mode, None, Some("wgc"), None, None, None).unwrap();
            assert!(capture.native_rate());
            let first = capture.first.take().unwrap();
            assert!(first.key);

            // Let the real encoder fill the queue without advancing the sender.
            let deadline = Instant::now() + Duration::from_secs(2);
            while !capture.frames.take_keyframe_request() {
                assert!(Instant::now() < deadline, "capture queue did not overflow");
                thread::sleep(Duration::from_millis(5));
            }
            let mut refresh = Refresh::default();
            let requested = Instant::now();
            refresh.client_request(mode, &mut capture);
            let key = capture.frames.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(key.key);
            assert!(key.skipped_before >= 4);
            let following = capture.frames.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(!following.key && following.skipped_before == 0);
            assert_eq!(
                following.native_index,
                key.native_index.map(|index| index + 1)
            );
            let recovery_ms = requested.elapsed().as_millis();

            // A fresh decoder must decode both pictures without any of the discarded GOP.
            let demuxer = if mode.codec == Codec::Av1 { "obu" } else { "hevc" };
            let mut decoder = Command::new(encoder_path().unwrap())
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-xerror",
                    "-f",
                    demuxer,
                    "-i",
                    "pipe:0",
                    "-frames:v",
                    "2",
                    "-f",
                    "framemd5",
                    "pipe:1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            {
                let mut input = decoder.stdin.take().unwrap();
                input.write_all(&key.data).unwrap();
                input.write_all(&following.data).unwrap();
            }
            let decoded = decoder.wait_with_output().unwrap();
            assert!(
                decoded.status.success(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            let digest = String::from_utf8(decoded.stdout).unwrap();
            assert!(digest.contains("1280x720"));
            assert_eq!(
                digest.lines().filter(|line| line.starts_with("0,")).count(),
                2
            );
            eprintln!(
                "{} recovered after {} discarded frames in {recovery_ms} ms",
                mode.codec.format(),
                key.skipped_before,
            );
        }
    }

    #[test]
    #[ignore = "requires the Windows desktop and packaged HEVC codecs"]
    fn hevc_hardware_and_software_produce_decodable_access_units() {
        use std::io::Write;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let mode = Mode::from_sdp(&SDP.replace("Format:0", "Format:1"), None, None).unwrap();
        let exe = encoder_path().unwrap();
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let output = unsafe {
            factory
                .EnumAdapters1(0)
                .unwrap()
                .EnumOutputs(0)
                .unwrap()
                .GetDesc()
        }
        .unwrap();
        for (encoder, main10, chroma444) in [
            (Backend::Nvenc, false, false),
            (Backend::Software, false, false),
            (Backend::Software, false, true),
            (Backend::Software, true, false),
            (Backend::Software, true, true),
        ] {
            let mut mode = mode;
            mode.encoder = encoder;
            mode.main10 = main10;
            mode.chroma444 = chroma444;
            let capture = Capture::spawn(
                mode,
                &exe,
                &DesktopSource::GraphicsCapture {
                    index: 0,
                    monitor: output.Monitor.0 as usize,
                    color: WgcMode::Sdr,
                },
                false,
                false,
                EncoderInput::Standard,
                None,
            )
            .unwrap();
            let first = capture.frames.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(first.key && mode.codec.random_access(&first.data));
            if encoder == Backend::Software && !chroma444 && !main10 {
                let first_payload = &first.data[..first.data.len().min(mode.packet as usize - 24)];
                assert!(
                    first_payload.windows(5).any(|nal| {
                        nal[..3] == [0, 0, 1]
                            && crate::annexb::header_kind(nal[3], true)
                                == crate::annexb::Kind::Reference
                    }),
                    "HEVC keyframe has no picture start in its first video payload"
                );
            }
            let mut bytes = first.data;
            bytes.extend(
                capture
                    .frames
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .data,
            );
            let mut decoder = Command::new(&exe)
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "hevc",
                    "-i",
                    "pipe:0",
                    "-frames:v",
                    "2",
                    "-f",
                    "framemd5",
                    "pipe:1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            decoder.stdin.take().unwrap().write_all(&bytes).unwrap();
            let result = decoder.wait_with_output().unwrap();
            assert!(result.status.success());
            let frames = String::from_utf8(result.stdout).unwrap();
            assert!(frames.contains("1280x720"));
            let sizes: Vec<_> = frames
                .lines()
                .filter(|s| s.starts_with("0,"))
                .map(|line| line.split(',').nth(4).unwrap().trim().parse::<u32>().unwrap())
                .collect();
            let size = mode.width * mode.height * 3 / if chroma444 { 1 } else { 2 };
            let size = if main10 { size * 2 } else { size };
            assert_eq!(sizes, [size, size]);
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop, AV1 NVENC and the shipped codecs"]
    fn av1_recovers_from_unavailable_graphics_capture_at_the_negotiated_size() {
        use std::io::Write;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let output = unsafe {
            factory
                .EnumAdapters1(0)
                .unwrap()
                .EnumOutputs(0)
                .unwrap()
                .GetDesc()
        }
        .unwrap();
        let mode = Mode::from_sdp(
            &SDP.replace("Format:0", "Format:2")
                .replace("ViewportHt:720", "ViewportHt:800"),
            None,
            None,
        )
        .unwrap();
        let exe = encoder_path().unwrap();
        let mut capture = Capture::try_sources(
            mode,
            &exe,
            &[
                &DesktopSource::Native {
                    method: "wgc",
                    index: 0,
                    monitor: 0,
                },
                &DesktopSource::GraphicsCapture {
                    index: 0,
                    monitor: 0,
                    color: WgcMode::Sdr,
                },
                &DesktopSource::Gdi {
                    monitor: output.Monitor.0 as usize,
                    name: output.DeviceName,
                },
            ],
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert!(matches!(capture.source, DesktopSource::Gdi { .. }));
        let first = capture.first.take().unwrap();
        assert!(first.key);
        let mut decoder = Command::new(exe)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "obu",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "framemd5",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        decoder
            .stdin
            .take()
            .unwrap()
            .write_all(&first.data)
            .unwrap();
        let result = decoder.wait_with_output().unwrap();
        assert!(result.status.success());
        assert!(String::from_utf8(result.stdout)
            .unwrap()
            .contains("1280x800"));
    }

    #[test]
    fn accepts_encrypted_avc_and_rejects_unsupported_offers() {
        let mode = Mode::from_sdp(SDP, None, None).unwrap();
        assert_eq!(mode.min_fec, 0);
        let hdr_avc = format!("{SDP}a=x-nv-video[0].dynamicRangeMode:1\r\n");
        assert!(Mode::from_sdp(&hdr_avc, None, None).is_err());
        let software_sdr = Selection {
            backend: Backend::Software,
            support: crate::codec_support::CodecSupport {
                hevc: 2,
                ..crate::codec_support::CodecSupport::AVC_ONLY
            },
        };
        let hevc = SDP.replace("Format:0", "Format:1");
        let selected = Mode::negotiate(
            &hevc,
            None,
            None,
            software_sdr,
            crate::stream_budget::DEFAULT_FEC_PERCENT,
        )
        .unwrap();
        assert_eq!(selected.encoder, Backend::Software);
        let hdr_hevc = hdr_avc.replace("Format:0", "Format:1");
        assert!(Mode::negotiate(
            &hdr_hevc,
            None,
            None,
            software_sdr,
            crate::stream_budget::DEFAULT_FEC_PERCENT,
        )
        .is_err());
        let av1 = SDP.replace("Format:0", "Format:2");
        assert!(Mode::negotiate(
            &av1,
            None,
            None,
            software_sdr,
            crate::stream_budget::DEFAULT_FEC_PERCENT,
        )
        .is_err());
        let invalid_chroma = format!("{SDP}a=x-ss-video[0].chromaSamplingType:2\r\n");
        assert!(Mode::from_sdp(&invalid_chroma, None, None).is_err());
        let negotiated = format!("{SDP}a=x-nv-vqos[0].fec.minRequiredFecPackets:2\r\n");
        assert_eq!(Mode::from_sdp(&negotiated, None, None).unwrap().min_fec, 2);
        assert!(
            Mode::from_sdp(&negotiated.replace("Packets:2", "Packets:-1"), None, None).is_err()
        );
        assert!(mode.check_launch(Some("1280x720x30")).is_ok());
        assert!(mode.check_launch(Some("1280x720x60")).is_err());
        assert_eq!(
            (mode.width, mode.height, mode.fps, mode.packet),
            (1280, 720, 30, 1024)
        );
        for (from, to) in [
            ("Enabled:7", "Enabled:3"),
            ("Format:0", "Format:3"),
            ("Wd:1280", "Wd:1279"),
            ("Size:1024", "Size:16"),
            ("maxFPS", "missing"),
        ] {
            assert!(Mode::from_sdp(&SDP.replace(from, to), None, None).is_err());
        }
    }

    #[test]
    fn announce_checks_444_at_the_requested_bit_depth() {
        let mut probe = crate::encoder_policy::Probe {
            avc: true, hevc: 3, av1: 3,
            yuv444: [true; 3], ..Default::default()
        };
        let select = |probe| crate::encoder_policy::select(Some("nvenc"), 0, 0, |_| probe).unwrap();
        for (codec, sdr_flag, hdr_flag) in [(1, 0x80000, 0x100000), (2, 0x200000, 0x400000)] {
            let encoder = select(probe);
            assert_ne!(encoder.support.flags() & sdr_flag, 0);
            assert_eq!(encoder.support.flags() & hdr_flag, 0);
            let base = SDP.replace("Format:0", &format!("Format:{codec}"));
            let hdr = "a=x-nv-general.useReliableUdp:13\r\na=x-nv-video[0].dynamicRangeMode:1\r\n";
            let chroma = "a=x-ss-video[0].chromaSamplingType:1\r\n";
            let negotiate = |offer: &str, selection| {
                Mode::negotiate(offer, None, None, selection, crate::stream_budget::DEFAULT_FEC_PERCENT)
            };
            assert!(negotiate(&format!("{base}{chroma}"), encoder).is_ok());
            assert!(negotiate(&format!("{base}{hdr}"), encoder).is_ok());
            let combined = format!("{base}{hdr}{chroma}");
            assert!(negotiate(&combined, encoder).is_err());
            probe.yuv444_10[codec] = true;
            let encoder = select(probe);
            assert_ne!(encoder.support.flags() & hdr_flag, 0);
            assert!(negotiate(&combined, encoder).is_ok());
        }
    }

    #[test]
    fn configured_fec_percentage_drives_repair_and_live_link_budget() {
        let encoder = || Selection {
            backend: Backend::Nvenc,
            support: crate::codec_support::CodecSupport::AVC_ONLY,
        };
        let default = Mode::negotiate(
            SDP,
            None,
            None,
            encoder(),
            crate::stream_budget::DEFAULT_FEC_PERCENT,
        )
        .unwrap();
        assert_eq!(default.fec_percentage, 20);

        let configured = format!("{SDP}a=x-ml-video.configuredBitrateKbps:45000\r\n");
        for (percentage, expected_link) in [(80, 18_096), (81, 18_196), (255, 35_596)] {
            let mut mode = Mode::negotiate(SDP, None, None, encoder(), percentage).unwrap();
            assert_eq!(mode.fec_percentage, percentage);
            let layout = crate::video_fec::FrameLayout::new(
                10 * 1024,
                1024,
                mode.fec_percentage,
            )
                .expect("configured percentage is supported");
            assert_eq!(layout.percent, percentage);
            assert_eq!(
                layout.repair(10, 0),
                ((10 * mode.fec_percentage).div_ceil(100), mode.fec_percentage)
            );
            mode.set_bitrate(10_000);
            assert_eq!(mode.link_kbps, expected_link);

            let negotiated = Mode::negotiate(
                &configured,
                None,
                None,
                encoder(),
                percentage,
            )
            .unwrap();
            let expected = crate::announce::pl_announced_bitrate(45_000, percentage as i32, false, 2);
            assert_eq!(negotiated.bitrate_kbps, expected as u32);
        }

        for invalid in [0, 256] {
            assert!(Mode::negotiate(SDP, None, None, encoder(), invalid).is_err());
        }
    }
}
