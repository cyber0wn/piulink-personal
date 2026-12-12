use crate::{input_batch, keyboard, media_crypto, native_pointer, pointer_geometry::Viewport, pointer_packet};
use anyhow::Result;
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[path = "key_state.rs"]
mod key_state;
#[path = "key_scan.rs"]
mod key_scan;
#[path = "input_policy.rs"]
mod policy;
#[path = "input_mouse_buttons.rs"]
mod mouse_buttons;
#[path = "dxgi_sdr/thread_desktop.rs"]
mod thread_desktop;
use policy::{HORIZONTAL_WHEEL, VERTICAL_WHEEL};

struct InputDesktop {
    binding: thread_desktop::Binding,
    secure_desktop: bool,
    last_probe: Option<Instant>,
}

impl Default for InputDesktop {
    fn default() -> Self {
        Self {
            binding: thread_desktop::Binding::new(),
            secure_desktop: false,
            last_probe: None,
        }
    }
}

impl InputDesktop {
    const PROBE_INTERVAL: Duration = Duration::from_millis(80);

    fn sync_now(&mut self) -> thread_desktop::SyncStatus {
        let status = self
            .binding
            .sync_input_with_access(thread_desktop::INPUT_DESKTOP_ACCESS);
        self.secure_desktop =
            status == thread_desktop::SyncStatus::AccessDenied || crate::media::session_locked();
        self.last_probe = Some(Instant::now());
        status
    }

    fn probe_if_due(&mut self) {
        if !crate::secure_input_client::configured() {
            return;
        }
        let now = Instant::now();
        if self
            .last_probe
            .is_none_or(|previous| now.saturating_duration_since(previous) >= Self::PROBE_INTERVAL)
        {
            let _ = self.sync_now();
        }
    }

    fn follow_input(&mut self) -> bool {
        matches!(self.sync_now(), thread_desktop::SyncStatus::Switched)
    }

    fn is_secure(&self) -> bool {
        self.secure_desktop
    }
}

#[derive(Default)]
struct Sequences {
    newest: u32,
    seen: BTreeSet<u32>,
}
impl Sequences {
    fn accept(&mut self, seq: u32) -> bool {
        // ENet orders individual channels; mouse and keyboard can overtake one another.
        const WINDOW: u32 = 1024;
        if self.newest.saturating_sub(seq) >= WINDOW {
            return false;
        }
        if seq > self.newest {
            self.newest = seq;
            let cutoff = seq.saturating_sub(WINDOW - 1);
            while self.seen.first().is_some_and(|n| *n < cutoff) {
                self.seen.pop_first();
            }
        }
        self.seen.insert(seq)
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingInput {
    bytes: [u8; 36],
    len: u8,
}

impl PendingInput {
    fn from_slice(src: &[u8]) -> Self {
        let mut bytes = [0u8; 36];
        bytes[..src.len()].copy_from_slice(src);
        Self {
            bytes,
            len: src.len() as u8,
        }
    }
    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len as usize]
    }
}

impl PartialEq<[u8]> for PendingInput {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq for PendingInput {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for PendingInput {}

#[derive(Default)]
pub struct SessionInput {
    replay: Sequences,
    pending: VecDeque<PendingInput>,
    policy: policy::Policy,
    keys: key_state::Keyboard,
    display_shortcut: Option<usize>,
    cursor_toggled: bool,
    buttons: mouse_buttons::MouseButtons,
    target: Option<PointerTarget>,
    absolute: Option<([i32; 2], [i32; 2])>,
    absolute_position_pending: bool,
    relative_pointer: bool,
    pointers: Option<native_pointer::Pointers>,
    secure_touch_id: Option<u32>,
    needs_recovery: bool,
    last_rejection: Option<Instant>,
    desktop: InputDesktop,
    pub gamepads: crate::gamepad::Gamepads,
}

#[derive(Clone, Copy)]
pub struct Settings {
    gamepads: crate::gamepad::Settings,
    native_pointer: bool,
    controls: policy::Settings,
    keyboard: key_state::Settings,
}

impl Settings {
    pub fn read(config: &str) -> Self {
        use crate::engine_config::enabled;
        let mouse = enabled(config, "mouse");
        Self {
            gamepads: crate::gamepad::Settings::read(config),
            native_pointer: enabled(config, "native_pen_touch")
                && mouse
                && native_pointer::available(),
            controls: policy::Settings {
                keyboard: enabled(config, "keyboard"),
                mouse,
                high_resolution_scrolling: enabled(config, "high_resolution_scrolling"),
            },
            keyboard: key_state::Settings::read(config),
        }
    }

    pub fn client_gamepad_modes(self) -> &'static str {
        self.gamepads.client_modes()
    }

    pub fn with_client_gamepad(mut self, declared: Option<&str>) -> Self {
        self.gamepads = self.gamepads.for_client(declared);
        self
    }

    pub fn feature_flags(self) -> u8 {
        self.gamepads.feature_flags() | u8::from(self.native_pointer)
    }
}

#[derive(PartialEq, Eq)]
pub struct PointerTarget {
    pub monitor: usize,
    pub video: [u32; 2],
}

impl PointerTarget {
    fn with_viewport<T>(&self, f: impl FnOnce(Option<Viewport>) -> T) -> T {
        self.with_screen_viewport(|v| f(v.map(|(viewport, _)| viewport)))
    }

    fn with_screen_viewport<T>(&self, f: impl FnOnce(Option<(Viewport, [i32; 2])>) -> T) -> T {
        use windows_sys::Win32::{
            Graphics::Gdi::{GetMonitorInfoW, MONITORINFO},
            UI::{
                HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
                WindowsAndMessaging::{
                    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                    SM_YVIRTUALSCREEN,
                },
            },
        };
        // SendInput also interprets VIRTUALDESK coordinates using the caller's
        // DPI context. Keep the physical geometry and delivery in the same scope.
        unsafe {
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if previous.is_null() {
                return f(None);
            }
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let found = GetMonitorInfoW(self.monitor as _, &mut info);
            let r = info.rcMonitor;
            let virtual_origin = [
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            ];
            let viewport = Viewport {
                origin: [r.left - virtual_origin[0], r.top - virtual_origin[1]],
                display: [r.right - r.left, r.bottom - r.top],
                desktop: [
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                ],
                video: self.video,
            };
            let result = f((found != 0).then_some((viewport, virtual_origin)));
            SetThreadDpiAwarenessContext(previous);
            result
        }
    }

    fn send_absolute(&self, point: [i32; 2], extent: [i32; 2]) -> Result<()> {
        self.with_viewport(|viewport| match viewport.and_then(|v| v.absolute(point, extent)) {
            Some([x, y]) => send(mouse(
                MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE | MOUSEEVENTF_VIRTUALDESK,
                x,
                y,
                0,
            )),
            None => Err(InputRejected.into()),
        })
    }
}
fn keyboard_input(code: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(code),
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn key(code: u8, up: bool, stroke: key_state::Stroke) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if key_scan::extended(code) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let scan = key_scan::scan_code(
        code,
        stroke.packet_flags,
        stroke.always_send_scancodes,
        |code| unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC) as u16 },
    );
    if scan != 0 {
        keyboard_input(0, scan, flags | KEYEVENTF_SCANCODE)
    } else {
        keyboard_input(u16::from(code), 0, flags)
    }
}
fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn button(code: u8, up: bool) -> Option<INPUT> {
    let (down, release, data) = match code {
        1 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        3 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        4 | 5 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, u32::from(code) - 3),
        _ => return None,
    };
    Some(mouse(if up { release } else { down }, 0, 0, data))
}
fn send_button(code: u8, released: bool) -> Result<()> {
    button(code, released).map_or(Ok(()), send)
}
#[derive(Debug)]
struct InputRejected;

impl std::fmt::Display for InputRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows rejected remote keyboard or mouse input")
    }
}

impl std::error::Error for InputRejected {}

#[cfg(test)]
thread_local! {
    static REJECT_INPUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    static PREFER_SECURE_BROKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn with_broker_preference<T>(prefer: bool, f: impl FnOnce() -> T) -> T {
    let previous = PREFER_SECURE_BROKER.replace(prefer);
    let result = f();
    PREFER_SECURE_BROKER.set(previous);
    result
}

fn inject(events: &[INPUT]) -> Result<usize> {
    #[cfg(test)]
    if REJECT_INPUT.get() {
        return Ok(0);
    }
    if PREFER_SECURE_BROKER.get() && crate::secure_input_client::configured() {
        if let Some(delivered) = crate::secure_input_client::inject_events(events)? {
            return Ok(delivered);
        }
    }
    let delivered = unsafe { SendInput(events, size_of::<INPUT>() as i32) as usize };
    if delivered < events.len() && crate::secure_input_client::configured() {
        if let Some(extra) = crate::secure_input_client::inject_events(&events[delivered..])? {
            return Ok(delivered + extra);
        }
    }
    Ok(delivered)
}

fn send(event: INPUT) -> Result<()> {
    if inject(&[event])? == 1 {
        Ok(())
    } else {
        Err(InputRejected.into())
    }
}

fn send_keyboard(stroke: key_state::Stroke) -> Result<()> {
    let main = key(stroke.code, stroke.release, stroke);
    if stroke.synthetic == 0 {
        return send(main);
    }
    // Submit one group so another input source cannot interleave modifier changes.
    let mut events = [INPUT::default(); 7];
    let count = stroke.synthetic.count_ones() as usize;
    events[count] = main;
    for (i, (_, code)) in key_state::MODIFIERS
        .into_iter()
        .filter(|(bit, _)| stroke.synthetic & bit != 0)
        .enumerate()
    {
        events[i] = key(code, false, stroke);
        events[count + 1 + i] = key(code, true, stroke);
    }
    let batch = &events[..count * 2 + 1];
    let delivered = inject(batch)?;
    if delivered != batch.len() {
        for i in 0..count.min(delivered) {
            let release = count + 1 + i;
            if release >= delivered {
                let _ = send(events[release]);
            }
        }
        if delivered > count {
            let _ = send(key(stroke.code, true, stroke));
        }
        return Err(InputRejected.into());
    }
    Ok(())
}

fn is_password_focus() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetGUIThreadInfo, GetWindowLongW, GUITHREADINFO, GWL_STYLE,
    };
    const ES_PASSWORD: i32 = 0x0020;
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut info) } == 0 || info.hwndFocus.is_null() {
        return false;
    }
    let style = unsafe { GetWindowLongW(info.hwndFocus, GWL_STYLE) };
    (style & ES_PASSWORD) != 0
}

fn ascii_char_events(ch: char) -> Option<Vec<INPUT>> {
    let (vk, need_shift) = match ch {
        '\r' | '\n' => (0x0Du8, false),
        '\t' => (0x09u8, false),
        ' '..='~' => {
            let mapped = unsafe { VkKeyScanW(ch as u16) };
            if mapped == -1 {
                return None;
            }
            let vk = (mapped & 0xFF) as u8;
            let shift_state = (mapped >> 8) & 0xFF;
            if shift_state != 0 && shift_state != 1 {
                return None;
            }
            (vk, shift_state == 1)
        }
        _ => return None,
    };
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) as u16 };
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if key_scan::extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let make_key = |up: bool| {
        let f = if up { flags | KEYEVENTF_KEYUP } else { flags };
        if scan != 0 {
            keyboard_input(0, scan, f | KEYEVENTF_SCANCODE)
        } else {
            keyboard_input(u16::from(vk), 0, f)
        }
    };
    let mut events = Vec::with_capacity(if need_shift { 4 } else { 2 });
    if need_shift {
        let shift_scan = unsafe { MapVirtualKeyW(0xA0, MAPVK_VK_TO_VSC) as u16 };
        let shift_down = if shift_scan != 0 {
            keyboard_input(0, shift_scan, KEYEVENTF_SCANCODE)
        } else {
            keyboard_input(0xA0, 0, KEYBD_EVENT_FLAGS::default())
        };
        let shift_up = if shift_scan != 0 {
            keyboard_input(0, shift_scan, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP)
        } else {
            keyboard_input(0xA0, 0, KEYEVENTF_KEYUP)
        };
        events.push(shift_down);
        events.push(make_key(false));
        events.push(make_key(true));
        events.push(shift_up);
    } else {
        events.push(make_key(false));
        events.push(make_key(true));
    }
    Some(events)
}

fn send_unicode(bytes: &[u8], prefer_scancode: bool, inject: fn(&[INPUT]) -> Result<usize>) -> Result<()> {
    if prefer_scancode {
        let text = std::str::from_utf8(bytes).unwrap_or_default();
        for ch in text.chars() {
            if let Some(events) = ascii_char_events(ch) {
                let delivered = inject(&events)?;
                if delivered != events.len() {
                    if events.len() == 4 && delivered > 0 && delivered < 4 {
                        let _ = inject(&events[3..4]);
                    }
                    return Err(InputRejected.into());
                }
            } else {
                let mut units = [0u16; 2];
                let encoded = ch.encode_utf16(&mut units);
                let mut events = Vec::with_capacity(encoded.len() * 2);
                for &unit in encoded.iter() {
                    events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE));
                }
                for &unit in encoded.iter() {
                    events.push(keyboard_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
                submit_unicode(&events, inject)?;
            }
        }
        return Ok(());
    }
    let events: Vec<_> = crate::unicode_input::events(bytes)
        .map(|(unit, up)| {
            let flags = if up {
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            } else {
                KEYEVENTF_UNICODE
            };
            keyboard_input(0, unit, flags)
        })
        .collect();
    submit_unicode(&events, inject)
}

pub(crate) fn send_secure_text(text: &str) -> Result<()> {
    send_unicode(text.as_bytes(), true, crate::secure_input_client::inject_winlogon)
}

pub(crate) fn send_secure_vk(vk: u8) -> Result<()> {
        let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) as u16 };
        let mut flags = KEYBD_EVENT_FLAGS::default();
        if key_scan::extended(vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let down = if scan != 0 {
            keyboard_input(0, scan, flags | KEYEVENTF_SCANCODE)
        } else {
            keyboard_input(u16::from(vk), 0, flags)
        };
        let up = if scan != 0 {
            keyboard_input(0, scan, flags | KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP)
        } else {
            keyboard_input(u16::from(vk), 0, flags | KEYEVENTF_KEYUP)
        };
        if crate::secure_input_client::inject_winlogon(&[down, up])? == 2 {
            Ok(())
        } else {
            Err(InputRejected.into())
        }
}

fn submit_unicode(events: &[INPUT], mut submit: impl FnMut(&[INPUT]) -> Result<usize>) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let delivered = submit(events)?;
    if delivered == events.len() {
        return Ok(());
    }

    let units = events.len() / 2;
    let first_pending_release = units.max(delivered);
    let last_pressed_release = units + units.min(delivered);
    if first_pending_release < last_pressed_release {
        let _ = submit(&events[first_pending_release..last_pressed_release]);
    }
    Err(InputRejected.into())
}

fn next_input(queue: &mut VecDeque<PendingInput>) -> Option<PendingInput> {
    let mut first = queue.pop_front()?;
    let mut index = 0;
    while let Some(next) = queue.get(index) {
        match input_batch::batch(first.as_mut_slice(), next.as_slice()) {
            input_batch::Batch::Merged => {
                queue.remove(index);
            }
            input_batch::Batch::Skip => index += 1,
            input_batch::Batch::Stop => break,
        }
    }
    Some(first)
}

impl SessionInput {
    pub fn take_display_shortcut(&mut self) -> Option<usize> {
        self.display_shortcut.take()
    }

    pub fn take_cursor_toggle(&mut self) -> bool {
        std::mem::take(&mut self.cursor_toggled)
    }

    pub fn new(settings: Settings) -> Self {
        let mut input = Self::default();
        input.policy = policy::Policy::new(settings.controls);
        input.keys = key_state::Keyboard::new(settings.keyboard);
        input.gamepads = crate::gamepad::Gamepads::new(settings.gamepads);
        input.pointers = settings.native_pointer.then(native_pointer::Pointers::default);
        input.desktop.follow_input();
        input
    }
    pub fn poll_pointers(&mut self) {
        if let Some(pointers) = &mut self.pointers {
            pointers.poll(|| self.target.as_ref().is_some_and(|target| {
                target.with_viewport(|viewport| viewport.is_some())
            }));
        }
    }
    pub fn poll_keyboard(&mut self) -> Result<()> {
        let prefer_broker = self.desktop.is_secure();
        let result = with_broker_preference(prefer_broker, || {
            self.keys.poll(Instant::now(), send_keyboard)
        });
        self.input_result(result).map(|_| ())
    }
    pub fn poll_mouse(&mut self) -> Result<bool> {
        let prefer_broker = self.desktop.is_secure();
        let result = with_broker_preference(prefer_broker, || {
            self.buttons.poll(Instant::now(), send_button)
        });
        self.input_result(result)
    }
    pub fn select_target(&mut self, target: PointerTarget) -> Result<()> {
        if self.target.as_ref() != Some(&target) {
            if let Some(pointers) = &mut self.pointers {
                pointers.cancel();
            }
        }
        // Some receivers suppress repeated absolute coordinates. Preserve the
        // remote pointer location on a new output even when the next event is only a click.
        if let Some((point, extent)) = self.absolute {
            self.absolute_position_pending = true;
            if self.input_result(target.send_absolute(point, extent))? {
                self.absolute_position_pending = false;
            }
        }
        self.target = Some(target);
        Ok(())
    }
    pub fn receive(
        &mut self,
        key_bytes: &[u8; 16],
        wire: &[u8],
    ) -> Result<Option<crate::video_control::VideoRequest>> {
        if !(28..=65539).contains(&wire.len()) {
            return Ok(None);
        }
        if wire.len() <= 128 {
            let mut stack = [0u8; 128];
            stack[..wire.len()].copy_from_slice(wire);
            self.receive_in_place(key_bytes, &mut stack[..wire.len()])
        } else {
            let mut record = wire.to_vec();
            self.receive_in_place(key_bytes, &mut record)
        }
    }

    pub fn receive_in_place(
        &mut self,
        key_bytes: &[u8; 16],
        record: &mut [u8],
    ) -> Result<Option<crate::video_control::VideoRequest>> {
        if !(28..=65539).contains(&record.len()) {
            return Ok(None);
        }
        if !media_crypto::control(key_bytes, false, false, 0, record) {
            return Ok(None);
        }
        let seq = u32::from_le_bytes(record[4..8].try_into()?);
        if !self.replay.accept(seq) {
            return Ok(None);
        }
        let kind = u16::from_le_bytes(record[24..26].try_into()?);
        let body = &record[28..];
        if kind != 0x0206 {
            let request = crate::video_control::VideoRequest::decode(kind, body);
            if request.is_some() {
                self.flush_input()?;
            }
            return Ok(request);
        }
        if !unsafe { input_batch::pl_valid_input(body.as_ptr(), body.len()) } {
            return Ok(None);
        }
        // Larger input messages are text and cannot be batched. Bound queued
        // work even if ENet keeps returning records without yielding.
        if body.len() > 36 {
            self.flush_input()?;
            self.deliver_input(body)?;
        } else {
            self.pending.push_back(PendingInput::from_slice(body));
            if self.pending.len() == 32 {
                self.flush_input()?;
            }
        }
        Ok(None)
    }

    pub fn flush_input(&mut self) -> Result<()> {
        while let Some(packet) = next_input(&mut self.pending) {
            if !self.deliver_input(packet.as_slice())? {
                // For example, a rejected pointer move and the clicks that
                // follow it cannot safely be delivered at the old position.
                self.pending.clear();
                break;
            }
        }
        Ok(())
    }

    fn deliver_input(&mut self, body: &[u8]) -> Result<bool> {
        self.desktop.probe_if_due();
        if self.needs_recovery {
            self.desktop.follow_input();
            let prefer_broker = self.desktop.is_secure();
            let releases = with_broker_preference(prefer_broker, || self.release_held_input());
            if !self.input_result(releases)? {
                return Ok(false);
            }
            self.needs_recovery = false;
        }
        if !self.poll_mouse()? {
            return Ok(false);
        }
        let prefer_broker = self.desktop.is_secure();
        let mut result = with_broker_preference(prefer_broker, || self.input(body));
        if matches!(&result, Err(error) if error.is::<InputRejected>()) {
            let status = self.desktop.sync_now();
            if matches!(
                status,
                thread_desktop::SyncStatus::Switched | thread_desktop::SyncStatus::AccessDenied
            ) {
                let retry_broker = self.desktop.is_secure();
                result = with_broker_preference(retry_broker, || self.input(body));
            }
        }
        self.input_result(result)
    }

    fn release_held_input(&mut self) -> Result<()> {
        self.release_secure_touch()?;
        self.keys.release_held(send_keyboard)?;
        self.buttons.release_all(send_button)
    }

    fn input_result(&mut self, result: Result<()>) -> Result<bool> {
        match result {
            Ok(()) => Ok(true),
            Err(error) if error.is::<InputRejected>() => {
                if !self.needs_recovery {
                    self.keys.cancel_repeat();
                    self.buttons.cancel_pending();
                    if !self.absolute_position_pending {
                        self.absolute = None;
                    }
                    self.policy.clear_wheel_remainders();
                    if let Some(pointers) = &mut self.pointers {
                        pointers.cancel();
                    }
                    self.needs_recovery = true;
                }
                let now = Instant::now();
                if self.last_rejection.is_none_or(|previous| now - previous >= Duration::from_secs(5)) {
                    eprintln!("Input: {error}; releases will be retried on the next input");
                    self.last_rejection = Some(now);
                }
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn input(&mut self, body: &[u8]) -> Result<()> {
        if !unsafe { input_batch::pl_valid_input(body.as_ptr(), body.len()) } {
            return Ok(());
        }
        let magic = u32::from_le_bytes(body[4..8].try_into()?);
        if !self.policy.allows(magic) {
            return Ok(());
        }
        let short = |i| i32::from(i16::from_be_bytes([body[i], body[i + 1]]));
        match magic {
            3 | 4 => {
                let mut k = keyboard::Key {
                    code: 0,
                    flags: 0,
                    modifiers: 0,
                    release: false,
                };
                if !keyboard::pl_read_key(body.try_into()?, &mut k) {
                    return Ok(());
                }
                if !k.release
                    && k.code == 0x2E
                    && ((k.modifiers | self.keys.held_modifiers()) & 0b110) == 0b110
                    && crate::secure_input_client::configured()
                {
                    let _ = crate::secure_input_client::send_sas();
                }
                match self.keys.update(k, Instant::now(), send_keyboard)? {
                    Some(key_state::Shortcut::Display(index)) => self.display_shortcut = Some(index),
                    Some(key_state::Shortcut::ToggleCursor) => self.cursor_toggled = !self.cursor_toggled,
                    None => {}
                }
            }
            7 => {
                send(mouse(MOUSEEVENTF_MOVE, short(8), short(10), 0))?;
                self.absolute = None;
                self.absolute_position_pending = false;
                self.relative_pointer = true;
                self.buttons.relative_motion();
            }
            5 => {
                let point = [short(8), short(10)];
                let extent = [short(14), short(16)];
                self.absolute = Some((point, extent));
                self.relative_pointer = false;
                self.absolute_position_pending = true;
                if let Some(target) = &self.target {
                    target.send_absolute(point, extent)?;
                    self.absolute_position_pending = false;
                }
            }
            8 | 9 => {
                let code = body[8];
                if magic == 8 && (self.absolute_position_pending || self.absolute.is_some_and(|(point, extent)| {
                    !self.target.as_ref().is_some_and(|target| target.with_viewport(|view| {
                        view.and_then(|viewport| viewport.absolute(point, extent)).is_some()
                    }))
                })) {
                    return Ok(());
                }
                if (1..=5).contains(&code) {
                    self.buttons.update(code, magic == 9, !self.relative_pointer, Instant::now(), send_button)?;
                }
            }
            VERTICAL_WHEEL | HORIZONTAL_WHEEL => {
                let horizontal = magic == HORIZONTAL_WHEEL;
                let delta = i16::from_be_bytes([body[8], body[9]]);
                if let Some(delta) = self.policy.wheel_distance(horizontal, delta) {
                    let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
                    send(mouse(flags, 0, 0, delta as u32))?;
                }
            }
            0x17 => {
                let prefer_scancode = self.desktop.is_secure() || is_password_focus();
                send_unicode(&body[8..], prefer_scancode, inject)?;
            }
            pointer_packet::TOUCH | pointer_packet::PEN => {
                if let Some(packet) = pointer_packet::Packet::decode(body) {
                    if self.desktop.is_secure() {
                        if let Some(pointers) = &mut self.pointers {
                            pointers.cancel();
                        }
                        self.send_secure_touch(packet)?;
                    } else {
                        self.release_secure_touch()?;
                        if let (Some(pointers), Some(target)) = (&mut self.pointers, &self.target) {
                            target.with_screen_viewport(|viewport| pointers.update_screen(packet, viewport));
                        }
                    }
                }
            }
            _ => {
                if let Some((index, event)) = crate::gamepad_report::Event::decode(magic, body) {
                    self.gamepads.dispatch(index, event);
                }
            }
        }
        Ok(())
    }

    fn release_secure_touch(&mut self) -> Result<()> {
        if self.secure_touch_id.is_some() {
            send_button(1, true)?;
            self.secure_touch_id = None;
        }
        Ok(())
    }

    fn send_secure_touch(&mut self, packet: pointer_packet::Packet) -> Result<()> {
        const EXTENT: [i32; 2] = [10_000, 10_000];
        let id = match packet.tool {
            pointer_packet::Tool::Touch { id, .. } => id,
            pointer_packet::Tool::Pen { .. } => u32::MAX,
        };
        let point = [
            (packet.point[0] * EXTENT[0] as f32).round() as i32,
            (packet.point[1] * EXTENT[1] as f32).round() as i32,
        ];
        match packet.event {
            pointer_packet::Event::Down if self.secure_touch_id.is_none() => {
                let Some(target) = &self.target else { return Ok(()) };
                target.send_absolute(point, EXTENT)?;
                send_button(1, false)?;
                self.secure_touch_id = Some(id);
            }
            pointer_packet::Event::Hover if self.secure_touch_id.is_none() => {
                if let Some(target) = &self.target {
                    target.send_absolute(point, EXTENT)?;
                }
            }
            pointer_packet::Event::Move if self.secure_touch_id == Some(id) => {
                if let Some(target) = &self.target {
                    target.send_absolute(point, EXTENT)?;
                }
            }
            pointer_packet::Event::Up | pointer_packet::Event::Cancel | pointer_packet::Event::Leave
                if self.secure_touch_id == Some(id) =>
            {
                self.release_secure_touch()?;
            }
            pointer_packet::Event::CancelAll => self.release_secure_touch()?,
            _ => {}
        }
        Ok(())
    }
}
impl Drop for SessionInput {
    fn drop(&mut self) {
        if self.secure_touch_id.take().is_some() {
            let _ = send_button(1, true);
        }
        for stroke in self.keys.releases() {
            let _ = send_keyboard(stroke);
        }
        for b in self.buttons.held() {
            let _ = send_button(b, true);
        }
    }
}
#[cfg(test)]
#[path = "tests/pen_touch_desktop.rs"]
mod pointer_desktop;

#[cfg(test)]
#[path = "tests/input_policy_desktop.rs"]
mod policy_desktop;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_press_waits_for_a_resolved_capture_target() {
        REJECT_INPUT.set(true);
        let mut input = SessionInput::default();
        let mut position = [0u8; 18];
        position[..4].copy_from_slice(&14u32.to_be_bytes());
        position[4..8].copy_from_slice(&5u32.to_le_bytes());
        position[14..16].copy_from_slice(&1000i16.to_be_bytes());
        position[16..18].copy_from_slice(&1000i16.to_be_bytes());
        let press = [0, 0, 0, 5, 8, 0, 0, 0, 1];
        input.input(&position).unwrap();
        assert!(input.absolute_position_pending);
        assert!(input.input(&press).is_ok());
        let missing = PointerTarget { monitor: 0, video: [1280, 720] };
        assert!(missing.send_absolute([0, 0], [1000, 1000]).is_err());
        input.select_target(missing).unwrap();
        assert!(input.absolute_position_pending);
        assert!(input.input(&press).is_ok());
        assert!(input.buttons.held().next().is_none());
        REJECT_INPUT.set(false);
    }

    #[test]
    fn secure_contact_keeps_its_release_after_windows_rejects_input() {
        REJECT_INPUT.set(true);
        let mut input = SessionInput::default();
        input.secure_touch_id = Some(17);
        let rejected = input.release_secure_touch();
        assert!(!input.input_result(rejected).unwrap());
        assert_eq!(input.secure_touch_id, Some(17));
        assert!(input.release_held_input().is_err());
        assert_eq!(input.secure_touch_id, Some(17));
        drop(input);
        REJECT_INPUT.set(false);
    }

    #[test]
    fn partial_unicode_submission_releases_only_delivered_key_downs() {
        let text = "A🚀";
        let events: Vec<_> = crate::unicode_input::events(text.as_bytes())
            .map(|(unit, up)| {
                let flags = if up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                };
                keyboard_input(0, unit, flags)
            })
            .collect();
        let units: Vec<_> = text.encode_utf16().collect();
        let released = |events: &[INPUT]| -> Vec<u16> {
            events
                .iter()
                .map(|event| {
                    let keyboard = unsafe { event.Anonymous.ki };
                    assert_eq!(keyboard.dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                    keyboard.wScan
                })
                .collect()
        };
        for delivered in 0..=events.len() {
            let mut attempt = 0;
            let mut recovery = Vec::new();
            let result = submit_unicode(&events, |batch| {
                attempt += 1;
                if attempt == 1 {
                    assert_eq!(batch.len(), events.len());
                    Ok(delivered)
                } else {
                    recovery = released(batch);
                    Ok(batch.len())
                }
            });
            assert_eq!(result.is_ok(), delivered == events.len());
            assert_eq!(
                recovery,
                units[delivered.saturating_sub(units.len())..delivered.min(units.len())]
            );
        }
    }

    #[test]
    fn coalescing_preserves_other_touch_contacts_and_state_edges() {
        let report = |id: u32, event, position| {
            let mut data = [0u8; 36];
            data[..4].copy_from_slice(&32u32.to_be_bytes());
            data[4..8].copy_from_slice(&0x55000002u32.to_le_bytes());
            data[8] = event;
            data[12..16].copy_from_slice(&id.to_le_bytes());
            data[16] = position;
            PendingInput::from_slice(&data)
        };
        let mut pending = [
            report(1, 3, 10),
            report(2, 3, 20),
            report(1, 3, 30),
            report(1, 4, 40),
            report(1, 3, 50),
        ]
        .into();
        assert_eq!(next_input(&mut pending), Some(report(1, 3, 30)));
        assert_eq!(next_input(&mut pending), Some(report(2, 3, 20)));
        assert_eq!(next_input(&mut pending), Some(report(1, 4, 40)));
        assert_eq!(next_input(&mut pending), Some(report(1, 3, 50)));
        assert_eq!(next_input(&mut pending), None);
    }

    #[test]
    fn key_delivery_prefers_scan_codes_and_keeps_virtual_key_fallback() {
        let stroke = key_state::Stroke {
            code: 0xa3,
            release: true,
            synthetic: 0,
            packet_flags: 0,
            always_send_scancodes: false,
        };
        let normalized = unsafe { key(stroke.code, true, stroke).Anonymous.ki };
        assert_eq!((normalized.wVk.0, normalized.wScan), (0, 29));
        assert_eq!(
            normalized.dwFlags,
            KEYEVENTF_EXTENDEDKEY | KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
        );
        let local = key_state::Stroke { packet_flags: 1, ..stroke };
        let fallback = unsafe { key(stroke.code, true, local).Anonymous.ki };
        assert_eq!((fallback.wVk.0, fallback.wScan), (0xa3, 0));
        assert_eq!(fallback.dwFlags, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);

        let forced = key_state::Stroke { always_send_scancodes: true, ..local };
        let excluded = unsafe { key(0x13, false, forced).Anonymous.ki };
        assert_eq!((excluded.wVk.0, excluded.wScan), (0x13, 0));
        let excluded = unsafe { key(0x5b, false, forced).Anonymous.ki };
        assert_eq!((excluded.wVk.0, excluded.wScan), (0x5b, 0));
        assert_eq!(excluded.dwFlags, KEYEVENTF_EXTENDEDKEY);
    }

    #[test]
    #[ignore = "moves the physical cursor; requires an interactive secondary monitor"]
    fn absolute_input_stays_on_the_selected_monitor_including_letterbox_edges() {
        use windows_sys::Win32::{
            Foundation::POINT,
            UI::WindowsAndMessaging::{GetPhysicalCursorPos, SetPhysicalCursorPos},
        };
        let position = || {
            let mut p = POINT::default();
            assert_ne!(unsafe { GetPhysicalCursorPos(&mut p) }, 0);
            [p.x, p.y]
        };
        struct Restore([i32; 2]);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    SetPhysicalCursorPos(self.0[0], self.0[1]);
                }
            }
        }
        let saved = Restore(position());
        let display = crate::display::active_displays()
            .into_iter()
            .find(|row| row["info"]["primary"] == false)
            .expect("requires a secondary monitor");
        let (_, selected) = crate::display::capture_target(display["device_id"].as_str(), None)
            .unwrap().unwrap();
        let desc = selected.desc;
        let mode = crate::display::current_mode(&desc.DeviceName).unwrap();
        let origin = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
        let (w, h) = (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32);
        let mut input = SessionInput::default();
        let packet = |x: i16, y: i16| {
            let mut p = [0; 18];
            p[..4].copy_from_slice(&14u32.to_be_bytes());
            p[4..8].copy_from_slice(&5u32.to_le_bytes());
            p[8..10].copy_from_slice(&x.to_be_bytes());
            p[10..12].copy_from_slice(&y.to_be_bytes());
            p[14..16].copy_from_slice(&1000i16.to_be_bytes());
            p[16..18].copy_from_slice(&1000i16.to_be_bytes());
            p
        };
        input.input(&packet(0, 0)).unwrap();
        assert_eq!(position(), saved.0, "input before capture must be ignored");
        input.target = Some(PointerTarget {
            monitor: desc.Monitor.0 as usize,
            video: [w as u32, 2 * h as u32],
        });
        // The encoded video has black bars covering its top and bottom quarters.
        for (x, y, px, py) in [
            (0, 0, 0, 0),
            (1000, 1000, w - 1, h - 1),
            (500, 500, w / 2, h / 2),
            (250, 125, w / 4, 0),
            (750, 875, 3 * w / 4, h - 1),
        ] {
            input.input(&packet(x, y)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            let [a, b] = position();
            assert!((origin.x..origin.x + w).contains(&a) && (origin.y..origin.y + h).contains(&b));
            assert!(
                (a - origin.x - px).abs() <= 1 && (b - origin.y - py).abs() <= 1,
                "{x},{y} mapped to {a},{b}"
            );
        }
        let target = |height| PointerTarget {
            monitor: desc.Monitor.0 as usize,
            video: [w as u32, height],
        };
        input.select_target(target(h as u32)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let [x, y] = position();
        assert!((x - origin.x - 3 * w / 4).abs() <= 1 && (y - origin.y - 7 * h / 8).abs() <= 1);
        // Relative motion invalidates the saved absolute position. Selecting
        // another viewport must not pull a mouse back to an old touch location.
        let mut relative = [0; 12];
        relative[..4].copy_from_slice(&8u32.to_be_bytes());
        relative[4..8].copy_from_slice(&7u32.to_le_bytes());
        relative[8..10].copy_from_slice(&4i16.to_be_bytes());
        input.input(&relative).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let before = position();
        input.select_target(target(2 * h as u32)).unwrap();
        assert_eq!(position(), before);
    }
    #[test]
    fn only_authenticated_fresh_recovery_requests_reach_the_encoder() {
        use crate::video_control::VideoRequest;
        let key = [9; 16];
        let packet = |kind: u16, seq, payload: &[u8]| {
            let mut bytes = vec![0; 28 + payload.len()];
            bytes[24..26].copy_from_slice(&kind.to_le_bytes());
            bytes[26..28].copy_from_slice(&(payload.len() as u16).to_le_bytes());
            bytes[28..].copy_from_slice(payload);
            assert!(media_crypto::control(&key, false, true, seq, &mut bytes));
            bytes
        };
        let mut input = SessionInput::default();
        let idr = packet(0x0302, 5, &[0, 0]);
        let mut damaged = idr.clone();
        damaged[8] ^= 1;
        assert_eq!(input.receive(&key, &damaged).unwrap(), None);
        assert_eq!(
            input.receive(&key, &idr).unwrap(),
            Some(VideoRequest::Keyframe)
        );
        assert_eq!(input.receive(&key, &idr).unwrap(), None);
        let command = packet(0x55a0, 8, &[1, 0, 0, 0, 0x70, 0x17, 0, 0]);
        let mut damaged = command.clone();
        damaged[35] ^= 1;
        assert_eq!(input.receive(&key, &damaged).unwrap(), None);
        assert_eq!(
            input.receive(&key, &command).unwrap(),
            Some(VideoRequest::Extension { operation: 1, value: 6000 })
        );
        assert_eq!(input.receive(&key, &command).unwrap(), None);
        assert_eq!(
            input.receive(&key, &packet(0x0301, 6, &[0; 15])).unwrap(),
            None
        );
        let range = [(-2i64).to_le_bytes(), 42i64.to_le_bytes()].concat();
        assert_eq!(
            input.receive(&key, &packet(0x0301, 7, &range)).unwrap(),
            Some(VideoRequest::Invalidate {
                first: -2,
                last: 42
            })
        );
    }
    #[test]
    fn ascii_password_chars_map_to_scancode_press_and_release() {
        let lower = ascii_char_events('a').expect("lowercase ASCII maps to scancodes");
        assert_eq!(lower.len(), 2);
        let upper = ascii_char_events('A').expect("uppercase ASCII maps with Shift");
        assert_eq!(upper.len(), 4);
        let enter = ascii_char_events('\n').expect("newline maps to Return");
        assert_eq!(enter.len(), 2);
        assert!(ascii_char_events('密').is_none());
    }

    #[test]
    fn accepts_reordered_channels_once() {
        let mut seq = Sequences::default();
        for n in [0, 5, 4, 7, 6] {
            assert!(seq.accept(n));
            assert!(!seq.accept(n));
        }
        assert!(seq.accept(2000));
        assert!(!seq.accept(5));
        assert!(seq.accept(1999));
    }
}
