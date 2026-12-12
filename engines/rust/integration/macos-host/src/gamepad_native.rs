//! A session-owned system HID gamepad backend for entitled macOS builds.
use crate::gamepad_input::{GamepadReport, GamepadSink, MAX_GAMEPADS};
use std::{
    ffi::{c_char, c_void, CString},
    io,
    ptr::NonNull,
};

// Generic Desktop Game Pad, report ID 1. The report is 17 buttons with
// byte padding, a nullable hat, two unsigned triggers and four signed axes.
const DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01,
    // Button usages 1...17 (24 bits including padding).
    0x05, 0x09, 0x19, 0x01, 0x29, 0x11, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x11, 0x81, 0x02,
    0x75, 0x07, 0x95, 0x01, 0x81, 0x03,
    // Hat switch, 0 through 7 in 45° steps and 8 for null.
    0x05, 0x01, 0xa4, 0x09, 0x39, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14,
    0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0xb4, 0x75, 0x04, 0x95, 0x01, 0x81, 0x03,
    // Analog triggers: Z and Rz.
    0x09, 0x32, 0x09, 0x35, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x02, 0x81, 0x02,
    // Analog sticks: X, Y, Rx and Ry, signed little endian.
    0x09, 0x30, 0x09, 0x31, 0x09, 0x33, 0x09, 0x34, 0x16, 0x00, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10,
    0x95, 0x04, 0x81, 0x02, 0xc0,
];
const REPORT_LEN: usize = 15;

extern "C" {
    fn pl_macos_gamepad_authorized() -> bool;
    fn pl_macos_gamepad_create(
        descriptor: *const u8,
        length: usize,
        product: *const c_char,
    ) -> *mut c_void;
    fn pl_macos_gamepad_report(device: *mut c_void, report: *const u8, length: usize) -> i32;
    fn pl_macos_gamepad_cancel(device: *mut c_void);
}

/// Checks the executable's granted HID entitlement without opening a device.
pub(crate) fn authorized() -> bool {
    unsafe { pl_macos_gamepad_authorized() }
}

pub(crate) struct NativeGamepad {
    devices: [Option<Device>; MAX_GAMEPADS],
}

struct Device(NonNull<c_void>);

impl Device {
    fn submit(&self, state: &GamepadReport) -> io::Result<()> {
        let bytes = encode(state);
        let status =
            unsafe { pl_macos_gamepad_report(self.0.as_ptr(), bytes.as_ptr(), bytes.len()) };
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "IOKit rejected the virtual gamepad report (0x{:08x})",
                status as u32
            )))
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.submit(&GamepadReport::default());
        // The bridge releases the native object on dispatch cancellation.
        unsafe { pl_macos_gamepad_cancel(self.0.as_ptr()) };
    }
}

impl NativeGamepad {
    pub(crate) fn new() -> io::Result<Self> {
        if !authorized() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The PiuLink Host is missing Apple's virtual HID device entitlement",
            ));
        }
        Ok(Self {
            devices: std::array::from_fn(|_| None),
        })
    }
}

impl GamepadSink for NativeGamepad {
    fn attach(&mut self, slot: usize) -> io::Result<()> {
        let target = self
            .devices
            .get_mut(slot)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid gamepad slot"))?;
        if target.is_some() {
            return Ok(());
        }
        let name = CString::new(format!("PiuLink Gamepad {}", slot + 1)).unwrap();
        let native = unsafe {
            pl_macos_gamepad_create(DESCRIPTOR.as_ptr(), DESCRIPTOR.len(), name.as_ptr())
        };
        *target = Some(Device(NonNull::new(native).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "macOS did not allow virtual gamepad registration",
            )
        })?));
        Ok(())
    }

    fn report(&mut self, slot: usize, report: &GamepadReport) -> io::Result<()> {
        self.devices
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "gamepad not attached"))?
            .submit(report)
    }

    fn detach(&mut self, slot: usize) {
        if let Some(device) = self.devices.get_mut(slot) {
            device.take();
        }
    }
}

fn encode(state: &GamepadReport) -> [u8; REPORT_LEN] {
    // GameStream button flags in increasing generic HID button order.
    let buttons = [
        0x1000, 0x2000, 0x4000, 0x8000, // face buttons
        0x0100, 0x0200, 0x0020, 0x0010, // shoulders, back, start
        0x0040, 0x0080, 0x0400, 0x200000, // sticks, guide, share
        0x010000, 0x020000, 0x040000, 0x080000, 0x100000, // paddles, touchpad click
    ];
    let buttons = buttons
        .iter()
        .enumerate()
        .filter(|(_, flag)| state.buttons & **flag != 0)
        .fold(0u32, |mask, (index, _)| mask | (1 << index));
    let horizontal = i8::from(state.buttons & 8 != 0) - i8::from(state.buttons & 4 != 0);
    let vertical = i8::from(state.buttons & 2 != 0) - i8::from(state.buttons & 1 != 0);
    let hat = match (horizontal, vertical) {
        (0, -1) => 0,
        (1, -1) => 1,
        (1, 0) => 2,
        (1, 1) => 3,
        (0, 1) => 4,
        (-1, 1) => 5,
        (-1, 0) => 6,
        (-1, -1) => 7,
        _ => 8,
    };
    let mut bytes = [0; REPORT_LEN];
    bytes[0] = 1;
    bytes[1..4].copy_from_slice(&buttons.to_le_bytes()[..3]);
    bytes[4] = hat;
    bytes[5..7].copy_from_slice(&state.triggers);
    let [lx, ly, rx, ry] = state.sticks;
    for (chunk, axis) in
        bytes[7..]
            .chunks_exact_mut(2)
            .zip([lx, ly.saturating_neg(), rx, ry.saturating_neg()])
    {
        chunk.copy_from_slice(&axis.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_and_all_pressed_contain_a_bounded_hat_and_axis_extremes() {
        assert_eq!(
            encode(&GamepadReport::default()),
            [1, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            encode(&GamepadReport {
                buttons: 0x3f_f7ff,
                triggers: [1, 255],
                sticks: [i16::MIN, i16::MIN, i16::MAX, i16::MAX]
            }),
            [1, 255, 255, 1, 8, 1, 255, 0, 128, 255, 127, 255, 127, 1, 128],
        );
        for (flags, expected) in [
            (1, 0),
            (9, 1),
            (8, 2),
            (10, 3),
            (2, 4),
            (6, 5),
            (4, 6),
            (5, 7),
            (15, 8),
        ] {
            assert_eq!(
                encode(&GamepadReport {
                    buttons: flags,
                    ..Default::default()
                })[4],
                expected
            );
        }
    }

    #[test]
    fn descriptor_and_encoded_report_have_the_same_size() {
        let mut descriptor = DESCRIPTOR;
        let (mut size, mut count, mut bits, mut id) = (0, 0, 0, 0);
        let mut stack = Vec::new();
        while let Some((&item, rest)) = descriptor.split_first() {
            let length = [0, 1, 2, 4][usize::from(item & 3)];
            let (data, tail) = rest.split_at(length);
            descriptor = tail;
            let value = data.first().copied().unwrap_or_default();
            match item & 0xfc {
                0x74 => size = usize::from(value),
                0x94 => count = usize::from(value),
                0x84 => id = value,
                0x80 => bits += size * count,
                0xa4 => stack.push((size, count)),
                0xb4 => (size, count) = stack.pop().unwrap(),
                _ => {}
            }
        }
        assert!(stack.is_empty());
        assert_eq!(id, encode(&GamepadReport::default())[0]);
        assert_eq!(bits + 8, REPORT_LEN * 8);
    }

    #[test]
    fn entitlement_probe_never_creates_a_device() {
        if !authorized() {
            assert_eq!(
                NativeGamepad::new().err().unwrap().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}
