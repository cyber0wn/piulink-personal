use super::{keyboard, media_crypto, SessionInput, Settings, HORIZONTAL_WHEEL, VERTICAL_WHEEL};
use std::{
    cell::{Cell, RefCell},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_NUMLOCK},
            WindowsAndMessaging::*,
        },
    },
};

thread_local! { static EVENTS: RefCell<Vec<(u32, i16)>> = const { RefCell::new(Vec::new()) }; }

unsafe extern "system" fn messages(window: HWND, event: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let value = match event {
        WM_KEYDOWN | WM_KEYUP if matches!(w.0, 0x10 | 0x86 | 0x87) => w.0 as i16, // Shift, F23, F24
        WM_CHAR => w.0 as i16,
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => 0,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => (w.0 >> 16) as i16,
        _ => return unsafe { DefWindowProcW(window, event, w, l) },
    };
    EVENTS.with_borrow_mut(|events| events.push((event, value)));
    LRESULT(0)
}

struct Window {
    handle: HWND,
    previous: HWND,
    cursor: POINT,
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.handle);
            if !self.previous.0.is_null() {
                let _ = SetForegroundWindow(self.previous);
            }
            let _ = SetCursorPos(self.cursor.x, self.cursor.y);
        }
    }
}

fn collect() -> Vec<(u32, i16)> {
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    EVENTS.with_borrow_mut(std::mem::take)
}

fn packet(magic: u32, payload: &[u8], len: usize) -> Vec<u8> {
    let mut body = vec![0; len];
    body[..4].copy_from_slice(&((len - 4) as u32).to_be_bytes());
    body[4..8].copy_from_slice(&magic.to_le_bytes());
    body[8..8 + payload.len()].copy_from_slice(payload);
    body
}

fn exercise_standard_password_field(
    parent: HWND,
    instance: HINSTANCE,
    send: impl Fn(&mut SessionInput, &[u8]),
) {
    let edit = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP
                | WINDOW_STYLE(ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32),
            12,
            12,
            250,
            25,
            Some(parent),
            None,
            Some(instance),
            None,
        )
    }
    .unwrap();
    let _ = unsafe { SetFocus(Some(edit)) };
    assert_eq!(
        unsafe { GetFocus() },
        edit,
        "password fixture must own keyboard focus"
    );
    let read_text = || {
        let mut content = [0; 64];
        let count = unsafe { GetWindowTextW(edit, &mut content) };
        String::from_utf16(&content[..count as usize]).unwrap()
    };
    let clear = || unsafe { SetWindowTextW(edit, w!("")).unwrap() };
    let mut input = SessionInput::new(Settings::read("key_repeat_delay=0"));
    let send_key = |input: &mut SessionInput, code, action, modifiers, flags| {
        let mut report = [0; 14];
        keyboard::pl_write_key(&mut report, 0x8000 | code, action, modifiers, flags, true);
        send(input, &report);
    };
    let tap = |input: &mut SessionInput, code, modifiers| {
        send_key(input, code, 3, modifiers, 0);
        send_key(input, code, 4, modifiers, 0);
    };

    tap(&mut input, 0x4b, 0);
    send_key(&mut input, 0xa1, 3, 1, 0);
    tap(&mut input, 0x52, 1);
    send_key(&mut input, 0xa1, 4, 0, 0);
    tap(&mut input, 0x32, 0);
    tap(&mut input, 0x31, 1);
    collect();
    assert_eq!(
        read_text(),
        "kR2!",
        "physical keys must reach a standard password edit"
    );
    clear();

    for character in ["k", "É", "🚀", "2", "!"] {
        send(
            &mut input,
            &packet(0x17, character.as_bytes(), 8 + character.len()),
        );
    }
    collect();
    assert_eq!(
        read_text(),
        "kÉ🚀2!",
        "explicit text packets must reach a standard password edit"
    );
    clear();

    let numlock = || unsafe { GetKeyState(i32::from(VK_NUMLOCK.0)) & 1 != 0 };
    let previous_numlock = numlock();
    if previous_numlock {
        tap(&mut input, VK_NUMLOCK.0, 0);
        collect();
    }
    assert!(!numlock(), "fixture could not turn Num Lock off");
    tap(&mut input, 0x61, 0);
    collect();
    let unflagged_text = read_text();
    for number in [0x61, 0x62, 0x63] {
        send_key(&mut input, number, 3, 0, super::key_scan::KEYPAD_CHARACTER);
        send_key(&mut input, number, 4, 0, super::key_scan::KEYPAD_CHARACTER);
    }
    collect();
    let digits = read_text();
    if previous_numlock {
        tap(&mut input, VK_NUMLOCK.0, 0);
        collect();
    }
    assert!(
        unflagged_text.is_empty(),
        "unflagged keypad must retain its host-side navigation behavior"
    );
    assert_eq!(
        digits, "123",
        "numeric keypad input must work with a different Num Lock state on the host"
    );
}

#[test]
#[ignore = "opens a foreground Windows fixture and restores the cursor afterward"]
fn configured_encrypted_input_reaches_only_enabled_windows_controls() {
    let previous = unsafe { GetForegroundWindow() };
    let mut cursor = POINT::default();
    unsafe { GetCursorPos(&mut cursor) }.unwrap();
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }.unwrap().0);
    let class = WNDCLASSW {
        lpfnWndProc: Some(messages),
        hInstance: instance,
        lpszClassName: w!("PiuLinkInputPolicyValidation"),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    let handle = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            class.lpszClassName,
            w!("PiuLink input policy validation"),
            WS_POPUP | WS_VISIBLE,
            100,
            100,
            300,
            220,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .unwrap();
    let _window = Window {
        handle,
        previous,
        cursor,
    };
    unsafe {
        let _ = SetForegroundWindow(handle);
        SetCursorPos(160, 160).unwrap();
    }
    collect();
    assert_eq!(unsafe { WindowFromPoint(POINT { x: 160, y: 160 }) }, handle);
    if unsafe { GetForegroundWindow() } != handle {
        // Windows can deny activation from a background test runner. Activate
        // only the fixture, after verifying that it owns the cursor position.
        super::send(super::button(1, false).unwrap()).unwrap();
        super::send(super::button(1, true).unwrap()).unwrap();
        collect();
    }
    assert_eq!(
        unsafe { GetForegroundWindow() },
        handle,
        "fixture must own the foreground"
    );

    let key = [29; 16];
    let sequence = Cell::new(0);
    let queue = |input: &mut SessionInput, body: &[u8]| {
        let mut wire = vec![0; 28 + body.len()];
        wire[24..26].copy_from_slice(&0x0206u16.to_le_bytes());
        wire[26..28].copy_from_slice(&(body.len() as u16).to_le_bytes());
        wire[28..].copy_from_slice(body);
        assert!(media_crypto::control(
            &key, false, true, sequence.get(), &mut wire
        ));
        sequence.set(sequence.get() + 1);
        assert_eq!(input.receive(&key, &wire).unwrap(), None);
    };
    let send = |input: &mut SessionInput, body: &[u8]| {
        queue(input, body);
        input.flush_input().unwrap();
    };
    let keyboard = |release| {
        let mut body = [0; 14];
        keyboard::pl_write_key(&mut body, 0x87, if release { 4 } else { 3 }, 0, 0, true);
        body
    };
    let unicode = packet(0x17, "☃".as_bytes(), 11);
    let click = |release| packet(if release { 9 } else { 8 }, &[1], 9);
    let relative = packet(7, &[0, 0, 0, 0], 12);
    let wheel = |magic, delta: i16| {
        packet(
            magic,
            &delta.to_be_bytes(),
            if magic == VERTICAL_WHEEL { 14 } else { 10 },
        )
    };

    let mut disabled = SessionInput::new(Settings::read("keyboard=off\nmouse=off"));
    send(&mut disabled, &keyboard(false));
    send(&mut disabled, &unicode);
    send(&mut disabled, &click(false));
    send(&mut disabled, &wheel(VERTICAL_WHEEL, 120));
    send(&mut disabled, &wheel(HORIZONTAL_WHEEL, -120));
    drop(disabled);
    assert!(collect().is_empty());

    let mut enabled = SessionInput::new(Settings::read(""));
    send(&mut enabled, &keyboard(false));
    send(&mut enabled, &unicode);
    send(&mut enabled, &click(false));
    send(&mut enabled, &click(true));
    send(&mut enabled, &wheel(VERTICAL_WHEEL, 30));
    send(&mut enabled, &wheel(HORIZONTAL_WHEEL, -40));
    drop(enabled);
    let mut observed = collect();
    observed.sort_unstable();
    let mut expected = vec![
        (WM_KEYDOWN, 0x87),
        (WM_KEYUP, 0x87),
        (WM_CHAR, 0x2603),
        (WM_LBUTTONDOWN, 0),
        (WM_LBUTTONUP, 0),
        (WM_MOUSEWHEEL, 30),
        (WM_MOUSEHWHEEL, -40),
    ];
    expected.sort_unstable();
    assert_eq!(observed, expected);

    let text = "汉🚀e\u{301}";
    let body = packet(0x17, text.as_bytes(), 8 + text.len());
    let invalid = packet(0x17, b"X\xED\xA0\x80Y", 13);
    let mut text_session = SessionInput::new(Settings::read(""));
    send(&mut text_session, &body);
    send(&mut text_session, &invalid);
    let visible: Vec<_> = collect()
        .into_iter()
        .filter_map(|(event, unit)| (event == WM_CHAR).then_some(unit as u16))
        .collect();
    assert_eq!(visible, text.encode_utf16().collect::<Vec<_>>());
    drop(text_session);

    let low_resolution = Settings::read("high_resolution_scrolling=off");
    let mut low = SessionInput::new(low_resolution);
    send(&mut low, &wheel(VERTICAL_WHEEL, 119));
    send(&mut low, &wheel(HORIZONTAL_WHEEL, -119));
    assert!(collect().is_empty());
    send(&mut low, &wheel(HORIZONTAL_WHEEL, -1));
    send(&mut low, &wheel(VERTICAL_WHEEL, 1));
    assert_eq!(collect(), [(WM_MOUSEHWHEEL, -120), (WM_MOUSEWHEEL, 120)]);

    send(&mut low, &wheel(VERTICAL_WHEEL, 119));
    send(&mut low, &wheel(HORIZONTAL_WHEEL, -119));
    drop(low);
    let mut reconnected = SessionInput::new(low_resolution);
    send(&mut reconnected, &wheel(VERTICAL_WHEEL, 1));
    send(&mut reconnected, &wheel(HORIZONTAL_WHEEL, -1));
    assert!(collect().is_empty());

    let mut remapped = SessionInput::new(Settings::read("keybindings=[0x86,0x87]\nkey_repeat_delay=0"));
    let mut incoming = [0; 14];
    keyboard::pl_write_key(&mut incoming, 0x86, 3, 1, 1, true);
    send(&mut remapped, &incoming);
    send(&mut remapped, &incoming);
    keyboard::pl_write_key(&mut incoming, 0x86, 4, 0, 0, true);
    send(&mut remapped, &incoming);
    assert_eq!(collect(), [(WM_KEYDOWN, 0x10), (WM_KEYDOWN, 0x87), (WM_KEYUP, 0x10)]);
    drop(remapped);
    assert_eq!(collect(), [(WM_KEYUP, 0x87)]);

    let mut held = SessionInput::new(Settings::read("key_repeat_delay=30"));
    send(&mut held, &keyboard(false));
    assert_eq!(collect(), [(WM_KEYDOWN, 0x87)]);
    held.poll_keyboard().unwrap();
    assert_eq!(collect(), [(WM_KEYDOWN, 0x87)]);
    send(&mut held, &keyboard(true));
    assert_eq!(collect(), [(WM_KEYUP, 0x87)]);
    held.poll_keyboard().unwrap();
    assert!(collect().is_empty());

    let mut batched = SessionInput::new(Settings::read(""));
    send(&mut batched, &relative);
    queue(&mut batched, &wheel(VERTICAL_WHEEL, 30));
    queue(&mut batched, &wheel(VERTICAL_WHEEL, 45));
    queue(&mut batched, &click(false));
    queue(&mut batched, &wheel(VERTICAL_WHEEL, 60));
    queue(&mut batched, &click(true));
    assert!(collect().is_empty());
    batched.flush_input().unwrap();
    assert_eq!(
        collect(),
        [(WM_MOUSEWHEEL, 75), (WM_LBUTTONDOWN, 0), (WM_MOUSEWHEEL, 60), (WM_LBUTTONUP, 0)]
    );

    let mut interrupted = SessionInput::new(Settings::read("key_repeat_delay=30"));
    send(&mut interrupted, &relative);
    send(&mut interrupted, &keyboard(false));
    send(&mut interrupted, &click(false));
    assert_eq!(collect(), [(WM_KEYDOWN, 0x87), (WM_LBUTTONDOWN, 0)]);

    super::REJECT_INPUT.set(true);
    queue(&mut interrupted, &click(true));
    queue(&mut interrupted, &click(false));
    let rejected = interrupted.flush_input();
    super::REJECT_INPUT.set(false);
    rejected.unwrap();
    assert!(interrupted.pending.is_empty());
    interrupted.poll_keyboard().unwrap();
    assert!(collect().is_empty(), "a rejected batch must not replay or repeat");

    send(&mut interrupted, &click(false));
    send(&mut interrupted, &click(true));
    assert_eq!(
        collect(),
        [(WM_KEYUP, 0x87), (WM_LBUTTONUP, 0), (WM_LBUTTONDOWN, 0), (WM_LBUTTONUP, 0)],
        "the same encrypted session must release held input before accepting a fresh tap"
    );

    let mut absolute = SessionInput::new(Settings::read(""));
    queue(&mut absolute, &click(false));
    queue(&mut absolute, &click(true));
    queue(&mut absolute, &packet(8, &[3], 9));
    absolute.flush_input().unwrap();
    thread::sleep(Duration::from_millis(15));
    absolute.poll_mouse().unwrap();
    assert_eq!(
        collect(),
        [(WM_LBUTTONDOWN, 0), (WM_RBUTTONDOWN, 0), (WM_RBUTTONUP, 0), (WM_LBUTTONUP, 0)],
        "a client long press must complete its right-click before releasing the left mouse button"
    );
    exercise_standard_password_field(handle, instance, send);
}
