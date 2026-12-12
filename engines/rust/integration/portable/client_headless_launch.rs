//! Lifecycle policy for the Windows command-line player. The adapter delivers
//! pinned host and media events on the main thread and executes each action.

const STREAM: i32 = 1;
const QUIT: i32 = 2;
const PAIR: i32 = 3;
const LIST: i32 = 4;

const HOST_PAIRED: i32 = 1;
const REQUEST_READY: i32 = 2;
const APP_CONFLICT: i32 = 3;
const CHANGE_APPROVED: i32 = 4;
const CHANGE_DECLINED: i32 = 5;
const QUIT_CONFIRMED: i32 = 6;
const REQUEST_FAILED: i32 = 7;
const STREAM_CONNECTED: i32 = 8;
const STREAM_FAILED: i32 = 9;
const STREAM_RELEASED: i32 = 10;

#[derive(Debug, PartialEq, Eq)]
#[repr(i32)]
enum Action {
    None = 0,
    ReadApps = 1,
    AskBeforeQuit = 2,
    StopApp = 3,
    StartStream = 4,
    ExitSuccess = 5,
    ExitFailure = 6,
    ExitCanceled = 7,
}

#[derive(Clone, Copy)]
enum Phase {
    FindingHost,
    ReadingApps,
    ConfirmingAppChange,
    StoppingApp,
    Connecting,
    Active,
    StreamError,
    Finished,
}

pub struct HeadlessLaunch {
    command: i32,
    phase: Phase,
}

impl HeadlessLaunch {
    fn new(command: i32) -> Self {
        Self {
            command,
            phase: Phase::FindingHost,
        }
    }

    fn event(&mut self, event: i32) -> Action {
        use Action::*;
        use Phase::*;

        let (next, action) = match (self.phase, event) {
            (FindingHost, HOST_PAIRED) if self.command == QUIT => (StoppingApp, StopApp),
            (FindingHost, HOST_PAIRED) => (ReadingApps, ReadApps),
            (ReadingApps, REQUEST_READY) => (Connecting, StartStream),
            (ReadingApps, APP_CONFLICT) => (ConfirmingAppChange, AskBeforeQuit),
            (ConfirmingAppChange, CHANGE_APPROVED) => (StoppingApp, StopApp),
            (ConfirmingAppChange, CHANGE_DECLINED) => (Finished, ExitCanceled),
            (StoppingApp, QUIT_CONFIRMED) if self.command == QUIT => (Finished, ExitSuccess),
            (StoppingApp, QUIT_CONFIRMED) => (ReadingApps, ReadApps),
            (FindingHost | ReadingApps | StoppingApp, REQUEST_FAILED) => (Finished, ExitFailure),
            (Connecting, STREAM_CONNECTED) => (Active, None),
            (Connecting | Active, STREAM_FAILED) => (StreamError, None),
            (Active, STREAM_RELEASED) => (Finished, ExitSuccess),
            (Connecting | StreamError, STREAM_RELEASED) => (Finished, ExitFailure),
            _ => return None,
        };
        self.phase = next;
        action
    }
}

#[no_mangle]
pub extern "C" fn pl_client_headless_route(command: i32, packaged_caller: bool) -> bool {
    matches!(command, PAIR | LIST) || packaged_caller && matches!(command, STREAM | QUIT)
}

#[no_mangle]
pub extern "C" fn pl_client_headless_new(command: i32) -> *mut HeadlessLaunch {
    if !matches!(command, STREAM | QUIT) {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(HeadlessLaunch::new(command)))
}

/// # Safety
/// The pointer must be null or the live, exclusively borrowed state returned by
/// `pl_client_headless_new`. Call serially from the launcher thread.
#[no_mangle]
pub unsafe extern "C" fn pl_client_headless_event(state: *mut HeadlessLaunch, event: i32) -> i32 {
    state
        .as_mut()
        .map_or(Action::None, |state| state.event(event)) as i32
}

/// # Safety
/// The pointer must be null or returned by `pl_client_headless_new` and freed once.
#[no_mangle]
pub unsafe extern "C" fn pl_client_headless_free(state: *mut HeadlessLaunch) {
    if !state.is_null() {
        drop(Box::from_raw(state));
    }
}

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(owner: isize, text: *const u16, title: *const u16, options: u32) -> i32;
    fn GetForegroundWindow() -> isize;
    fn MonitorFromWindow(window: isize, flags: u32) -> isize;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
}

#[cfg(target_os = "windows")]
#[derive(Default)]
#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

/// # Safety
/// `question` must point to a live, NUL-terminated UTF-16 string.
#[cfg(target_os = "windows")]
#[no_mangle]
pub unsafe extern "C" fn pl_client_headless_confirm(question: *const u16) -> bool {
    const TITLE: [u16; 8] = [80, 105, 117, 76, 105, 110, 107, 0]; // PiuLink
    const YES_NO: u32 = 0x0004;
    const ICON_QUESTION: u32 = 0x0020;
    const DEFAULT_NO: u32 = 0x0100;
    const SET_FOREGROUND: u32 = 0x0001_0000;
    const ID_YES: i32 = 6;

    !question.is_null()
        && MessageBoxW(
            0,
            question,
            TITLE.as_ptr(),
            YES_NO | ICON_QUESTION | DEFAULT_NO | SET_FOREGROUND,
        ) == ID_YES
}

/// # Safety
/// `x` and `y` must point to writable, aligned integers.
#[cfg(target_os = "windows")]
#[no_mangle]
pub unsafe extern "C" fn pl_client_headless_monitor_origin(x: *mut i32, y: *mut i32) -> bool {
    if x.is_null() || y.is_null() {
        return false;
    }
    let window = GetForegroundWindow();
    if window == 0 {
        return false;
    }
    let monitor = MonitorFromWindow(window, 0); // MONITOR_DEFAULTTONULL
    let mut info = MonitorInfo {
        size: std::mem::size_of::<MonitorInfo>() as u32,
        monitor: Rect::default(),
        work: Rect::default(),
        flags: 0,
    };
    if monitor == 0 || GetMonitorInfoW(monitor, &mut info) == 0 {
        return false;
    }
    x.write(info.monitor.left);
    y.write(info.monitor.top);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_commands_bypass_qml_and_interactive_streaming_remains_available() {
        for command in [STREAM, QUIT, PAIR, LIST] {
            assert!(pl_client_headless_route(command, true));
        }
        assert!(!pl_client_headless_route(0, true));
        assert!(!pl_client_headless_route(STREAM, false));
        assert!(!pl_client_headless_route(QUIT, false));
        assert!(pl_client_headless_route(PAIR, false));
        assert!(pl_client_headless_route(LIST, false));
    }

    #[test]
    fn requires_approval_before_stopping_an_existing_app() {
        let mut launch = HeadlessLaunch::new(STREAM);
        assert_eq!(launch.event(HOST_PAIRED), Action::ReadApps);
        assert_eq!(launch.event(APP_CONFLICT), Action::AskBeforeQuit);
        assert_eq!(launch.event(APP_CONFLICT), Action::None);
        assert_eq!(launch.event(REQUEST_READY), Action::None);
        assert_eq!(launch.event(CHANGE_DECLINED), Action::ExitCanceled);
        assert_eq!(launch.event(CHANGE_APPROVED), Action::None);

        let mut launch = HeadlessLaunch::new(STREAM);
        launch.event(HOST_PAIRED);
        launch.event(APP_CONFLICT);
        assert_eq!(launch.event(CHANGE_APPROVED), Action::StopApp);
        assert_eq!(launch.event(QUIT_CONFIRMED), Action::ReadApps);
        assert_eq!(launch.event(REQUEST_READY), Action::StartStream);
    }

    #[test]
    fn treats_only_a_connected_cleanly_released_stream_as_success() {
        for (connected, failed, outcome) in [
            (false, false, Action::ExitFailure),
            (false, true, Action::ExitFailure),
            (true, true, Action::ExitFailure),
            (true, false, Action::ExitSuccess),
        ] {
            let mut launch = HeadlessLaunch::new(STREAM);
            launch.event(HOST_PAIRED);
            assert_eq!(launch.event(REQUEST_READY), Action::StartStream);
            if connected {
                launch.event(STREAM_CONNECTED);
            }
            if failed {
                launch.event(STREAM_FAILED);
            }
            assert_eq!(launch.event(STREAM_RELEASED), outcome);
            assert_eq!(launch.event(STREAM_RELEASED), Action::None);
        }
    }

    #[test]
    fn cancel_command_waits_for_the_pinned_host_confirmation() {
        let mut launch = HeadlessLaunch::new(QUIT);
        assert_eq!(launch.event(HOST_PAIRED), Action::StopApp);
        assert_eq!(launch.event(REQUEST_READY), Action::None);
        assert_eq!(launch.event(QUIT_CONFIRMED), Action::ExitSuccess);
        let mut launch = HeadlessLaunch::new(QUIT);
        launch.event(HOST_PAIRED);
        assert_eq!(launch.event(REQUEST_FAILED), Action::ExitFailure);
    }
}
