use std::{
    collections::HashMap,
    ffi::c_void,
    fs::File,
    io::Read,
    os::windows::io::FromRawHandle,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    },
    UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICEINFO,
        RIDI_DEVICENAME, RID_DEVICE_INFO, RIM_TYPEHID,
    },
};

const SONY_VID: u32 = 0x054C;
const PID_DS4_V1: u32 = 0x05C4;
const PID_DS4_V2: u32 = 0x09CC;
const PID_DS4_DONGLE: u32 = 0x0BA0;
const PID_DUALSENSE: u32 = 0x0CE6;
const PID_DUALSENSE_EDGE: u32 = 0x0DF2;

const RESCAN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SonyKind {
    DualShock4,
    DualSense,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct HidPadState {
    pub buttons: u16,
    pub left: u8,
    pub right: u8,
    pub axes: [i16; 4],
}

struct HidReader {
    state: Arc<Mutex<HidPadState>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: usize,
    _thread: JoinHandle<()>,
}

impl Drop for HidReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.handle != 0 {
            unsafe {
                CloseHandle(self.handle as HANDLE);
            }
        }
    }
}

pub(crate) struct HidPads {
    readers: HashMap<String, HidReader>,
    last_scan: Option<Instant>,
}

impl Default for HidPads {
    fn default() -> Self {
        Self {
            readers: HashMap::new(),
            last_scan: None,
        }
    }
}

impl HidPads {
    pub(crate) fn poll(&mut self, max_count: usize, swap_faces: bool, deadzone: i32) -> Vec<HidPadState> {
        self.readers
            .retain(|_, reader| reader.alive.load(Ordering::Acquire));
        if self
            .last_scan
            .is_none_or(|t| t.elapsed() >= RESCAN_INTERVAL)
        {
            self.last_scan = Some(Instant::now());
            self.scan();
        }
        let mut out = Vec::new();
        for reader in self.readers.values() {
            if out.len() >= max_count {
                break;
            }
            if let Ok(mut pad) = reader.state.lock().map(|g| *g) {
                if swap_faces {
                    let flags = pad.buttons;
                    pad.buttons =
                        (flags & 0x0fff) | ((flags & 0x5000) << 1) | ((flags & 0xa000) >> 1);
                }
                for axis in &mut pad.axes {
                    if i32::from(*axis).abs() <= deadzone {
                        *axis = 0;
                    }
                }
                out.push(pad);
            }
        }
        out
    }

    fn scan(&mut self) {
        for (path, kind) in enumerate_sony_hid_gamepads() {
            if self.readers.contains_key(&path) {
                continue;
            }
            if let Some(reader) = spawn_reader(&path, kind) {
                self.readers.insert(path, reader);
            }
        }
    }
}

fn classify_sony_pid(vid: u32, pid: u32) -> Option<SonyKind> {
    if vid != SONY_VID {
        return None;
    }
    match pid {
        PID_DS4_V1 | PID_DS4_V2 | PID_DS4_DONGLE => Some(SonyKind::DualShock4),
        PID_DUALSENSE | PID_DUALSENSE_EDGE => Some(SonyKind::DualSense),
        _ => None,
    }
}

fn enumerate_sony_hid_gamepads() -> Vec<(String, SonyKind)> {
    let mut found = Vec::new();
    let mut count: u32 = 0;
    let entry_size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
    let res = unsafe { GetRawInputDeviceList(null_mut(), &mut count, entry_size) };
    if res == u32::MAX || count == 0 {
        return found;
    }
    let mut list = vec![
        RAWINPUTDEVICELIST {
            hDevice: null_mut(),
            dwType: 0,
        };
        count as usize
    ];
    let fetched = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut count, entry_size) };
    if fetched == u32::MAX {
        return found;
    }
    list.truncate(fetched as usize);

    for item in list {
        if item.dwType != RIM_TYPEHID {
            continue;
        }
        let mut info: RID_DEVICE_INFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<RID_DEVICE_INFO>() as u32;
        let mut info_size = info.cbSize;
        let ok = unsafe {
            GetRawInputDeviceInfoW(
                item.hDevice,
                RIDI_DEVICEINFO,
                (&mut info as *mut RID_DEVICE_INFO).cast::<c_void>(),
                &mut info_size,
            )
        };
        if ok == u32::MAX {
            continue;
        }
        let hid = unsafe { info.Anonymous.hid };
        if hid.usUsagePage != 0x01 || (hid.usUsage != 0x05 && hid.usUsage != 0x04) {
            continue;
        }
        let Some(kind) = classify_sony_pid(hid.dwVendorId, hid.dwProductId) else {
            continue;
        };
        let mut name_chars: u32 = 0;
        let _ = unsafe {
            GetRawInputDeviceInfoW(item.hDevice, RIDI_DEVICENAME, null_mut(), &mut name_chars)
        };
        if name_chars == 0 {
            continue;
        }
        let mut name_buf = vec![0u16; name_chars as usize];
        let got = unsafe {
            GetRawInputDeviceInfoW(
                item.hDevice,
                RIDI_DEVICENAME,
                name_buf.as_mut_ptr().cast::<c_void>(),
                &mut name_chars,
            )
        };
        if got == u32::MAX {
            continue;
        }
        let len = name_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(name_buf.len());
        let path = String::from_utf16_lossy(&name_buf[..len]);
        if !path.is_empty() {
            found.push((path, kind));
        }
    }
    found
}

fn spawn_reader(path: &str, kind: SonyKind) -> Option<HidReader> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }
    let state = Arc::new(Mutex::new(HidPadState::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let stop = Arc::new(AtomicBool::new(false));
    let raw_handle = handle as usize;

    let t_state = state.clone();
    let t_alive = alive.clone();
    let t_stop = stop.clone();
    let thread = thread::Builder::new()
        .name("piulink-hid-pad".into())
        .spawn(move || {
            let mut file = unsafe { File::from_raw_handle(raw_handle as *mut c_void) };
            let mut buf = [0u8; 128];
            while !t_stop.load(Ordering::Acquire) {
                let Ok(read) = file.read(&mut buf) else {
                    break;
                };
                if read == 0 {
                    break;
                }
                if let Some(parsed) = parse_sony_report(kind, &buf[..read]) {
                    if let Ok(mut guard) = t_state.lock() {
                        *guard = parsed;
                    }
                }
            }
            // Release ownership without double-closing if Drop already closed `handle`.
            let _ = std::mem::ManuallyDrop::new(file);
            t_alive.store(false, Ordering::Release);
        })
        .ok()?;

    Some(HidReader {
        state,
        alive,
        stop,
        handle: raw_handle,
        _thread: thread,
    })
}

fn axis_u8_to_i16(value: u8, invert: bool) -> i16 {
    let centered = (i32::from(value) - 128) * 256;
    let signed = if invert { -centered } else { centered };
    signed.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

fn hat_to_dpad(hat: u8) -> u16 {
    match hat & 0x0F {
        0 => 0x0001,          // Up
        1 => 0x0001 | 0x0008, // Up-Right
        2 => 0x0008,          // Right
        3 => 0x0002 | 0x0008, // Down-Right
        4 => 0x0002,          // Down
        5 => 0x0002 | 0x0004, // Down-Left
        6 => 0x0004,          // Left
        7 => 0x0001 | 0x0004, // Up-Left
        _ => 0,
    }
}

fn decode_common_buttons(b0: u8, b1: u8, b2: u8) -> u16 {
    let mut buttons = hat_to_dpad(b0);
    if b0 & 0x10 != 0 {
        buttons |= 0x4000; // Square -> X
    }
    if b0 & 0x20 != 0 {
        buttons |= 0x1000; // Cross -> A
    }
    if b0 & 0x40 != 0 {
        buttons |= 0x2000; // Circle -> B
    }
    if b0 & 0x80 != 0 {
        buttons |= 0x8000; // Triangle -> Y
    }
    if b1 & 0x01 != 0 {
        buttons |= 0x0100; // L1 -> LB
    }
    if b1 & 0x02 != 0 {
        buttons |= 0x0200; // R1 -> RB
    }
    if b1 & 0x10 != 0 {
        buttons |= 0x0020; // Share/Create -> Back
    }
    if b1 & 0x20 != 0 {
        buttons |= 0x0010; // Options -> Start
    }
    if b1 & 0x40 != 0 {
        buttons |= 0x0040; // L3 -> LS
    }
    if b1 & 0x80 != 0 {
        buttons |= 0x0080; // R3 -> RS
    }
    if b2 & 0x01 != 0 {
        buttons |= 0x0400; // PS -> Guide/Special
    }
    buttons
}

pub(crate) fn parse_sony_report(kind: SonyKind, report: &[u8]) -> Option<HidPadState> {
    let report_id = *report.first()?;
    match kind {
        SonyKind::DualShock4 => {
            let offset = match report_id {
                0x01 if report.len() >= 10 => 0usize,
                0x11 if report.len() >= 12 => 2usize,
                _ => return None,
            };
            let lx = axis_u8_to_i16(report[1 + offset], false);
            let ly = axis_u8_to_i16(report[2 + offset], true);
            let rx = axis_u8_to_i16(report[3 + offset], false);
            let ry = axis_u8_to_i16(report[4 + offset], true);
            let buttons = decode_common_buttons(
                report[5 + offset],
                report[6 + offset],
                report[7 + offset],
            );
            let left = report[8 + offset];
            let right = report[9 + offset];
            Some(HidPadState {
                buttons,
                left,
                right,
                axes: [lx, ly, rx, ry],
            })
        }
        SonyKind::DualSense => {
            if report_id == 0x01 && report.len() >= 10 && report.len() < 64 {
                // Bluetooth basic report (10 bytes, same layout as DS4 0x01)
                let lx = axis_u8_to_i16(report[1], false);
                let ly = axis_u8_to_i16(report[2], true);
                let rx = axis_u8_to_i16(report[3], false);
                let ry = axis_u8_to_i16(report[4], true);
                let buttons = decode_common_buttons(report[5], report[6], report[7]);
                return Some(HidPadState {
                    buttons,
                    left: report[8],
                    right: report[9],
                    axes: [lx, ly, rx, ry],
                });
            }
            let offset = match report_id {
                0x01 if report.len() >= 64 => 0usize,
                0x31 if report.len() >= 12 => 1usize,
                _ => return None,
            };
            let lx = axis_u8_to_i16(report[1 + offset], false);
            let ly = axis_u8_to_i16(report[2 + offset], true);
            let rx = axis_u8_to_i16(report[3 + offset], false);
            let ry = axis_u8_to_i16(report[4 + offset], true);
            let left = report[5 + offset];
            let right = report[6 + offset];
            let buttons = decode_common_buttons(
                report[8 + offset],
                report[9 + offset],
                report[10 + offset],
            );
            Some(HidPadState {
                buttons,
                left,
                right,
                axes: [lx, ly, rx, ry],
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ds4_usb_and_bt_reports() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[1] = 255; // LX right
        usb[2] = 0;   // LY up (inverted)
        usb[3] = 128;
        usb[4] = 128;
        usb[5] = 0x20 | 0x02; // Cross + D-pad Right
        usb[6] = 0x21;        // Options + L1
        usb[7] = 0x01;        // PS button
        usb[8] = 200;         // L2
        usb[9] = 100;         // R2
        let pad = parse_sony_report(SonyKind::DualShock4, &usb).unwrap();
        assert_eq!(pad.buttons, 0x1000 | 0x0008 | 0x0010 | 0x0100 | 0x0400);
        assert_eq!(pad.left, 200);
        assert_eq!(pad.right, 100);
        assert!(pad.axes[0] > 30_000);
        assert!(pad.axes[1] > 30_000);

        let mut bt = [0u8; 78];
        bt[0] = 0x11;
        bt[3..12].copy_from_slice(&usb[1..10]);
        assert_eq!(parse_sony_report(SonyKind::DualShock4, &bt).unwrap(), pad);
    }

    #[test]
    fn parses_dualsense_usb_and_bt_reports() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[1] = 128;
        usb[2] = 128;
        usb[3] = 0;   // RX left
        usb[4] = 255; // RY down
        usb[5] = 180; // L2
        usb[6] = 240; // R2
        usb[8] = 0x80 | 0x08; // Triangle + neutral hat
        usb[9] = 0x02;        // R1
        usb[10] = 0x00;
        let pad = parse_sony_report(SonyKind::DualSense, &usb).unwrap();
        assert_eq!(pad.buttons, 0x8000 | 0x0200);
        assert_eq!(pad.left, 180);
        assert_eq!(pad.right, 240);
        assert!(pad.axes[2] < -30_000);
        assert!(pad.axes[3] < -30_000);

        let mut bt_ext = [0u8; 78];
        bt_ext[0] = 0x31;
        bt_ext[2..12].copy_from_slice(&usb[1..11]);
        assert_eq!(parse_sony_report(SonyKind::DualSense, &bt_ext).unwrap(), pad);

        let bt_basic = [0x01, 128, 128, 128, 128, 0x28, 0x00, 0x00, 50, 75];
        let basic_pad = parse_sony_report(SonyKind::DualSense, &bt_basic).unwrap();
        assert_eq!(basic_pad.buttons, 0x1000);
        assert_eq!((basic_pad.left, basic_pad.right), (50, 75));
    }
}
