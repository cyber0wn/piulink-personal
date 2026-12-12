use super::*;
use std::{ffi::c_void, mem, slice};

#[test]
fn action_and_card_fit_at_minimum_width_and_high_dpi() {
    for dpi in [96, 120, 144, 192] {
        let s = |n| scale(dpi, n);
        let viewport = rect(s(4), s(44), s(322), s(300));
        let layout = Layout::new(viewport, dpi).expect("card fits available content");
        assert!(layout.card.left >= viewport.left + s(12));
        assert!(layout.card.bottom <= viewport.bottom - s(8));
        assert!(layout.phase.bottom <= layout.progress.top);
        assert!(layout.progress.bottom <= layout.leave.top);
        assert!(leave_contains(
            viewport,
            dpi,
            layout.leave.left,
            layout.leave.top
        ));
        assert!(!leave_contains(
            viewport,
            dpi,
            layout.leave.right,
            layout.leave.bottom
        ));
    }
}

#[test]
fn buffered_wait_and_failure_replace_the_surface_without_leaving_unpainted_pixels() {
    for (dpi, dark, filename, phase, failure) in [
        (
            96,
            false,
            "player-wait-frame-100.bmp",
            Phase::WaitingForFrame,
            None,
        ),
        (
            144,
            true,
            "player-reconnecting-150.bmp",
            Phase::Reconnecting,
            None,
        ),
        (
            144,
            false,
            "player-connection-error-150.bmp",
            Phase::Negotiating,
            Some("当前主机或 Windows 解码器无法使用 4:4:4。可选择 HEVC、AV1 或关闭 4:4:4 后重试。"),
        ),
    ] {
        unsafe {
            let s = |n| scale(dpi, n);
            let viewport = rect(0, 0, s(520), s(344));
            let layout = Layout::new(viewport, dpi).unwrap();
            let surface = TestSurface::new(viewport.right, viewport.bottom);
            let heading = test_font(s(25), 700);
            let body = test_font(s(14), 400);
            let action = test_font(s(14), 650);
            let colors = Palette::new(dark);

            let sentinel = rgb(216, 0, 191);
            fill(surface.dc, viewport, sentinel);
            paint(
                surface.dc, viewport, dpi, heading, body, action, colors, phase, failure, 4, false,
            );
            assert_eq!(GetPixel(surface.dc, 0, 0), colors.canvas);
            assert_eq!(
                GetPixel(
                    surface.dc,
                    layout.card.right - s(12),
                    layout.card.top + s(30)
                ),
                colors.card
            );
            let track = layout.progress;
            let mid = (track.left + track.right) / 2;
            assert_eq!(
                GetPixel(surface.dc, mid, track.top + s(2)),
                if failure.is_none() {
                    colors.progress
                } else {
                    colors.card
                }
            );
            assert!(surface
                .bytes()
                .chunks_exact(4)
                .all(|pixel| pixel[..3] != [191, 0, 216]));
            if let Some(directory) = std::env::var_os("PIULINK_LOADING_RENDER_DIR") {
                surface.save(std::path::Path::new(&directory).join(filename));
            }
            for font in [heading, body, action] {
                DeleteObject(font);
            }
        }
    }
}

unsafe fn test_font(size: i32, weight: i32) -> HFONT {
    let font = CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        windows_sys::core::w!("Microsoft YaHei UI"),
    );
    assert!(!font.is_null());
    font
}

struct TestSurface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut c_void,
    width: i32,
    height: i32,
}

impl TestSurface {
    unsafe fn new(width: i32, height: i32) -> Self {
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        assert!(!bitmap.is_null());
        assert!(!pixels.is_null());
        let previous = SelectObject(dc, bitmap);
        assert!(!previous.is_null());
        Self {
            dc,
            bitmap,
            previous,
            pixels,
            width,
            height,
        }
    }

    unsafe fn bytes(&self) -> &[u8] {
        GdiFlush();
        slice::from_raw_parts(
            self.pixels.cast::<u8>(),
            (self.width * self.height * 4) as usize,
        )
    }

    unsafe fn save(&self, path: std::path::PathBuf) {
        let pixels = self.bytes();
        let mut bytes = Vec::with_capacity(54 + pixels.len());
        bytes.extend(b"BM");
        bytes.extend((54 + pixels.len() as u32).to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(54u32.to_le_bytes());
        bytes.extend(40u32.to_le_bytes());
        bytes.extend(self.width.to_le_bytes());
        bytes.extend((-self.height).to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(32u16.to_le_bytes());
        bytes.extend([0; 24]);
        bytes.extend(pixels);
        std::fs::write(path, bytes).expect("export loading fixture");
    }
}

impl Drop for TestSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
