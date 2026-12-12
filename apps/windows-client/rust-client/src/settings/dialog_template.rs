use super::wide;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(super) struct Control {
    pub class: u16,
    pub id: u16,
    pub style: u32,
    pub position: [u16; 4],
    pub text: &'static str,
}

pub(super) fn build(title: &str, width: u16, height: u16, controls: &[Control]) -> Vec<u32> {
    let dword =
        |words: &mut Vec<u16>, value: u32| words.extend([value as u16, (value >> 16) as u16]);
    let mut words = Vec::new();
    dword(
        &mut words,
        WS_POPUP
            | WS_CLIPCHILDREN
            | WS_CAPTION
            | WS_SYSMENU
            | DS_MODALFRAME as u32
            | DS_SETFONT as u32
            | DS_CENTER as u32,
    );
    dword(&mut words, 0);
    words.extend([controls.len() as u16, 0, 0, width, height, 0, 0]);
    words.extend(wide(title));
    words.push(9);
    words.extend(wide("Segoe UI"));
    for control in controls {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        dword(&mut words, WS_CHILD | WS_VISIBLE | control.style);
        dword(&mut words, 0);
        words.extend(control.position);
        words.extend([control.id, u16::MAX, control.class]);
        words.extend(wide(control.text));
        words.push(0);
    }
    if words.len() % 2 != 0 {
        words.push(0);
    }
    words
        .chunks_exact(2)
        .map(|words| u32::from(words[0]) | (u32::from(words[1]) << 16))
        .collect()
}
