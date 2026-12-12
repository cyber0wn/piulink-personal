use super::{
    aa_line, animations_enabled, brighten, chevron_down, dot, dot_f32, lerp_color, paint_buffered,
    rgb, rounded, Color, Colors, FrameClock, Spring, WHITE,
};
use crate::settings::Appearance;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Controls::{BST_CHECKED, BST_UNCHECKED},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            GetCapture, GetFocus, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus,
            TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_F4, VK_LEFT, VK_RETURN,
            VK_RIGHT, VK_SPACE, VK_UP,
        },
        WindowsAndMessaging::*,
    },
};

const ANIM_TIMER_ID: usize = 0x7a11;
const WM_MOUSELEAVE: u32 = 0x02a3;

fn ctrl_prop_name() -> &'static [u16] {
    use std::sync::OnceLock;
    static PROP: OnceLock<Vec<u16>> = OnceLock::new();
    PROP.get_or_init(|| "PiuLinkModernCtrlHook\0".encode_utf16().collect())
}

fn btn_data_prop_name() -> &'static [u16] {
    use std::sync::OnceLock;
    static PROP: OnceLock<Vec<u16>> = OnceLock::new();
    PROP.get_or_init(|| "PiuLinkOwnerBtnAnim\0".encode_utf16().collect())
}

struct WndHook<T> {
    orig: WNDPROC,
    data: T,
}

unsafe fn install_wnd_hook<T>(hwnd: HWND, new_proc: WNDPROC, data: T) -> Option<*const WndHook<T>> {
    if hwnd.is_null() {
        return None;
    }
    let prop = ctrl_prop_name();
    if !GetPropW(hwnd, prop.as_ptr()).is_null() {
        return None;
    }
    let orig_raw = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
    if orig_raw == 0 {
        return None;
    }
    let orig: WNDPROC = std::mem::transmute(orig_raw);
    let boxed = Box::new(WndHook { orig, data });
    let ptr = Box::into_raw(boxed);
    if SetPropW(hwnd, prop.as_ptr(), ptr.cast()) == 0 {
        drop(Box::from_raw(ptr));
        return None;
    }
    SetWindowLongPtrW(
        hwnd,
        GWLP_WNDPROC,
        new_proc.map_or(0, |f| f as usize as isize),
    );
    Some(ptr)
}

unsafe fn uninstall_wnd_hook<T>(hwnd: HWND) -> Option<(WNDPROC, Box<WndHook<T>>)> {
    let prop = ctrl_prop_name();
    let raw = RemovePropW(hwnd, prop.as_ptr()) as *mut WndHook<T>;
    if raw.is_null() {
        return None;
    }
    let hook = Box::from_raw(raw);
    if let Some(orig) = hook.orig {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig as usize as isize);
    }
    Some((hook.orig, hook))
}

struct ButtonAnim {
    hover: Spring,
    press: Spring,
    tracking: bool,
    clock: FrameClock,
}

struct SwitchAnim {
    thumb: Spring,
    hover: Spring,
    press: Spring,
    bounce: Spring,
    tracking: bool,
    clock: FrameClock,
}

struct ComboAnim {
    hover: Spring,
    seg_pos: Spring,
    hovered_seg: Option<usize>,
    open: bool,
    tracking: bool,
    clock: FrameClock,
}

unsafe fn silent_call_orig(
    orig: WNDPROC,
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let style = GetWindowLongW(hwnd, GWL_STYLE);
    if style & (WS_VISIBLE as i32) != 0 {
        SetWindowLongW(hwnd, GWL_STYLE, style & !(WS_VISIBLE as i32));
        let res = CallWindowProcW(orig, hwnd, message, wparam, lparam);
        SetWindowLongW(hwnd, GWL_STYLE, style);
        InvalidateRect(hwnd, null(), 0);
        res
    } else {
        CallWindowProcW(orig, hwnd, message, wparam, lparam)
    }
}

unsafe fn window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd).clamp(0, 4096) as usize;
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len + 1];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..copied])
}

unsafe fn combo_selected_text(hwnd: HWND) -> String {
    let cur = SendMessageW(hwnd, CB_GETCURSEL, 0, 0);
    if cur < 0 {
        return String::new();
    }
    combo_item_text(hwnd, cur as usize)
}

unsafe fn combo_item_text(hwnd: HWND, index: usize) -> String {
    let len = SendMessageW(hwnd, CB_GETLBTEXTLEN, index, 0);
    if len < 0 {
        return String::new();
    }
    // CB_GETLBTEXT has no destination-size argument and always copies the entire item.
    if len > 2048 {
        return "…".into();
    }
    let mut text = vec![0u16; len as usize + 1];
    let copied = SendMessageW(hwnd, CB_GETLBTEXT, index, text.as_mut_ptr() as LPARAM);
    String::from_utf16_lossy(&text[..(copied.max(0) as usize).min(text.len())])
}

pub unsafe fn combo_items(hwnd: HWND) -> (Vec<String>, Option<usize>) {
    let count = SendMessageW(hwnd, CB_GETCOUNT, 0, 0).clamp(0, 256) as usize;
    let cur = usize::try_from(SendMessageW(hwnd, CB_GETCURSEL, 0, 0)).ok();
    let mut list = Vec::with_capacity(count);
    for idx in 0..count {
        list.push(combo_item_text(hwnd, idx));
    }
    (list, cur)
}

fn compact_segment_label(raw: &str) -> &str {
    match raw {
        "自动 · 均衡" => "均衡",
        "自动 · 稳定" => "稳定",
        "自动 · 画质" => "画质",
        "无边框全屏" => "无边框",
        "5.1 声道" => "5.1",
        "7.1 声道" => "7.1",
        "跟随 Windows" => "跟随系统",
        "日间 · 冰霜" => "浅色",
        "夜间 · 冰晶" => "深空灰",
        "视频常用范围" => "有限",
        "完整范围" => "全范围",
        "全屏时发送到远端" => "全屏远端",
        "总是发送到远端" => "总是远端",
        other => other,
    }
}

fn uses_segmented_track(items: &[String], logical_w: i32) -> bool {
    if !(2..=4).contains(&items.len()) {
        return false;
    }
    let per_seg = logical_w / (items.len() as i32);
    if per_seg < 38 {
        return false;
    }
    items.iter().all(|item| {
        let label = compact_segment_label(item);
        label.chars().count() <= 6
    })
}

unsafe fn query_parent_surface(hwnd: HWND, dc: HDC, ctl_msg: u32, fallback: u32) -> (HBRUSH, u32) {
    let parent = GetParent(hwnd);
    if !parent.is_null() {
        let brush = SendMessageW(parent, ctl_msg, dc as WPARAM, hwnd as LPARAM) as HBRUSH;
        if !brush.is_null() {
            let mut lb = LOGBRUSH::default();
            if GetObjectW(
                brush as _,
                std::mem::size_of::<LOGBRUSH>() as i32,
                (&mut lb as *mut LOGBRUSH).cast(),
            ) > 0
            {
                return (brush, lb.lbColor);
            }
            return (brush, GetBkColor(dc));
        }
    }
    (null_mut(), fallback)
}

unsafe fn control_font(hwnd: HWND) -> HFONT {
    let f = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
    if f.is_null() {
        GetStockObject(DEFAULT_GUI_FONT as i32) as HFONT
    } else {
        f
    }
}

unsafe fn start_leave_tracking(hwnd: HWND, tracking: &mut bool) {
    if !*tracking {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        if TrackMouseEvent(&mut tme) != 0 {
            *tracking = true;
        }
    }
}

// ============================================================================
// 1. Modern Flicker-Free STATIC Subclass (Zero White Rectangle Flash)
// ============================================================================

pub unsafe fn subclass_static(hwnd: HWND) {
    let _ = install_wnd_hook(hwnd, Some(static_proc), ());
}

unsafe fn paint_static_dc(hwnd: HWND, dc: HDC) {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let dark = Appearance::load().dark();
    let colors = Colors::load(dark);
    SetTextColor(dc, colors.ink);
    SetBkColor(dc, colors.card);
    let (brush, bg_col) = query_parent_surface(hwnd, dc, WM_CTLCOLORSTATIC, colors.card);
    if !brush.is_null() {
        FillRect(dc, &rect, brush);
    } else {
        let fallback = CreateSolidBrush(bg_col);
        FillRect(dc, &rect, fallback);
        DeleteObject(fallback);
    }
    let text = window_text(hwnd);
    if text.is_empty() {
        return;
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let align_bits = style & 0x1f;
    let h_align = if align_bits == 1 {
        DT_CENTER
    } else if align_bits == 2 {
        DT_RIGHT
    } else {
        DT_LEFT
    };
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let single_line = align_bits == 0x0c
        || (style & 0x0200 != 0)
        || (!text.contains('\n') && (rect.bottom - rect.top) <= 30 * dpi / 96);
    let flags = if single_line {
        let v_align = if style & 0x0200 != 0 || (rect.bottom - rect.top) <= 34 * dpi / 96 {
            DT_VCENTER
        } else {
            0
        };
        h_align | v_align | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX
    } else {
        h_align | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX
    };
    let mut ink = GetTextColor(dc);
    if IsWindowEnabled(hwnd) == 0 {
        ink = lerp_color(ink, bg_col, 0.45);
    }
    let old_font = SelectObject(dc, control_font(hwnd));
    let old_mode = SetBkMode(dc, TRANSPARENT as i32);
    let old_color = SetTextColor(dc, ink);
    let wide_text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    DrawTextW(dc, wide_text.as_ptr(), -1, &mut rect, flags);
    SetTextColor(dc, old_color);
    SetBkMode(dc, old_mode);
    SelectObject(dc, old_font);
}

unsafe extern "system" fn static_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = GetPropW(hwnd, ctrl_prop_name().as_ptr()) as *const WndHook<()>;
    if hook.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig = (*hook).orig;
    match message {
        WM_ERASEBKGND => 1,
        WM_SETTEXT | WM_ENABLE | WM_SETFONT => silent_call_orig(orig, hwnd, message, wparam, lparam),
        WM_PRINTCLIENT => {
            paint_static_dc(hwnd, wparam as HDC);
            0
        }
        WM_PAINT => {
            paint_buffered(hwnd, |dc, _| paint_static_dc(hwnd, dc));
            0
        }
        WM_NCDESTROY => {
            let _ = uninstall_wnd_hook::<()>(hwnd);
            CallWindowProcW(orig, hwnd, message, wparam, lparam)
        }
        _ => CallWindowProcW(orig, hwnd, message, wparam, lparam),
    }
}

// ============================================================================
// 2. Borderless Frosted EDIT Focus-Ring Notifier Subclass
// ============================================================================

pub unsafe fn subclass_edit(hwnd: HWND) {
    let _ = install_wnd_hook(hwnd, Some(edit_proc), ());
}

unsafe fn invalidate_parent_around(hwnd: HWND, pad: i32) {
    let parent = GetParent(hwnd);
    if parent.is_null() {
        return;
    }
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r) != 0 {
        MapWindowPoints(null_mut(), parent, (&mut r as *mut RECT).cast(), 2);
        InflateRect(&mut r, pad, pad);
        InvalidateRect(parent, &r, 0);
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = GetPropW(hwnd, ctrl_prop_name().as_ptr()) as *const WndHook<()>;
    if hook.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig = (*hook).orig;
    match message {
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            let res = CallWindowProcW(orig, hwnd, message, wparam, lparam);
            invalidate_parent_around(hwnd, 20);
            InvalidateRect(hwnd, null(), 0);
            res
        }
        WM_NCDESTROY => {
            let _ = uninstall_wnd_hook::<()>(hwnd);
            CallWindowProcW(orig, hwnd, message, wparam, lparam)
        }
        _ => CallWindowProcW(orig, hwnd, message, wparam, lparam),
    }
}

// ============================================================================
// 3. Tactile 120Hz Spring Subclass for BS_OWNERDRAW Buttons
// ============================================================================

pub unsafe fn subclass_owner_button(hwnd: HWND) {
    let anim = RefCell::new(ButtonAnim {
        hover: Spring::new(0.0),
        press: Spring::new(0.0),
        tracking: false,
        clock: FrameClock::new(),
    });
    if let Some(hook_ptr) = install_wnd_hook(hwnd, Some(owner_button_proc), anim) {
        let _ = SetPropW(hwnd, btn_data_prop_name().as_ptr(), hook_ptr.cast_mut().cast());
    }
}

pub unsafe fn button_motion(hwnd: HWND) -> (f32, f32) {
    if hwnd.is_null() {
        return (0.0, 0.0);
    }
    let hook = GetPropW(hwnd, btn_data_prop_name().as_ptr()) as *const WndHook<RefCell<ButtonAnim>>;
    if !hook.is_null() {
        if let Ok(anim) = (*hook).data.try_borrow() {
            return (
                anim.hover.pos.clamp(0.0, 1.0),
                anim.press.pos.clamp(0.0, 1.0),
            );
        }
    }
    (0.0, 0.0)
}

pub fn squish_rect(mut rect: RECT, press: f32, dpi: i32) -> RECT {
    let p = press.clamp(0.0, 1.0);
    if p <= 0.01 {
        return rect;
    }
    let dx = ((1.6 * dpi as f32 / 96.0) * p).round() as i32;
    let dy = ((1.0 * dpi as f32 / 96.0) * p).round() as i32;
    if rect.right - rect.left > dx * 2 + 6 && rect.bottom - rect.top > dy * 2 + 6 {
        rect.left += dx;
        rect.right -= dx;
        rect.top += dy;
        rect.bottom -= dy;
    }
    rect
}

unsafe extern "system" fn owner_button_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = GetPropW(hwnd, ctrl_prop_name().as_ptr()) as *const WndHook<RefCell<ButtonAnim>>;
    if hook.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig = (*hook).orig;
    let cell = &(*hook).data;
    match message {
        WM_ERASEBKGND => return 1,
        WM_SETTEXT | WM_ENABLE => return silent_call_orig(orig, hwnd, message, wparam, lparam),
        WM_MOUSEMOVE => {
            if let Ok(mut anim) = cell.try_borrow_mut() {
                start_leave_tracking(hwnd, &mut anim.tracking);
                if (anim.hover.target - 1.0).abs() > 0.01 {
                    anim.hover.set_target(1.0);
                    if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                        anim.clock.reset();
                        SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                    } else {
                        anim.hover.snap(1.0);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
        }
        WM_MOUSELEAVE => {
            if let Ok(mut anim) = cell.try_borrow_mut() {
                anim.tracking = false;
                anim.hover.set_target(0.0);
                anim.press.set_target(0.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.hover.snap(0.0);
                    anim.press.snap(0.0);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Ok(mut anim) = cell.try_borrow_mut() {
                anim.press.set_target(1.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.press.snap(1.0);
                }
            }
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED | WM_KILLFOCUS => {
            if let Ok(mut anim) = cell.try_borrow_mut() {
                anim.press.set_target(0.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.press.snap(0.0);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_TIMER if wparam == ANIM_TIMER_ID => {
            let mut keep = false;
            if let Ok(mut anim) = cell.try_borrow_mut() {
                let dt = anim.clock.dt();
                let h_mov = anim.hover.step(dt, 420.0, 28.0);
                let p_mov = anim.press.step(dt, 520.0, 32.0);
                keep = h_mov || p_mov;
            }
            if !keep {
                KillTimer(hwnd, ANIM_TIMER_ID);
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, ANIM_TIMER_ID);
            RemovePropW(hwnd, btn_data_prop_name().as_ptr());
            let _ = uninstall_wnd_hook::<RefCell<ButtonAnim>>(hwnd);
            return CallWindowProcW(orig, hwnd, message, wparam, lparam);
        }
        _ => {}
    }
    CallWindowProcW(orig, hwnd, message, wparam, lparam)
}

// ============================================================================
// 4. Control-Center Illuminated Bento Tile (BS_AUTOCHECKBOX Subclass)
// ============================================================================

pub unsafe fn subclass_checkbox(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let checked = SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let initial = if checked { 1.0 } else { 0.0 };
    let _ = install_wnd_hook(
        hwnd,
        Some(checkbox_proc),
        RefCell::new(SwitchAnim {
            thumb: Spring::new(initial),
            hover: Spring::new(0.0),
            press: Spring::new(0.0),
            bounce: Spring::new(1.0),
            tracking: false,
            clock: FrameClock::new(),
        }),
    );
}

fn tile_subtitle(label: &str, active: bool) -> &'static str {
    match label {
        "HDR" => {
            if active {
                "已开启 · 高动态原彩"
            } else {
                "10-bit 高动态范围"
            }
        }
        "垂直同步" => {
            if active {
                "已开启 · 防撕裂同步"
            } else {
                "消除高速画面撕裂"
            }
        }
        "隐私屏" => {
            if active {
                "已开启 · 远端黑屏保护"
            } else {
                "遮蔽被控端物理屏幕"
            }
        }
        "主机播放声音" => {
            if active {
                "已开启 · 双端同时发声"
            } else {
                "仅在控制端播放声音"
            }
        }
        "桌面鼠标" => {
            if active {
                "已开启 · 原生光标加速"
            } else {
                "游戏相对鼠标模式"
            }
        }
        "文本剪贴板" => {
            if active {
                "已开启 · 双向复制粘贴"
            } else {
                "点击开启剪贴板同步"
            }
        }
        _ => {
            if active {
                "已开启"
            } else {
                "点击开启"
            }
        }
    }
}

unsafe fn draw_bento_glyph(dc: HDC, box_rect: RECT, dpi: i32, label: &str, glyph_col: Color) {
    let cx = (box_rect.left + box_rect.right) as f32 * 0.5;
    let cy = (box_rect.top + box_rect.bottom) as f32 * 0.5;
    let s = dpi as f32 / 96.0;
    let th = (1.6 * s).max(1.2);

    if label.contains("HDR") || label.contains("4:4:4") || label.contains("画质") {
        // Sunburst / HDR sparkle glyph
        dot_f32(dc, cx, cy, 3.0 * s, 3.0 * s, glyph_col);
        for &(dx, dy) in &[
            (0.0f32, -6.2f32),
            (0.0, 6.2),
            (-6.2, 0.0),
            (6.2, 0.0),
            (-4.4, -4.4),
            (4.4, 4.4),
            (-4.4, 4.4),
            (4.4, -4.4),
        ] {
            aa_line(
                dc,
                (cx + dx * 0.68 * s, cy + dy * 0.68 * s),
                (cx + dx * s, cy + dy * s),
                th,
                glyph_col,
            );
        }
    } else if label.contains("同步") || label.contains("帧率") {
        // Dual sync wave / arrows
        aa_line(dc, (cx - 5.5 * s, cy - 2.2 * s), (cx + 4.5 * s, cy - 2.2 * s), th, glyph_col);
        aa_line(dc, (cx + 2.0 * s, cy - 4.6 * s), (cx + 5.0 * s, cy - 2.2 * s), th, glyph_col);
        aa_line(dc, (cx + 5.5 * s, cy + 2.2 * s), (cx - 4.5 * s, cy + 2.2 * s), th, glyph_col);
        aa_line(dc, (cx - 2.0 * s, cy + 4.6 * s), (cx - 5.0 * s, cy + 2.2 * s), th, glyph_col);
    } else if label.contains("隐私") {
        // Shield / eye-guard outline
        aa_line(dc, (cx, cy - 6.0 * s), (cx + 5.2 * s, cy - 3.5 * s), th, glyph_col);
        aa_line(dc, (cx, cy - 6.0 * s), (cx - 5.2 * s, cy - 3.5 * s), th, glyph_col);
        aa_line(dc, (cx - 5.2 * s, cy - 3.5 * s), (cx - 4.2 * s, cy + 2.0 * s), th, glyph_col);
        aa_line(dc, (cx + 5.2 * s, cy - 3.5 * s), (cx + 4.2 * s, cy + 2.0 * s), th, glyph_col);
        aa_line(dc, (cx - 4.2 * s, cy + 2.0 * s), (cx, cy + 6.2 * s), th, glyph_col);
        aa_line(dc, (cx + 4.2 * s, cy + 2.0 * s), (cx, cy + 6.2 * s), th, glyph_col);
    } else if label.contains("声") || label.contains("静音") || label.contains("麦克风") {
        // Speaker + soundwaves
        aa_line(dc, (cx - 5.5 * s, cy - 2.2 * s), (cx - 5.5 * s, cy + 2.2 * s), th * 1.3, glyph_col);
        aa_line(dc, (cx - 5.5 * s, cy - 2.0 * s), (cx - 1.2 * s, cy - 5.0 * s), th, glyph_col);
        aa_line(dc, (cx - 5.5 * s, cy + 2.0 * s), (cx - 1.2 * s, cy + 5.0 * s), th, glyph_col);
        aa_line(dc, (cx - 1.2 * s, cy - 5.0 * s), (cx - 1.2 * s, cy + 5.0 * s), th, glyph_col);
        aa_line(dc, (cx + 2.2 * s, cy - 2.6 * s), (cx + 3.6 * s, cy), th, glyph_col);
        aa_line(dc, (cx + 3.6 * s, cy), (cx + 2.2 * s, cy + 2.6 * s), th, glyph_col);
        aa_line(dc, (cx + 4.6 * s, cy - 4.5 * s), (cx + 6.2 * s, cy), th, glyph_col);
        aa_line(dc, (cx + 6.2 * s, cy), (cx + 4.6 * s, cy + 4.5 * s), th, glyph_col);
    } else if label.contains("鼠标") {
        // Crisp pointer arrow
        aa_line(dc, (cx - 3.5 * s, cy - 5.8 * s), (cx - 3.5 * s, cy + 4.6 * s), th, glyph_col);
        aa_line(dc, (cx - 3.5 * s, cy - 5.8 * s), (cx + 4.2 * s, cy + 1.4 * s), th, glyph_col);
        aa_line(dc, (cx - 3.5 * s, cy + 4.6 * s), (cx - 0.3 * s, cy + 2.0 * s), th, glyph_col);
        aa_line(dc, (cx - 0.3 * s, cy + 2.0 * s), (cx + 2.2 * s, cy + 6.0 * s), th, glyph_col);
    } else if label.contains("剪贴板") {
        // Clipboard frame + top clip
        let r = RECT {
            left: (cx - 4.8 * s).round() as i32,
            top: (cy - 5.0 * s).round() as i32,
            right: (cx + 4.8 * s).round() as i32,
            bottom: (cy + 6.0 * s).round() as i32,
        };
        rounded(dc, r, (3.0 * s) as i32, rgb(0, 0, 0), Some(glyph_col));
        // Overdraw interior with parent squircle color is tricky, so draw 4 clean SDF edges + clip bar:
        aa_line(dc, (cx - 2.4 * s, cy - 5.8 * s), (cx + 2.4 * s, cy - 5.8 * s), th * 1.3, glyph_col);
        aa_line(dc, (cx - 2.4 * s, cy - 0.5 * s), (cx + 2.4 * s, cy - 0.5 * s), th, glyph_col);
        aa_line(dc, (cx - 2.4 * s, cy + 2.5 * s), (cx + 1.6 * s, cy + 2.5 * s), th, glyph_col);
    } else if label.contains("手柄") || label.contains("A/B") {
        // D-pad cross + face dot
        aa_line(dc, (cx - 5.2 * s, cy), (cx - 0.8 * s, cy), th * 1.2, glyph_col);
        aa_line(dc, (cx - 3.0 * s, cy - 2.2 * s), (cx - 3.0 * s, cy + 2.2 * s), th * 1.2, glyph_col);
        dot_f32(dc, cx + 3.4 * s, cy - 1.6 * s, 1.4 * s, 1.4 * s, glyph_col);
        dot_f32(dc, cx + 1.6 * s, cy + 1.6 * s, 1.4 * s, 1.4 * s, glyph_col);
    } else {
        // Clean check / status glyph
        aa_line(dc, (cx - 4.2 * s, cy + 0.3 * s), (cx - 1.0 * s, cy + 3.5 * s), th * 1.2, glyph_col);
        aa_line(dc, (cx - 1.0 * s, cy + 3.5 * s), (cx + 4.6 * s, cy - 3.2 * s), th * 1.2, glyph_col);
    }
}

unsafe fn paint_switch_dc(hwnd: HWND, dc: HDC, anim: &SwitchAnim) {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let dark = Appearance::load().dark();
    let colors = Colors::load(dark);
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let px = |v: i32| v * dpi / 96;
    SetTextColor(dc, colors.ink);
    SetBkColor(dc, colors.card);
    let (brush, bg_col) = query_parent_surface(hwnd, dc, WM_CTLCOLORBTN, colors.card);
    if !brush.is_null() {
        FillRect(dc, &rect, brush);
    } else {
        let b = CreateSolidBrush(bg_col);
        FillRect(dc, &rect, b);
        DeleteObject(b);
    }

    let enabled = IsWindowEnabled(hwnd) != 0;
    let t = anim.thumb.pos.clamp(0.0, 1.0);
    let hov = anim.hover.pos.clamp(0.0, 1.0);
    let prs = anim.press.pos.clamp(0.0, 1.0);
    let scale = (anim.bounce.pos * (1.0 - 0.03 * prs)).clamp(0.94, 1.04);

    let dx = ((w as f32 * (1.0 - scale)) * 0.5).round() as i32;
    let dy = ((h as f32 * (1.0 - scale)) * 0.5).round() as i32;
    let tile = RECT {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right - dx,
        bottom: rect.bottom - dy,
    };
    let tile_h = (tile.bottom - tile.top).max(2);

    // Control-Center Interactive Bento Tile surface
    let off_tile = if colors.high_contrast {
        colors.canvas
    } else if colors.dark {
        rgb(24, 25, 29) // #18191D deep architectural graphite
    } else {
        rgb(245, 246, 249)
    };
    let on_tile = if colors.high_contrast {
        colors.selected
    } else if colors.dark {
        rgb(38, 41, 49) // #262931 elevated brushed titanium (no swamp green!)
    } else {
        rgb(255, 255, 255)
    };
    let mut tile_fill = lerp_color(off_tile, on_tile, t);
    if enabled && hov > 0.01 {
        tile_fill = brighten(tile_fill, (7.0 * hov) as i32);
    }
    if !enabled {
        tile_fill = lerp_color(tile_fill, bg_col, 0.45);
    }

    let off_rim = if colors.dark && !colors.high_contrast {
        rgb(40, 42, 49) // #282A31 subtle hairline
    } else {
        colors.border
    };
    let on_rim = if colors.dark && !colors.high_contrast {
        rgb(76, 81, 95) // #4C515F luminous titanium rim
    } else {
        rgb(180, 186, 198)
    };
    let rim = if GetFocus() == hwnd {
        colors.accent
    } else {
        lerp_color(off_rim, on_rim, t)
    };
    let corner_r = px(14).min(tile_h / 2).max(6);
    rounded(dc, tile, corner_r, tile_fill, Some(rim));
    if colors.dark && !colors.high_contrast && t > 0.05 {
        let spec = lerp_color(rim, rgb(118, 124, 142), t * 0.65);
        let inset = corner_r.max(px(10));
        super::stroke(
            dc,
            (tile.left + inset, tile.top),
            (tile.right - inset, tile.top),
            1,
            spec,
        );
    }

    // Left rounded icon squircle (Alabaster Pearl when active, Titanium well when inactive)
    let text = window_text(hwnd);
    let sq_size = (tile_h - px(14)).clamp(px(20), px(32));
    let sq_left = tile.left + px(11);
    let sq_top = tile.top + (tile_h - sq_size) / 2;
    let sq_rect = RECT {
        left: sq_left,
        top: sq_top,
        right: sq_left + sq_size,
        bottom: sq_top + sq_size,
    };
    let off_sq = if colors.dark {
        rgb(38, 40, 47)
    } else {
        rgb(232, 235, 241)
    };
    let on_sq = if colors.dark {
        rgb(244, 245, 248) // #F4F5F8 Alabaster Pearl badge
    } else {
        rgb(24, 25, 28)
    };
    let sq_fill = lerp_color(off_sq, on_sq, t);
    let glyph_off = if colors.dark {
        rgb(174, 178, 189)
    } else {
        colors.ink
    };
    let glyph_on = if colors.dark {
        rgb(18, 19, 22)
    } else {
        WHITE
    };
    let glyph_col = lerp_color(glyph_off, glyph_on, t);
    rounded(dc, sq_rect, px(9).max(5), sq_fill, None);
    if !text.contains("剪贴板") {
        draw_bento_glyph(dc, sq_rect, dpi, &text, glyph_col);
    } else {
        // Crisp clipboard card glyph without black interior
        let s = dpi as f32 / 96.0;
        let cx = (sq_rect.left + sq_rect.right) as f32 * 0.5;
        let cy = (sq_rect.top + sq_rect.bottom) as f32 * 0.5;
        let board = RECT {
            left: (cx - 4.8 * s).round() as i32,
            top: (cy - 4.8 * s).round() as i32,
            right: (cx + 4.8 * s).round() as i32,
            bottom: (cy + 5.8 * s).round() as i32,
        };
        rounded(dc, board, (2.5 * s) as i32, sq_fill, Some(glyph_col));
        let th = (1.5 * s).max(1.1);
        aa_line(dc, (cx - 2.4 * s, cy - 5.4 * s), (cx + 2.4 * s, cy - 5.4 * s), th * 1.4, glyph_col);
        aa_line(dc, (cx - 2.2 * s, cy - 0.4 * s), (cx + 2.2 * s, cy - 0.4 * s), th, glyph_col);
        aa_line(dc, (cx - 2.2 * s, cy + 2.4 * s), (cx + 1.5 * s, cy + 2.4 * s), th, glyph_col);
    }

    // Right mini iOS sliding capsule switch (120Hz spring animated!)
    let sw_w = px(28).max(18);
    let sw_h = px(16).max(10);
    let sw_right = tile.right - px(12);
    let sw_left = sw_right - sw_w;
    let sw_top = (tile.top + tile.bottom - sw_h) / 2;
    let sw_rect = RECT {
        left: sw_left,
        top: sw_top,
        right: sw_right,
        bottom: sw_top + sw_h,
    };
    let track_off = if colors.dark {
        rgb(40, 42, 49)
    } else {
        rgb(214, 218, 226)
    };
    let track_on = if colors.dark {
        rgb(242, 243, 247)
    } else {
        rgb(24, 25, 28)
    };
    rounded(dc, sw_rect, sw_h, lerp_color(track_off, track_on, t), None);
    let pad = px(2).max(1);
    let knob_d = (sw_h - pad * 2).max(4);
    let travel = (sw_w - pad * 2 - knob_d).max(0) as f32;
    let knob_x = sw_left + pad + (travel * t).round() as i32;
    let knob_rect = RECT {
        left: knob_x,
        top: sw_top + pad,
        right: knob_x + knob_d,
        bottom: sw_top + pad + knob_d,
    };
    let knob_col = lerp_color(
        if colors.dark { rgb(148, 152, 164) } else { WHITE },
        if colors.dark { rgb(18, 19, 22) } else { WHITE },
        t,
    );
    rounded(dc, knob_rect, knob_d, knob_col, None);

    // Title & optional 2-line subtitle on tall Bento tiles
    let text_left = sq_rect.right + px(10);
    let text_right = sw_left - px(8);
    if !text.is_empty() && text_right > text_left + px(12) {
        let active = t >= 0.5;
        let title_col = if !enabled {
            colors.muted
        } else if colors.dark {
            lerp_color(rgb(226, 227, 232), WHITE, t)
        } else {
            colors.ink
        };
        let old_mode = SetBkMode(dc, TRANSPARENT as i32);
        let old_font = SelectObject(dc, control_font(hwnd));
        let old_col = SetTextColor(dc, title_col);
        let wide_text: Vec<u16> = text.encode_utf16().chain([0]).collect();

        if tile_h >= px(46) {
            let mut top_rect = RECT {
                left: text_left,
                top: tile.top + px(7),
                right: text_right,
                bottom: tile.top + tile_h / 2 + px(2),
            };
            DrawTextW(
                dc,
                wide_text.as_ptr(),
                -1,
                &mut top_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let sub_face = crate::window::wide("Microsoft YaHei UI");
            let sub_font = CreateFontW(
                -(11 * dpi / 96).max(9),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                DEFAULT_PITCH as u32,
                sub_face.as_ptr(),
            );
            let active_sub = if colors.dark {
                rgb(202, 206, 218)
            } else {
                rgb(72, 76, 86)
            };
            let sub_col = lerp_color(colors.muted, active_sub, t);
            SetTextColor(dc, if enabled { sub_col } else { colors.muted });
            if !sub_font.is_null() {
                SelectObject(dc, sub_font);
            }
            let sub_text: Vec<u16> = tile_subtitle(&text, active)
                .encode_utf16()
                .chain([0])
                .collect();
            let mut sub_rect = RECT {
                left: text_left,
                top: tile.top + tile_h / 2 - px(1),
                right: text_right,
                bottom: tile.bottom - px(6),
            };
            DrawTextW(
                dc,
                sub_text.as_ptr(),
                -1,
                &mut sub_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(dc, old_font);
            if !sub_font.is_null() {
                DeleteObject(sub_font);
            }
        } else {
            let mut mid_rect = RECT {
                left: text_left,
                top: tile.top,
                right: text_right,
                bottom: tile.bottom,
            };
            DrawTextW(
                dc,
                wide_text.as_ptr(),
                -1,
                &mut mid_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(dc, old_font);
        }
        SetTextColor(dc, old_col);
        SetBkMode(dc, old_mode);
    }
}

unsafe fn toggle_checkbox(hwnd: HWND, cell: *const RefCell<SwitchAnim>) {
    if IsWindowEnabled(hwnd) == 0 {
        return;
    }
    if let Ok(mut anim) = (*cell).try_borrow_mut() {
        anim.bounce.pos = 0.96;
        anim.bounce.vel = 1.9;
        anim.bounce.set_target(1.0);
    }
    let current = SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let next = if current {
        BST_UNCHECKED as usize
    } else {
        BST_CHECKED as usize
    };
    SendMessageW(hwnd, BM_SETCHECK, next, 0);
    let parent = GetParent(hwnd);
    if !parent.is_null() {
        let id = GetDlgCtrlID(hwnd) as u16 as usize;
        SendMessageW(
            parent,
            WM_COMMAND,
            id | ((BN_CLICKED as usize) << 16),
            hwnd as LPARAM,
        );
    }
}

unsafe extern "system" fn checkbox_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = GetPropW(hwnd, ctrl_prop_name().as_ptr()) as *const WndHook<RefCell<SwitchAnim>>;
    if hook.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig = (*hook).orig;
    let cell = &(*hook).data as *const RefCell<SwitchAnim>;
    match message {
        WM_ERASEBKGND => return 1,
        WM_SETTEXT | WM_ENABLE | WM_SETFONT => {
            return silent_call_orig(orig, hwnd, message, wparam, lparam);
        }
        BM_SETCHECK => {
            let res = silent_call_orig(orig, hwnd, message, wparam, lparam);
            let target = if wparam == BST_CHECKED as usize {
                1.0
            } else {
                0.0
            };
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.thumb.set_target(target);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.thumb.snap(target);
                    anim.bounce.snap(1.0);
                }
            }
            InvalidateRect(hwnd, null(), 0);
            return res;
        }
        WM_MOUSEMOVE => {
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                start_leave_tracking(hwnd, &mut anim.tracking);
                if (anim.hover.target - 1.0).abs() > 0.01 {
                    anim.hover.set_target(1.0);
                    if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                        anim.clock.reset();
                        SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                    } else {
                        anim.hover.snap(1.0);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.tracking = false;
                anim.hover.set_target(0.0);
                anim.press.set_target(0.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.hover.snap(0.0);
                    anim.press.snap(0.0);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if IsWindowEnabled(hwnd) != 0 {
                SetFocus(hwnd);
                SetCapture(hwnd);
                if let Ok(mut anim) = (*cell).try_borrow_mut() {
                    anim.press.set_target(1.0);
                    if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                        anim.clock.reset();
                        SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                    } else {
                        anim.press.snap(1.0);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            return 0;
        }
        WM_LBUTTONUP => {
            let had_capture = GetCapture() == hwnd;
            if had_capture {
                ReleaseCapture();
            }
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.press.set_target(0.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.press.snap(0.0);
                }
            }
            if had_capture && IsWindowEnabled(hwnd) != 0 {
                let mut r = RECT::default();
                GetClientRect(hwnd, &mut r);
                let pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                    toggle_checkbox(hwnd, cell);
                }
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_CAPTURECHANGED => {
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.press.set_target(0.0);
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_KEYDOWN if wparam == VK_SPACE as usize => {
            toggle_checkbox(hwnd, cell);
            return 0;
        }
        WM_KEYUP if wparam == VK_SPACE as usize => return 0,
        WM_SETFOCUS | WM_KILLFOCUS => {
            let res = silent_call_orig(orig, hwnd, message, wparam, lparam);
            InvalidateRect(hwnd, null(), 0);
            return res;
        }
        WM_TIMER if wparam == ANIM_TIMER_ID => {
            let mut keep = false;
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                let dt = anim.clock.dt();
                let t_mov = anim.thumb.step(dt, 420.0, 26.0);
                let h_mov = anim.hover.step(dt, 420.0, 28.0);
                let p_mov = anim.press.step(dt, 520.0, 32.0);
                let b_mov = anim.bounce.step(dt, 480.0, 19.0);
                keep = t_mov || h_mov || p_mov || b_mov;
            }
            if !keep {
                KillTimer(hwnd, ANIM_TIMER_ID);
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_PRINTCLIENT => {
            if let Ok(anim) = (*cell).try_borrow() {
                paint_switch_dc(hwnd, wparam as HDC, &anim);
            }
            return 0;
        }
        WM_PAINT => {
            paint_buffered(hwnd, |dc, _| {
                if let Ok(anim) = (*cell).try_borrow() {
                    paint_switch_dc(hwnd, dc, &anim);
                }
            });
            return 0;
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, ANIM_TIMER_ID);
            let _ = uninstall_wnd_hook::<RefCell<SwitchAnim>>(hwnd);
            return CallWindowProcW(orig, hwnd, message, wparam, lparam);
        }
        _ => {}
    }
    CallWindowProcW(orig, hwnd, message, wparam, lparam)
}

// ============================================================================
// 5. Inline Sliding Segmented Capsule Track (2..=4 items) + Popover (>4 items)
// ============================================================================

pub unsafe fn subclass_combo(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let target_h = 34 * dpi / 96;
    SendMessageW(
        hwnd,
        CB_SETITEMHEIGHT,
        (-1isize) as usize,
        (28 * dpi / 96) as isize,
    );
    let cur = SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0) as f32;
    let _ = install_wnd_hook(
        hwnd,
        Some(combo_proc),
        RefCell::new(ComboAnim {
            hover: Spring::new(0.0),
            seg_pos: Spring::new(cur),
            hovered_seg: None,
            open: false,
            tracking: false,
            clock: FrameClock::new(),
        }),
    );
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr) != 0 {
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            (wr.right - wr.left).max(1),
            target_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

unsafe fn paint_segmented_combo(
    hwnd: HWND,
    dc: HDC,
    rect: RECT,
    items: &[String],
    colors: Colors,
    dpi: i32,
    anim: &ComboAnim,
) {
    let px = |v: i32| v * dpi / 96;
    let enabled = IsWindowEnabled(hwnd) != 0;
    let focused = GetFocus() == hwnd;
    let h = (rect.bottom - rect.top).max(2);
    let w = (rect.right - rect.left).max(2);
    let n = items.len();

    let track_fill = if colors.high_contrast {
        colors.canvas
    } else if colors.dark {
        rgb(21, 22, 25) // #151619 recessed track
    } else {
        rgb(230, 232, 238)
    };
    let track_rim = if focused {
        colors.accent
    } else if colors.dark && !colors.high_contrast {
        rgb(45, 47, 54) // #2D2F36
    } else {
        colors.border
    };
    rounded(dc, rect, h, track_fill, Some(track_rim));

    let pad = px(3).max(2);
    let inner_w = (w - pad * 2).max(n as i32);
    let seg_w = inner_w as f32 / (n as f32);

    // Subtle hover highlight on non-active segment
    if enabled {
        if let Some(h_idx) = anim.hovered_seg.filter(|&i| i < n) {
            let dist = (anim.seg_pos.pos - h_idx as f32).abs();
            if dist > 0.35 {
                let hx = rect.left as f32 + pad as f32 + h_idx as f32 * seg_w;
                let h_rect = RECT {
                    left: hx.round() as i32,
                    top: rect.top + pad,
                    right: (hx + seg_w).round() as i32,
                    bottom: rect.bottom - pad,
                };
                let hover_fill = if colors.dark {
                    rgb(33, 35, 41)
                } else {
                    rgb(238, 240, 245)
                };
                rounded(dc, h_rect, h - pad * 2, hover_fill, None);
            }
        }
    }

    // Subtle hairline dividers between inactive segments
    let div_col = if colors.dark {
        rgb(38, 40, 46)
    } else {
        rgb(214, 217, 225)
    };
    for i in 1..n {
        if (anim.seg_pos.pos - (i as f32 - 0.5)).abs() > 0.65 {
            let x = (rect.left as f32 + pad as f32 + i as f32 * seg_w).round() as i32;
            super::stroke(dc, (x, rect.top + px(8)), (x, rect.bottom - px(8)), 1, div_col);
        }
    }

    // 120Hz Sliding Pearl White Active Pill
    let clamped_pos = anim.seg_pos.pos.clamp(0.0, (n - 1) as f32);
    let pill_x = rect.left as f32 + pad as f32 + clamped_pos * seg_w;
    let pill_rect = RECT {
        left: pill_x.round() as i32,
        top: rect.top + pad,
        right: (pill_x + seg_w).round() as i32,
        bottom: rect.bottom - pad,
    };
    let pill_fill = if !enabled {
        colors.selected
    } else {
        colors.accent // Pearl White #F2F2F5 in dark, #18191C in light
    };
    rounded(dc, pill_rect, (h - pad * 2).max(2), pill_fill, None);

    // Draw segment labels with smooth color interpolation
    let base_font = control_font(hwnd);
    let bold_face = crate::window::wide("Microsoft YaHei UI");
    let bold_font = CreateFontW(
        -(13 * dpi / 96).max(10),
        0,
        0,
        0,
        FW_SEMIBOLD as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        bold_face.as_ptr(),
    );
    let old_mode = SetBkMode(dc, TRANSPARENT as i32);
    let old_font = SelectObject(dc, base_font);
    let old_col = GetTextColor(dc);

    for (i, raw) in items.iter().enumerate() {
        let active_weight = (1.0 - (clamped_pos - i as f32).abs()).clamp(0.0, 1.0);
        let inactive_ink = if enabled {
            colors.muted
        } else {
            lerp_color(colors.muted, track_fill, 0.4)
        };
        let active_ink = if enabled {
            colors.on_accent
        } else {
            colors.muted
        };
        let seg_ink = lerp_color(inactive_ink, active_ink, active_weight);
        SetTextColor(dc, seg_ink);
        if active_weight > 0.55 && !bold_font.is_null() {
            SelectObject(dc, bold_font);
        } else {
            SelectObject(dc, base_font);
        }
        let sx = rect.left as f32 + pad as f32 + i as f32 * seg_w;
        let mut s_rect = RECT {
            left: sx.round() as i32 + px(2),
            top: rect.top,
            right: (sx + seg_w).round() as i32 - px(2),
            bottom: rect.bottom,
        };
        let label = compact_segment_label(raw);
        let wide_label: Vec<u16> = label.encode_utf16().chain([0]).collect();
        DrawTextW(
            dc,
            wide_label.as_ptr(),
            -1,
            &mut s_rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    SelectObject(dc, old_font);
    SetTextColor(dc, old_col);
    SetBkMode(dc, old_mode);
    if !bold_font.is_null() {
        DeleteObject(bold_font);
    }
}

unsafe fn paint_combo_dc(hwnd: HWND, dc: HDC, anim: &ComboAnim) {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let dark = Appearance::load().dark();
    let colors = Colors::load(dark);
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    let px = |v: i32| v * dpi / 96;
    let (brush, bg_col) = query_parent_surface(hwnd, dc, WM_CTLCOLORSTATIC, colors.card);
    if !brush.is_null() {
        FillRect(dc, &rect, brush);
    } else {
        let b = CreateSolidBrush(bg_col);
        FillRect(dc, &rect, b);
        DeleteObject(b);
    }

    let (items, _) = combo_items(hwnd);
    if uses_segmented_track(&items, w * 96 / dpi) {
        paint_segmented_combo(hwnd, dc, rect, &items, colors, dpi, anim);
        return;
    }

    let enabled = IsWindowEnabled(hwnd) != 0;
    let focused = GetFocus() == hwnd || anim.open;
    let hov = anim.hover.pos.clamp(0.0, 1.0);

    let base_fill = if !enabled {
        lerp_color(colors.rail_light, bg_col, 0.45)
    } else if anim.open {
        colors.selected
    } else {
        let hover_fill = if colors.dark {
            rgb(52, 55, 64)
        } else {
            rgb(228, 231, 238)
        };
        lerp_color(colors.rail_light, hover_fill, hov)
    };
    let rim = if !enabled {
        colors.border
    } else if focused {
        colors.accent
    } else if colors.dark && !colors.high_contrast {
        rgb(61, 64, 72)
    } else {
        colors.border
    };

    rounded(dc, rect, h.min(px(17)).max(6), base_fill, Some(rim));

    let ink = if enabled { colors.ink } else { colors.muted };
    if items.len() > 1 {
        let chevron_col = if enabled {
            if focused || hov > 0.3 {
                colors.ink
            } else {
                colors.muted
            }
        } else {
            colors.muted
        };
        let chev_cx = (rect.right - px(15)) as f32;
        let chev_cy = (rect.top + rect.bottom) as f32 * 0.5;
        let chev_sz = (4.2 * dpi as f32 / 96.0).max(3.0);
        let chev_th = (1.6 * dpi as f32 / 96.0).max(1.2);
        if anim.open {
            aa_line(
                dc,
                (chev_cx - chev_sz, chev_cy + chev_sz * 0.45),
                (chev_cx, chev_cy - chev_sz * 0.55),
                chev_th,
                chevron_col,
            );
            aa_line(
                dc,
                (chev_cx, chev_cy - chev_sz * 0.55),
                (chev_cx + chev_sz, chev_cy + chev_sz * 0.45),
                chev_th,
                chevron_col,
            );
        } else {
            chevron_down(dc, chev_cx, chev_cy, chev_sz, chev_th, chevron_col);
        }
    } else {
        // Single-item pill (e.g. "自动选择"): subtle emerald indicator dot instead of a dropdown arrow!
        dot(
            dc,
            rect.right - px(14),
            (rect.top + rect.bottom) / 2,
            px(3).max(2),
            if enabled { colors.online } else { colors.muted },
        );
    }

    let text = combo_selected_text(hwnd);
    if !text.is_empty() && rect.right - rect.left > px(36) {
        let mut text_rect = RECT {
            left: rect.left + px(13),
            top: rect.top,
            right: rect.right - px(26),
            bottom: rect.bottom,
        };
        let old_font = SelectObject(dc, control_font(hwnd));
        let old_mode = SetBkMode(dc, TRANSPARENT as i32);
        let old_col = SetTextColor(dc, ink);
        let wide_text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        DrawTextW(
            dc,
            wide_text.as_ptr(),
            -1,
            &mut text_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SetTextColor(dc, old_col);
        SetBkMode(dc, old_mode);
        SelectObject(dc, old_font);
    }
}

unsafe fn notify_combo_selchange(hwnd: HWND, idx: usize) {
    SendMessageW(hwnd, CB_SETCURSEL, idx, 0);
    InvalidateRect(hwnd, null(), 0);
    let parent = GetParent(hwnd);
    if !parent.is_null() {
        let id = GetDlgCtrlID(hwnd) as u16 as usize;
        SendMessageW(
            parent,
            WM_COMMAND,
            id | ((CBN_SELCHANGE as usize) << 16),
            hwnd as LPARAM,
        );
    }
}

unsafe fn activate_combo_popover(hwnd: HWND, cell: *const RefCell<ComboAnim>) {
    if IsWindowEnabled(hwnd) == 0 {
        return;
    }
    let (items, active) = combo_items(hwnd);
    if items.len() <= 1 {
        return;
    }
    SetFocus(hwnd);
    if let Ok(mut anim) = (*cell).try_borrow_mut() {
        if anim.open {
            return;
        }
        anim.open = true;
    }
    InvalidateRect(hwnd, null(), 0);
    UpdateWindow(hwnd);

    let mut anchor = RECT::default();
    GetWindowRect(hwnd, &mut anchor);
    let chosen = super::popovers::open_popover_menu(
        hwnd,
        anchor,
        &items,
        active,
        Appearance::load().dark(),
    );

    if IsWindow(hwnd) == 0 {
        return;
    }
    if let Ok(mut anim) = (*cell).try_borrow_mut() {
        anim.open = false;
        anim.hover.snap(0.0);
        anim.tracking = false;
    }
    InvalidateRect(hwnd, null(), 0);

    if let Some(idx) = chosen {
        if Some(idx) != active {
            notify_combo_selchange(hwnd, idx);
        }
    }
}

unsafe fn step_combo_selection(hwnd: HWND, delta: isize) {
    let count = SendMessageW(hwnd, CB_GETCOUNT, 0, 0);
    if count <= 0 {
        return;
    }
    let cur = SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0);
    let next = (cur + delta).clamp(0, count - 1);
    if next != cur {
        notify_combo_selchange(hwnd, next as usize);
    }
}

unsafe extern "system" fn combo_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = GetPropW(hwnd, ctrl_prop_name().as_ptr()) as *const WndHook<RefCell<ComboAnim>>;
    if hook.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let orig = (*hook).orig;
    let cell = &(*hook).data as *const RefCell<ComboAnim>;
    match message {
        WM_ERASEBKGND => return 1,
        WM_NCPAINT => return 0,
        WM_WINDOWPOSCHANGING => {
            let wp = lparam as *mut WINDOWPOS;
            if !wp.is_null() && ((*wp).flags & SWP_NOSIZE == 0) {
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                (*wp).cy = 34 * dpi / 96;
            }
            return 0;
        }
        CB_SETCURSEL => {
            let res = silent_call_orig(orig, hwnd, message, wparam, lparam);
            let cur = SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0) as f32;
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.seg_pos.set_target(cur);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.seg_pos.snap(cur);
                }
            }
            InvalidateRect(hwnd, null(), 0);
            return res;
        }
        CB_ADDSTRING | CB_RESETCONTENT | WM_ENABLE => {
            return silent_call_orig(orig, hwnd, message, wparam, lparam);
        }
        WM_SETFONT => {
            let res = silent_call_orig(orig, hwnd, message, wparam, lparam);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            SendMessageW(
                hwnd,
                CB_SETITEMHEIGHT,
                (-1isize) as usize,
                (28 * dpi / 96) as isize,
            );
            return res;
        }
        WM_MOUSEMOVE => {
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            let w = (r.right - r.left).max(1);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let (items, _) = combo_items(hwnd);
            let x = (lparam as i16) as i32;
            let seg = if uses_segmented_track(&items, w * 96 / dpi) {
                Some(((x.clamp(0, w - 1) as usize) * items.len()) / (w as usize))
            } else {
                None
            };
            let mut repaint_now = false;
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                start_leave_tracking(hwnd, &mut anim.tracking);
                if anim.hovered_seg != seg {
                    anim.hovered_seg = seg;
                    repaint_now = true;
                }
                if (anim.hover.target - 1.0).abs() > 0.01 {
                    anim.hover.set_target(1.0);
                    if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                        anim.clock.reset();
                        SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                    } else {
                        anim.hover.snap(1.0);
                        repaint_now = true;
                    }
                }
            }
            if repaint_now {
                InvalidateRect(hwnd, null(), 0);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                anim.tracking = false;
                anim.hovered_seg = None;
                anim.hover.set_target(0.0);
                if IsWindowVisible(hwnd) != 0 && animations_enabled() {
                    anim.clock.reset();
                    SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
                } else {
                    anim.hover.snap(0.0);
                }
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if IsWindowEnabled(hwnd) == 0 {
                return 0;
            }
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            let w = (r.right - r.left).max(1);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let (items, active) = combo_items(hwnd);
            if uses_segmented_track(&items, w * 96 / dpi) {
                SetFocus(hwnd);
                let x = ((lparam as i16) as i32).clamp(0, w - 1) as usize;
                let idx = (x * items.len() / (w as usize)).min(items.len() - 1);
                if Some(idx) != active {
                    notify_combo_selchange(hwnd, idx);
                }
            } else {
                activate_combo_popover(hwnd, cell);
            }
            return 0;
        }
        WM_KEYDOWN => match wparam as u16 {
            VK_LEFT | VK_UP => {
                step_combo_selection(hwnd, -1);
                return 0;
            }
            VK_RIGHT | VK_DOWN => {
                step_combo_selection(hwnd, 1);
                return 0;
            }
            VK_SPACE | VK_F4 | VK_RETURN => {
                let mut r = RECT::default();
                GetClientRect(hwnd, &mut r);
                let w = (r.right - r.left).max(1);
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                let (items, _) = combo_items(hwnd);
                if uses_segmented_track(&items, w * 96 / dpi) {
                    let next = (SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0) as usize + 1)
                        % items.len().max(1);
                    notify_combo_selchange(hwnd, next);
                } else {
                    activate_combo_popover(hwnd, cell);
                }
                return 0;
            }
            _ => {}
        },
        WM_SYSKEYDOWN if wparam as u16 == VK_DOWN => {
            activate_combo_popover(hwnd, cell);
            return 0;
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let res = silent_call_orig(orig, hwnd, message, wparam, lparam);
            InvalidateRect(hwnd, null(), 0);
            return res;
        }
        WM_TIMER if wparam == ANIM_TIMER_ID => {
            let mut keep = false;
            if let Ok(mut anim) = (*cell).try_borrow_mut() {
                let dt = anim.clock.dt();
                let h_mov = anim.hover.step(dt, 420.0, 28.0);
                let s_mov = anim.seg_pos.step(dt, 460.0, 30.0);
                keep = h_mov || s_mov;
            }
            if !keep {
                KillTimer(hwnd, ANIM_TIMER_ID);
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_PRINTCLIENT => {
            if let Ok(anim) = (*cell).try_borrow() {
                paint_combo_dc(hwnd, wparam as HDC, &anim);
            }
            return 0;
        }
        WM_PAINT => {
            paint_buffered(hwnd, |dc, _| {
                if let Ok(anim) = (*cell).try_borrow() {
                    paint_combo_dc(hwnd, dc, &anim);
                }
            });
            return 0;
        }
        WM_NCDESTROY => {
            KillTimer(hwnd, ANIM_TIMER_ID);
            let _ = uninstall_wnd_hook::<RefCell<ComboAnim>>(hwnd);
            return CallWindowProcW(orig, hwnd, message, wparam, lparam);
        }
        _ => {}
    }
    CallWindowProcW(orig, hwnd, message, wparam, lparam)
}

/// Automatically installs modern subclasses onto all child controls of a dialog or panel.
pub unsafe fn install_modern_controls(parent: HWND) {
    let mut child = GetWindow(parent, GW_CHILD);
    while !child.is_null() {
        subclass_any_control(child);
        child = GetWindow(child, GW_HWNDNEXT);
    }
}

pub unsafe fn subclass_any_control(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let mut class_buf = [0u16; 32];
    let len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class_buf[..len]);
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if class.eq_ignore_ascii_case("Static") {
        subclass_static(hwnd);
    } else if class.eq_ignore_ascii_case("ComboBox") {
        subclass_combo(hwnd);
    } else if class.eq_ignore_ascii_case("Edit") {
        if style & (ES_MULTILINE as u32) == 0 {
            subclass_edit(hwnd);
        }
    } else if class.eq_ignore_ascii_case("Button") {
        let btn_type = style & 0x0f;
        if btn_type == BS_AUTOCHECKBOX as u32 || btn_type == BS_CHECKBOX as u32 {
            subclass_checkbox(hwnd);
        } else if btn_type == BS_OWNERDRAW as u32 {
            subclass_owner_button(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::wide;
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    #[test]
    fn segmented_combobox_and_bento_checkbox_preserve_win32_messages_and_selection() {
        unsafe {
            let parent = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("ControlsFixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                600,
                400,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!parent.is_null());

            let combo = CreateWindowExW(
                0,
                wide("COMBOBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST as u32,
                20,
                20,
                280,
                160,
                parent,
                201usize as *mut c_void,
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!combo.is_null());
            subclass_combo(combo);
            for label in ["自动", "H.264", "HEVC", "AV1"] {
                SendMessageW(combo, CB_ADDSTRING, 0, wide(label).as_ptr() as LPARAM);
            }
            SendMessageW(combo, CB_SETCURSEL, 0, 0);

            let mut rc = RECT::default();
            GetClientRect(combo, &mut rc);
            assert!(
                rc.bottom - rc.top >= 30,
                "closed segmented combobox client height ({}) must fit 34px pill track",
                rc.bottom - rc.top
            );

            // Click segment index 2 ("HEVC")
            let seg2_x = ((rc.right - rc.left) * 5 / 8) as u16 as usize;
            let seg_y = ((rc.bottom - rc.top) / 2) as u16 as usize;
            SendMessageW(combo, WM_LBUTTONDOWN, 1, (seg2_x | (seg_y << 16)) as LPARAM);
            assert_eq!(SendMessageW(combo, CB_GETCURSEL, 0, 0), 2);

            // Bento checkbox tile click & BM_GETCHECK roundtrip
            let tile = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("HDR").as_ptr(),
                WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX as u32,
                20,
                80,
                180,
                54,
                parent,
                202usize as *mut c_void,
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!tile.is_null());
            subclass_checkbox(tile);
            assert_eq!(SendMessageW(tile, BM_GETCHECK, 0, 0), 0);
            let click_lp = (20usize | (20usize << 16)) as LPARAM;
            SendMessageW(tile, WM_LBUTTONDOWN, 1, click_lp);
            SendMessageW(tile, WM_LBUTTONUP, 0, click_lp);
            assert_eq!(SendMessageW(tile, BM_GETCHECK, 0, 0), 1);

            DestroyWindow(parent);
        }
    }
}
