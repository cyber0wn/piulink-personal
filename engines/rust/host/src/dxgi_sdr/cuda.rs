use anyhow::{ensure, Context, Result};
use std::{ffi::c_void, ptr::null_mut};
use windows::{
    core::{w, Interface, PCSTR},
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        Graphics::{Direct3D11::ID3D11Texture2D, Dxgi::IDXGIDevice},
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    },
};

type Handle = *mut c_void;

// CUDA_MEMCPY2D from the NVIDIA driver ABI.
#[repr(C)]
struct Copy2d {
    src_x: usize,
    src_y: usize,
    src_type: i32,
    src_host: *const c_void,
    src_device: u64,
    src_array: Handle,
    src_pitch: usize,
    dst_x: usize,
    dst_y: usize,
    dst_type: i32,
    dst_host: Handle,
    dst_device: u64,
    dst_array: Handle,
    dst_pitch: usize,
    width: usize,
    height: usize,
}

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        let _ = unsafe { FreeLibrary(self.0) };
    }
}
fn check(code: i32, operation: &str) -> Result<()> {
    ensure!(code == 0, "{operation}: CUDA status {code}");
    Ok(())
}

macro_rules! cuda_driver {
    ($($field:ident: $symbol:literal ($($arg:ty),*)),+ $(,)?) => {
        struct Driver {
            $($field: unsafe extern "system" fn($($arg),*) -> i32,)+
            _library: Library,
        }
        impl Driver {
            fn load() -> Result<Self> {
                let library = Library(unsafe {
                    LoadLibraryExW(w!("nvcuda.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?
                });
                Ok(Self {
                    $($field: unsafe {
                        let name = PCSTR::from_raw(concat!($symbol, "\0").as_ptr());
                        let address = GetProcAddress(library.0, name).context(concat!("missing ", $symbol))?;
                        std::mem::transmute::<_, unsafe extern "system" fn($($arg),*) -> i32>(address)
                    },)+
                    _library: library,
                })
            }
        }
    };
}
cuda_driver! {
    init: "cuInit"(u32),
    device: "cuD3D11GetDevice"(*mut i32, Handle),
    create: "cuCtxCreate_v2"(*mut Handle, u32, i32),
    destroy: "cuCtxDestroy_v2"(Handle),
    push: "cuCtxPushCurrent_v2"(Handle),
    pop: "cuCtxPopCurrent_v2"(*mut Handle),
    alloc: "cuMemAllocPitch_v2"(*mut u64, *mut usize, usize, usize, u32),
    free: "cuMemFree_v2"(u64),
    register: "cuGraphicsD3D11RegisterResource"(*mut Handle, Handle, u32),
    unregister: "cuGraphicsUnregisterResource"(Handle),
    map: "cuGraphicsMapResources"(u32, *mut Handle, Handle),
    unmap: "cuGraphicsUnmapResources"(u32, *mut Handle, Handle),
    array: "cuGraphicsSubResourceGetMappedArray"(*mut Handle, Handle, u32, u32),
    copy: "cuMemcpy2D_v2"(*const Copy2d),
}
struct Current<'a>(&'a Driver);
impl Drop for Current<'_> {
    fn drop(&mut self) {
        unsafe { (self.0.pop)(&mut null_mut()) };
    }
}

pub struct Surface {
    driver: Driver,
    pub context: Handle,
    pub address: u64,
    pub pitch: usize,
    resource: Handle,
    extent: [usize; 2],
}
impl Surface {
    pub fn open(texture: &ID3D11Texture2D, width: u32, height: u32) -> Result<Self> {
        let driver = Driver::load()?;
        let device: IDXGIDevice = unsafe { texture.GetDevice()? }.cast()?;
        let adapter = unsafe { device.GetAdapter()? };
        let mut id = 0;
        let mut context = null_mut();
        unsafe {
            check((driver.init)(0), "initialize CUDA")?;
            check(
                (driver.device)(&mut id, adapter.as_raw()),
                "select CUDA adapter",
            )?;
            check((driver.create)(&mut context, 4, id), "create CUDA context")?;
        }
        let mut surface = Self {
            driver,
            context,
            address: 0,
            pitch: 0,
            resource: null_mut(),
            extent: [width as usize * 2, height as usize * 3],
        };
        // cuCtxCreate leaves this context current. Pop before any early return.
        let _current = Current(&surface.driver);
        unsafe {
            check(
                (surface.driver.register)(&mut surface.resource, texture.as_raw(), 0),
                "register D3D11 texture with CUDA",
            )?;
            check(
                (surface.driver.alloc)(
                    &mut surface.address,
                    &mut surface.pitch,
                    surface.extent[0],
                    surface.extent[1],
                    16,
                ),
                "allocate CUDA encoder surface",
            )?;
        }
        drop(_current);
        Ok(surface)
    }

    pub fn synchronize(&mut self) -> Result<()> {
        unsafe {
            check((self.driver.push)(self.context), "activate CUDA context")?;
            let _current = Current(&self.driver);
            let mut resource = self.resource;
            check(
                (self.driver.map)(1, &mut resource, null_mut()),
                "map D3D11 input to CUDA",
            )?;
            let copied = (|| {
                let mut source = null_mut();
                check(
                    (self.driver.array)(&mut source, resource, 0, 0),
                    "locate CUDA input array",
                )?;
                let mut params: Copy2d = std::mem::zeroed();
                params.src_type = 3; // CU_MEMORYTYPE_ARRAY
                params.src_array = source;
                params.dst_type = 2; // CU_MEMORYTYPE_DEVICE
                params.dst_device = self.address;
                params.dst_pitch = self.pitch;
                params.width = self.extent[0];
                params.height = self.extent[1];
                check((self.driver.copy)(&params), "copy planar 4:4:4 to NVENC")
            })();
            let unmapped = (self.driver.unmap)(1, &mut resource, null_mut());
            copied?;
            check(unmapped, "unmap D3D11 input from CUDA")
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if (self.driver.push)(self.context) == 0 {
                let _current = Current(&self.driver);
                if self.address != 0 {
                    (self.driver.free)(self.address);
                }
                if !self.resource.is_null() {
                    (self.driver.unregister)(self.resource);
                }
            }
            (self.driver.destroy)(self.context);
        }
    }
}
