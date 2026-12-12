use windows_sys::Win32::Foundation::HWND;
use zeroize::Zeroizing;

const MAX_TEXT_UNITS: usize = 32_768;

fn decode(units: &[u16]) -> Option<Zeroizing<String>> {
    let end = units
        .iter()
        .take(MAX_TEXT_UNITS + 1)
        .position(|unit| *unit == 0)?;
    if end == 0 {
        return None;
    }
    let text = Zeroizing::new(String::from_utf16(&units[..end]).ok()?);
    if text.contains("\r\n") {
        Some(Zeroizing::new(text.replace("\r\n", "\n")))
    } else {
        Some(text)
    }
}

#[cfg(not(test))]
pub(super) fn read(window: HWND) -> Option<Zeroizing<String>> {
    use std::mem::size_of;
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    struct Clipboard;
    impl Drop for Clipboard {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    unsafe {
        if GetForegroundWindow() != window || OpenClipboard(window) == 0 {
            return None;
        }
        let _clipboard = Clipboard;
        const CF_UNICODETEXT: u32 = 13;
        let block = GetClipboardData(CF_UNICODETEXT);
        if block.is_null() {
            return None;
        }
        let length = (GlobalSize(block) / size_of::<u16>()).min(MAX_TEXT_UNITS + 1);
        let text = GlobalLock(block).cast::<u16>();
        if text.is_null() {
            return None;
        }
        let result = decode(std::slice::from_raw_parts(text, length));
        GlobalUnlock(block);
        result
    }
}

#[cfg(test)]
thread_local! {
    static FIXTURE: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(super) fn fixture(text: &str) {
    FIXTURE.with(|units| units.replace(text.encode_utf16().chain([0]).collect()));
}

#[cfg(test)]
pub(super) fn read(_window: HWND) -> Option<Zeroizing<String>> {
    FIXTURE.with(|units| decode(&units.borrow()))
}

#[cfg(test)]
#[test]
fn accepts_complete_bounded_unicode_only() {
    assert!(decode(&[0]).is_none());
    assert!(decode(&[0xd800, 0]).is_none());
    assert!(decode(&[b'a'.into()]).is_none());
    let mut upper_bound = vec![b'a'.into(); MAX_TEXT_UNITS + 1];
    assert!(decode(&upper_bound).is_none());
    *upper_bound.last_mut().unwrap() = 0;
    assert_eq!(decode(&upper_bound).unwrap().len(), MAX_TEXT_UNITS);
}
