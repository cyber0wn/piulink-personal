#[cfg(not(windows))]
fn main() {
    eprintln!("piulink-dxgi-sdr.rs is only used by the Windows Host backend.");
    std::process::exit(1);
}

#[cfg(windows)]
use anyhow::{ensure, Context, Result};
#[cfg(windows)]
use std::{
    io::{self, BufRead, BufWriter, Write},
    mem::ManuallyDrop,
    os::windows::io::{AsRawHandle, FromRawHandle},
    sync::{atomic::{AtomicBool, Ordering}, Arc},
};
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::HMONITOR;
#[cfg(windows)]
#[path = "../dxgi_sdr/capture.rs"]
mod capture;
#[cfg(windows)]
#[path = "../capture_topology.rs"]
mod capture_topology;
#[cfg(windows)]
#[path = "../display_power.rs"]
mod display_power;
#[cfg(windows)]
#[path = "../colorspace.rs"]
mod colorspace;
#[cfg(windows)]
#[path = "../dxgi_sdr/cursor.rs"]
mod cursor;
#[cfg(windows)]
#[path = "../dxgi_sdr/gdi.rs"]
mod gdi;
#[cfg(windows)]
#[path = "../dxgi_sdr/gpu.rs"]
mod gpu;
#[cfg(windows)]
#[path = "../dxgi_sdr/gpu_feed.rs"]
mod gpu_feed;
#[cfg(windows)]
#[path = "../dxgi_sdr/nvenc.rs"]
mod nvenc;
#[cfg(windows)]
#[path = "../dxgi_sdr/scheduling.rs"]
mod scheduling;
#[cfg(windows)]
#[path = "../dxgi_sdr/wgc.rs"]
mod wgc;
#[cfg(windows)]
#[path = "../windows_timer.rs"]
mod windows_timer;
#[cfg(windows)]
#[path = "../dxgi_sdr/white.rs"]
mod white;

#[cfg(windows)]
#[path = "../dxgi_sdr/native_stream.rs"]
mod native_stream;
#[cfg(windows)]
fn main() -> Result<()> {
    match run() {
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        result => result,
    }
}

#[cfg(windows)]
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--probe-rfi"] {
        return native_stream::probe_invalidation();
    }
    if let [flag, codec] = args.as_slice() {
        if flag == "--probe-encoder" {
            return native_stream::probe_encoder(codec.parse()?);
        }
        if flag == "--probe-main10" {
            return native_stream::probe_main10(codec.parse()?);
        }
    }
    if let [flag, codec, depth] = args.as_slice() {
        if flag == "--probe-444" {
            return native_stream::probe_444(codec.parse()?, depth.parse()?);
        }
    }
    if args.first().is_some_and(|s| s == "--nvenc") {
        return native_stream::stream(&args[1..]);
    }
    if let [flag, source, index, monitor] = args.as_slice() {
        if flag == "--publish-capture" {
            return native_stream::publish_capture(source, index.parse()?, monitor.parse()?);
        }
    }
    if let [flag, monitor, width, height, rate] = args.as_slice() {
        if flag == "--gdi" {
            let _dpi = capture::DpiContext::per_monitor();
            let _display_awake = display_power::DisplayAwake::acquire();
            let mut desktop = gdi::Desktop::open(
                HMONITOR(monitor.parse::<usize>()? as _),
                width.parse()?,
                height.parse()?,
            )?;
            return stream_gdi(&mut desktop, frame_period(rate)?, raw_cursor_control());
        }
    }
    let chroma444 = args.last().is_some_and(|arg| arg == "--444");
    let args = &args[..args.len() - usize::from(chroma444)];
    let main10 = args.last().is_some_and(|arg| arg == "--main10");
    let args = &args[..args.len() - usize::from(main10)];
    use colorspace::WgcMode;
    let option = args.last().and_then(|arg| arg.strip_prefix("--"));
    let wgc_mode = option.and_then(WgcMode::from_method);
    let (values, scrgb, pq) = match (option, wgc_mode) {
        (_, Some(mode)) => (&args[..args.len() - 1], mode.captures_linear(), mode == WgcMode::Pq),
        (Some("scrgb-pq"), None) => (&args[..args.len() - 1], true, true),
        (Some("bgra"), None) => (&args[..args.len() - 1], false, false),
        _ => (args, true, false),
    };
    let [index, width, height, rate, csc, monitor] = values else {
        anyhow::bail!("expected output, width, height, refresh fraction, CSC mode and monitor")
    };
    let index = index.parse::<u32>()?;
    let (width, height, csc) = (
        width.parse::<u32>()?,
        height.parse::<u32>()?,
        csc.parse::<i32>()?,
    );
    let period = frame_period(rate)?;
    ensure!(
        (64..=3840).contains(&width)
            && (64..=2160).contains(&height)
            && width % 2 == 0
            && height % 2 == 0
            && (!pq || main10)
            && (0..=if main10 { 5 } else { 3 }).contains(&csc),
        "unsupported capture parameters"
    );
    let _apartment = wgc_mode.is_some().then(wgc::Apartment::initialize).transpose()?;
    let monitor_handle = monitor.parse::<usize>()?;
    let mut current_output = capture_topology::open_checked(index, monitor_handle)?;
    let _display_awake = display_power::DisplayAwake::acquire();
    let scale = if scrgb && !pq {
        white::white_scale(&current_output.desc.DeviceName)
            .context("SDR white unavailable for selected output")?
    } else {
        1.0
    };
    let rotation = if wgc_mode.is_some() {
        0
    } else {
        (4 - current_output.desc.Rotation.0.saturating_sub(1)).rem_euclid(4) as u32
    };
    let desired_cursor = raw_cursor_control();
    let mut current_cursor = desired_cursor.load(Ordering::Relaxed);
    let (desktop_initial, first_frame) = capture::open_with_first(
        || {
            capture_topology::ensure_current(&current_output.factory)?;
            if let Some(mode) = wgc_mode {
                Ok(capture::Source::Graphics(wgc::Capture::open(
                    &current_output.adapter,
                    current_output.desc.Monitor,
                    mode.captures_linear(),
                    current_cursor,
                )?))
            } else {
                let mut source = capture::Source::Duplication(capture::Desktop::open(
                    &current_output.adapter,
                    &current_output.output,
                    scrgb,
                    pq,
                )?);
                source.set_cursor_visible(current_cursor);
                Ok(source)
            }
        },
        |source, start| source.first_frame(current_output.desc.Monitor, start),
    )?;
    let (first, slice) = first_frame.texture()?;
    let device = unsafe { first.GetDevice()? };
    let color = colorspace::Colorspace::from_client(csc, i32::from(main10), pq);
    let converter = gpu::Converter::raw(&first, width, height, color, scale, rotation, chroma444)?;
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut out = BufWriter::with_capacity(256 * 1024, &*raw_out);
    converter.render(&first, slice)?;
    drop(first_frame);
    drop(first);
    let running_as_system = capture::thread_desktop::is_running_as_system();
    let expected_dup = match &desktop_initial {
        capture::Source::Duplication(d) => Some((d.size(), d.rotation())),
        capture::Source::Graphics(_) => None,
    };
    let mut desktop = Some(desktop_initial);
    let mut lost_since: Option<Instant> = None;
    let mut last_reopen: Option<Instant> = None;
    let try_reopen_dup = |desktop: &mut Option<capture::Source>,
                              lost_since: &mut Option<Instant>,
                              last_reopen: &mut Option<Instant>,
                              current_output: &mut capture_topology::CaptureOutput,
                              cursor_visible: bool| -> Result<()> {
        let Some((exp_size, exp_rot)) = expected_dup else {
            return Ok(());
        };
        let now = Instant::now();
        if lost_since.is_some()
            && last_reopen
                .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(250))
        {
            return Ok(());
        }
        let started = lost_since.get_or_insert(now);
        *last_reopen = Some(now);
        *desktop = None;
        let fresh = capture_topology::open_checked(index, monitor_handle);
        match fresh.and_then(|o| {
            let d = capture::Desktop::reopen_on_device(
                &device,
                &o.output,
                scrgb,
                pq,
                exp_size,
                exp_rot,
            )?;
            let mut src = capture::Source::Duplication(d);
            src.set_cursor_visible(cursor_visible);
            Ok((o, src))
        }) {
            Ok((o, src)) => {
                *current_output = o;
                *desktop = Some(src);
                *lost_since = None;
            }
            Err(err) if capture::is_geometry_changed(&err) => return Err(err),
            Err(err) => {
                let max_wait = if running_as_system {
                    Duration::from_secs(30)
                } else {
                    Duration::from_millis(1500)
                };
                if started.elapsed() >= max_wait {
                    return Err(err);
                }
            }
        }
        Ok(())
    };
    let timer = windows_timer::Timer::open().context("creating capture deadline timer")?;
    let mut due = Instant::now();
    loop {
        if !unsafe { current_output.factory.IsCurrent().as_bool() } {
            if let Some((exp_size, exp_rot)) = expected_dup {
                if let Ok(fresh) = capture_topology::open_checked(index, monitor_handle) {
                    let fresh_rot = (4 - fresh.desc.Rotation.0.saturating_sub(1)).rem_euclid(4) as u32;
                    let bounds = capture::monitor_rect(fresh.desc.Monitor)?;
                    let raw = (
                        (bounds.right - bounds.left) as u32,
                        (bounds.bottom - bounds.top) as u32,
                    );
                    let logical = if fresh.desc.Rotation.0.saturating_sub(1) & 1 == 0 {
                        raw
                    } else {
                        (raw.1, raw.0)
                    };
                    ensure!(
                        logical == exp_size
                            && (fresh.desc.Rotation.0.saturating_sub(1) as u32) == exp_rot
                            && fresh_rot == rotation,
                        "capture geometry changed during desktop switch"
                    );
                    current_output = fresh;
                }
            } else {
                capture_topology::ensure_current(&current_output.factory)?;
            }
        }
        converter.read(&mut out)?;
        out.flush()?;
        due += period;
        let desired = desired_cursor.load(Ordering::Relaxed);
        if desired != current_cursor {
            if let Some(src) = &mut desktop {
                src.set_cursor_visible(desired);
            }
            current_cursor = desired;
        }
        if let Some(src) = &mut desktop {
            match src.next_for_encode(due, &timer) {
                Ok(Some(frame)) => {
                    let (texture, slice) = frame.texture()?;
                    converter.render(&texture, slice)?;
                    lost_since = None;
                }
                Ok(None) => {}
                Err(err) if expected_dup.is_some() && capture::is_duplication_lost(&err) => {
                    eprintln!("Raw Desktop Duplication lost during desktop transition: {err}");
                    try_reopen_dup(
                        &mut desktop,
                        &mut lost_since,
                        &mut last_reopen,
                        &mut current_output,
                        current_cursor,
                    )?;
                }
                Err(err) => return Err(err),
            }
        } else {
            try_reopen_dup(
                &mut desktop,
                &mut lost_since,
                &mut last_reopen,
                &mut current_output,
                current_cursor,
            )?;
        }
        let now = Instant::now();
        if now >= due + period {
            due = now;
        }
        timer.wait_until(due)?;
    }
}

#[cfg(windows)]
fn frame_period(rate: &str) -> Result<Duration> {
    let (n, d) = rate.split_once('/').context("invalid frame rate")?;
    let (n, d) = (n.parse::<u32>()? as u64, d.parse::<u32>()? as u64);
    ensure!(
        d != 0 && n >= d && n <= 240 * d,
        "unsupported capture frame rate"
    );
    Ok(Duration::from_nanos(1_000_000_000 * d / n))
}

#[cfg(windows)]
fn raw_cursor_control() -> Arc<AtomicBool> {
    let visible = Arc::new(AtomicBool::new(capture::initial_cursor_visibility()));
    let desired = visible.clone();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(value) = capture::cursor_command(&line) {
                desired.store(value, Ordering::Relaxed);
            }
        }
    });
    visible
}

#[cfg(windows)]
fn stream_gdi(desktop: &mut gdi::Desktop, period: Duration, cursor: Arc<AtomicBool>) -> Result<()> {
    let stdout_lock = std::io::stdout().lock();
    let raw_out = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(stdout_lock.as_raw_handle()) });
    let mut out = BufWriter::with_capacity(256 * 1024, &*raw_out);
    let mut due = Instant::now();
    loop {
        out.write_all(desktop.frame(cursor.load(Ordering::Relaxed))?)?;
        out.flush()?;
        due += period;
        let now = Instant::now();
        if now >= due + period {
            due = now;
        }
        std::thread::sleep(due.saturating_duration_since(now));
    }
}
