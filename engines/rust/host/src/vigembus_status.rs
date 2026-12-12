use serde_json::{json, Value};
use std::{
    env,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};

// Version advertised by the legacy Sunshine installer this API describes.
const PACKAGED_VERSION: &str = "1.21.442.0";

pub fn status() -> Value {
    let system_root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let path = PathBuf::from(system_root).join("System32/drivers/ViGEmBus.sys");
    let version = file_version(&path);
    json!({
        "installed": version.is_some(),
        "version": version.map_or_else(String::new, |[major, minor, build, revision]| {
            format!("{major}.{minor}.{build}.{revision}")
        }),
        "version_compatible": version.is_some_and(|[major, minor, ..]| (major, minor) >= (1, 17)),
        "packaged_version": PACKAGED_VERSION,
    })
}

fn file_version(path: &Path) -> Option<[u16; 4]> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut unused = 0;
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), &mut unused) };
    if size == 0 {
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, bytes.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let mut root = ptr::null_mut();
    let mut len = 0;
    if unsafe {
        VerQueryValueW(
            bytes.as_ptr().cast(),
            windows_sys::w!("\\"),
            &mut root,
            &mut len,
        )
    } == 0
        || root.is_null()
        || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
    {
        return None;
    }
    // VerQueryValueW returns a pointer into the live byte buffer.
    let info = unsafe { root.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    Some([
        (info.dwFileVersionMS >> 16) as u16,
        info.dwFileVersionMS as u16,
        (info.dwFileVersionLS >> 16) as u16,
        info.dwFileVersionLS as u16,
    ])
}
