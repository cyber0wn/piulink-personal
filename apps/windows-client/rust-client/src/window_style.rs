#[path = "window_style/controls.rs"]
pub(crate) mod controls;
#[path = "window_style/popovers.rs"]
pub(crate) mod popovers;

use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        },
        Gdi::*,
    },
    UI::{
        Controls::DRAWITEMSTRUCT,
        Input::KeyboardAndMouse::GetActiveWindow,
        WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION},
    },
};

#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(lpPerformanceCount: *mut i64) -> i32;
    fn QueryPerformanceFrequency(lpFrequency: *mut i64) -> i32;
}

pub type Color = u32;

// Light theme neutral silver-white constants
pub const CANVAS: Color = rgb(244, 245, 247);
pub const WHITE: Color = rgb(255, 255, 255);
pub const INK: Color = rgb(22, 23, 26);
pub const MUTED: Color = rgb(110, 112, 120);
pub const BORDER: Color = rgb(220, 222, 228);
pub const RAIL: Color = rgb(235, 236, 240);
pub const RAIL_LIGHT: Color = rgb(238, 240, 244);
pub const RAIL_MUTED: Color = rgb(110, 112, 120);
pub const HERO: Color = rgb(255, 255, 255);
pub const ACCENT: Color = rgb(24, 25, 28);
pub const PALE: Color = rgb(226, 229, 235);

// Neutral Space-Gray / Frosted Graphite signature status palette
pub const EMERALD_ONLINE: Color = rgb(48, 209, 88);
pub const ONLINE_PILL_DARK: Color = rgb(27, 45, 34);
pub const ONLINE_PILL_LIGHT: Color = rgb(228, 248, 235);
pub const DANGER_CORAL: Color = rgb(245, 130, 124);
pub const DANGER_PILL_DARK: Color = rgb(40, 31, 34);
pub const DANGER_PILL_LIGHT: Color = rgb(254, 234, 232);
pub const AMBER_WARN: Color = rgb(255, 179, 64);
pub const AMBER_PILL_DARK: Color = rgb(52, 41, 24);
pub const AMBER_PILL_LIGHT: Color = rgb(254, 243, 220);

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub const fn channels(color: Color) -> (u8, u8, u8) {
    (
        (color & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        ((color >> 16) & 0xff) as u8,
    )
}

pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let (ar, ag, ab) = channels(a);
    let (br, bg, bb) = channels(b);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t + 0.5).clamp(0.0, 255.0) as u8;
    rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

pub fn brighten(color: Color, delta: i32) -> Color {
    let (r, g, b) = channels(color);
    let shift = |c: u8| (i32::from(c) + delta).clamp(0, 255) as u8;
    rgb(shift(r), shift(g), shift(b))
}

pub fn hairline_color(colors: Colors) -> Color {
    if colors.high_contrast {
        colors.border
    } else if colors.dark {
        rgb(39, 41, 46)
    } else {
        rgb(232, 234, 240)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub high_contrast: bool,
    pub dark: bool,
    pub canvas: Color,
    pub card: Color,
    pub ink: Color,
    pub muted: Color,
    pub border: Color,
    pub rail: Color,
    pub rail_text: Color,
    pub rail_light: Color,
    pub rail_muted: Color,
    pub hero: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub selected: Color,
    pub on_selected: Color,
    pub online: Color,
    pub online_pill: Color,
    pub danger: Color,
    pub danger_pill: Color,
}

impl Colors {
    pub unsafe fn load(dark: bool) -> Self {
        use windows_sys::Win32::UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST},
        };
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let contrast_on = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&mut contrast as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && contrast.dwFlags & HCF_HIGHCONTRASTON != 0;
        if contrast_on {
            let window = GetSysColor(COLOR_WINDOW);
            let text = GetSysColor(COLOR_WINDOWTEXT);
            let highlight = GetSysColor(COLOR_HIGHLIGHT);
            let highlight_text = GetSysColor(COLOR_HIGHLIGHTTEXT);
            return Self {
                high_contrast: true,
                dark,
                canvas: window,
                card: window,
                ink: text,
                muted: text,
                border: text,
                rail: window,
                rail_text: text,
                rail_light: window,
                rail_muted: text,
                hero: window,
                accent: highlight,
                on_accent: highlight_text,
                selected: highlight,
                on_selected: highlight_text,
                online: highlight,
                online_pill: window,
                danger: text,
                danger_pill: window,
            };
        }
        Self::palette(dark)
    }

    pub const fn palette(dark: bool) -> Self {
        if dark {
            Self {
                high_contrast: false,
                dark: true,
                canvas: rgb(16, 17, 19),
                rail: rgb(21, 22, 25),
                card: rgb(28, 30, 34),
                hero: rgb(34, 36, 41),
                rail_light: rgb(42, 44, 50),
                selected: rgb(56, 59, 67),
                border: rgb(52, 54, 60),
                ink: rgb(244, 244, 246),
                rail_text: rgb(244, 244, 246),
                on_selected: rgb(244, 244, 246),
                muted: rgb(158, 159, 167),
                rail_muted: rgb(146, 148, 156),
                accent: rgb(242, 242, 245),
                on_accent: rgb(20, 21, 23),
                online: EMERALD_ONLINE,
                online_pill: ONLINE_PILL_DARK,
                danger: DANGER_CORAL,
                danger_pill: DANGER_PILL_DARK,
            }
        } else {
            Self {
                high_contrast: false,
                dark: false,
                canvas: CANVAS,
                card: WHITE,
                ink: INK,
                muted: MUTED,
                border: BORDER,
                rail: RAIL,
                rail_text: INK,
                rail_light: RAIL_LIGHT,
                rail_muted: RAIL_MUTED,
                hero: HERO,
                accent: ACCENT,
                on_accent: WHITE,
                selected: PALE,
                on_selected: INK,
                online: rgb(30, 168, 68),
                online_pill: ONLINE_PILL_LIGHT,
                danger: rgb(214, 56, 50),
                danger_pill: DANGER_PILL_LIGHT,
            }
        }
    }
}

pub unsafe fn animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        (&mut enabled as *mut i32).cast(),
        0,
    ) != 0
        && enabled != 0
}

pub fn qpc_now() -> i64 {
    let mut count = 0i64;
    unsafe {
        QueryPerformanceCounter(&mut count);
    }
    count
}

pub fn qpc_frequency() -> f32 {
    let mut freq = 0i64;
    unsafe {
        QueryPerformanceFrequency(&mut freq);
    }
    if freq > 0 {
        freq as f32
    } else {
        10_000_000.0
    }
}

#[derive(Clone, Copy)]
pub struct FrameClock {
    last_ticks: i64,
    inv_freq: f32,
}

impl FrameClock {
    pub fn new() -> Self {
        Self {
            last_ticks: qpc_now(),
            inv_freq: 1.0 / qpc_frequency(),
        }
    }

    pub fn reset(&mut self) {
        self.last_ticks = qpc_now();
    }

    pub fn dt(&mut self) -> f32 {
        let now = qpc_now();
        let elapsed = (now.saturating_sub(self.last_ticks) as f32) * self.inv_freq;
        self.last_ticks = now;
        elapsed.clamp(0.0005, 0.033)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
}

impl Spring {
    pub const fn new(initial: f32) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
            target: initial,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.pos = value;
        self.target = value;
        self.vel = 0.0;
    }

    pub fn is_moving(&self) -> bool {
        (self.pos - self.target).abs() >= 0.001 || self.vel.abs() >= 0.005
    }

    /// Advances Hooke's Law spring (`F = -k * x - c * v`) with sub-stepping for
    /// unconditional stability up to `dt <= 0.033s`. Returns `true` while still moving.
    pub fn step(&mut self, dt: f32, stiffness: f32, damping: f32) -> bool {
        let dt = dt.clamp(0.0, 0.033);
        if dt <= 0.0 {
            return self.is_moving();
        }
        let steps = ((dt / 0.0035).ceil() as usize).clamp(1, 10);
        let h = dt / (steps as f32);
        for _ in 0..steps {
            let disp = self.pos - self.target;
            let acc = -stiffness * disp - damping * self.vel;
            self.vel += acc * h;
            self.pos += self.vel * h;
        }
        if (self.pos - self.target).abs() < 0.001 && self.vel.abs() < 0.005 {
            self.pos = self.target;
            self.vel = 0.0;
            false
        } else {
            true
        }
    }
}

const SYSTEM_CAPTION_COLOR: u32 = u32::MAX;

pub(crate) unsafe fn apply_caption(window: HWND, colors: Colors, dark: bool) {
    apply_caption_with_surface(window, colors, dark, colors.rail, colors.rail_text);
}

pub(crate) unsafe fn apply_dialog_caption(window: HWND, colors: Colors, dark: bool) {
    apply_caption_with_surface(window, colors, dark, colors.canvas, colors.ink);
}

unsafe fn apply_caption_with_surface(
    window: HWND,
    colors: Colors,
    dark: bool,
    caption: Color,
    text: Color,
) {
    caption_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND as u32);
    caption_attribute(
        window,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        u32::from(dark && !colors.high_contrast),
    );
    for (attribute, color) in [(DWMWA_CAPTION_COLOR, caption), (DWMWA_TEXT_COLOR, text)] {
        caption_attribute(
            window,
            attribute,
            if colors.high_contrast {
                SYSTEM_CAPTION_COLOR
            } else {
                color
            },
        );
    }
    apply_caption_border(window, colors, GetActiveWindow() == window);
}

pub(crate) unsafe fn apply_caption_border(window: HWND, colors: Colors, active: bool) {
    let color = if colors.high_contrast {
        SYSTEM_CAPTION_COLOR
    } else if active {
        colors.border
    } else {
        colors.rail
    };
    caption_attribute(window, DWMWA_BORDER_COLOR, color);
}

unsafe fn caption_attribute(window: HWND, attribute: i32, value: u32) {
    let _ = DwmSetWindowAttribute(
        window,
        attribute as u32,
        (&value as *const u32).cast(),
        std::mem::size_of_val(&value) as u32,
    );
}

#[derive(Clone, Copy)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Bounds {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn inset(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2).max(1),
            h: (self.h - dy * 2).max(1),
        }
    }

    pub fn rect(self, dpi: i32) -> RECT {
        let scale = |value| value * dpi / 96;
        RECT {
            left: scale(self.x),
            top: scale(self.y),
            right: scale(self.x + self.w),
            bottom: scale(self.y + self.h),
        }
    }
}

pub struct Fonts {
    pub dpi: i32,
    pub body: HFONT,
    pub emphasis: HFONT,
    pub section: HFONT,
    pub title: HFONT,
    pub hero: HFONT,
    pub small: HFONT,
}

impl Fonts {
    pub unsafe fn new(dpi: i32) -> Self {
        let face = super::window::wide("Microsoft YaHei UI");
        let make = |height: i32, weight| {
            CreateFontW(
                -(height * dpi / 96),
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
        Self {
            dpi,
            body: make(14, FW_NORMAL as i32),
            emphasis: make(15, FW_SEMIBOLD as i32),
            section: make(13, FW_SEMIBOLD as i32),
            title: make(24, FW_SEMIBOLD as i32),
            hero: make(26, FW_BOLD as i32),
            small: make(12, FW_NORMAL as i32),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [
            self.body,
            self.emphasis,
            self.section,
            self.title,
            self.hero,
            self.small,
        ] {
            if !font.is_null() {
                unsafe { DeleteObject(font) };
            }
        }
    }
}

pub struct Brushes {
    pub colors: Colors,
    pub canvas: HBRUSH,
    pub card: HBRUSH,
    pub rail: HBRUSH,
    pub hero: HBRUSH,
    pub field: HBRUSH,
}

impl Brushes {
    pub unsafe fn new(colors: Colors) -> Self {
        Self {
            colors,
            canvas: CreateSolidBrush(colors.canvas),
            card: CreateSolidBrush(colors.card),
            rail: CreateSolidBrush(colors.rail),
            hero: CreateSolidBrush(colors.hero),
            field: CreateSolidBrush(colors.rail_light),
        }
    }
}

impl Drop for Brushes {
    fn drop(&mut self) {
        for brush in [self.canvas, self.card, self.rail, self.hero, self.field] {
            if !brush.is_null() {
                unsafe { DeleteObject(brush) };
            }
        }
    }
}

#[inline]
pub(crate) fn premul_bgra(r: f32, g: f32, b: f32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if a == 0 {
        return 0;
    }
    let pr = ((r.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    let pg = ((g.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    let pb = ((b.clamp(0.0, 255.0) * a as f32 / 255.0) + 0.5) as u32;
    (a << 24) | (pr.min(a) << 16) | (pg.min(a) << 8) | pb.min(a)
}

#[inline]
pub(crate) fn blend_over(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xff;
    if sa == 0 {
        return dst;
    }
    if sa == 255 || dst == 0 {
        return src;
    }
    let inv = 255 - sa;
    let out_a = sa + ((dst >> 24) & 0xff) * inv / 255;
    let out_r = ((src >> 16) & 0xff) + (((dst >> 16) & 0xff) * inv + 127) / 255;
    let out_g = ((src >> 8) & 0xff) + (((dst >> 8) & 0xff) * inv + 127) / 255;
    let out_b = (src & 0xff) + ((dst & 0xff) * inv + 127) / 255;
    (out_a.min(255) << 24)
        | (out_r.min(255) << 16)
        | (out_g.min(255) << 8)
        | out_b.min(255)
}

#[inline]
pub(crate) fn sdf_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - half_w).abs() - (half_w - r);
    let qy = (py - half_h).abs() - (half_h - r);
    let out_d = if qx > 0.0 && qy > 0.0 {
        (qx * qx + qy * qy).sqrt()
    } else {
        qx.max(0.0) + qy.max(0.0)
    };
    out_d + qx.max(qy).min(0.0) - r
}

unsafe fn can_alpha_blend(dc: HDC) -> bool {
    !dc.is_null() && GetDeviceCaps(dc, BITSPIXEL as i32) > 1
}

pub(crate) unsafe fn alpha_blit(
    dc: HDC,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    draw: impl FnOnce(&mut [u32]),
) -> bool {
    if w <= 0 || h <= 0 || !can_alpha_blend(dc) {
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

pub fn render_sdf_rounded_buffer(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    radius: i32,
    color: Color,
    outline: Option<Color>,
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let r = (radius as f32).min(half_w).min(half_h).max(0.0);
    let (fr, fg, fb) = {
        let (r8, g8, b8) = channels(color);
        (r8 as f32, g8 as f32, b8 as f32)
    };
    let solid_fill = premul_bgra(fr, fg, fb, 1.0);
    let dark_sheen = outline.is_some() && h >= 22 && (fr * 0.299 + fg * 0.587 + fb * 0.114) < 95.0;
    let border_rgb = outline.map(|bc| {
        let (br, bg, bb) = channels(bc);
        (br as f32, bg as f32, bb as f32)
    });
    let bx = half_w - r;
    let by = half_h - r;
    let r_int = r.ceil() as i32 + 2;

    for py in 0..h {
        let row = (py * w) as usize;
        let cy = (py as f32 + 0.5 - half_h).abs();
        let qy = cy - by;
        if py >= r_int && py < h - r_int && w > 2 * r_int + 4 {
            let mid_start = 2usize;
            let mid_end = (w - 2) as usize;
            pixels[row + mid_start..row + mid_end].fill(solid_fill);
            for px in [0, 1, w - 2, w - 1] {
                let cx = (px as f32 + 0.5 - half_w).abs();
                let qx = cx - bx;
                let d = qx.max(0.0) + qx.max(qy).min(0.0) - r;
                let outer_a = (0.5 - d).clamp(0.0, 1.0);
                if outer_a > 0.0 {
                    pixels[row + px as usize] = if let Some((br, bg, bb)) = border_rgb {
                        let inner_a = (0.5 - (d + 1.0)).clamp(0.0, 1.0);
                        premul_bgra(
                            br + (fr - br) * inner_a,
                            bg + (fg - bg) * inner_a,
                            bb + (fb - bb) * inner_a,
                            outer_a,
                        )
                    } else {
                        premul_bgra(fr, fg, fb, outer_a)
                    };
                }
            }
            continue;
        }
        let sheen = if dark_sheen && py == 1 { 10.0 } else { 0.0 };
        let (cr, cg, cb) = (fr + sheen, fg + sheen, fb + sheen);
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
            pixels[row + px as usize] = if let Some((br, bg, bb)) = border_rgb {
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
        }
    }
}

pub unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, color: Color, outline: Option<Color>) {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return;
    }
    if alpha_blit(dc, rect.left, rect.top, w, h, |pixels| {
        render_sdf_rounded_buffer(pixels, w, h, radius, color, outline);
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

pub unsafe fn dot(dc: HDC, cx: i32, cy: i32, radius: i32, color: Color) {
    dot_f32(dc, cx as f32, cy as f32, radius as f32, radius as f32, color);
}

pub unsafe fn dot_f32(dc: HDC, cx: f32, cy: f32, rx: f32, ry: f32, color: Color) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let left = (cx - rx - 2.0).floor() as i32;
    let top = (cy - ry - 2.0).floor() as i32;
    let right = (cx + rx + 2.0).ceil() as i32;
    let bottom = (cy + ry + 2.0).ceil() as i32;
    let w = right - left;
    let h = bottom - top;
    let (r8, g8, b8) = channels(color);
    let (fr, fg, fb) = (r8 as f32, g8 as f32, b8 as f32);
    let r = rx.min(ry);
    let half_w = rx;
    let half_h = ry;
    if alpha_blit(dc, left, top, w, h, |pixels| {
        let local_cx = cx - left as f32;
        let local_cy = cy - top as f32;
        for py in 0..h {
            let dy = (py as f32 + 0.5 - local_cy).abs() - (half_h - r);
            for px in 0..w {
                let dx = (px as f32 + 0.5 - local_cx).abs() - (half_w - r);
                let out_d = if dx > 0.0 && dy > 0.0 {
                    (dx * dx + dy * dy).sqrt()
                } else {
                    dx.max(0.0) + dy.max(0.0)
                };
                let d = out_d + dx.max(dy).min(0.0) - r;
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    pixels[(py * w + px) as usize] = premul_bgra(fr, fg, fb, a);
                }
            }
        }
    }) {
        return;
    }
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    Ellipse(
        dc,
        (cx - rx).round() as i32,
        (cy - ry).round() as i32,
        (cx + rx).round() as i32,
        (cy + ry).round() as i32,
    );
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    DeleteObject(brush);
}

pub unsafe fn aa_line(
    dc: HDC,
    (x0, y0): (f32, f32),
    (x1, y1): (f32, f32),
    thickness: f32,
    color: Color,
) {
    let pad = (thickness * 0.5 + 2.0).ceil();
    let left = (x0.min(x1) - pad).floor() as i32;
    let top = (y0.min(y1) - pad).floor() as i32;
    let right = (x0.max(x1) + pad).ceil() as i32;
    let bottom = (y0.max(y1) + pad).ceil() as i32;
    let w = right - left;
    let h = bottom - top;
    let (r8, g8, b8) = channels(color);
    let (fr, fg, fb) = (r8 as f32, g8 as f32, b8 as f32);
    let half_t = (thickness * 0.5).max(0.5);
    if alpha_blit(dc, left, top, w, h, |pixels| {
        let ax = x0 - left as f32;
        let ay = y0 - top as f32;
        let bx = x1 - left as f32;
        let by = y1 - top as f32;
        let vx = bx - ax;
        let vy = by - ay;
        let len_sq = (vx * vx + vy * vy).max(0.0001);
        for py in 0..h {
            let py_c = py as f32 + 0.5;
            for px in 0..w {
                let px_c = px as f32 + 0.5;
                let t = (((px_c - ax) * vx + (py_c - ay) * vy) / len_sq).clamp(0.0, 1.0);
                let dx = px_c - (ax + vx * t);
                let dy = py_c - (ay + vy * t);
                let d = (dx * dx + dy * dy).sqrt() - half_t;
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    pixels[(py * w + px) as usize] = premul_bgra(fr, fg, fb, a);
                }
            }
        }
    }) {
        return;
    }
    stroke(
        dc,
        (x0.round() as i32, y0.round() as i32),
        (x1.round() as i32, y1.round() as i32),
        thickness.round().max(1.0) as i32,
        color,
    );
}

pub unsafe fn chevron_down(dc: HDC, cx: f32, cy: f32, size: f32, thickness: f32, color: Color) {
    aa_line(
        dc,
        (cx - size, cy - size * 0.45),
        (cx, cy + size * 0.55),
        thickness,
        color,
    );
    aa_line(
        dc,
        (cx, cy + size * 0.55),
        (cx + size, cy - size * 0.45),
        thickness,
        color,
    );
}

pub unsafe fn input_capsule(dc: HDC, rect: RECT, dpi: i32, colors: Colors, focused: bool) {
    let rim = if focused {
        colors.accent
    } else if colors.dark && !colors.high_contrast {
        rgb(58, 61, 69)
    } else {
        colors.border
    };
    rounded(dc, rect, (12 * dpi / 96).max(6), colors.rail_light, Some(rim));
}

pub unsafe fn online_pill(dc: HDC, pill: RECT, dpi: i32, font: HFONT, colors: Colors, text: &str) {
    status_pill(
        dc,
        pill,
        dpi,
        font,
        colors.online_pill,
        colors.online,
        colors.high_contrast.then_some(colors.border),
        text,
    );
}

pub unsafe fn status_pill(
    dc: HDC,
    pill: RECT,
    dpi: i32,
    font: HFONT,
    bg: Color,
    fg: Color,
    outline: Option<Color>,
    text: &str,
) {
    let h = (pill.bottom - pill.top).max(2);
    rounded(dc, pill, h, bg, outline);
    let r = (3 * dpi / 96).max(2);
    let dot_x = pill.left + (11 * dpi / 96);
    let dot_y = (pill.top + pill.bottom) / 2;
    dot(dc, dot_x, dot_y, r, fg);
    let text_rect = RECT {
        left: dot_x + r + (5 * dpi / 96),
        right: pill.right - (6 * dpi / 96),
        ..pill
    };
    label(dc, text_rect, text, font, fg, DT_LEFT);
}

pub unsafe fn label(
    dc: HDC,
    mut rect: RECT,
    text: &str,
    font: HFONT,
    color: Color,
    alignment: u32,
) {
    let old = SelectObject(dc, font);
    let prior_mode = SetBkMode(dc, TRANSPARENT as i32);
    let prior_color = SetTextColor(dc, color);
    let value = super::window::wide(text);
    DrawTextW(
        dc,
        value.as_ptr(),
        -1,
        &mut rect,
        alignment | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SetTextColor(dc, prior_color);
    SetBkMode(dc, prior_mode);
    SelectObject(dc, old);
}

pub unsafe fn stroke(dc: HDC, from: (i32, i32), to: (i32, i32), weight: i32, color: Color) {
    let pen = CreatePen(PS_SOLID, weight, color);
    let old = SelectObject(dc, pen);
    MoveToEx(dc, from.0, from.1, null_mut());
    LineTo(dc, to.0, to.1);
    SelectObject(dc, old);
    DeleteObject(pen);
}

pub unsafe fn monitor(dc: HDC, bounds: Bounds, dpi: i32, base: Color, screen: Color) {
    let Bounds { x, y, w, h } = bounds;
    let px = |v| v * dpi / 96;
    rounded(dc, bounds.rect(dpi), px(7).max(2), base, Some(screen));
    let edge = (w / 10).max(2);
    rounded(
        dc,
        Bounds::new(x + edge, y + edge, w - edge * 2, h - edge * 2).rect(dpi),
        px(5).max(2),
        screen,
        None,
    );
    let thick = (2.0 * dpi as f32 / 96.0).max(1.2);
    let mid_x = px(x + w / 2) as f32;
    let bot_y = px(y + h) as f32;
    let stand_y = px(y + h + (h / 6).max(2)) as f32;
    aa_line(dc, (mid_x, bot_y), (mid_x, stand_y), thick, screen);
    aa_line(
        dc,
        (px(x + w / 3) as f32, stand_y),
        (px(x + w * 2 / 3) as f32, stand_y),
        thick,
        screen,
    );
}

/// Double-buffers `WM_PAINT` onto an offscreen memory bitmap sized to `ps.rcPaint`
/// with window-origin translation so callers use normal client coordinates with zero flicker.
pub unsafe fn paint_buffered(hwnd: HWND, draw: impl FnOnce(HDC, &PAINTSTRUCT)) {
    let mut ps = PAINTSTRUCT::default();
    let screen_dc = BeginPaint(hwnd, &mut ps);
    if screen_dc.is_null() {
        return;
    }
    let w = ps.rcPaint.right - ps.rcPaint.left;
    let h = ps.rcPaint.bottom - ps.rcPaint.top;
    if w > 0 && h > 0 {
        let mem_dc = CreateCompatibleDC(screen_dc);
        if !mem_dc.is_null() {
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            if !bmp.is_null() {
                let old = SelectObject(mem_dc, bmp);
                if !old.is_null()
                    && SetWindowOrgEx(mem_dc, ps.rcPaint.left, ps.rcPaint.top, null_mut()) != 0
                {
                    draw(mem_dc, &ps);
                    let _ = BitBlt(
                        screen_dc,
                        ps.rcPaint.left,
                        ps.rcPaint.top,
                        w,
                        h,
                        mem_dc,
                        ps.rcPaint.left,
                        ps.rcPaint.top,
                        SRCCOPY,
                    );
                    SelectObject(mem_dc, old);
                    DeleteObject(bmp);
                    DeleteDC(mem_dc);
                    EndPaint(hwnd, &ps);
                    return;
                }
                SelectObject(mem_dc, old);
                DeleteObject(bmp);
            }
            DeleteDC(mem_dc);
        }
        draw(screen_dc, &ps);
    }
    EndPaint(hwnd, &ps);
}

/// Double-buffers `WM_DRAWITEM` onto an offscreen memory bitmap so 120Hz springs never flicker.
pub unsafe fn draw_item_buffered(item: &DRAWITEMSTRUCT, draw: impl FnOnce(HDC, RECT)) {
    let r = item.rcItem;
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 || item.hDC.is_null() {
        return;
    }
    let mem_dc = CreateCompatibleDC(item.hDC);
    if !mem_dc.is_null() {
        let bmp = CreateCompatibleBitmap(item.hDC, w, h);
        if !bmp.is_null() {
            let old = SelectObject(mem_dc, bmp);
            if !old.is_null() && SetWindowOrgEx(mem_dc, r.left, r.top, null_mut()) != 0 {
                draw(mem_dc, r);
                let _ = BitBlt(item.hDC, r.left, r.top, w, h, mem_dc, r.left, r.top, SRCCOPY);
                SelectObject(mem_dc, old);
                DeleteObject(bmp);
                DeleteDC(mem_dc);
                return;
            }
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
        }
        DeleteDC(mem_dc);
    }
    draw(item.hDC, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_space_gray_palette_matches_exact_graphite_and_pearl_tokens() {
        let dark = Colors::palette(true);
        assert_eq!(dark.canvas, rgb(16, 17, 19));
        assert_eq!(dark.rail, rgb(21, 22, 25));
        assert_eq!(dark.card, rgb(28, 30, 34));
        assert_eq!(dark.hero, rgb(34, 36, 41));
        assert_eq!(dark.rail_light, rgb(42, 44, 50));
        assert_eq!(dark.selected, rgb(56, 59, 67));
        assert_eq!(dark.border, rgb(52, 54, 60));
        assert_eq!(dark.ink, rgb(244, 244, 246));
        assert_eq!(dark.accent, rgb(242, 242, 245));
        assert_eq!(dark.on_accent, rgb(20, 21, 23));
        assert_eq!(dark.online, rgb(48, 209, 88));
        assert_eq!(dark.online_pill, rgb(27, 45, 34));
        assert_eq!(dark.danger, rgb(245, 130, 124));
        assert_eq!(dark.danger_pill, rgb(40, 31, 34));

        let light = Colors::palette(false);
        assert_eq!(light.canvas, rgb(244, 245, 247));
        assert_eq!(light.rail, rgb(235, 236, 240));
        assert_eq!(light.card, rgb(255, 255, 255));
        assert_eq!(light.accent, rgb(24, 25, 28));
    }

    #[test]
    fn sdf_rounded_renderer_produces_smooth_antialiased_corners_and_1bpp_fallback() {
        let (w, h) = (64, 36);
        let mut pixels = vec![0u32; (w * h) as usize];
        let fill = rgb(42, 44, 50);
        let rim = rgb(242, 242, 245);
        render_sdf_rounded_buffer(&mut pixels, w, h, 18, fill, Some(rim));

        // Exterior far corner pixel is completely transparent
        assert_eq!(pixels[0] >> 24, 0);
        // Center pixel is 100% opaque fill
        let center = pixels[(18 * w + 32) as usize];
        assert_eq!(center >> 24, 255);
        assert_eq!(center & 0x00ff_ffff, 0x002a_2c32);
        // Corner arc contains fractional anti-aliased alpha values (0 < alpha < 255)
        let has_fractional_alpha = pixels.iter().any(|&px| {
            let a = (px >> 24) & 0xff;
            a > 16 && a < 240
        });
        assert!(has_fractional_alpha, "SDF arc must produce smooth coverage");

        // Verify 1bpp monochrome bitmap fallback does not panic and paints cleanly
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let bmp = CreateBitmap(40, 24, 1, 1, std::ptr::null());
            let old = SelectObject(dc, bmp);
            rounded(
                dc,
                RECT {
                    left: 2,
                    top: 2,
                    right: 38,
                    bottom: 22,
                },
                10,
                rgb(255, 255, 255),
                None,
            );
            assert_eq!(GetPixel(dc, 20, 12), 0x00ff_ffff);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }

    #[test]
    fn spring_physics_converges_cleanly_at_120hz_and_under_clamped_frame_drops() {
        let mut popover = Spring::new(0.0);
        popover.set_target(1.0);
        let mut steps = 0;
        while popover.step(1.0 / 120.0, 460.0, 30.0) {
            steps += 1;
            assert!(steps < 120, "120Hz popover spring must settle well under 1s");
            assert!(popover.pos.is_finite());
        }
        assert_eq!(popover.pos, 1.0);
        assert_eq!(popover.vel, 0.0);

        let mut toggle = Spring::new(0.0);
        toggle.set_target(1.0);
        let mut drop_steps = 0;
        while toggle.step(0.080, 420.0, 26.0) {
            drop_steps += 1;
            assert!(drop_steps < 60, "clamped dt<=0.033 spring must never diverge");
            assert!((-0.2..=1.25).contains(&toggle.pos));
        }
        assert_eq!(toggle.pos, 1.0);
    }
}
