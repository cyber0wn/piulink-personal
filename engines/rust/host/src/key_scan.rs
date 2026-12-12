// GameStream normalizes keys to the US layout. This is the canonical table
// from Sunshine's src/platform/windows/keylayout.h.
#[rustfmt::skip]
const US_SCAN: [u8; 256] = [
    0, 0, 0, 70, 0, 0, 0, 0, 14, 15, 0, 0, 76, 28, 0, 0,
    42, 29, 56, 0, 58, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    57, 73, 81, 79, 71, 75, 72, 77, 80, 0, 0, 0, 84, 82, 83, 99,
    11, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0, 0, 0, 0, 0, 0,
    0, 30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24,
    25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44, 91, 92, 93, 0, 95,
    82, 79, 80, 81, 75, 76, 77, 71, 72, 73, 55, 78, 0, 74, 83, 53,
    59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88, 100, 101, 102, 103,
    104, 105, 106, 107, 108, 109, 110, 118, 0, 0, 0, 0, 0, 0, 0, 0,
    69, 70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    42, 54, 29, 29, 56, 56, 106, 105, 103, 104, 101, 102, 50, 32, 46, 48,
    25, 16, 36, 34, 108, 109, 107, 33, 0, 0, 39, 13, 51, 12, 52, 53,
    41, 115, 126, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 26, 43, 27, 40, 0,
    0, 0, 86, 0, 0, 0, 0, 0, 0, 113, 92, 123, 0, 111, 90, 0,
    0, 91, 0, 95, 0, 94, 0, 0, 0, 93, 0, 98, 0, 0, 0, 0,
];

pub fn scan_code(
    code: u8,
    packet_flags: u8,
    always_send_scancodes: bool,
    local_layout: impl FnOnce(u8) -> u16,
) -> u16 {
    const NON_NORMALIZED: u8 = 0x01;
    // PiuLink's Qt client sets this only for numeric keypad input. Deliver the
    // explicit virtual key so the server's Num Lock cannot turn it into navigation.
    if packet_flags & KEYPAD_CHARACTER != 0 && matches!(code, 0x60..=0x69 | 0x6e) {
        0
    } else if packet_flags & NON_NORMALIZED == 0 {
        u16::from(US_SCAN[usize::from(code)])
    } else if always_send_scancodes && !matches!(code, 0x13 | 0x5b | 0x5c) {
        local_layout(code)
    } else {
        0
    }
}

pub const KEYPAD_CHARACTER: u8 = 0x02;

pub fn extended(code: u8) -> bool {
    matches!(code, 0x21..=0x28 | 0x2d | 0x2e | 0x5b..=0x5d | 0x6f | 0xa3 | 0xa5)
}
