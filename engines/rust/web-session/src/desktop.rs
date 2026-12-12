use std::collections::HashSet;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use image::codecs::jpeg::JpegEncoder;
use image::ColorType;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use webrtc::data_channel::RTCDataChannel;

#[cfg(windows)]
pub fn interactive_desktop() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
    };
    unsafe {
        let handle = OpenInputDesktop(0, 0, 1);
        if handle.is_null() {
            return false;
        }
        let mut name = [0u16; 64];
        let mut size = 0u32;
        let ok = GetUserObjectInformationW(
            handle,
            UOI_NAME as i32,
            name.as_mut_ptr() as *mut _,
            (name.len() * 2) as u32,
            &mut size,
        );
        CloseDesktop(handle);
        if ok == 0 {
            return false;
        }
        let nul = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let decoded = String::from_utf16_lossy(&name[..nul]);
        decoded.eq_ignore_ascii_case("Default")
    }
}

#[cfg(not(windows))]
pub fn interactive_desktop() -> bool {
    false
}

#[cfg(windows)]
fn capture_rgb_scaled(max_w: usize, max_h: usize) -> Result<(usize, usize, Vec<u8>), String> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SetProcessDPIAware, SM_CXSCREEN, SM_CYSCREEN,
    };

    unsafe {
        SetProcessDPIAware();
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        if w <= 0 || h <= 0 || (w as u64) * (h as u64) > 64_000_000 {
            return Err("invalid display".to_string());
        }
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return Err("GetDC failed".to_string());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        if bmp.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old = SelectObject(mem_dc, bmp as _);
        if old.is_null() {
            DeleteObject(bmp as _);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("SelectObject failed".to_string());
        }
        let blt_ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, 0, 0, SRCCOPY);
        let restored = SelectObject(mem_dc, old);
        if blt_ok == 0 || restored.is_null() {
            DeleteDC(mem_dc);
            DeleteObject(bmp as _);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("desktop bitmap capture failed".to_string());
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            mem_dc,
            bmp,
            0,
            h as u32,
            bgra.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        DeleteObject(bmp as _);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        if lines != h {
            return Err("GetDIBits failed".to_string());
        }

        let sw = w as usize;
        let sh = h as usize;
        let scale = 1.0_f64.min((max_w as f64 / sw as f64).min(max_h as f64 / sh as f64));
        let dw = ((sw as f64 * scale) as usize).max(1);
        let dh = ((sh as f64 * scale) as usize).max(1);
        let mut rgb = vec![0u8; dw * dh * 3];
        for y in 0..dh {
            let src_row = (y * sh / dh) * sw * 4;
            let dst_row = y * dw * 3;
            for x in 0..dw {
                let si = src_row + (x * sw / dw) * 4;
                let di = dst_row + x * 3;
                rgb[di] = bgra[si + 2];
                rgb[di + 1] = bgra[si + 1];
                rgb[di + 2] = bgra[si];
            }
        }
        Ok((dw, dh, rgb))
    }
}

#[cfg(not(windows))]
fn capture_rgb_scaled(_max_w: usize, _max_h: usize) -> Result<(usize, usize, Vec<u8>), String> {
    Err("unsupported platform".to_string())
}

fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode(rgb, width, height, ColorType::Rgb8.into())
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

pub async fn stream_frames(
    mut cancel_rx: watch::Receiver<bool>,
    dc: Arc<RTCDataChannel>,
) -> Result<(), String> {
    let mut interval = tokio::time::interval(Duration::from_millis(180));
    let mut previous = [0u8; 32];
    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return Ok(());
                }
            }
            _ = interval.tick() => {}
        }
        if !interactive_desktop() {
            return Err("desktop locked or switched".to_string());
        }
        if dc.buffered_amount().await > 65_536 {
            continue;
        }
        let (w, h, rgb) = tokio::task::spawn_blocking(|| capture_rgb_scaled(1280, 800))
            .await
            .map_err(|e| e.to_string())??;

        let sum: [u8; 32] = Sha256::digest(&rgb).into();
        if sum == previous {
            continue;
        }
        let mut jpg = encode_jpeg(&rgb, w as u32, h as u32, 65)?;
        if jpg.len() > 524_288 {
            jpg = encode_jpeg(&rgb, w as u32, h as u32, 38)?;
        }
        if jpg.len() > 524_288 {
            continue;
        }
        dc.send_text(format!(r#"{{"size":{}}}"#, jpg.len()))
            .await
            .map_err(|e| e.to_string())?;
        for chunk in jpg.chunks(16_384) {
            dc.send(&Bytes::copy_from_slice(chunk))
                .await
                .map_err(|e| e.to_string())?;
        }
        previous = sum;
    }
}

#[cfg(windows)]
fn send_mouse(flags: u32, x: i32, y: i32, data: u32) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT,
    };
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: x,
                    dy: y,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
fn send_mouse(_flags: u32, _x: i32, _y: i32, _data: u32) {}

#[cfg(windows)]
fn send_key(vk: u16, scan: u16, flags: u32) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    };
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
fn send_key(_vk: u16, _scan: u16, _flags: u32) {}

fn virtual_key(code: &str) -> u16 {
    if code.len() == 4 && code.starts_with("Key") {
        let b = code.as_bytes()[3];
        if b.is_ascii_uppercase() {
            return b as u16;
        }
    }
    if code.len() == 6 && code.starts_with("Digit") {
        let b = code.as_bytes()[5];
        if b.is_ascii_digit() {
            return b as u16;
        }
    }
    if let Some(rest) = code.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=12).contains(&n) {
                return 111 + n;
            }
        }
    }
    match code {
        "Enter" => 13,
        "Escape" => 27,
        "Backspace" => 8,
        "Tab" => 9,
        "Space" => 32,
        "Delete" => 46,
        "Insert" => 45,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Home" => 36,
        "End" => 35,
        "PageUp" => 33,
        "PageDown" => 34,
        "ShiftLeft" => 160,
        "ShiftRight" => 161,
        "ControlLeft" => 162,
        "ControlRight" => 163,
        "AltLeft" => 164,
        "AltRight" => 165,
        "Minus" => 189,
        "Equal" => 187,
        "BracketLeft" => 219,
        "BracketRight" => 221,
        "Backslash" => 220,
        "Semicolon" => 186,
        "Quote" => 222,
        "Backquote" => 192,
        "Comma" => 188,
        "Period" => 190,
        "Slash" => 191,
        _ => 0,
    }
}

fn physical_key(vk: u16, up: bool) {
    let mut flags = if up { 2 } else { 0 };
    if (33..=40).contains(&vk) || vk == 45 || vk == 46 || vk == 163 || vk == 165 {
        flags |= 1;
    }
    send_key(vk, 0, flags);
}

const BUTTONS: [[u32; 2]; 3] = [[2, 4], [32, 64], [8, 16]];

pub trait InputSink: Send + Sync {
    fn handle(&self, data: &[u8]);
    fn release(&self);
}

pub struct DesktopInput {
    inner: Mutex<DesktopInputState>,
}

struct DesktopInputState {
    held: HashSet<u16>,
    buttons: [bool; 3],
    stopped: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct InputMessage {
    #[serde(default, rename = "type", alias = "Type")]
    kind: String,
    #[serde(default, alias = "Code")]
    code: String,
    #[serde(default, alias = "Text")]
    text: String,
    #[serde(default, alias = "X")]
    x: f64,
    #[serde(default, alias = "Y")]
    y: f64,
    #[serde(default, alias = "Button")]
    button: i32,
    #[serde(default, alias = "Delta")]
    delta: i32,
}

impl DesktopInput {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(DesktopInputState {
                held: HashSet::new(),
                buttons: [false; 3],
                stopped: false,
            }),
        }
    }

    fn release_locked(st: &mut DesktopInputState) {
        for vk in st.held.drain() {
            physical_key(vk, true);
        }
        for (i, held) in st.buttons.iter_mut().enumerate() {
            if *held {
                send_mouse(BUTTONS[i][1], 0, 0, 0);
                *held = false;
            }
        }
    }

    pub fn stop(&self) {
        if let Ok(mut st) = self.inner.lock() {
            st.stopped = true;
            Self::release_locked(&mut st);
        }
    }
}

impl InputSink for DesktopInput {
    fn release(&self) {
        if let Ok(mut st) = self.inner.lock() {
            Self::release_locked(&mut st);
        }
    }

    fn handle(&self, data: &[u8]) {
        let Ok(v) = serde_json::from_slice::<InputMessage>(data) else {
            return;
        };
        let Ok(mut st) = self.inner.lock() else {
            return;
        };
        if st.stopped || !interactive_desktop() {
            return;
        }
        match v.kind.as_str() {
            "release" => Self::release_locked(&mut st),
            "move" | "down" | "up" => {
                if !(0.0..=1.0).contains(&v.x) || !(0.0..=1.0).contains(&v.y) {
                    return;
                }
                send_mouse(
                    0x8001,
                    (v.x * 65535.0).round() as i32,
                    (v.y * 65535.0).round() as i32,
                    0,
                );
                if v.kind == "move" || v.button < 0 || (v.button as usize) >= BUTTONS.len() {
                    return;
                }
                let btn = v.button as usize;
                if v.kind == "down" && !st.buttons[btn] {
                    st.buttons[btn] = true;
                    send_mouse(BUTTONS[btn][0], 0, 0, 0);
                }
                if v.kind == "up" && st.buttons[btn] {
                    st.buttons[btn] = false;
                    send_mouse(BUTTONS[btn][1], 0, 0, 0);
                }
            }
            "wheel" => {
                if v.delta == 1 || v.delta == -1 {
                    send_mouse(0x0800, 0, 0, (v.delta * 120) as u32);
                }
            }
            "keydown" | "keyup" => {
                let vk = virtual_key(&v.code);
                if vk == 0 {
                    return;
                }
                if v.kind == "keydown" {
                    physical_key(vk, false);
                    st.held.insert(vk);
                } else if st.held.remove(&vk) {
                    physical_key(vk, true);
                }
            }
            "text" => {
                let units: Vec<u16> = v.text.encode_utf16().collect();
                if units.len() > 256 {
                    return;
                }
                for u in units {
                    if u >= 32 {
                        send_key(0, u, 4);
                        send_key(0, u, 6);
                    }
                }
            }
            _ => {}
        }
    }
}
