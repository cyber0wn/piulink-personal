//! Translate authenticated GameStream input reports for a captured macOS display.
//! The session must authenticate the sender before passing reports to this backend.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{c_char, c_void},
    io,
    ptr::{addr_of, NonNull},
    time::{Duration, Instant},
};

#[path = "input_focus.rs"]
mod focus;
#[path = "../../wire/keyboard.rs"]
mod keyboard;

const SHIFT: u8 = 1;
const CONTROL: u8 = 2;
const OPTION: u8 = 4;
const COMMAND: u8 = 8;
const CG_NUMERIC_PAD: u64 = 0x200000;
const CG_LEFT_DOWN: u32 = 1;
const CG_LEFT_UP: u32 = 2;
const CG_RIGHT_DOWN: u32 = 3;
const CG_RIGHT_UP: u32 = 4;
const CG_MOVE: u32 = 5;
const CG_LEFT_DRAG: u32 = 6;
const CG_RIGHT_DRAG: u32 = 7;
const CG_OTHER_DOWN: u32 = 25;
const CG_OTHER_UP: u32 = 26;
const CG_OTHER_DRAG: u32 = 27;
const CG_MOUSE_CLICK_STATE: u32 = 1;
const CG_MOUSE_DELTA_X: u32 = 4;
const CG_MOUSE_DELTA_Y: u32 = 5;
const CG_PIXEL_SCROLL: u32 = 0;
const VERTICAL_WHEEL: u32 = 10;
const HORIZONTAL_WHEEL: u32 = 0x55000001;
const UTF8_TEXT: u32 = 0x17;
// Moonlight sends text in chunks of at most 32 bytes on UTF-8 boundaries.
const MAX_UTF8_TEXT_BYTES: usize = 32;
const UNMAPPED_VIRTUAL_KEY: u16 = 0xff;
// One GameStream wheel tick is 120 units. Quartz uses about 10 pixels per line.
const WHEEL_UNITS_PER_PIXEL: i32 = 12;
const MULTI_CLICK_SLOP_POINTS: f64 = 4.0;

type DisplayId = u32;
type EventRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Bounds {
    origin: Point,
    size: Size,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGMainDisplayID() -> DisplayId;
    fn CGDisplayIsActive(display: DisplayId) -> u32;
    fn CGDisplayBounds(display: DisplayId) -> Bounds;
    fn CGEventCreate(source: EventRef) -> EventRef;
    fn CGEventCreateKeyboardEvent(source: EventRef, key: u16, pressed: bool) -> EventRef;
    fn CGEventKeyboardSetUnicodeString(event: EventRef, length: usize, text: *const u16);
    fn CGEventCreateMouseEvent(source: EventRef, kind: u32, at: Point, button: u32) -> EventRef;
    fn CGEventCreateScrollWheelEvent2(
        source: EventRef,
        units: u32,
        wheels: u32,
        vertical: i32,
        horizontal: i32,
        unused: i32,
    ) -> EventRef;
    fn CGEventGetLocation(event: EventRef) -> Point;
    fn CGEventSetLocation(event: EventRef, point: Point);
    fn CGEventSetFlags(event: EventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: EventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: EventRef);
    fn CGEventPostToPid(pid: i32, event: EventRef);
    fn pl_macos_visible_loginwindow() -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *const c_void);
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    #[link_name = "OBJC_CLASS_$_NSEvent"]
    static NS_EVENT_CLASS: u8;
}

#[link(name = "objc")]
extern "C" {
    fn sel_registerName(name: *const c_char) -> *const c_void;
    #[link_name = "objc_msgSend"]
    fn send_event_double(class: *const c_void, selector: *const c_void) -> f64;
}

struct Event(NonNull<c_void>);

impl Event {
    fn new(raw: EventRef) -> io::Result<Self> {
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| io::Error::other("CoreGraphics could not create an input event"))
    }

    fn post(&self, flags: u64) {
        // The retained object is valid through both calls.
        unsafe {
            CGEventSetFlags(self.0.as_ptr(), flags);
            CGEventPost(0, self.0.as_ptr()); // kCGHIDEventTap
        }
    }

    fn post_to_loginwindow(&self, flags: u64) -> io::Result<()> {
        if !crate::auto_unlock::can_auto_unlock() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "desktop is unlocked"));
        }
        let pid = unsafe { pl_macos_visible_loginwindow() };
        if pid <= 0 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "loginwindow is not visible"));
        }
        unsafe {
            CGEventSetFlags(self.0.as_ptr(), flags);
            CGEventPostToPid(pid, self.0.as_ptr());
        }
        Ok(())
    }

    fn set_click_count(&self, count: i64) {
        unsafe { CGEventSetIntegerValueField(self.0.as_ptr(), CG_MOUSE_CLICK_STATE, count) };
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // Each CGEventCreate variant returns one owned retain.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

/// A decoded input report with macOS virtual-key and button identifiers.
#[derive(Debug, PartialEq, Eq)]
pub enum InputReport {
    Key {
        code: u16,
        modifiers: u8,
        pressed: bool,
    },
    Absolute {
        position: [i16; 2],
        extent: [i16; 2],
    },
    Relative {
        delta: [i16; 2],
    },
    Button {
        index: u32,
        pressed: bool,
    },
    Scroll {
        distance: i16,
        horizontal: bool,
    },
    Text {
        text: String,
    },
}

/// Decodes the report without moving the pointer or posting a local event.
pub fn decode_packet(body: &[u8]) -> Option<InputReport> {
    let header = body.get(..8)?;
    let declared = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
    if declared != body.len() - 4 {
        return None;
    }
    let kind = u32::from_le_bytes(header[4..8].try_into().ok()?);
    let short = |offset| i16::from_be_bytes([body[offset], body[offset + 1]]);
    match (kind, body.len()) {
        (3 | 4, 14) => {
            let mut key = keyboard::Key {
                code: 0,
                flags: 0,
                modifiers: 0,
                release: false,
            };
            if !keyboard::pl_read_key(body.try_into().ok()?, &mut key) {
                return None;
            }
            Some(InputReport::Key {
                code: mac_key(key.code)?,
                modifiers: key.modifiers,
                pressed: !key.release,
            })
        }
        (5, 18) => {
            let extent = [short(14), short(16)];
            (extent[0] > 0 && extent[1] > 0).then(|| InputReport::Absolute {
                position: [short(8), short(10)],
                extent,
            })
        }
        (7, 12) => Some(InputReport::Relative {
            delta: [short(8), short(10)],
        }),
        (8 | 9, 9) => {
            // GameStream orders left, middle, right. CoreGraphics orders left, right, middle.
            let index = match body[8] {
                1 => 0,
                2 => 2,
                3 => 1,
                4 => 3,
                5 => 4,
                _ => return None,
            };
            Some(InputReport::Button {
                index,
                pressed: kind == 8,
            })
        }
        (VERTICAL_WHEEL, 14) | (HORIZONTAL_WHEEL, 10) => Some(InputReport::Scroll {
            distance: short(8),
            horizontal: kind == HORIZONTAL_WHEEL,
        }),
        (UTF8_TEXT, length) if (9..=8 + MAX_UTF8_TEXT_BYTES).contains(&length) => {
            let text = std::str::from_utf8(&body[8..]).ok()?.to_owned();
            Some(InputReport::Text { text })
        }
        _ => None,
    }
}

fn unicode_event(text: &[u16], pressed: bool) -> io::Result<Event> {
    let event = Event::new(unsafe {
        CGEventCreateKeyboardEvent(std::ptr::null_mut(), UNMAPPED_VIRTUAL_KEY, pressed)
    })?;
    // Quartz copies the complete UTF-16 string into the event.
    unsafe { CGEventKeyboardSetUnicodeString(event.0.as_ptr(), text.len(), text.as_ptr()) };
    Ok(event)
}

fn display_point(
    bounds: Bounds,
    video: [u32; 2],
    point: [i16; 2],
    extent: [i16; 2],
) -> Option<Point> {
    let display = [bounds.size.width, bounds.size.height];
    if display.iter().any(|size| !size.is_finite() || *size <= 0.0) {
        return None;
    }
    let scale = (f64::from(video[0]) / display[0]).min(f64::from(video[1]) / display[1]);
    let position = |axis: usize| {
        let size = f64::from(video[axis]);
        let margin = ((size - scale * display[axis]) * 0.5).max(0.0);
        let coord = f64::from(point[axis]) * size / f64::from(extent[axis]);
        ((coord - margin) / scale).clamp(0.0, (display[axis] - 1.0).max(0.0))
    };
    Some(Point {
        x: bounds.origin.x + position(0),
        y: bounds.origin.y + position(1),
    })
}

fn step_pointer(bounds: Bounds, point: Point, delta: [i16; 2]) -> Option<Point> {
    let Size { width, height } = bounds.size;
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let origin = bounds.origin;
    Some(Point {
        x: (point.x + f64::from(delta[0])).clamp(origin.x, origin.x + (width - 1.0).max(0.0)),
        y: (point.y + f64::from(delta[1])).clamp(origin.y, origin.y + (height - 1.0).max(0.0)),
    })
}

fn wheel_axes(remainder: &mut [i32; 2], horizontal: bool, distance: i16) -> [i32; 2] {
    let axis = usize::from(horizontal);
    let total = remainder[axis] + i32::from(distance);
    remainder[axis] = total % WHEEL_UNITS_PER_PIXEL;
    let pixels = total / WHEEL_UNITS_PER_PIXEL;
    if horizontal {
        // GameStream positive X scrolls right, Quartz positive wheel 2 scrolls left.
        [0, -pixels]
    } else {
        [pixels, 0]
    }
}


fn mac_key(code: u8) -> Option<u16> {
    // GameStream uses Windows virtual-key identifiers, not Windows scan codes.
    // macOS codes below are from the SDK's HIToolbox/Events.h.
    const LETTERS: [u16; 26] = [
        0x00, 0x0b, 0x08, 0x02, 0x0e, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2e, 0x2d, 0x1f,
        0x23, 0x0c, 0x0f, 0x01, 0x11, 0x20, 0x09, 0x0d, 0x07, 0x10, 0x06,
    ];
    const NUMBERS: [u16; 10] = [0x1d, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19];
    const KEYPAD: [u16; 10] = [0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5b, 0x5c];
    const FUNCTIONS: [u16; 20] = [
        0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f, 0x69, 0x6b, 0x71,
        0x6a, 0x40, 0x4f, 0x50, 0x5a,
    ];
    Some(match code {
        b'A'..=b'Z' => LETTERS[usize::from(code - b'A')],
        b'0'..=b'9' => NUMBERS[usize::from(code - b'0')],
        0x60..=0x69 => KEYPAD[usize::from(code - 0x60)],
        0x70..=0x83 => FUNCTIONS[usize::from(code - 0x70)],
        0x08 => 0x33, // Backspace
        0x09 => 0x30, // Tab
        0x0d => 0x24, // Return
        0x10 | 0xa0 => 0x38,
        0x11 | 0xa2 => 0x3b,
        0x12 | 0xa4 => 0x3a,
        0x14 => 0x39, // Caps Lock
        0x1b => 0x35, // Escape
        0x20 => 0x31, // Space
        0x21 => 0x74, // Page Up
        0x22 => 0x79, // Page Down
        0x23 => 0x77, // End
        0x24 => 0x73, // Home
        0x25 => 0x7b,
        0x26 => 0x7e,
        0x27 => 0x7c,
        0x28 => 0x7d,
        0x2e => 0x75, // Forward Delete
        0x5b => 0x37,
        0x5c => 0x36,
        0x5d => 0x6e, // Context menu
        0x6a => 0x43,
        0x6b => 0x45,
        0x6d => 0x4e,
        0x6e => 0x41,
        0x6f => 0x4b,
        0x90 => 0x47, // Keypad Clear
        0xa1 => 0x3c,
        0xa3 => 0x3e,
        0xa5 => 0x3d,
        0xba => 0x29, // Semicolon
        0xbb => 0x18, // Equals
        0xbc => 0x2b, // Comma
        0xbd => 0x1b, // Minus
        0xbe => 0x2f, // Period
        0xbf => 0x2c, // Slash
        0xc0 => 0x32, // Grave
        0xdb => 0x21, // Left bracket
        0xdc => 0x2a, // Backslash
        0xdd => 0x1e, // Right bracket
        0xde => 0x27, // Quote
        0xe2 => 0x0a, // ISO Section
        _ => return None,
    })
}

fn modifier(key: u16) -> u8 {
    match key {
        0x38 | 0x3c => SHIFT,
        0x3b | 0x3e => CONTROL,
        0x3a | 0x3d => OPTION,
        0x36 | 0x37 => COMMAND,
        _ => 0,
    }
}

fn cg_flags(modifiers: u8) -> u64 {
    // The four masks in CGEventTypes.h share the same bit order as the wire flags.
    u64::from(modifiers & (SHIFT | CONTROL | OPTION | COMMAND)) << 17
}

fn mouse_event(button: u32, pressed: bool) -> u32 {
    match (button, pressed) {
        (0, true) => CG_LEFT_DOWN,
        (0, false) => CG_LEFT_UP,
        (1, true) => CG_RIGHT_DOWN,
        (1, false) => CG_RIGHT_UP,
        (_, true) => CG_OTHER_DOWN,
        (_, false) => CG_OTHER_UP,
    }
}

fn double_click_interval() -> Duration {
    // NSEvent.doubleClickInterval returns a C double on both supported Mac ABIs.
    let seconds = unsafe {
        let selector = sel_registerName(c"doubleClickInterval".as_ptr());
        send_event_double(addr_of!(NS_EVENT_CLASS).cast(), selector)
    };
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|duration| !duration.is_zero())
        .unwrap_or(Duration::from_millis(500))
}

fn near_click(origin: Point, position: Point) -> bool {
    (origin.x - position.x).abs() <= MULTI_CLICK_SLOP_POINTS
        && (origin.y - position.y).abs() <= MULTI_CLICK_SLOP_POINTS
}

struct Press {
    origin: Point,
    started: Instant,
    count: i64,
    eligible: bool,
}

struct Clicks {
    held: BTreeMap<u32, Press>,
    previous: Option<(u32, Press)>,
    interval: Duration,
}

impl Clicks {
    fn new(interval: Duration) -> Self {
        Self {
            held: BTreeMap::new(),
            previous: None,
            interval,
        }
    }

    fn press(&mut self, button: u32, at: Point, now: Instant) -> i64 {
        let single_button = self.held.is_empty();
        let count = self
            .previous
            .take()
            .filter(|(previous_button, press)| {
                single_button
                    && *previous_button == button
                    && now.saturating_duration_since(press.started) <= self.interval
                    && near_click(press.origin, at)
            })
            .map_or(1, |(_, press)| press.count.saturating_add(1));
        for press in self.held.values_mut() {
            press.eligible = false;
        }
        self.held.insert(
            button,
            Press {
                origin: at,
                started: now,
                count,
                eligible: single_button,
            },
        );
        count
    }

    fn release(&mut self, button: u32, at: Point, now: Instant) -> i64 {
        // The caller filters out button-up packets without a matching press.
        let press = self.held.remove(&button).unwrap();
        let count = press.count;
        self.previous = (press.eligible
            && now.saturating_duration_since(press.started) <= self.interval
            && near_click(press.origin, at))
        .then_some((button, press));
        count
    }

    fn motion(&mut self, at: Point) {
        self.previous
            .take_if(|(_, press)| !near_click(press.origin, at));
        for press in self.held.values_mut() {
            press.eligible &= near_click(press.origin, at);
        }
    }
}

/// Session-owned CoreGraphics input. Drops held keys and buttons when the session ends.
pub struct Input {
    display: DisplayId,
    video: [u32; 2],
    keys: BTreeSet<u16>,
    clicks: Clicks,
    pointer: Option<Point>,
    wheel_remainder: [i32; 2],
}

impl Input {
    /// Checks Accessibility permission without displaying a system prompt.
    pub fn has_access() -> bool {
        unsafe { CGPreflightPostEventAccess() }
    }

    /// Call only in response to a user's request to allow remote input.
    pub fn request_access() -> bool {
        unsafe { CGRequestPostEventAccess() }
    }

    pub fn new(display: Option<u32>, video: [u32; 2]) -> io::Result<Self> {
        if video.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Empty video extent",
            ));
        }
        if !Self::has_access() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Allow Accessibility access for PiuLink in System Settings to enable remote input",
            ));
        }
        let display = display.unwrap_or_else(Self::main_display);
        if !Self::display_active(display) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Capture display is inactive",
            ));
        }
        Ok(Self {
            display,
            video,
            keys: BTreeSet::new(),
            clicks: Clicks::new(double_click_interval()),
            pointer: None,
            wheel_remainder: [0; 2],
        })
    }

    pub fn display_active(display: u32) -> bool {
        // CoreGraphics can return an error value for an unknown display ID.
        unsafe { CGDisplayIsActive(display) == 1 }
    }

    pub fn main_display() -> u32 {
        unsafe { CGMainDisplayID() }
    }

    /// Normalized pointer and optional caret geometry for the captured display.
    pub fn viewport(
        display: u32,
        include_caret: bool,
    ) -> Option<(Option<(f64, f64)>, Option<(f64, f64)>)> {
        focus::viewport(display, include_caret)
    }

    /// Reads only whether a visible focused editor is under the user’s pointer.
    pub fn text_focus_at_pointer(display: u32) -> Option<bool> {
        focus::text_focus_at_pointer(display)
    }

    /// Handles a decrypted and authenticated input report. Unknown or malformed reports return false.
    pub fn handle_packet(&mut self, body: &[u8]) -> io::Result<bool> {
        match decode_packet(body) {
            Some(InputReport::Key {
                code,
                modifiers,
                pressed,
            }) => self.key(code, pressed, modifiers)?,
            Some(InputReport::Absolute { position, extent }) => self.absolute(position, extent)?,
            Some(InputReport::Relative { delta }) => self.relative(delta)?,
            Some(InputReport::Button { index, pressed }) => self.button(index, pressed)?,
            Some(InputReport::Scroll {
                distance,
                horizontal,
            }) => self.scroll(distance, horizontal)?,
            Some(InputReport::Text { text }) => self.text(&text)?,
            None => return Ok(false),
        }
        Ok(true)
    }

    fn text(&self, text: &str) -> io::Result<()> {
        let mut units = [0u16; 2];
        for ch in text.chars() {
            let encoded = ch.encode_utf16(&mut units);
            let press = unicode_event(encoded, true)?;
            let release = unicode_event(encoded, false)?;
            // Text reports carry characters directly and do not inherit shortcut modifiers.
            press.post(0);
            release.post(0);
        }
        Ok(())
    }

    pub(crate) fn send_auto_unlock_key(code: u16, flags: u64) -> io::Result<()> {
        if !Self::has_access() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Allow Accessibility access for PiuLink in System Settings to enable remote input",
            ));
        }
        let press = Event::new(unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), code, true) })?;
        let release = Event::new(unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), code, false) })?;
        press.post_to_loginwindow(flags)?;
        release.post_to_loginwindow(flags)
    }

    pub(crate) fn send_auto_unlock_text(text: &str) -> io::Result<()> {
        if !Self::has_access() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Allow Accessibility access for PiuLink in System Settings to enable remote input",
            ));
        }
        let mut units = zeroize::Zeroizing::new([0u16; 2]);
        for ch in text.chars() {
            let encoded = ch.encode_utf16(&mut *units);
            unicode_event(encoded, true)?.post_to_loginwindow(0)?;
            unicode_event(encoded, false)?.post_to_loginwindow(0)?;
        }
        Ok(())
    }

    fn modifiers(&self, except: Option<u16>) -> u8 {
        self.keys
            .iter()
            .copied()
            .filter(|key| Some(*key) != except)
            .fold(0, |mask, key| mask | modifier(key))
    }

    fn key(&mut self, code: u16, pressed: bool, wire_modifiers: u8) -> io::Result<()> {
        let held = self.keys.contains(&code);
        if !pressed && !held {
            return Ok(());
        }
        let current_modifier = modifier(code);
        let modifiers = if pressed {
            self.modifiers(None) | wire_modifiers | current_modifier
        } else {
            self.modifiers(Some(code)) | (wire_modifiers & !current_modifier)
        };
        let mut flags = cg_flags(modifiers);
        if matches!(code, 0x41 | 0x43 | 0x45 | 0x47 | 0x4b..=0x4e | 0x51..=0x59 | 0x5b | 0x5c) {
            flags |= CG_NUMERIC_PAD;
        }
        let event =
            Event::new(unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), code, pressed) })?;
        if pressed && held && current_modifier == 0 {
            unsafe { CGEventSetIntegerValueField(event.0.as_ptr(), 8, 1) }; // kCGKeyboardEventAutorepeat
        }
        event.post(flags);
        if pressed {
            self.keys.insert(code);
        } else {
            self.keys.remove(&code);
        }
        Ok(())
    }

    fn display_bounds(&self) -> io::Result<Bounds> {
        if !Self::display_active(self.display) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Capture display is inactive",
            ));
        }
        Ok(unsafe { CGDisplayBounds(self.display) })
    }

    fn absolute(&mut self, position: [i16; 2], extent: [i16; 2]) -> io::Result<()> {
        let at = display_point(self.display_bounds()?, self.video, position, extent).ok_or_else(
            || io::Error::new(io::ErrorKind::NotFound, "Capture display has no bounds"),
        )?;
        self.motion(at, None)
    }

    fn relative(&mut self, delta: [i16; 2]) -> io::Result<()> {
        let at = step_pointer(self.display_bounds()?, self.pointer_location()?, delta).ok_or_else(
            || io::Error::new(io::ErrorKind::NotFound, "Capture display has no bounds"),
        )?;
        self.motion(at, Some(delta))
    }

    fn motion(&mut self, at: Point, delta: Option<[i16; 2]>) -> io::Result<()> {
        let event = Self::mouse_motion_event(&self.clicks, at, delta)?;
        event.post(cg_flags(self.modifiers(None)));
        self.clicks.motion(at);
        self.pointer = Some(at);
        Ok(())
    }

    fn mouse_motion_event(
        clicks: &Clicks,
        at: Point,
        delta: Option<[i16; 2]>,
    ) -> io::Result<Event> {
        let (kind, button, count) = match clicks.held.first_key_value() {
            Some((&button, press)) => (
                match button {
                    0 => CG_LEFT_DRAG,
                    1 => CG_RIGHT_DRAG,
                    _ => CG_OTHER_DRAG,
                },
                button,
                press.count,
            ),
            None => (CG_MOVE, 0, 0),
        };
        let event = Self::mouse_event(kind, at, button)?;
        if count > 0 {
            event.set_click_count(count);
        }
        if let Some([x, y]) = delta {
            unsafe {
                CGEventSetIntegerValueField(event.0.as_ptr(), CG_MOUSE_DELTA_X, i64::from(x));
                CGEventSetIntegerValueField(event.0.as_ptr(), CG_MOUSE_DELTA_Y, i64::from(y));
            }
        }
        Ok(event)
    }

    fn button(&mut self, index: u32, pressed: bool) -> io::Result<()> {
        if pressed == self.clicks.held.contains_key(&index) {
            return Ok(());
        }
        let at = self.pointer_location()?;
        let event = Self::mouse_event(mouse_event(index, pressed), at, index)?;
        let now = Instant::now();
        let count = if pressed {
            self.clicks.press(index, at, now)
        } else {
            self.clicks.release(index, at, now)
        };
        event.set_click_count(count);
        event.post(cg_flags(self.modifiers(None)));
        Ok(())
    }

    fn scroll(&mut self, distance: i16, horizontal: bool) -> io::Result<()> {
        let [vertical, horizontal] = wheel_axes(&mut self.wheel_remainder, horizontal, distance);
        if vertical == 0 && horizontal == 0 {
            return Ok(());
        }
        let event = Event::new(unsafe {
            CGEventCreateScrollWheelEvent2(
                std::ptr::null_mut(),
                CG_PIXEL_SCROLL,
                2,
                vertical,
                horizontal,
                0,
            )
        })?;
        if let Some(point) = self.pointer {
            unsafe { CGEventSetLocation(event.0.as_ptr(), point) };
        }
        event.post(cg_flags(self.modifiers(None)));
        Ok(())
    }

    fn pointer_location(&self) -> io::Result<Point> {
        if let Some(point) = self.pointer {
            return Ok(point);
        }
        let event = Event::new(unsafe { CGEventCreate(std::ptr::null_mut()) })?;
        Ok(unsafe { CGEventGetLocation(event.0.as_ptr()) })
    }

    fn mouse_event(kind: u32, at: Point, button: u32) -> io::Result<Event> {
        Event::new(unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), kind, at, button) })
    }

    pub fn release_all(&mut self) -> io::Result<()> {
        let mut first_error = None;
        for button in self.clicks.held.keys().copied().collect::<Vec<_>>() {
            if let Err(error) = self.button(button, false) {
                first_error.get_or_insert(error);
            }
        }
        self.clicks.previous = None;
        for key in self.keys.iter().copied().collect::<Vec<_>>() {
            if let Err(error) = self.key(key, false, 0) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventGetType(event: EventRef) -> u32;
        fn CGEventGetIntegerValueField(event: EventRef, field: u32) -> i64;
        fn CGEventKeyboardGetUnicodeString(
            event: EventRef,
            max_length: usize,
            actual_length: *mut usize,
            text: *mut u16,
        );
    }

    #[test]
    fn timed_clicks_carry_native_click_count_on_down_up_and_drag() {
        let at = Point { x: 30.0, y: 30.0 };
        let mut clicks = Clicks::new(Duration::from_millis(500));
        let start = Instant::now();
        let step = |millis| start + Duration::from_millis(millis);
        let check = |kind, count, expected| {
            let event = Input::mouse_event(kind, at, 0).unwrap();
            event.set_click_count(count);
            // Inspect a real Quartz event without posting it to the user's session.
            assert_eq!(
                unsafe { CGEventGetIntegerValueField(event.0.as_ptr(), CG_MOUSE_CLICK_STATE) },
                expected,
            );
        };

        for (down, count) in [(0, 1), (100, 2), (200, 3)] {
            check(CG_LEFT_DOWN, clicks.press(0, at, step(down)), count);
            check(CG_LEFT_DRAG, clicks.held[&0].count, count);
            check(CG_LEFT_UP, clicks.release(0, at, step(down + 10)), count);
        }
        assert!(!double_click_interval().is_zero());
        clicks.previous.as_mut().unwrap().1.count = i64::MAX;
        assert_eq!(clicks.press(0, at, step(300)), i64::MAX);
    }

    #[test]
    fn click_chains_reset_after_time_distance_drag_and_button_switch() {
        let at = Point { x: 30.0, y: 30.0 };
        let far = Point { x: 35.0, y: 30.0 };
        let mut clicks = Clicks::new(Duration::from_millis(300));
        let start = Instant::now();
        let step = |millis| start + Duration::from_millis(millis);
        let click = |clicks: &mut Clicks, button, point, time| {
            let count = clicks.press(button, point, step(time));
            assert_eq!(clicks.release(button, point, step(time + 10)), count);
            count
        };

        assert_eq!(click(&mut clicks, 0, at, 0), 1);
        assert_eq!(click(&mut clicks, 0, at, 310), 1);
        assert_eq!(click(&mut clicks, 0, far, 340), 1);
        clicks.motion(at);
        clicks.motion(far);
        assert_eq!(click(&mut clicks, 0, far, 380), 1);
        assert_eq!(clicks.press(0, far, step(420)), 2);
        clicks.motion(at);
        clicks.motion(far);
        assert_eq!(clicks.release(0, far, step(450)), 2);
        assert_eq!(click(&mut clicks, 0, far, 490), 1);
        assert_eq!(click(&mut clicks, 1, far, 520), 1);
        assert_eq!(click(&mut clicks, 0, far, 550), 1);
    }

    fn absolute_report(point: [i16; 2], extent: [i16; 2]) -> [u8; 18] {
        let mut packet = [0; 18];
        packet[..4].copy_from_slice(&14u32.to_be_bytes());
        packet[4..8].copy_from_slice(&5u32.to_le_bytes());
        packet[8..10].copy_from_slice(&point[0].to_be_bytes());
        packet[10..12].copy_from_slice(&point[1].to_be_bytes());
        packet[14..16].copy_from_slice(&extent[0].to_be_bytes());
        packet[16..18].copy_from_slice(&extent[1].to_be_bytes());
        packet
    }

    #[test]
    fn parses_reports_and_rejects_malformed_extents_lengths_and_buttons() {
        let packet = absolute_report([-1, 300], [320, 240]);
        assert!(matches!(
            decode_packet(&packet),
            Some(InputReport::Absolute {
                position: [-1, 300],
                extent: [320, 240]
            })
        ));
        assert!(decode_packet(&absolute_report([10, 10], [0, 240])).is_none());
        assert!(decode_packet(&packet[..17]).is_none());

        let mut bad_size = packet;
        bad_size[3] = 13;
        assert!(decode_packet(&bad_size).is_none());

        let mut middle_up = [0, 0, 0, 5, 9, 0, 0, 0, 2];
        assert!(matches!(
            decode_packet(&middle_up),
            Some(InputReport::Button {
                index: 2,
                pressed: false
            })
        ));
        middle_up[8] = 0;
        assert!(decode_packet(&middle_up).is_none());

        let mut key = [0; 14];
        keyboard::pl_write_key(&mut key, 0x8041, 4, SHIFT, 0, true);
        assert_eq!(
            decode_packet(&key),
            Some(InputReport::Key {
                code: 0x00,
                modifiers: SHIFT,
                pressed: false,
            })
        );
    }

    #[test]
    fn trackpad_tap_releases_drag_and_preserves_quartz_motion() {
        let at = Point { x: 30.0, y: 30.0 };
        let now = Instant::now();
        let mut clicks = Clicks::new(Duration::from_millis(500));
        let tap = |magic| [0, 0, 0, 5, magic, 0, 0, 0, 1];
        let apply = |clicks: &mut Clicks, packet| {
            let Some(InputReport::Button { index, pressed }) = decode_packet(&tap(packet)) else {
                panic!("invalid trackpad button packet");
            };
            if pressed {
                clicks.press(index, at, now);
            } else if clicks.held.contains_key(&index) {
                clicks.release(index, at, now);
            }
        };
        apply(&mut clicks, 8);
        let drag = Input::mouse_motion_event(&clicks, at, Some([5, -3])).unwrap();
        assert_eq!(unsafe { CGEventGetType(drag.0.as_ptr()) }, CG_LEFT_DRAG);
        apply(&mut clicks, 9);

        let destination = Point { x: 35.0, y: 27.0 };
        let moved = Input::mouse_motion_event(&clicks, destination, Some([5, -3])).unwrap();
        let raw = moved.0.as_ptr();
        // Inspect the Quartz event without moving the system pointer.
        assert_eq!(unsafe { CGEventGetType(raw) }, CG_MOVE);
        assert_eq!(unsafe { CGEventGetLocation(raw) }, destination);
        assert_eq!(
            unsafe { CGEventGetIntegerValueField(raw, CG_MOUSE_DELTA_X) },
            5
        );
        assert_eq!(
            unsafe { CGEventGetIntegerValueField(raw, CG_MOUSE_DELTA_Y) },
            -3
        );
    }

    #[test]
    fn maps_windows_virtual_keys_to_mac_layout_positions() {
        assert_eq!(mac_key(b'A'), Some(0x00));
        assert_eq!(mac_key(b'Z'), Some(0x06));
        assert_eq!(mac_key(b'0'), Some(0x1d));
        assert_eq!(mac_key(0x60), Some(0x52));
        assert_eq!(mac_key(0x08), Some(0x33));
        assert_eq!(mac_key(0x2e), Some(0x75));
        assert_eq!(mac_key(0x5b), Some(0x37));
        assert_eq!(mac_key(0xa3), Some(0x3e));
        assert_eq!(mac_key(0xff), None);
        assert_eq!(cg_flags(SHIFT | OPTION | 0x80), 0xa0000);
        assert_eq!(mouse_event(1, true), CG_RIGHT_DOWN);
        assert_eq!(mouse_event(2, false), CG_OTHER_UP);
    }

    #[test]
    fn compensates_letterboxing_and_keeps_edges_inside_the_target_display() {
        let bounds = Bounds {
            origin: Point {
                x: -1000.0,
                y: 50.0,
            },
            size: Size {
                width: 1000.0,
                height: 500.0,
            },
        };
        assert_eq!(
            display_point(bounds, [1000, 1000], [500, 500], [1000, 1000]),
            Some(Point {
                x: -500.0,
                y: 300.0
            })
        );
        assert_eq!(
            display_point(bounds, [1000, 1000], [1000, 1000], [1000, 1000]),
            Some(Point { x: -1.0, y: 549.0 })
        );
        assert_eq!(
            display_point(bounds, [1000, 1000], [-30, -50], [1000, 1000]),
            Some(bounds.origin)
        );
        let unplugged = Bounds {
            size: Size {
                width: 0.0,
                height: 0.0,
            },
            ..bounds
        };
        assert_eq!(
            display_point(unplugged, [1000, 1000], [0, 0], [1000, 1000]),
            None
        );
    }

    #[test]
    fn relative_motion_preserves_signed_axes_and_stays_on_the_capture_display() {
        let packet = [0, 0, 0, 8, 7, 0, 0, 0, 0xff, 0xf6, 0, 40];
        assert_eq!(
            decode_packet(&packet),
            Some(InputReport::Relative { delta: [-10, 40] })
        );
        assert_eq!(decode_packet(&packet[..11]), None);
        let bounds = Bounds {
            origin: Point {
                x: -1000.0,
                y: 50.0,
            },
            size: Size {
                width: 1000.0,
                height: 500.0,
            },
        };
        assert_eq!(
            step_pointer(
                bounds,
                Point {
                    x: -995.0,
                    y: 530.0
                },
                [-10, 40]
            ),
            Some(Point {
                x: -1000.0,
                y: 549.0
            }),
        );
        assert_eq!(
            step_pointer(
                bounds,
                Point {
                    x: -100.0,
                    y: 130.0
                },
                [70, -30]
            ),
            Some(Point { x: -30.0, y: 100.0 }),
        );
    }

    #[test]
    fn separate_scroll_axes_keep_subpixel_remainders_and_direction() {
        let vertical = [0, 0, 0, 10, 10, 0, 0, 0, 0, 120, 0, 120, 0, 0];
        let horizontal = [0, 0, 0, 6, 1, 0, 0, 0x55, 0xff, 0x88];
        assert_eq!(
            decode_packet(&vertical),
            Some(InputReport::Scroll {
                distance: 120,
                horizontal: false
            })
        );
        assert_eq!(
            decode_packet(&horizontal),
            Some(InputReport::Scroll {
                distance: -120,
                horizontal: true
            })
        );
        assert_eq!(decode_packet(&vertical[..10]), None);
        let mut remainder = [0; 2];
        assert_eq!(wheel_axes(&mut remainder, false, 7), [0, 0]);
        assert_eq!(wheel_axes(&mut remainder, true, -11), [0, 0]);
        assert_eq!(wheel_axes(&mut remainder, false, 5), [1, 0]);
        assert_eq!(wheel_axes(&mut remainder, true, -1), [0, 1]);
        assert_eq!(wheel_axes(&mut remainder, true, 120), [0, -10]);
        assert_eq!(wheel_axes(&mut remainder, false, -120), [-10, 0]);
    }

    #[test]
    fn unicode_packet_validates_utf8_size_and_populates_both_quartz_events() {
        fn packet(bytes: &[u8]) -> Vec<u8> {
            let mut output = Vec::new();
            output.extend_from_slice(&(4 + bytes.len() as u32).to_be_bytes());
            output.extend_from_slice(&UTF8_TEXT.to_le_bytes());
            output.extend_from_slice(bytes);
            output
        }

        let text = "Mac 中文 A\u{0301} 👋";
        assert_eq!(
            decode_packet(&packet(text.as_bytes())),
            Some(InputReport::Text {
                text: text.to_owned()
            })
        );
        assert!(decode_packet(&packet(b"")).is_none());
        assert!(decode_packet(&packet(&[0xf0, 0x9f])).is_none());
        assert!(decode_packet(&packet(&[b'x'; MAX_UTF8_TEXT_BYTES + 1])).is_none());
        assert!(decode_packet(&packet(&[b'x'; MAX_UTF8_TEXT_BYTES])).is_some());

        let utf16 = text.encode_utf16().collect::<Vec<_>>();
        for pressed in [true, false] {
            let event = unicode_event(&utf16, pressed).unwrap();
            let mut read_back = [0; MAX_UTF8_TEXT_BYTES];
            let mut length = 0;
            // A native CoreGraphics round trip, without posting to the OS.
            unsafe {
                CGEventKeyboardGetUnicodeString(
                    event.0.as_ptr(),
                    read_back.len(),
                    &mut length,
                    read_back.as_mut_ptr(),
                )
            };
            assert_eq!(&read_back[..length], utf16);
        }
    }

    #[test]
    fn unlock_refuses_input_on_the_user_desktop() {
        if !crate::auto_unlock::can_auto_unlock() {
            let event = unicode_event(&[0x41], true).unwrap();
            assert!(event.post_to_loginwindow(0).is_err());
        }
    }
}
