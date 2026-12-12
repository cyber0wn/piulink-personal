use std::{ptr, slice};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            OpenClipboard, SetClipboardData,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
    },
};
use zeroize::Zeroize;

const UNICODE_TEXT: u32 = 13;
const MAXIMUM_UNITS: usize = 32 * 1024;

pub struct Snapshot {
    pub sequence: u32,
    pub text: Option<String>,
    pub applied: bool,
}

struct ClipboardLock;

impl Drop for ClipboardLock {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

pub(crate) unsafe fn read_text(owner: HWND) -> Option<String> {
    if owner.is_null() || OpenClipboard(owner) == 0 {
        return None;
    }
    let _locked = ClipboardLock;
    read()
}

pub unsafe fn exchange(
    owner: HWND,
    expected: Option<u32>,
    incoming: Option<&str>,
) -> Option<Snapshot> {
    if owner.is_null() || OpenClipboard(owner) == 0 {
        return None;
    }
    let _locked = ClipboardLock;
    let sequence = GetClipboardSequenceNumber();
    if let (Some(expected), Some(incoming)) = (expected, incoming) {
        if expected == sequence {
            return write(incoming).then(|| Snapshot {
                sequence: GetClipboardSequenceNumber(),
                text: None,
                applied: true,
            });
        }
    }
    let text = if expected.is_some_and(|expected| expected != sequence) {
        read()
    } else {
        None
    };
    Some(Snapshot {
        sequence,
        text,
        applied: false,
    })
}

unsafe fn read() -> Option<String> {
    let data = GetClipboardData(UNICODE_TEXT);
    if data.is_null() {
        return None;
    }
    let size = (GlobalSize(data) / size_of::<u16>()).min(MAXIMUM_UNITS + 1);
    let bytes = GlobalLock(data).cast::<u16>();
    if bytes.is_null() {
        return None;
    }
    let contents = decode(slice::from_raw_parts(bytes, size));
    GlobalUnlock(data);
    contents
}

fn decode(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&value| value == 0)?;
    (end <= MAXIMUM_UNITS)
        .then(|| String::from_utf16(&units[..end]).ok())
        .flatten()
}

unsafe fn write(text: &str) -> bool {
    let mut units: Vec<_> = text.encode_utf16().take(MAXIMUM_UNITS + 1).collect();
    if units.len() > MAXIMUM_UNITS || units.contains(&0) {
        units.zeroize();
        return false;
    }
    units.push(0);
    let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * size_of::<u16>());
    if memory.is_null() {
        units.zeroize();
        return false;
    }
    let output = GlobalLock(memory).cast::<u16>();
    if output.is_null() {
        units.zeroize();
        GlobalFree(memory);
        return false;
    }
    ptr::copy_nonoverlapping(units.as_ptr(), output, units.len());
    units.zeroize();
    GlobalUnlock(memory);
    if EmptyClipboard() != 0 && !SetClipboardData(UNICODE_TEXT, memory).is_null() {
        return true; // The system now owns the allocated text.
    }
    GlobalFree(memory);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bounded_terminated_unicode_text_is_copied() {
        assert_eq!(decode(&[0x4e2d, 0x6587, 0]).as_deref(), Some("中文"));
        assert_eq!(decode(&[0xd800, 0]), None);
        assert_eq!(decode(&[1, 2]), None);
        let mut excessive = vec![1; MAXIMUM_UNITS + 1];
        excessive.push(0);
        assert_eq!(decode(&excessive), None);
    }
}
