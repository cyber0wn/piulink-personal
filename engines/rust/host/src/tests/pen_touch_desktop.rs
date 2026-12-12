use super::{media_crypto, pointer_packet, PointerTarget, SessionInput, Settings};
use std::{
    cell::RefCell,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::Pointer::{
                GetPointerInfo, GetPointerPenInfo, GetPointerTouchInfo, POINTER_INFO,
                POINTER_PEN_INFO, POINTER_TOUCH_INFO,
            },
            WindowsAndMessaging::*,
        },
    },
};
use windows_sys::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

#[derive(Clone, Copy, Debug)]
struct Observed {
    event: u32,
    info: POINTER_INFO,
    touch: Option<POINTER_TOUCH_INFO>,
    pen: Option<POINTER_PEN_INFO>,
}

thread_local! { static EVENTS: RefCell<Vec<Observed>> = const { RefCell::new(Vec::new()) }; }

unsafe extern "system" fn messages(window: HWND, event: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(event, WM_POINTERDOWN | WM_POINTERUP | WM_POINTERUPDATE) {
        let id = w.0 as u16 as u32;
        let mut info = POINTER_INFO::default();
        if unsafe { GetPointerInfo(id, &mut info) }.is_ok() {
            let mut touch = POINTER_TOUCH_INFO::default();
            let mut pen = POINTER_PEN_INFO::default();
            EVENTS.with_borrow_mut(|events| {
                events.push(Observed {
                    event,
                    info,
                    touch: (info.pointerType == PT_TOUCH
                        && unsafe { GetPointerTouchInfo(id, &mut touch) }.is_ok())
                    .then_some(touch),
                    pen: (info.pointerType == PT_PEN
                        && unsafe { GetPointerPenInfo(id, &mut pen) }.is_ok())
                    .then_some(pen),
                })
            });
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, event, w, l) }
}

struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn pump(input: &mut SessionInput, duration: Duration) {
    let until = Instant::now() + duration;
    while Instant::now() < until {
        input.poll_pointers();
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        thread::sleep(Duration::from_millis(4));
    }
}

#[test]
#[ignore = "opens a small test window on the secondary Windows display"]
fn encrypted_packets_dispatch_touch_and_pen_to_a_real_window() {
    let previous =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    assert!(!previous.is_null());
    let monitor = crate::display::active_displays()
        .into_iter()
        .find(|display| display["info"]["primary"] == false)
        .expect("a secondary output is required");
    let (_, selected) = crate::display::capture_target(monitor["device_id"].as_str(), None)
        .unwrap().unwrap();
    let output = selected.desc;
    let rect = output.DesktopCoordinates;
    let size = [rect.right - rect.left, rect.bottom - rect.top];
    let center = [rect.left + size[0] / 2, rect.top + size[1] / 2];
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }.unwrap().0);
    let class = WNDCLASSW {
        lpfnWndProc: Some(messages),
        hInstance: instance,
        lpszClassName: w!("PiuLinkPointerValidation"),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    let window = Window(
        unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.lpszClassName,
                w!("PiuLink pointer validation"),
                WS_POPUP | WS_VISIBLE,
                center[0] - 160,
                center[1] - 120,
                320,
                240,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .unwrap(),
    );
    let settings = Settings::read("");
    assert_ne!(settings.feature_flags() & 1, 0);
    assert_eq!(
        Settings::read("native_pen_touch = off").feature_flags() & 1,
        0
    );
    assert_eq!(Settings::read("mouse = off").feature_flags() & 1, 0);
    let mut input = SessionInput::new(settings);
    input
        .select_target(PointerTarget {
            monitor: output.Monitor.0 as usize,
            video: size.map(|v| v as u32),
        })
        .unwrap();
    let key = [61; 16];
    let mut seq = 1;
    let mut wire = |kind: u32, event: u8, id: u32, point: [f32; 2], buttons: u8| {
        let mut packet = [0; 36];
        packet[0..4].copy_from_slice(&32u32.to_be_bytes());
        packet[4..8].copy_from_slice(&kind.to_le_bytes());
        packet[8] = event;
        let offset = if kind == pointer_packet::TOUCH {
            packet[10..12].copy_from_slice(&270u16.to_le_bytes());
            packet[12..16].copy_from_slice(&id.to_le_bytes());
            16
        } else {
            packet[9] = 1;
            packet[10] = buttons;
            packet[24..26].copy_from_slice(&90u16.to_le_bytes());
            packet[26] = 35;
            12
        };
        for (at, value) in [
            (offset, point[0]),
            (offset + 4, point[1]),
            (offset + 8, 0.625f32),
            (28, 0.016),
            (32, 0.009),
        ] {
            packet[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut record = vec![0; 28 + packet.len()];
        record[24..26].copy_from_slice(&0x0206u16.to_le_bytes());
        record[26..28].copy_from_slice(&36u16.to_le_bytes());
        record[28..].copy_from_slice(&packet);
        assert!(media_crypto::control(&key, false, true, seq, &mut record));
        seq += 1;
        record
    };

    let center_point = [0.5, 0.5];
    let down = wire(pointer_packet::TOUCH, 1, 5, center_point, 0);
    let mut damaged = down.clone();
    damaged[8] ^= 1;
    input.receive(&key, &damaged).unwrap();
    pump(&mut input, Duration::from_millis(60));
    assert!(EVENTS.with_borrow(|events| events.is_empty()));
    input.receive(&key, &down).unwrap();
    input.receive(&key, &down).unwrap();
    pump(&mut input, Duration::from_millis(100));
    input
        .receive(&key, &wire(pointer_packet::TOUCH, 1, 29, [0.52, 0.49], 0))
        .unwrap();
    pump(&mut input, Duration::from_millis(1250));
    input
        .receive(&key, &wire(pointer_packet::TOUCH, 3, 5, [0.49, 0.49], 0))
        .unwrap();
    pump(&mut input, Duration::from_millis(70));
    input
        .receive(&key, &wire(pointer_packet::TOUCH, 2, 5, [0.0, 0.0], 0))
        .unwrap();
    pump(&mut input, Duration::from_millis(70));
    input
        .receive(&key, &wire(pointer_packet::TOUCH, 7, 0, [0.0, 0.0], 0))
        .unwrap();
    pump(&mut input, Duration::from_millis(100));
    for (event, buttons) in [(0, 0), (1, 0), (3, 0), (5, 1)] {
        input
            .receive(
                &key,
                &wire(pointer_packet::PEN, event, 0, center_point, buttons),
            )
            .unwrap();
        pump(&mut input, Duration::from_millis(70));
    }
    drop(input); // An in-contact pen must not survive session teardown.
    pump(&mut SessionInput::default(), Duration::from_millis(140));

    EVENTS.with_borrow(|events| {
        let down: Vec<_> = events
            .iter()
            .filter(|event| event.touch.is_some() && event.event == WM_POINTERDOWN)
            .collect();
        let up: Vec<_> = events
            .iter()
            .filter(|event| event.touch.is_some() && event.event == WM_POINTERUP)
            .collect();
        assert_eq!(down.len(), 2, "touch actions: {events:?}");
        assert_eq!(up.len(), 2, "touch releases: {events:?}");
        assert_ne!(down[0].info.pointerId, down[1].info.pointerId);
        assert!((down[0].info.ptPixelLocation.x - center[0]).abs() <= 1);
        assert!((down[0].info.ptPixelLocation.y - center[1]).abs() <= 1);
        assert_eq!(down[0].touch.unwrap().pressure, 640);
        assert!(
            events
                .iter()
                .filter(|event| event.touch.is_some() && event.event == WM_POINTERUPDATE)
                .count()
                >= 10
        );
        assert_eq!(up[0].info.pointerId, down[0].info.pointerId);
        assert_eq!(up[1].info.pointerId, down[1].info.pointerId);
        assert_eq!(up[1].info.ptPixelLocation, down[1].info.ptPixelLocation);
        let pen = events
            .iter()
            .filter_map(|event| event.pen.map(|pen| (event, pen)))
            .collect::<Vec<_>>();
        assert!(pen
            .iter()
            .any(|(event, info)| event.event == WM_POINTERDOWN && info.pressure == 640));
        assert!(pen
            .iter()
            .any(|(_, info)| info.penFlags & PEN_FLAG_BARREL != 0));
        assert!(pen.iter().any(|(_, info)| info.tiltX == -35));
        assert!(pen.iter().any(|(event, _)| event.event == WM_POINTERUP));
        println!(
            "2 touch contacts, {} updates, {} pen events on the secondary monitor",
            events.len() - down.len() - up.len() - pen.len(),
            pen.len()
        );
    });
    drop(window);
    unsafe { SetThreadDpiAwarenessContext(previous) };
}
