use std::{cell::Cell, mem::size_of, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
    },
    UI::{
        Input::{
            GetRawInputData, RegisterRawInputDevices, MOUSE_ATTRIBUTES_CHANGED,
            MOUSE_MOVE_ABSOLUTE, MOUSE_VIRTUAL_DESKTOP, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
            RAWMOUSE, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
        },
        WindowsAndMessaging::{
            ClipCursor, GetClipCursor, GetForegroundWindow, GetSystemMetrics, LoadCursorW,
            SetCursor, IDC_ARROW, RIM_INPUT, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
            SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        },
    },
};

#[derive(Default)]
pub(crate) struct AbsoluteClip(Cell<Option<RECT>>);

impl AbsoluteClip {
    pub(crate) unsafe fn update(&self, window: HWND, video: Option<RECT>) {
        let region = video.and_then(|video| cursor_region(window, video));
        let Some(region) = region else {
            self.release();
            return;
        };
        if let Some(previous) = self.0.get() {
            if !holds_clip(&previous) {
                self.0.set(None);
                return;
            }
            if same_rect(&previous, &region) {
                return;
            }
        }
        if ClipCursor(&region) != 0 {
            self.0.set(Some(region));
        }
    }

    pub(crate) unsafe fn release(&self) {
        if self.0.take().is_some_and(|region| holds_clip(&region)) {
            ClipCursor(std::ptr::null());
        }
    }
}

impl Drop for AbsoluteClip {
    fn drop(&mut self) {
        unsafe { self.release() };
    }
}

#[derive(Default)]
pub(crate) struct RelativeMouse {
    capture: Cell<Option<Capture>>,
    motion: Motion,
}

#[derive(Clone, Copy)]
struct Capture {
    window: HWND,
    clip: RECT,
}

impl RelativeMouse {
    pub(crate) fn active(&self) -> bool {
        self.capture.get().is_some()
    }

    /// Confines and hides the local pointer while the focused stream consumes raw motion.
    /// Legacy mouse button and wheel messages remain enabled on this window.
    pub(crate) unsafe fn capture(&self, window: HWND, video: RECT) -> bool {
        if self.active() {
            return self.update_clip(window, video);
        }
        let Some(clip) = cursor_anchor(window, video) else {
            return false;
        };
        if !register(window, 0) {
            return false;
        }
        if ClipCursor(&clip) == 0 {
            register(null_mut(), RIDEV_REMOVE);
            return false;
        }
        self.motion.reset();
        self.capture.set(Some(Capture { window, clip }));
        SetCursor(null_mut());
        true
    }

    /// Repositions the confinement after moving, resizing, or toggling fullscreen.
    pub(crate) unsafe fn update_clip(&self, window: HWND, video: RECT) -> bool {
        let Some(active) = self.capture.get() else {
            return false;
        };
        if window != active.window {
            return false;
        }
        let Some(clip) = cursor_anchor(window, video) else {
            self.release();
            return false;
        };
        if !holds_clip(&active.clip) || (!same_rect(&clip, &active.clip) && ClipCursor(&clip) == 0)
        {
            self.release();
            return false;
        }
        self.capture.set(Some(Capture { window, clip }));
        true
    }

    pub(crate) unsafe fn release(&self) {
        let Some(active) = self.capture.take() else {
            return;
        };
        self.motion.reset();
        if holds_clip(&active.clip) {
            ClipCursor(std::ptr::null());
        }
        register(null_mut(), RIDEV_REMOVE);
        if GetForegroundWindow() == active.window {
            SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        }
    }

    /// Reads WM_INPUT; the caller still passes the message to DefWindowProcW.
    pub(crate) unsafe fn movement(&self, wparam: WPARAM, lparam: LPARAM) -> Option<(i32, i32)> {
        let active = self.capture.get()?;
        if wparam as u8 != RIM_INPUT as u8 || GetForegroundWindow() != active.window {
            return None;
        }
        let mut packet = RAWINPUT::default();
        let mut capacity = size_of::<RAWINPUT>() as u32;
        let minimum = (size_of::<RAWINPUTHEADER>() + size_of::<RAWMOUSE>()) as u32;
        let received = GetRawInputData(
            lparam as _,
            RID_INPUT,
            (&mut packet as *mut RAWINPUT).cast(),
            &mut capacity,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if !(minimum..=size_of::<RAWINPUT>() as u32).contains(&received)
            || packet.header.dwSize != received
            || packet.header.dwType != RIM_TYPEMOUSE
        {
            return None;
        }
        let mouse = packet.data.mouse;
        let extent = if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 {
            if mouse.usFlags & MOUSE_VIRTUAL_DESKTOP != 0 {
                (
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            } else {
                (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
            }
        } else {
            (0, 0)
        };
        self.motion.event(packet.header.hDevice, mouse, extent)
    }
}

impl Drop for RelativeMouse {
    fn drop(&mut self) {
        unsafe { self.release() };
    }
}

#[derive(Default)]
struct Motion(Cell<Option<AbsoluteSample>>);

#[derive(Clone, Copy)]
struct AbsoluteSample {
    device: HANDLE,
    virtual_desktop: bool,
    extent: (i32, i32),
    point: (i32, i32),
}

impl Motion {
    fn reset(&self) {
        self.0.set(None);
    }

    fn event(&self, device: HANDLE, mouse: RAWMOUSE, extent: (i32, i32)) -> Option<(i32, i32)> {
        if mouse.usFlags & MOUSE_ATTRIBUTES_CHANGED != 0 {
            self.reset();
        }
        let mut point = (mouse.lLastX, mouse.lLastY);
        if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 {
            point = (
                normalized_axis(point.0, extent.0)?,
                normalized_axis(point.1, extent.1)?,
            );
            let virtual_desktop = mouse.usFlags & MOUSE_VIRTUAL_DESKTOP != 0;
            let previous = self.0.replace(Some(AbsoluteSample {
                device,
                virtual_desktop,
                extent,
                point,
            }))?;
            if previous.device != device
                || previous.virtual_desktop != virtual_desktop
                || previous.extent != extent
            {
                return None;
            }
            point = (point.0 - previous.point.0, point.1 - previous.point.1);
        } else if self
            .0
            .get()
            .is_some_and(|previous| previous.device == device)
        {
            self.reset();
        }
        (point != (0, 0)).then_some(point)
    }
}

fn normalized_axis(value: i32, extent: i32) -> Option<i32> {
    if !(0..=65_535).contains(&value) || extent <= 0 {
        return None;
    }
    Some(((i64::from(value) * i64::from(extent - 1) + 32_767) / 65_535) as i32)
}

unsafe fn register(window: HWND, flags: u32) -> bool {
    const GENERIC_DESKTOP: u16 = 1;
    const MOUSE_USAGE: u16 = 2;
    let device = RAWINPUTDEVICE {
        usUsagePage: GENERIC_DESKTOP,
        usUsage: MOUSE_USAGE,
        dwFlags: flags,
        hwndTarget: window,
    };
    RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0
}

unsafe fn cursor_region(window: HWND, video: RECT) -> Option<RECT> {
    let (start, end) = to_screen(window, video)?;
    let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
    video_region(
        start,
        end,
        RECT {
            left,
            top,
            right: left.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            bottom: top.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
        },
    )
}

unsafe fn cursor_anchor(window: HWND, video: RECT) -> Option<RECT> {
    let (start, end) = to_screen(window, video)?;
    let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
        return None;
    }
    video_anchor(start, end, info.rcMonitor)
}

unsafe fn to_screen(window: HWND, video: RECT) -> Option<(POINT, POINT)> {
    if window.is_null() || GetForegroundWindow() != window {
        return None;
    }
    let mut top_left = POINT {
        x: video.left,
        y: video.top,
    };
    let mut bottom_right = POINT {
        x: video.right,
        y: video.bottom,
    };
    if ClientToScreen(window, &mut top_left) == 0 || ClientToScreen(window, &mut bottom_right) == 0
    {
        return None;
    }
    Some((top_left, bottom_right))
}

fn video_region(start: POINT, end: POINT, screen: RECT) -> Option<RECT> {
    let left = start.x.max(screen.left);
    let top = start.y.max(screen.top);
    let right = end.x.min(screen.right);
    let bottom = end.y.min(screen.bottom);
    (right > left && bottom > top).then_some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

fn video_anchor(start: POINT, end: POINT, monitor: RECT) -> Option<RECT> {
    let RECT {
        left,
        top,
        right,
        bottom,
    } = video_region(start, end, monitor)?;
    // Pin the legacy cursor inside the video so clicks and wheels still hit the stream.
    let x = left + (right - left) / 2;
    let y = top + (bottom - top) / 2;
    Some(RECT {
        left: x,
        top: y,
        right: x + 1,
        bottom: y + 1,
    })
}

unsafe fn holds_clip(expected: &RECT) -> bool {
    let mut current = RECT::default();
    GetClipCursor(&mut current) != 0 && same_rect(&current, expected)
}

fn same_rect(first: &RECT, second: &RECT) -> bool {
    first.left == second.left
        && first.top == second.top
        && first.right == second.right
        && first.bottom == second.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(flags: u16, x: i32, y: i32) -> RAWMOUSE {
        RAWMOUSE {
            usFlags: flags,
            lLastX: x,
            lLastY: y,
            ..Default::default()
        }
    }

    #[test]
    fn forwards_raw_motion_unchanged_even_on_repeated_reports() {
        let motion = Motion::default();
        for _ in 0..3 {
            assert_eq!(
                motion.event(null_mut(), sample(0, i32::MAX, -128), (0, 0)),
                Some((i32::MAX, -128))
            );
        }
        assert_eq!(motion.event(null_mut(), sample(0, 0, 0), (0, 0)), None);
    }

    #[test]
    fn rebases_absolute_devices_and_display_layout_changes_without_jumping() {
        let motion = Motion::default();
        let absolute = MOUSE_MOVE_ABSOLUTE | MOUSE_VIRTUAL_DESKTOP;
        let device_a = std::ptr::without_provenance_mut(1);
        let device_b = std::ptr::without_provenance_mut(2);
        let extent = (1921, 1081);
        assert_eq!(motion.event(device_a, sample(absolute, 0, 0), extent), None);
        assert_eq!(
            motion.event(device_a, sample(absolute, 32_768, 32_768), extent),
            Some((960, 540))
        );
        assert_eq!(
            motion.event(device_b, sample(absolute, 65_535, 65_535), extent),
            None
        );
        assert_eq!(
            motion.event(device_b, sample(absolute, 0, 0), (3841, 1081)),
            None
        );
        motion.reset();
        assert_eq!(
            motion.event(device_b, sample(absolute, 12_000, 12_000), extent),
            None
        );
    }

    #[test]
    fn absolute_clip_preserves_the_visible_video_rectangle_across_monitors() {
        let desktop = RECT {
            left: -1920,
            top: -120,
            right: 2560,
            bottom: 1440,
        };
        let start = POINT { x: -2000, y: 225 };
        let end = POINT { x: 500, y: 850 };
        let region = video_region(start, end, desktop).unwrap();
        assert!(same_rect(
            &region,
            &RECT {
                left: -1920,
                top: 225,
                right: 500,
                bottom: 850
            }
        ));
        assert!(video_region(start, POINT { x: -1920, y: 500 }, desktop).is_none());
    }

    #[test]
    fn cursor_anchor_stays_on_the_visible_video_of_a_monitor_with_negative_coordinates() {
        let monitor = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let start = POINT { x: -2050, y: -40 };
        let end = POINT { x: -1010, y: 900 };
        let anchor = video_anchor(start, end, monitor).unwrap();
        assert!(same_rect(
            &anchor,
            &RECT {
                left: -1465,
                top: 450,
                right: -1464,
                bottom: 451
            }
        ));
        assert!(video_anchor(start, POINT { x: -1930, y: 20 }, monitor).is_none());
    }
}
