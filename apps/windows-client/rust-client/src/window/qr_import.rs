use super::{confirm, set_text, wide, Window, WorkerMessage, COMPLETE};
use crate::devices::{Endpoint, Invite};
use std::{
    ffi::OsString,
    fs::File,
    io::Read,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};
use windows::{
    core::GUID,
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatJpeg,
            GUID_ContainerFormatPng, GUID_VendorMicrosoft, GUID_WICPixelFormat8bppGray,
            IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
            WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
        },
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Controls::Dialogs::{
            CommDlgExtendedError, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST,
            OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::ShellExecuteW,
        WindowsAndMessaging::{DestroyWindow, PostMessageW, SW_SHOWNORMAL},
    },
};
use zeroize::Zeroizing;

const FILE_LIMIT: usize = 32 * 1024 * 1024;
const PIXEL_LIMIT: usize = 16 * 1024 * 1024;
const EDGE_LIMIT: u32 = 8192;
const TEXT_LIMIT: usize = 8192;
const BAD_IMAGE: &str = "无法读取这张 PNG、JPEG 或 BMP 图片。";
const WRONG_QR: &str = "图片中的二维码不是可用的 PiuLink 邀请或演示链接。";

pub(crate) enum Import {
    Invitation(Zeroizing<String>),
    Presentation {
        authority: String,
        address: Zeroizing<String>,
    },
    Cancelled,
}

impl Import {
    pub(crate) fn address(&self) -> Option<&str> {
        match self {
            Self::Invitation(value) | Self::Presentation { address: value, .. } => Some(value),
            Self::Cancelled => None,
        }
    }
}

impl Window {
    pub(super) unsafe fn import_qr(&mut self) {
        let path = match pick_image(self.root) {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                self.status(error);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = self.sender.clone();
        let hwnd = self.root as usize;
        if thread::Builder::new()
            .name("piulink-qr-import".into())
            .spawn(move || {
                let result = import_image(&path, &stop);
                let result = if stop.load(Ordering::Acquire) {
                    Ok(Import::Cancelled)
                } else {
                    result
                };
                if worker.send(WorkerMessage::QrImported(result)).is_ok() {
                    unsafe { PostMessageW(hwnd as HWND, COMPLETE, 0, 0) };
                }
            })
            .is_err()
        {
            self.status("无法启动图片识别任务。");
            return;
        }
        self.cancel = Some(cancel);
        self.controls.set_busy(true);
        self.status("正在识别图片中的二维码…");
    }

    pub(super) unsafe fn complete_qr(&mut self, result: Result<Import, &'static str>) {
        let cancelled = self
            .cancel
            .take()
            .is_some_and(|flag| flag.load(Ordering::Acquire));
        if self.closing {
            DestroyWindow(self.root);
            return;
        }
        self.controls.set_busy(false);
        if cancelled {
            self.status("已取消图片导入。");
            return;
        }
        match result {
            Ok(Import::Invitation(address)) => {
                set_text(self.controls.add_address, &address);
                self.status("已填入邀请链接。请输入设备名称，再选择「保存设备」。");
            }
            Ok(Import::Presentation { authority, address }) => {
                if !confirm(
                    self.root,
                    &format!(
                        "二维码指向 {authority} 上的 PiuLink 演示页面。是否在默认浏览器中打开？"
                    ),
                ) {
                    self.status("已取消打开演示。");
                    return;
                }
                let address = Zeroizing::new(wide(address.as_str()));
                let opened = ShellExecuteW(
                    self.root,
                    wide("open").as_ptr(),
                    address.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
                self.status(if opened as isize > 32 {
                    "已在默认浏览器中打开演示。"
                } else {
                    "无法打开默认浏览器。"
                });
            }
            Ok(Import::Cancelled) => self.status("已取消图片导入。"),
            Err(error) => self.status(error),
        }
    }
}

struct PickerApartment;

impl Drop for PickerApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(crate) unsafe fn pick_image(owner: HWND) -> Result<Option<PathBuf>, &'static str> {
    let _sta = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
        .ok()
        .ok()
        .map(|()| PickerApartment);
    let filter = wide("二维码图片 (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0");
    let title = wide("选择包含 PiuLink 邀请二维码的图片");
    let mut name = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrFile: name.as_mut_ptr(),
        nMaxFile: name.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut dialog) == 0 {
        return if CommDlgExtendedError() == 0 {
            Ok(None)
        } else {
            Err("无法打开图片选择窗口。")
        };
    }
    let end = name.iter().position(|word| *word == 0).ok_or(BAD_IMAGE)?;
    Ok(Some(PathBuf::from(OsString::from_wide(&name[..end]))))
}

pub(crate) fn import_image(path: &Path, cancel: &AtomicBool) -> Result<Import, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Ok(Import::Cancelled);
    }
    let file = File::open(path).map_err(|_| BAD_IMAGE)?;
    let metadata = file.metadata().map_err(|_| BAD_IMAGE)?;
    if !metadata.is_file() || metadata.len() > FILE_LIMIT as u64 {
        return Err("请选择大小不超过 32 MiB 的图片文件。");
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(FILE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BAD_IMAGE)?;
    decode_image(&bytes, cancel)
}

pub(crate) fn decode_image(bytes: &[u8], cancel: &AtomicBool) -> Result<Import, &'static str> {
    if bytes.len() > FILE_LIMIT {
        return Err("请选择大小不超过 32 MiB 的图片文件。");
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(Import::Cancelled);
    }
    let container = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        GUID_ContainerFormatPng
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        GUID_ContainerFormatJpeg
    } else if bytes.starts_with(b"BM") {
        GUID_ContainerFormatBmp
    } else {
        return Err(BAD_IMAGE);
    };
    let (width, height, pixels) = gray_pixels(bytes, &container)?;
    find_invitation(width, height, &pixels, cancel)
}

fn dib_to_bmp(dib: &[u8]) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    if dib.len() < 40 || dib.len() > FILE_LIMIT - 14 {
        return Err(BAD_IMAGE);
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(BAD_IMAGE);
    }
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;
    let palette_colors = if clr_used > 0 {
        clr_used.min(256)
    } else if bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let masks_bytes = if header_size == 40 && compression == 3 && matches!(bit_count, 16 | 32) {
        12
    } else {
        0
    };
    let pixel_offset = 14usize
        .saturating_add(header_size)
        .saturating_add(palette_colors.saturating_mul(4))
        .saturating_add(masks_bytes);
    let total_size = 14usize.saturating_add(dib.len());
    if pixel_offset > total_size {
        return Err(BAD_IMAGE);
    }
    let mut bmp = Zeroizing::new(Vec::with_capacity(total_size));
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(total_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    Ok(bmp)
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::DataExchange::CloseClipboard();
        }
    }
}

pub(crate) unsafe fn import_clipboard(
    owner: HWND,
    cancel: &AtomicBool,
) -> Result<Import, &'static str> {
    use windows_sys::Win32::System::{
        DataExchange::{
            GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };
    if cancel.load(Ordering::Acquire) {
        return Ok(Import::Cancelled);
    }
    let png_fmt = RegisterClipboardFormatW(wide("PNG").as_ptr());
    if OpenClipboard(owner) == 0 {
        return Err("剪贴板当前正被占用，请重试。");
    }
    let _guard = ClipboardGuard;
    let copy_global = |format: u32| -> Option<Zeroizing<Vec<u8>>> {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        if size == 0 || size > FILE_LIMIT {
            return None;
        }
        let ptr = GlobalLock(handle) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = Zeroizing::new(std::slice::from_raw_parts(ptr, size).to_vec());
        GlobalUnlock(handle);
        Some(bytes)
    };
    if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt) != 0 {
        if let Some(bytes) = copy_global(png_fmt) {
            drop(_guard);
            return decode_image(&bytes, cancel);
        }
    }
    const CF_DIB: u32 = 8;
    if IsClipboardFormatAvailable(CF_DIB) != 0 {
        if let Some(dib) = copy_global(CF_DIB) {
            drop(_guard);
            let bmp = dib_to_bmp(&dib)?;
            return decode_image(&bmp, cancel);
        }
    }
    drop(_guard);
    if let Some(text) = crate::clipboard::read_text(owner) {
        let trimmed = text.trim();
        if let Some(import) = classify(trimmed.as_bytes()) {
            return Ok(import);
        }
        if !trimmed.is_empty() {
            return Err(WRONG_QR);
        }
    }
    Err("剪贴板中没有可用的二维码图片或 PiuLink 邀请链接。")
}

struct Apartment {
    should_uninit: bool,
}

impl Apartment {
    fn enter() -> Result<Self, &'static str> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { should_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(BAD_IMAGE)
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn gray_pixels(
    bytes: &[u8],
    container: &GUID,
) -> Result<(usize, usize, Zeroizing<Vec<u8>>), &'static str> {
    let _apartment = Apartment::enter()?;
    // Use only Microsoft's decoder for the identified bounded raster format.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| BAD_IMAGE)?;
        let stream = factory.CreateStream().map_err(|_| BAD_IMAGE)?;
        stream.InitializeFromMemory(bytes).map_err(|_| BAD_IMAGE)?;
        let decoder = factory
            .CreateDecoder(container, &GUID_VendorMicrosoft)
            .map_err(|_| BAD_IMAGE)?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .map_err(|_| BAD_IMAGE)?;
        let frame = decoder.GetFrame(0).map_err(|_| BAD_IMAGE)?;
        let (mut width, mut height) = (0, 0);
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|_| BAD_IMAGE)?;
        let size = bitmap_size(width, height)?;
        let mut pixels = Zeroizing::new(vec![0u8; size]);
        let converter = factory.CreateFormatConverter().map_err(|_| BAD_IMAGE)?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat8bppGray,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|_| BAD_IMAGE)?;
        converter
            .CopyPixels(null(), width, &mut pixels)
            .map_err(|_| BAD_IMAGE)?;
        Ok((width as usize, height as usize, pixels))
    }
}

fn bitmap_size(width: u32, height: u32) -> Result<usize, &'static str> {
    if !(21..=EDGE_LIMIT).contains(&width) || !(21..=EDGE_LIMIT).contains(&height) {
        return Err("图片尺寸不适合二维码识别。");
    }
    (width as usize)
        .checked_mul(height as usize)
        .filter(|size| *size <= PIXEL_LIMIT)
        .ok_or("图片分辨率过大，请裁剪至二维码附近后重试。")
}

fn find_invitation(
    width: usize,
    height: usize,
    pixels: &[u8],
    cancel: &AtomicBool,
) -> Result<Import, &'static str> {
    if cancel.load(Ordering::Acquire) {
        return Ok(Import::Cancelled);
    }
    let mut qr = quircs::Quirc::default();
    let mut result = None;
    let mut decoded = false;
    for code in qr.identify(width, height, pixels) {
        if cancel.load(Ordering::Acquire) {
            return Ok(Import::Cancelled);
        }
        let Ok(code) = code else { continue };
        let Ok(data) = code.decode() else { continue };
        let payload = Zeroizing::new(data.payload);
        decoded = true;
        let Some(candidate) = classify(&payload) else {
            continue;
        };
        if let Some(previous) = &result {
            if Import::address(previous) != candidate.address() {
                return Err("图片中有多个不同的 PiuLink 二维码，请裁剪至所需二维码后重试。");
            }
        } else {
            result = Some(candidate);
        }
    }
    result.ok_or(if decoded {
        WRONG_QR
    } else {
        "图片中未找到清晰的二维码，请换一张图片。"
    })
}

fn classify(payload: &[u8]) -> Option<Import> {
    if payload.len() > TEXT_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?.trim();
    if !text.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    if Invite::parse(text).is_ok() {
        return Some(Import::Invitation(Zeroizing::new(text.to_owned())));
    }
    let authority = presentation_authority(text)?;
    Some(Import::Presentation {
        authority: authority.to_owned(),
        address: Zeroizing::new(text.to_owned()),
    })
}

fn presentation_authority(text: &str) -> Option<&str> {
    if text.len() > 2048 {
        return None;
    }
    let (service, fragment) = text.split_once("/piulink/web#")?;
    let (scheme, authority) = service.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") || authority.contains(['/', '?', '#', '\\', '@', '%'])
    {
        return None;
    }
    let endpoint = Endpoint::parse(authority).ok()?;
    if endpoint.host.contains(':') && !authority.starts_with('[') {
        return None;
    }
    let mut parts = fragment.split('.');
    let lower_hex = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if lower_hex(parts.next()?)
        && lower_hex(parts.next()?)
        && parts.next() == Some("present")
        && parts.next().is_none()
    {
        Some(authority)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::{Color, QrCode};
    use windows::Win32::{
        Foundation::HGLOBAL,
        Graphics::Imaging::{GUID_WICPixelFormat24bppBGR, WICBitmapEncoderNoCache},
        System::Com::{StructuredStorage::CreateStreamOnHGlobal, STREAM_SEEK_END, STREAM_SEEK_SET},
    };

    const HOST: &str = "https://example.invalid:8443";
    const DEVICE: &str = "72b0be77-8d73-4572-a88a-432adbae1363";

    fn invite(word: &str, device_access: bool) -> String {
        let tail = if device_access {
            format!(".{}.{}.192.168.1.12", "B".repeat(64), "C".repeat(64))
        } else {
            String::new()
        };
        format!("{HOST}/piulink/join#{}.{DEVICE}{tail}", word.repeat(64))
    }

    fn presentation() -> String {
        format!(
            "{HOST}/piulink/web#{}.{}.present",
            "a".repeat(64),
            "b".repeat(64)
        )
    }

    fn raster(values: &[&str]) -> (u32, u32, Vec<u8>) {
        const MODULE: usize = 8;
        const BORDER: usize = 4;
        let codes: Vec<_> = values
            .iter()
            .map(|text| QrCode::new(text.as_bytes()).unwrap())
            .collect();
        let edge = (codes.iter().map(QrCode::width).max().unwrap() + BORDER * 2) * MODULE;
        let width = edge * codes.len();
        let mut pixels = vec![255; width * edge];
        for (index, code) in codes.iter().enumerate() {
            let left = index * edge + BORDER * MODULE;
            for y in 0..code.width() {
                for x in 0..code.width() {
                    if code[(x, y)] == Color::Dark {
                        for row in (y + BORDER) * MODULE..(y + BORDER + 1) * MODULE {
                            let start = row * width + left + x * MODULE;
                            pixels[start..start + MODULE].fill(0);
                        }
                    }
                }
            }
        }
        (width as u32, edge as u32, pixels)
    }

    fn screenshot(text: &str, container: &GUID) -> Vec<u8> {
        let (width, height, image) = raster(&[text]);
        let color: Vec<u8> = image.iter().flat_map(|shade| [*shade; 3]).collect();
        let _apartment = Apartment::enter().unwrap();
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let image = factory
                .CreateBitmapFromMemory(
                    width,
                    height,
                    &GUID_WICPixelFormat24bppBGR,
                    width * 3,
                    &color,
                )
                .unwrap();
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
            let encoder = factory
                .CreateEncoder(container, &GUID_VendorMicrosoft)
                .unwrap();
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .unwrap();
            let (mut frame, mut options) = (None, None);
            encoder.CreateNewFrame(&mut frame, &mut options).unwrap();
            let frame = frame.unwrap();
            frame.Initialize(options.as_ref()).unwrap();
            frame.SetSize(width, height).unwrap();
            frame.WriteSource(&image, null()).unwrap();
            frame.Commit().unwrap();
            encoder.Commit().unwrap();
            let mut total = 0;
            stream.Seek(0, STREAM_SEEK_END, Some(&mut total)).unwrap();
            stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
            let mut output = vec![0u8; total as usize];
            let mut read = 0;
            stream
                .Read(
                    output.as_mut_ptr().cast(),
                    output.len() as u32,
                    Some(&mut read),
                )
                .ok()
                .unwrap();
            assert_eq!(read as usize, output.len());
            output
        }
    }

    #[test]
    fn parses_android_payloads_and_rejects_other_qr_links() {
        let legacy = invite("a", false);
        let authenticated = invite("a", true);
        for link in [&legacy, &authenticated] {
            assert!(matches!(
                classify(link.as_bytes()),
                Some(Import::Invitation(_))
            ));
        }
        let web = presentation();
        match classify(web.as_bytes()) {
            Some(Import::Presentation { authority, address }) => {
                assert_eq!(authority, "example.invalid:8443");
                assert_eq!(&*address, &web);
            }
            _ => panic!("Android presentation was not recognized"),
        }
        for link in [
            web.replace("https://", "file://"),
            web.replace("example.invalid", "user@example.invalid"),
            web.replace("/web#", "/web?parameter=1#"),
            web.replace(".present", ".invalid"),
            web.replace("example.invalid", "[example.invalid]"),
            "https://example.invalid/".into(),
        ] {
            assert!(classify(link.as_bytes()).is_none());
        }
        assert!(classify(&[0xff]).is_none());
    }

    #[test]
    fn decodes_real_png_jpeg_and_bmp_screenshots_offline() {
        let invite = invite("a", true);
        for container in [
            GUID_ContainerFormatPng,
            GUID_ContainerFormatJpeg,
            GUID_ContainerFormatBmp,
        ] {
            let image = screenshot(&invite, &container);
            let cancel = AtomicBool::new(false);
            let result = decode_image(&image, &cancel).unwrap();
            assert!(matches!(result, Import::Invitation(_)));
            assert!(result.address().is_some_and(|link| link == invite));
        }
    }

    #[test]
    fn rejects_an_ambiguous_image_and_honors_cancellation() {
        let first = invite("a", false);
        let second = invite("b", false);
        let (width, height, pixels) = raster(&[&first, &second]);
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            find_invitation(width as usize, height as usize, &pixels, &cancel),
            Err(message) if message.contains("多个不同")
        ));
        cancel.store(true, Ordering::Release);
        assert!(matches!(decode_image(&[], &cancel), Ok(Import::Cancelled)));
        assert!(bitmap_size(6000, 6000).is_err());
        assert!(bitmap_size(0, 1000).is_err());
    }

    #[test]
    fn dib_to_bmp_wraps_device_independent_bitmap_for_quircs_decoding() {
        let invite = invite("c", true);
        let bmp = screenshot(&invite, &GUID_ContainerFormatBmp);
        let dib = &bmp[14..];
        let wrapped = dib_to_bmp(dib).unwrap();
        assert_eq!(&wrapped[..2], b"BM");
        let cancel = AtomicBool::new(false);
        let result = decode_image(&wrapped, &cancel).unwrap();
        assert!(matches!(result, Import::Invitation(_)));
        assert!(result.address().is_some_and(|link| link == invite));
    }

    #[test]
    fn apartment_tolerates_existing_sta_initialization_on_calling_thread() {
        let invite = invite("d", true);
        let png = screenshot(&invite, &GUID_ContainerFormatPng);
        let handle = thread::spawn(move || {
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
            let cancel = AtomicBool::new(false);
            let res = decode_image(&png, &cancel);
            if initialized {
                unsafe { CoUninitialize() };
            }
            res
        });
        let result = handle.join().unwrap().unwrap();
        assert!(result.address().is_some_and(|link| link == invite));
    }
}
