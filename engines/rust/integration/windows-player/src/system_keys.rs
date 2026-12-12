use std::{
    cell::RefCell,
    ptr::null_mut,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{VK_ESCAPE, VK_LCONTROL, VK_LWIN, VK_RCONTROL, VK_RWIN, VK_TAB},
        WindowsAndMessaging::*,
    },
};

pub const SYSTEM_KEY: u32 = WM_APP + 4;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Policy {
    Never,
    Fullscreen,
    Always,
}

impl Policy {
    pub fn from_setting(setting: &str) -> Self {
        match setting {
            "never" => Self::Never,
            "always" => Self::Always,
            _ => Self::Fullscreen,
        }
    }

    pub fn captures(self, fullscreen: bool) -> bool {
        self == Self::Always || (self == Self::Fullscreen && fullscreen)
    }
}

pub struct SystemKeys {
    owner: Arc<AtomicUsize>,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl SystemKeys {
    pub fn start() -> Option<Self> {
        let owner = Arc::new(AtomicUsize::new(0));
        let target = Arc::clone(&owner);
        let (ready, receive) = mpsc::sync_channel(0);
        let worker = thread::Builder::new()
            .name("PiuLink system shortcuts".into())
            .spawn(move || unsafe {
                let mut message = MSG::default();
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                let hook = SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(shortcut),
                    GetModuleHandleW(std::ptr::null()),
                    0,
                );
                if hook.is_null() {
                    return;
                }
                CAPTURE.with(|capture| *capture.borrow_mut() = Some((target, KeyState::default())));
                if ready.send(GetCurrentThreadId()).is_ok() {
                    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                        DispatchMessageW(&message);
                    }
                }
                UnhookWindowsHookEx(hook);
            })
            .ok()?;
        let thread_id = receive.recv().ok()?;
        Some(Self {
            owner,
            thread_id,
            worker: Some(worker),
        })
    }

    pub fn set_owner(&self, owner: HWND) {
        self.owner.store(owner as usize, Ordering::Release);
    }
}

impl Drop for SystemKeys {
    fn drop(&mut self) {
        self.set_owner(null_mut());
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

thread_local! {
    static CAPTURE: RefCell<Option<(Arc<AtomicUsize>, KeyState)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn shortcut(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        let accepted = CAPTURE.with(|capture| {
            let mut capture = capture.borrow_mut();
            let Some((target, state)) = capture.as_mut() else {
                return false;
            };
            let window = target.load(Ordering::Acquire) as HWND;
            if window.is_null() || GetForegroundWindow() != window {
                *state = KeyState::default();
                return false;
            }
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let alt = event.flags & LLKHF_ALTDOWN != 0;
            if !state.intercepts(event.vkCode as u16, down, alt) {
                return false;
            }
            let options = 1
                | (event.scanCode & 255) << 16
                | u32::from(event.flags & LLKHF_EXTENDED != 0) << 24
                | u32::from(alt) << 29
                | u32::from(!down) << 31;
            PostMessageW(window, SYSTEM_KEY, event.vkCode as usize, options as LPARAM) != 0
        });
        if accepted {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

#[derive(Default)]
struct KeyState {
    controls: u8,
    task_switch: bool,
    escape: bool,
}

impl KeyState {
    fn intercepts(&mut self, key: u16, down: bool, alt: bool) -> bool {
        match key {
            VK_LCONTROL | VK_RCONTROL => {
                let mask = if key == VK_LCONTROL { 1 } else { 2 };
                self.controls = (self.controls & !mask) | if down { mask } else { 0 };
                false
            }
            VK_LWIN | VK_RWIN => true,
            VK_TAB | VK_ESCAPE => {
                let pressed = if key == VK_TAB {
                    &mut self.task_switch
                } else {
                    &mut self.escape
                };
                let intercept =
                    *pressed || (down && (alt || (key == VK_ESCAPE && self.controls != 0)));
                *pressed = down && intercept;
                intercept
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_system_shortcuts_and_their_matching_releases() {
        let mut state = KeyState::default();
        assert!(!state.intercepts(VK_TAB, true, false));
        assert!(state.intercepts(VK_TAB, true, true));
        assert!(state.intercepts(VK_TAB, false, false));
        assert!(!state.intercepts(VK_TAB, false, false));
        assert!(!state.intercepts(VK_LCONTROL, true, false));
        assert!(!state.intercepts(VK_RCONTROL, true, false));
        assert!(!state.intercepts(VK_LCONTROL, false, false));
        assert!(state.intercepts(VK_ESCAPE, true, false));
        assert!(!state.intercepts(VK_RCONTROL, false, false));
        assert!(state.intercepts(VK_ESCAPE, false, false));
        assert!(state.intercepts(VK_LWIN, true, false));
        assert!(state.intercepts(VK_RWIN, false, false));
        assert!(!state.intercepts(b'A' as u16, true, true));
    }
}
