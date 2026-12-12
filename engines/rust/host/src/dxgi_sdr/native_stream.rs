use super::{
    capture::{Desktop, Source},
    colorspace::{Colorspace, WgcMode},
    gpu::{surface_format, Converter},
    gpu_feed::{Published, Reader},
    nvenc::{Encoder, Settings},
    wgc, white,
};
use anyhow::{ensure, Context, Result};
use piulink_stream_rate::RateChange;
use std::{
    io::{BufRead, BufWriter, Write},
    mem::ManuallyDrop,
    os::windows::io::{AsRawHandle, FromRawHandle},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Graphics::{
    Direct3D::D3D_DRIVER_TYPE_HARDWARE,
    Direct3D11::*,
    Dxgi::Common::*,
    Dxgi::DXGI_OUTPUT_DESC,
    Gdi::HMONITOR,
};

// DESCRIBE precedes codec negotiation. Check for a working native RFI path
// on the default capture adapter; each live encoder checks its own codec caps.
pub fn probe_invalidation() -> Result<()> {
    probe(0, false, false, true)
}

pub fn probe_encoder(codec: u32) -> Result<()> {
    ensure!(codec <= 2, "unsupported video codec");
    probe(codec, false, false, false)
}

pub fn probe_main10(codec: u32) -> Result<()> {
    ensure!(matches!(codec, 1 | 2), "unsupported 10-bit codec");
    probe(codec, true, false, false)
}

pub fn probe_444(codec: u32, depth: u32) -> Result<()> {
    ensure!(
        (codec <= 2 && depth == 8) || (matches!(codec, 1 | 2) && depth == 10),
        "unsupported 4:4:4 probe"
    );
    probe(codec, depth == 10, true, false)
}

fn probe(codec: u32, main10: bool, chroma444: bool, invalidation: bool) -> Result<()> {
    let (format, rows) = surface_format(main10, chroma444);
    let mut device = None;
    let mut surface = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            Default::default(),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        device
            .context("missing default D3D11 device")?
            .CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: 320,
                    Height: 240 * rows,
                    ArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut surface),
            )?;
    }
    let mut encoder = Encoder::open(
        &surface.context("missing probe texture")?,
        &Settings {
            codec,
            width: 320,
            height: 240,
            numerator: 30,
            denominator: 1,
            kbps: 3000,
            refs: 0,
            color: desktop_codec_color(Colorspace::from_client(2, i32::from(main10), main10)),
            options: configured_tuning(),
        },
    )?;
    if !invalidation {
        ensure!(encoder.encode(1, true)?.1, "missing probe keyframe");
        return Ok(());
    }
    ensure!(
        encoder.supports_invalidation(),
        "reference invalidation unsupported"
    );
    ensure!(encoder.encode(1, true)?.1, "missing probe IDR");
    ensure!(!encoder.encode(2, false)?.1, "missing probe inter picture");
    ensure!(
        encoder.invalidate(2, 2) == Some(true),
        "driver declined reference invalidation"
    );
    encoder.encode(3, false)?;
    Ok(())
}

fn desktop_codec_color(color: Colorspace) -> super::colorspace::CodecColor {
    let mut codec = color.codec();
    if color.standard == super::colorspace::Standard::Rec709 {
        // BGRA desktops carry sRGB codes. The FP16-to-SDR shader produces
        // those same codes. Signal IEC 61966-2-1 with the Rec. 709 primaries.
        codec.transfer = 13;
    }
    codec
}

fn configured_tuning() -> super::nvenc::Tuning {
    super::nvenc::Tuning::read(
        std::env::var("PIULINK_CAPTURE_NVENC_PRESET").ok().as_deref(),
        std::env::var("PIULINK_CAPTURE_NVENC_MULTIPASS").ok().as_deref(),
        std::env::var("PIULINK_CAPTURE_NVENC_SPLIT").ok().as_deref(),
    )
}

fn apply_invalidation_result(result: Option<bool>, idr: &mut bool, recovered: &mut bool) {
    match result {
        Some(changed) => *recovered |= changed,
        None => *idr = true,
    }
}

struct LocalCapture {
    source: Source,
    _display: Option<crate::display_power::DisplayAwake>,
    _apartment: Option<wgc::Apartment>,
}

impl LocalCapture {
    fn open(
        method: &str,
        output: &crate::capture_topology::CaptureOutput,
        cursor_visible: bool,
    ) -> Result<Self> {
        let wgc_mode = WgcMode::from_method(method);
        let apartment = wgc_mode.is_some()
            .then(wgc::Apartment::initialize)
            .transpose()?;
        let display = crate::display_power::DisplayAwake::acquire();
        let mut source = if let Some(mode) = wgc_mode {
            Source::Graphics(wgc::Capture::open(
                &output.adapter,
                output.desc.Monitor,
                mode.captures_linear(),
                cursor_visible,
            )?)
        } else {
            ensure!(matches!(method, "scrgb-pq" | "scrgb" | "ddx"), "unsupported native capture method");
            Source::Duplication(Desktop::open(
                &output.adapter, &output.output, method != "ddx", method == "scrgb-pq",
            )?)
        };
        if matches!(source, Source::Duplication(_)) {
            source.set_cursor_visible(cursor_visible);
        }
        Ok(Self { source, _display: display, _apartment: apartment })
    }
}

fn conversion_input(method: &str, desc: &DXGI_OUTPUT_DESC) -> Result<(f32, u32)> {
    let wgc_mode = WgcMode::from_method(method);
    let rotation = if wgc_mode.is_some() {
        0
    } else {
        (4 - desc.Rotation.0.saturating_sub(1)).rem_euclid(4) as u32
    };
    let white = if method == "scrgb" || wgc_mode == Some(WgcMode::ScRgbToSdr) {
        white::white_scale(&desc.DeviceName).context("SDR white unavailable")?
    } else {
        1.0
    };
    Ok((white, rotation))
}

pub(super) fn publish_capture(method: &str, index: u32, monitor: usize) -> Result<()> {
    let output = crate::capture_topology::open_checked(index, monitor)?;
    let cursor = Arc::new(AtomicBool::new(super::capture::initial_cursor_visibility()));
    let active = Arc::new(AtomicBool::new(true));
    let mut current_cursor = cursor.load(Ordering::Relaxed);
    let (mut capture, frame) = super::capture::open_with_first(
        || {
            crate::capture_topology::ensure_current(&output.factory)?;
            LocalCapture::open(method, &output, current_cursor)
        },
        |capture, start| capture.source.first_frame(output.desc.Monitor, start),
    )?;
    {
        let cursor = cursor.clone();
        let active = active.clone();
        thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if let Some(visible) = super::capture::cursor_command(&line) {
                    cursor.store(visible, Ordering::Relaxed);
                }
            }
            active.store(false, Ordering::Release);
        });
    }
    let (texture, slice) = frame.texture()?;
    let mut publisher = Published::new(&texture)?;
    ensure!(publisher.publish(&texture, slice)?, "initial shared capture busy");
    drop(texture);
    drop(frame);
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut stdout = BufWriter::with_capacity(256 * 1024, &*raw_out);
    unsafe {
        let _ = windows_sys::Win32::System::Threading::SetPriorityClass(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            windows_sys::Win32::System::Threading::HIGH_PRIORITY_CLASS,
        );
        let _ = windows_sys::Win32::System::Threading::SetThreadPriority(
            windows_sys::Win32::System::Threading::GetCurrentThread(),
            windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST,
        );
    }
    let [metadata, first, second, third] = publisher.handles();
    writeln!(stdout, "{metadata} {first} {second} {third}")?;
    stdout.flush()?;
    eprintln!("Shared capture opened: {method} output {index}, pid {}", std::process::id());
    while active.load(Ordering::Acquire) {
        crate::capture_topology::ensure_current(&output.factory)?;
        let visible = cursor.load(Ordering::Relaxed);
        if visible != current_cursor {
            capture.source.set_cursor_visible(visible);
            current_cursor = visible;
        }
        if let Some(frame) = capture.source.next_before(Instant::now() + Duration::from_millis(16))? {
            let (texture, slice) = frame.texture()?;
            publisher.publish(&texture, slice)?;
        }
    }
    Ok(())
}

enum Input {
    Local(LocalCapture),
    Shared(Reader),
}

struct LocalDuplicationRecovery {
    index: u32,
    monitor: usize,
    scrgb: bool,
    pq: bool,
    expected_size: (u32, u32),
    expected_rotation: u32,
    running_as_system: bool,
    source: Option<Source>,
    lost_since: Option<Instant>,
    last_attempt: Option<Instant>,
}

impl LocalDuplicationRecovery {
    fn from_local(
        method: &str,
        index: u32,
        monitor: usize,
        capture: LocalCapture,
    ) -> Self {
        let (scrgb, pq) = (method != "ddx", method == "scrgb-pq");
        let (expected_size, expected_rotation, is_dup) = match &capture.source {
            Source::Duplication(desktop) => (desktop.size(), desktop.rotation(), true),
            Source::Graphics(_) => ((0, 0), 0, false),
        };
        let running_as_system = if is_dup {
            super::capture::thread_desktop::is_running_as_system()
        } else {
            false
        };
        Self {
            index,
            monitor,
            scrgb,
            pq,
            expected_size,
            expected_rotation,
            running_as_system,
            source: Some(capture.source),
            lost_since: None,
            last_attempt: None,
        }
    }

    fn is_duplication(&self) -> bool {
        self.expected_size != (0, 0)
    }

    fn try_reopen(
        &mut self,
        device: &ID3D11Device,
        output: &mut crate::capture_topology::CaptureOutput,
        cursor_visible: bool,
    ) -> Result<bool> {
        let now = Instant::now();
        if self.lost_since.is_some()
            && self
                .last_attempt
                .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(250))
        {
            return Ok(false);
        }
        let started = self.lost_since.get_or_insert(now);
        self.last_attempt = Some(now);
        self.source = None;
        let fresh = crate::capture_topology::open_checked(self.index, self.monitor);
        let attempt = fresh.and_then(|fresh_output| {
            let mut desktop = Desktop::reopen_on_device(
                device,
                &fresh_output.output,
                self.scrgb,
                self.pq,
                self.expected_size,
                self.expected_rotation,
            )?;
            let mut source = Source::Duplication(desktop);
            source.set_cursor_visible(cursor_visible);
            desktop = match source {
                Source::Duplication(d) => d,
                _ => unreachable!(),
            };
            Ok((fresh_output, Source::Duplication(desktop)))
        });
        match attempt {
            Ok((fresh_output, src)) => {
                *output = fresh_output;
                self.source = Some(src);
                self.lost_since = None;
                eprintln!("Recovered Desktop Duplication across desktop transition");
                Ok(true)
            }
            Err(err) if super::capture::is_geometry_changed(&err) => Err(err),
            Err(err) => {
                let max_wait = if self.running_as_system {
                    Duration::from_secs(30)
                } else {
                    Duration::from_millis(1500)
                };
                if started.elapsed() >= max_wait {
                    Err(err)
                } else {
                    Ok(false)
                }
            }
        }
    }
}

impl Input {
    fn open(method: &str, output: &crate::capture_topology::CaptureOutput) -> Result<Self> {
        if let Some(token) = std::env::var_os("PIULINK_CAPTURE_FEED") {
            let token = token.to_str().context("invalid shared capture token")?;
            let (pid, handles) = token.split_once(' ').context("invalid shared capture token")?;
            let handles = handles
                .split_ascii_whitespace()
                .map(str::parse)
                .collect::<std::result::Result<Vec<usize>, _>>()?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid shared capture handles"))?;
            return Ok(Self::Shared(Reader::open(&output.adapter, pid.parse()?, handles)?));
        }
        Ok(Self::Local(LocalCapture::open(
            method, output, super::capture::initial_cursor_visibility(),
        )?))
    }

    fn first_frame(&mut self, monitor: HMONITOR, start: Instant) -> Result<Option<super::capture::DesktopFrame>> {
        match self {
            Self::Local(capture) => Ok(Some(capture.source.first_frame(monitor, start)?)),
            Self::Shared(_) => Ok(None),
        }
    }
}

fn sample_shared_frame(
    due: Instant,
    mut wait_until: impl FnMut(Instant) -> Result<Instant>,
    mut read: impl FnMut() -> Result<Option<()>>,
) -> Result<bool> {
    // Sample at the normal conversion lead time. If the output has not
    // published a fresh image or a slot was busy, check once more without
    // blocking on the keyed mutex. Keep time for conversion before encoding.
    for lead_us in [2_000u64, 1_000, 300] {
        let now = wait_until(due - Duration::from_micros(lead_us))?;
        // A late encoder still needs the latest desktop image. The read uses
        // a brief mutex wait, so only skip further retries once past the deadline.
        if read()?.is_some() {
            return Ok(true);
        }
        if now >= due - Duration::from_micros(150) {
            break;
        }
    }
    Ok(false)
}

pub fn stream(args: &[String]) -> Result<()> {
    let adaptive = args.last().is_some_and(|s| s == "--adaptive");
    let args = if adaptive {
        &args[..args.len() - 1]
    } else {
        args
    };
    let chroma444 = args.last().is_some_and(|s| s == "--444");
    let args = if chroma444 {
        &args[..args.len() - 1]
    } else {
        args
    };
    let main10 = args.last().is_some_and(|s| s == "--main10");
    let args = if main10 {
        &args[..args.len() - 1]
    } else {
        args
    };
    let [source, index, monitor, width, height, rate, csc, codec, kbps, refs] = args else {
        anyhow::bail!("missing native capture or encoder settings");
    };
    let index = index.parse::<u32>()?;
    let monitor = monitor.parse::<usize>()?;
    let (n, d) = rate.split_once('/').context("invalid frame rate")?;
    let csc = csc.parse::<i32>()?;
    let pq = source == "scrgb-pq" || source == "wgc-pq";
    ensure!(!pq || main10, "PQ capture requires 10-bit encoding");
    let color = Colorspace::from_client(csc, i32::from(main10), pq);
    let settings = Settings {
        codec: codec.parse()?,
        width: width.parse()?,
        height: height.parse()?,
        numerator: n.parse()?,
        denominator: d.parse()?,
        kbps: kbps.parse()?,
        refs: refs.parse()?,
        color: desktop_codec_color(color),
        options: configured_tuning(),
    };
    ensure!(
        settings.width % 2 == 0
            && settings.height % 2 == 0
            && (64..=8192).contains(&settings.width)
            && (64..=8192).contains(&settings.height)
            && settings.denominator > 0
            && settings.numerator >= settings.denominator
            && u64::from(settings.numerator) <= 240 * u64::from(settings.denominator)
            && (0..=if main10 { 5 } else { 3 }).contains(&csc),
        "invalid native desktop parameters"
    );
    let driver = mini_nvcodec::require_nvenc().context("loading NVIDIA driver")?;
    ensure!(
        mini_nvcodec::NvencApiVersion::V13_0.supported_by(driver.max_supported_version),
        "driver needs compatibility encoder"
    );
    let mut output = crate::capture_topology::open_checked(index, monitor)?;
    let (white, rotation) = conversion_input(source, &output.desc)?;
    let initial_bounds = super::capture::monitor_rect(output.desc.Monitor)?;
    let initial_raw = (
        (initial_bounds.right - initial_bounds.left) as u32,
        (initial_bounds.bottom - initial_bounds.top) as u32,
    );
    let initial_logical = if rotation & 1 == 0 {
        initial_raw
    } else {
        (initial_raw.1, initial_raw.0)
    };
    let (input, first_frame) = super::capture::open_with_first(
        || {
            crate::capture_topology::ensure_current(&output.factory)?;
            Input::open(source, &output)
        },
        |input, start| input.first_frame(output.desc.Monitor, start),
    )?;
    let (first, slice) = match (&input, &first_frame) {
        (Input::Shared(reader), _) => (reader.textures()[0].clone(), 0),
        (Input::Local(_), Some(frame)) => frame.texture()?,
        _ => anyhow::bail!("missing native capture frame"),
    };
    let device = unsafe { first.GetDevice()? };
    let (format, rows) = surface_format(main10, chroma444);
    let mut surface = None;
    unsafe {
        device.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: settings.width,
                Height: settings.height * rows,
                ArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut surface),
        )?;
    }
    let surface = surface.context("allocate hardware encoder surface")?;
    let converter = match &input {
        Input::Local(_) => Converter::with_texture(
            &first, settings.width, settings.height, color, white, rotation, Some(&surface),
        )?,
        Input::Shared(reader) => Converter::with_shared_textures(
            reader.textures(), settings.width, settings.height, color, white, rotation, Some(&surface),
        )?,
    };
    let mut encoder = Encoder::open(&surface, &settings)?;
    if adaptive {
        ensure!(
            encoder.set_rate(RateChange::Enable),
            "restore adaptive encoder mode"
        );
        eprintln!("PLAUTORATE {}", encoder.target_kbps());
    }
    // Only this thread touches the D3D context and the NVENC session.
    let (send, commands) = mpsc::sync_channel(4);
    thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut stdout = BufWriter::with_capacity(256 * 1024, &*raw_out);
    unsafe {
        let _ = windows_sys::Win32::System::Threading::SetPriorityClass(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            windows_sys::Win32::System::Threading::HIGH_PRIORITY_CLASS,
        );
        let _ = windows_sys::Win32::System::Threading::SetThreadPriority(
            windows_sys::Win32::System::Threading::GetCurrentThread(),
            windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST,
        );
    }
    let epoch = Instant::now();
    let mut frame = 1u64;
    match &input {
        Input::Local(_) => converter.render(&first, slice)?,
        Input::Shared(reader) => {
            let deadline = Instant::now() + Duration::from_millis(100);
            while reader.read(1, |slot| converter.render_shared(slot))?.is_none() {
                ensure!(Instant::now() < deadline, "initial shared capture read timed out");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
    drop(first);
    drop(first_frame);
    let mut cursor_visible = super::capture::initial_cursor_visibility();
    enum StreamInput {
        Local(LocalDuplicationRecovery, Option<crate::display_power::DisplayAwake>, Option<wgc::Apartment>),
        Shared(Reader),
    }
    let mut stream_input = match input {
        Input::Local(mut capture) => {
            let display = capture._display.take();
            let apartment = capture._apartment.take();
            StreamInput::Local(
                LocalDuplicationRecovery::from_local(source, index, monitor, capture),
                display,
                apartment,
            )
        }
        Input::Shared(reader) => StreamInput::Shared(reader),
    };
    let period = Duration::from_nanos(
        1_000_000_000 * u64::from(settings.denominator) / u64::from(settings.numerator),
    );
    let timer = super::windows_timer::Timer::open().context("creating native encode deadline timer")?;
    let mut due = Instant::now();
    // Back-to-back IDRs can exhaust the encoder's low-latency bitrate budget.
    // Keep recovery pending until any IDR is emitted, allowing about 80 ms between IDRs.
    let minimum_idr_gap =
        (80 * u64::from(settings.numerator)).div_ceil(1000 * u64::from(settings.denominator));
    let mut pending_idr = false;
    loop {
        if !unsafe { output.factory.IsCurrent().as_bool() } {
            let (is_local_dup, expected_size) = match &stream_input {
                StreamInput::Local(local, _, _) if local.is_duplication() => (true, local.expected_size),
                _ => (false, initial_logical),
            };
            let fresh = if is_local_dup {
                crate::capture_topology::open_checked(index, monitor).ok()
            } else {
                Some(crate::capture_topology::open_checked(index, monitor)?)
            };
            if let Some(fresh) = fresh {
                let (_, fresh_rotation) = conversion_input(source, &fresh.desc)?;
                let bounds = super::capture::monitor_rect(fresh.desc.Monitor)?;
                let raw_size = (
                    (bounds.right - bounds.left) as u32,
                    (bounds.bottom - bounds.top) as u32,
                );
                let logical = if fresh_rotation & 1 == 0 {
                    raw_size
                } else {
                    (raw_size.1, raw_size.0)
                };
                ensure!(
                    logical == expected_size && fresh_rotation == rotation,
                    "capture geometry changed during desktop switch"
                );
                output = fresh;
            }
        }
        let mut recovered = false;
        loop {
            let cmd = match commands.try_recv() {
                Ok(cmd) => cmd,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Ok(());
                }
                Err(_) => break,
            };
            if let Some(visible) = super::capture::cursor_command(&cmd) {
                cursor_visible = visible;
                if let StreamInput::Local(local, _, _) = &mut stream_input {
                    if let Some(src) = &mut local.source {
                        src.set_cursor_visible(visible);
                    }
                }
            } else if cmd == "idr" {
                pending_idr = true;
            } else if let Some(range) = cmd.strip_prefix("invalidate ") {
                let parsed = range
                    .split_once(' ')
                    .and_then(|(f, l)| Some((f.parse().ok()?, l.parse().ok()?)));
                apply_invalidation_result(
                    parsed.and_then(|(f, l)| encoder.invalidate(f, l)),
                    &mut pending_idr,
                    &mut recovered,
                );
            } else if matches!(cmd.as_str(), "adaptive 0" | "adaptive 1") {
                let enabled = cmd == "adaptive 1";
                let change = if enabled {
                    RateChange::Enable
                } else {
                    RateChange::Disable
                };
                let accepted = encoder.set_rate(change);
                let state = if accepted { 1 + u32::from(enabled) } else { 0 };
                eprintln!(
                    "PLADAPT {} {state} {}",
                    u32::from(enabled),
                    encoder.target_kbps()
                );
            } else if let Some(target) = cmd
                .strip_prefix("rate ")
                .and_then(|s| s.parse::<u32>().ok())
            {
                let applied = encoder.set_rate(RateChange::Manual(target));
                let confirmed = if applied { encoder.target_kbps() } else { 0 };
                eprintln!("PLRATE {target} {confirmed}");
            }
        }
        let pts = epoch.elapsed().as_micros();
        let idr = frame == 1 || (pending_idr && encoder.can_force_idr(frame, minimum_idr_gap));
        let (data, key, qp) = encoder.encode(frame, idr)?;
        if key {
            pending_idr = false;
        }
        if let Some(target) = encoder.observe(data.len(), qp, key) {
            eprintln!("PLAUTORATE {target}");
        }
        eprintln!(
            "PLFRAME {} {} {} 1/1000000 {}",
            data.len(),
            if key {
                "K"
            } else if recovered {
                "R"
            } else {
                "N"
            },
            pts,
            frame
        );
        stdout.write_all(&data)?;
        stdout.flush()?;
        frame = frame.checked_add(1).context("frame sequence exhausted")?;
        // Acquire and convert while waiting for the next encode deadline. Sleeping
        // first adds the capture and GPU copy time to every frame interval.
        // As in Sunshine, send changed desktop images at the negotiated rate and
        // repeat a stationary image after two ticks to keep the decoder active.
        for _ in 0..2 {
            due += period;
            let fresh = match &mut stream_input {
                StreamInput::Local(local, _, _) => {
                    if let Some(src) = &mut local.source {
                        match src.next_for_encode(due, &timer) {
                            Ok(Some(next)) => {
                                let (texture, slice) = next.texture()?;
                                converter.render(&texture, slice)?;
                                local.lost_since = None;
                                true
                            }
                            Ok(None) => false,
                            Err(err)
                                if local.is_duplication()
                                    && super::capture::is_duplication_lost(&err) =>
                            {
                                eprintln!("Native Desktop Duplication lost during desktop transition: {err}");
                                if local.try_reopen(&device, &mut output, cursor_visible)? {
                                    pending_idr = true;
                                }
                                false
                            }
                            Err(err) => return Err(err),
                        }
                    } else if local.is_duplication() {
                        if local.try_reopen(&device, &mut output, cursor_visible)? {
                            pending_idr = true;
                        }
                        false
                    } else {
                        false
                    }
                }
                StreamInput::Shared(reader) => sample_shared_frame(
                    due,
                    |sample_at| {
                        timer.wait_until(sample_at)?;
                        Ok(Instant::now())
                    },
                    || reader.read(0, |slot| converter.render_shared(slot)),
                )?,
            };
            let now = Instant::now();
            let late = now >= due + period;
            if late {
                due = now;
            }
            timer.wait_until(due)?;
            if fresh || late || pending_idr {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_invalidation_result, desktop_codec_color, sample_shared_frame, Colorspace};
    use std::time::{Duration, Instant};

    #[test]
    fn rec709_desktops_signal_srgb_at_both_depths_and_ranges() {
        for csc in [2, 3] {
            for depth in [0, 1] {
                let color = Colorspace::from_client(csc, depth, false);
                let result = desktop_codec_color(color);
                assert_eq!((result.primaries, result.transfer, result.matrix), (1, 13, 1));
                assert_eq!(result.range, color.codec().range);
            }
        }
        for (csc, depth, hdr) in [(0, 0, false), (4, 1, false), (2, 1, true)] {
            let color = Colorspace::from_client(csc, depth, hdr);
            assert_eq!(desktop_codec_color(color).transfer, color.codec().transfer);
        }
    }

    #[test]
    fn shared_sampling_retries_once_for_an_image_published_late() {
        let due = Instant::now() + Duration::from_millis(4);
        let mut waits = Vec::new();
        let mut reads = [None, Some(())].into_iter();
        let fresh = sample_shared_frame(
            due,
            |at| {
                waits.push(at);
                Ok(at)
            },
            || Ok(reads.next().expect("unexpected attempt")),
        )
        .unwrap();
        assert!(fresh);
        assert_eq!(
            waits,
            [due - Duration::from_millis(2), due - Duration::from_millis(1)]
        );
        assert_eq!(reads.next(), None);
    }

    #[test]
    fn shared_sampling_stops_on_first_success() {
        let due = Instant::now() + Duration::from_millis(4);
        let mut attempts = 0;
        sample_shared_frame(due, Ok, || {
            attempts += 1;
            Ok(Some(()))
        })
        .unwrap();
        assert_eq!(attempts, 1);
    }

    #[test]
    fn late_shared_sampling_reads_once_even_after_consecutive_overruns() {
        let start = Instant::now();
        let mut samples = Vec::new();
        for frame in 1..=120 {
            let due = start + Duration::from_nanos(frame * 1_000_000_000 / 120);
            sample_shared_frame(
                due,
                |_| Ok(due + Duration::from_millis(1)),
                || {
                    samples.push(frame);
                    Ok((frame % 2 == 0).then_some(()))
                },
            )
            .unwrap();
        }
        assert_eq!(samples, (1..=120).collect::<Vec<_>>());
    }

    #[test]
    fn shared_sampling_reuses_the_previous_image_after_two_misses() {
        let due = Instant::now() + Duration::from_millis(4);
        let mut attempts = 0;
        let fresh = sample_shared_frame(due, Ok, || {
            attempts += 1;
            Ok(None)
        })
        .unwrap();
        assert!(!fresh);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn declined_or_unavailable_reference_invalidation_forces_idr() {
        let (mut idr, mut recovered) = (false, false);
        apply_invalidation_result(None, &mut idr, &mut recovered);
        assert!(idr);
        assert!(!recovered);
    }

    #[test]
    fn successful_and_duplicate_reference_invalidation_keep_expected_frame_kind() {
        let (mut idr, mut recovered) = (false, false);
        apply_invalidation_result(Some(false), &mut idr, &mut recovered);
        assert!(!idr);
        assert!(!recovered);

        let (mut idr, mut recovered) = (false, false);
        apply_invalidation_result(Some(true), &mut idr, &mut recovered);
        assert!(!idr);
        assert!(recovered);

        apply_invalidation_result(Some(false), &mut idr, &mut recovered);
        assert!(!idr);
        assert!(recovered);
    }

    #[test]
    fn declined_invalidation_does_not_clear_an_existing_idr_request() {
        let (mut idr, mut recovered) = (true, false);
        apply_invalidation_result(Some(true), &mut idr, &mut recovered);
        apply_invalidation_result(None, &mut idr, &mut recovered);
        assert!(idr);
        assert!(recovered);
    }
}
