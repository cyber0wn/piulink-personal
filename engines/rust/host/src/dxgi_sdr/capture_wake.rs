use anyhow::Result;
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::HMONITOR,
    UI::WindowsAndMessaging::{GetClipCursor, GetPhysicalCursorPos, SetPhysicalCursorPos},
};

pub(super) fn first<T>(
    start: Instant,
    allow_wake: bool,
    mut acquire: impl FnMut(Instant) -> Result<Option<T>>,
    wake: impl FnOnce(),
) -> Result<Option<T>> {
    if allow_wake {
        if let Some(frame) = acquire(start + Duration::from_millis(100))? {
            return Ok(Some(frame));
        }
        wake();
    }
    acquire(start + Duration::from_secs(2))
}

fn nearby(point: POINT, bounds: RECT) -> Option<POINT> {
    if point.x < bounds.left
        || point.x >= bounds.right
        || point.y < bounds.top
        || point.y >= bounds.bottom
    {
        return None;
    }
    if point.x < bounds.right - 1 {
        Some(POINT {
            x: point.x + 1,
            ..point
        })
    } else if point.x > bounds.left {
        Some(POINT {
            x: point.x - 1,
            ..point
        })
    } else if point.y < bounds.bottom - 1 {
        Some(POINT {
            y: point.y + 1,
            ..point
        })
    } else if point.y > bounds.top {
        Some(POINT {
            y: point.y - 1,
            ..point
        })
    } else {
        None
    }
}

fn position() -> Option<POINT> {
    let mut position = POINT::default();
    unsafe { GetPhysicalCursorPos(&mut position) }
        .ok()
        .map(|_| position)
}

pub(super) fn wake_cursor(monitor: HMONITOR) -> bool {
    let _dpi = super::DpiContext::per_monitor();
    let Some(before) = position() else {
        return false;
    };
    let Ok(screen) = super::monitor_rect(monitor) else {
        return false;
    };
    let mut clip = RECT::default();
    if unsafe { GetClipCursor(&mut clip) }.is_err() {
        return false;
    }
    let bounds = RECT {
        left: screen.left.max(clip.left),
        top: screen.top.max(clip.top),
        right: screen.right.min(clip.right),
        bottom: screen.bottom.min(clip.bottom),
    };
    let Some(toward) = nearby(before, bounds) else {
        return false;
    };
    if position() != Some(before) || unsafe { SetPhysicalCursorPos(toward.x, toward.y) }.is_err() {
        return false;
    }
    // Preserve movement from the local user during the wake-up.
    if position() == Some(toward) {
        return unsafe { SetPhysicalCursorPos(before.x, before.y) }.is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn startup_wakes_once_only_after_100_ms_without_a_frame() {
        let start = Instant::now();
        for (enabled, early_frame, expected) in [
            (true, true, vec![100]),
            (true, false, vec![100, 0, 2000]),
            (false, false, vec![2000]),
        ] {
            let calls = RefCell::new(Vec::new());
            let frame = first(
                start,
                enabled,
                |until| {
                    let millis = (until - start).as_millis();
                    calls.borrow_mut().push(millis);
                    Ok((millis == 2000 || early_frame).then_some(1))
                },
                || calls.borrow_mut().push(0),
            )
            .unwrap();
            assert_eq!(frame, Some(1));
            assert_eq!(calls.into_inner(), expected);
        }
        assert!(first::<()>(
            start,
            true,
            |_| anyhow::bail!("capture failed"),
            || panic!()
        )
        .is_err());
    }

    #[test]
    fn wakes_inward_at_a_display_edge_and_skips_a_single_pixel_clip() {
        let bounds = RECT {
            left: -12,
            top: -3,
            right: 0,
            bottom: 1,
        };
        assert_eq!(
            nearby(POINT { x: -1, y: 0 }, bounds),
            Some(POINT { x: -2, y: 0 })
        );
        assert_eq!(nearby(POINT { x: 0, y: 0 }, bounds), None);
        assert_eq!(
            nearby(
                POINT { x: 0, y: 0 },
                RECT {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 1
                }
            ),
            None
        );
    }

    #[test]
    #[ignore = "requires the interactive Windows desktop"]
    fn native_cursor_wake_returns_to_the_same_physical_position() {
        use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
        let before = position().unwrap();
        let monitor = unsafe { MonitorFromPoint(before, MONITOR_DEFAULTTONULL) };
        assert!(
            wake_cursor(monitor),
            "cursor wake could not reach the interactive desktop"
        );
        assert_eq!(position(), Some(before));
    }
}
