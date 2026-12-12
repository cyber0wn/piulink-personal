use crate::chrome::Chrome;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
        DrawTextW, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA,
        AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_LEFT,
        DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HFONT, SRCCOPY, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow,
        UpdateLayeredWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOMOVE, SWP_SHOWWINDOW,
        SW_HIDE, ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_POPUP,
    },
};

const CLASS_NAME: &[u16] = &[
    b'P' as u16, b'i' as u16, b'u' as u16, b'L' as u16, b'i' as u16, b'n' as u16, b'k' as u16,
    b'S' as u16, b't' as u16, b'a' as u16, b't' as u16, b's' as u16, b'H' as u16, b'u' as u16,
    b'd' as u16, 0,
];

/// Translucent dark card fill (alpha ~0.64) and subtle glass border.
const BG_R: f32 = 16.0;
const BG_G: f32 = 18.0;
const BG_B: f32 = 22.0;
const BG_A: f32 = 0.64;

const BORDER_R: f32 = 255.0;
const BORDER_G: f32 = 255.0;
const BORDER_B: f32 = 255.0;
const BORDER_A: f32 = 0.16;

const EMERALD_RGB: (u8, u8, u8) = (74, 222, 128);
const TEXT_RGB: (u8, u8, u8) = (244, 244, 246);

#[derive(Default)]
pub struct StatsHud {
    hwnd: HWND,
    visible: bool,
    last_screen: Option<(i32, i32, i32, i32)>,
    last_lines: Option<[String; 4]>,
}

impl StatsHud {
    pub unsafe fn ensure_created(&mut self, owner: HWND) -> bool {
        if !self.hwnd.is_null() {
            return true;
        }
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hud_proc),
            hInstance: instance,
            lpszClassName: CLASS_NAME.as_ptr(),
            ..std::mem::zeroed()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            CLASS_NAME.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            owner,
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return false;
        }
        self.hwnd = hwnd;
        true
    }

    pub unsafe fn hide(&mut self) {
        if !self.hwnd.is_null() && self.visible {
            ShowWindow(self.hwnd, SW_HIDE);
            self.visible = false;
        }
    }

    pub unsafe fn destroy(&mut self) {
        if !self.hwnd.is_null() {
            DestroyWindow(self.hwnd);
            self.hwnd = null_mut();
            self.visible = false;
            self.last_screen = None;
            self.last_lines = None;
        }
    }

    pub unsafe fn update(
        &mut self,
        owner: HWND,
        chrome: &Chrome,
        panel: RECT,
        lines: &[String; 4],
    ) -> bool {
        if !self.ensure_created(owner) {
            return false;
        }
        let width = (panel.right - panel.left).max(1);
        let height = (panel.bottom - panel.top).max(1);
        let mut pt = POINT {
            x: panel.left,
            y: panel.top,
        };
        if ClientToScreen(owner, &mut pt) == 0 {
            return false;
        }
        let screen_key = (pt.x, pt.y, width, height);
        let content_changed = self.last_lines.as_ref() != Some(lines)
            || self.last_screen.is_none_or(|(_, _, w, h)| w != width || h != height);
        let pos_changed = self.last_screen != Some(screen_key);

        if content_changed || !self.visible {
            if !render_layered(self.hwnd, pt.x, pt.y, width, height, chrome, lines) {
                return false;
            }
            self.last_lines = Some(lines.clone());
            self.last_screen = Some(screen_key);
            if !self.visible {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                self.visible = true;
            }
        } else if pos_changed {
            SetWindowPos(
                self.hwnd,
                HWND_TOP,
                pt.x,
                pt.y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            self.last_screen = Some(screen_key);
        }
        true
    }
}

impl Drop for StatsHud {
    fn drop(&mut self) {
        unsafe { self.destroy() };
    }
}

unsafe extern "system" fn hud_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn render_layered(
    hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    width: i32,
    height: i32,
    chrome: &Chrome,
    lines: &[String; 4],
) -> bool {
    let screen_dc = GetDC(null_mut());
    if screen_dc.is_null() {
        return false;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.is_null() {
        ReleaseDC(null_mut(), screen_dc);
        return false;
    }

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        ..std::mem::zeroed()
    };

    let mut bits: *mut std::ffi::c_void = null_mut();
    let dib = CreateDIBSection(mem_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
        return false;
    }

    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (width * height) as usize);
    let radius = chrome.scale_px(12).max(4) as f32;
    draw_rounded_card(pixels, width, height, radius);

    // Render crisp white text onto a separate black scratch DIB, then composite
    // its luminance as anti-aliased alpha onto the translucent card DIB.
    let text_dc = CreateCompatibleDC(screen_dc);
    let mut text_bits: *mut std::ffi::c_void = null_mut();
    let text_dib = if !text_dc.is_null() {
        CreateDIBSection(text_dc, &info, DIB_RGB_COLORS, &mut text_bits, null_mut(), 0)
    } else {
        null_mut()
    };

    if !text_dib.is_null() && !text_bits.is_null() {
        let old_text_bmp = SelectObject(text_dc, text_dib);
        SetBkMode(text_dc, TRANSPARENT as i32);
        SetTextColor(text_dc, 0x00FF_FFFF); // pure white on black scratch
        let text_pixels =
            std::slice::from_raw_parts_mut(text_bits.cast::<u32>(), (width * height) as usize);

        for (index, row_text) in lines.iter().enumerate() {
            if row_text.is_empty() {
                continue;
            }
            text_pixels.fill(0);
            let font: HFONT = if index == 0 {
                chrome.title_font()
            } else {
                chrome.body_font()
            };
            let old_font = SelectObject(text_dc, font);
            let left = chrome.scale_px(14);
            let mut row = RECT {
                left,
                top: chrome.scale_px(7 + 20 * index as i32),
                right: (width - chrome.scale_px(12)).max(left),
                bottom: chrome.scale_px(7 + 20 * index as i32 + 20),
            };
            let wide: Vec<u16> = row_text.encode_utf16().collect();
            DrawTextW(
                text_dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut row,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            SelectObject(text_dc, old_font);

            let (tr, tg, tb) = if index == 0 { EMERALD_RGB } else { TEXT_RGB };
            composite_text_mask(pixels, text_pixels, tr, tg, tb);
        }
        SelectObject(text_dc, old_text_bmp);
    }

    if !text_dib.is_null() {
        DeleteObject(text_dib);
    }
    if !text_dc.is_null() {
        DeleteDC(text_dc);
    }

    let old_bmp = SelectObject(mem_dc, dib);
    // Keep BitBlt import used or drop if unused — UpdateLayeredWindow reads directly from mem_dc.
    let _ = (BitBlt, SRCCOPY);
    let dst = POINT {
        x: screen_x,
        y: screen_y,
    };
    let size = SIZE {
        cx: width,
        cy: height,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = UpdateLayeredWindow(
        hwnd,
        screen_dc,
        &dst,
        &size,
        mem_dc,
        &src,
        0,
        &blend,
        ULW_ALPHA,
    ) != 0;

    SelectObject(mem_dc, old_bmp);
    DeleteObject(dib);
    DeleteDC(mem_dc);
    ReleaseDC(null_mut(), screen_dc);
    ok
}

fn premul(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let a = a.clamp(0.0, 1.0);
    let aa = (a * 255.0).round() as u32;
    let rr = (r * a).round().clamp(0.0, 255.0) as u32;
    let gg = (g * a).round().clamp(0.0, 255.0) as u32;
    let bb = (b * a).round().clamp(0.0, 255.0) as u32;
    (aa << 24) | (rr << 16) | (gg << 8) | bb
}

fn draw_rounded_card(pixels: &mut [u32], width: i32, height: i32, radius: f32) {
    let w = width as f32;
    let h = height as f32;
    let r = radius.min(w * 0.5).min(h * 0.5);
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let bx = half_w - r;
    let by = half_h - r;

    for y in 0..height {
        let py = (y as f32 + 0.5 - half_h).abs();
        let row = (y * width) as usize;
        for x in 0..width {
            let px = (x as f32 + 0.5 - half_w).abs();
            let qx = (px - bx).max(0.0);
            let qy = (py - by).max(0.0);
            let outside = (qx * qx + qy * qy).sqrt();
            let inside = (px - bx).max(py - by).min(0.0);
            let dist = outside + inside - r; // < 0 inside, > 0 outside

            let coverage = (0.5 - dist).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                pixels[row + x as usize] = 0;
                continue;
            }
            // Subtle 1px inner border
            let border_cov = if dist > -1.3 {
                ((dist + 1.3) / 1.3).clamp(0.0, 1.0) * coverage
            } else {
                0.0
            };
            let bg_a = BG_A * coverage;
            let bd_a = BORDER_A * border_cov;
            // Porter-Duff over: border over bg
            let out_a = bd_a + bg_a * (1.0 - bd_a);
            if out_a <= 0.001 {
                pixels[row + x as usize] = 0;
            } else {
                let out_r = (BORDER_R * bd_a + BG_R * bg_a * (1.0 - bd_a)) / out_a;
                let out_g = (BORDER_G * bd_a + BG_G * bg_a * (1.0 - bd_a)) / out_a;
                let out_b = (BORDER_B * bd_a + BG_B * bg_a * (1.0 - bd_a)) / out_a;
                pixels[row + x as usize] = premul(out_r, out_g, out_b, out_a);
            }
        }
    }
}

fn composite_text_mask(dst: &mut [u32], mask: &[u32], tr: u8, tg: u8, tb: u8) {
    let tr = tr as f32;
    let tg = tg as f32;
    let tb = tb as f32;
    for (d, &m) in dst.iter_mut().zip(mask.iter()) {
        let mr = ((m >> 16) & 0xFF) as u8;
        let mg = ((m >> 8) & 0xFF) as u8;
        let mb = (m & 0xFF) as u8;
        let cov = mr.max(mg).max(mb);
        if cov == 0 {
            continue;
        }
        let sa = cov as f32 / 255.0;
        let inv = 1.0 - sa;
        let da = ((*d >> 24) & 0xFF) as f32;
        let dr = ((*d >> 16) & 0xFF) as f32;
        let dg = ((*d >> 8) & 0xFF) as f32;
        let db = (*d & 0xFF) as f32;

        let oa = (sa * 255.0 + da * inv).round().clamp(0.0, 255.0) as u32;
        let or = (tr * sa + dr * inv).round().clamp(0.0, 255.0) as u32;
        let og = (tg * sa + dg * inv).round().clamp(0.0, 255.0) as u32;
        let ob = (tb * sa + db * inv).round().clamp(0.0, 255.0) as u32;
        *d = (oa << 24) | (or << 16) | (og << 8) | ob;
    }
}
