use crate::windows_timer::Timer;
use anyhow::{ensure, Context, Result};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::{
    core::{factory, Error, IInspectable, Interface},
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11CreateDevice, ID3D11Multithread, ID3D11Texture2D,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
            },
            Dxgi::{IDXGIAdapter1, IDXGIDevice},
            Gdi::HMONITOR,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
        },
    },
};

const BUFFERS: i32 = 2;

pub struct Apartment;

impl Apartment {
    pub fn initialize() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

pub struct Frame(Direct3D11CaptureFrame);

impl Frame {
    pub fn texture(&self) -> Result<ID3D11Texture2D> {
        let surface: IDirect3DDxgiInterfaceAccess = self.0.Surface()?.cast()?;
        Ok(unsafe { surface.GetInterface()? })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

pub struct Capture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    item: GraphicsCaptureItem,
    arrived: Option<i64>,
    closed: Option<i64>,
    ended: Arc<AtomicBool>,
    ready: Arc<OwnedHandle>,
    deadline: Timer,
    size: SizeInt32,
}

impl Capture {
    pub fn cursor_visible(&self) -> Result<bool> {
        Ok(self.session.IsCursorCaptureEnabled()?)
    }

    pub fn set_cursor_visible(&self, visible: bool) -> Result<()> {
        if self.cursor_visible()? != visible {
            self.session.SetIsCursorCaptureEnabled(visible)?;
        }
        Ok(())
    }

    pub fn open(adapter: &IDXGIAdapter1, monitor: HMONITOR, linear: bool, cursor_visible: bool) -> Result<Self> {
        ensure!(GraphicsCaptureSession::IsSupported()?, "WGC unavailable");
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
        let device = device.context("missing WGC D3D11 device")?;
        super::scheduling::tune(adapter, &device);
        let lock: ID3D11Multithread = device.cast()?;
        unsafe {
            let _ = lock.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = device.cast()?;
        let winrt: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let size = item.Size()?;
        ensure!(size.Width > 0 && size.Height > 0, "WGC output is empty");
        let format = if linear {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, format, BUFFERS, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error()).context("creating WGC frame event");
        }
        let ready = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
        let ended = Arc::new(AtomicBool::new(false));
        let mut capture = Self {
            session,
            pool,
            item,
            arrived: None,
            closed: None,
            ended: ended.clone(),
            ready,
            deadline: Timer::open().context("creating WGC deadline timer")?,
            size,
        };
        let wake_frame = capture.ready.clone();
        capture.arrived = Some(capture.pool.FrameArrived(&TypedEventHandler::<
            Direct3D11CaptureFramePool,
            IInspectable,
        >::new(move |_, _| {
            unsafe { SetEvent(wake_frame.as_raw_handle()) };
            Ok(())
        }))?);
        let wake_closed = capture.ready.clone();
        capture.closed = Some(capture.item.Closed(&TypedEventHandler::<
            GraphicsCaptureItem,
            IInspectable,
        >::new(move |_, _| {
            ended.store(true, Ordering::Release);
            unsafe { SetEvent(wake_closed.as_raw_handle()) };
            Ok(())
        }))?);
        // These properties are version- and policy-dependent on Windows.
        let _ = capture.session.SetIsBorderRequired(false);
        let _ = capture
            .session
            .SetMinUpdateInterval(TimeSpan { Duration: 1 });
        if let Err(error) = capture.set_cursor_visible(cursor_visible) {
            eprintln!("WGC cursor visibility unavailable: {error}");
        }
        capture.session.StartCapture()?;
        Ok(capture)
    }

    pub fn next_before(&self, deadline: Instant) -> Result<Option<Frame>> {
        loop {
            ensure!(!self.ended.load(Ordering::Acquire), "WGC output closed");
            let mut latest = None;
            for _ in 0..BUFFERS {
                match self.pool.TryGetNextFrame() {
                    Ok(frame) => latest = Some(Frame(frame)),
                    // windows-rs maps a successful null frame to its empty error.
                    Err(err) if err.code() == Error::empty().code() => break,
                    Err(err) => return Err(err.into()),
                }
            }
            if let Some(frame) = latest {
                ensure!(frame.0.ContentSize()? == self.size, "WGC output resized");
                return Ok(Some(frame));
            }
            if !self.deadline.event_before(&self.ready, deadline)? {
                return Ok(None);
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(token) = self.closed {
            let _ = self.item.RemoveClosed(token);
        }
        if let Some(token) = self.arrived {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
