#[cfg(windows)]
use crate::windows_bridge_policy::display_menu_payload;
#[cfg(not(windows))]
fn display_menu_payload(line: &[u8]) -> Option<&[u8]> {
    let text = std::str::from_utf8(line).ok()?.trim();
    if !text.starts_with('{') || !text.ends_with('}') {
        return None;
    }
    if !text.contains("\"command\":\"displayMenuSnapshot\"")
        || !text.contains("\"protocolVersion\":1")
    {
        return None;
    }
    let marker = "\"data\":\"";
    let start = text.find(marker)? + marker.len();
    let rest = &text.as_bytes()[start..];
    let end = rest.iter().position(|&b| b == b'"')?;
    let data = &rest[..end];
    (data.len() <= 55_000).then_some(data)
}
#[cfg(target_os = "windows")]
use std::{cell::Cell, ptr::null_mut};
use std::{
    ffi::{c_char, c_void, CStr},
    slice,
    sync::atomic::{AtomicI32, Ordering::Relaxed},
    sync::Mutex,
};

const WIDTH: i32 = 316;
const HEIGHT: i32 = 42;
const BUTTONS: [(i32, i32, &str, &str); 2] = [
    (85, 206, "Stream controls", "串流控制"),
    (212, 308, "Disconnect", "断开串流"),
];
const SIZE_EDGES: [i32; 4] = [1280, 1920, 2560, 3840];
const FRAME_RATES: [i32; 8] = [24, 30, 45, 60, 90, 120, 144, 165];
const BITRATES: [i32; 10] = [
    2000, 5000, 8000, 10000, 15000, 20000, 35000, 50000, 80000, 100000,
];

#[allow(dead_code)]
const TOGGLE_FULLSCREEN: i32 = 1;
#[allow(dead_code)]
const TOGGLE_STATS: i32 = 2;
#[allow(dead_code)]
const TOGGLE_MUTE: i32 = 3;
#[allow(dead_code)]
const MINIMIZE: i32 = 4;
#[allow(dead_code)]
const TOGGLE_CURSOR: i32 = 5;
const DISPLAY_MODE: i32 = 6;
const BITRATE: i32 = 7;
const DISCONNECT: i32 = 8;
const TOGGLE_MICROPHONE: i32 = 9;
pub(crate) const TOGGLE_COMPACT: i32 = 10;
const COMPACT_MENU_ITEM: usize = 43;
pub(crate) const TOGGLE_VIEW_ONLY: i32 = 11;
const VIEW_ONLY_MENU_ITEM: usize = 44;

const DISPLAY_PENDING: i32 = 1;
const DISPLAY_APPLIED: i32 = 2;
const DISPLAY_FAILED: i32 = 3;
const REFRESH_DISPLAY_MENU: i32 = -1;
const FIRST_DISPLAY_TOKEN: i32 = 1000;
const MAX_DISPLAY_ITEMS: usize = 128;
const MAX_DISPLAY_TITLE_BYTES: usize = 160;
static DISPLAY_REQUEST: AtomicI32 = AtomicI32::new(0);
static DISPLAY_STATUS: AtomicI32 = AtomicI32::new(0);
static DISPLAY_ITEMS: Mutex<Vec<DisplayItem>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, Eq, PartialEq)]
struct DisplayItem {
    token: i32,
    desktop: bool,
    current: bool,
    title: String,
}

fn parse_display_items(payload: &[u8]) -> Option<Vec<DisplayItem>> {
    let mut items = Vec::new();
    if payload.is_empty() {
        return Some(items);
    }
    for row in std::str::from_utf8(payload).ok()?.split(';') {
        let [token, kind, current, title] = row.split(',').collect::<Vec<_>>().try_into().ok()?;
        let token: i32 = token.parse().ok()?;
        if token < FIRST_DISPLAY_TOKEN
            || items.len() >= MAX_DISPLAY_ITEMS
            || items.iter().any(|item: &DisplayItem| item.token == token)
            || title.is_empty()
            || title.len() > MAX_DISPLAY_TITLE_BYTES * 2
            || title.len() % 2 != 0
            || !title.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        let bytes = (0..title.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&title[index..index + 2], 16).ok())
            .collect::<Option<Vec<_>>>()?;
        let title = String::from_utf8(bytes).ok()?;
        if title.trim().is_empty() || title.chars().any(char::is_control) {
            return None;
        }
        items.push(DisplayItem {
            token,
            desktop: match kind {
                "1" => false,
                "2" => true,
                _ => return None,
            },
            current: match current {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            title,
        });
    }
    Some(items)
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::*;

    #[repr(C)]
    pub(super) struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    pub(super) struct BitmapInfo {
        pub size: u32,
        pub width: i32,
        pub height: i32,
        pub planes: u16,
        pub bits_per_pixel: u16,
        pub compression: u32,
        pub image_size: u32,
        pub horizontal_resolution: i32,
        pub vertical_resolution: i32,
        pub colors_used: u32,
        pub important_colors: u32,
        pub first_color: u32,
    }

    pub(super) type Handle = *mut c_void;
    pub(super) type MenuTick = unsafe extern "C" fn(*mut c_void) -> bool;
    pub(super) type TimerProc = unsafe extern "system" fn(Handle, u32, usize, u32);

    thread_local! {
        pub(super) static MENU_TICK: Cell<Option<(MenuTick, *mut c_void)>> = const { Cell::new(None) };
    }

    #[repr(C)]
    pub(super) struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub(super) fn CreateCompatibleDC(dc: Handle) -> Handle;
        pub(super) fn CreateDIBSection(
            dc: Handle,
            info: *const BitmapInfo,
            usage: u32,
            pixels: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        pub(super) fn SelectObject(dc: Handle, object: Handle) -> Handle;
        pub(super) fn GetStockObject(index: i32) -> Handle;
        pub(super) fn SetBkMode(dc: Handle, mode: i32) -> i32;
        pub(super) fn SetTextColor(dc: Handle, color: u32) -> u32;
        pub(super) fn GdiFlush() -> i32;
        pub(super) fn DeleteObject(object: Handle) -> i32;
        pub(super) fn DeleteDC(dc: Handle) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        pub(super) fn DrawTextW(
            dc: Handle,
            text: *const u16,
            count: i32,
            rect: *mut Rect,
            format: u32,
        ) -> i32;
        pub(super) fn CreatePopupMenu() -> Handle;
        pub(super) fn DestroyMenu(menu: Handle) -> i32;
        pub(super) fn AppendMenuW(menu: Handle, flags: u32, item: usize, text: *const u16) -> i32;
        pub(super) fn TrackPopupMenuEx(
            menu: Handle,
            flags: u32,
            x: i32,
            y: i32,
            window: Handle,
            params: Handle,
        ) -> u32;
        pub(super) fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
        pub(super) fn ClientToScreen(window: Handle, point: *mut Point) -> i32;
        pub(super) fn SetForegroundWindow(window: Handle) -> i32;
        pub(super) fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize)
            -> i32;
        pub(super) fn SetTimer(
            window: Handle,
            id: usize,
            interval_ms: u32,
            callback: Option<TimerProc>,
        ) -> usize;
        pub(super) fn KillTimer(window: Handle, id: usize) -> i32;
        pub(super) fn EndMenu() -> i32;
    }

    pub(super) unsafe extern "system" fn menu_timer_tick(_: Handle, _: u32, _: usize, _: u32) {
        if let Some((tick, context)) = MENU_TICK.get() {
            if !tick(context) {
                EndMenu();
            }
        }
    }

    pub(super) struct Menu(pub(super) Handle);

    impl Menu {
        pub(super) fn new() -> Option<Self> {
            let handle = unsafe { CreatePopupMenu() };
            (!handle.is_null()).then_some(Self(handle))
        }

        pub(super) fn append(&self, flags: u32, item: usize, text: &str) -> bool {
            let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
            unsafe { AppendMenuW(self.0, flags, item, text.as_ptr()) != 0 }
        }

        pub(super) fn submenu(&self, menu: Self, label: &str) {
            // The parent owns an attached submenu and will destroy it.
            if self.append(0x10, menu.0 as usize, label) {
                std::mem::forget(menu);
            }
        }
    }

    impl Drop for Menu {
        fn drop(&mut self) {
            unsafe { DestroyMenu(self.0) };
        }
    }
}

#[cfg(target_os = "windows")]
use win32::*;
#[cfg(not(target_os = "windows"))]
type Handle = *mut c_void;
#[cfg(not(target_os = "windows"))]
type MenuTick = unsafe extern "C" fn(*mut c_void) -> bool;

#[repr(C)]
pub struct MenuState {
    pub(crate) chinese: bool,
    pub(crate) fullscreen: bool,
    pub(crate) stats: bool,
    pub(crate) muted: bool,
    pub(crate) local_cursor_available: bool,
    pub(crate) live_display: bool,
    pub(crate) ceiling_kbps: i32,
    pub(crate) requested_kbps: i32,
    pub(crate) applied_kbps: i32,
    pub(crate) can_restore_auto: bool,
    pub(crate) auto_active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MenuAction {
    pub(crate) kind: i32,
    pub(crate) value: i32,
}

fn menu_action(id: usize) -> MenuAction {
    let (kind, value) = match id {
        1..=5 => (id as i32, 0),
        8 => (DISCONNECT, 0),
        9 => (TOGGLE_MICROPHONE, 0),
        10..=13 => (DISPLAY_MODE, -SIZE_EDGES[id - 10]),
        20..=27 => (DISPLAY_MODE, FRAME_RATES[id - 20]),
        30 => (BITRATE, 0),
        31..=40 => (BITRATE, BITRATES[id - 31]),
        41 => (BITRATE, -1),
        42 => (DISPLAY_MODE, REFRESH_DISPLAY_MENU),
        COMPACT_MENU_ITEM => (TOGGLE_COMPACT, 0),
        VIEW_ONLY_MENU_ITEM => (TOGGLE_VIEW_ONLY, 0),
        id if (FIRST_DISPLAY_TOKEN as usize..=i32::MAX as usize).contains(&id) => {
            (DISPLAY_MODE, id as i32)
        }
        _ => return MenuAction::default(),
    };
    MenuAction { kind, value }
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_reset() {
    DISPLAY_REQUEST.store(0, Relaxed);
    DISPLAY_STATUS.store(0, Relaxed);
    DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

/// Installs one complete snapshot from the owner of the local engine pipe.
/// `data` must point to a readable buffer of `len` bytes for this call.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_display_menu_update(data: *const u8, len: usize) -> bool {
    if data.is_null() || len == 0 || len > 65_536 {
        return false;
    }
    let Some(items) =
        display_menu_payload(slice::from_raw_parts(data, len)).and_then(parse_display_items)
    else {
        return false;
    };
    *DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = items;
    true
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_queue(value: i32) {
    if (SIZE_EDGES.iter().any(|&edge| value == -edge)
        || FRAME_RATES.contains(&value)
        || value == REFRESH_DISPLAY_MENU
        || value >= FIRST_DISPLAY_TOKEN)
        && DISPLAY_STATUS.swap(DISPLAY_PENDING, Relaxed) != DISPLAY_PENDING
    {
        DISPLAY_REQUEST.store(value, Relaxed);
    }
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_take() -> i32 {
    DISPLAY_REQUEST.swap(0, Relaxed)
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_finish(applied: bool) -> bool {
    DISPLAY_STATUS
        .compare_exchange(
            DISPLAY_PENDING,
            if applied {
                DISPLAY_APPLIED
            } else {
                DISPLAY_FAILED
            },
            Relaxed,
            Relaxed,
        )
        .is_ok()
}

/// Opens the native menu on the stream window thread. The window handle must
/// remain valid for the duration of the menu, and state must be readable.
/// A supplied callback and its context must remain valid until this call returns.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_menu_show(
    window: Handle,
    state: *const MenuState,
    tick: Option<MenuTick>,
    context: *mut c_void,
) -> MenuAction {
    #[cfg(target_os = "windows")]
    {
        show_menu(window, state, tick, context, None, None, None, None)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, state, tick, context);
        MenuAction::default()
    }
}

#[cfg(target_os = "windows")]
pub(crate) struct MicrophoneMenu<'a> {
    pub enabled: bool,
    pub waiting: bool,
    pub detail: &'a str,
}

#[cfg(target_os = "windows")]
pub(crate) unsafe fn native_menu(
    window: Handle,
    state: &MenuState,
    anchor: (i32, i32),
    microphone: Option<MicrophoneMenu<'_>>,
    compact: Option<bool>,
    view_only: Option<bool>,
) -> MenuAction {
    show_menu(
        window,
        state,
        None,
        null_mut(),
        Some(anchor),
        microphone,
        compact,
        view_only,
    )
}

#[cfg(target_os = "windows")]
unsafe fn show_menu(
    window: Handle,
    state: *const MenuState,
    tick: Option<MenuTick>,
    context: *mut c_void,
    anchor: Option<(i32, i32)>,
    microphone: Option<MicrophoneMenu<'_>>,
    compact: Option<bool>,
    view_only: Option<bool>,
) -> MenuAction {
    let (Some(state), Some(menu)) = (state.as_ref(), Menu::new()) else {
        return MenuAction::default();
    };
    const DISABLED: u32 = 1;
    const CHECKED: u32 = 8;
    const SEPARATOR: u32 = 0x800;
    let local = |en, zh| if state.chinese { zh } else { en };
    let checked = |active| if active { CHECKED } else { 0 };
    let desktop_status = DISPLAY_STATUS.load(Relaxed);
    if state.live_display {
        let disabled = if desktop_status == DISPLAY_PENDING {
            DISABLED
        } else {
            0
        };
        let items = DISPLAY_ITEMS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let has_desktop_resolutions = items.iter().any(|item| item.desktop);
        if has_desktop_resolutions {
            if let Some(choices) = Menu::new() {
                for item in items.iter().filter(|item| item.desktop) {
                    let flags = if item.current {
                        CHECKED | DISABLED
                    } else {
                        disabled
                    };
                    choices.append(flags, item.token as usize, &item.title.replace('&', "&&"));
                }
                menu.submenu(choices, local("Resolution", "分辨率"));
            }
        } else if let Some(sizes) = Menu::new() {
            for (index, edge) in SIZE_EDGES.iter().enumerate() {
                sizes.append(
                    disabled,
                    10 + index,
                    &format!("{edge} px {}", local("long edge", "长边")),
                );
            }
            menu.submenu(sizes, local("Resolution", "分辨率"));
        }
        if let Some(rates) = Menu::new() {
            for (index, rate) in FRAME_RATES.iter().enumerate() {
                rates.append(disabled, 20 + index, &format!("{rate} FPS"));
            }
            menu.submenu(rates, local("Frame rate", "帧率"));
        }
        if items.iter().any(|item| !item.desktop) {
            if let Some(choices) = Menu::new() {
                for item in items.iter().filter(|item| !item.desktop) {
                    let flags = if item.current {
                        CHECKED | DISABLED
                    } else {
                        disabled
                    };
                    choices.append(flags, item.token as usize, &item.title.replace('&', "&&"));
                }
                menu.submenu(choices, local("Capture display", "切换显示器"));
            }
        }
        menu.append(disabled, 42, local("Refresh displays", "刷新显示器列表"));
        let status = match desktop_status {
            DISPLAY_PENDING => local("Applying display settings…", "正在应用显示设置…"),
            DISPLAY_APPLIED => local("Display settings confirmed by host", "主机已确认显示设置"),
            DISPLAY_FAILED => local(
                "Host could not confirm the display change",
                "主机未确认显示设置变更",
            ),
            _ => "",
        };
        if !status.is_empty() {
            menu.append(DISABLED, 0, status);
        }
    }
    if state.ceiling_kbps >= 500 {
        if let Some(quality) = Menu::new() {
            if state.can_restore_auto {
                quality.append(checked(state.auto_active), 30, local("Automatic", "自动"));
                quality.append(SEPARATOR, 0, "");
            }
            for (index, rate) in BITRATES
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, rate)| *rate < state.ceiling_kbps)
            {
                quality.append(
                    checked(!state.auto_active && state.applied_kbps == rate),
                    31 + index,
                    &format!("{} Mbps", rate / 1000),
                );
            }
            quality.append(
                checked(!state.auto_active && state.applied_kbps == state.ceiling_kbps),
                41,
                &format!(
                    "{} ({:.1} Mbps)",
                    local("Session maximum", "会话上限"),
                    f64::from(state.ceiling_kbps) / 1000.0
                ),
            );
            if state.requested_kbps > 0 && state.requested_kbps != state.applied_kbps {
                quality.append(
                    DISABLED,
                    0,
                    &format!(
                        "{} ({:.1} Mbps)",
                        local("Awaiting host confirmation", "等待主机确认"),
                        f64::from(state.requested_kbps) / 1000.0
                    ),
                );
            }
            if state.requested_kbps < 0 {
                quality.append(
                    DISABLED,
                    0,
                    local("Host could not confirm the bitrate", "主机未确认码率变更"),
                );
            }
            menu.submenu(quality, local("Video bitrate", "视频码率"));
        }
    }
    menu.append(SEPARATOR, 0, "");
    menu.append(
        0,
        TOGGLE_FULLSCREEN as usize,
        if state.fullscreen {
            local("Exit full screen", "退出全屏")
        } else {
            local("Full screen", "进入全屏")
        },
    );
    menu.append(
        0,
        MINIMIZE as usize,
        local("Minimize stream window", "最小化串流窗口"),
    );
    if let Some(compact) = compact {
        menu.append(
            checked(compact),
            COMPACT_MENU_ITEM,
            if compact {
                local(
                    "Exit picture-in-picture\tCtrl+Alt+Shift+P",
                    "退出小窗\tCtrl+Alt+Shift+P",
                )
            } else {
                local(
                    "Enter picture-in-picture\tCtrl+Alt+Shift+P",
                    "进入小窗\tCtrl+Alt+Shift+P",
                )
            },
        );
    }
    if let Some(view_only) = view_only {
        menu.append(
            checked(view_only),
            VIEW_ONLY_MENU_ITEM,
            local(
                "View-only mode\tCtrl+Alt+Shift+W",
                "观看模式（仅查看）\tCtrl+Alt+Shift+W",
            ),
        );
    }
    menu.append(
        checked(state.muted),
        TOGGLE_MUTE as usize,
        local("Mute stream audio", "静音串流声音"),
    );
    if let Some(microphone) = microphone {
        menu.append(
            checked(microphone.enabled) | if microphone.waiting { DISABLED } else { 0 },
            TOGGLE_MICROPHONE as usize,
            if microphone.enabled {
                local("Stop sharing microphone", "关闭麦克风")
            } else {
                local("Share microphone", "开启麦克风")
            },
        );
        if !microphone.detail.is_empty() {
            menu.append(DISABLED, 0, &microphone.detail.replace('&', "&&"));
        }
    }
    menu.append(
        checked(state.stats),
        TOGGLE_STATS as usize,
        local("Performance statistics", "性能数据"),
    );
    if state.local_cursor_available {
        menu.append(
            0,
            TOGGLE_CURSOR as usize,
            local("Toggle local cursor", "切换本地鼠标指针"),
        );
    }
    menu.append(SEPARATOR, 0, "");
    menu.append(
        0,
        DISCONNECT as usize,
        local("Disconnect stream", "断开串流"),
    );
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetClientRect(window, &mut rect) == 0 {
        return MenuAction::default();
    }
    let (x, y) = anchor.unwrap_or_else(|| ((rect.right / 2).max(0), HEIGHT));
    let mut point = Point { x, y };
    if ClientToScreen(window, &mut point) == 0 {
        return MenuAction::default();
    }
    // A foreground owner can dismiss the popup with a click outside it.
    SetForegroundWindow(window);
    MENU_TICK.set(tick.map(|callback| (callback, context)));
    // The native menu runs its own message loop. Keep the stream's main-thread
    // renderer active while that loop owns the thread.
    let timer = if tick.is_some() {
        SetTimer(null_mut(), 0, 10, Some(menu_timer_tick))
    } else {
        0
    };
    let selected = TrackPopupMenuEx(menu.0, 0x180 | 0x04, point.x, point.y, window, null_mut());
    if timer != 0 {
        KillTimer(null_mut(), timer);
    }
    MENU_TICK.set(None);
    PostMessageW(window, 0, 0, 0); // WM_NULL lets the owner process the end of the menu loop.
    menu_action(selected as usize)
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_width() -> i32 {
    WIDTH
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_height() -> i32 {
    HEIGHT
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bar_hit(window_width: i32, x: i32, y: i32) -> i32 {
    if window_width < WIDTH || !(5..HEIGHT - 5).contains(&y) {
        return 0;
    }
    let Some(x) = x.checked_sub((window_width - WIDTH) / 2) else {
        return 0;
    };
    BUTTONS
        .iter()
        .position(|&(left, right, _, _)| (left..right).contains(&x))
        .map_or(0, |index| index as i32 + 1)
}

#[cfg(target_os = "windows")]
unsafe fn label(dc: Handle, text: &str, left: i32, right: i32) {
    const DT_CENTER_VCENTER_SINGLELINE_NOPREFIX: u32 = 0x825;
    let mut rect = Rect {
        left,
        top: 0,
        right,
        bottom: HEIGHT,
    };
    let text: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        dc,
        text.as_ptr(),
        text.len() as i32,
        &mut rect,
        DT_CENTER_VCENTER_SINGLELINE_NOPREFIX,
    );
}

#[cfg(not(target_os = "windows"))]
fn draw_software_label(surface: &mut [u32], text: &str, left: i32, right: i32, chinese_style: bool) {
    // Render crisp 3x5 indicator blocks centered in [left, right) using 0xfff3fbf8 so
    // software surfaces on macOS match the Windows palette and distinguish locales.
    const TEXT_COLOR: u32 = 0xfff3fbf8;
    let count = text.chars().count().min(12) as i32;
    if count == 0 {
        return;
    }
    let step = 5;
    let total_w = count * step - 2;
    let start_x = left + ((right - left - total_w) / 2).max(2);
    let start_y = (HEIGHT - 5) / 2;
    for (idx, ch) in text.chars().take(12).enumerate() {
        let gx = start_x + (idx as i32) * step;
        if gx + 3 > right {
            break;
        }
        let pattern: u16 = if chinese_style {
            // Distinct 3x5 pattern for localized labels.
            ((ch as u16) & 0x7fff) | 0b101_111_101_111_101
        } else {
            ((ch as u16) & 0x7fff) | 0b111_100_110_100_111
        };
        for row in 0..5 {
            for col in 0..3 {
                let bit = 1 << (row * 3 + col);
                if (pattern & bit) != 0 {
                    let px = gx + col;
                    let py = start_y + row;
                    if (0..WIDTH).contains(&px) && (0..HEIGHT).contains(&py) {
                        surface[(py * WIDTH + px) as usize] = TEXT_COLOR;
                    }
                }
            }
        }
    }
}

/// Paints a top-down ARGB8888 surface for the active stream renderer.
///
/// # Safety
/// The caller must provide a writable, aligned buffer of at least WIDTH * HEIGHT u32 pixels.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_bar_draw(
    pixels: *mut u32,
    pixel_count: usize,
    chinese: bool,
) -> bool {
    let required = (WIDTH * HEIGHT) as usize;
    if pixels.is_null() || !pixels.is_aligned() || pixel_count < required {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return false;
        }
        let mut bitmap_pixels: *mut c_void = null_mut();
        let info = BitmapInfo {
            size: 40,
            width: WIDTH,
            height: -HEIGHT,
            planes: 1,
            bits_per_pixel: 32,
            compression: 0,
            image_size: 0,
            horizontal_resolution: 0,
            vertical_resolution: 0,
            colors_used: 0,
            important_colors: 0,
            first_color: 0,
        };
        let bitmap = CreateDIBSection(dc, &info, 0, &mut bitmap_pixels, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return false;
        }
        let previous_bitmap = SelectObject(dc, bitmap);
        let previous_font = SelectObject(dc, GetStockObject(17)); // DEFAULT_GUI_FONT
        let bitmap_data = bitmap_pixels.cast::<u32>();
        {
            let surface = slice::from_raw_parts_mut(bitmap_data, required);
            surface.fill(0xff141d1c);
            for (index, &(left, right, _, _)) in BUTTONS.iter().enumerate() {
                let color = if index == 1 { 0xff623635 } else { 0xff2a453f };
                for row in surface
                    .chunks_exact_mut(WIDTH as usize)
                    .skip(5)
                    .take((HEIGHT - 10) as usize)
                {
                    row[left as usize..right as usize].fill(color);
                }
            }
        }

        SetBkMode(dc, 1); // TRANSPARENT
        SetTextColor(dc, 0x00f8fbf3); // GDI COLORREF stores RGB in low-to-high byte order.
        label(dc, "PiuLink", 0, BUTTONS[0].0);
        for &(left, right, english, chinese_label) in &BUTTONS {
            label(
                dc,
                if chinese { chinese_label } else { english },
                left,
                right,
            );
        }
        GdiFlush();

        let output = slice::from_raw_parts_mut(pixels, required);
        let rendered = slice::from_raw_parts(bitmap_data, required);
        for (pixel, &painted) in output.iter_mut().zip(rendered) {
            *pixel = painted | 0xff000000;
        }
        SelectObject(dc, previous_font);
        SelectObject(dc, previous_bitmap);
        DeleteObject(bitmap);
        DeleteDC(dc);
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        let surface = slice::from_raw_parts_mut(pixels, required);
        surface.fill(0xff141d1c);
        for (index, &(left, right, _, _)) in BUTTONS.iter().enumerate() {
            let color = if index == 1 { 0xff623635 } else { 0xff2a453f };
            for row in surface
                .chunks_exact_mut(WIDTH as usize)
                .skip(5)
                .take((HEIGHT - 10) as usize)
            {
                row[left as usize..right as usize].fill(color);
            }
        }
        draw_software_label(surface, "PiuLink", 0, BUTTONS[0].0, false);
        for &(left, right, english, chinese_label) in &BUTTONS {
            draw_software_label(
                surface,
                if chinese { chinese_label } else { english },
                left,
                right,
                chinese,
            );
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct BitrateState {
    pub ceiling_kbps: i32,
    pub requested_kbps: i32,
    pub applied_kbps: i32,
    pub can_restore_auto: bool,
    pub auto_active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ControlState {
    pub chinese: bool,
    pub fullscreen: bool,
    pub stats: bool,
    pub muted: bool,
    pub local_cursor: bool,
    pub local_cursor_available: bool,
    pub compact: bool,
    pub live_display: bool,
    pub disconnect_requested: bool,
    pub mic_state: i32,
}

static BITRATE_STATE: Mutex<BitrateState> = Mutex::new(BitrateState {
    ceiling_kbps: 0,
    requested_kbps: 0,
    applied_kbps: 0,
    can_restore_auto: false,
    auto_active: false,
});

static CONTROL_STATE: Mutex<ControlState> = Mutex::new(ControlState {
    chinese: true,
    fullscreen: false,
    stats: false,
    muted: false,
    local_cursor: false,
    local_cursor_available: true,
    compact: false,
    live_display: false,
    disconnect_requested: false,
    mic_state: 0,
});

static MIC_DETAIL: Mutex<String> = Mutex::new(String::new());

#[no_mangle]
pub extern "C" fn pl_client_stream_display_status() -> i32 {
    DISPLAY_STATUS.load(Relaxed)
}

#[no_mangle]
pub extern "C" fn pl_client_stream_display_item_count() -> usize {
    DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .len()
}

/// Copies a display item at `index` into caller-provided buffers.
/// Returns false if `index` is out of bounds.
#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_display_item_get(
    index: usize,
    token_out: *mut i32,
    desktop_out: *mut bool,
    current_out: *mut bool,
    title_buf: *mut c_char,
    title_buf_len: usize,
) -> bool {
    let items = DISPLAY_ITEMS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(item) = items.get(index) else {
        return false;
    };
    if !token_out.is_null() {
        *token_out = item.token;
    }
    if !desktop_out.is_null() {
        *desktop_out = item.desktop;
    }
    if !current_out.is_null() {
        *current_out = item.current;
    }
    if !title_buf.is_null() && title_buf_len > 0 {
        let bytes = item.title.as_bytes();
        let copy_len = bytes.len().min(title_buf_len - 1);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), title_buf.cast::<u8>(), copy_len);
        *title_buf.add(copy_len) = 0;
    }
    true
}

#[no_mangle]
pub extern "C" fn pl_client_stream_menu_action_from_id(item_id: usize) -> MenuAction {
    menu_action(item_id)
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_bitrate_presets(
    out_kbps: *mut i32,
    max_count: usize,
) -> usize {
    if !out_kbps.is_null() && max_count > 0 {
        let count = BITRATES.len().min(max_count);
        slice::from_raw_parts_mut(out_kbps, count).copy_from_slice(&BITRATES[..count]);
    }
    BITRATES.len()
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bitrate_reset(
    ceiling_kbps: i32,
    can_restore_auto: bool,
    auto_active: bool,
    applied_kbps: i32,
) {
    let mut state = BITRATE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *state = BitrateState {
        ceiling_kbps: ceiling_kbps.max(0),
        requested_kbps: 0,
        applied_kbps: applied_kbps.max(0),
        can_restore_auto,
        auto_active,
    };
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bitrate_set_ceiling(
    ceiling_kbps: i32,
    can_restore_auto: bool,
) {
    let mut state = BITRATE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    state.ceiling_kbps = ceiling_kbps.max(0);
    state.can_restore_auto = can_restore_auto;
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bitrate_request(kbps: i32) -> bool {
    let mut state = BITRATE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if kbps == 0 {
        if !state.can_restore_auto {
            return false;
        }
        state.requested_kbps = 0;
        state.auto_active = true;
        return true;
    }
    let target = if kbps == -1 {
        state.ceiling_kbps
    } else {
        kbps
    };
    if state.ceiling_kbps < 500 || !(500..=state.ceiling_kbps).contains(&target) {
        return false;
    }
    state.requested_kbps = target;
    state.auto_active = false;
    true
}

#[no_mangle]
pub extern "C" fn pl_client_stream_bitrate_confirm(
    applied_kbps: i32,
    auto_active: bool,
    ok: bool,
) -> bool {
    let mut state = BITRATE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if ok {
        if applied_kbps > 0 {
            state.applied_kbps = applied_kbps;
        }
        state.requested_kbps = 0;
        state.auto_active = auto_active && state.can_restore_auto;
    } else {
        state.requested_kbps = -1;
    }
    ok
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_bitrate_state(out: *mut BitrateState) -> bool {
    if out.is_null() {
        return false;
    }
    *out = *BITRATE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    true
}

#[no_mangle]
pub extern "C" fn pl_client_stream_controls_reset() {
    *CONTROL_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = ControlState {
        chinese: true,
        local_cursor_available: true,
        ..ControlState::default()
    };
    MIC_DETAIL
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_controls_get(out: *mut ControlState) -> bool {
    if out.is_null() {
        return false;
    }
    *out = *CONTROL_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    true
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_controls_set(state: *const ControlState) {
    if let Some(state) = state.as_ref() {
        *CONTROL_STATE
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = *state;
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_controls_set_mic(
    mic_state: i32,
    detail_utf8: *const c_char,
) {
    CONTROL_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .mic_state = mic_state.clamp(0, 4);
    let detail = if detail_utf8.is_null() {
        String::new()
    } else {
        CStr::from_ptr(detail_utf8).to_string_lossy().into_owned()
    };
    *MIC_DETAIL.lock().unwrap_or_else(|error| error.into_inner()) = detail;
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_stream_controls_get_mic_detail(
    buf: *mut c_char,
    buf_len: usize,
) -> usize {
    let detail = MIC_DETAIL.lock().unwrap_or_else(|error| error.into_inner());
    let bytes = detail.as_bytes();
    if !buf.is_null() && buf_len > 0 {
        let copy_len = bytes.len().min(buf_len - 1);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), copy_len);
        *buf.add(copy_len) = 0;
    }
    bytes.len()
}

#[no_mangle]
pub extern "C" fn pl_client_stream_controls_request_disconnect() {
    CONTROL_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .disconnect_requested = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_only_visible_button_rectangles() {
        let left = (1280 - WIDTH) / 2;
        assert_eq!(pl_client_stream_bar_hit(1280, left + 85, 5), 1);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 207, 5), 0);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 212, 36), 2);
        assert_eq!(pl_client_stream_bar_hit(1280, left + 212, 37), 0);
        assert_eq!(pl_client_stream_bar_hit(200, 100, 5), 0);
        assert_eq!(pl_client_stream_bar_hit(1280, i32::MIN, 5), 0);
    }

    #[test]
    fn draws_both_locales_and_leaves_short_buffers_untouched() {
        let len = (WIDTH * HEIGHT) as usize;
        let mut english = vec![0; len];
        let mut chinese = vec![0; len];
        unsafe {
            assert!(!pl_client_stream_bar_draw(
                english.as_mut_ptr(),
                len - 1,
                false
            ));
            assert!(english.iter().all(|&pixel| pixel == 0));
            assert!(pl_client_stream_bar_draw(english.as_mut_ptr(), len, false));
            assert!(pl_client_stream_bar_draw(chinese.as_mut_ptr(), len, true));
        }
        assert_ne!(english, chinese);
        for pixels in [english, chinese] {
            assert!(pixels.iter().all(|pixel| pixel >> 24 == 0xff));
            assert_eq!(pixels[(5 * WIDTH + BUTTONS[0].0) as usize], 0xff2a453f);
            assert_eq!(pixels[(5 * WIDTH + BUTTONS[1].0) as usize], 0xff623635);
            assert!(pixels.contains(&0xfff3fbf8));
        }
    }

    #[test]
    fn maps_display_and_quality_commands_without_aliasing() {
        assert_eq!(
            menu_action(11),
            MenuAction {
                kind: DISPLAY_MODE,
                value: -1920
            }
        );
        assert_eq!(
            menu_action(25),
            MenuAction {
                kind: DISPLAY_MODE,
                value: 120
            }
        );
        assert_eq!(
            menu_action(30),
            MenuAction {
                kind: BITRATE,
                value: 0
            }
        );
        assert_eq!(
            menu_action(41),
            MenuAction {
                kind: BITRATE,
                value: -1
            }
        );
        assert_eq!(menu_action(99), MenuAction::default());
        assert_eq!(
            menu_action(COMPACT_MENU_ITEM),
            MenuAction {
                kind: TOGGLE_COMPACT,
                value: 0
            }
        );
        assert_eq!(
            menu_action(42),
            MenuAction {
                kind: DISPLAY_MODE,
                value: REFRESH_DISPLAY_MENU
            }
        );
        assert_eq!(
            menu_action(1024),
            MenuAction {
                kind: DISPLAY_MODE,
                value: 1024
            }
        );
    }

    #[test]
    fn validates_complete_monitor_snapshots_before_replacing_them() {
        let line = br#"{"command":"displayMenuSnapshot","data":"1000,1,1,E698BEE7A4BAE599A82631;1001,2,0,313932307831303830","protocolVersion":1}"#;
        let items = parse_display_items(display_menu_payload(line).unwrap()).unwrap();
        assert_eq!(
            items[0],
            DisplayItem {
                token: 1000,
                desktop: false,
                current: true,
                title: "显示器&1".to_owned()
            }
        );
        assert_eq!(
            items[1],
            DisplayItem {
                token: 1001,
                desktop: true,
                current: false,
                title: "1920x1080".to_owned()
            }
        );
        assert_eq!(parse_display_items(b""), Some(Vec::new()));
        for malformed in [
            &b"999,1,1,41"[..],
            b"1000,1,2,41",
            b"1000,1,1,4",
            b"1000,1,1,00",
            b"1000,2,0,ff",
            b"1000,1,1,41;1000,2,1,42",
        ] {
            assert_eq!(parse_display_items(malformed), None);
        }
        assert!(display_menu_payload(
            br#"{"command":"displayMenuSnapshot","data":"","protocolVersion":2}"#
        )
        .is_none());
    }

    #[test]
    fn waits_for_host_before_accepting_another_display_request() {
        pl_client_stream_display_reset();
        pl_client_stream_display_queue(-999);
        assert_eq!(pl_client_stream_display_take(), 0);
        pl_client_stream_display_queue(-1920);
        pl_client_stream_display_queue(30);
        assert_eq!(pl_client_stream_display_take(), -1920);
        assert_eq!(pl_client_stream_display_take(), 0);
        pl_client_stream_display_finish(true);
        assert_eq!(DISPLAY_STATUS.load(Relaxed), DISPLAY_APPLIED);
        pl_client_stream_display_queue(60);
        assert_eq!(pl_client_stream_display_take(), 60);
        pl_client_stream_display_finish(false);
        assert_eq!(DISPLAY_STATUS.load(Relaxed), DISPLAY_FAILED);
    }

    #[test]
    fn manages_live_bitrate_state_and_presets() {
        let mut presets = [0i32; 16];
        let count = unsafe { pl_client_stream_bitrate_presets(presets.as_mut_ptr(), presets.len()) };
        assert_eq!(count, BITRATES.len());
        assert_eq!(&presets[..count], &BITRATES);

        pl_client_stream_bitrate_reset(50_000, true, true, 20_000);
        let mut state = BitrateState::default();
        assert!(unsafe { pl_client_stream_bitrate_state(&mut state) });
        assert!(state.auto_active);
        assert_eq!(state.ceiling_kbps, 50_000);

        assert!(!pl_client_stream_bitrate_request(80_000));
        assert!(pl_client_stream_bitrate_request(-1));
        assert!(unsafe { pl_client_stream_bitrate_state(&mut state) });
        assert_eq!(state.requested_kbps, 50_000);
        assert!(!state.auto_active);

        pl_client_stream_bitrate_confirm(50_000, false, true);
        assert!(unsafe { pl_client_stream_bitrate_state(&mut state) });
        assert_eq!(state.applied_kbps, 50_000);
        assert_eq!(state.requested_kbps, 0);

        assert!(pl_client_stream_bitrate_request(15_000));
        pl_client_stream_bitrate_confirm(0, false, false);
        assert!(unsafe { pl_client_stream_bitrate_state(&mut state) });
        assert_eq!(state.requested_kbps, -1);

        assert!(pl_client_stream_bitrate_request(0));
        assert!(unsafe { pl_client_stream_bitrate_state(&mut state) });
        assert!(state.auto_active);
    }

    #[test]
    fn manages_controls_mic_and_display_item_queries() {
        pl_client_stream_controls_reset();
        let mut state = ControlState::default();
        assert!(unsafe { pl_client_stream_controls_get(&mut state) });
        assert!(state.chinese);
        assert!(state.local_cursor_available);
        assert!(!state.disconnect_requested);

        state.muted = true;
        state.stats = true;
        state.compact = true;
        state.fullscreen = true;
        state.local_cursor = true;
        unsafe { pl_client_stream_controls_set(&state) };

        let detail = b"Mic ready\0";
        unsafe { pl_client_stream_controls_set_mic(2, detail.as_ptr().cast()) };
        let mut buf = [0u8; 32];
        let detail_len =
            unsafe { pl_client_stream_controls_get_mic_detail(buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(detail_len, 9);
        assert_eq!(&buf[..detail_len], b"Mic ready");

        pl_client_stream_controls_request_disconnect();
        let mut updated = ControlState::default();
        assert!(unsafe { pl_client_stream_controls_get(&mut updated) });
        assert!(updated.muted);
        assert!(updated.stats);
        assert!(updated.compact);
        assert!(updated.fullscreen);
        assert!(updated.local_cursor);
        assert_eq!(updated.mic_state, 2);
        assert!(updated.disconnect_requested);

        pl_client_stream_display_reset();
        let line = br#"{"command":"displayMenuSnapshot","data":"1000,1,1,446973706C6179;1001,2,0,313932307831303830","protocolVersion":1}"#;
        assert!(unsafe { pl_client_stream_display_menu_update(line.as_ptr(), line.len()) });
        assert_eq!(pl_client_stream_display_item_count(), 2);
        let mut token = 0;
        let mut desktop = false;
        let mut current = false;
        let mut title = [0u8; 32];
        assert!(unsafe {
            pl_client_stream_display_item_get(
                1,
                &mut token,
                &mut desktop,
                &mut current,
                title.as_mut_ptr().cast(),
                title.len(),
            )
        });
        assert_eq!(token, 1001);
        assert!(desktop);
        assert!(!current);
        assert_eq!(&title[..9], b"1920x1080");
        assert_eq!(pl_client_stream_display_status(), 0);
        assert_eq!(
            pl_client_stream_menu_action_from_id(COMPACT_MENU_ITEM),
            MenuAction {
                kind: TOGGLE_COMPACT,
                value: 0
            }
        );
    }
}
