use crate::loading;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HWND, RECT},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_NONE,
            DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_DONOTROUND, DWMWCP_ROUND,
        },
        Gdi::*,
    },
    System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

const TITLE: u32 = rgb(16, 17, 19);
const VIDEO_MATTE: u32 = rgb(11, 12, 14);
const CARD: u32 = rgb(28, 30, 34);
const CARD_ACTIVE: u32 = rgb(42, 44, 50);
const BORDER: u32 = rgb(52, 54, 60);
const ACCENT: u32 = rgb(242, 242, 245);
const ON_ACCENT: u32 = rgb(20, 21, 23);
const EMERALD: u32 = rgb(48, 209, 88);
const EMERALD_PILL: u32 = rgb(27, 45, 34);
const DANGER: u32 = rgb(255, 105, 97);
const DANGER_PILL: u32 = rgb(54, 32, 32);
const DANGER_PRESSED: u32 = rgb(78, 38, 38);
const FG: u32 = rgb(244, 244, 246);
const MUTED: u32 = rgb(158, 159, 167);
const TITLE_HEIGHT: i32 = 44;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
    #[default]
    None,
    Minimize,
    Maximize,
    Close,
    Leave,
    Controls,
}

pub struct Chrome {
    dpi: i32,
    title: HFONT,
    body: HFONT,
    heading: HFONT,
    waiting: loading::Palette,
}

impl Chrome {
    pub unsafe fn new(window: HWND) -> Self {
        let dpi = GetDpiForWindow(window).max(96) as i32;
        let face = wide("Microsoft YaHei UI");
        let font = |size, weight| {
            CreateFontW(
                -scale(dpi, size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                face.as_ptr(),
            )
        };
        Self {
            dpi,
            title: font(14, 650),
            body: font(14, 400),
            heading: font(25, 700),
            waiting: loading::Palette::new(dark_appearance()),
        }
    }

    pub fn viewport(&self, mut area: RECT, fullscreen: bool) -> RECT {
        if !fullscreen {
            area.top = title_height(self.dpi).min(area.bottom);
        }
        area
    }

    pub unsafe fn apply(window: HWND) {
        Self::set_fullscreen(window, false);
        SetWindowPos(
            window,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }

    pub unsafe fn set_fullscreen(window: HWND, fullscreen: bool) {
        let corners = if fullscreen {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_ROUND
        };
        let border = if fullscreen { DWMWA_COLOR_NONE } else { BORDER };
        for (property, value) in [
            (DWMWA_WINDOW_CORNER_PREFERENCE, corners as u32),
            (DWMWA_BORDER_COLOR, border),
            (DWMWA_USE_IMMERSIVE_DARK_MODE, 1),
            (DWMWA_CAPTION_COLOR, TITLE),
            (DWMWA_TEXT_COLOR, FG),
        ] {
            let _ =
                DwmSetWindowAttribute(window, property as u32, (&value as *const u32).cast(), 4);
        }
    }

    pub fn button(
        &self,
        area: RECT,
        (x, y): (i32, i32),
        fullscreen: bool,
        loading: bool,
        show_toolbar: bool,
    ) -> Button {
        if !fullscreen && (0..self.s(TITLE_HEIGHT)).contains(&y) {
            for button in [Button::Close, Button::Maximize, Button::Minimize] {
                if inside(self.title_button(area, button), x, y) {
                    return button;
                }
            }
            if !loading && inside(self.title_controls(area), x, y) {
                return Button::Controls;
            }
        }
        if fullscreen && !loading && show_toolbar {
            let (controls, disconnect) = self.fullscreen_buttons(area);
            if inside(controls, x, y) {
                return Button::Controls;
            }
            if inside(disconnect, x, y) {
                return Button::Close;
            }
        }
        if loading && loading::leave_contains(self.viewport(area, fullscreen), self.dpi, x, y) {
            return Button::Leave;
        }
        Button::None
    }

    pub fn hit(
        &self,
        area: RECT,
        x: i32,
        y: i32,
        fullscreen: bool,
        maximized: bool,
        playing: bool,
    ) -> i32 {
        if fullscreen {
            return HTCLIENT as i32;
        }
        if !maximized {
            let edge = self.s(7);
            let side = if x < edge {
                -1
            } else if x >= area.right - edge {
                1
            } else {
                0
            };
            let level = if y < edge {
                -1
            } else if y >= area.bottom - edge {
                1
            } else {
                0
            };
            match (side, level) {
                (-1, -1) => return HTTOPLEFT as i32,
                (1, -1) => return HTTOPRIGHT as i32,
                (-1, 1) => return HTBOTTOMLEFT as i32,
                (1, 1) => return HTBOTTOMRIGHT as i32,
                (-1, _) => return HTLEFT as i32,
                (1, _) => return HTRIGHT as i32,
                (_, -1) => return HTTOP as i32,
                (_, 1) => return HTBOTTOM as i32,
                _ => {}
            }
        }
        match self.button(area, (x, y), false, !playing, false) {
            Button::Maximize => HTMAXBUTTON as i32,
            Button::None if y < self.s(TITLE_HEIGHT) => HTCAPTION as i32,
            _ => HTCLIENT as i32,
        }
    }

    pub unsafe fn paint_title(
        &self,
        dc: HDC,
        area: RECT,
        hovered: Button,
        pressed: Button,
        maximized: bool,
        playing: bool,
    ) {
        let s = |n| self.s(n);
        let bottom = s(TITLE_HEIGHT);
        fill(dc, RECT { bottom, ..area }, TITLE);
        line(dc, (area.left, bottom - 1), (area.right, bottom - 1), BORDER);
        monitor_colored(dc, rect(s(16), s(12), s(20), s(20)), s(7), ACCENT, ON_ACCENT);
        text(
            dc,
            rect(s(45), 0, s(63), bottom),
            self.title,
            "PiuLink",
            FG,
            DT_LEFT,
        );
        let controls = self.title_controls(area);
        let content_right = if playing {
            controls.left
        } else {
            self.title_button(area, Button::Minimize).left
        };
        if content_right >= s(192) {
            if playing {
                dot(dc, s(115), bottom / 2, s(3).max(2), EMERALD);
                text(
                    dc,
                    rect(s(124), 0, s(68), bottom),
                    self.body,
                    "远程桌面",
                    MUTED,
                    DT_LEFT,
                );
            } else {
                text(
                    dc,
                    rect(s(113), 0, s(68), bottom),
                    self.body,
                    "远程桌面",
                    MUTED,
                    DT_LEFT,
                );
            }
        }
        if playing {
            self.action(dc, controls, "串流控制", hovered == Button::Controls, true, false);
        }
        for button in [Button::Minimize, Button::Maximize, Button::Close] {
            let region = self.title_button(area, button);
            let active = hovered == button;
            let background = match (active, pressed == button, button) {
                (true, true, Button::Close) => DANGER_PRESSED,
                (true, _, Button::Close) => DANGER,
                (true, true, _) => CARD_ACTIVE,
                (true, _, _) => CARD,
                _ => TITLE,
            };
            let icon_color = if active && button == Button::Close {
                ON_ACCENT
            } else {
                FG
            };
            if active {
                let pill = (region.bottom - region.top).max(2);
                rounded(dc, region, pill, background, None);
            }
            let x = (region.left + region.right) / 2;
            let y = (region.top + region.bottom) / 2;
            let e = s(5);
            match button {
                Button::Minimize => line(dc, (x - e, y + e - 1), (x + e + 1, y + e - 1), icon_color),
                Button::Maximize => {
                    if maximized {
                        let offset = s(2);
                        rounded(
                            dc,
                            rect(x - e + offset, y - e - offset, e * 2, e * 2),
                            1,
                            background,
                            Some(icon_color),
                        );
                    }
                    rounded(
                        dc,
                        rect(x - e, y - e, e * 2, e * 2),
                        1,
                        background,
                        Some(icon_color),
                    );
                }
                Button::Close => {
                    line(dc, (x - e, y - e), (x + e + 1, y + e + 1), icon_color);
                    line(dc, (x + e, y - e), (x - e - 1, y + e + 1), icon_color);
                }
                _ => {}
            }
        }
    }

    pub fn fullscreen_hover(&self, area: RECT, (x, y): (i32, i32), shown: bool) -> bool {
        let panel = self.fullscreen_panel(area);
        let bottom = if shown {
            panel.bottom + self.s(4)
        } else {
            self.s(8)
        };
        inside(
            RECT {
                top: 0,
                bottom,
                ..panel
            },
            x,
            y,
        )
    }

    pub unsafe fn paint_fullscreen_controls(&self, dc: HDC, area: RECT, hovered: Button) {
        let panel = self.fullscreen_panel(area);
        let pill = (panel.bottom - panel.top).max(2);
        rounded(dc, panel, pill, CARD, Some(BORDER));
        let (controls, disconnect) = self.fullscreen_buttons(area);
        self.action(
            dc,
            controls,
            "串流控制",
            hovered == Button::Controls,
            true,
            false,
        );
        self.action(
            dc,
            disconnect,
            "断开连接",
            hovered == Button::Close,
            false,
            true,
        );
    }

    unsafe fn action(
        &self,
        dc: HDC,
        area: RECT,
        label: &str,
        focused: bool,
        menu: bool,
        danger: bool,
    ) {
        let (fill_color, ink, outline) = if danger {
            if focused {
                (DANGER, ON_ACCENT, None)
            } else {
                (DANGER_PILL, DANGER, Some(DANGER))
            }
        } else if focused {
            (ACCENT, ON_ACCENT, None)
        } else {
            (CARD_ACTIVE, FG, Some(BORDER))
        };
        let pill = (area.bottom - area.top).max(2);
        rounded(dc, area, pill, fill_color, outline);
        if menu {
            let x = area.right - self.s(13);
            let y = (area.top + area.bottom) / 2;
            let arrow = self.s(3);
            line(dc, (x - arrow, y - 1), (x, y + arrow - 1), ink);
            line(dc, (x, y + arrow - 1), (x + arrow + 1, y - 2), ink);
        }
        let label_area = RECT {
            right: area.right - if menu { self.s(15) } else { 0 },
            ..area
        };
        text(dc, label_area, self.title, label, ink, DT_CENTER);
    }

    fn title_controls(&self, area: RECT) -> RECT {
        let right = self.title_button(area, Button::Minimize).left - self.s(9);
        rect(right - self.s(94), self.s(7), self.s(94), self.s(30))
    }

    pub fn menu_anchor(&self, area: RECT, fullscreen: bool) -> (i32, i32) {
        let control = if fullscreen {
            self.fullscreen_buttons(area).0
        } else {
            self.title_controls(area)
        };
        (control.left, control.bottom + self.s(3))
    }

    pub fn fullscreen_panel(&self, area: RECT) -> RECT {
        let width = self.s(222);
        rect(
            (area.left + area.right - width) / 2,
            self.s(6),
            width,
            self.s(42),
        )
    }

    pub fn performance_panel(&self, area: RECT, toolbar: Option<RECT>) -> Option<RECT> {
        let margin = self.s(12);
        let width = self.s(318).min(area.right - area.left - 2 * margin);
        let height = self.s(96);
        let mut top = area.top;
        if let Some(toolbar) = toolbar {
            if toolbar.left < area.left + margin + width {
                top = top.max(toolbar.bottom);
            }
        }
        top += margin;
        (width >= self.s(240) && top + height + margin <= area.bottom)
            .then(|| rect(area.left + margin, top, width, height))
    }

    pub(crate) fn title_font(&self) -> HFONT {
        self.title
    }

    pub(crate) fn body_font(&self) -> HFONT {
        self.body
    }

    pub(crate) fn scale_px(&self, value: i32) -> i32 {
        self.s(value)
    }

    pub unsafe fn paint_performance(&self, dc: HDC, panel: RECT, lines: &[String; 4]) {
        rounded(dc, panel, self.s(14), CARD, Some(BORDER));
        for (index, row_text) in lines.iter().enumerate() {
            if row_text.is_empty() {
                continue;
            }
            let left = panel.left + self.s(14);
            let row = rect(
                left,
                panel.top + self.s(7 + 20 * index as i32),
                panel.right - left - self.s(12),
                self.s(20),
            );
            let (font, color) = if index == 0 {
                (self.title, EMERALD)
            } else {
                (self.body, FG)
            };
            text(dc, row, font, row_text, color, DT_LEFT);
        }
    }

    pub fn microphone_panel(&self, area: RECT) -> RECT {
        rect(
            area.right - self.s(158),
            area.bottom - self.s(40),
            self.s(146),
            self.s(28),
        )
    }

    pub unsafe fn paint_microphone(&self, dc: HDC, panel: RECT, label: &str) {
        let pill = (panel.bottom - panel.top).max(2);
        rounded(dc, panel, pill, EMERALD_PILL, Some(EMERALD));
        text(dc, panel, self.body, label, EMERALD, DT_CENTER);
    }

    fn fullscreen_buttons(&self, area: RECT) -> (RECT, RECT) {
        let panel = self.fullscreen_panel(area);
        let width = self.s(96);
        let top = panel.top + self.s(6);
        (
            rect(panel.left + self.s(8), top, width, self.s(29)),
            rect(panel.right - self.s(8) - width, top, width, self.s(29)),
        )
    }

    pub unsafe fn paint_wait(
        &self,
        dc: HDC,
        viewport: RECT,
        phase: loading::Phase,
        failure: Option<&str>,
        tick: u8,
        hovered: Button,
    ) {
        loading::paint(
            dc,
            viewport,
            self.dpi,
            self.heading,
            self.body,
            self.title,
            self.waiting,
            phase,
            failure,
            tick,
            hovered == Button::Leave,
        );
    }

    pub unsafe fn paint_video_matte(dc: HDC, viewport: RECT) {
        fill(dc, viewport, VIDEO_MATTE);
    }

    fn title_button(&self, area: RECT, button: Button) -> RECT {
        let step = self.s(38);
        let offset = match button {
            Button::Close => 1,
            Button::Maximize => 2,
            _ => 3,
        };
        rect(
            area.right - self.s(5) - offset * step,
            self.s(7),
            self.s(35),
            self.s(30),
        )
    }

    fn s(&self, logical: i32) -> i32 {
        scale(self.dpi, logical)
    }
}

fn dark_appearance() -> bool {
    match std::env::var("PIULINK_PLAYER_APPEARANCE").as_deref() {
        Ok("dark") => return true,
        Ok("light") => return false,
        _ => {}
    }
    let mut theme = [0u16; 16];
    let mut theme_bytes = std::mem::size_of_val(&theme) as u32;
    let saved = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::core::w!(r"Software\ATIPiu Labs\PiuLink Windows\Appearance"),
            windows_sys::core::w!("Theme"),
            RRF_RT_REG_SZ,
            null_mut(),
            theme.as_mut_ptr().cast(),
            &mut theme_bytes,
        )
    };
    if saved == ERROR_SUCCESS {
        let len = theme.iter().position(|&c| c == 0).unwrap_or(theme.len());
        match String::from_utf16_lossy(&theme[..len]).as_str() {
            "Day" => return false,
            "Night" => return true,
            "System" => {}
            _ => return true,
        }
    } else {
        return true;
    }
    let mut light = 1u32;
    let mut size = std::mem::size_of_val(&light) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            windows_sys::core::w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut size,
        )
    };
    result == ERROR_SUCCESS && light == 0
}

pub(super) unsafe fn animations_enabled() -> bool {
    let mut enabled = 1i32;
    let _ = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        (&mut enabled as *mut i32).cast(),
        0,
    );
    enabled != 0
}

impl Drop for Chrome {
    fn drop(&mut self) {
        unsafe {
            for font in [self.title, self.body, self.heading] {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}

pub unsafe fn work_area(window: HWND, info: &mut MINMAXINFO) {
    let dpi = GetDpiForWindow(window).max(96) as i32;
    info.ptMinTrackSize.x = scale(dpi, 330);
    info.ptMinTrackSize.y = scale(dpi, 370);
    let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
    let mut data = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut data) != 0 {
        info.ptMaxPosition.x = data.rcWork.left - data.rcMonitor.left;
        info.ptMaxPosition.y = data.rcWork.top - data.rcMonitor.top;
        info.ptMaxSize.x = data.rcWork.right - data.rcWork.left;
        info.ptMaxSize.y = data.rcWork.bottom - data.rcWork.top;
    }
}

pub(super) fn title_height(dpi: i32) -> i32 {
    scale(dpi, TITLE_HEIGHT)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
pub(super) const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}
pub(super) fn scale(dpi: i32, value: i32) -> i32 {
    value * dpi / 96
}
pub(super) fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
pub(super) fn inside(rect: RECT, x: i32, y: i32) -> bool {
    (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y)
}

pub(super) unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, &rect, brush);
    DeleteObject(brush);
}

fn premul_pixel(r: f32, g: f32, b: f32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 {
        return 0;
    }
    let pr = ((r.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    let pg = ((g.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    let pb = ((b.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    (a << 24) | (pr.min(a) << 16) | (pg.min(a) << 8) | pb.min(a)
}

unsafe fn alpha_blit(dc: HDC, x: i32, y: i32, w: i32, h: i32, draw: impl FnOnce(&mut [u32])) -> bool {
    if w <= 0 || h <= 0 || GetDeviceCaps(dc, BITSPIXEL as i32) <= 1 {
        return false;
    }
    let mem_dc = CreateCompatibleDC(dc);
    if mem_dc.is_null() {
        return false;
    }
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
    let mut ok = false;
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(mem_dc, dib);
        let slice = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (w * h) as usize);
        draw(slice);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        ok = GdiAlphaBlend(dc, x, y, w, h, mem_dc, 0, 0, w, h, blend) != 0;
        SelectObject(mem_dc, old);
        DeleteObject(dib);
    }
    DeleteDC(mem_dc);
    ok
}

pub(super) unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, color: u32, outline: Option<u32>) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let r = (radius as f32).min(half_w).min(half_h).max(0.0);
    let (fr, fg, fb) = (
        (color & 0xff) as f32,
        ((color >> 8) & 0xff) as f32,
        ((color >> 16) & 0xff) as f32,
    );
    let solid_fill = premul_pixel(fr, fg, fb, 1.0);
    let dark_sheen = outline.is_some() && h >= 22 && (fr * 0.299 + fg * 0.587 + fb * 0.114) < 90.0;
    if alpha_blit(dc, rect.left, rect.top, w, h, |pixels| {
        let bx = half_w - r;
        let by = half_h - r;
        let r_int = r.ceil() as i32 + 2;
        for py in 0..h {
            let row = (py * w) as usize;
            let cy = (py as f32 + 0.5 - half_h).abs();
            let qy = cy - by;
            let interior_y = py >= r_int && py < h - r_int;
            if interior_y && w > 2 * r_int + 4 {
                let mid_start = 2usize;
                let mid_end = (w - 2) as usize;
                pixels[row + mid_start..row + mid_end].fill(solid_fill);
                for px in [0, 1, w - 2, w - 1] {
                    let cx = (px as f32 + 0.5 - half_w).abs();
                    let qx = cx - bx;
                    let d = qx.max(0.0) + qx.max(qy).min(0.0) - r;
                    let outer_a = (0.5 - d).clamp(0.0, 1.0);
                    if outer_a > 0.0 {
                        if let Some(bc) = outline {
                            let inner_a = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                            let (br, bg, bb) = (
                                (bc & 0xff) as f32,
                                ((bc >> 8) & 0xff) as f32,
                                ((bc >> 16) & 0xff) as f32,
                            );
                            pixels[row + px as usize] = premul_pixel(
                                br + (fr - br) * inner_a,
                                bg + (fg - bg) * inner_a,
                                bb + (fb - bb) * inner_a,
                                outer_a,
                            );
                        } else {
                            pixels[row + px as usize] = premul_pixel(fr, fg, fb, outer_a);
                        }
                    }
                }
                continue;
            }
            for px in 0..w {
                let cx = (px as f32 + 0.5 - half_w).abs();
                let qx = cx - bx;
                let out_d = if qx > 0.0 && qy > 0.0 {
                    (qx * qx + qy * qy).sqrt()
                } else {
                    qx.max(0.0) + qy.max(0.0)
                };
                let d = out_d + qx.max(qy).min(0.0) - r;
                let outer_a = (0.5 - d).clamp(0.0, 1.0);
                if outer_a <= 0.0 {
                    continue;
                }
                let sheen = if dark_sheen && py == 1 { 10.0 } else { 0.0 };
                let (cr, cg, cb) = (fr + sheen, fg + sheen, fb + sheen);
                pixels[row + px as usize] = if let Some(bc) = outline {
                    let inner_a = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                    let (br, bg, bb) = (
                        (bc & 0xff) as f32,
                        ((bc >> 8) & 0xff) as f32,
                        ((bc >> 16) & 0xff) as f32,
                    );
                    premul_pixel(
                        br + (cr - br) * inner_a,
                        bg + (cg - bg) * inner_a,
                        bb + (cb - bb) * inner_a,
                        outer_a,
                    )
                } else {
                    premul_pixel(cr, cg, cb, outer_a)
                };
            }
        }
    }) {
        return;
    }
    let brush = CreateSolidBrush(color);
    let pen = outline.map(|color| CreatePen(PS_SOLID, 1, color));
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, pen.unwrap_or_else(|| GetStockObject(NULL_PEN)));
    RoundRect(
        dc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius,
        radius,
    );
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    if let Some(pen) = pen {
        DeleteObject(pen);
    }
    DeleteObject(brush);
}

pub(super) unsafe fn dot(dc: HDC, cx: i32, cy: i32, radius: i32, color: u32) {
    if radius <= 0 {
        return;
    }
    let pad = radius + 2;
    let size = pad * 2;
    let r = radius as f32;
    let (fr, fg, fb) = (
        (color & 0xff) as f32,
        ((color >> 8) & 0xff) as f32,
        ((color >> 16) & 0xff) as f32,
    );
    if alpha_blit(dc, cx - pad, cy - pad, size, size, |pixels| {
        let center = pad as f32;
        for py in 0..size {
            let dy = py as f32 + 0.5 - center;
            for px in 0..size {
                let dx = px as f32 + 0.5 - center;
                let d = (dx * dx + dy * dy).sqrt() - r;
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    pixels[(py * size + px) as usize] = premul_pixel(fr, fg, fb, a);
                }
            }
        }
    }) {
        return;
    }
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    Ellipse(dc, cx - radius, cy - radius, cx + radius, cy + radius);
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(brush);
}

pub(super) unsafe fn monitor_colored(
    dc: HDC,
    tile: RECT,
    corner: i32,
    base: u32,
    glyph: u32,
) {
    rounded(dc, tile, corner, base, None);
    let width = tile.right - tile.left;
    let x = tile.left + width / 2;
    let top = tile.top + width / 4;
    let screen = rect(x - width / 4, top, width / 2, width * 2 / 5);
    rounded(dc, screen, corner / 3, glyph, None);
    let y = screen.bottom + (width / 14).max(1);
    line(dc, (x - width / 9, y), (x + width / 9 + 1, y), glyph);
}

unsafe fn line(dc: HDC, (x, y): (i32, i32), (end_x, end_y): (i32, i32), color: u32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(dc, pen);
    MoveToEx(dc, x, y, null_mut());
    LineTo(dc, end_x, end_y);
    SelectObject(dc, old);
    DeleteObject(pen);
}

pub(super) unsafe fn text(
    dc: HDC,
    mut rect: RECT,
    font: HFONT,
    value: &str,
    color: u32,
    align: u32,
) {
    if font.is_null() || rect.left >= rect.right {
        return;
    }
    let old = SelectObject(dc, font);
    let mode = SetBkMode(dc, TRANSPARENT as i32);
    let previous_color = SetTextColor(dc, color);
    DrawTextW(
        dc,
        wide(value).as_ptr(),
        -1,
        &mut rect,
        align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SetTextColor(dc, previous_color);
    SetBkMode(dc, mode);
    SelectObject(dc, old);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_keeps_window_commands_and_video_separate_at_supported_scales() {
        for dpi in [96, 144, 192] {
            let chrome = Chrome {
                dpi,
                title: null_mut(),
                body: null_mut(),
                heading: null_mut(),
                waiting: loading::Palette::new(false),
            };
            let s = |value| scale(dpi, value);
            let area = rect(0, 0, s(330), s(370));
            let viewport = chrome.viewport(area, false);
            assert_eq!(viewport.top, s(44));
            assert_eq!(chrome.viewport(area, true).top, 0);
            let controls = chrome.title_controls(area);
            assert!(controls.left > s(106));
            assert!(controls.right < chrome.title_button(area, Button::Minimize).left);
            let center = |bounds: RECT| {
                (
                    (bounds.left + bounds.right) / 2,
                    (bounds.top + bounds.bottom) / 2,
                )
            };
            let maximize = center(chrome.title_button(area, Button::Maximize));
            let controls = center(controls);
            let hit = |(x, y), fullscreen, maximized, playing| {
                chrome.hit(area, x, y, fullscreen, maximized, playing) as u32
            };
            assert_eq!(hit(maximize, false, false, false), HTMAXBUTTON);
            assert_eq!(hit(maximize, false, true, true), HTMAXBUTTON);
            assert_eq!(hit(controls, false, false, true), HTCLIENT);
            assert_eq!(hit(controls, false, false, false), HTCAPTION);
            assert_eq!(hit((s(52), s(20)), false, false, true), HTCAPTION);
            assert_eq!(hit((s(50), s(80)), false, false, true), HTCLIENT);
            assert_eq!(hit((0, 0), false, false, true), HTTOPLEFT);
            assert_eq!(
                hit((area.right - 1, area.bottom - 1), false, false, true),
                HTBOTTOMRIGHT
            );
            assert_eq!(
                hit((area.right - 1, area.bottom - 1), false, true, true),
                HTCLIENT
            );
            assert_eq!(hit((0, 0), true, false, true), HTCLIENT);
        }
    }
}
