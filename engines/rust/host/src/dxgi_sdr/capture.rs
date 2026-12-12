use super::cursor::{Cursor, Shape};
use super::wgc;
use super::windows_timer::Timer;
use anyhow::{bail, ensure, Context, Result};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{IUnknown, Interface, HRESULT},
    Win32::{
        Foundation::{S_OK, WAIT_ABANDONED},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
        },
    },
};
use windows_sys::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

#[path = "capture_wake.rs"]
mod capture_wake;
#[path = "thread_desktop.rs"]
pub(super) mod thread_desktop;

#[derive(Debug)]
pub(super) struct DuplicationLost(&'static str, HRESULT);

impl std::fmt::Display for DuplicationLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Desktop Duplication needs reopening ({}: {})", self.0, self.1)
    }
}
impl std::error::Error for DuplicationLost {}

#[derive(Debug)]
struct GeometryChanged;

impl std::fmt::Display for GeometryChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Desktop Duplication output geometry changed")
    }
}
impl std::error::Error for GeometryChanged {}

#[allow(dead_code)]
pub(super) fn is_duplication_lost(error: &anyhow::Error) -> bool {
    error.is::<DuplicationLost>()
}

#[allow(dead_code)]
pub(super) fn is_geometry_changed(error: &anyhow::Error) -> bool {
    error.is::<GeometryChanged>()
}

pub(super) fn open_with_first<S, F>(
    mut open: impl FnMut() -> Result<S>,
    mut first: impl FnMut(&mut S, Instant) -> Result<F>,
) -> Result<(S, F)> {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(2);
    loop {
        let mut source = open()?;
        match first(&mut source, start) {
            Ok(frame) => return Ok((source, frame)),
            Err(error) if error.is::<DuplicationLost>() => {
                // Release the old duplication before asking DXGI for the same output again.
                drop(source);
                let now = Instant::now();
                if now >= deadline {
                    return Err(error);
                }
                eprintln!("Reopening Desktop Duplication before its first desktop frame: {error}");
                std::thread::sleep((deadline - now).min(Duration::from_millis(150)));
            }
            Err(error) => return Err(error),
        }
    }
}

fn desktop_updated(accumulated_frames: u32, last_present_time: i64) -> bool {
    accumulated_frames != 0 || last_present_time != 0
}

pub(super) fn initial_cursor_visibility() -> bool {
    std::env::var("PIULINK_CAPTURE_CURSOR").as_deref() != Ok("0")
}

pub(super) fn cursor_command(line: &str) -> Option<bool> {
    match line {
        "cursor 0" => Some(false),
        "cursor 1" => Some(true),
        _ => None,
    }
}

pub(super) struct DpiContext(DPI_AWARENESS_CONTEXT);

impl DpiContext {
    pub(super) fn per_monitor() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

pub(super) fn monitor_rect(monitor: HMONITOR) -> Result<windows::Win32::Foundation::RECT> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    ensure!(
        unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool(),
        "capture monitor disappeared"
    );
    Ok(info.rcMonitor)
}

impl Drop for DpiContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub struct Desktop {
    duplication: IDXGIOutputDuplication,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    held: bool,
    size: (u32, u32),
    formats: Vec<DXGI_FORMAT>,
    format: Option<DXGI_FORMAT>,
    rotation: u32,
    hdr: bool,
    desktop: Option<ID3D11Texture2D>,
    cursor: Option<Cursor>,
    cursor_visible: bool,
    cursor_changed: bool,
    position: Option<[i32; 2]>,
    protected_notice: Option<Instant>,
    // Release the capture and graphics objects before restoring the thread.
    _thread_desktop: thread_desktop::Binding,
}

#[derive(Debug, PartialEq, Eq)]
enum Acquisition {
    Frame,
    Timeout,
    Reinitialize,
    Error,
}

const DUPLICATION_WAIT_ABANDONED: HRESULT = HRESULT(WAIT_ABANDONED.0 as i32);

fn classify_acquisition(status: HRESULT) -> Acquisition {
    match status {
        S_OK => Acquisition::Frame,
        DXGI_ERROR_WAIT_TIMEOUT => Acquisition::Timeout,
        DXGI_ERROR_ACCESS_LOST
        | DXGI_ERROR_ACCESS_DENIED
        | DXGI_ERROR_SESSION_DISCONNECTED
        | DUPLICATION_WAIT_ABANDONED => Acquisition::Reinitialize,
        _ if status == windows::Win32::Foundation::E_ACCESSDENIED => Acquisition::Reinitialize,
        _ => Acquisition::Error,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Release {
    Released,
    AlreadyReleased,
    Reinitialize,
    Error,
}

fn classify_release(status: HRESULT) -> Release {
    match status {
        S_OK => Release::Released,
        DXGI_ERROR_INVALID_CALL => Release::AlreadyReleased,
        DXGI_ERROR_ACCESS_LOST => Release::Reinitialize,
        _ => Release::Error,
    }
}

fn capture_formats(scrgb: bool, supports: impl Fn(DXGI_FORMAT) -> bool) -> Vec<DXGI_FORMAT> {
    let formats: &[DXGI_FORMAT] = if scrgb {
        &[DXGI_FORMAT_R16G16B16A16_FLOAT]
    } else {
        &[
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_B8G8R8X8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM,
        ]
    };
    formats
        .iter()
        .copied()
        .filter(|&format| supports(format))
        .collect()
}

fn retry_open<T, E>(
    mut open: impl FnMut() -> std::result::Result<T, E>,
    wait: impl FnOnce(),
) -> std::result::Result<T, E> {
    open().or_else(|_| {
        wait();
        open()
    })
}

impl Desktop {
    pub fn open(
        adapter: &IDXGIAdapter1,
        output: &IDXGIOutput,
        scrgb: bool,
        hdr: bool,
    ) -> Result<Self> {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        let device = device.context("missing Desktop Duplication D3D11 device")?;
        super::scheduling::tune(adapter, &device);
        Self::open_with_device(device, output, scrgb, hdr, None)
    }

    #[allow(dead_code)]
    pub fn reopen_on_device(
        device: &ID3D11Device,
        output: &IDXGIOutput,
        scrgb: bool,
        hdr: bool,
        expected_size: (u32, u32),
        expected_rotation: u32,
    ) -> Result<Self> {
        Self::open_with_device(
            device.clone(),
            output,
            scrgb,
            hdr,
            Some((expected_size, expected_rotation)),
        )
    }

    #[allow(dead_code)]
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    #[allow(dead_code)]
    pub fn rotation(&self) -> u32 {
        self.rotation
    }

    fn open_with_device(
        device: ID3D11Device,
        output: &IDXGIOutput,
        scrgb: bool,
        hdr: bool,
        expected: Option<((u32, u32), u32)>,
    ) -> Result<Self> {
        let mut thread_desktop = thread_desktop::Binding::new();
        thread_desktop.follow_input();
        // DuplicateOutput1 can reject a high-density output from a DPI-unaware thread.
        let _dpi = DpiContext::per_monitor();
        let context = unsafe { device.GetImmediateContext()? };
        let unknown: IUnknown = device.cast()?;
        let required = (D3D11_FORMAT_SUPPORT_TEXTURE2D.0
            | D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0
            | D3D11_FORMAT_SUPPORT_RENDER_TARGET.0
            | D3D11_FORMAT_SUPPORT_BLENDABLE.0) as u32;
        let mut formats = capture_formats(scrgb, |format| {
            unsafe { device.CheckFormatSupport(format) }
                .is_ok_and(|supported| supported & required == required)
        });
        ensure!(!formats.is_empty(), "No compatible Desktop Duplication formats");
        let pause = || {
            thread::sleep(Duration::from_millis(200));
            thread_desktop.follow_input();
        };
        let duplication = match output.cast::<IDXGIOutput5>() {
            Ok(output) => retry_open(
                || unsafe { output.DuplicateOutput1(&unknown, 0, &formats) },
                pause,
            )
            .context("opening Desktop Duplication with IDXGIOutput5")?,
            Err(error)
                if formats.contains(&DXGI_FORMAT_B8G8R8A8_UNORM)
                    && error.code() == windows::Win32::Foundation::E_NOINTERFACE =>
            {
                let output: IDXGIOutput1 = output.cast()?;
                formats = vec![DXGI_FORMAT_B8G8R8A8_UNORM];
                retry_open(|| unsafe { output.DuplicateOutput(&unknown) }, pause)
                    .context("opening legacy Desktop Duplication")?
            }
            Err(error) => return Err(error).context("querying the Desktop Duplication output"),
        };
        let dup = unsafe { duplication.GetDesc() };
        let output = unsafe { output.GetDesc()? };
        let rotation = output.Rotation.0.saturating_sub(1) as u32;
        // The DXGI output can cache logical coordinates from the factory's DPI context.
        let monitor = monitor_rect(output.Monitor)?;
        let (width, height) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        if !(rotation < 4 && width > 0 && height > 0 && output.Rotation == dup.Rotation) {
            return Err(GeometryChanged.into());
        }
        let size = if rotation & 1 == 0 {
            (width as u32, height as u32)
        } else {
            (height as u32, width as u32)
        };
        if let Some((expected_size, expected_rotation)) = expected {
            if size != expected_size || rotation != expected_rotation {
                return Err(GeometryChanged.into());
            }
        }
        Ok(Self {
            duplication,
            device,
            context,
            held: false,
            size,
            formats,
            format: None,
            rotation,
            hdr,
            desktop: None,
            cursor: None,
            cursor_visible: true,
            cursor_changed: false,
            position: None,
            protected_notice: None,
            _thread_desktop: thread_desktop,
        })
    }

    // The duplicated surface becomes invalid on release. Keep a clean local copy
    // for hardware-pointer updates that arrive without a new desktop presentation.
    pub fn next_before(&mut self, deadline: Instant) -> Result<Option<ID3D11Texture2D>> {
        loop {
            self.release()?;
            if std::mem::take(&mut self.cursor_changed) {
                if let Some(surface) = self.render_cached()? {
                    return Ok(Some(surface));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout = remaining.as_millis().min(u32::MAX as u128) as u32;
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            // Preserve nonnegative status values such as WAIT_ABANDONED.
            // The generated Win32 Result wrapper maps them to Ok(()).
            // The resource out parameter uses the binding's nullable COM handle layout.
            let status = unsafe {
                (self.duplication.vtable().AcquireNextFrame)(
                    self.duplication.as_raw(),
                    timeout,
                    &mut info,
                    std::ptr::from_mut(&mut resource).cast(),
                )
            };
            match classify_acquisition(status) {
                Acquisition::Frame => self.held = true,
                Acquisition::Timeout => return Ok(None),
                Acquisition::Reinitialize => {
                    return Err(DuplicationLost("acquire", status).into());
                }
                Acquisition::Error => bail!("acquiring DXGI desktop frame: {status}"),
            }
            if info.ProtectedContentMaskedOut.as_bool()
                && self
                    .protected_notice
                    .is_none_or(|notice| notice.elapsed() >= Duration::from_secs(10))
            {
                eprintln!("Windows masked protected content in Desktop Duplication");
                self.protected_notice = Some(Instant::now());
            }
            let presented = desktop_updated(info.AccumulatedFrames, info.LastPresentTime);
            let pointer_moved = info.LastMouseUpdateTime != 0;
            if pointer_moved {
                self.position = info.PointerPosition.Visible.as_bool().then_some([
                    info.PointerPosition.Position.x,
                    info.PointerPosition.Position.y,
                ]);
            }
            if info.PointerShapeBufferSize != 0 {
                let shape = self.pointer_shape(info.PointerShapeBufferSize)?;
                let cursor = match &mut self.cursor {
                    Some(cursor) => cursor,
                    None => self
                        .cursor
                        .insert(Cursor::new(&self.device, self.rotation, self.hdr)?),
                };
                cursor.set_shape(&self.device, shape)?;
            }
            if presented {
                let texture: ID3D11Texture2D =
                    resource.context("missing DXGI desktop surface")?.cast()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut desc) };
                ensure!(
                    (desc.Width, desc.Height) == self.size
                        && self.format.map_or_else(
                            || self.formats.contains(&desc.Format),
                            |format| desc.Format == format,
                        )
                        && desc.ArraySize == 1
                        && desc.MipLevels == 1,
                    "Desktop Duplication texture changed: expected {:?} {:?}, got {}x{} {:?} (array {}, mip {})",
                    self.size, self.format, desc.Width, desc.Height, desc.Format, desc.ArraySize, desc.MipLevels
                );
                self.format = Some(desc.Format);
                let cached = match &self.desktop {
                    Some(cached) => cached,
                    None => self.desktop.insert(super::gpu::texture(
                        &self.device,
                        &D3D11_TEXTURE2D_DESC {
                            Usage: D3D11_USAGE_DEFAULT,
                            CPUAccessFlags: 0,
                            BindFlags: 0,
                            MiscFlags: 0,
                            ..desc
                        },
                    )?),
                };
                unsafe { self.context.CopyResource(cached, &texture) };
            }
            if presented || pointer_moved || info.PointerShapeBufferSize != 0 {
                if let Some(surface) = self.render_cached()? {
                    return Ok(Some(surface));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    fn render_cached(&mut self) -> Result<Option<ID3D11Texture2D>> {
        let Some(desktop) = &self.desktop else {
            return Ok(None);
        };
        let surface = match (self.cursor_visible, self.position, &mut self.cursor) {
            (true, Some(position), Some(cursor)) => cursor.composite(
                &self.device,
                &self.context,
                desktop,
                position,
                self.size,
                self.format.context("missing cached desktop format")?,
            )?,
            _ => desktop.clone(),
        };
        Ok(Some(surface))
    }

    fn pointer_shape(&self, bytes: u32) -> Result<Shape> {
        ensure!(bytes <= 16 * 1024 * 1024, "DXGI pointer shape too large");
        let mut data = vec![0; bytes as usize];
        let mut size = 0;
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        unsafe {
            self.duplication.GetFramePointerShape(
                bytes,
                data.as_mut_ptr().cast(),
                &mut size,
                &mut info,
            )?;
        }
        Shape::decode(
            data.get(..size as usize)
                .context("truncated DXGI pointer shape")?,
            &info,
        )
    }

    fn release(&mut self) -> Result<()> {
        if std::mem::take(&mut self.held) {
            let status = unsafe {
                (self.duplication.vtable().ReleaseFrame)(self.duplication.as_raw())
            };
            match classify_release(status) {
                Release::Released => {}
                Release::AlreadyReleased => eprintln!("Desktop Duplication frame was already released"),
                Release::Reinitialize => {
                    return Err(DuplicationLost("release", status).into());
                }
                Release::Error => bail!("releasing DXGI desktop frame: {status}"),
            }
        }
        Ok(())
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_reopens_only_lost_duplication_and_releases_the_old_owner() {
        use std::cell::Cell;
        use std::rc::Rc;

        for (failures, lost, expected_opens, expected_frame) in [
            (0, true, 1, Some(42)),
            (1, true, 2, Some(42)),
            (2, true, 3, Some(42)),
            (1, false, 1, None),
        ] {
            let device = Rc::new(());
            let opened = Cell::new(0);
            let mut deadline_origin = None;
            let result = open_with_first(
                || {
                    assert_eq!(Rc::strong_count(&device), 1);
                    opened.set(opened.get() + 1);
                    Ok(device.clone())
                },
                |_, origin| {
                    assert_eq!(*deadline_origin.get_or_insert(origin), origin);
                    if opened.get() <= failures {
                        if lost { return Err(DuplicationLost("acquire", DXGI_ERROR_ACCESS_LOST).into()); }
                        bail!("unrelated capture error");
                    }
                    Ok(42)
                },
            );
            assert_eq!(opened.get(), expected_opens);
            assert_eq!(result.ok().map(|(_, frame)| frame), expected_frame);
        }
    }

    #[test]
    fn abandoned_acquisition_does_not_own_a_frame() {
        let status = DUPLICATION_WAIT_ABANDONED;
        assert!(status.is_ok());
        assert_eq!(classify_acquisition(status), Acquisition::Reinitialize);
        assert_eq!(classify_acquisition(S_OK), Acquisition::Frame);
    }

    #[test]
    fn duplication_formats_preserve_order_and_do_not_downgrade_scrgb() {
        assert_eq!(
            capture_formats(false, |format| format != DXGI_FORMAT_B8G8R8X8_UNORM),
            [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM]
        );
        assert_eq!(
            capture_formats(true, |_| true),
            [DXGI_FORMAT_R16G16B16A16_FLOAT]
        );
        assert!(capture_formats(true, |format| format == DXGI_FORMAT_B8G8R8A8_UNORM).is_empty());
    }

    #[test]
    #[ignore = "requires a D3D11 GPU and the bundled shader compiler"]
    fn duplication_sdr_textures_convert_to_equal_nv12() {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .unwrap()
        };
        let device = device.unwrap();
        let mut frames = Vec::new();
        let size = 64;
        let colors = [[0, 0, 0], [240, 20, 40], [30, 180, 55], [255, 255, 255]];
        for format in capture_formats(false, |_| true) {
            let mut pixels = Vec::with_capacity(size * size * 4);
            for y in 0..size {
                for x in 0..size {
                    let quadrant = usize::from(x >= size / 2) + 2 * usize::from(y >= size / 2);
                    let [red, green, blue] = colors[quadrant];
                    let pixel = if format == DXGI_FORMAT_R8G8B8A8_UNORM {
                        [red, green, blue, 255u8]
                    } else {
                        [blue, green, red, 255u8]
                    };
                    pixels.extend_from_slice(&pixel);
                }
            }
            let mut texture = None;
            unsafe {
                device
                    .CreateTexture2D(
                        &D3D11_TEXTURE2D_DESC {
                            Width: size as u32,
                            Height: size as u32,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: format,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                            ..Default::default()
                        },
                        Some(&D3D11_SUBRESOURCE_DATA {
                            pSysMem: pixels.as_ptr().cast(),
                            SysMemPitch: size as u32 * 4,
                            ..Default::default()
                        }),
                        Some(&mut texture),
                    )
                    .unwrap()
            };
            let texture = texture.unwrap();
            let mut render_target = None;
            unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut render_target)) }
                .unwrap();
            let converter = super::super::gpu::Converter::raw(
                &texture,
                size as u32,
                size as u32,
                super::super::colorspace::Colorspace::from_client(2, 0, false),
                0.55,
                0,
                false,
            )
            .unwrap();
            converter.render(&texture, 0).unwrap();
            let mut frame = Vec::new();
            converter.read(&mut frame).unwrap();
            assert_eq!(frame.len(), size * size * 3 / 2);
            frames.push(frame);
        }
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], frames[1]);
        assert_eq!(frames[0], frames[2]);
        assert_eq!(frames[0][16 * size + 16], 16);
        assert_eq!(frames[0][48 * size + 48], 235);
        assert_ne!(frames[0][16 * size + 48], frames[0][48 * size + 16]);
    }
}

pub(super) enum Source {
    Graphics(wgc::Capture),
    Duplication(Desktop),
}

impl Source {
    pub(super) fn first_frame(&mut self, monitor: HMONITOR, start: Instant) -> Result<DesktopFrame> {
        let wake = std::env::var("PIULINK_CAPTURE_WAKE").as_deref() == Ok("1");
        capture_wake::first(
            start, wake, |deadline| self.next_before(deadline),
            || {
                crate::display_power::wake();
                if capture_wake::wake_cursor(monitor) {
                    eprintln!("Desktop capture requested an initial cursor wake");
                }
            },
        )?.context("capture did not deliver the initial desktop frame")
    }

    pub(super) fn set_cursor_visible(&mut self, visible: bool) {
        match self {
            Self::Graphics(capture) => {
                if let Err(error) = capture.set_cursor_visible(visible) {
                    eprintln!("WGC cursor visibility unavailable: {error}");
                }
            }
            Self::Duplication(capture) => {
                capture.cursor_changed |= capture.cursor_visible != visible;
                capture.cursor_visible = visible;
            }
        }
    }

    pub(super) fn next_for_encode(&mut self, deadline: Instant, timer: &Timer) -> Result<Option<DesktopFrame>> {
        if matches!(self, Self::Duplication(_)) {
            // DXGI's blocking millisecond wait can overrun an entire frame
            // period. Poll nonblocking near the deadline with brief retries so
            // DWM VSync flips landing in the final 2 ms are not skipped for a
            // full extra frame period.
            for margin_us in [3_500u64, 2_000, 1_000, 300] {
                let target = deadline.checked_sub(Duration::from_micros(margin_us)).unwrap_or(deadline);
                timer.wait_until(target)?;
                if let Some(frame) = self.next_before(Instant::now())? {
                    return Ok(Some(frame));
                }
            }
            return Ok(None);
        }
        self.next_before(deadline)
    }

    pub(super) fn next_before(&mut self, deadline: Instant) -> Result<Option<DesktopFrame>> {
        match self {
            Self::Graphics(capture) => {
                Ok(capture.next_before(deadline)?.map(DesktopFrame::Graphics))
            }
            Self::Duplication(capture) => Ok(capture
                .next_before(deadline)?
                .map(DesktopFrame::Duplication)),
        }
    }
}

pub(super) enum DesktopFrame {
    Graphics(wgc::Frame),
    Duplication(ID3D11Texture2D),
}

impl DesktopFrame {
    pub(super) fn texture(&self) -> Result<(ID3D11Texture2D, u32)> {
        match self {
            Self::Graphics(frame) => Ok((frame.texture()?, 0)),
            Self::Duplication(texture) => Ok((texture.clone(), 0)),
        }
    }
}
