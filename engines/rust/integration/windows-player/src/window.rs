use crate::{
    chrome::{self, Button, Chrome},
    compact::CompactWindow,
    frame_pacing::FramePacer,
    ipc::{Bridge, MicrophoneState, MicrophoneStatus},
    loading::Phase as WaitPhase,
    mappings::{self, KeyMap},
    mouse::{AbsoluteClip, RelativeMouse},
    pads::Pads,
    performance::Performance,
    stats_hud::StatsHud,
    stream_bar,
    system_keys::{Policy as SystemKeyPolicy, SystemKeys, SYSTEM_KEY},
    virtual_pad::{VirtualPad, VirtualPadInput},
};
use piulink_windows_player::{
    play, BitrateController, BitrateSample, Codec, Decoder, Input, Nv12Frame, P010Frame,
    Packed444Format, Packed444Frame, PlaybackHooks, SetupRequest, StartupPhase, VideoColor,
    VideoProfile, VideoSurface,
};
use serde::Deserialize;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io::{self, BufRead, Read},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{Dwm::DwmDefWindowProc, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{
            GetDpiForSystem, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Input::KeyboardAndMouse::{
            GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
            TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE, VK_F11, VK_F4,
            VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
            VK_RWIN, VK_SHIFT,
        },
        WindowsAndMessaging::*,
    },
};
use zeroize::{Zeroize, Zeroizing};

mod local_clipboard;

const NEW_FRAME: u32 = WM_APP + 1;
const SESSION_ENDED: u32 = WM_APP + 2;
const STARTUP_PHASE: u32 = WM_APP + 3;
const SPINNER: usize = 1;
const FINISH_FOR_RECONNECT: usize = 2;
const MOUSE_LEAVE: u32 = 0x02a3;
const MAX_CONFIG: u64 = 16 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    endpoint: String,
    peer_address: Option<String>,
    rtsp_url: String,
    ri_key: [u8; 16],
    ri_key_id: i32,
    width: u32,
    height: u32,
    fps: u16,
    codec: String,
    server_codec_modes: Option<u32>,
    bitrate_kbps: u32,
    bitrate_ceiling_kbps: Option<u32>,
    #[serde(default)]
    auto_bitrate: bool,
    #[serde(default)]
    hold_quality_on_loss: bool,
    audio_channels: u8,
    display_mode: String,
    enable_vsync: Option<bool>,
    desktop_mouse_mode: bool,
    app_version: Option<String>,
    hdr: bool,
    #[serde(default)]
    enable_yuv444: bool,
    #[serde(default)]
    show_performance_overlay: bool,
    #[serde(default)]
    show_virtual_gamepad: bool,
    #[serde(default)]
    capture_system_keys: String,
    #[serde(default)]
    frame_pacing: bool,
    #[serde(default)]
    color_range: String,
    #[serde(default)]
    mute_on_focus_loss: bool,
    #[serde(default)]
    background_gamepad: bool,
    #[serde(default)]
    swap_gamepad_face_buttons: bool,
    #[serde(default)]
    multi_controller: bool,
    #[serde(default)]
    gamepad_deadzone_percent: u8,
}

impl Config {
    fn read() -> io::Result<Self> {
        let mut line = Zeroizing::new(Vec::new());
        io::stdin()
            .lock()
            .take(MAX_CONFIG + 1)
            .read_until(b'\n', &mut line)?;
        if line.len() > MAX_CONFIG as usize || !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid private player configuration",
            ));
        }
        serde_json::from_slice(&line).map_err(io::Error::other)
    }

    fn target(&self) -> io::Result<SocketAddr> {
        if let Some(address) = &self.peer_address {
            return address
                .parse()
                .or_else(|_| {
                    address
                        .parse::<IpAddr>()
                        .map(|ip| SocketAddr::new(ip, 47989))
                })
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "Invalid verified media peer")
                });
        }
        if let Ok(endpoint) = self.endpoint.parse() {
            return Ok(endpoint);
        }
        let host = self.endpoint.trim_matches(['[', ']']);
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, 47989));
        }
        (host, 47989).to_socket_addrs()?.next().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "Media peer address was unavailable",
            )
        })
    }

    fn setup(&self) -> io::Result<SetupRequest<'_>> {
        let hevc_hw =
            Decoder::supports_hardware(Codec::Hevc, self.width, self.height, self.fps);
        let codec = resolve_video_codec(
            &self.codec,
            self.server_codec_modes,
            self.hdr,
            self.enable_yuv444,
            hevc_hw,
        )?;
        let mut version = [7, 1, 450, -1];
        if let Some(value) = &self.app_version {
            if value.split('.').count() == 3 {
                version[3] = 0;
            }
            for (segment, component) in value.split('.').zip(&mut version) {
                if let Ok(parsed) = segment.parse() {
                    *component = parsed;
                }
            }
        }
        let peer = self.target()?;
        let local = match peer.ip() {
            IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
            IpAddr::V6(ip) => {
                ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local()
            }
        };
        Ok(SetupRequest {
            peer,
            session_url: &self.rtsp_url,
            key: &self.ri_key,
            key_id: self.ri_key_id as u32,
            version,
            width: self.width,
            height: self.height,
            fps: self.fps,
            codec,
            bitrate_kbps: self.bitrate_kbps,
            channels: self.audio_channels,
            local,
            full_color_range: self.color_range == "full",
            hdr: self.hdr,
            yuv444: self.enable_yuv444,
            server_codec_modes: self.server_codec_modes,
        })
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        self.ri_key.zeroize();
        self.ri_key_id.zeroize();
        self.rtsp_url.zeroize();
    }
}

type FrameSlot = Arc<Mutex<Option<Arc<Picture>>>>;

struct Picture {
    width: u32,
    height: u32,
    serial: u64,
    bytes: Vec<u8>,
    format: PictureFormat,
    bitmap: OnceLock<Bitmap>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PictureFormat {
    Nv12,
    P010,
    Chroma444(Packed444Format),
}

impl PictureFormat {
    fn hdr(self) -> bool {
        matches!(self, Self::P010 | Self::Chroma444(Packed444Format::Y410))
    }

    fn color(self, full: bool) -> VideoColor {
        match (self, full) {
            (Self::Nv12, false) => VideoColor::Bt709Limited,
            (Self::Nv12, true) => VideoColor::Bt709Full,
            (Self::P010, _) => VideoColor::Hdr10,
            (Self::Chroma444(Packed444Format::Ayuv), false) => VideoColor::Bt709Limited444,
            (Self::Chroma444(Packed444Format::Ayuv), true) => VideoColor::Bt709Full444,
            (Self::Chroma444(Packed444Format::Y410), _) => VideoColor::Hdr10444,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ChromeLayout {
    client: [i32; 4],
    viewport: [i32; 4],
    target: Option<[i32; 4]>,
    overlays: [Option<[i32; 4]>; 3],
    fullscreen: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct GpuPresentKey {
    serial: u64,
    target: [i32; 4],
    overlays: [Option<[i32; 4]>; 3],
    monitor: isize,
}

fn rect_key(r: RECT) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}

struct PaintBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Default for PaintBuffer {
    fn default() -> Self {
        Self {
            dc: null_mut(),
            bitmap: null_mut(),
            previous: null_mut(),
            width: 0,
            height: 0,
        }
    }
}

impl PaintBuffer {
    unsafe fn acquire(&mut self, target_dc: HDC, width: i32, height: i32) -> HDC {
        if width <= 0 || height <= 0 {
            return target_dc;
        }
        if self.dc.is_null() || self.width != width || self.height != height {
            self.release();
            let mem_dc = CreateCompatibleDC(target_dc);
            if mem_dc.is_null() {
                return target_dc;
            }
            let bmp = CreateCompatibleBitmap(target_dc, width, height);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                return target_dc;
            }
            let previous = SelectObject(mem_dc, bmp);
            self.dc = mem_dc;
            self.bitmap = bmp;
            self.previous = previous;
            self.width = width;
            self.height = height;
        }
        self.dc
    }

    unsafe fn release(&mut self) {
        if !self.dc.is_null() {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            DeleteDC(self.dc);
            self.dc = null_mut();
            self.bitmap = null_mut();
            self.previous = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }
}

impl Drop for PaintBuffer {
    fn drop(&mut self) {
        unsafe { self.release() };
    }
}

struct State {
    stop: Arc<AtomicBool>,
    picture: FrameSlot,
    input: mpsc::Sender<Input>,
    keys: RefCell<BTreeSet<u8>>,
    shortcut_keys: RefCell<BTreeSet<u8>>,
    mapping: RefCell<KeyMap>,
    buttons: RefCell<BTreeSet<u8>>,
    mouse: Cell<Option<(i32, i32)>>,
    relative_mouse: RelativeMouse,
    absolute_clip: AbsoluteClip,
    pointer_region_override: Cell<Option<bool>>,
    pointer_lock_suspended: Cell<bool>,
    fullscreen_pointer_lock: bool,
    pointer_video_size: Cell<Option<(u32, u32)>>,
    absolute: Cell<bool>,
    windowed: Cell<Option<WINDOWPLACEMENT>>,
    compact: Cell<Option<CompactWindow>>,
    controls: Arc<Controls>,
    chrome: RefCell<Option<Chrome>>,
    show_toolbar: Cell<bool>,
    hovered: Cell<Button>,
    pressed: Cell<Button>,
    phase: Cell<WaitPhase>,
    failure: Cell<Option<&'static str>>,
    tick: Cell<u8>,
    playing: Cell<bool>,
    auto_reconnect: bool,
    presented: Cell<u64>,
    user_closed: Cell<bool>,
    fullscreen_on_ready: Cell<bool>,
    virtual_pad: RefCell<Option<VirtualPad>>,
    surface: RefCell<Option<VideoSurface>>,
    stats_hud: RefCell<StatsHud>,
    surface_unavailable: Cell<bool>,
    surface_monitor: Cell<isize>,
    last_gpu_present: Cell<Option<GpuPresentKey>>,
    last_chrome_layout: Cell<Option<ChromeLayout>>,
    paint_buffer: RefCell<PaintBuffer>,
    full_color_range: bool,
    enable_vsync: bool,
    key_policy: SystemKeyPolicy,
    system_keys: RefCell<Option<SystemKeys>>,
}

struct Controls {
    live_display: bool,
    bitrate_ceiling: i32,
    requested_bitrate: AtomicI32,
    applied_bitrate: AtomicI32,
    rate_supported: AtomicBool,
    can_restore_auto: bool,
    auto_active: AtomicBool,
    painting: AtomicBool,
    first_presented: AtomicBool,
    render_measurement: Mutex<(u32, Duration)>,
    performance: Mutex<Performance>,
    muted: AtomicBool,
    view_only: AtomicBool,
    stats: AtomicBool,
    cursor_hidden: AtomicBool,
    fps_milli: AtomicI32,
    focused: AtomicBool,
    microphone: Option<Mutex<MicrophoneStatus>>,
    microphone_intent: AtomicI32,
    foundation_microphone: bool,
    microphone_port: std::sync::atomic::AtomicU16,
}

struct Hooks {
    window: usize,
    frames: FrameSlot,
    pacer: Option<FramePacer<Arc<Picture>>>,
    input: mpsc::Receiver<Input>,
    telemetry: Option<Bridge>,
    telemetry_name: Option<String>,
    first_reported: bool,
    last_startup_notice: Instant,
    measured: Instant,
    frame_count: u32,
    controls: Arc<Controls>,
    pads: Pads,
    virtual_pad: Option<VirtualPadInput>,
    background_gamepad: bool,
    mute_on_focus_loss: bool,
    hdr_ready: bool,
    sequence: u64,
    rate: BitrateController,
    rate_started: Instant,
    rate_sampled: Instant,
}

impl PlaybackHooks for Hooks {
    fn startup(&mut self, phase: StartupPhase) {
        unsafe {
            PostMessageW(self.window as HWND, STARTUP_PHASE, phase as usize, 0);
        }
    }

    fn wants_foundation_microphone(&self) -> bool { self.controls.foundation_microphone }

    fn negotiated_microphone(&mut self, port: Option<u16>) {
        self.controls.microphone_port.store(port.unwrap_or(0), Ordering::Release);
    }

    fn negotiated_video(&mut self, profile: VideoProfile) {
        if let Ok(mut performance) = self.controls.performance.lock() {
            performance.profile = Some(profile);
        }
        if self.controls.stats.load(Ordering::Relaxed) {
            unsafe { InvalidateRect(self.window as HWND, null(), 0) };
        }
    }

    fn service_presentation(&mut self) -> io::Result<()> {
        if self.first_reported || self.telemetry.is_none() {
            return Ok(());
        }
        if self.controls.first_presented.load(Ordering::Acquire) {
            self.report(0.0, true)?;
            self.first_reported = true;
        } else if self.last_startup_notice.elapsed() >= Duration::from_secs(1) {
            self.report_pending_presentation()?;
        }
        Ok(())
    }

    fn frame(&mut self, frame: Nv12Frame) -> io::Result<()> {
        self.publish_frame(
            frame.width,
            frame.height,
            frame.bytes,
            frame.timestamp,
            PictureFormat::Nv12,
        )
    }

    fn hdr_supported(&self) -> bool {
        self.hdr_ready
    }

    fn yuv444_supported(&self) -> bool {
        true
    }

    fn yuv444_frame(&mut self, frame: Packed444Frame) -> io::Result<()> {
        self.publish_frame(
            frame.width,
            frame.height,
            frame.bytes,
            frame.timestamp,
            PictureFormat::Chroma444(frame.format),
        )
    }

    fn hdr_frame(&mut self, frame: P010Frame) -> io::Result<()> {
        self.publish_frame(
            frame.width,
            frame.height,
            frame.bytes,
            frame.timestamp,
            PictureFormat::P010,
        )
    }

    fn input(&mut self) -> Option<Input> {
        let fps = f64::from(self.controls.fps_milli.load(Ordering::Relaxed)) / 1000.0;
        let mut applied_fps = None;
        let bridge_input = if let Some(pipe) =
            self.telemetry.as_mut().filter(|_| self.first_reported)
        {
            let microphone = self.controls.microphone_intent.swap(0, Ordering::AcqRel);
            let sent = if microphone != 0 {
                pipe.request_microphone(microphone > 0, self.controls.microphone_port.load(Ordering::Acquire))
            } else {
                Ok(())
            };
            match sent.and_then(|()| {
                pipe.poll(
                    fps,
                    self.controls.live_display,
                    self.controls.bitrate_ceiling,
                    |status| {
                        if let Some(Ok(mut mic)) =
                            self.controls.microphone.as_ref().map(Mutex::lock)
                        {
                            let changed = mic.state != status.state;
                            *mic = status;
                            if changed {
                                unsafe { InvalidateRect(self.window as HWND, null(), 0) };
                            }
                        }
                    },
                    |new_fps| applied_fps = Some(new_fps),
                )
            }) {
                Ok(input) => input,
                Err(_) => {
                    if let Some(Ok(mut mic)) = self.controls.microphone.as_ref().map(Mutex::lock) {
                        mic.state = MicrophoneState::Failed;
                        mic.detail = "串流控制通道已断开。".into();
                        unsafe { InvalidateRect(self.window as HWND, null(), 0) };
                    }
                    self.telemetry = None;
                    None
                }
            }
        } else {
            None
        };
        if let Some(new_fps) = applied_fps {
            self.rate.set_fps(u32::from(new_fps));
            if let Some(pacer) = &self.pacer {
                pacer.set_fps(new_fps);
            }
        }
        if let Some(input) = bridge_input.or_else(|| self.input.try_recv().ok()) {
            match input {
                Input::Extension {
                    operation: 1,
                    value,
                } => {
                    self.rate.select_manual(value);
                }
                Input::Extension {
                    operation: 2,
                    value: 2,
                } => {
                    self.rate.restore_auto();
                }
                _ => return Some(input),
            }
        }
        self.publish_rate();
        self.rate.poll(self.rate_time()).or_else(|| {
            let allow_input = !self.controls.view_only.load(Ordering::Relaxed);
            self.pads.next_with_virtual(
                allow_input
                    && (self.background_gamepad || self.controls.focused.load(Ordering::Relaxed)),
                allow_input
                    .then(|| self.virtual_pad.as_ref().and_then(VirtualPadInput::snapshot))
                    .flatten(),
            )
        })
    }

    fn muted(&self) -> bool {
        self.controls.muted.load(Ordering::Relaxed)
            || (self.mute_on_focus_loss && !self.controls.focused.load(Ordering::Relaxed))
    }

    fn control(&mut self, kind: u16, payload: &[u8]) {
        self.pads.feedback(kind, payload);
        self.rate.acknowledge(kind, payload);
        self.publish_rate();
        if kind != 0x55a1 || payload.len() != 8 {
            return;
        }
        let operation = u32::from_le_bytes(payload[..4].try_into().unwrap());
        let value = i32::from_le_bytes(payload[4..].try_into().unwrap());
        if operation == 0 {
            self.controls
                .rate_supported
                .store(value & 1 != 0, Ordering::Release);
        }
    }

    fn bitrate_sample(&mut self, mut sample: BitrateSample) {
        let elapsed = self.rate_sampled.elapsed().as_secs_f32();
        self.rate_sampled = Instant::now();
        if let Ok(mut render) = self.controls.render_measurement.lock() {
            let (frames, time) = std::mem::take(&mut *render);
            if elapsed > 0.0 && self.controls.painting.load(Ordering::Relaxed) {
                sample.rendered_fps = Some(frames as f32 / elapsed);
                sample.render_ms =
                    (frames != 0).then(|| time.as_secs_f32() * 1000.0 / frames as f32);
            }
        }
        self.rate.observe(self.rate_time(), sample);
        self.publish_rate();
        if let Ok(mut performance) = self.controls.performance.lock() {
            performance.sample = Some(sample);
        }
        if self.controls.stats.load(Ordering::Relaxed) {
            unsafe { InvalidateRect(self.window as HWND, null(), 0) };
        }
    }
}

impl Hooks {
    fn publish_frame(
        &mut self,
        width: u32,
        height: u32,
        bytes: Vec<u8>,
        timestamp: Option<i64>,
        format: PictureFormat,
    ) -> io::Result<()> {
        self.sequence += 1;
        let picture = Arc::new(Picture {
            width,
            height,
            bytes,
            serial: self.sequence,
            format,
            bitmap: OnceLock::new(),
        });
        if let Some(pacer) = &self.pacer {
            pacer.submit(timestamp, picture);
        } else {
            show_picture(self.window, &self.frames, picture)?;
        }
        self.frame_count += 1;
        if let Some(name) = self.telemetry_name.take() {
            self.telemetry = Some(Bridge::open(&name)?);
            self.report_pending_presentation()?;
        } else if self.measured.elapsed() >= Duration::from_secs(1) {
            self.report(
                f64::from(self.frame_count) / self.measured.elapsed().as_secs_f64(),
                false,
            )?;
            self.measured = Instant::now();
            self.frame_count = 0;
        }
        Ok(())
    }

    fn rate_time(&self) -> u64 {
        self.rate_started.elapsed().as_millis() as u64
    }

    fn publish_rate(&self) {
        let rate = self.rate.telemetry();
        self.controls
            .requested_bitrate
            .store(rate.requested_kbps.unwrap_or(0) as i32, Ordering::Relaxed);
        self.controls
            .applied_bitrate
            .store(rate.confirmed_kbps.unwrap_or(0) as i32, Ordering::Relaxed);
        self.controls
            .auto_active
            .store(rate.auto_selected, Ordering::Relaxed);
    }

    fn report(&mut self, fps: f64, first: bool) -> io::Result<()> {
        self.controls
            .fps_milli
            .store((fps * 1000.0) as i32, Ordering::Relaxed);
        if let Some(pipe) = self
            .telemetry
            .as_mut()
            .filter(|_| first || self.first_reported)
        {
            pipe.report(
                fps,
                first,
                self.controls.live_display,
                self.rate.telemetry(),
            )?;
        }
        Ok(())
    }

    fn report_pending_presentation(&mut self) -> io::Result<()> {
        if let Some(pipe) = &mut self.telemetry {
            pipe.waiting_for_presentation(!self.controls.painting.load(Ordering::Relaxed))?;
            self.last_startup_notice = Instant::now();
        }
        Ok(())
    }
}

fn show_picture(window: usize, frames: &FrameSlot, picture: Arc<Picture>) -> io::Result<()> {
    *frames
        .lock()
        .map_err(|_| io::Error::other("Player frame queue unavailable"))? = Some(picture);
    unsafe {
        PostMessageW(window as HWND, NEW_FRAME, 0, 0);
    }
    Ok(())
}

fn new_state(
    config: &Config,
    input: mpsc::Sender<Input>,
    mapping: KeyMap,
    has_bridge: bool,
) -> Box<State> {
    let ceiling = config
        .bitrate_ceiling_kbps
        .unwrap_or(config.bitrate_kbps)
        .min(150_000);
    let controls = Arc::new(Controls {
        live_display: std::env::var_os("PIULINK_SESSION_DISPLAY_CONTROL")
            .is_some_and(|value| value == "1"),
        bitrate_ceiling: ceiling as i32,
        requested_bitrate: AtomicI32::new(0),
        applied_bitrate: AtomicI32::new(0),
        rate_supported: AtomicBool::new(false),
        can_restore_auto: config.auto_bitrate,
        auto_active: AtomicBool::new(config.auto_bitrate),
        painting: AtomicBool::new(true),
        first_presented: AtomicBool::new(false),
        render_measurement: Mutex::default(),
        performance: Mutex::default(),
        muted: AtomicBool::new(false),
        view_only: AtomicBool::new(false),
        stats: AtomicBool::new(config.show_performance_overlay),
        cursor_hidden: AtomicBool::new(false),
        fps_milli: AtomicI32::new(0),
        focused: AtomicBool::new(false),
        microphone: (has_bridge
            && std::env::var_os("PIULINK_SESSION_MICROPHONE").is_some_and(|value| value == "1" || value == "foundation"))
        .then(Mutex::default),
        microphone_intent: AtomicI32::new(0),
        foundation_microphone: std::env::var_os("PIULINK_SESSION_MICROPHONE").is_some_and(|value| value == "foundation"),
        microphone_port: std::sync::atomic::AtomicU16::new(0),
    });
    Box::new(State {
        stop: Arc::new(AtomicBool::new(false)),
        picture: Arc::new(Mutex::new(None)),
        input,
        keys: RefCell::new(BTreeSet::new()),
        shortcut_keys: RefCell::new(BTreeSet::new()),
        mapping: RefCell::new(mapping),
        buttons: RefCell::new(BTreeSet::new()),
        mouse: Cell::new(None),
        relative_mouse: RelativeMouse::default(),
        absolute_clip: AbsoluteClip::default(),
        pointer_region_override: Cell::new(None),
        pointer_lock_suspended: Cell::new(false),
        fullscreen_pointer_lock: config.display_mode == "fullscreen",
        pointer_video_size: Cell::new(None),
        absolute: Cell::new(config.desktop_mouse_mode),
        windowed: Cell::new(None),
        compact: Cell::new(None),
        controls,
        chrome: RefCell::new(None),
        show_toolbar: Cell::new(false),
        hovered: Cell::new(Button::None),
        pressed: Cell::new(Button::None),
        phase: Cell::new(WaitPhase::Preparing),
        failure: Cell::new(None),
        tick: Cell::new(4),
        playing: Cell::new(false),
        auto_reconnect: std::env::var_os("PIULINK_SESSION_RECONNECT")
            .is_some_and(|value| value == "1"),
        presented: Cell::new(0),
        user_closed: Cell::new(false),
        virtual_pad: RefCell::new(None),
        surface: RefCell::new(None),
        stats_hud: RefCell::new(StatsHud::default()),
        surface_unavailable: Cell::new(false),
        surface_monitor: Cell::new(0),
        last_gpu_present: Cell::new(None),
        last_chrome_layout: Cell::new(None),
        paint_buffer: RefCell::new(PaintBuffer::default()),
        full_color_range: config.color_range == "full",
        enable_vsync: config.enable_vsync.unwrap_or(true),
        key_policy: SystemKeyPolicy::from_setting(&config.capture_system_keys),
        system_keys: RefCell::new(None),
        fullscreen_on_ready: Cell::new(matches!(
            config.display_mode.as_str(),
            "fullscreen" | "borderless"
        )),
    })
}

pub fn run() -> io::Result<()> {
    let config = Config::read()?;
    let name = std::env::var("PIULINK_ENGINE_PIPE").ok().filter(|name| {
        (10..=160).contains(&name.len())
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    });
    let (sender, inbox) = mpsc::channel();
    let state = new_state(
        &config,
        sender,
        mappings::load().unwrap_or_default(),
        name.is_some(),
    );
    let controls = state.controls.clone();
    let ceiling = controls.bitrate_ceiling as u32;
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class_name = wide("PiuLinkRustPlayer");
        let branded_icon = std::env::current_exe()
            .ok()
            .map(|path| {
                let file = path.with_file_name("PiuLink.ico");
                let icon_path: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
                LoadImageW(
                    null_mut(),
                    icon_path.as_ptr(),
                    IMAGE_ICON,
                    0,
                    0,
                    LR_LOADFROMFILE | LR_DEFAULTSIZE,
                ) as HICON
            })
            .filter(|icon| !icon.is_null());
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: branded_icon.unwrap_or_else(|| LoadIconW(null_mut(), IDI_APPLICATION)),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        let (width, height) = initial_size(config.width, config.height);
        let window = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            wide("PiuLink 串流").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let gamepad_input = if config.show_virtual_gamepad {
            VirtualPad::create(window, false).ok().map(|pad| {
                let input = pad.input();
                state.virtual_pad.replace(Some(pad));
                input
            })
        } else {
            None
        };
        state.chrome.replace(Some(Chrome::new(window)));
        SetWindowLongPtrW(window, GWLP_USERDATA, (&*state as *const State) as isize);
        Chrome::apply(window);
        start_wait_animation(window);
        ShowWindow(window, SW_SHOWNORMAL);
        UpdateWindow(window);
        let hdr_ready = if config.hdr {
            let frame = letterbox(
                state.viewport(window),
                config.width.clamp(1, 8192) as i32,
                config.height.clamp(1, 8192) as i32,
            );
            let color = if config.enable_yuv444 {
                VideoColor::Hdr10444
            } else {
                VideoColor::Hdr10
            };
            if let Ok(surface) = VideoSurface::new(window, frame, color) {
                state.surface.replace(Some(surface));
                true
            } else {
                state.failure.set(Some(
                    "当前显示器无法使用 HDR。请在 Windows 设置中开启 HDR，或关闭串流 HDR。",
                ));
                false
            }
        } else {
            false
        };
        let stop = state.stop.clone();
        let pacer = if config.frame_pacing {
            let frames = state.picture.clone();
            let window = window as usize;
            FramePacer::start(config.fps, move |picture| {
                let _ = show_picture(window, &frames, picture);
            })
            .ok()
        } else {
            None
        };
        let mut hooks = Hooks {
            window: window as usize,
            frames: state.picture.clone(),
            pacer,
            input: inbox,
            telemetry: None,
            telemetry_name: name,
            first_reported: false,
            last_startup_notice: Instant::now(),
            measured: Instant::now(),
            frame_count: 0,
            controls,
            pads: Pads::new(
                config.multi_controller,
                config.swap_gamepad_face_buttons,
                config.gamepad_deadzone_percent,
            ),
            virtual_pad: gamepad_input,
            background_gamepad: config.background_gamepad,
            mute_on_focus_loss: config.mute_on_focus_loss,
            hdr_ready,
            sequence: 0,
            rate: BitrateController::new(
                config.auto_bitrate,
                config.bitrate_kbps,
                ceiling,
                u32::from(config.fps),
                config.hold_quality_on_loss,
            ),
            rate_started: Instant::now(),
            rate_sampled: Instant::now(),
        };
        let _ = state.input.send(Input::Extension {
            operation: 0,
            value: 0,
        });
        state.sync_remote_cursor();
        let worker = thread::spawn(move || {
            let result = config
                .setup()
                .and_then(|request| play(&request, &stop, &mut hooks));
            let detail = match result.as_ref().map_err(io::Error::kind) {
                Ok(()) => 0,
                Err(kind) if retryable(kind) => 1,
                Err(io::ErrorKind::Unsupported) if config.enable_yuv444 => 4,
                Err(io::ErrorKind::Unsupported) => 2,
                Err(_) => 3,
            };
            PostMessageW(hooks.window as HWND, SESSION_ENDED, detail, 0);
            result
        });
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        state.stop.store(true, Ordering::Release);
        let result = worker
            .join()
            .map_err(|_| io::Error::other("Player worker ended unexpectedly"))?;
        if state.user_closed.get() {
            return Ok(());
        }
        result
    }
}

unsafe extern "system" fn wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(state) = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() else {
        return DefWindowProcW(window, message, wparam, lparam);
    };
    match message {
        WM_NCCALCSIZE | WM_NCPAINT => return 0,
        // Keep activation and the native window manager while the client paints the entire frame.
        WM_NCACTIVATE => return DefWindowProcW(window, message, wparam, -1),
        WM_NCHITTEST => {
            let (x, y) = coordinates(lparam);
            let mut position = POINT { x, y };
            ScreenToClient(window, &mut position);
            let area = client_area(window);
            if let Some(chrome) = state.chrome.borrow().as_ref() {
                return chrome.hit(
                    area,
                    position.x,
                    position.y,
                    state.windowed.get().is_some(),
                    IsZoomed(window) != 0,
                    state.playing.get(),
                ) as LRESULT;
            }
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => {
            if message == WM_NCMOUSEMOVE && wparam == HTMAXBUTTON as usize {
                if state.hovered.replace(Button::Maximize) != Button::Maximize {
                    InvalidateRect(window, null(), 0);
                }
                track_mouse_leave(window, TME_NONCLIENT);
            } else if state.hovered.get() == Button::Maximize {
                state.hovered.set(Button::None);
                InvalidateRect(window, null(), 0);
            }
            let mut result = 0;
            if DwmDefWindowProc(window, message, wparam, lparam, &mut result) != 0 {
                return result;
            }
            return DefWindowProcW(window, message, wparam, lparam);
        }
        WM_NCLBUTTONDOWN if wparam == HTMAXBUTTON as usize => {
            state.press_local(window, Button::Maximize);
        }
        WM_NCLBUTTONUP if state.pressed.get() == Button::Maximize => {
            let (x, y) = coordinates(lparam);
            let mut position = POINT { x, y };
            ScreenToClient(window, &mut position);
            state.release_local(window, (position.x, position.y));
        }
        WM_GETMINMAXINFO => {
            if let Some(info) = (lparam as *mut MINMAXINFO).as_mut() {
                chrome::work_area(window, info);
                if state.compact.get().is_some() {
                    info.ptMinTrackSize.y = CompactWindow::min_height(window);
                }
            }
        }
        WM_SYSCOMMAND if wparam & 0xfff0 == SC_MAXIMIZE as usize => {
            state.restore_compact(window);
            return DefWindowProcW(window, message, wparam, lparam);
        }
        WM_DPICHANGED => {
            state.chrome.replace(Some(Chrome::new(window)));
            if let Some(next) = (lparam as *const RECT).as_ref() {
                SetWindowPos(
                    window,
                    null_mut(),
                    next.left,
                    next.top,
                    next.right - next.left,
                    next.bottom - next.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        WM_SIZE | WM_MOVE => {
            if message == WM_SIZE {
                if wparam == SIZE_MINIMIZED as usize {
                    state.change_microphone(false);
                    state.stats_hud.borrow_mut().hide();
                }
                state
                    .controls
                    .painting
                    .store(wparam != SIZE_MINIMIZED as usize, Ordering::Relaxed);
                state.update_system_keys(window);
            }
            if let Some(video) = state
                .video_bounds(window)
                .filter(|_| state.relative_mouse.active())
            {
                state.relative_mouse.update_clip(window, video);
            }
            state.update_pointer_lock(window);
            if state.controls.painting.load(Ordering::Relaxed)
                && state.controls.stats.load(Ordering::Relaxed)
            {
                InvalidateRect(window, null(), 0);
            }
        }
        WM_PAINT => state.paint(window, null_mut()),
        WM_PRINTCLIENT if wparam != 0 => state.paint(window, wparam as HDC),
        WM_ERASEBKGND => return 1,
        NEW_FRAME => {
            if state.failure.get().is_some() {
                return 0;
            }
            let first_frame = !state.playing.replace(true);
            if first_frame {
                KillTimer(window, SPINNER);
                state.hovered.set(Button::None);
                state.pressed.set(Button::None);
                if GetCapture() == window {
                    ReleaseCapture();
                }
                if state.fullscreen_on_ready.replace(false) {
                    state.toggle_fullscreen(window);
                }
                if let Some(pad) = state.virtual_pad.borrow().as_ref() {
                    pad.set_enabled(true);
                }
                state.update_system_keys(window);
            }
            if state.absolute.get() && state.pointer_lock_requested() {
                let size = state
                    .picture
                    .lock()
                    .ok()
                    .and_then(|frame| frame.as_ref().map(|frame| (frame.width, frame.height)));
                if state.pointer_video_size.replace(size) != size {
                    state.update_pointer_lock(window);
                }
            }
            if first_frame || state.present_new_frame_needs_paint(window) {
                InvalidateRect(window, null(), 0);
            }
        }
        STARTUP_PHASE => {
            state
                .phase
                .set(if wparam == StartupPhase::Negotiating as usize {
                    WaitPhase::Negotiating
                } else {
                    WaitPhase::WaitingForFrame
                });
            InvalidateRect(window, null(), 0);
        }
        WM_TIMER if wparam == SPINNER => {
            state.tick.set(state.tick.get().wrapping_add(1));
            InvalidateRect(window, null(), 0);
        }
        WM_TIMER if wparam == FINISH_FOR_RECONNECT => {
            KillTimer(window, FINISH_FOR_RECONNECT);
            state.stop.store(true, Ordering::Release);
            DestroyWindow(window);
        }
        SESSION_ENDED if wparam == 1 && state.auto_reconnect => {
            state.playing.set(false);
            state.stats_hud.borrow_mut().hide();
            state.update_system_keys(window);
            state.release(window);
            state.surface.borrow_mut().take();
            state.last_gpu_present.set(None);
            state.last_chrome_layout.set(None);
            if let Ok(mut picture) = state.picture.lock() {
                *picture = None;
            }
            if let Some(pad) = state.virtual_pad.borrow().as_ref() {
                pad.set_enabled(false);
            }
            state.phase.set(WaitPhase::Reconnecting);
            start_wait_animation(window);
            if SetTimer(window, FINISH_FOR_RECONNECT, 650, None) == 0 {
                DestroyWindow(window);
            } else {
                InvalidateRect(window, null(), 0);
            }
        }
        SESSION_ENDED if !state.playing.get() || wparam != 0 => {
            KillTimer(window, SPINNER);
            state.playing.set(false);
            state.stats_hud.borrow_mut().hide();
            state.update_system_keys(window);
            if let Some(pad) = state.virtual_pad.borrow().as_ref() {
                pad.set_enabled(false);
            }
            if let Ok(mut picture) = state.picture.lock() {
                *picture = None;
            }
            let description = match wparam {
                1 => "远端画面响应超时，请稍后重试。",
                2 => "当前画质或串流模式无法启动。",
                4 => "当前主机或 Windows 解码器无法使用 4:4:4。可选择 HEVC、AV1 或关闭 4:4:4 后重试。",
                _ => "串流连接已结束，请返回设备页重试。",
            };
            if state.failure.get().is_none() {
                state.failure.set(Some(description));
            }
            state.surface.borrow_mut().take();
            state.last_gpu_present.set(None);
            state.last_chrome_layout.set(None);
            state.release(window);
            InvalidateRect(window, null(), 0);
        }
        SESSION_ENDED | WM_CLOSE => {
            if message == WM_CLOSE && state.failure.get().is_none() {
                state.user_closed.set(true);
            }
            state.stop.store(true, Ordering::Release);
            state.update_system_keys(window);
            state.release(window);
            state.surface.borrow_mut().take();
            state.last_gpu_present.set(None);
            state.last_chrome_layout.set(None);
            state.paint_buffer.borrow_mut().release();
            state.stats_hud.borrow_mut().destroy();
            DestroyWindow(window);
        }
        WM_DESTROY => PostQuitMessage(0),
        WM_SETFOCUS => {
            state.controls.focused.store(true, Ordering::Relaxed);
            state.update_system_keys(window);
            state.update_pointer_lock(window);
        }
        WM_KILLFOCUS => {
            state.controls.focused.store(false, Ordering::Relaxed);
            state.update_system_keys(window);
            state.release(window);
            state.shortcut_keys.borrow_mut().clear();
        }
        WM_CAPTURECHANGED => {
            state.release_buttons();
            if state.pressed.replace(Button::None) != Button::None {
                InvalidateRect(window, null(), 0);
            }
        }
        MOUSE_LEAVE => {
            state.mouse.set(None);
            let hover_changed = state.hovered.get() != Button::Maximize
                && state.hovered.replace(Button::None) != Button::None;
            if hover_changed | state.show_toolbar.replace(false) {
                InvalidateRect(window, null(), 0);
            }
        }
        WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 => {
            let mut point = POINT::default();
            if (state.relative_mouse.active()
                || state.controls.cursor_hidden.load(Ordering::Relaxed))
                && GetCursorPos(&mut point) != 0
                && ScreenToClient(window, &mut point) != 0
                && state.video_point(window, (point.x, point.y))
            {
                SetCursor(null_mut());
                return 1;
            }
            return DefWindowProcW(window, message, wparam, lparam);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | SYSTEM_KEY => {
            if message == SYSTEM_KEY
                && (!state.controls.focused.load(Ordering::Relaxed)
                    || state.compact.get().is_some())
            {
                return 0;
            }
            let code = physical_virtual_key(wparam as u8, lparam);
            let released = if message == SYSTEM_KEY {
                lparam & (1isize << 31) != 0
            } else {
                matches!(message, WM_KEYUP | WM_SYSKEYUP)
            };
            let mut modifiers = modifiers() | if lparam & (1 << 24) != 0 { 0x10 } else { 0 };
            let alt_context = matches!(message, SYSTEM_KEY | WM_SYSKEYDOWN | WM_SYSKEYUP)
                && lparam & (1 << 29) != 0;
            if message == SYSTEM_KEY && alt_context {
                modifiers |= 4;
            }
            let tracked = state
                .keys
                .borrow()
                .iter()
                .copied()
                .map(tracked_modifier)
                .fold(0, |left, right| left | right);
            modifiers |= tracked & 8;
            if message == WM_SYSKEYDOWN && wparam == VK_F4 as usize {
                return DefWindowProcW(window, message, wparam, lparam);
            }
            let local_modifiers = modifiers | tracked | (u8::from(alt_context) << 2);
            if state.local_shortcut(
                window,
                code,
                local_modifiers,
                released,
                lparam & (1 << 30) != 0,
            ) {
                return 0;
            }
            if wparam == VK_ESCAPE as usize && !state.playing.get() {
                if released {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
            } else if code == b'Z'
                && modifiers & 7 == 7
                && state.playing.get()
                && !state.absolute.get()
            {
                if released {
                    state.release(window);
                }
            } else if code == b'O' && modifiers & 7 == 7 && state.playing.get() {
                if released {
                    state.open_menu(window);
                }
            } else if wparam == VK_F11 as usize && state.playing.get() {
                if released {
                    state.toggle_fullscreen(window);
                }
            } else if wparam == VK_ESCAPE as usize
                && GetKeyState(VK_CONTROL as i32) < 0
                && GetKeyState(VK_MENU as i32) < 0
            {
                if released {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
            } else if state.playing.get() && !state.view_only() && released {
                if state.keys.borrow_mut().remove(&code) {
                    state.map_key(code, released, modifiers, 0);
                }
            } else if state.playing.get() && !state.view_only() {
                state.keys.borrow_mut().insert(code);
                state.map_key(code, released, modifiers, 0);
            }
        }
        WM_INPUT => {
            if !state.view_only() {
                if let Some((x, y)) = state.relative_mouse.movement(wparam, lparam) {
                    state.enqueue(Input::Relative { x, y });
                }
            }
            return DefWindowProcW(window, message, wparam, lparam);
        }
        WM_MOUSEMOVE => {
            let point = coordinates(lparam);
            track_mouse_leave(window, 0);
            let toolbar = state.playing.get()
                && state.windowed.get().is_some()
                && state.chrome.borrow().as_ref().is_some_and(|chrome| {
                    chrome.fullscreen_hover(client_area(window), point, state.show_toolbar.get())
                });
            let toolbar_changed = state.show_toolbar.replace(toolbar) != toolbar;
            let hover = state.local_button(window, point);
            if state.hovered.replace(hover) != hover || toolbar_changed {
                InvalidateRect(window, null(), 0);
            }
            if !state.view_only() && state.video_point(window, point) {
                state.move_mouse(window, point);
            } else {
                state.mouse.set(None);
            }
        }
        WM_LBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_XBUTTONDBLCLK
        | WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONUP
        | WM_MBUTTONUP | WM_RBUTTONUP | WM_XBUTTONUP => {
            let point = coordinates(lparam);
            if message == WM_LBUTTONUP && state.release_local(window, point) {
                return 0;
            }
            if matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
                let local = state.local_button(window, point);
                if local != Button::None {
                    state.press_local(window, local);
                    return 0;
                }
            }
            if state.view_only() {
                return 0;
            }
            let button = match message {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP => 1,
                WM_MBUTTONDOWN | WM_MBUTTONDBLCLK | WM_MBUTTONUP => 2,
                WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_RBUTTONUP => 3,
                _ => 3 + ((wparam >> 16) as u8).clamp(1, 2),
            };
            let released = matches!(
                message,
                WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP | WM_XBUTTONUP
            );
            if released {
                if !state.buttons.borrow_mut().remove(&button) {
                    return 0;
                }
            } else {
                if !state.video_point(window, point) {
                    return 0;
                }
                SetFocus(window);
                if button == 1 && !state.absolute.get() && !state.relative_mouse.active() {
                    if state.compact.get().is_none()
                        && state
                            .video_bounds(window)
                            .is_some_and(|video| state.relative_mouse.capture(window, video))
                    {
                        SetCursor(null_mut());
                    } else {
                        state.mouse.set(Some(point));
                    }
                }
                if state.absolute.get() && state.buttons.borrow().is_empty() { SetCapture(window); }
                state.buttons.borrow_mut().insert(button);
            }
            state.enqueue(Input::Button { button, released });
            if released && state.buttons.borrow().is_empty() && GetCapture() == window {
                ReleaseCapture();
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL if state.playing.get() && !state.view_only() => {
            let (x, y) = coordinates(lparam);
            let mut point = POINT { x, y };
            if ScreenToClient(window, &mut point) != 0
                && state.video_point(window, (point.x, point.y))
            {
                state.enqueue(Input::Scroll {
                    amount: (wparam >> 16) as i16,
                    horizontal: message == WM_MOUSEHWHEEL,
                });
            }
        }
        _ => return DefWindowProcW(window, message, wparam, lparam),
    }
    0
}

unsafe fn track_mouse_leave(window: HWND, flags: u32) {
    let mut tracking = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE | flags,
        hwndTrack: window,
        dwHoverTime: 0,
    };
    TrackMouseEvent(&mut tracking);
}

pub fn retryable(kind: io::ErrorKind) -> bool {
    use io::ErrorKind::*;
    matches!(
        kind,
        TimedOut
            | BrokenPipe
            | ConnectionReset
            | ConnectionAborted
            | NotConnected
            | NetworkUnreachable
            | HostUnreachable
    )
}

impl State {
    fn enqueue(&self, event: Input) {
        let _ = self.input.send(event);
    }

    fn map_key(&self, source: u8, released: bool, modifiers: u8, flags: u8) {
        if let Some(event) = self
            .mapping
            .borrow_mut()
            .event(source, !released, modifiers, flags)
        {
            self.enqueue(Input::Key {
                code: event.key,
                released,
                modifiers: event.modifiers,
                flags: event.flags,
            });
        }
    }

    unsafe fn viewport(&self, window: HWND) -> RECT {
        let area = client_area(window);
        self.chrome.borrow().as_ref().map_or(area, |chrome| {
            chrome.viewport(area, self.windowed.get().is_some())
        })
    }

    unsafe fn local_button(&self, window: HWND, point: (i32, i32)) -> Button {
        self.chrome
            .borrow()
            .as_ref()
            .map_or(Button::None, |chrome| {
                chrome.button(
                    client_area(window),
                    point,
                    self.windowed.get().is_some(),
                    !self.playing.get(),
                    self.show_toolbar.get(),
                )
            })
    }

    unsafe fn press_local(&self, window: HWND, button: Button) {
        self.pressed.set(button);
        SetCapture(window);
        InvalidateRect(window, null(), 0);
    }

    unsafe fn release_local(&self, window: HWND, point: (i32, i32)) -> bool {
        let pressed = self.pressed.replace(Button::None);
        if pressed == Button::None {
            return false;
        }
        if GetCapture() == window {
            ReleaseCapture();
        }
        InvalidateRect(window, null(), 0);
        if self.local_button(window, point) == pressed {
            self.click_local(window, pressed);
        }
        true
    }

    unsafe fn click_local(&self, window: HWND, button: Button) {
        match button {
            Button::None => {}
            Button::Controls => self.open_menu(window),
            Button::Minimize => {
                ShowWindow(window, SW_MINIMIZE);
            }
            Button::Maximize => {
                let restored_compact = self.restore_compact(window).is_some();
                let command = if !restored_compact && IsZoomed(window) != 0 {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                ShowWindow(window, command);
            }
            Button::Close | Button::Leave => {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
    }

    unsafe fn video_point(&self, window: HWND, (x, y): (i32, i32)) -> bool {
        if !self.playing.get() {
            return false;
        }
        self.video_bounds(window).is_some_and(|video| {
            (video.left..video.right).contains(&x) && (video.top..video.bottom).contains(&y)
        }) && self.local_button(window, (x, y)) == Button::None
    }

    unsafe fn open_menu(&self, window: HWND) {
        self.pointer_lock_suspended.set(true);
        self.release(window);
        self.suspend_system_keys();
        let controls = &self.controls;
        let bitrate_supported = controls.rate_supported.load(Ordering::Acquire);
        let state = stream_bar::MenuState {
            chinese: true,
            fullscreen: self.windowed.get().is_some(),
            stats: controls.stats.load(Ordering::Relaxed),
            muted: controls.muted.load(Ordering::Relaxed),
            local_cursor_available: self.absolute.get(),
            live_display: controls.live_display,
            ceiling_kbps: if bitrate_supported {
                controls.bitrate_ceiling
            } else {
                0
            },
            requested_kbps: controls.requested_bitrate.load(Ordering::Relaxed),
            applied_kbps: controls.applied_bitrate.load(Ordering::Acquire),
            can_restore_auto: controls.can_restore_auto && bitrate_supported,
            auto_active: controls.auto_active.load(Ordering::Relaxed),
        };
        let mic = controls
            .microphone
            .as_ref()
            .filter(|_| !controls.foundation_microphone || controls.microphone_port.load(Ordering::Acquire) != 0)
            .and_then(|mic| mic.lock().ok())
            .map(|mic| mic.clone());
        let microphone = mic.as_ref().map(|mic| stream_bar::MicrophoneMenu {
            enabled: matches!(mic.state, MicrophoneState::Starting | MicrophoneState::On),
            waiting: mic.state == MicrophoneState::Stopping,
            detail: &mic.detail,
        });
        let area = client_area(window);
        let anchor = self
            .chrome
            .borrow()
            .as_ref()
            .map_or((area.right / 2, 40), |chrome| {
                chrome.menu_anchor(area, self.windowed.get().is_some())
            });
        let compact = Some(self.compact.get().is_some());
        let view_only = Some(self.view_only());
        let action = stream_bar::native_menu(window, &state, anchor, microphone, compact, view_only);
        self.pointer_lock_suspended.set(false);
        self.update_system_keys(window);
        match action.kind {
            1 => self.toggle_fullscreen(window),
            2 => {
                controls.stats.fetch_xor(true, Ordering::Relaxed);
            }
            3 => {
                controls.muted.fetch_xor(true, Ordering::Relaxed);
            }
            4 => {
                ShowWindow(window, SW_MINIMIZE);
            }
            5 => self.toggle_cursor(),
            6 => stream_bar::pl_client_stream_display_queue(action.value),
            7 if action.value == -1 || (500..=controls.bitrate_ceiling).contains(&action.value) => {
                let rate = if action.value == -1 {
                    controls.bitrate_ceiling
                } else {
                    action.value
                };
                controls.requested_bitrate.store(rate, Ordering::Relaxed);
                self.enqueue(Input::Extension {
                    operation: 1,
                    value: rate as u32,
                });
            }
            7 if action.value == 0 => self.enqueue(Input::Extension {
                operation: 2,
                value: 2,
            }),
            8 => {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
            9 => {
                let enable = mic.is_some_and(|mic| {
                    matches!(mic.state, MicrophoneState::Off | MicrophoneState::Failed)
                });
                self.change_microphone(enable);
            }
            stream_bar::TOGGLE_COMPACT => self.toggle_compact(window),
            stream_bar::TOGGLE_VIEW_ONLY => self.toggle_view_only(window),
            _ => {}
        }
        self.update_pointer_lock(window);
        InvalidateRect(window, null(), 0);
    }

    fn change_microphone(&self, enable: bool) {
        if self.controls.foundation_microphone && self.controls.microphone_port.load(Ordering::Acquire) == 0 {
            return;
        }
        let Some(Ok(mut mic)) = self.controls.microphone.as_ref().map(Mutex::lock) else {
            return;
        };
        match (enable, mic.state) {
            (true, MicrophoneState::Off | MicrophoneState::Failed) => {
                mic.state = MicrophoneState::Starting;
                mic.detail = "正在连接主机的麦克风通道…".into();
                self.controls.microphone_intent.store(1, Ordering::Release);
            }
            (false, MicrophoneState::Starting | MicrophoneState::On) => {
                mic.state = MicrophoneState::Stopping;
                mic.detail = "正在关闭麦克风…".into();
                self.controls.microphone_intent.store(-1, Ordering::Release);
            }
            _ => {}
        }
    }

    unsafe fn local_shortcut(
        &self,
        window: HWND,
        code: u8,
        modifiers: u8,
        released: bool,
        repeated: bool,
    ) -> bool {
        if released {
            return self.shortcut_keys.borrow_mut().remove(&code);
        }
        if self.shortcut_keys.borrow().contains(&code) {
            return true;
        }
        if !self.playing.get() || modifiers & 7 != 7 || self.keys.borrow().contains(&code) {
            return false;
        }
        if !matches!(
            code,
            b'M' | b'X' | b'S' | b'C' | b'D' | b'Q' | b'L' | b'V' | b'P' | b'W'
        ) {
            return false;
        }
        self.shortcut_keys.borrow_mut().insert(code);
        if !repeated {
            match code {
                b'M' => self.toggle_mouse_mode(window),
                b'X' => self.toggle_fullscreen(window),
                b'P' => self.toggle_compact(window),
                b'W' => self.toggle_view_only(window),
                b'S' => {
                    self.controls.stats.fetch_xor(true, Ordering::Relaxed);
                }
                b'C' if self.absolute.get() => self.toggle_cursor(),
                b'L' if self.compact.get().is_none() => {
                    self.pointer_region_override
                        .set(Some(!self.pointer_lock_requested()));
                    self.update_pointer_lock(window);
                }
                b'V' if !self.view_only() => {
                    self.release_keys();
                    if let Some(text) = local_clipboard::read(window) {
                        self.enqueue(Input::Text(text));
                    }
                }
                b'D' => {
                    ShowWindow(window, SW_MINIMIZE);
                }
                b'Q' => {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                _ => {}
            }
            InvalidateRect(window, null(), 0);
        }
        true
    }

    fn sync_remote_cursor(&self) {
        let hide_remote =
            self.absolute.get() && !self.controls.cursor_hidden.load(Ordering::Relaxed);
        self.enqueue(Input::Extension {
            operation: 4,
            value: u32::from(hide_remote),
        });
    }

    unsafe fn toggle_mouse_mode(&self, window: HWND) {
        self.release(window);
        let absolute = !self.absolute.get();
        self.absolute.set(absolute);
        if absolute {
            self.sync_remote_cursor();
            self.update_pointer_lock(window);
            return;
        }
        self.controls.cursor_hidden.store(false, Ordering::Relaxed);
        self.sync_remote_cursor();
        if self.compact.get().is_none() && self.controls.focused.load(Ordering::Relaxed) {
            if let Some(video) = self.video_bounds(window) {
                self.relative_mouse.capture(window, video);
            }
        }
    }

    unsafe fn toggle_cursor(&self) {
        let was_hidden = self
            .controls
            .cursor_hidden
            .fetch_xor(true, Ordering::Relaxed);
        self.sync_remote_cursor();
        SetCursor(if was_hidden {
            LoadCursorW(null_mut(), IDC_ARROW)
        } else {
            null_mut()
        });
    }

    fn view_only(&self) -> bool {
        self.controls.view_only.load(Ordering::Relaxed)
    }

    unsafe fn toggle_view_only(&self, window: HWND) {
        let now_view_only = !self.controls.view_only.fetch_xor(true, Ordering::Relaxed);
        if now_view_only {
            self.release(window);
        }
        self.update_system_keys(window);
        self.update_pointer_lock(window);
    }

    unsafe fn update_system_keys(&self, window: HWND) {
        let target = if self.playing.get()
            && !self.view_only()
            && self.compact.get().is_none()
            && !self.stop.load(Ordering::Relaxed)
            && self.controls.focused.load(Ordering::Relaxed)
            && IsIconic(window) == 0
            && self.key_policy.captures(self.windowed.get().is_some())
        {
            window
        } else {
            null_mut()
        };
        let mut keys = self.system_keys.borrow_mut();
        if keys.is_none() && !target.is_null() {
            *keys = SystemKeys::start();
        }
        if let Some(keys) = keys.as_ref() {
            keys.set_owner(target);
        }
    }

    fn suspend_system_keys(&self) {
        if let Some(keys) = self.system_keys.borrow().as_ref() {
            keys.set_owner(null_mut());
        }
    }

    fn pointer_lock_requested(&self) -> bool {
        self.compact.get().is_none()
            && self
                .pointer_region_override
                .get()
                .unwrap_or(self.fullscreen_pointer_lock && self.windowed.get().is_some())
    }

    unsafe fn update_pointer_lock(&self, window: HWND) {
        let video = if self.absolute.get()
            && !self.view_only()
            && self.playing.get()
            && !self.stop.load(Ordering::Relaxed)
            && self.pointer_lock_requested()
            && !self.pointer_lock_suspended.get()
            && self.controls.focused.load(Ordering::Relaxed)
            && IsIconic(window) == 0
        {
            self.video_bounds(window)
        } else {
            None
        };
        self.absolute_clip.update(window, video);
    }

    fn release_keys(&self) {
        for code in std::mem::take(&mut *self.keys.borrow_mut()) {
            self.map_key(code, true, 0, 0);
        }
        self.mapping.borrow_mut().clear();
    }

    fn release(&self, window: HWND) {
        unsafe {
            if GetCapture() == window { ReleaseCapture(); }
            self.relative_mouse.release();
            self.absolute_clip.release();
        }
        self.release_keys();
        self.pointer_video_size.set(None);
        self.release_buttons();
        self.mouse.set(None);
    }

    fn release_buttons(&self) {
        for button in std::mem::take(&mut *self.buttons.borrow_mut()) {
            self.enqueue(Input::Button {
                button,
                released: true,
            });
        }
    }

    unsafe fn move_mouse(&self, window: HWND, (x, y): (i32, i32)) {
        if self.absolute.get() {
            if let Some(ratio) = self.video_bounds(window) {
                if x >= ratio.left && x < ratio.right && y >= ratio.top && y < ratio.bottom {
                    self.enqueue(Input::Position {
                        x: x - ratio.left,
                        y: y - ratio.top,
                        width: ratio.right - ratio.left,
                        height: ratio.bottom - ratio.top,
                    });
                }
            }
        } else if let Some((previous_x, previous_y)) = self.mouse.get() {
            self.mouse.set(Some((x, y)));
            if (x, y) != (previous_x, previous_y) {
                self.enqueue(Input::Relative {
                    x: x - previous_x,
                    y: y - previous_y,
                });
            }
        }
    }

    unsafe fn video_bounds(&self, window: HWND) -> Option<RECT> {
        let viewport = self.viewport(window);
        self.picture
            .lock()
            .ok()?
            .as_ref()
            .map(|frame| letterbox(viewport, frame.width as i32, frame.height as i32))
    }

    unsafe fn toggle_compact(&self, window: HWND) {
        if let Some(was_fullscreen) = self.restore_compact(window) {
            if was_fullscreen {
                self.toggle_fullscreen(window);
            }
            return;
        }
        let Some(size) = self
            .picture
            .lock()
            .ok()
            .and_then(|frame| frame.as_ref().map(|frame| (frame.width, frame.height)))
        else {
            return;
        };
        let Some(bounds) = CompactWindow::bounds(window, size) else {
            return;
        };
        let was_fullscreen = self.windowed.get().is_some();
        let pointer_was_suspended = self.pointer_lock_suspended.replace(true);
        if was_fullscreen {
            self.toggle_fullscreen(window);
        }
        let Some(previous) = CompactWindow::save(window, was_fullscreen) else {
            self.pointer_lock_suspended.set(pointer_was_suspended);
            if was_fullscreen {
                self.toggle_fullscreen(window);
            }
            return;
        };
        self.release(window);
        self.compact.set(Some(previous));
        self.update_system_keys(window);
        let shown = CompactWindow::show(window, bounds);
        self.pointer_lock_suspended.set(pointer_was_suspended);
        if !shown {
            self.restore_compact(window);
            if was_fullscreen {
                self.toggle_fullscreen(window);
            }
        }
        InvalidateRect(window, null(), 0);
    }

    unsafe fn restore_compact(&self, window: HWND) -> Option<bool> {
        let previous = self.compact.take()?;
        self.release(window);
        previous.restore(window);
        self.update_system_keys(window);
        self.update_pointer_lock(window);
        Some(previous.was_fullscreen)
    }

    unsafe fn toggle_fullscreen(&self, window: HWND) {
        self.restore_compact(window);
        self.release(window);
        self.show_toolbar.set(false);
        if let Some(placement) = self.windowed.take() {
            Chrome::set_fullscreen(window, false);
            SetWindowLongPtrW(
                window,
                GWL_STYLE,
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN) as isize,
            );
            SetWindowPlacement(window, &placement);
            SetWindowPos(
                window,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        } else {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(window, &mut placement) == 0 {
                return;
            }
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return;
            }
            self.windowed.set(Some(placement));
            Chrome::set_fullscreen(window, true);
            SetWindowLongPtrW(
                window,
                GWL_STYLE,
                (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN) as isize,
            );
            let rect = info.rcMonitor;
            SetWindowPos(
                window,
                null_mut(),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
        self.update_system_keys(window);
        self.update_pointer_lock(window);
    }

    unsafe fn draw_surface(
        &self,
        window: HWND,
        picture: &Picture,
        area: RECT,
        overlays: [Option<RECT>; 3],
    ) -> bool {
        if self.surface_unavailable.get() {
            return false;
        }
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) as isize;
        let key = GpuPresentKey {
            serial: picture.serial,
            target: rect_key(area),
            overlays: overlays.map(|o| o.map(rect_key)),
            monitor,
        };
        if self.surface.borrow().is_some() && self.last_gpu_present.get() == Some(key) {
            return true;
        }
        let mut surface = self.surface.borrow_mut();
        if surface.is_none() {
            let color = picture.format.color(self.full_color_range);
            *surface = VideoSurface::new(window, area, color).ok();
        }
        let moved = self.surface_monitor.replace(monitor) != monitor;
        let succeeded = surface.as_mut().is_some_and(|surface| {
            let frame = (picture.width, picture.height);
            (!moved || surface.monitor_changed().is_ok())
                && surface.clip_overlays(area, overlays).is_ok()
                && surface
                    .present_with_vsync(&picture.bytes, frame, area, self.enable_vsync)
                    .is_ok()
        });
        if !succeeded {
            surface.take();
            self.last_gpu_present.set(None);
            self.surface_unavailable.set(true);
        } else {
            self.last_gpu_present.set(Some(key));
        }
        succeeded
    }

    unsafe fn present_new_frame_needs_paint(&self, window: HWND) -> bool {
        if !self.controls.painting.load(Ordering::Relaxed) {
            return false;
        }
        if self.surface_unavailable.get() {
            return true;
        }
        let Some(frame) = self.picture.lock().ok().and_then(|slot| slot.clone()) else {
            return false;
        };
        let rect = client_area(window);
        let chrome = self.chrome.borrow();
        let fullscreen = self.windowed.get().is_some();
        let viewport = chrome
            .as_ref()
            .map_or(rect, |skin| skin.viewport(rect, fullscreen));
        let toolbar = chrome
            .as_ref()
            .filter(|_| fullscreen && self.show_toolbar.get())
            .map(|skin| skin.fullscreen_panel(viewport));
        let stats_panel = self
            .controls
            .stats
            .load(Ordering::Relaxed)
            .then(|| chrome.as_ref()?.performance_panel(viewport, toolbar))
            .flatten();
        let mic_panel = self
            .controls
            .microphone
            .as_ref()
            .and_then(|status| status.lock().ok())
            .and_then(|status| match status.state {
                MicrophoneState::Starting | MicrophoneState::On | MicrophoneState::Stopping => {
                    chrome.as_ref().map(|skin| skin.microphone_panel(viewport))
                }
                _ => None,
            });
        let target = letterbox(viewport, frame.width as i32, frame.height as i32);
        if let (Some(skin), Some(panel)) = (chrome.as_ref(), stats_panel) {
            if let Ok(info) = self.controls.performance.lock() {
                let lines = info.lines(frame.width, frame.height);
                let _ = self
                    .stats_hud
                    .borrow_mut()
                    .update(window, skin, panel, &lines);
            }
        } else {
            self.stats_hud.borrow_mut().hide();
        }
        let overlays = [toolbar, None, mic_panel];
        let layout = ChromeLayout {
            client: rect_key(rect),
            viewport: rect_key(viewport),
            target: Some(rect_key(target)),
            overlays: overlays.map(|o| o.map(rect_key)),
            fullscreen,
        };
        drop(chrome);
        let now = Instant::now();
        let on_gpu = self.draw_surface(window, &frame, target, overlays);
        if !on_gpu {
            return true;
        }
        if frame.serial != self.presented.replace(frame.serial) {
            self.controls.first_presented.store(true, Ordering::Release);
            if let Ok(mut render) = self.controls.render_measurement.lock() {
                render.0 = render.0.saturating_add(1);
                render.1 += now.elapsed();
            }
        }
        self.last_chrome_layout.get() != Some(layout)
    }

    unsafe fn paint(&self, window: HWND, print_dc: HDC) {
        let rect = client_area(window);
        let chrome = self.chrome.borrow();
        let fullscreen = self.windowed.get().is_some();
        let viewport = chrome
            .as_ref()
            .map_or(rect, |skin| skin.viewport(rect, fullscreen));
        let mut frame = if self.playing.get() && self.failure.get().is_none() {
            self.picture.lock().ok().and_then(|slot| slot.clone())
        } else {
            None
        };
        let toolbar = chrome
            .as_ref()
            .filter(|_| fullscreen && self.show_toolbar.get())
            .map(|skin| skin.fullscreen_panel(viewport));
        let stats = self
            .controls
            .stats
            .load(Ordering::Relaxed)
            .then(|| {
                let skin = chrome.as_ref()?;
                let frame = frame.as_ref()?;
                let info = *self.controls.performance.lock().ok()?;
                let panel = skin.performance_panel(viewport, toolbar)?;
                Some((panel, info.lines(frame.width, frame.height)))
            })
            .flatten();
        let microphone = self
            .controls
            .microphone
            .as_ref()
            .and_then(|status| status.lock().ok())
            .and_then(|status| match status.state {
                MicrophoneState::Starting => Some("正在开启麦克风"),
                MicrophoneState::On => Some("麦克风正在共享"),
                MicrophoneState::Stopping => Some("正在停止共享麦克风"),
                _ => None,
            });
        let microphone =
            microphone.zip(chrome.as_ref().map(|skin| skin.microphone_panel(viewport)));
        let target = frame
            .as_ref()
            .map(|frame| letterbox(viewport, frame.width as i32, frame.height as i32));
        let mut hud_rendered = false;
        if print_dc.is_null() {
            if let (Some(skin), Some((panel, lines))) = (chrome.as_ref(), stats.as_ref()) {
                if self.controls.painting.load(Ordering::Relaxed) {
                    hud_rendered = self
                        .stats_hud
                        .borrow_mut()
                        .update(window, skin, *panel, lines);
                } else {
                    self.stats_hud.borrow_mut().hide();
                }
            } else {
                self.stats_hud.borrow_mut().hide();
            }
        }
        let overlays = [
            toolbar,
            if hud_rendered {
                None
            } else {
                stats.as_ref().map(|(panel, _)| *panel)
            },
            microphone.map(|(_, rect)| rect),
        ];
        let now = Instant::now();
        let presenting = print_dc.is_null() && self.controls.painting.load(Ordering::Relaxed);
        let on_gpu = match (frame.as_ref(), target) {
            (Some(frame), Some(target)) if presenting => {
                self.draw_surface(window, frame, target, overlays)
            }
            _ => false,
        };
        if presenting && !on_gpu && frame.as_ref().is_some_and(|frame| frame.format.hdr()) {
            self.failure.set(Some(
                "无法继续 HDR 播放。请检查当前显示器的 Windows HDR 设置。",
            ));
            self.stop.store(true, Ordering::Release);
            frame = None;
        }
        let mut update = PAINTSTRUCT::default();
        let screen_dc = if print_dc.is_null() {
            BeginPaint(window, &mut update)
        } else {
            print_dc
        };
        if screen_dc.is_null() {
            return;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let mut buffer = self.paint_buffer.borrow_mut();
        let dc = buffer.acquire(screen_dc, width, height);
        if let Some(skin) = chrome.as_ref().filter(|_| !fullscreen) {
            skin.paint_title(
                dc,
                rect,
                self.hovered.get(),
                self.pressed.get(),
                IsZoomed(window) != 0,
                self.playing.get(),
            );
        }
        if let (Some(frame), Some(target)) = (frame, target) {
            if !print_dc.is_null()
                || on_gpu
                || target.left != viewport.left
                || target.top != viewport.top
                || target.right != viewport.right
                || target.bottom != viewport.bottom
            {
                Chrome::paint_video_matte(dc, viewport);
            }
            let painted = on_gpu
                || (!frame.format.hdr()
                    && frame
                        .bitmap
                        .get_or_init(|| Bitmap::from_frame(&frame, self.full_color_range))
                        .draw(dc, target));
            if presenting && painted && frame.serial != self.presented.replace(frame.serial) {
                self.controls.first_presented.store(true, Ordering::Release);
                if let Ok(mut render) = self.controls.render_measurement.lock() {
                    render.0 = render.0.saturating_add(1);
                    render.1 += now.elapsed();
                }
            }
            if let Some(skin) = chrome.as_ref() {
                if toolbar.is_some() {
                    skin.paint_fullscreen_controls(dc, viewport, self.hovered.get());
                }
                if !hud_rendered {
                    if let Some((panel, lines)) = stats {
                        skin.paint_performance(dc, panel, &lines);
                    }
                }
                if let Some((label, panel)) = microphone {
                    skin.paint_microphone(dc, panel, label);
                }
            }
            if print_dc.is_null() {
                self.last_chrome_layout.set(Some(ChromeLayout {
                    client: rect_key(rect),
                    viewport: rect_key(viewport),
                    target: Some(rect_key(target)),
                    overlays: overlays.map(|o| o.map(rect_key)),
                    fullscreen,
                }));
            }
        } else {
            if let Some(skin) = chrome.as_ref() {
                skin.paint_wait(
                    dc,
                    viewport,
                    self.phase.get(),
                    self.failure.get(),
                    self.tick.get(),
                    self.hovered.get(),
                );
            }
            if print_dc.is_null() {
                self.last_chrome_layout.set(None);
            }
        }
        if dc != screen_dc {
            BitBlt(screen_dc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
        }
        drop(buffer);
        if print_dc.is_null() {
            EndPaint(window, &update);
        }
    }
}

unsafe fn start_wait_animation(window: HWND) {
    if chrome::animations_enabled() {
        SetTimer(window, SPINNER, 100, None);
    }
}

unsafe fn client_area(window: HWND) -> RECT {
    let mut area = RECT::default();
    GetClientRect(window, &mut area);
    area
}

unsafe fn initial_size(render_width: u32, render_height: u32) -> (i32, i32) {
    let dpi = GetDpiForSystem().max(96) as i32;
    let mut work = RECT::default();
    let bounds = (SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0)
        != 0)
        .then_some((work.right - work.left, work.bottom - work.top));
    initial_size_for_work_area(render_width, render_height, dpi, bounds)
}

fn initial_size_for_work_area(
    render_width: u32,
    render_height: u32,
    dpi: i32,
    bounds: Option<(i32, i32)>,
) -> (i32, i32) {
    let title = chrome::title_height(dpi);
    let min_width = chrome::scale(dpi, 620);
    let min_height = chrome::scale(dpi, 430);
    let mut width = (render_width.min(1440) as i32).max(min_width);
    let mut height = (render_height.min(960) as i32 + title).max(min_height);
    if let Some((work_width, work_height)) = bounds {
        width = width.min(work_width.max(1));
        height = height.min(work_height.max(1));
    }
    let viewport = chrome::rect(0, 0, width, (height - title).max(1));
    let video = letterbox(
        viewport,
        render_width.clamp(1, 8192) as i32,
        render_height.clamp(1, 8192) as i32,
    );
    (
        (video.right - video.left).max(min_width).min(width),
        (video.bottom - video.top + title)
            .max(min_height)
            .min(height),
    )
}

#[cfg(test)]
#[test]
fn initial_window_fits_the_stream_without_unnecessary_letterbox_bands() {
    assert_eq!(
        initial_size_for_work_area(1920, 1080, 96, Some((1920, 1040))),
        (1440, 854)
    );
    assert_eq!(
        initial_size_for_work_area(3840, 2160, 96, Some((1280, 680))),
        (1130, 680)
    );
    assert_eq!(
        initial_size_for_work_area(3440, 1440, 144, Some((980, 650))),
        (980, 645)
    );
    assert_eq!(
        initial_size_for_work_area(8, 8, 96, Some((800, 650))),
        (620, 430)
    );
}

fn letterbox(area: RECT, width: i32, height: i32) -> RECT {
    let wide = (area.right - area.left).max(1);
    let tall = (area.bottom - area.top).max(1);
    let (w, h) = if wide * height <= tall * width {
        (wide, (wide * height / width).max(1))
    } else {
        ((tall * width / height).max(1), tall)
    };
    let x = area.left + (wide - w) / 2;
    let y = area.top + (tall - h) / 2;
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn coordinates(value: LPARAM) -> (i32, i32) {
    (i32::from(value as i16), i32::from((value >> 16) as i16))
}

unsafe fn modifiers() -> u8 {
    let pressed = |code| GetKeyState(i32::from(code)) < 0;
    u8::from(pressed(VK_SHIFT))
        | u8::from(pressed(VK_CONTROL)) << 1
        | u8::from(pressed(VK_MENU)) << 2
        | u8::from(pressed(VK_LWIN) || pressed(VK_RWIN)) << 3
}

fn physical_virtual_key(code: u8, data: LPARAM) -> u8 {
    if (data >> 16) & 0xff == 0 { return code; }
    let extended = data & (1 << 24) != 0;
    match u16::from(code) {
        VK_SHIFT => (if (data >> 16) & 0xff == 0x36 { VK_RSHIFT } else { VK_LSHIFT }) as u8,
        VK_MENU => (if extended { VK_RMENU } else { VK_LMENU }) as u8,
        VK_CONTROL => (if extended { VK_RCONTROL } else { VK_LCONTROL }) as u8,
        _ => code,
    }
}

fn tracked_modifier(code: u8) -> u8 {
    match u16::from(code) {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => 1,
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => 2,
        VK_MENU | VK_LMENU | VK_RMENU => 4,
        VK_LWIN | VK_RWIN => 8,
        _ => 0,
    }
}

#[cfg(test)]
#[path = "window/shortcut_tests.rs"]
mod shortcut_tests;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

struct Bitmap {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Bitmap {
    unsafe fn draw(&self, dc: HDC, rect: RECT) -> bool {
        let bitmap = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                biHeight: -self.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        SetStretchBltMode(dc, COLORONCOLOR);
        StretchDIBits(
            dc,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            0,
            0,
            self.width,
            self.height,
            self.pixels.as_ptr().cast(),
            &bitmap,
            DIB_RGB_COLORS,
            SRCCOPY,
        ) > 0
    }

    fn from_frame(frame: &Picture, full_range: bool) -> Self {
        let width = frame.width as usize;
        let height = frame.height as usize;
        let mut pixels = Vec::with_capacity(width * height);
        let (offset, gain, red, green_cb, green_cr, blue) = if full_range {
            (0, 256, 403, 48, 120, 475)
        } else {
            (16, 298, 459, 55, 136, 541)
        };
        let convert = |y: u8, u: u8, v: u8| {
            let cb = i32::from(u) - 128;
            let cr = i32::from(v) - 128;
            let luma = gain * (i32::from(y) - offset).max(0);
            let clamp = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u32;
            let r = clamp(luma + red * cr);
            let g = clamp(luma - green_cb * cb - green_cr * cr);
            let b = clamp(luma + blue * cb);
            b | g << 8 | r << 16
        };
        match frame.format {
            PictureFormat::Nv12 => {
                let (y, uv) = frame.bytes.split_at(width * height);
                for (row, luma) in y.chunks_exact(width).enumerate() {
                    let chroma = &uv[(row / 2) * width..(row / 2 + 1) * width];
                    for (pair, uv) in luma.chunks_exact(2).zip(chroma.chunks_exact(2)) {
                        pixels.extend(pair.iter().map(|&y| convert(y, uv[0], uv[1])));
                    }
                }
            }
            PictureFormat::Chroma444(Packed444Format::Ayuv) => {
                pixels.extend(
                    frame
                        .bytes
                        .chunks_exact(4)
                        .map(|ayuv| convert(ayuv[2], ayuv[1], ayuv[0])),
                );
            }
            _ => unreachable!("HDR frames are drawn with D3D11"),
        }
        Self {
            width: frame.width as i32,
            height: frame.height as i32,
            pixels,
        }
    }
}

fn resolve_video_codec(
    requested: &str,
    server_codec_modes: Option<u32>,
    hdr: bool,
    enable_yuv444: bool,
    hevc_hw: bool,
) -> io::Result<Codec> {
    match requested {
        "auto" if enable_yuv444 => server_codec_modes
            .and_then(|modes| VideoProfile::preferred_444_codec(modes, hdr))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "The host did not advertise a compatible 4:4:4 codec",
                )
            }),
        "auto"
            if hdr
                && server_codec_modes
                    .is_some_and(|modes| modes & 0x0200 == 0 && modes & 0x020000 != 0) =>
        {
            Ok(Codec::Av1)
        }
        "auto" if hdr => Ok(Codec::Hevc),
        "auto" if server_codec_modes.is_some_and(|modes| modes & 0x0100 != 0) && hevc_hw => {
            Ok(Codec::Hevc)
        }
        "auto" | "H.264" => Ok(Codec::H264),
        "HEVC" => {
            if !hdr
                && !enable_yuv444
                && server_codec_modes.is_some_and(|modes| modes & 0x0100 == 0)
            {
                Ok(Codec::H264)
            } else {
                Ok(Codec::Hevc)
            }
        }
        "AV1" => {
            let av1_mask = match (hdr, enable_yuv444) {
                (false, false) => 0x010000,
                (true, false) => 0x020000,
                (false, true) => 0x200000,
                (true, true) => 0x400000,
            };
            if server_codec_modes.is_some_and(|modes| modes & av1_mask == 0) {
                resolve_video_codec("auto", server_codec_modes, hdr, enable_yuv444, hevc_hw)
            } else {
                Ok(Codec::Av1)
            }
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unsupported video codec",
        )),
    }
}

#[cfg(test)]
mod codec_tests {
    use super::*;

    #[test]
    fn auto_and_av1_fallback_when_host_lacks_av1() {
        // macOS M4 host: H.264 + HEVC + HEVC Main10 + HEVC 4:4:4, no AV1 bits.
        let mac_m4_modes = Some(0x180301);
        assert_eq!(
            resolve_video_codec("AV1", mac_m4_modes, false, false, true).unwrap(),
            Codec::Hevc
        );
        assert_eq!(
            resolve_video_codec("AV1", mac_m4_modes, false, false, false).unwrap(),
            Codec::H264
        );
        assert_eq!(
            resolve_video_codec("auto", mac_m4_modes, false, false, true).unwrap(),
            Codec::Hevc
        );
        assert_eq!(
            resolve_video_codec("auto", mac_m4_modes, true, false, true).unwrap(),
            Codec::Hevc
        );
        // Host supporting AV1 SDR keeps AV1 when explicitly selected.
        assert_eq!(
            resolve_video_codec("AV1", Some(0x010301), false, false, true).unwrap(),
            Codec::Av1
        );
        // Host supporting only H.264 falls back from HEVC/AV1 to H.264.
        assert_eq!(
            resolve_video_codec("HEVC", Some(0x0001), false, false, true).unwrap(),
            Codec::H264
        );
        assert_eq!(
            resolve_video_codec("AV1", Some(0x0001), false, false, true).unwrap(),
            Codec::H264
        );
    }
}
