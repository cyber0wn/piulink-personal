use crate::{
    settings::Appearance,
    window_style::{self as style, Brushes, Colors, Fonts},
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus},
        WindowsAndMessaging::*,
    },
};

const PASSWORD_EDIT: u16 = 101;
const STATUS: u16 = 102;
const APPROVE_ONCE: u16 = 103;
const TITLE: u16 = 104;
const HOST: u16 = 105;
const FINGERPRINT: u16 = 106;
const MAX_PASSWORD_UNITS: usize = 128;
const EM_SETLIMITTEXT: u32 = 0x00c5;
const SS_NOPREFIX: u32 = 0x0080;
const BUTTON: u16 = 0x0080;
const EDIT: u16 = 0x0081;
const STATIC: u16 = 0x0082;

struct DialogStyle {
    fonts: Fonts,
    brushes: Brushes,
}

#[derive(Default)]
struct DialogState {
    choice: RefCell<Option<Choice>>,
    style: RefCell<Option<DialogStyle>>,
}

pub enum Choice {
    Cancel,
    Once,
    Password(String),
}

/// Shows the modal authorization dialog from the thread owning `parent`.
///
/// # Safety
/// `parent` must be a live window owned by the calling thread. The nested message
/// loop can dispatch other messages to that thread while the dialog is open.
pub unsafe fn authorize(parent: HWND, host: &str, fingerprint: &str, status: &str) -> Choice {
    show(parent, &authorization_template(host, fingerprint, status))
}

/// # Safety
/// `parent` must be a live window owned by the calling thread.
pub unsafe fn confirm_connection(parent: HWND, title: &str, message: &str, accept: &str) -> bool {
    let controls = [
        (STATIC, TITLE, SS_NOPREFIX, [37, 11, 253, 22], title),
        (STATIC, STATUS, SS_NOPREFIX, [15, 51, 275, 44], message),
        (
            BUTTON,
            IDOK as u16,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [118, 103, 106, 21],
            accept,
        ),
        (
            BUTTON,
            IDCANCEL as u16,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [230, 103, 60, 21],
            "取消",
        ),
    ];
    matches!(
        show(parent, &dialog_template(title, 136, &controls)),
        Choice::Once
    )
}

unsafe fn show(parent: HWND, template: &[u32]) -> Choice {
    if parent.is_null() || IsWindow(parent) == 0 {
        return Choice::Cancel;
    }
    let state = DialogState::default();
    DialogBoxIndirectParamW(
        GetModuleHandleW(null()),
        template.as_ptr().cast(),
        parent,
        Some(dialog_proc),
        &state as *const DialogState as LPARAM,
    );
    state.choice.into_inner().unwrap_or(Choice::Cancel)
}

unsafe extern "system" fn dialog_proc(
    dialog: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    match message {
        WM_INITDIALOG => {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            update_style(dialog);
            style::controls::install_modern_controls(dialog);
            style::popovers::animate_modal_entrance(dialog);
            let field = GetDlgItem(dialog, i32::from(PASSWORD_EDIT));
            if field.is_null() {
                SendMessageW(dialog, DM_SETDEFID, IDCANCEL as usize, 0);
                SetFocus(GetDlgItem(dialog, IDCANCEL));
            } else {
                SendMessageW(field, EM_SETLIMITTEXT, MAX_PASSWORD_UNITS, 0);
                SendMessageW(dialog, DM_SETDEFID, IDOK as usize, 0);
                EnableWindow(GetDlgItem(dialog, IDOK), 0);
                SetFocus(field);
            }
            0
        }
        WM_SYSCOLORCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DPICHANGED => {
            update_style(dialog);
            0
        }
        WM_NCACTIVATE => {
            if let Some(state) = state(dialog) {
                if let Ok(style) = state.style.try_borrow() {
                    if let Some(style) = style.as_ref() {
                        crate::window_style::apply_caption_border(
                            dialog,
                            style.brushes.colors,
                            wparam != 0,
                        );
                    }
                }
            }
            0
        }
        WM_PAINT | WM_PRINTCLIENT => {
            if let Some(state) = state(dialog) {
                if let Some(dialog_style) = state.style.borrow().as_ref() {
                    if message == WM_PRINTCLIENT {
                        paint_dialog(dialog, wparam as HDC, dialog_style);
                    } else {
                        style::paint_buffered(dialog, |dc, _| {
                            paint_dialog(dialog, dc, dialog_style);
                        });
                    }
                    return 1;
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let Some(state) = state(dialog) else {
                return 0;
            };
            let Ok(style_ref) = state.style.try_borrow() else {
                return 0;
            };
            let Some(style) = style_ref.as_ref() else {
                return 0;
            };
            let brushes = &style.brushes;
            let colors = brushes.colors;
            let dc = wparam as HDC;
            let (text, background, brush) = match GetDlgCtrlID(lparam as HWND) as u16 {
                TITLE => (colors.rail_text, colors.hero, brushes.hero),
                FINGERPRINT | STATUS => (colors.muted, colors.card, brushes.card),
                PASSWORD_EDIT => (colors.ink, colors.rail_light, brushes.field),
                _ => (colors.ink, colors.card, brushes.card),
            };
            SetTextColor(dc, text);
            SetBkColor(dc, background);
            if message == WM_CTLCOLORSTATIC {
                SetBkMode(dc, TRANSPARENT as i32);
            }
            brush as isize
        }
        WM_DRAWITEM => {
            let Some(state) = state(dialog) else {
                return 0;
            };
            if let Some(style) = state.style.borrow().as_ref() {
                paint_button(&*(lparam as *const DRAWITEMSTRUCT), style);
                return 1;
            }
            0
        }
        WM_NCHITTEST => {
            let mut cursor = windows_sys::Win32::Foundation::POINT {
                x: lparam as i16 as i32,
                y: (lparam >> 16) as i16 as i32,
            };
            let header = bounds(dialog, [0, 0, 305, 44]);
            if ScreenToClient(dialog, &mut cursor) != 0 && cursor.y >= 0 && cursor.y < header.bottom
            {
                SetWindowLongPtrW(dialog, DWLP_MSGRESULT as i32, HTCAPTION as isize);
                return 1;
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xffff) as u16;
            let notification = (wparam >> 16) as u32 & 0xffff;
            match id {
                PASSWORD_EDIT if notification == EN_CHANGE => {
                    let field = GetDlgItem(dialog, i32::from(PASSWORD_EDIT));
                    let length = GetWindowTextLengthW(field);
                    EnableWindow(
                        GetDlgItem(dialog, IDOK),
                        i32::from((1..=MAX_PASSWORD_UNITS as i32).contains(&length)),
                    );
                    let approve = GetDlgItem(dialog, i32::from(APPROVE_ONCE));
                    if !approve.is_null() {
                        InvalidateRect(approve, null(), 0);
                    }
                    1
                }
                PASSWORD_EDIT if matches!(notification, EN_SETFOCUS | EN_KILLFOCUS) => {
                    InvalidateRect(dialog, &bounds(dialog, [15, 136, 275, 23]), 0);
                    1
                }
                id if id == IDOK as u16 => {
                    if GetDlgItem(dialog, i32::from(PASSWORD_EDIT)).is_null() {
                        finish(dialog, Choice::Once);
                    } else {
                        submit_password(dialog);
                    }
                    1
                }
                APPROVE_ONCE => {
                    finish(dialog, Choice::Once);
                    1
                }
                id if id == IDCANCEL as u16 => {
                    finish(dialog, Choice::Cancel);
                    1
                }
                _ => 0,
            }
        }
        WM_CLOSE => {
            finish(dialog, Choice::Cancel);
            1
        }
        _ => 0,
    }
}

unsafe fn submit_password(dialog: HWND) {
    let field = GetDlgItem(dialog, i32::from(PASSWORD_EDIT));
    let length = GetWindowTextLengthW(field);
    if !(1..=MAX_PASSWORD_UNITS as i32).contains(&length) {
        return;
    }
    let mut units = [0u16; MAX_PASSWORD_UNITS + 1];
    let copied = GetWindowTextW(field, units.as_mut_ptr(), units.len() as i32);
    let password = (copied == length)
        .then(|| String::from_utf16(&units[..length as usize]).ok())
        .flatten();
    for unit in &mut units {
        std::ptr::write_volatile(unit, 0);
    }
    if let Some(password) = password {
        finish(dialog, Choice::Password(password));
    } else {
        SetWindowTextW(field, [0u16].as_ptr());
        let error: Vec<_> = "密码包含无效字符，请重新输入。"
            .encode_utf16()
            .chain([0])
            .collect();
        SetDlgItemTextW(dialog, i32::from(STATUS), error.as_ptr());
        SetFocus(field);
    }
}

unsafe fn finish(dialog: HWND, choice: Choice) {
    if let Some(state) = state(dialog) {
        *state.choice.borrow_mut() = Some(choice);
    }
    if !GetDlgItem(dialog, i32::from(PASSWORD_EDIT)).is_null() {
        SetDlgItemTextW(dialog, i32::from(PASSWORD_EDIT), [0u16].as_ptr());
    }
    EndDialog(dialog, 0);
}

unsafe fn state<'a>(dialog: HWND) -> Option<&'a DialogState> {
    (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const DialogState).as_ref()
}

unsafe fn update_style(dialog: HWND) {
    let Some(state) = state(dialog) else {
        return;
    };
    let dpi = GetDpiForWindow(dialog).max(96) as i32;
    let dark = Appearance::load().dark();
    let colors = Colors::load(dark);
    let mut slot = state.style.borrow_mut();
    if slot
        .as_ref()
        .is_some_and(|style| style.fonts.dpi == dpi && style.brushes.colors == colors)
    {
        return;
    }
    let appearance = DialogStyle {
        fonts: Fonts::new(dpi),
        brushes: Brushes::new(colors),
    };
    let old_style = slot.replace(appearance);
    drop(slot);
    style::apply_caption(dialog, colors, dark);
    let style = state.style.borrow();
    let fonts = &style.as_ref().unwrap().fonts;
    for (control, font) in [
        (TITLE, fonts.title),
        (HOST, fonts.emphasis),
        (FINGERPRINT, fonts.small),
        (STATUS, fonts.body),
        (PASSWORD_EDIT, fonts.body),
    ] {
        let child = GetDlgItem(dialog, i32::from(control));
        if !child.is_null() {
            SendMessageW(child, WM_SETFONT, font as usize, 0);
        }
    }
    drop(old_style);
    RedrawWindow(dialog, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
}

unsafe fn bounds(dialog: HWND, [x, y, w, h]: [i32; 4]) -> RECT {
    let mut rect = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    MapDialogRect(dialog, &mut rect);
    rect
}

unsafe fn paint_dialog(dialog: HWND, dc: HDC, style: &DialogStyle) {
    let brushes = &style.brushes;
    let colors = brushes.colors;
    let mut area = RECT::default();
    GetClientRect(dialog, &mut area);
    FillRect(dc, &area, brushes.card);
    let header_height = bounds(dialog, [0, 0, 0, 44]).bottom;
    let header = RECT {
        bottom: header_height,
        ..area
    };
    FillRect(dc, &header, brushes.hero);
    style::stroke(
        dc,
        (area.left, header_height - 1),
        (area.right, header_height - 1),
        1,
        colors.border,
    );
    let dpi = style.fonts.dpi;
    let x = bounds(dialog, [15, 0, 0, 0]).left * 96 / dpi;
    let y = header_height * 96 / dpi / 2 - 15;
    style::rounded(
        dc,
        style::Bounds::new(x, y, 30, 30).rect(dpi),
        10 * dpi / 96,
        colors.accent,
        None,
    );
    style::monitor(
        dc,
        style::Bounds::new(x + 6, y + 8, 18, 12),
        dpi,
        colors.accent,
        colors.on_accent,
    );
    let field = GetDlgItem(dialog, i32::from(PASSWORD_EDIT));
    if !field.is_null() {
        style::input_capsule(
            dc,
            bounds(dialog, [15, 136, 275, 24]),
            dpi,
            colors,
            GetFocus() == field,
        );
    }
    let frame = CreateSolidBrush(colors.border);
    FrameRect(dc, &area, frame);
    DeleteObject(frame);
}

unsafe fn paint_button(item: &DRAWITEMSTRUCT, dialog_style: &DialogStyle) {
    let colors = dialog_style.brushes.colors;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let (hover, press) = style::controls::button_motion(item.hwndItem);
    let pressed = (item.itemState & ODS_SELECTED != 0) || press > 0.4;
    let primary = item.CtlID == IDOK as u32
        || (item.CtlID == u32::from(APPROVE_ONCE)
            && IsWindowEnabled(GetDlgItem(GetParent(item.hwndItem), IDOK)) == 0);
    let (base_fill, ink, border) = if disabled {
        (colors.rail_light, colors.muted, Some(colors.border))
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
    let count = GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
    let caption = String::from_utf16_lossy(&text[..count]);
    let font = if primary {
        dialog_style.fonts.emphasis
    } else {
        dialog_style.fonts.body
    };
    let dpi = dialog_style.fonts.dpi;
    style::draw_item_buffered(item, |dc, rc| {
        FillRect(dc, &rc, dialog_style.brushes.card);
        let squished = style::controls::squish_rect(rc, press_amt, dpi);
        let pill = (squished.bottom - squished.top).max(2);
        style::rounded(dc, squished, pill, fill, border);
        style::label(dc, squished, &caption, font, ink, DT_CENTER);
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            let mut focus = squished;
            InflateRect(&mut focus, -4, -4);
            DrawFocusRect(dc, &focus);
        }
    });
}

fn status_text(status: &str) -> &'static str {
    match status {
        "PasswordRejected" => "远控密码不正确，请重试或请求对方批准。",
        "ApprovalTimedOut" => "等待批准超时，可重试或使用远控密码。",
        "ApprovalInterrupted" => "授权连接已中断，可重试或使用远控密码。",
        "Declined" => "对方未批准连接，可重试或使用远控密码。",
        _ => "输入远控密码，或请求对方批准本次连接。",
    }
}

fn authorization_template(host: &str, fingerprint: &str, status: &str) -> Vec<u32> {
    let access_prompt = format!("目标电脑　{}", field_text(host, 100));
    let fingerprint = field_text(fingerprint, 140);
    let fingerprint_label = if fingerprint.is_empty() {
        String::new()
    } else {
        format!("主机指纹　{fingerprint}")
    };
    let controls = [
        (STATIC, TITLE, SS_NOPREFIX, [37, 11, 251, 22], "连接授权"),
        (
            STATIC,
            HOST,
            SS_NOPREFIX,
            [15, 53, 275, 20],
            access_prompt.as_str(),
        ),
        (
            STATIC,
            FINGERPRINT,
            SS_NOPREFIX,
            [15, 75, 275, 22],
            fingerprint_label.as_str(),
        ),
        (
            STATIC,
            STATUS,
            SS_NOPREFIX,
            [15, 100, 275, 22],
            status_text(status),
        ),
        (
            STATIC,
            u16::MAX,
            SS_NOPREFIX,
            [15, 124, 275, 11],
            "远控密码",
        ),
        (
            EDIT,
            PASSWORD_EDIT,
            WS_TABSTOP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
            [21, 141, 263, 14],
            "",
        ),
        (
            BUTTON,
            IDOK as u16,
            WS_TABSTOP | WS_DISABLED | BS_OWNERDRAW as u32,
            [15, 166, 76, 20],
            "使用密码",
        ),
        (
            BUTTON,
            APPROVE_ONCE,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [97, 166, 94, 20],
            "请求一次授权",
        ),
        (
            BUTTON,
            IDCANCEL as u16,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [233, 166, 57, 20],
            "取消",
        ),
    ];
    dialog_template("PiuLink · 连接授权", 196, &controls)
}

fn dialog_template(
    title: &str,
    height: u16,
    controls: &[(u16, u16, u32, [u16; 4], &str)],
) -> Vec<u32> {
    let mut words = Vec::new();
    push_dword(
        &mut words,
        WS_POPUP | WS_CLIPCHILDREN | DS_SETFONT as u32 | DS_CENTER as u32,
    );
    push_dword(&mut words, 0);
    words.extend([controls.len() as u16, 0, 0, 305, height, 0, 0]);
    push_text(&mut words, title);
    words.push(9);
    push_text(&mut words, "Segoe UI");

    for &(class, id, style, bounds, title) in controls {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        push_dword(&mut words, WS_CHILD | WS_VISIBLE | style);
        push_dword(&mut words, 0);
        words.extend(bounds);
        words.extend([id, u16::MAX, class]);
        push_text(&mut words, title);
        words.push(0);
    }

    // User32 requires each control record and the template itself to be DWORD aligned.
    words
        .chunks(2)
        .map(|pair| u32::from(pair[0]) | (u32::from(*pair.get(1).unwrap_or(&0)) << 16))
        .collect()
}

pub(crate) fn field_text(text: &str, limit: usize) -> String {
    text.chars()
        .map(|character| {
            if character.is_control()
                || matches!(character, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                character
            }
        })
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn push_dword(words: &mut Vec<u16>, value: u32) {
    words.extend([value as u16, (value >> 16) as u16]);
}

fn push_text(words: &mut Vec<u16>, value: &str) {
    words.extend(value.encode_utf16().chain([0]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::wide;

    struct HiddenDialog {
        hwnd: HWND,
        state: Box<DialogState>,
    }

    impl HiddenDialog {
        unsafe fn create(template: &[u32]) -> Self {
            let state = Box::<DialogState>::default();
            let hwnd = CreateDialogIndirectParamW(
                GetModuleHandleW(null()),
                template.as_ptr().cast(),
                null_mut(),
                Some(dialog_proc),
                &*state as *const DialogState as LPARAM,
            );
            assert!(!hwnd.is_null());
            assert_eq!(IsWindowVisible(hwnd), 0);
            Self { hwnd, state }
        }
    }

    impl Drop for HiddenDialog {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.hwnd) };
        }
    }

    #[test]
    fn template_password_has_no_value_and_uses_the_native_masked_edit_style() {
        let template = authorization_template("Lab host", "test fingerprint", "PasswordRejected");
        let words: Vec<_> = template
            .iter()
            .flat_map(|word| [*word as u16, (*word >> 16) as u16])
            .collect();
        assert_eq!(words[4], 9);
        let id = words
            .windows(3)
            .position(|item| item == [PASSWORD_EDIT, u16::MAX, 0x0081])
            .unwrap();
        let style = u32::from(words[id - 8]) | (u32::from(words[id - 7]) << 16);
        assert_eq!(style & ES_PASSWORD as u32, ES_PASSWORD as u32);
        assert_eq!(words[id + 3], 0);
    }

    #[test]
    fn remote_labels_cannot_inject_control_or_direction_changes() {
        assert_eq!(field_text("Lab\0\n\u{202e}Host", 20), "Lab   Host");
        assert_eq!(field_text("abcdef", 3), "abc");
    }

    #[test]
    fn branded_hidden_dialog_keeps_password_entry_and_one_time_approval() {
        let template = authorization_template(
            "PiuLink 测试工作站",
            "90123456abcdef7890123456abcdef7890123456abcdef7890123456abcdef78",
            "PasswordRejected",
        );
        unsafe {
            let native = HiddenDialog::create(&template);
            let hwnd = native.hwnd;
            assert_eq!(GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION, 0);
            let field = GetDlgItem(hwnd, i32::from(PASSWORD_EDIT));
            let submit = GetDlgItem(hwnd, IDOK);
            assert_eq!(
                GetWindowLongW(field, GWL_STYLE) as u32 & ES_PASSWORD as u32,
                ES_PASSWORD as u32
            );
            assert_eq!(
                windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(submit),
                0
            );
            assert_eq!(SendMessageW(hwnd, DM_GETDEFID, 0, 0) as u16, IDOK as u16);
            let mut label = [0u16; 100];
            let count = GetDlgItemTextW(
                hwnd,
                i32::from(STATUS),
                label.as_mut_ptr(),
                label.len() as i32,
            );
            assert_eq!(
                String::from_utf16_lossy(&label[..count as usize]),
                status_text("PasswordRejected")
            );
            verify_palette(hwnd, native.state.style.borrow().as_ref().unwrap());
            SetWindowTextW(field, wide("虚构-password-2026").as_ptr());
            assert_ne!(
                windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(submit),
                0
            );
            SendMessageW(hwnd, WM_COMMAND, IDOK as usize, submit as LPARAM);
            assert!(
                matches!(&*native.state.choice.borrow(), Some(Choice::Password(value)) if value == "虚构-password-2026")
            );
            assert_eq!(GetWindowTextLengthW(field), 0);

            let native = HiddenDialog::create(&template);
            SendMessageW(native.hwnd, WM_COMMAND, APPROVE_ONCE as usize, 0);
            assert!(matches!(&*native.state.choice.borrow(), Some(Choice::Once)));

            let native = HiddenDialog::create(&template);
            let mut escape = MSG {
                hwnd: native.hwnd,
                message: WM_KEYDOWN,
                wParam: windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE as usize,
                ..Default::default()
            };
            assert_ne!(IsDialogMessageW(native.hwnd, &mut escape), 0);
            assert!(matches!(
                &*native.state.choice.borrow(),
                Some(Choice::Cancel)
            ));
        }
    }

    unsafe fn verify_palette(hwnd: HWND, style: &DialogStyle) {
        let mut area = RECT::default();
        GetClientRect(hwnd, &mut area);
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: area.right,
                biHeight: -area.bottom,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        assert!(!bitmap.is_null());
        let old = SelectObject(dc, bitmap);
        SendMessageW(
            hwnd,
            WM_PRINT,
            dc as WPARAM,
            (PRF_CLIENT | PRF_CHILDREN) as LPARAM,
        );
        let colors = style.brushes.colors;
        let sample = |rect| {
            let position = bounds(hwnd, rect);
            GetPixel(dc, position.left, position.top)
        };
        assert_eq!(sample([5, 5, 1, 1]), colors.hero);
        assert_eq!(sample([5, 67, 1, 1]), colors.card);
        assert_eq!(GetPixel(dc, 0, 0), colors.border);

        if let Some(folder) = std::env::var_os("PIULINK_CONNECTION_UI_ARTIFACTS") {
            // The HWND and pixels contain only the fixture above.
            assert_ne!(GdiFlush(), 0);
            let width = area.right as u32;
            let height = area.bottom as u32;
            let length = (width * height * 4) as usize;
            let bytes = std::slice::from_raw_parts(pixels.cast::<u8>(), length);
            let mut bmp = Vec::with_capacity(54 + length);
            bmp.extend(b"BM");
            for value in [
                54 + length as u32,
                0,
                54,
                40,
                width,
                (-i32::try_from(height).unwrap()) as u32,
            ] {
                bmp.extend(value.to_le_bytes());
            }
            bmp.extend([1, 0, 32, 0]);
            for value in [0, length as u32, 0, 0, 0, 0] {
                bmp.extend(value.to_le_bytes());
            }
            bmp.extend(bytes);
            let folder = std::path::PathBuf::from(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("control-authorization.bmp"), bmp).unwrap();
        }
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}
