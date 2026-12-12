//! Same-adapter desktop snapshots shared by independent D3D11 devices.

use anyhow::{bail, ensure, Context, Result};
use std::cell::Cell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::{
    core::{Error, Interface, PCWSTR},
    Win32::{
        Foundation::{
            DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, S_OK, WAIT_ABANDONED, WAIT_OBJECT_0,
            WAIT_TIMEOUT,
        },
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11CreateDevice, ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Texture2D,
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM,
                    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
                },
                IDXGIAdapter1, IDXGIKeyedMutex, IDXGIResource1, DXGI_SHARED_RESOURCE_READ,
            },
        },
        System::Threading::{
            GetCurrentProcess, OpenProcess, WaitForSingleObject, PROCESS_DUP_HANDLE,
            PROCESS_SYNCHRONIZE,
        },
    },
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP, FILE_MAP_READ,
        FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    },
};

const SHARED_FLAGS: u32 =
    (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0) as u32;
const SHARED_BINDINGS: u32 = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;

fn description(texture: &ID3D11Texture2D) -> Result<D3D11_TEXTURE2D_DESC> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    ensure!(
        (1..=D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION).contains(&desc.Width)
            && (1..=D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION).contains(&desc.Height)
            && desc.ArraySize > 0
            && desc.MipLevels > 0
            && desc.SampleDesc.Count == 1
            && desc.SampleDesc.Quality == 0
            && matches!(
                desc.Format,
                DXGI_FORMAT_B8G8R8A8_UNORM
                    | DXGI_FORMAT_B8G8R8X8_UNORM
                    | DXGI_FORMAT_R8G8B8A8_UNORM
                    | DXGI_FORMAT_R16G16B16A16_FLOAT
            ),
        "unsupported shared capture texture"
    );
    Ok(desc)
}

struct Release<'a>(Option<&'a IDXGIKeyedMutex>);

impl Release<'_> {
    fn finish(mut self) -> windows::core::Result<()> {
        unsafe { self.0.take().unwrap().ReleaseSync(0) }
    }
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        if let Some(mutex) = self.0.take() {
            let _ = unsafe { mutex.ReleaseSync(0) };
        }
    }
}

fn access<T>(
    mutex: &IDXGIKeyedMutex,
    wait_ms: u32,
    operation: impl FnOnce() -> Result<T>,
) -> Result<Option<T>> {
    // The generated Result<()> erases WAIT_TIMEOUT and WAIT_ABANDONED.
    let status = unsafe { (mutex.vtable().AcquireSync)(mutex.as_raw(), 0, wait_ms) };
    if status.0 == WAIT_TIMEOUT.0 as i32 {
        return Ok(None);
    }
    if status.0 == WAIT_ABANDONED.0 as i32 {
        bail!("shared capture texture was abandoned");
    }
    if status != S_OK {
        return Err(Error::from_hresult(status)).context("acquiring shared capture texture");
    }
    let guard = Release(Some(mutex));
    let result = operation();
    let released = guard.finish().context("releasing shared capture texture");
    let value = result?;
    released?;
    Ok(Some(value))
}

pub(crate) struct Published {
    metadata: OwnedHandle,
    latest: Latest,
    slots: [Slot; SLOT_COUNT],
    next: usize,
    generation: u64,
    context: ID3D11DeviceContext,
    desc: D3D11_TEXTURE2D_DESC,
}

const SLOT_COUNT: usize = 3;

struct Latest(MEMORY_MAPPED_VIEW_ADDRESS);

impl Latest {
    fn map(handle: &OwnedHandle, access: FILE_MAP) -> Result<Self> {
        let view = unsafe { MapViewOfFile(handle.as_raw_handle(), access, 0, 0, size_of::<u64>()) };
        if view.Value.is_null() {
            return Err(Error::from_thread()).context("mapping shared capture metadata");
        }
        Ok(Self(view))
    }

    fn token(&self) -> &AtomicU64 {
        // The page-file mapping starts zeroed and page aligned. Both processes
        // access this word only with native 64-bit atomic operations.
        unsafe { AtomicU64::from_ptr(self.0.Value.cast()) }
    }
}

impl Drop for Latest {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(self.0) };
    }
}

struct Slot {
    handle: OwnedHandle,
    texture: ID3D11Texture2D,
    mutex: IDXGIKeyedMutex,
}

impl Slot {
    fn new(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<Self> {
        let texture = super::gpu::texture(
            device,
            &D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: SHARED_BINDINGS,
                MiscFlags: SHARED_FLAGS,
                ..Default::default()
            },
        )
        .context("allocating shared capture texture")?;
        let resource: IDXGIResource1 = texture.cast()?;
        let handle = unsafe {
            resource.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, PCWSTR::null())
        }
        .context("creating unnamed capture texture handle")?;
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        Ok(Self {
            handle,
            mutex: texture.cast()?,
            texture,
        })
    }
}

impl Published {
    pub(crate) fn new(source: &ID3D11Texture2D) -> Result<Self> {
        let desc = description(source)?;
        let device = unsafe { source.GetDevice() }?;
        let metadata = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0,
                size_of::<u64>() as u32, std::ptr::null(),
            )
        };
        if metadata.is_null() {
            return Err(Error::from_thread()).context("creating shared capture metadata");
        }
        let metadata = unsafe { OwnedHandle::from_raw_handle(metadata) };
        let latest = Latest::map(&metadata, FILE_MAP_WRITE)?;
        Ok(Self {
            metadata,
            latest,
            slots: [
                Slot::new(&device, &desc)?,
                Slot::new(&device, &desc)?,
                Slot::new(&device, &desc)?,
            ],
            next: 0,
            generation: 0,
            context: unsafe { device.GetImmediateContext() }?,
            desc,
        })
    }

    pub(crate) fn handles(&self) -> [usize; SLOT_COUNT + 1] {
        [
            self.metadata.as_raw_handle() as usize,
            self.slots[0].handle.as_raw_handle() as usize,
            self.slots[1].handle.as_raw_handle() as usize,
            self.slots[2].handle.as_raw_handle() as usize,
        ]
    }

    pub(crate) fn publish(
        &mut self,
        source: &ID3D11Texture2D,
        slice: u32,
    ) -> Result<bool> {
        let desc = description(source)?;
        ensure!(
            (desc.Width, desc.Height, desc.Format) == (self.desc.Width, self.desc.Height, self.desc.Format)
                && slice < desc.ArraySize,
            "shared capture source changed"
        );
        let subresource = slice.checked_mul(desc.MipLevels).context("invalid capture subresource")?;
        let generation = self.generation + 1;
        for offset in 0..SLOT_COUNT {
            let index = (self.next + offset) % SLOT_COUNT;
            let slot = &self.slots[index];
            let copied = access(&slot.mutex, 0, || {
                unsafe {
                    self.context.CopySubresourceRegion(
                        &slot.texture, 0, 0, 0, 0, source, subresource, None,
                    );
                }
                // Publish before unlock so even when rewriting the current slot,
                // the reader can detect a frame change after acquiring its lock.
                self.latest.token().store((generation << 2) | index as u64, Ordering::Release);
                Ok(())
            })?;
            if copied.is_some() {
                self.generation = generation;
                self.next = (index + 1) % SLOT_COUNT;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(crate) struct Reader {
    publisher: OwnedHandle,
    latest: Latest,
    last_read: Cell<u64>,
    textures: Vec<ID3D11Texture2D>,
    mutexes: Vec<IDXGIKeyedMutex>,
}

fn duplicate_handle(publisher: &OwnedHandle, handle: usize) -> Result<OwnedHandle> {
    let mut duplicate = HANDLE::default();
    unsafe {
        DuplicateHandle(
            HANDLE(publisher.as_raw_handle()),
            HANDLE(handle as _),
            GetCurrentProcess(),
            &mut duplicate,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
    }
    .context("duplicating shared capture handle")?;
    Ok(unsafe { OwnedHandle::from_raw_handle(duplicate.0) })
}

impl Reader {
    pub(crate) fn open(adapter: &IDXGIAdapter1, publisher_pid: u32, handles: [usize; SLOT_COUNT + 1]) -> Result<Self> {
        ensure!(
            publisher_pid != 0 && handles.iter().all(|&handle| handle != 0 && handle != usize::MAX),
            "invalid capture feed"
        );
        let publisher = unsafe {
            OpenProcess(PROCESS_DUP_HANDLE | PROCESS_SYNCHRONIZE, false, publisher_pid)
        }
        .context("opening capture publisher")?;
        let publisher = unsafe { OwnedHandle::from_raw_handle(publisher.0) };
        let latest = Latest::map(&duplicate_handle(&publisher, handles[0])?, FILE_MAP_READ)?;

        let device: ID3D11Device1 = open_device(adapter)?.cast()?;
        let mut textures = Vec::with_capacity(SLOT_COUNT);
        let mut mutexes = Vec::with_capacity(SLOT_COUNT);
        let mut shape = None;
        for &handle in &handles[1..] {
            let duplicate = duplicate_handle(&publisher, handle)?;
            let texture: ID3D11Texture2D =
                unsafe { device.OpenSharedResource1(HANDLE(duplicate.as_raw_handle())) }
                    .context("opening shared capture texture on encoder device")?;
            let desc = description(&texture)?;
            let dimensions = (desc.Width, desc.Height, desc.Format);
            ensure!(
                desc.ArraySize == 1
                    && desc.MipLevels == 1
                    && desc.MiscFlags & SHARED_FLAGS == SHARED_FLAGS
                    && desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0
                    && *shape.get_or_insert(dimensions) == dimensions,
                "invalid shared capture texture"
            );
            mutexes.push(texture.cast()?);
            textures.push(texture);
        }
        let reader = Self {
            publisher,
            latest,
            last_read: Cell::new(0),
            textures,
            mutexes,
        };
        reader.ensure_publisher()?;
        Ok(reader)
    }

    pub(crate) fn textures(&self) -> &[ID3D11Texture2D] {
        &self.textures
    }

    fn ensure_publisher(&self) -> Result<()> {
        match unsafe { WaitForSingleObject(HANDLE(self.publisher.as_raw_handle()), 0) } {
            WAIT_TIMEOUT => Ok(()),
            WAIT_OBJECT_0 => bail!("capture publisher exited"),
            _ => Err(Error::from_thread()).context("checking capture publisher"),
        }
    }

    pub(crate) fn read<T>(
        &self,
        wait_ms: u32,
        mut read: impl FnMut(usize) -> Result<T>,
    ) -> Result<Option<T>> {
        for attempt in 0..2 {
            self.ensure_publisher()?;
            let token = self.latest.token().load(Ordering::Acquire);
            if token <= self.last_read.get() {
                return Ok(None);
            }
            let effective_wait = if attempt == 0 { wait_ms.max(1) } else { wait_ms };
            if let Some(value) = self.read_candidate(token, effective_wait, &mut read)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    fn read_candidate<T>(
        &self,
        token: u64,
        wait_ms: u32,
        read: impl FnOnce(usize) -> Result<T>,
    ) -> Result<Option<T>> {
        let slot = (token & 3) as usize;
        let mutex = self.mutexes.get(slot).context("invalid latest capture slot")?;
        let result = access(mutex, wait_ms, || {
            self.ensure_publisher()?;
            if self.latest.token().load(Ordering::Acquire) != token {
                return Ok(None);
            }
            read(slot).map(Some)
        })?;
        let result = result.flatten();
        // A busy or superseded slot can be retried without consuming its token.
        if result.is_some() {
            self.last_read.set(token);
        }
        Ok(result)
    }
}

fn open_device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> {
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
        )
    }
    .context("creating device on capture adapter")?;
    let device = device.context("missing capture adapter D3D11 device")?;
    super::scheduling::tune(adapter, &device);
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_USAGE_STAGING,
    };

    #[test]
    #[ignore = "requires a Windows desktop adapter with D3D11 shared textures"]
    fn slow_reader_keeps_its_pixels_while_another_reader_gets_new_frames() -> Result<()> {
        let output = crate::capture_topology::enumerate()?
            .into_iter()
            .next()
            .context("no attached desktop output")?;
        let device = open_device(&output.adapter)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: 64,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let source = super::super::gpu::texture(&device, &desc)?;
        let mut target = None;
        unsafe { device.CreateRenderTargetView(&source, None, Some(&mut target)) }?;
        let target = target.context("missing source view")?;
        let context = unsafe { device.GetImmediateContext() }?;
        let paint = |red: u8| unsafe {
            context.ClearRenderTargetView(&target, &[f32::from(red) / 255., 0., 0., 1.]);
        };

        let mut publisher = Published::new(&source)?;
        let reader = || Reader::open(&output.adapter, std::process::id(), publisher.handles());
        let slow = reader()?;
        let fast = reader()?;
        let sample = |texture: &ID3D11Texture2D| -> Result<u8> {
            let device = unsafe { texture.GetDevice() }?;
            let staging = super::super::gpu::texture(
                &device,
                &D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..desc
                },
            )?;
            let context = unsafe { device.GetImmediateContext() }?;
            let mut mapped = Default::default();
            unsafe {
                context.CopyResource(&staging, texture);
                context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pixel = *mapped.pData.cast::<u8>();
                context.Unmap(&staging, 0);
                Ok(pixel)
            }
        };

        assert!(fast.read(0, |_| Ok(()))?.is_none());
        paint(1);
        assert!(publisher.publish(&source, 0)?);
        let slow_slot = slow.read(100, |locked| {
            assert_eq!(sample(&slow.textures()[locked])?, 1);
            for red in 2..=33 {
                paint(red);
                assert!(publisher.publish(&source, 0)?);
                assert_eq!(
                    fast.read(100, |slot| {
                        assert_ne!(slot, locked);
                        sample(&fast.textures()[slot])
                    })?,
                    Some(red)
                );
                assert!(fast
                    .read::<()>(0, |_| panic!("already read this generation"))?
                    .is_none());
            }
            assert_eq!(sample(&slow.textures()[locked])?, 1);
            Ok(locked)
        })?.context("slow reader did not acquire its frame")?;

        // When every slot is held, the publisher drops this update. Releasing
        // the slots lets the next frame reach the fast reader as usual.
        let held = access(&slow.mutexes[slow_slot], 100, || {
            let other = (slow_slot + 1) % SLOT_COUNT;
            access(&slow.mutexes[other], 100, || {
                let last = (other + 1) % SLOT_COUNT;
                access(&slow.mutexes[last], 100, || {
                    paint(34);
                    assert!(!publisher.publish(&source, 0)?);
                    Ok(())
                })?.context("last slot not locked")
            })?.context("second slot not locked")
        })?;
        assert_eq!(held, Some(()));
        paint(35);
        assert!(publisher.publish(&source, 0)?);
        let latest_slot = (fast.latest.token().load(Ordering::Acquire) & 3) as usize;
        access(&slow.mutexes[latest_slot], 100, || {
            assert!(fast
                .read::<()>(0, |_| panic!("busy slot was read"))?
                .is_none());
            Ok(())
        })?
        .context("latest slot not locked")?;
        assert_eq!(fast.read(100, |slot| sample(&fast.textures()[slot]))?, Some(35));

        paint(36);
        assert!(publisher.publish(&source, 0)?);
        let superseded = fast.latest.token().load(Ordering::Acquire);
        paint(37);
        assert!(publisher.publish(&source, 0)?);
        assert!(fast
            .read_candidate::<()>(superseded, 100, |_| panic!("superseded slot was read"))?
            .is_none());
        assert_eq!(fast.read(100, |slot| sample(&fast.textures()[slot]))?, Some(37));
        Ok(())
    }
}
