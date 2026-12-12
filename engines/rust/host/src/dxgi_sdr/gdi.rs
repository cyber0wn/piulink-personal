use super::capture::{monitor_rect, thread_desktop};
use anyhow::{ensure, Context, Result};
use std::{mem::size_of, ptr::NonNull, time::{Duration, Instant}};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{
        DrawIcon, GetCursorInfo, GetIconInfo, GetPhysicalCursorPos, CURSORINFO, CURSOR_SHOWING,
        HICON, ICONINFO,
    },
};

pub struct Desktop {
    source: HDC,
    destination: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bytes: NonNull<u8>,
    len: usize,
    monitor: HMONITOR,
    bounds: RECT,
    has_frame: bool,
    bitblt_failed_since: Option<Instant>,
    // Restore the caller's thread desktop only after releasing GDI DCs and bitmaps.
    _thread_desktop: thread_desktop::Binding,
}

impl Desktop {
    pub fn open(monitor: HMONITOR, width: u32, height: u32) -> Result<Self> {
        let mut thread_desktop = thread_desktop::Binding::new();
        thread_desktop.follow_input();
        let bounds = monitor_rect(monitor)?;
        ensure!(
            (1..=8192).contains(&width)
                && (1..=8192).contains(&height)
                && bounds.right - bounds.left == width as i32
                && bounds.bottom - bounds.top == height as i32,
            "GDI capture size changed"
        );
        let mut desktop = Self {
            source: unsafe { GetDC(None) },
            destination: HDC::default(),
            bitmap: HBITMAP::default(),
            previous: HGDIOBJ::default(),
            bytes: NonNull::dangling(),
            len: width as usize * height as usize * 4,
            monitor,
            bounds,
            has_frame: false,
            bitblt_failed_since: None,
            _thread_desktop: thread_desktop,
        };
        ensure!(!desktop.source.is_invalid(), "opening GDI desktop DC");
        unsafe {
            desktop.destination = CreateCompatibleDC(Some(desktop.source));
            ensure!(!desktop.destination.is_invalid(), "opening GDI memory DC");
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bytes = std::ptr::null_mut();
            desktop.bitmap = CreateDIBSection(
                Some(desktop.destination),
                &info,
                DIB_RGB_COLORS,
                &mut bytes,
                None,
                0,
            )?;
            desktop.bytes = NonNull::new(bytes.cast()).context("missing GDI bitmap storage")?;
            desktop.previous = SelectObject(desktop.destination, HGDIOBJ(desktop.bitmap.0));
            ensure!(
                !desktop.previous.is_invalid(),
                "selecting GDI capture bitmap"
            );
        }
        Ok(desktop)
    }

    pub fn frame(&mut self, cursor_visible: bool) -> Result<&[u8]> {
        let rect = monitor_rect(self.monitor)?;
        ensure!(rect == self.bounds, "GDI capture output changed");
        unsafe {
            let blt = |src: HDC| {
                BitBlt(
                    self.destination,
                    0,
                    0,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    Some(src),
                    rect.left,
                    rect.top,
                    ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
                )
            };
            if blt(self.source).is_err() {
                if !self.source.is_invalid() {
                    ReleaseDC(None, self.source);
                    self.source = HDC::default();
                }
                self._thread_desktop.follow_input();
                self.source = GetDC(None);
                let retry = if self.source.is_invalid() {
                    Err(anyhow::anyhow!("reopening GDI desktop DC"))
                } else {
                    blt(self.source).context("copying GDI desktop pixels")
                };
                if let Err(err) = retry {
                    let started = self.bitblt_failed_since.get_or_insert_with(Instant::now);
                    if self.has_frame && started.elapsed() < Duration::from_secs(5) {
                        return Ok(std::slice::from_raw_parts(self.bytes.as_ptr(), self.len));
                    }
                    return Err(err);
                }
            }
            self.bitblt_failed_since = None;
            if cursor_visible {
                self.draw_cursor();
            }
            ensure!(GdiFlush().as_bool(), "flushing GDI capture");
            self.has_frame = true;
            Ok(std::slice::from_raw_parts(self.bytes.as_ptr(), self.len))
        }
    }

    fn draw_cursor(&self) {
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut cursor) }.is_err() || cursor.flags != CURSOR_SHOWING {
            return;
        }
        let mut position = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut position) }.is_err() {
            return;
        }
        let mut info = ICONINFO::default();
        let icon = HICON(cursor.hCursor.0);
        unsafe {
            if GetIconInfo(icon, &mut info).is_err() {
                return;
            }
            for bitmap in [info.hbmColor, info.hbmMask] {
                if !bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                }
            }
            let x = position.x - self.bounds.left - info.xHotspot as i32;
            let y = position.y - self.bounds.top - info.yHotspot as i32;
            // GDI clips the icon at the bitmap boundary, including negative offsets.
            let _ = DrawIcon(self.destination, x, y, icon);
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_invalid() {
                SelectObject(self.destination, self.previous);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            if !self.destination.is_invalid() {
                let _ = DeleteDC(self.destination);
            }
            if !self.source.is_invalid() {
                ReleaseDC(None, self.source);
            }
        }
    }
}
