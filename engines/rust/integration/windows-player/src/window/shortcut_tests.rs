use super::*;

#[test]
fn physical_key_distinguishes_modifier_sides_and_preserves_synthetic_codes() {
    assert_eq!(physical_virtual_key(VK_SHIFT as u8, 0x36 << 16), VK_RSHIFT as u8);
    assert_eq!(physical_virtual_key(VK_SHIFT as u8, 0x2a << 16), VK_LSHIFT as u8);
    assert_eq!(physical_virtual_key(VK_CONTROL as u8, 0x11d << 16), VK_RCONTROL as u8);
    assert_eq!(physical_virtual_key(VK_MENU as u8, 0x38 << 16), VK_LMENU as u8);
    assert_eq!(physical_virtual_key(VK_MENU as u8, 1), VK_MENU as u8);
}

#[test]
fn legacy_mouse_mode_chord_runs_through_the_win32_player_window() {
    let config: Config = serde_json::from_value(serde_json::json!({
        "endpoint": "127.0.0.1",
        "rtspUrl": "rtspenc://127.0.0.1:48010",
        "riKey": ([0u8; 16]),
        "riKeyId": 0,
        "width": 16,
        "height": 8,
        "fps": 30,
        "codec": "H.264",
        "bitrateKbps": 6500,
        "audioChannels": 2,
        "displayMode": "windowed",
        "desktopMouseMode": true,
        "hdr": false,
    }))
    .unwrap();
    let (sender, received) = mpsc::channel();
    let state = new_state(&config, sender, KeyMap::default(), false);
    let window = TestWindow::new(&state);
    let mouse_move = || event(window.0, WM_MOUSEMOVE, 0, 70 << 16 | 100);

    chord(window.0, b'M');
    assert!(state.absolute.get());
    assert!(received.try_recv().is_err());
    state.playing.set(true);
    state.picture.lock().unwrap().replace(Arc::new(Picture {
        width: 16,
        height: 8,
        serial: 1,
        bytes: vec![128; 16 * 8 * 3 / 2],
        format: PictureFormat::Nv12,
        bitmap: OnceLock::new(),
    }));
    mouse_move();
    assert!(matches!(received.try_recv(), Ok(Input::Position { .. })));
    state.buttons.borrow_mut().insert(1);
    state.controls.cursor_hidden.store(true, Ordering::Relaxed);
    let clip_before = clip();

    chord(window.0, b'M');
    assert!(!state.absolute.get());
    assert!(!state.controls.cursor_hidden.load(Ordering::Relaxed));
    assert!(
        !state.relative_mouse.active(),
        "A hidden window must not capture the pointer"
    );
    assert!(state.keys.borrow().is_empty());
    assert!(state.buttons.borrow().is_empty());
    let sent: Vec<_> = received.try_iter().collect();
    assert!(sent.iter().any(|event| matches!(
        event,
        Input::Button {
            button: 1,
            released: true
        }
    )));
    assert!(sent.iter().any(|event| matches!(
        event,
        Input::Extension {
            operation: 4,
            value: 0
        }
    )));
    assert!(sent
        .iter()
        .all(|event| !matches!(event, Input::Key { code: b'M', .. })));
    mouse_move();
    assert!(received.try_recv().is_err());
    state.mouse.set(Some((94, 72)));
    mouse_move();
    assert!(matches!(
        received.try_recv(),
        Ok(Input::Relative { x: 6, y: -2 })
    ));

    chord(window.0, b'M');
    assert!(state.absolute.get());
    assert!(state.mouse.get().is_none());
    assert_eq!(
        clip(),
        clip_before,
        "The hidden window changed desktop pointer confinement"
    );
    let back_to_abs: Vec<_> = received.try_iter().collect();
    assert!(back_to_abs.iter().any(|event| matches!(
        event,
        Input::Extension {
            operation: 4,
            value: 1
        }
    )));
    mouse_move();
    assert!(matches!(received.try_recv(), Ok(Input::Position { .. })));

    event(window.0, WM_KEYDOWN, b'M' as usize, 1);
    event(window.0, WM_KEYUP, b'M' as usize, 1);
    for released in [false, true] {
        assert!(matches!(received.try_recv(),
            Ok(Input::Key { code: b'M', released: actual, .. }) if actual == released));
    }
    assert!(state.absolute.get());
    assert!(!state.controls.stats.load(Ordering::Relaxed));
    chord(window.0, b'S');
    assert!(state.controls.stats.load(Ordering::Relaxed));
    chord(window.0, b'S');
    assert!(!state.controls.stats.load(Ordering::Relaxed));

    received.try_iter().for_each(drop);
    assert!(!state.pointer_lock_requested());
    chord(window.0, b'L');
    assert!(state.pointer_lock_requested());
    chord(window.0, b'M');
    assert!(!state.absolute.get());
    assert!(state.pointer_lock_requested());
    chord(window.0, b'M');
    assert!(state.absolute.get());
    assert!(state.pointer_lock_requested());
    chord(window.0, b'L');
    assert!(!state.pointer_lock_requested());
    assert_eq!(clip(), clip_before);
    assert!(received
        .try_iter()
        .all(|event| !matches!(event, Input::Key { code: b'L', .. })));

    local_clipboard::fixture("A鹊😀\r\nnext\r!");
    chord(window.0, b'V');
    let mut sent: Vec<_> = received.try_iter().collect();
    let Some(Input::Text(text)) = sent.pop() else {
        panic!("The explicit shortcut did not type the clipboard text")
    };
    assert_eq!(text.as_str(), "A鹊😀\nnext\r!");
    for code in [VK_CONTROL, VK_MENU, VK_SHIFT] {
        assert!(sent.iter().any(|event| matches!(event, Input::Key { code: found, released: true, .. } if *found == code as u8)));
    }
    assert!(sent
        .iter()
        .all(|event| !matches!(event, Input::Text(_) | Input::Key { code: b'V', .. })));

    event(window.0, WM_KEYDOWN, VK_CONTROL as usize, 1);
    event(window.0, WM_KEYDOWN, b'V' as usize, 1);
    event(window.0, WM_KEYUP, b'V' as usize, 1);
    event(window.0, WM_KEYUP, VK_CONTROL as usize, 1);
    let sent: Vec<_> = received.try_iter().collect();
    assert!(!sent.iter().any(|event| matches!(event, Input::Text(_))));
    for released in [false, true] {
        assert!(sent.iter().any(|event| matches!(event, Input::Key { code: b'V', released: found, .. } if *found == released)));
    }

    let mut limits = MINMAXINFO::default();
    event(
        window.0,
        WM_GETMINMAXINFO,
        0,
        (&mut limits as *mut MINMAXINFO) as isize,
    );
    assert_ne!(
        unsafe {
            SetWindowPos(
                window.0,
                null_mut(),
                0,
                0,
                limits.ptMinTrackSize.x + 50,
                limits.ptMinTrackSize.y + 50,
                SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            )
        },
        0
    );
    let original_rect = window_rect(window.0);
    let previous_clip = clip();
    state.pointer_region_override.set(Some(true));
    chord(window.0, b'P');
    assert!(state.compact.get().is_some());
    assert!(!state.pointer_lock_requested());
    assert_ne!(
        unsafe { GetWindowLongPtrW(window.0, GWL_EXSTYLE) } & WS_EX_TOPMOST as isize,
        0
    );
    assert_ne!(window_rect(window.0), original_rect);
    assert_eq!(unsafe { IsWindowVisible(window.0) }, 0);
    assert_ne!(unsafe { GetForegroundWindow() }, window.0);
    assert_eq!(clip(), previous_clip);
    event(
        window.0,
        WM_GETMINMAXINFO,
        0,
        (&mut limits as *mut MINMAXINFO) as isize,
    );
    assert_eq!(limits.ptMinTrackSize.y, unsafe {
        CompactWindow::min_height(window.0)
    });

    chord(window.0, b'P');
    assert!(state.compact.get().is_none());
    assert!(state.pointer_lock_requested());
    assert_eq!(
        unsafe { GetWindowLongPtrW(window.0, GWL_EXSTYLE) } & WS_EX_TOPMOST as isize,
        0
    );
    assert_eq!(window_rect(window.0), original_rect);
    assert_eq!(unsafe { IsWindowVisible(window.0) }, 0);
    assert_eq!(clip(), previous_clip);
    assert!(received
        .try_iter()
        .all(|event| !matches!(event, Input::Key { code: b'P', .. })));
    state.pointer_region_override.set(None);

    chord(window.0, b'D');
    assert_ne!(unsafe { IsIconic(window.0) }, 0);
    assert_ne!(unsafe { GetForegroundWindow() }, window.0);
    chord(window.0, b'Q');
    let mut quit = MSG::default();
    assert_ne!(
        unsafe { PeekMessageW(&mut quit, window.0, WM_CLOSE, WM_CLOSE, PM_REMOVE) },
        0
    );
}

struct TestWindow(HWND);

impl TestWindow {
    fn new(state: &State) -> Self {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide("PiuLinkLocalKeyFixture");
            let registration = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&registration), 0);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                320,
                220,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!window.is_null());
            SetWindowLongPtrW(window, GWLP_USERDATA, state as *const State as isize);
            assert_eq!(IsWindowVisible(window), 0);
            Self(window)
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
            DestroyWindow(self.0);
        }
    }
}

fn event(window: HWND, message: u32, key: usize, options: isize) {
    unsafe {
        SendMessageW(window, message, key, options);
    }
}

fn chord(window: HWND, key: u8) {
    for modifier in [VK_CONTROL, VK_MENU, VK_SHIFT] {
        event(window, WM_KEYDOWN, modifier as usize, 1);
    }
    event(window, WM_SYSKEYDOWN, key.into(), 1 | (1 << 29));
    event(window, WM_SYSKEYDOWN, key.into(), 1 | (1 << 29) | (1 << 30));
    for modifier in [VK_SHIFT, VK_MENU, VK_CONTROL] {
        event(window, WM_KEYUP, modifier as usize, 1);
    }
    event(window, WM_KEYUP, key.into(), 1);
}

fn clip() -> (i32, i32, i32, i32) {
    let mut rect = RECT::default();
    assert_ne!(unsafe { GetClipCursor(&mut rect) }, 0);
    (rect.left, rect.top, rect.right, rect.bottom)
}

fn window_rect(window: HWND) -> (i32, i32, i32, i32) {
    let mut rect = RECT::default();
    assert_ne!(unsafe { GetWindowRect(window, &mut rect) }, 0);
    (rect.left, rect.top, rect.right, rect.bottom)
}
