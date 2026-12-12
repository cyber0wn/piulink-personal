use super::{
    animations_enabled, blend_over, channels, premul_bgra, rgb, sdf_rounded_box, Color, Colors,
    FrameClock, Spring, WHITE,
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::*,
    System::{DataExchange::GetClipboardSequenceNumber, LibraryLoader::GetModuleHandleW},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            EnableWindow, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
        },
        WindowsAndMessaging::*,
    },
};

const POPOVER_TIMER: usize = 0x8b01;
const MODAL_TIMER: usize = 0x8b02;

fn modal_prop_name() -> &'static [u16] {
    use std::sync::OnceLock;
    static PROP: OnceLock<Vec<u16>> = OnceLock::new();
    PROP.get_or_init(|| "PiuLinkModalEntranceProp\0".encode_utf16().collect())
}

struct ModalEntrance {
    orig_proc: WNDPROC,
    progress: Spring,
    target_y: i32,
    offset_px: i32,
    started: bool,
    clock: FrameClock,
}

/// Installs a smooth 120Hz glide+fade entrance (`y +10px -> 0`, `alpha 0 -> 255`) on a modal
/// window when it becomes visible (`WM_SHOWWINDOW`), automatically removing `WS_EX_LAYERED`
/// once settled so ClearType text remains 100% razor-sharp. Hidden unit-test windows never trigger.
pub unsafe fn animate_modal_entrance(hwnd: HWND) {
    if hwnd.is_null() || !animations_enabled() {
        return;
    }
    let prop = modal_prop_name();
    if !GetPropW(hwnd, prop.as_ptr()).is_null() {
        return;
    }
    let orig_raw = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
    if orig_raw == 0 {
        return;
    }
    let orig_proc: WNDPROC = std::mem::transmute(orig_raw);
    let state = Box::new(RefCell::new(ModalEntrance {
        orig_proc,
        progress: Spring::new(0.0),
        target_y: 0,
        offset_px: 10,
        started: false,
        clock: FrameClock::new(),
    }));
    let ptr = Box::into_raw(state);
    if SetPropW(hwnd, prop.as_ptr(), ptr.cast()) == 0 {
        drop(Box::from_raw(ptr));
        return;
    }
    SetWindowLongPtrW(
        hwnd,
        GWLP_WNDPROC,
        modal_entrance_proc as *const () as usize as isize,
    );
}

unsafe fn finish_modal_entrance(hwnd: HWND, cell: *const RefCell<ModalEntrance>) {
    KillTimer(hwnd, MODAL_TIMER);
    let mut orig_proc = None;
    if let Ok(state) = (*cell).try_borrow() {
        orig_proc = state.orig_proc;
        if state.started {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr) != 0 {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    wr.left,
                    state.target_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
            RedrawWindow(
                hwnd,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
            );
        }
    }
    if let Some(orig) = orig_proc {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig as usize as isize);
    }
    RemovePropW(hwnd, modal_prop_name().as_ptr());
    drop(Box::from_raw(cell.cast_mut()));
}

unsafe extern "system" fn modal_entrance_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let cell = GetPropW(hwnd, modal_prop_name().as_ptr()) as *const RefCell<ModalEntrance>;
    if cell.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig_proc = (*cell).try_borrow().ok().and_then(|s| s.orig_proc);
    match message {
        WM_SHOWWINDOW if wparam != 0 => {
            let mut activate = false;
            if let Ok(mut state) = (*cell).try_borrow_mut() {
                if !state.started {
                    let mut wr = RECT::default();
                    if GetWindowRect(hwnd, &mut wr) != 0 {
                        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                        state.target_y = wr.top;
                        state.offset_px = 10 * dpi / 96;
                        state.progress.snap(0.0);
                        state.progress.set_target(1.0);
                        state.clock.reset();
                        state.started = true;
                        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED as isize));
                        SetLayeredWindowAttributes(hwnd, 0, 12, LWA_ALPHA);
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            wr.left,
                            state.target_y + state.offset_px,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        activate = true;
                    }
                }
            }
            let res = CallWindowProcW(orig_proc, hwnd, message, wparam, lparam);
            if activate {
                SetTimer(hwnd, MODAL_TIMER, 8, None);
            }
            return res;
        }
        WM_TIMER if wparam == MODAL_TIMER => {
            let mut done = true;
            let mut alpha = 255u8;
            let mut next_y = 0;
            if let Ok(mut state) = (*cell).try_borrow_mut() {
                let dt = state.clock.dt();
                let moving = state.progress.step(dt, 440.0, 32.0);
                let p = state.progress.pos.clamp(0.0, 1.0);
                alpha = (p * 255.0 + 0.5).clamp(16.0, 255.0) as u8;
                next_y = state.target_y + ((1.0 - p) * state.offset_px as f32).round() as i32;
                done = !moving || p >= 0.992;
            }
            if done {
                finish_modal_entrance(hwnd, cell);
            } else {
                let mut wr = RECT::default();
                if GetWindowRect(hwnd, &mut wr) != 0 {
                    SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        wr.left,
                        next_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            return 0;
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, MODAL_TIMER);
            if let Some(orig) = orig_proc {
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig as usize as isize);
            }
            RemovePropW(hwnd, modal_prop_name().as_ptr());
            drop(Box::from_raw(cell.cast_mut()));
            return CallWindowProcW(orig_proc, hwnd, message, wparam, lparam);
        }
        _ => {}
    }
    CallWindowProcW(orig_proc, hwnd, message, wparam, lparam)
}

// ============================================================================
// Layered Premultiplied ARGB Helpers (`UpdateLayeredWindow`)
// ============================================================================

unsafe fn present_layered_argb(hwnd: HWND, screen_x: i32, screen_y: i32, w: i32, h: i32, pixels: &[u32]) {
    if w <= 0 || h <= 0 || pixels.len() < (w * h) as usize {
        return;
    }
    let screen_dc = GetDC(null_mut());
    if screen_dc.is_null() {
        return;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    if !mem_dc.is_null() {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let dib = CreateDIBSection(mem_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !dib.is_null() && !bits.is_null() {
            let old = SelectObject(mem_dc, dib);
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), (w * h) as usize);
            let dst_pt = POINT {
                x: screen_x,
                y: screen_y,
            };
            let size = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &dst_pt,
                &size,
                mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
            DeleteObject(dib);
        }
        DeleteDC(mem_dc);
    }
    ReleaseDC(null_mut(), screen_dc);
}

fn draw_layered_box(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    rect: (f32, f32, f32, f32),
    radius: f32,
    fill: Color,
    outline: Option<Color>,
    opacity: f32,
    shadow_px: f32,
) {
    let (rx, ry, rw, rh) = rect;
    if rw <= 1.0 || rh <= 1.0 || opacity <= 0.001 {
        return;
    }
    let half_w = rw * 0.5;
    let half_h = rh * 0.5;
    let r = radius.min(half_w).min(half_h).max(0.0);
    let (fr, fg, fb) = {
        let (r8, g8, b8) = channels(fill);
        (r8 as f32, g8 as f32, b8 as f32)
    };
    let border_rgb = outline.map(|bc| {
        let (br, bg, bb) = channels(bc);
        (br as f32, bg as f32, bb as f32)
    });
    let dark_sheen = outline.is_some() && (fr * 0.299 + fg * 0.587 + fb * 0.114) < 95.0;

    let min_x = ((rx - shadow_px - 2.0).floor() as i32).max(0);
    let max_x = ((rx + rw + shadow_px + 2.0).ceil() as i32).min(buf_w);
    let min_y = ((ry - shadow_px - 2.0).floor() as i32).max(0);
    let max_y = ((ry + rh + shadow_px + 6.0).ceil() as i32).min(buf_h);

    for py in min_y..max_y {
        let row = (py * buf_w) as usize;
        let local_y = py as f32 + 0.5 - ry;
        for px in min_x..max_x {
            let local_x = px as f32 + 0.5 - rx;
            if shadow_px > 0.5 {
                let d_sh = sdf_rounded_box(local_x, local_y - shadow_px * 0.22, half_w, half_h, r);
                if d_sh > -1.0 && d_sh < shadow_px {
                    let t = (1.0 - (d_sh.max(0.0) / shadow_px)).clamp(0.0, 1.0);
                    let sh_a = t * t * t * 0.42 * opacity;
                    if sh_a > 0.002 {
                        let sh_px = premul_bgra(0.0, 0.0, 0.0, sh_a);
                        buf[row + px as usize] = blend_over(buf[row + px as usize], sh_px);
                    }
                }
            }
            let d = sdf_rounded_box(local_x, local_y, half_w, half_h, r);
            let outer_a = ((0.5 - d).clamp(0.0, 1.0)) * opacity;
            if outer_a <= 0.002 {
                continue;
            }
            let sheen = if dark_sheen && (local_y - 1.5).abs() < 0.8 {
                12.0
            } else {
                0.0
            };
            let (cr, cg, cb) = (fr + sheen, fg + sheen, fb + sheen);
            let src = if let Some((br, bg, bb)) = border_rgb {
                let inner_a = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                premul_bgra(
                    br + (cr - br) * inner_a,
                    bg + (cg - bg) * inner_a,
                    bb + (cb - bb) * inner_a,
                    outer_a,
                )
            } else {
                premul_bgra(cr, cg, cb, outer_a)
            };
            buf[row + px as usize] = blend_over(buf[row + px as usize], src);
        }
    }
}

fn draw_layered_line(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    (x0, y0): (f32, f32),
    (x1, y1): (f32, f32),
    thickness: f32,
    color: Color,
    opacity: f32,
) {
    let pad = thickness * 0.5 + 2.0;
    let min_x = ((x0.min(x1) - pad).floor() as i32).max(0);
    let max_x = ((x0.max(x1) + pad).ceil() as i32).min(buf_w);
    let min_y = ((y0.min(y1) - pad).floor() as i32).max(0);
    let max_y = ((y0.max(y1) + pad).ceil() as i32).min(buf_h);
    let (r8, g8, b8) = channels(color);
    let (fr, fg, fb) = (r8 as f32, g8 as f32, b8 as f32);
    let vx = x1 - x0;
    let vy = y1 - y0;
    let len_sq = (vx * vx + vy * vy).max(0.0001);
    let half_t = (thickness * 0.5).max(0.5);

    for py in min_y..max_y {
        let row = (py * buf_w) as usize;
        let py_c = py as f32 + 0.5;
        for px in min_x..max_x {
            let px_c = px as f32 + 0.5;
            let t = (((px_c - x0) * vx + (py_c - y0) * vy) / len_sq).clamp(0.0, 1.0);
            let dx = px_c - (x0 + vx * t);
            let dy = py_c - (y0 + vy * t);
            let d = (dx * dx + dy * dy).sqrt() - half_t;
            let a = ((0.5 - d).clamp(0.0, 1.0)) * opacity;
            if a > 0.002 {
                buf[row + px as usize] =
                    blend_over(buf[row + px as usize], premul_bgra(fr, fg, fb, a));
            }
        }
    }
}

/// Renders crisp GDI ClearType/antialiased text onto a black coverage DIB and composites
/// its luminance coverage onto a 32-bit premultiplied ARGB buffer (`UpdateLayeredWindow`-safe).
unsafe fn draw_layered_text(
    buf: &mut [u32],
    buf_w: i32,
    buf_h: i32,
    rect: RECT,
    text: &str,
    font: HFONT,
    color: Color,
    opacity: f32,
    align: u32,
) {
    let tw = rect.right - rect.left;
    let th = rect.bottom - rect.top;
    if tw <= 0 || th <= 0 || text.is_empty() || opacity <= 0.01 {
        return;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: tw,
            biHeight: -th,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = null_mut();
    let dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old_bmp = SelectObject(dc, dib);
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, WHITE);
        let mut local = RECT {
            left: 0,
            top: 0,
            right: tw,
            bottom: th,
        };
        let wide_str: Vec<u16> = text.encode_utf16().chain([0]).collect();
        DrawTextW(
            dc,
            wide_str.as_ptr(),
            -1,
            &mut local,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        GdiFlush();
        let mask = std::slice::from_raw_parts(bits.cast::<u32>(), (tw * th) as usize);
        let (r8, g8, b8) = channels(color);
        let (fr, fg, fb) = (r8 as f32, g8 as f32, b8 as f32);
        for ly in 0..th {
            let gy = rect.top + ly;
            if gy < 0 || gy >= buf_h {
                continue;
            }
            let dst_row = (gy * buf_w) as usize;
            let src_row = (ly * tw) as usize;
            for lx in 0..tw {
                let gx = rect.left + lx;
                if gx < 0 || gx >= buf_w {
                    continue;
                }
                let px = mask[src_row + lx as usize];
                let cov = (((px >> 16) & 0xff) + ((px >> 8) & 0xff) + (px & 0xff)) as f32
                    / (3.0 * 255.0);
                if cov > 0.01 {
                    let src = premul_bgra(fr, fg, fb, (cov * opacity).clamp(0.0, 1.0));
                    buf[dst_row + gx as usize] = blend_over(buf[dst_row + gx as usize], src);
                }
            }
        }
        SelectObject(dc, old_font);
        SelectObject(dc, old_bmp);
        DeleteObject(dib);
    }
    DeleteDC(dc);
}

// ============================================================================
// 1. 120Hz Spring Frosted Popover Menu (`UpdateLayeredWindow`)
// ============================================================================

struct PopoverMenu {
    items: Vec<String>,
    active: Option<usize>,
    hovered: Option<usize>,
    chosen: Option<usize>,
    closed: bool,
    scroll: usize,
    visible_rows: usize,
    colors: Colors,
    dpi: i32,
    screen_x: i32,
    screen_y: i32,
    win_w: i32,
    win_h: i32,
    shadow: i32,
    row_h: i32,
    pad_y: i32,
    open_upward: bool,
    entrance: Spring,
    hover_y: Spring,
    hover_alpha: Spring,
    clock: FrameClock,
    font_body: HFONT,
    font_bold: HFONT,
    buffer: Vec<u32>,
}

impl PopoverMenu {
    unsafe fn render(&mut self, hwnd: HWND) {
        self.buffer.fill(0);
        let p = self.entrance.pos.clamp(0.0, 1.15);
        let opacity = p.clamp(0.0, 1.0);
        let scale = 0.94 + 0.06 * p;
        let y_shift = if self.open_upward {
            6.0 * (1.0 - p)
        } else {
            -6.0 * (1.0 - p)
        } * (self.dpi as f32 / 96.0);

        let base_w = (self.win_w - self.shadow * 2) as f32;
        let base_h = (self.win_h - self.shadow * 2) as f32;
        let cw = base_w * scale;
        let ch = base_h * scale;
        let cx = self.shadow as f32 + (base_w - cw) * 0.5;
        let cy = self.shadow as f32 + (base_h - ch) * 0.5 + y_shift;
        let s = self.dpi as f32 / 96.0;

        let card_fill = if self.colors.dark {
            rgb(34, 36, 41) // #222429 Frosted Graphite
        } else {
            WHITE
        };
        let card_rim = if self.colors.dark {
            rgb(60, 63, 72)
        } else {
            self.colors.border
        };
        draw_layered_box(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            (cx, cy, cw, ch),
            14.0 * s,
            card_fill,
            Some(card_rim),
            opacity,
            self.shadow as f32,
        );

        let ha = self.hover_alpha.pos.clamp(0.0, 1.0) * opacity;
        if ha > 0.01 {
            let hy = cy + self.pad_y as f32 * scale + self.hover_y.pos * scale;
            let pad_x = 6.0 * s * scale;
            draw_layered_box(
                &mut self.buffer,
                self.win_w,
                self.win_h,
                (
                    cx + pad_x,
                    hy,
                    cw - pad_x * 2.0,
                    (self.row_h as f32 - 2.0 * s) * scale,
                ),
                9.0 * s,
                self.colors.selected,
                None,
                ha,
                0.0,
            );
        }

        for vis in 0..self.visible_rows {
            let idx = self.scroll + vis;
            let Some(label) = self.items.get(idx) else {
                break;
            };
            let ry = (cy + (self.pad_y + vis as i32 * self.row_h) as f32 * scale).round() as i32;
            let rh = (self.row_h as f32 * scale).round() as i32;
            let is_active = self.active == Some(idx);
            let is_hover = self.hovered == Some(idx);

            if is_active {
                let ckx = cx + 17.0 * s * scale;
                let cky = ry as f32 + rh as f32 * 0.52;
                draw_layered_line(
                    &mut self.buffer,
                    self.win_w,
                    self.win_h,
                    (ckx - 4.0 * s, cky - 0.2 * s),
                    (ckx - 1.0 * s, cky + 3.0 * s),
                    1.8 * s,
                    self.colors.online,
                    opacity,
                );
                draw_layered_line(
                    &mut self.buffer,
                    self.win_w,
                    self.win_h,
                    (ckx - 1.0 * s, cky + 3.0 * s),
                    (ckx + 4.8 * s, cky - 3.6 * s),
                    1.8 * s,
                    self.colors.online,
                    opacity,
                );
            }

            let text_rect = RECT {
                left: (cx + 31.0 * s * scale).round() as i32,
                top: ry,
                right: (cx + cw - 12.0 * s * scale).round() as i32,
                bottom: ry + rh,
            };
            let ink = if is_hover || is_active {
                self.colors.ink
            } else if self.colors.dark {
                rgb(218, 220, 226)
            } else {
                self.colors.ink
            };
            draw_layered_text(
                &mut self.buffer,
                self.win_w,
                self.win_h,
                text_rect,
                label,
                if is_active {
                    self.font_bold
                } else {
                    self.font_body
                },
                ink,
                opacity,
                DT_LEFT,
            );
        }

        // Scrollbar thumb when scrollable
        if self.items.len() > self.visible_rows {
            let track_h = (self.visible_rows as i32 * self.row_h) as f32 * scale;
            let thumb_h = (track_h * (self.visible_rows as f32 / self.items.len() as f32))
                .max(18.0 * s);
            let max_scroll = (self.items.len() - self.visible_rows).max(1) as f32;
            let thumb_y = cy
                + self.pad_y as f32 * scale
                + (track_h - thumb_h) * (self.scroll as f32 / max_scroll);
            draw_layered_box(
                &mut self.buffer,
                self.win_w,
                self.win_h,
                (cx + cw - 6.0 * s, thumb_y, 3.0 * s, thumb_h),
                2.0 * s,
                self.colors.muted,
                None,
                opacity * 0.65,
                0.0,
            );
        }

        present_layered_argb(hwnd, self.screen_x, self.screen_y, self.win_w, self.win_h, &self.buffer);
    }

    fn row_at(&self, pt_x: i32, pt_y: i32) -> Option<usize> {
        let left = self.shadow;
        let right = self.win_w - self.shadow;
        let top = self.shadow + self.pad_y;
        let bottom = top + self.visible_rows as i32 * self.row_h;
        if pt_x < left || pt_x >= right || pt_y < top || pt_y >= bottom {
            return None;
        }
        let vis = ((pt_y - top) / self.row_h) as usize;
        let idx = self.scroll + vis;
        (idx < self.items.len()).then_some(idx)
    }

    fn set_hover(&mut self, idx: Option<usize>) {
        self.hovered = idx;
        if let Some(i) = idx {
            if i >= self.scroll && i < self.scroll + self.visible_rows {
                let target_y = ((i - self.scroll) as i32 * self.row_h) as f32;
                if self.hover_alpha.pos < 0.05 {
                    self.hover_y.snap(target_y);
                } else {
                    self.hover_y.set_target(target_y);
                }
                self.hover_alpha.set_target(1.0);
                return;
            }
        }
        self.hover_alpha.set_target(0.0);
    }
}

fn fit_popover_width(anchor_x: i32, left: i32, right: i32, preferred: i32, inset: i32) -> (i32, i32) {
    let available = (right - left).max(1);
    let margin = inset.min((available - 1) / 2);
    let width = preferred.min(available - margin * 2);
    (anchor_x.clamp(left + margin, right - margin - width), width)
}

#[cfg(test)]
mod tests {
    use super::fit_popover_width;

    #[test]
    fn popover_fits_narrow_and_secondary_monitor_work_areas() {
        assert_eq!(fit_popover_width(60, 0, 720, 850, 16), (16, 688));
        assert_eq!(fit_popover_width(-90, -1920, 0, 330, 4), (-334, 330));
    }
}

pub unsafe fn open_popover_menu(
    owner: HWND,
    anchor_screen: RECT,
    items: &[String],
    active_index: Option<usize>,
    dark: bool,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let monitor = MonitorFromRect(&anchor_screen, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut mi) == 0 || mi.rcWork.right <= mi.rcWork.left || mi.rcWork.bottom <= mi.rcWork.top {
        return None;
    }
    let work = mi.rcWork;
    let class_name = crate::window::wide("PiuLinkFrostedPopover");
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(popover_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    let _ = RegisterClassW(&class);

    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let px = |v: i32| v * dpi / 96;
    let colors = Colors::load(dark);
    let face = crate::window::wide("Microsoft YaHei UI");
    let make_font = |size: i32, weight: i32| {
        CreateFontW(
            -(size * dpi / 96),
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
            face.as_ptr(),
        )
    };
    let font_body = make_font(14, FW_NORMAL as i32);
    let font_bold = make_font(14, FW_SEMIBOLD as i32);

    // Measure item widths for crisp popover sizing
    let meas_dc = CreateCompatibleDC(null_mut());
    let mut max_text_w = px(96);
    if !meas_dc.is_null() {
        let old = SelectObject(meas_dc, font_bold);
        for item in items {
            let mut r = RECT::default();
            let w_str: Vec<u16> = item.encode_utf16().chain([0]).collect();
            DrawTextW(meas_dc, w_str.as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            max_text_w = max_text_w.max(r.right - r.left);
        }
        SelectObject(meas_dc, old);
        DeleteDC(meas_dc);
    }

    let shadow = px(18);
    let row_h = px(34);
    let pad_y = px(6);
    let available_height = (work.bottom - anchor_screen.bottom).max(anchor_screen.top - work.top);
    let rows_that_fit = ((available_height - px(4) - 2 * pad_y) / row_h).max(1) as usize;
    let visible_rows = items.len().min(8).min(rows_that_fit);
    let anchor_w = (anchor_screen.right - anchor_screen.left).max(px(120));
    let preferred_width = anchor_w.max(max_text_w + px(54)).min(px(380));
    let (card_x, card_w) = fit_popover_width(anchor_screen.left, work.left, work.right, preferred_width, px(4));
    let card_h = pad_y * 2 + visible_rows as i32 * row_h;
    let win_w = card_w + shadow * 2;
    let win_h = card_h + shadow * 2;

    let open_upward = anchor_screen.bottom + px(4) + card_h > work.bottom
        && anchor_screen.top - px(4) - card_h >= work.top;
    let card_y = if open_upward {
        anchor_screen.top - px(4) - card_h
    } else {
        anchor_screen.bottom + px(4)
    };
    let screen_x = card_x - shadow;
    let screen_y = card_y.clamp(work.top, (work.bottom - card_h).max(work.top)) - shadow;

    let initial_scroll = active_index
        .map(|idx| idx.saturating_sub(visible_rows / 2))
        .unwrap_or(0)
        .min(items.len().saturating_sub(visible_rows));
    let initial_hover_y = active_index
        .filter(|&i| i >= initial_scroll && i < initial_scroll + visible_rows)
        .map(|i| ((i - initial_scroll) as i32 * row_h) as f32)
        .unwrap_or(0.0);

    let mut entrance = Spring::new(if animations_enabled() { 0.0 } else { 1.0 });
    entrance.set_target(1.0);

    let state = Box::new(RefCell::new(PopoverMenu {
        items: items.to_vec(),
        active: active_index,
        hovered: active_index,
        chosen: None,
        closed: false,
        scroll: initial_scroll,
        visible_rows,
        colors,
        dpi,
        screen_x,
        screen_y,
        win_w,
        win_h,
        shadow,
        row_h,
        pad_y,
        open_upward,
        entrance,
        hover_y: Spring::new(initial_hover_y),
        hover_alpha: Spring::new(if active_index.is_some() { 1.0 } else { 0.0 }),
        clock: FrameClock::new(),
        font_body,
        font_bold,
        buffer: vec![0u32; (win_w * win_h) as usize],
    }));

    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        crate::window::wide("").as_ptr(),
        WS_POPUP,
        screen_x,
        screen_y,
        win_w,
        win_h,
        owner,
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        DeleteObject(font_body);
        DeleteObject(font_bold);
        return None;
    }

    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        (&*state as *const RefCell<PopoverMenu>) as isize,
    );
    state.borrow_mut().render(hwnd);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetTimer(hwnd, POPOVER_TIMER, 8, None);

    let mut msg = MSG::default();
    while !state.borrow().closed && IsWindow(hwnd) != 0 {
        let ret = GetMessageW(&mut msg, null_mut(), 0, 0);
        if ret <= 0 {
            if ret == 0 {
                PostQuitMessage(msg.wParam as i32);
            }
            break;
        }
        if matches!(
            msg.message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN
        ) && msg.hwnd != hwnd
        {
            state.borrow_mut().closed = true;
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    KillTimer(hwnd, POPOVER_TIMER);
    if IsWindow(hwnd) != 0 {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        DestroyWindow(hwnd);
    }
    DeleteObject(font_body);
    DeleteObject(font_bold);
    let chosen = state.borrow().chosen;
    chosen
}

unsafe extern "system" fn popover_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopoverMenu>;
    let Some(cell) = ptr.as_ref() else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    match message {
        WM_ACTIVATE if (wparam & 0xffff) == WA_INACTIVE as usize => {
            if let Ok(mut menu) = cell.try_borrow_mut() {
                menu.closed = true;
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = (lparam as i16) as i32;
            let y = ((lparam >> 16) as i16) as i32;
            if let Ok(mut menu) = cell.try_borrow_mut() {
                let row = menu.row_at(x, y);
                if row != menu.hovered {
                    menu.set_hover(row);
                    menu.clock.reset();
                    SetTimer(hwnd, POPOVER_TIMER, 8, None);
                }
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32;
            if let Ok(mut menu) = cell.try_borrow_mut() {
                if menu.items.len() > menu.visible_rows {
                    let max_scroll = menu.items.len() - menu.visible_rows;
                    if delta < 0 {
                        menu.scroll = (menu.scroll + 1).min(max_scroll);
                    } else if delta > 0 {
                        menu.scroll = menu.scroll.saturating_sub(1);
                    }
                    menu.render(hwnd);
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let x = (lparam as i16) as i32;
            let y = ((lparam >> 16) as i16) as i32;
            if let Ok(mut menu) = cell.try_borrow_mut() {
                if let Some(idx) = menu.row_at(x, y) {
                    if message == WM_LBUTTONDOWN || menu.entrance.pos > 0.6 {
                        menu.chosen = Some(idx);
                        menu.closed = true;
                    }
                } else if message == WM_LBUTTONDOWN {
                    menu.closed = true;
                }
            }
            return 0;
        }
        WM_KEYDOWN => {
            if let Ok(mut menu) = cell.try_borrow_mut() {
                match wparam as u16 {
                    VK_ESCAPE => menu.closed = true,
                    VK_RETURN | VK_SPACE => {
                        menu.chosen = menu.hovered.or(menu.active);
                        menu.closed = true;
                    }
                    VK_UP => {
                        let next = menu
                            .hovered
                            .or(menu.active)
                            .unwrap_or(0)
                            .saturating_sub(1);
                        if next < menu.scroll {
                            menu.scroll = next;
                        }
                        menu.set_hover(Some(next));
                        menu.clock.reset();
                        SetTimer(hwnd, POPOVER_TIMER, 8, None);
                    }
                    VK_DOWN => {
                        let max_idx = menu.items.len().saturating_sub(1);
                        let next = (menu.hovered.or(menu.active).unwrap_or(0) + 1).min(max_idx);
                        if next >= menu.scroll + menu.visible_rows {
                            menu.scroll = next + 1 - menu.visible_rows;
                        }
                        menu.set_hover(Some(next));
                        menu.clock.reset();
                        SetTimer(hwnd, POPOVER_TIMER, 8, None);
                    }
                    _ => {}
                }
            }
            return 0;
        }
        WM_TIMER if wparam == POPOVER_TIMER => {
            let mut keep = false;
            if let Ok(mut menu) = cell.try_borrow_mut() {
                let dt = menu.clock.dt();
                let e_mov = menu.entrance.step(dt, 460.0, 30.0);
                let y_mov = menu.hover_y.step(dt, 520.0, 34.0);
                let a_mov = menu.hover_alpha.step(dt, 460.0, 30.0);
                keep = e_mov || y_mov || a_mov;
                menu.render(hwnd);
            }
            if !keep {
                KillTimer(hwnd, POPOVER_TIMER);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

// ============================================================================
// 2. 120Hz Fluid Frosted QR Sheet (`show_qr_sheet`)
// ============================================================================

struct QrSheet {
    pc_name: String,
    link: String,
    qr: qrcode::QrCode,
    copied: bool,
    hovered_btn: u8, // 0=none, 1=copy, 2=close
    closed: bool,
    colors: Colors,
    dpi: i32,
    screen_x: i32,
    screen_y: i32,
    win_w: i32,
    win_h: i32,
    shadow: i32,
    entrance: Spring,
    clock: FrameClock,
    scrim: HWND,
    font_title: HFONT,
    font_body: HFONT,
    font_bold: HFONT,
    buffer: Vec<u32>,
}

impl QrSheet {
    fn button_rects(&self) -> (RECT, RECT) {
        let s = |v: i32| v * self.dpi / 96;
        let card_left = self.shadow;
        let card_top = self.shadow;
        let card_w = self.win_w - self.shadow * 2;
        let btn_y = card_top + s(394);
        let copy_w = s(172);
        let close_w = s(96);
        let gap = s(10);
        let start_x = card_left + (card_w - (copy_w + gap + close_w)) / 2;
        (
            RECT {
                left: start_x,
                top: btn_y,
                right: start_x + copy_w,
                bottom: btn_y + s(38),
            },
            RECT {
                left: start_x + copy_w + gap,
                top: btn_y,
                right: start_x + copy_w + gap + close_w,
                bottom: btn_y + s(38),
            },
        )
    }

    unsafe fn render(&mut self, hwnd: HWND) {
        self.buffer.fill(0);
        let p = self.entrance.pos.clamp(0.0, 1.08);
        let opacity = p.clamp(0.0, 1.0);
        let scale = 0.93 + 0.07 * p;
        let s = self.dpi as f32 / 96.0;
        let y_shift = 12.0 * (1.0 - p) * s;

        if !self.scrim.is_null() {
            let scrim_alpha = (opacity * 128.0) as u8;
            SetLayeredWindowAttributes(self.scrim, 0, scrim_alpha, LWA_ALPHA);
        }

        let base_w = (self.win_w - self.shadow * 2) as f32;
        let base_h = (self.win_h - self.shadow * 2) as f32;
        let cw = base_w * scale;
        let ch = base_h * scale;
        let cx = self.shadow as f32 + (base_w - cw) * 0.5;
        let cy = self.shadow as f32 + (base_h - ch) * 0.5 + y_shift;

        let card_fill = if self.colors.dark {
            rgb(30, 32, 37)
        } else {
            WHITE
        };
        let card_rim = if self.colors.dark {
            rgb(62, 65, 74)
        } else {
            self.colors.border
        };
        draw_layered_box(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            (cx, cy, cw, ch),
            22.0 * s,
            card_fill,
            Some(card_rim),
            opacity,
            self.shadow as f32,
        );

        // Title & Subtitle
        let title_rect = RECT {
            left: (cx + 24.0 * s).round() as i32,
            top: (cy + 20.0 * s * scale).round() as i32,
            right: (cx + cw - 24.0 * s).round() as i32,
            bottom: (cy + 52.0 * s * scale).round() as i32,
        };
        draw_layered_text(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            title_rect,
            &format!("扫码连接 · {}", self.pc_name),
            self.font_title,
            self.colors.ink,
            opacity,
            DT_CENTER,
        );

        let sub_rect = RECT {
            left: (cx + 20.0 * s).round() as i32,
            top: (cy + 52.0 * s * scale).round() as i32,
            right: (cx + cw - 20.0 * s).round() as i32,
            bottom: (cy + 76.0 * s * scale).round() as i32,
        };
        draw_layered_text(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            sub_rect,
            "使用手机、平板或另一台电脑的 PiuLink 扫码直连",
            self.font_body,
            self.colors.muted,
            opacity,
            DT_CENTER,
        );

        // White QR Plate + Exact 4-module Quiet Zone
        let plate_side = 286.0 * s * scale;
        let plate_x = cx + (cw - plate_side) * 0.5;
        let plate_y = cy + 88.0 * s * scale;
        draw_layered_box(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            (plate_x, plate_y, plate_side, plate_side),
            18.0 * s,
            WHITE,
            Some(self.colors.border),
            opacity,
            0.0,
        );

        let modules = self.qr.width() as i32;
        let total_mods = modules + 8;
        let mod_px = ((plate_side as i32 - (12.0 * s) as i32) / total_mods).max(1);
        let qr_total = mod_px * total_mods;
        let qr_left = (plate_x + (plate_side - qr_total as f32) * 0.5).round() as i32 + mod_px * 4;
        let qr_top = (plate_y + (plate_side - qr_total as f32) * 0.5).round() as i32 + mod_px * 4;
        let dark_px = premul_bgra(16.0, 17.0, 20.0, opacity);

        for my in 0..modules {
            for mx in 0..modules {
                if self.qr[(mx as usize, my as usize)] == qrcode::Color::Dark {
                    let x0 = (qr_left + mx * mod_px).max(0);
                    let y0 = (qr_top + my * mod_px).max(0);
                    let x1 = (x0 + mod_px).min(self.win_w);
                    let y1 = (y0 + mod_px).min(self.win_h);
                    for py in y0..y1 {
                        let row = (py * self.win_w) as usize;
                        for px in x0..x1 {
                            self.buffer[row + px as usize] = dark_px;
                        }
                    }
                }
            }
        }

        // Action Capsules: Copy Invite + Close
        let (copy_r, close_r) = self.button_rects();
        let map_btn = |r: RECT| {
            let bx = cx + ((r.left - self.shadow) as f32) * scale;
            let by = cy + ((r.top - self.shadow) as f32) * scale;
            let bw = (r.right - r.left) as f32 * scale;
            let bh = (r.bottom - r.top) as f32 * scale;
            (bx, by, bw, bh)
        };
        let (c_bx, c_by, c_bw, c_bh) = map_btn(copy_r);
        let (copy_fill, copy_ink, copy_text) = if self.copied {
            (self.colors.online_pill, self.colors.online, "✓ 已复制连接码")
        } else if self.hovered_btn == 1 {
            (super::brighten(self.colors.accent, -10), self.colors.on_accent, "复制本机连接码")
        } else {
            (self.colors.accent, self.colors.on_accent, "复制本机连接码")
        };
        draw_layered_box(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            (c_bx, c_by, c_bw, c_bh),
            c_bh * 0.5,
            copy_fill,
            self.copied.then_some(self.colors.online),
            opacity,
            0.0,
        );
        draw_layered_text(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            RECT {
                left: c_bx.round() as i32,
                top: c_by.round() as i32,
                right: (c_bx + c_bw).round() as i32,
                bottom: (c_by + c_bh).round() as i32,
            },
            copy_text,
            self.font_bold,
            copy_ink,
            opacity,
            DT_CENTER,
        );

        let (x_bx, x_by, x_bw, x_bh) = map_btn(close_r);
        let close_fill = if self.hovered_btn == 2 {
            self.colors.selected
        } else {
            self.colors.rail_light
        };
        draw_layered_box(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            (x_bx, x_by, x_bw, x_bh),
            x_bh * 0.5,
            close_fill,
            Some(self.colors.border),
            opacity,
            0.0,
        );
        draw_layered_text(
            &mut self.buffer,
            self.win_w,
            self.win_h,
            RECT {
                left: x_bx.round() as i32,
                top: x_by.round() as i32,
                right: (x_bx + x_bw).round() as i32,
                bottom: (x_by + x_bh).round() as i32,
            },
            "关闭",
            self.font_body,
            self.colors.ink,
            opacity,
            DT_CENTER,
        );

        present_layered_argb(hwnd, self.screen_x, self.screen_y, self.win_w, self.win_h, &self.buffer);
    }
}

pub unsafe fn show_qr_sheet(owner: HWND, pc_name: &str, invite_link: &str, dark: bool) -> bool {
    let Ok(qr) = qrcode::QrCode::new(invite_link.as_bytes()) else {
        return false;
    };
    let instance = GetModuleHandleW(null());
    let scrim_class = crate::window::wide("PiuLinkQrScrim");
    let sheet_class = crate::window::wide("PiuLinkQrSheet");
    let _ = RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(scrim_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
        lpszClassName: scrim_class.as_ptr(),
        ..Default::default()
    });
    let _ = RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(qr_sheet_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: sheet_class.as_ptr(),
        ..Default::default()
    });

    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let s = |v: i32| v * dpi / 96;
    let mut owner_rect = RECT::default();
    GetWindowRect(owner, &mut owner_rect);

    let scrim = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW,
        scrim_class.as_ptr(),
        crate::window::wide("").as_ptr(),
        WS_POPUP,
        owner_rect.left,
        owner_rect.top,
        (owner_rect.right - owner_rect.left).max(1),
        (owner_rect.bottom - owner_rect.top).max(1),
        owner,
        null_mut(),
        instance,
        null(),
    );
    if !scrim.is_null() {
        SetLayeredWindowAttributes(scrim, 0, 0, LWA_ALPHA);
        ShowWindow(scrim, SW_SHOWNOACTIVATE);
    }

    let shadow = s(22);
    let card_w = s(376);
    let card_h = s(452);
    let win_w = card_w + shadow * 2;
    let win_h = card_h + shadow * 2;
    let screen_x = owner_rect.left + (owner_rect.right - owner_rect.left - win_w) / 2;
    let screen_y = owner_rect.top + (owner_rect.bottom - owner_rect.top - win_h) / 2;

    let face = crate::window::wide("Microsoft YaHei UI");
    let make_font = |sz: i32, wt: i32| {
        CreateFontW(
            -(sz * dpi / 96),
            0,
            0,
            0,
            wt,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    };
    let font_title = make_font(19, FW_BOLD as i32);
    let font_body = make_font(13, FW_NORMAL as i32);
    let font_bold = make_font(14, FW_SEMIBOLD as i32);

    let mut entrance = Spring::new(if animations_enabled() { 0.0 } else { 1.0 });
    entrance.set_target(1.0);

    let state = Box::new(RefCell::new(QrSheet {
        pc_name: pc_name.to_owned(),
        link: invite_link.to_owned(),
        qr,
        copied: false,
        hovered_btn: 0,
        closed: false,
        colors: Colors::load(dark),
        dpi,
        screen_x,
        screen_y,
        win_w,
        win_h,
        shadow,
        entrance,
        clock: FrameClock::new(),
        scrim,
        font_title,
        font_body,
        font_bold,
        buffer: vec![0u32; (win_w * win_h) as usize],
    }));

    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW,
        sheet_class.as_ptr(),
        crate::window::wide("PiuLink · 扫码连接本机").as_ptr(),
        WS_POPUP,
        screen_x,
        screen_y,
        win_w,
        win_h,
        owner,
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        if !scrim.is_null() {
            DestroyWindow(scrim);
        }
        DeleteObject(font_title);
        DeleteObject(font_body);
        DeleteObject(font_bold);
        return false;
    }

    if !scrim.is_null() {
        SetWindowLongPtrW(scrim, GWLP_USERDATA, hwnd as isize);
    }
    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        (&*state as *const RefCell<QrSheet>) as isize,
    );
    EnableWindow(owner, 0);
    state.borrow_mut().render(hwnd);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetTimer(hwnd, POPOVER_TIMER, 8, None);

    let mut msg = MSG::default();
    while !state.borrow().closed && IsWindow(hwnd) != 0 {
        let ret = GetMessageW(&mut msg, null_mut(), 0, 0);
        if ret <= 0 {
            if ret == 0 {
                PostQuitMessage(msg.wParam as i32);
            }
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    KillTimer(hwnd, POPOVER_TIMER);
    EnableWindow(owner, 1);
    if IsWindow(hwnd) != 0 {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        DestroyWindow(hwnd);
    }
    if !scrim.is_null() && IsWindow(scrim) != 0 {
        DestroyWindow(scrim);
    }
    SetForegroundWindow(owner);
    DeleteObject(font_title);
    DeleteObject(font_body);
    DeleteObject(font_bold);
    let copied = state.borrow().copied;
    copied
}

unsafe extern "system" fn scrim_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(message, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
        let sheet = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
        if !sheet.is_null() && IsWindow(sheet) != 0 {
            PostMessageW(sheet, WM_CLOSE, 0, 0);
        }
        return 0;
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn qr_sheet_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<QrSheet>;
    let Some(cell) = ptr.as_ref() else {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    };
    let in_rect = |r: RECT, x: i32, y: i32| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
    match message {
        WM_MOUSEMOVE => {
            let x = (lparam as i16) as i32;
            let y = ((lparam >> 16) as i16) as i32;
            if let Ok(mut sheet) = cell.try_borrow_mut() {
                let (copy_r, close_r) = sheet.button_rects();
                let h = if in_rect(copy_r, x, y) {
                    1
                } else if in_rect(close_r, x, y) {
                    2
                } else {
                    0
                };
                if h != sheet.hovered_btn {
                    sheet.hovered_btn = h;
                    sheet.render(hwnd);
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = (lparam as i16) as i32;
            let y = ((lparam >> 16) as i16) as i32;
            if let Ok(mut sheet) = cell.try_borrow_mut() {
                let (copy_r, close_r) = sheet.button_rects();
                if in_rect(copy_r, x, y) {
                    let seq = GetClipboardSequenceNumber();
                    if crate::clipboard::exchange(hwnd, Some(seq), Some(&sheet.link))
                        .is_some_and(|s| s.applied)
                    {
                        sheet.copied = true;
                        sheet.render(hwnd);
                    }
                } else if in_rect(close_r, x, y)
                    || x < sheet.shadow
                    || x >= sheet.win_w - sheet.shadow
                    || y < sheet.shadow
                    || y >= sheet.win_h - sheet.shadow
                {
                    sheet.closed = true;
                }
            }
            return 0;
        }
        WM_KEYDOWN if wparam as u16 == VK_ESCAPE => {
            if let Ok(mut sheet) = cell.try_borrow_mut() {
                sheet.closed = true;
            }
            return 0;
        }
        WM_CLOSE => {
            if let Ok(mut sheet) = cell.try_borrow_mut() {
                sheet.closed = true;
            }
            return 0;
        }
        WM_TIMER if wparam == POPOVER_TIMER => {
            let mut keep = false;
            if let Ok(mut sheet) = cell.try_borrow_mut() {
                let dt = sheet.clock.dt();
                keep = sheet.entrance.step(dt, 440.0, 30.0);
                sheet.render(hwnd);
            }
            if !keep {
                KillTimer(hwnd, POPOVER_TIMER);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}
