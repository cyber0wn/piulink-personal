use crate::chrome::{rect, scale, title_height};
use std::mem::size_of;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

const MIN_BODY_HEIGHT: i32 = 136;

#[derive(Clone, Copy)]
pub(super) struct CompactWindow {
    placement: WINDOWPLACEMENT,
    topmost: bool,
    pub(super) was_fullscreen: bool,
}

impl CompactWindow {
    pub(super) unsafe fn save(window: HWND, was_fullscreen: bool) -> Option<Self> {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(window, &mut placement) == 0 {
            return None;
        }
        if IsWindowVisible(window) == 0 {
            placement.showCmd = SW_HIDE as u32;
        }
        Some(Self {
            placement,
            topmost: GetWindowLongPtrW(window, GWL_EXSTYLE) & WS_EX_TOPMOST as isize != 0,
            was_fullscreen,
        })
    }

    pub(super) unsafe fn bounds(window: HWND, video_size: (u32, u32)) -> Option<RECT> {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let dpi = GetDpiForWindow(window).max(96) as i32;
        bounds(info.rcWork, dpi, video_size)
    }

    pub(super) unsafe fn show(window: HWND, area: RECT) -> bool {
        if IsZoomed(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetWindowPos(
            window,
            HWND_TOPMOST,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        ) != 0
    }

    pub(super) unsafe fn min_height(window: HWND) -> i32 {
        let dpi = GetDpiForWindow(window).max(96) as i32;
        title_height(dpi) + scale(dpi, MIN_BODY_HEIGHT)
    }

    pub(super) unsafe fn restore(self, window: HWND) {
        let z_order = if self.topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        SetWindowPos(
            window,
            z_order,
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        SetWindowPlacement(window, &self.placement);
    }
}

fn bounds(work: RECT, dpi: i32, (video_width, video_height): (u32, u32)) -> Option<RECT> {
    let margin = scale(dpi, 16);
    let max_width = (work.right - work.left) - 2 * margin;
    let title = title_height(dpi);
    let max_height = ((work.bottom - work.top) / 2).min(scale(dpi, 380)) - title;
    if video_width == 0 || video_height == 0 || max_width < 1 || max_height < 1 {
        return None;
    }
    let width = scale(dpi, 420).min(max_width);
    let fitted_height = u64::from(video_height) * width as u64 / u64::from(video_width);
    let height = fitted_height
        .min(max_height as u64)
        .max(scale(dpi, MIN_BODY_HEIGHT).min(max_height) as u64) as i32;
    Some(rect(
        work.right - margin - width,
        work.bottom - margin - title - height,
        width,
        title + height,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_window_uses_video_shape_and_monitor_work_area_at_dpi() {
        let work = rect(-1920, 12, 1920, 1028);
        let area = bounds(work, 144, (1920, 1080)).unwrap();
        assert_eq!(area.right, -24);
        assert_eq!(area.bottom, 1016);
        assert_eq!(area.right - area.left, 630);
        assert_eq!(area.bottom - area.top, 420);

        let work = rect(0, 0, 1280, 720);
        let portrait = bounds(work, 96, (1080, 1920)).unwrap();
        assert_eq!(portrait.bottom - portrait.top, 360);
        assert_eq!(portrait.bottom, 704);
        assert!(bounds(work, 96, (0, 1080)).is_none());
    }
}
