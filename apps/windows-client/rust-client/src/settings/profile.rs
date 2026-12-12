use crate::{
    profile_settings::StreamExtras,
    window_style::{self as style, Brushes, Colors, Fonts},
};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            BST_CHECKED, DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED,
        },
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::*,
    },
};

use super::{
    dialog_template::{self, Control},
    system::{wide, Appearance},
};

const KEYS: u16 = 611;
const COLOR: u16 = 612;
const DEADZONE: u16 = 613;
const SCALE: u16 = 614;
const GATHER: u16 = 620;
const PERFORMANCE: u16 = 621;
const FRAME_PACING: u16 = 622;
const QUALITY: u16 = 623;
const MUTE: u16 = 624;
const YUV444: u16 = 625;
const MULTI: u16 = 626;
const BACKGROUND: u16 = 627;
const SWAP: u16 = 628;
const VIRTUAL: u16 = 629;
const AUTO_MICROPHONE: u16 = 630;
const SECTION_VIDEO: u16 = 631;
const SECTION_WINDOW: u16 = 632;
const SECTION_INPUT: u16 = 633;

struct Change {
    profile: StreamExtras,
    applied: bool,
    style: Option<(Fonts, Brushes)>,
}

pub(crate) unsafe fn edit_profile(owner: HWND, extras: &StreamExtras) -> Option<StreamExtras> {
    let mut change = Change {
        profile: extras.clone(),
        applied: false,
        style: None,
    };
    let template = template();
    DialogBoxIndirectParamW(
        GetModuleHandleW(null()),
        template.as_ptr().cast(),
        owner,
        Some(window_proc),
        (&mut change as *mut Change) as LPARAM,
    );
    change.applied.then_some(change.profile)
}

unsafe fn dlu_rect(dialog: HWND, [x, y, w, h]: [i32; 4]) -> RECT {
    let mut rect = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    MapDialogRect(dialog, &mut rect);
    rect
}

unsafe extern "system" fn window_proc(
    dialog: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    match message {
        WM_INITDIALOG => {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            if let Some(change) = (lparam as *mut Change).as_mut() {
                let dpi = GetDpiForWindow(dialog).max(96) as i32;
                let dark = Appearance::load().dark();
                let colors = Colors::load(dark);
                style::apply_dialog_caption(dialog, colors, dark);
                let fonts = Fonts::new(dpi);
                for id in [SECTION_VIDEO, SECTION_WINDOW, SECTION_INPUT] {
                    let item = GetDlgItem(dialog, i32::from(id));
                    if !item.is_null() {
                        SendMessageW(item, WM_SETFONT, fonts.section as usize, 0);
                    }
                }
                change.style = Some((fonts, Brushes::new(colors)));
                initialize(dialog, &change.profile);
                style::controls::install_modern_controls(dialog);
                style::popovers::animate_modal_entrance(dialog);
                SendMessageW(dialog, DM_SETDEFID, IDOK as usize, 0);
            }
            1
        }
        WM_NCACTIVATE => {
            if let Some(change) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Change)
                .as_ref()
                .and_then(|c| c.style.as_ref())
            {
                style::apply_caption_border(dialog, change.1.colors, wparam != 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            if let Some((fonts, brushes)) = (GetWindowLongPtrW(dialog, GWLP_USERDATA)
                as *const Change)
                .as_ref()
                .and_then(|c| c.style.as_ref())
            {
                style::paint_buffered(dialog, |dc, ps| {
                    FillRect(dc, &ps.rcPaint, brushes.canvas);
                    let r = 16 * fonts.dpi / 96;
                    for card in [
                        [12, 8, 388, 108],
                        [12, 122, 388, 70],
                        [12, 198, 388, 146],
                    ] {
                        style::rounded(
                            dc,
                            dlu_rect(dialog, card),
                            r,
                            brushes.colors.card,
                            Some(brushes.colors.border),
                        );
                    }
                });
                return 1;
            }
            0
        }
        WM_CTLCOLORDLG => {
            if let Some((_, brushes)) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Change)
                .as_ref()
                .and_then(|c| c.style.as_ref())
            {
                return brushes.canvas as isize;
            }
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            if let Some((_, brushes)) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Change)
                .as_ref()
                .and_then(|c| c.style.as_ref())
            {
                let dc = wparam as HDC;
                let id = GetDlgCtrlID(lparam as HWND) as u16;
                let colors = brushes.colors;
                let ink = if matches!(id, SECTION_VIDEO | SECTION_WINDOW | SECTION_INPUT) {
                    colors.muted
                } else {
                    colors.ink
                };
                SetTextColor(dc, ink);
                SetBkColor(dc, colors.card);
                if message == WM_CTLCOLORSTATIC {
                    SetBkMode(dc, TRANSPARENT as i32);
                }
                return brushes.card as isize;
            }
            0
        }
        WM_DRAWITEM => {
            if let Some((fonts, brushes)) = (GetWindowLongPtrW(dialog, GWLP_USERDATA)
                as *const Change)
                .as_ref()
                .and_then(|c| c.style.as_ref())
            {
                let item = &*(lparam as *const DRAWITEMSTRUCT);
                let colors = brushes.colors;
                let primary = item.CtlID == IDOK as u32;
                let (hover, press) = style::controls::button_motion(item.hwndItem);
                let pressed = (item.itemState & ODS_SELECTED != 0) || press > 0.4;
                let disabled = item.itemState & ODS_DISABLED != 0;
                let (base_fill, ink, border) = if disabled {
                    (colors.card, colors.muted, Some(colors.border))
                } else if pressed {
                    (colors.selected, colors.on_selected, Some(colors.border))
                } else if primary {
                    (colors.accent, colors.on_accent, None)
                } else {
                    (colors.rail_light, colors.ink, Some(colors.border))
                };
                let fill = if !disabled && !pressed && hover > 0.01 {
                    style::brighten(base_fill, if primary { -10 } else { 8 } * (hover * 100.0) as i32 / 100)
                } else {
                    base_fill
                };
                let press_amt = if item.itemState & ODS_SELECTED != 0 {
                    press.max(1.0)
                } else {
                    press
                };
                let mut text = [0u16; 32];
                let count =
                    GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32).max(0)
                        as usize;
                let caption = String::from_utf16_lossy(&text[..count]);
                let font = if primary { fonts.emphasis } else { fonts.body };
                style::draw_item_buffered(item, |dc, rc| {
                    FillRect(dc, &rc, brushes.canvas);
                    let squished = style::controls::squish_rect(rc, press_amt, fonts.dpi);
                    let pill = (squished.bottom - squished.top).max(2);
                    style::rounded(dc, squished, pill, fill, border);
                    style::label(dc, squished, &caption, font, ink, DT_CENTER);
                    if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                        let mut focus = squished;
                        InflateRect(&mut focus, -4, -4);
                        DrawFocusRect(dc, &focus);
                    }
                });
                return 1;
            }
            0
        }
        WM_COMMAND if wparam as u16 == IDOK as u16 => {
            if let Some(change) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *mut Change).as_mut()
            {
                apply(dialog, &mut change.profile);
                change.applied = true;
            }
            EndDialog(dialog, IDOK as isize);
            1
        }
        WM_COMMAND if wparam as u16 == IDCANCEL as u16 => {
            EndDialog(dialog, IDCANCEL as isize);
            1
        }
        WM_CLOSE => {
            EndDialog(dialog, IDCANCEL as isize);
            1
        }
        _ => 0,
    }
}

unsafe fn initialize(dialog: HWND, profile: &StreamExtras) {
    let options = |id, values: &[&str], index| {
        let control = GetDlgItem(dialog, i32::from(id));
        for label in values {
            SendMessageW(control, CB_ADDSTRING, 0, wide(label).as_ptr() as LPARAM);
        }
        SendMessageW(control, CB_SETCURSEL, index, 0);
    };
    let index =
        |values: &[&str], value| values.iter().position(|entry| *entry == value).unwrap_or(0);
    options(
        KEYS,
        &["留在本机", "全屏时发送到远端", "总是发送到远端"],
        index(&StreamExtras::KEY_MODES, &profile.capture_system_keys),
    );
    options(
        COLOR,
        &["自动", "视频常用范围", "完整范围"],
        index(&StreamExtras::COLOR_RANGES, &profile.color_range),
    );
    let deadzone: Vec<_> = (0..=20).map(|percent| format!("{percent}%")).collect();
    let deadzone: Vec<_> = deadzone.iter().map(String::as_str).collect();
    options(
        DEADZONE,
        &deadzone,
        profile.gamepad_deadzone_percent.min(20) as usize,
    );
    let scale: Vec<_> = StreamExtras::SCALES
        .iter()
        .map(|&percent| {
            if percent == 0 {
                "保持 Windows 设置".into()
            } else {
                format!("{percent}%")
            }
        })
        .collect();
    let scale: Vec<_> = scale.iter().map(String::as_str).collect();
    options(
        SCALE,
        &scale,
        StreamExtras::SCALES
            .iter()
            .position(|&value| value == profile.display_scale_percent)
            .unwrap_or(0),
    );
    for (id, value) in [
        (GATHER, profile.gather_windows),
        (PERFORMANCE, profile.show_performance_overlay),
        (FRAME_PACING, profile.frame_pacing),
        (QUALITY, profile.hold_quality_on_loss),
        (MUTE, profile.mute_on_focus_loss),
        (YUV444, profile.enable_yuv444),
        (MULTI, profile.multi_controller),
        (BACKGROUND, profile.background_gamepad),
        (SWAP, profile.swap_gamepad_face_buttons),
        (VIRTUAL, profile.show_virtual_gamepad),
        (AUTO_MICROPHONE, profile.auto_microphone_on_demand),
    ] {
        SendMessageW(
            GetDlgItem(dialog, i32::from(id)),
            BM_SETCHECK,
            usize::from(value),
            0,
        );
    }
}

unsafe fn apply(dialog: HWND, profile: &mut StreamExtras) {
    let checked = |id| {
        SendMessageW(GetDlgItem(dialog, i32::from(id)), BM_GETCHECK, 0, 0) == BST_CHECKED as isize
    };
    let selected = |id| {
        usize::try_from(SendMessageW(
            GetDlgItem(dialog, i32::from(id)),
            CB_GETCURSEL,
            0,
            0,
        ))
        .unwrap_or(0)
    };
    if let Some(value) = StreamExtras::KEY_MODES.get(selected(KEYS)) {
        profile.capture_system_keys = (*value).into();
    }
    if let Some(value) = StreamExtras::COLOR_RANGES.get(selected(COLOR)) {
        profile.color_range = (*value).into();
    }
    if let Some(value) = StreamExtras::SCALES.get(selected(SCALE)) {
        profile.display_scale_percent = *value;
    }
    profile.gamepad_deadzone_percent = selected(DEADZONE).min(20) as u8;
    profile.gather_windows = checked(GATHER);
    profile.show_performance_overlay = checked(PERFORMANCE);
    profile.frame_pacing = checked(FRAME_PACING);
    profile.hold_quality_on_loss = checked(QUALITY);
    profile.mute_on_focus_loss = checked(MUTE);
    profile.enable_yuv444 = checked(YUV444);
    profile.multi_controller = checked(MULTI);
    profile.background_gamepad = checked(BACKGROUND);
    profile.swap_gamepad_face_buttons = checked(SWAP);
    profile.show_virtual_gamepad = checked(VIRTUAL);
    profile.auto_microphone_on_demand = checked(AUTO_MICROPHONE);
}

fn template() -> Vec<u32> {
    const BUTTON: u16 = 0x80;
    const STATIC: u16 = 0x82;
    const COMBO: u16 = 0x85;
    let section = |id, text, position| Control {
        class: STATIC,
        id,
        style: 0,
        position,
        text,
    };
    let label = |text, position| Control {
        class: STATIC,
        id: u16::MAX,
        style: 0,
        position,
        text,
    };
    let combo = |id, position| Control {
        class: COMBO,
        id,
        style: CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP,
        position,
        text: "",
    };
    let check = |id, text, position| Control {
        class: BUTTON,
        id,
        style: BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        position,
        text,
    };
    let width = 412;
    let controls = [
        section(SECTION_VIDEO, "画面与色彩工作台", [22, 14, 180, 12]),
        label("色彩范围", [22, 34, 72, 14]),
        combo(COLOR, [104, 30, 286, 102]),
        check(FRAME_PACING, "帧率平滑防抖", [22, 56, 180, 24]),
        check(QUALITY, "弱网保持画质", [210, 56, 180, 24]),
        check(YUV444, "原彩清晰文字 (4:4:4)", [22, 84, 180, 24]),
        check(PERFORMANCE, "显示实时性能统计", [210, 84, 180, 24]),
        section(SECTION_WINDOW, "窗口与多屏调度", [22, 128, 180, 12]),
        label("远端缩放", [22, 146, 72, 14]),
        combo(SCALE, [104, 142, 286, 130]),
        check(GATHER, "将远端窗口集中到当前屏幕", [22, 164, 368, 22]),
        section(SECTION_INPUT, "输入与手柄矩阵", [22, 204, 180, 12]),
        label("系统快捷键", [22, 222, 72, 14]),
        combo(KEYS, [104, 218, 286, 102]),
        label("摇杆死区", [22, 246, 72, 14]),
        combo(DEADZONE, [104, 242, 286, 130]),
        check(MUTE, "切出窗口时静音", [22, 266, 180, 22]),
        check(AUTO_MICROPHONE, "按需共享麦克风", [210, 266, 180, 22]),
        check(MULTI, "支持多手柄连接", [22, 291, 180, 22]),
        check(BACKGROUND, "后台保持手柄输入", [210, 291, 180, 22]),
        check(SWAP, "交换手柄 A/B 与 X/Y", [22, 316, 180, 22]),
        check(VIRTUAL, "显示屏幕虚拟手柄", [210, 316, 180, 22]),
        Control {
            class: BUTTON,
            id: IDOK as u16,
            style: WS_TABSTOP | BS_OWNERDRAW as u32,
            position: [240, 352, 78, 21],
            text: "保存设置",
        },
        Control {
            class: BUTTON,
            id: IDCANCEL as u16,
            style: WS_TABSTOP | BS_OWNERDRAW as u32,
            position: [324, 352, 76, 21],
            text: "取消",
        },
    ];
    dialog_template::build("PiuLink · 高级连接设置", width, 382, &controls)
}
