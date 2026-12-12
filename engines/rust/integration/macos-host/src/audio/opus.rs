use anyhow::{ensure, Context, Result};
use std::{
    ffi::{c_void, CString},
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
};

use super::Layout;

const RESTRICTED_LOW_DELAY: i32 = 2051;
const SET_BITRATE: i32 = 4002;
const SET_VBR: i32 = 4006;

struct Library(NonNull<c_void>);

impl Library {
    fn open(path: &Path) -> Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        Ok(Self(NonNull::new(handle).context("load packaged libopus")?))
    }

    fn symbol(&self, name: &std::ffi::CStr) -> Result<*mut c_void> {
        NonNull::new(unsafe { libc::dlsym(self.0.as_ptr(), name.as_ptr()) })
            .map(NonNull::as_ptr)
            .context("missing libopus multistream export")
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0.as_ptr());
        }
    }
}

type Create = unsafe extern "C" fn(i32, i32, i32, i32, *const u8, i32, *mut i32) -> *mut c_void;
type Configure = unsafe extern "C" fn(*mut c_void, i32, ...) -> i32;
type Encode = unsafe extern "C" fn(*mut c_void, *const f32, i32, *mut u8, i32) -> i32;
type Destroy = unsafe extern "C" fn(*mut c_void);
type Pad = unsafe extern "C" fn(*mut u8, i32, i32, i32) -> i32;

pub(super) struct Encoder {
    _library: Library,
    state: NonNull<c_void>,
    encode: Encode,
    destroy: Destroy,
    pad: Pad,
    layout: Layout,
    frames: i32,
    packet: Vec<u8>,
}

impl Encoder {
    pub(super) fn open(
        path: &Path,
        layout: Layout,
        milliseconds: u32,
        packet_bytes: usize,
    ) -> Result<Self> {
        let library = Library::open(path)?;
        // These signatures match the versioned API of the bundled libopus archive.
        let (create, configure, encode, destroy, pad): (Create, Configure, Encode, Destroy, Pad) = unsafe {
            (
                std::mem::transmute(library.symbol(c"opus_multistream_encoder_create")?),
                std::mem::transmute(library.symbol(c"opus_multistream_encoder_ctl")?),
                std::mem::transmute(library.symbol(c"opus_multistream_encode_float")?),
                std::mem::transmute(library.symbol(c"opus_multistream_encoder_destroy")?),
                std::mem::transmute(library.symbol(c"opus_multistream_packet_pad")?),
            )
        };
        let mut error = 0;
        let (streams, coupled) = layout.streams();
        let identity = [0u8, 1, 2, 3, 4, 5, 6, 7];
        let state = unsafe {
            create(
                48_000,
                layout.channels() as i32,
                streams,
                coupled,
                identity.as_ptr(),
                RESTRICTED_LOW_DELAY,
                &mut error,
            )
        };
        let state = NonNull::new(state)
            .with_context(|| format!("initialize multichannel Opus ({error})"))?;
        let encoder = Self {
            _library: library,
            state,
            encode,
            destroy,
            pad,
            layout,
            frames: milliseconds as i32 * 48,
            packet: vec![0; packet_bytes],
        };
        ensure!(
            unsafe { configure(state.as_ptr(), SET_BITRATE, layout.bitrate() as i32) } == 0
                && unsafe { configure(state.as_ptr(), SET_VBR, 0i32) } == 0,
            "configure multichannel Opus CBR"
        );
        Ok(encoder)
    }

    pub(super) fn encode(&mut self, pcm: &[f32]) -> Result<&[u8]> {
        ensure!(
            pcm.len() == self.frames as usize * self.layout.channels(),
            "incorrect multichannel PCM size"
        );
        let length = self.packet.len() as i32;
        let written = unsafe {
            (self.encode)(
                self.state.as_ptr(),
                pcm.as_ptr(),
                self.frames,
                self.packet.as_mut_ptr(),
                length,
            )
        };
        ensure!(
            (1..=length).contains(&written),
            "encode multichannel Opus ({written})"
        );
        if written < length {
            ensure!(
                unsafe {
                    (self.pad)(
                        self.packet.as_mut_ptr(),
                        written,
                        length,
                        self.layout.streams().0,
                    )
                } == 0,
                "pad multichannel Opus to the FEC packet size"
            );
        }
        Ok(&self.packet)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.state.as_ptr());
        }
    }
}
