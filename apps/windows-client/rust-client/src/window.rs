use crate::{
    auth_dialog::{authorize, confirm_connection, field_text, Choice},
    commands::{
        Action, Answer, Application, Backend, Device, Display, Prompt, Reply, StreamSettings,
    },
    native_files::FileReceiver,
    settings::{self, Appearance, Layout as SettingsLayout, LocalHostSummary},
    window_style::{self as style, Bounds, Brushes, Fonts, FrameClock, Spring},
};
use std::{
    cell::RefCell,
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM,
    },
    Graphics::Gdi::*,
    System::{
        DataExchange::GetClipboardSequenceNumber,
        LibraryLoader::GetModuleHandleW,
        SystemServices::{SS_CENTERIMAGE, SS_ENDELLIPSIS, SS_LEFTNOWORDWRAP},
        Threading::CreateMutexW,
    },
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT},
        HiDpi::{
            GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        WindowsAndMessaging::*,
    },
};

mod connection_history;
pub(crate) mod files;
mod history;
mod presentation;
pub(crate) mod qr_import;
mod reconfigure;

use connection_history::{HistoryRequest, OPEN_CONNECTION_HISTORY};
use history::{AppView, RECENT_DEVICE_COUNT};
use reconfigure::{ActiveStream, PendingReconfigure, StreamDestination, STREAM_SETTINGS_TIMER};
use uuid::Uuid;

const COMPLETE: u32 = WM_APP + 1;
const DEVICES: u16 = 100;
const APPLICATIONS: u16 = 101;
const LOAD: u16 = 102;
const DISCOVER: u16 = 103;
const SAVE: u16 = 104;
const REMOVE: u16 = 105;
const LOAD_APPS: u16 = 107;
const LOAD_DISPLAYS: u16 = 108;
const WAKE: u16 = 109;
const QUIT_REMOTE: u16 = 110;
const STREAM: u16 = 111;
const CANCEL: u16 = 112;
const COMPATIBILITY: u16 = 113;
const FILE_TRANSFER: u16 = 114;
const SAVE_SETTINGS: u16 = 115;
const KEY_MAPPINGS: u16 = 116;
const HOME: u16 = 117;
const SETTINGS: u16 = 118;
const ADD: u16 = 119;
const HOST: u16 = 120;
const SELECTED_APP: u16 = 121;
const EDIT_DEVICE: u16 = 122;
const TITLE: u16 = 124;
const SUBTITLE: u16 = 125;
const STATUS: u16 = 126;
const DEVICES_LABEL: u16 = 127;
const SELECTED_DEVICE: u16 = 128;
const SELECTED_DETAIL: u16 = 129;
const ADVANCED_PROFILE: u16 = 130;
const RESOLUTION_PRESET: u16 = 131;
const FPS_PRESET: u16 = 135;
const RESOLUTION_FIELD: u16 = 139;
const FPS_FIELD: u16 = 140;
const DEVICE_ROUTES: u16 = 141;
const DEVICE_SSH: u16 = 142;
const IMPORT_QR: u16 = 143;
const RECENT_DEVICES_LABEL: u16 = 144;
const RECENT_DEVICE_FIRST: u16 = 145;
const APPS_ALL: u16 = 148;
const APPS_RECENT: u16 = 149;
const CONNECTION_HISTORY: u16 = 150;
const CONNECTION_STATUS: u16 = 151;
const APPS_FAVORITES: u16 = 152;
const APPS_SEARCH: u16 = 153;
const APP_FAVORITE: u16 = 154;
const CONNECTION_HEADING: u16 = 155;
const COPY_LOCAL_INVITE: u16 = 156;
const SHOW_LOCAL_QR: u16 = 157;
const MORE_RESOLUTIONS: u16 = 158;
const FPS_PRESET_EXT: u16 = 160;

const UI_ANIM_TIMER: usize = 2;
const LOCAL_HOST_TIMER: usize = 3;
const COPY_FEEDBACK_TIMER: usize = 4;

const RESOLUTION_PRESETS: [(&str, &str); 4] = [
    ("1080p", "1920x1080"),
    ("2K", "2560x1440"),
    ("2.5K", "2560x1600"),
    ("4K", "3840x2160"),
];
const ALL_RESOLUTION_SPECS: [(&str, &str); 18] = [
    ("1280 × 720  ·  720p (16:9)", "1280x720"),
    ("1366 × 768  ·  WXGA (16:9)", "1366x768"),
    ("1600 × 900  ·  900p (16:9)", "1600x900"),
    ("1920 × 1080  ·  1080p (16:9)", "1920x1080"),
    ("1920 × 1200  ·  WUXGA (16:10)", "1920x1200"),
    ("2048 × 1536  ·  Retina (4:3)", "2048x1536"),
    ("2160 × 1440  ·  2K 平板 (3:2)", "2160x1440"),
    ("2388 × 1668  ·  11\" 平板 (10:7)", "2388x1668"),
    ("2400 × 1080  ·  手机全屏 (20:9)", "2400x1080"),
    ("2560 × 1080  ·  带鱼屏 (21:9)", "2560x1080"),
    ("2560 × 1440  ·  2K QHD (16:9)", "2560x1440"),
    ("2560 × 1600  ·  2.5K (16:10)", "2560x1600"),
    ("2732 × 2048  ·  13\" 平板 (4:3)", "2732x2048"),
    ("2880 × 1800  ·  2.8K (16:10)", "2880x1800"),
    ("3000 × 2000  ·  3K 平板 (3:2)", "3000x2000"),
    ("3408 × 2272  ·  3.4K 平板 (3:2)", "3408x2272"),
    ("3440 × 1440  ·  超宽带鱼屏 (21:9)", "3440x1440"),
    ("3840 × 2160  ·  4K UHD (16:9)", "3840x2160"),
];
const FPS_PRESETS: [&str; 5] = ["60", "90", "120", "144", "165"];
pub(super) const ACTIVATE: u32 = WM_APP + 2;
const OPEN_LOCAL_ACCESS: u32 = WM_APP + 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Settings,
    Add,
}

fn page_rail_y(page: Page) -> f32 {
    match page {
        Page::Home | Page::Add => 78.0,
        Page::Settings => 121.0,
    }
}

pub fn run() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let Ok(executable) = std::env::current_exe() else {
            return;
        };
        let local_access = std::env::args_os().any(|arg| arg == "--local-access");
        let instance = GetModuleHandleW(null());
        let class_name = wide("PiuLinkRustClient");
        let mutex_name = wide("Local\\ATIPiuLabs.PiuLink.NativeController");
        let mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            for _ in 0..20 {
                let existing = FindWindowW(class_name.as_ptr(), null());
                if !existing.is_null() {
                    PostMessageW(existing, ACTIVATE, usize::from(local_access), 0);
                    SetForegroundWindow(existing);
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(30));
            }
            return;
        }
        let _mutex = InstanceMutex(mutex);
        let icon_path = executable.with_file_name("PiuLink.ico");
        use std::os::windows::ffi::OsStrExt;
        let icon_path: Vec<_> = icon_path.as_os_str().encode_wide().chain([0]).collect();
        let icon = LoadImageW(
            null_mut(),
            icon_path.as_ptr(),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        ) as HICON;
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            },
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return;
        }
        let title = wide("PiuLink");
        let dpi = GetDpiForSystem().max(96) as i32;
        let mut desktop = windows_sys::Win32::Foundation::RECT::default();
        let (mut width, mut height) = (1140 * dpi / 96, 780 * dpi / 96);
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut desktop as *mut windows_sys::Win32::Foundation::RECT).cast(),
            0,
        ) != 0
        {
            width = width.min(desktop.right - desktop.left);
            height = height.min(desktop.bottom - desktop.top);
        }
        let root = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if root.is_null() {
            return;
        }
        let appearance = Appearance::load();
        let dark = appearance.dark();
        let colors = style::Colors::load(dark);
        style::apply_caption(root, colors, dark);
        let brushes = Rc::new(RefCell::new(Brushes::new(colors)));
        let state = Box::new(WindowData {
            model: RefCell::new(Window::new(root, executable, brushes.clone(), appearance)),
            brushes,
        });
        SetWindowLongPtrW(root, GWLP_USERDATA, (&*state as *const WindowData) as isize);
        {
            let mut state = state.model.borrow_mut();
            state.layout();
            state.populate_settings(&StreamSettings::default());
            state.start(Action::LoadDevices, "正在读取已保存的电脑…");
            if state.host_executable().is_some_and(|host| host.is_file()) {
                state.open_host("--silent");
                state.poll_local_host();
                SetTimer(root, LOCAL_HOST_TIMER, 3000, None);
            }
        }
        windows_sys::Win32::UI::Shell::DragAcceptFiles(root, 1);
        ShowWindow(root, SW_SHOWNORMAL);
        if local_access {
            PostMessageW(root, ACTIVATE, 1, 0);
        }
        thread::spawn(|| settings::record_event("app.start"));
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(root, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

struct InstanceMutex(windows_sys::Win32::Foundation::HANDLE);

struct WindowData {
    model: RefCell<Window>,
    brushes: Rc<RefCell<Brushes>>,
}

impl Drop for InstanceMutex {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == ACTIVATE {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let popup = GetLastActivePopup(hwnd);
        if popup != hwnd && !popup.is_null() && IsWindowVisible(popup) != 0 {
            SetForegroundWindow(popup);
        } else {
            SetForegroundWindow(hwnd);
            if wparam == 1 {
                PostMessageW(hwnd, OPEN_LOCAL_ACCESS, 0, 0);
            }
        }
        return 0;
    }
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowData;
    if message == WM_DROPFILES {
        let files = files::DroppedFiles::from_message(wparam);
        if let Some(state) = state.as_ref() {
            if let Ok(mut view) = state.model.try_borrow_mut() {
                view.send_dropped_files(files);
            }
        }
        return 0;
    }
    if message == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    if let Some(state) = state.as_ref() {
        if message == COMPLETE {
            complete_worker(hwnd, &state.model);
            return 0;
        }
        if message == OPEN_CONNECTION_HISTORY {
            connection_history::show_pending_history(hwnd, &state.model);
            return 0;
        }
        if matches!(
            message,
            settings::APPEARANCE_CHANGED | WM_SYSCOLORCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED
        ) {
            let appearance = Appearance::load();
            let dark = appearance.dark();
            let colors = style::Colors::load(dark);
            let changed = if let Ok(mut brushes) = state.brushes.try_borrow_mut() {
                let changed = brushes.colors != colors;
                if changed {
                    *brushes = Brushes::new(colors);
                }
                changed
            } else {
                false
            };
            if changed {
                style::apply_caption(hwnd, colors, dark);
            }
            if let Ok(mut model) = state.model.try_borrow_mut() {
                model.appearance = appearance;
                model.animate_connection = presentation::animations_enabled();
                model.layout();
            }
        }
        if message == WM_NCACTIVATE {
            if let Ok(brushes) = state.brushes.try_borrow() {
                style::apply_caption_border(hwnd, brushes.colors, wparam != 0);
            }
        }
        if matches!(
            message,
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN
        ) {
            if let Ok(brushes) = state.brushes.try_borrow() {
                return presentation::control_color(
                    &brushes,
                    message,
                    wparam as HDC,
                    lparam as HWND,
                ) as isize;
            }
        }
        if let Ok(mut state) = state.model.try_borrow_mut() {
            match message {
                WM_SIZE => {
                    state.layout();
                    return 0;
                }
                WM_TIMER if wparam == STREAM_SETTINGS_TIMER => {
                    state.refresh_stream_settings();
                    state.tick_connection_progress();
                    return 0;
                }
                WM_TIMER if wparam == UI_ANIM_TIMER => {
                    state.tick_ui_springs();
                    return 0;
                }
                WM_TIMER if wparam == LOCAL_HOST_TIMER => {
                    if state.page == Page::Home && IsIconic(hwnd) == 0 {
                        state.poll_local_host();
                    }
                    return 0;
                }
                WM_TIMER if wparam == COPY_FEEDBACK_TIMER => {
                    KillTimer(hwnd, COPY_FEEDBACK_TIMER);
                    state.copied_feedback = false;
                    state.sync_local_host_controls();
                    return 0;
                }
                WM_ERASEBKGND => return 1,
                WM_PAINT => {
                    state.paint();
                    return 0;
                }
                WM_DRAWITEM => {
                    if state.draw_item(&*(lparam as *const DRAWITEMSTRUCT)) {
                        return 1;
                    }
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lparam as *mut MINMAXINFO);
                    let ratio = GetDpiForWindow(hwnd).max(96) as i32;
                    info.ptMinTrackSize.x = 830 * ratio / 96;
                    info.ptMinTrackSize.y = 660 * ratio / 96;
                    return 0;
                }
                WM_DPICHANGED => {
                    let rect = &*(lparam as *const windows_sys::Win32::Foundation::RECT);
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    state.layout();
                    return 0;
                }
                WM_COMMAND
                    if lparam != 0
                        || (wparam as u16 == IDCANCEL as u16 && state.connection_banner) =>
                {
                    state.command(wparam as u16, (wparam >> 16) as u16);
                    // A modal dialog may have dispatched COMPLETE while this model was borrowed.
                    // Revisit the receive queue after the command returns to the outer message loop.
                    PostMessageW(hwnd, COMPLETE, 0, 0);
                    return 0;
                }
                OPEN_LOCAL_ACCESS => {
                    state.open_local_access();
                    return 0;
                }
                WM_CLOSE => {
                    if state.is_busy() {
                        state.closing = true;
                        state.cancel_jobs();
                        state.sync_worker_ui();
                        state.status("正在关闭客户端服务…");
                    } else {
                        DestroyWindow(hwnd);
                    }
                    return 0;
                }
                _ => {}
            }
        }
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

struct Window {
    root: HWND,
    executable: PathBuf,
    computer_name: String,
    controls: Controls,
    fonts: Fonts,
    brushes: Rc<RefCell<Brushes>>,
    appearance: Appearance,
    page: Page,
    rail_pill_y: Spring,
    rail_pill_alpha: Spring,
    anim_clock: FrameClock,
    local_host: LocalHostSummary,
    local_host_polling: bool,
    local_invite_busy: bool,
    copied_feedback: bool,
    editing_device: Option<String>,
    file_receiver: Option<ActiveFileReceiver>,
    saved: Vec<Device>,
    discovered: Vec<Device>,
    visible: Vec<Device>,
    recent_targets: Vec<String>,
    apps: Option<Vec<Application>>,
    app_catalog_host: Option<String>,
    app_rows: Vec<Application>,
    app_view: AppView,
    displays: Vec<Display>,
    display_choice: Option<String>,
    profile_extras: crate::profile_settings::StreamExtras,
    sender: mpsc::Sender<WorkerMessage>,
    receiver: mpsc::Receiver<WorkerMessage>,
    cancel: Option<Arc<AtomicBool>>,
    stream: Option<ActiveStream>,
    connection_banner: bool,
    connection_tick: u8,
    animate_connection: bool,
    reconfigure: Option<PendingReconfigure>,
    history_request: Option<HistoryRequest>,
    history_open: bool,
    closing: bool,
    prompt_open: bool,
}

enum WorkerMessage {
    Completed(Result<Reply, String>),
    DeviceActivity(Device),
    ReconfigureSaved(Result<Reply, String>),
    NeedsInput(Prompt, mpsc::Sender<Answer>),
    Status(String),
    FileStatus(String),
    FileFinished(Result<FileOutcome, String>),
    QrImported(Result<qr_import::Import, &'static str>),
    LocalHostState(crate::settings::LocalHostPoll),
    LocalInviteAction {
        show_qr: bool,
        result: Result<LocalHostSummary, String>,
    },
    LocalApproved(Result<LocalHostSummary, String>),
}

enum FileOutcome {
    Sent,
    Listening(ActiveFileReceiver),
    Cancelled,
}

struct ActiveFileReceiver {
    listener: FileReceiver,
    _route: Option<crate::invite::Route>,
}

unsafe fn complete_worker(hwnd: HWND, state: &RefCell<Window>) {
    loop {
        let Ok(mut view) = state.try_borrow_mut() else {
            return;
        };
        if view.prompt_open {
            return;
        }
        match view.receiver.try_recv() {
            Ok(WorkerMessage::Completed(result)) => {
                view.complete(result);
                if view.closing {
                    return;
                }
            }
            Ok(WorkerMessage::ReconfigureSaved(result)) => {
                view.finish_reconfigure_save(result);
                if view.closing {
                    return;
                }
            }
            Ok(WorkerMessage::Status(message)) => {
                if !view.closing && view.reconfigure.is_none() && !view.cancelling_stream() {
                    view.status(&message);
                }
            }
            Ok(WorkerMessage::DeviceActivity(device)) => {
                if !view.closing {
                    view.device_activity(device);
                }
            }
            Ok(WorkerMessage::FileStatus(message)) => view.status(&message),
            Ok(WorkerMessage::FileFinished(result)) => {
                view.finish_files(result);
                return;
            }
            Ok(WorkerMessage::QrImported(result)) => {
                view.complete_qr(result);
                return;
            }
            Ok(WorkerMessage::LocalHostState(poll)) => {
                view.local_host_polling = false;
                if let crate::settings::LocalHostPoll::Ready(summary)
                | crate::settings::LocalHostPoll::Offline(summary) = poll
                {
                    view.local_host = summary;
                }
                view.sync_local_host_controls();
                if view.page == Page::Home {
                    let frame = Layout::read(view.root, view.fonts.dpi);
                    let card_rc = frame.home_left_bento().rect(frame.dpi);
                    InvalidateRect(view.root, &card_rc, 0);
                }
            }
            Ok(WorkerMessage::LocalApproved(result)) => {
                view.local_invite_busy = false;
                match result {
                    Ok(summary) => {
                        view.local_host = summary;
                        view.status("已允许该设备连接本机。");
                    }
                    Err(err) => view.status(&err),
                }
                view.sync_local_host_controls();
                InvalidateRect(view.root, null(), 0);
            }
            Ok(WorkerMessage::LocalInviteAction { show_qr, result }) => {
                view.local_invite_busy = false;
                match result {
                    Ok(summary) => {
                        let link_str = summary.link.as_ref().map(|s| (**s).clone());
                        view.local_host = summary;
                        view.sync_local_host_controls();
                        InvalidateRect(view.root, null(), 0);
                        if let Some(link) = link_str {
                            if show_qr {
                                let pc = view.computer_name.clone();
                                let dark = view.appearance.dark();
                                view.prompt_open = true;
                                drop(view);
                                let copied = style::popovers::show_qr_sheet(hwnd, &pc, &link, dark);
                                let mut v = state.borrow_mut();
                                v.prompt_open = false;
                                if copied {
                                    v.status("已复制本机连接码，发给对方粘贴即可远程连接。");
                                }
                            } else if view.copy_to_clipboard(&link) {
                                view.copied_feedback = true;
                                SetTimer(hwnd, COPY_FEEDBACK_TIMER, 2200, None);
                                view.sync_local_host_controls();
                                view.status("已复制本机连接码，发给对方粘贴即可远程连接。");
                            } else {
                                view.status("本机连接码已就绪，请再点击一次复制。");
                            }
                        } else {
                            view.status("本机接收服务正在初始化，请稍后再试。");
                        }
                    }
                    Err(err) => {
                        view.sync_local_host_controls();
                        view.status(&err);
                    }
                }
            }
            Ok(WorkerMessage::NeedsInput(prompt, reply)) => {
                let active = !view.closing
                    && view
                        .cancel
                        .as_ref()
                        .is_some_and(|flag| !flag.load(Ordering::Relaxed));
                view.prompt_open = true;
                drop(view);
                let answer = prompt_answer(hwnd, prompt, active);
                state.borrow_mut().prompt_open = false;
                let _ = reply.send(answer);
            }
            Err(_) => return,
        }
    }
}

unsafe fn prompt_answer(hwnd: HWND, mut prompt: Prompt, active: bool) -> Answer {
    use zeroize::Zeroizing;
    let incoming = Zeroizing::new(prompt.text.take());
    let mut answer = Answer {
        id: prompt.id,
        decision: "cancel",
        password: None,
        sequence: None,
        text: None,
        applied: false,
    };
    if !active {
        return answer;
    }
    match prompt.kind.as_str() {
        "compare" => {
            let prefix: String = prompt.fingerprint.chars().take(16).collect();
            if confirm_connection(
                hwnd,
                "核对主机身份",
                &format!(
                    "{}\n\n请在对方电脑的「允许连接本机」中核对主机标识 {}。两端一致后再连接。",
                    field_text(&prompt.host, 100),
                    prefix,
                ),
                "一致，继续",
            ) {
                answer.decision = "approve";
            }
        }
        "streamReplace" => {
            if confirm_connection(
                hwnd,
                "切换远端应用",
                "远端已有其他应用运行。结束它并打开所选应用？",
                "结束并连接",
            ) {
                answer.decision = "approve";
            }
        }
        "streamReconfigure" => {
            if confirm_connection(
                hwnd,
                "应用屏幕设置",
                "应用新的屏幕设置需要结束当前远端应用。请先在远端保存工作。\n\n结束应用并继续重连？",
                "结束并重连",
            ) {
                answer.decision = "approve";
            }
        }
        "authorize" => match authorize(hwnd, &prompt.host, &prompt.fingerprint, &prompt.status) {
            Choice::Cancel => {}
            Choice::Once => answer.decision = "once",
            Choice::Password(password) => {
                answer.decision = "password";
                answer.password = Some(password);
            }
        },
        "clipboard" => {
            answer.decision = "clipboard";
            if let Some(snapshot) =
                crate::clipboard::exchange(hwnd, prompt.sequence, incoming.as_deref())
            {
                answer.sequence = Some(snapshot.sequence);
                answer.text = snapshot.text;
                answer.applied = snapshot.applied;
            }
        }
        _ => {}
    }
    answer
}

impl Window {
    unsafe fn new(
        root: HWND,
        executable: PathBuf,
        brushes: Rc<RefCell<Brushes>>,
        appearance: Appearance,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let installed = settings::local_host_installed(&executable);
        let computer_name = std::env::var("COMPUTERNAME")
            .ok()
            .map(|n| field_text(&n, 36))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "这台电脑".to_owned());
        Self {
            root,
            executable,
            computer_name,
            controls: Controls::new(root),
            fonts: Fonts::new(GetDpiForWindow(root).max(96) as i32),
            brushes,
            appearance,
            page: Page::Home,
            rail_pill_y: Spring::new(page_rail_y(Page::Home)),
            rail_pill_alpha: Spring::new(1.0),
            anim_clock: FrameClock::new(),
            local_host: LocalHostSummary {
                installed,
                ..LocalHostSummary::default()
            },
            local_host_polling: false,
            local_invite_busy: false,
            copied_feedback: false,
            editing_device: None,
            file_receiver: None,
            saved: Vec::new(),
            discovered: Vec::new(),
            visible: Vec::new(),
            recent_targets: Vec::new(),
            apps: None,
            app_catalog_host: None,
            app_rows: Vec::new(),
            app_view: AppView::default(),
            displays: Vec::new(),
            display_choice: None,
            profile_extras: crate::profile_settings::StreamExtras::default(),
            sender,
            receiver,
            cancel: None,
            stream: None,
            connection_banner: false,
            connection_tick: 0,
            animate_connection: presentation::animations_enabled(),
            reconfigure: None,
            history_request: None,
            history_open: false,
            closing: false,
            prompt_open: false,
        }
    }

    unsafe fn poll_local_host(&mut self) {
        if self.local_host_polling || self.closing || !settings::local_host_installed(&self.executable) {
            return;
        }
        self.local_host_polling = true;
        let exe = self.executable.clone();
        let sender = self.sender.clone();
        let hwnd = self.root as usize;
        thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let summary = settings::query_local_access_summary(&exe, &stop);
            if sender.send(WorkerMessage::LocalHostState(summary)).is_ok() {
                PostMessageW(hwnd as HWND, COMPLETE, 0, 0);
            }
        });
    }

    unsafe fn copy_to_clipboard(&self, text: &str) -> bool {
        let seq = GetClipboardSequenceNumber();
        crate::clipboard::exchange(self.root, Some(seq), Some(text)).is_some_and(|s| s.applied)
    }

    unsafe fn sync_local_host_controls(&self) {
        let frame = Layout::read(self.root, self.fonts.dpi);
        let wide_card = frame.home_left_bento().w >= 290;
        let copy_label = if self.copied_feedback {
            "✓ 已复制"
        } else if self.local_invite_busy {
            "生成中…"
        } else if wide_card {
            "复制连接码"
        } else {
            "复制码"
        };
        if get_text(self.controls.copy_local_invite) != copy_label {
            set_text(self.controls.copy_local_invite, copy_label);
        }
        let qr_label = if wide_card { "二维码" } else { "扫码" };
        if get_text(self.controls.show_local_qr) != qr_label {
            set_text(self.controls.show_local_qr, qr_label);
        }
        let host_label = if self.local_host.approval_id.is_some() {
            "允许请求"
        } else if wide_card {
            "被控管理"
        } else {
            "管理"
        };
        if get_text(self.controls.host) != host_label {
            set_text(self.controls.host, host_label);
        }
        set_enabled(
            self.controls.copy_local_invite,
            !self.is_busy() && !self.local_invite_busy,
        );
        set_enabled(
            self.controls.show_local_qr,
            !self.is_busy() && !self.local_invite_busy,
        );
    }

    unsafe fn copy_local_invite_clicked(&mut self) {
        if self.local_invite_busy {
            return;
        }
        if let Some(link) = self.local_host.link.as_ref().map(|s| (**s).clone()) {
            if self.copy_to_clipboard(&link) {
                self.copied_feedback = true;
                SetTimer(self.root, COPY_FEEDBACK_TIMER, 2200, None);
                self.sync_local_host_controls();
                self.status("已复制本机连接码，发给对方粘贴即可远程连接。");
            } else {
                self.status("剪贴板暂不可用，请重试。");
            }
            return;
        }
        if !settings::local_host_installed(&self.executable) {
            self.status("当前未检测到已安装的本机接收组件（安装完整整合版即可被远控）。");
            return;
        }
        if !self.local_host.ready {
            self.open_host("--silent");
        }
        self.local_invite_busy = true;
        self.sync_local_host_controls();
        self.status("正在准备并复制本机连接码…");
        let exe = self.executable.clone();
        let sender = self.sender.clone();
        let hwnd = self.root as usize;
        thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let result = settings::enable_local_invite(&exe, &stop);
            if sender
                .send(WorkerMessage::LocalInviteAction {
                    show_qr: false,
                    result,
                })
                .is_ok()
            {
                PostMessageW(hwnd as HWND, COMPLETE, 0, 0);
            }
        });
    }

    unsafe fn show_local_qr_clicked(&mut self) {
        if self.local_invite_busy {
            return;
        }
        if let Some(link) = self.local_host.link.as_ref().map(|s| (**s).clone()) {
            let copied = style::popovers::show_qr_sheet(
                self.root,
                &self.computer_name,
                &link,
                self.appearance.dark(),
            );
            if copied {
                self.status("已复制本机连接码，发给对方粘贴即可远程连接。");
            }
            return;
        }
        if !settings::local_host_installed(&self.executable) {
            self.status("当前未检测到已安装的本机接收组件（安装完整整合版即可出示本机二维码）。");
            return;
        }
        if !self.local_host.ready {
            self.open_host("--silent");
        }
        self.local_invite_busy = true;
        self.sync_local_host_controls();
        self.status("正在生成本机连接二维码…");
        let exe = self.executable.clone();
        let sender = self.sender.clone();
        let hwnd = self.root as usize;
        thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let result = settings::enable_local_invite(&exe, &stop);
            if sender
                .send(WorkerMessage::LocalInviteAction {
                    show_qr: true,
                    result,
                })
                .is_ok()
            {
                PostMessageW(hwnd as HWND, COMPLETE, 0, 0);
            }
        });
    }

    unsafe fn host_button_clicked(&mut self) {
        if let Some(approval_id) = self.local_host.approval_id {
            let label = self
                .local_host
                .approval_label
                .as_deref()
                .map(|l| field_text(l, 100))
                .unwrap_or_else(|| "远端设备".to_owned());
            if confirm_connection(
                self.root,
                "允许远控连接请求",
                &format!("{label}\n\n确认是本人或可信设备发起的远程控制请求？"),
                "允许连接",
            ) {
                self.local_invite_busy = true;
                self.sync_local_host_controls();
                let exe = self.executable.clone();
                let sender = self.sender.clone();
                let hwnd = self.root as usize;
                thread::spawn(move || {
                    let stop = AtomicBool::new(false);
                    let result = settings::approve_local_request(&exe, approval_id, &stop);
                    if sender.send(WorkerMessage::LocalApproved(result)).is_ok() {
                        PostMessageW(hwnd as HWND, COMPLETE, 0, 0);
                    }
                });
            }
            return;
        }
        self.open_local_access();
    }

    unsafe fn tick_ui_springs(&mut self) {
        let dt = self.anim_clock.dt();
        let y_mov = self.rail_pill_y.step(dt, 440.0, 30.0);
        let a_mov = self.rail_pill_alpha.step(dt, 420.0, 28.0);
        let frame = Layout::read(self.root, self.fonts.dpi);
        let rail_band = Bounds::new(12, 72, frame.rail - 24, 92).rect(frame.dpi);
        RedrawWindow(
            self.root,
            &rail_band,
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
        if !y_mov && !a_mov {
            KillTimer(self.root, UI_ANIM_TIMER);
        }
    }

    unsafe fn layout(&mut self) {
        let dpi = GetDpiForWindow(self.root).max(96) as i32;
        let frame = Layout::read(self.root, dpi);
        if self.fonts.dpi != dpi {
            let fonts = Fonts::new(dpi);
            self.controls.set_fonts(&fonts);
            self.fonts = fonts;
        } else {
            self.controls.set_fonts(&self.fonts);
        }
        self.controls.layout(
            frame,
            self.page,
            self.editing_device.is_some(),
            self.appearance.layout == SettingsLayout::Presets,
            self.recent_targets.len(),
            self.connection_banner,
        );
        self.sync_local_host_controls();
        RedrawWindow(
            self.root,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }

    unsafe fn show_page(&mut self, page: Page, focus: HWND) {
        self.page = page;
        let target_y = page_rail_y(page);
        let target_a = if page == Page::Add { 0.0 } else { 1.0 };
        if IsWindowVisible(self.root) != 0 && presentation::animations_enabled() {
            self.rail_pill_y.set_target(target_y);
            self.rail_pill_alpha.set_target(target_a);
            self.anim_clock.reset();
            SetTimer(self.root, UI_ANIM_TIMER, 8, None);
        } else {
            self.rail_pill_y.snap(target_y);
            self.rail_pill_alpha.snap(target_a);
        }
        if page == Page::Home {
            self.poll_local_host();
        }
        self.layout();
        if !focus.is_null() {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(focus);
        }
    }

    unsafe fn open_host(&self, argument: &str) {
        let Some(host) = self.host_executable().filter(|file| file.is_file()) else {
            self.status("这台电脑没有安装接收连接组件。");
            return;
        };
        match std::process::Command::new(&host)
            .current_dir(host.parent().unwrap())
            .arg(argument)
            .spawn()
        {
            Ok(_) => {}
            Err(error) => self.status(&format!("无法打开本机连接设置（{error}）。")),
        }
    }

    fn host_executable(&self) -> Option<PathBuf> {
        Some(
            self.executable
                .parent()?
                .parent()?
                .join("PiuLink Host")
                .join("PiuLink.Host.exe"),
        )
    }

    unsafe fn status(&self, message: &str) {
        set_text(self.controls.status, message);
        set_text(self.controls.connection_status, message);
    }

    unsafe fn start(&mut self, action: Action, message: &str) {
        if self.is_busy() || self.closing {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.status(message);
        self.sync_worker_ui();
        let sender = self.sender.clone();
        let window = self.root as usize;
        thread::spawn(move || {
            let input_sender = sender.clone();
            let result = Backend::call_with_status(
                action,
                &cancel,
                move |prompt, answer| {
                    if input_sender
                        .send(WorkerMessage::NeedsInput(prompt, answer))
                        .is_ok()
                    {
                        PostMessageW(window as HWND, COMPLETE, 0, 0);
                    }
                },
                |status| {
                    if sender.send(WorkerMessage::Status(status)).is_ok() {
                        PostMessageW(window as HWND, COMPLETE, 0, 0);
                    }
                },
                |device| {
                    if sender.send(WorkerMessage::DeviceActivity(device)).is_ok() {
                        PostMessageW(window as HWND, COMPLETE, 0, 0);
                    }
                },
            );
            settings::record_event(if result.is_err() {
                "app.error"
            } else {
                "app.event"
            });
            let _ = sender.send(WorkerMessage::Completed(result));
            PostMessageW(window as HWND, COMPLETE, 0, 0);
        });
    }

    unsafe fn command(&mut self, id: u16, notification: u16) {
        if self.closing || self.history_open {
            return;
        }
        if self.history_request.is_some() && !self.is_busy() {
            return;
        }
        if id == CANCEL || (id == IDCANCEL as u16 && self.connection_banner) {
            if self.is_busy() {
                self.cancel_jobs();
                self.sync_worker_ui();
                self.status("正在取消…");
            }
            return;
        }
        if self.is_busy() {
            let stream_navigation = self.stream.is_some()
                && notification == BN_CLICKED as u16
                && matches!(id, HOME | SETTINGS);
            let stream_settings = self.can_apply_running_settings()
                && ((notification == BN_CLICKED as u16
                    && (matches!(id, SAVE_SETTINGS | ADVANCED_PROFILE)
                        || preset_index(id).is_some()))
                    || (notification == EN_CHANGE as u16
                        && matches!(id, RESOLUTION_FIELD | FPS_FIELD)));
            if !stream_navigation && !stream_settings {
                return;
            }
        }
        if notification == EN_CHANGE as u16 && matches!(id, RESOLUTION_FIELD | FPS_FIELD) {
            self.controls.redraw_presets();
            return;
        }
        if notification == BN_CLICKED as u16 {
            if let Some(slot) = id
                .checked_sub(RECENT_DEVICE_FIRST)
                .map(usize::from)
                .filter(|&slot| slot < RECENT_DEVICE_COUNT)
            {
                self.connect_recent_device(slot);
                return;
            }
            if let Some((resolution, index)) = preset_index(id) {
                let (target, value) = if resolution {
                    (self.controls.resolution, RESOLUTION_PRESETS[index].1)
                } else {
                    (self.controls.fps, FPS_PRESETS[index])
                };
                set_text(target, value);
                self.controls.redraw_presets();
                return;
            }
            if id == MORE_RESOLUTIONS {
                let mut anchor = RECT::default();
                GetWindowRect(self.controls.more_resolutions, &mut anchor);
                let current = get_text(self.controls.resolution);
                let current_trimmed = current.trim();
                let active = ALL_RESOLUTION_SPECS
                    .iter()
                    .position(|&(_, spec)| spec.eq_ignore_ascii_case(current_trimmed));
                let items: Vec<String> = ALL_RESOLUTION_SPECS
                    .iter()
                    .map(|&(label, _)| label.to_owned())
                    .collect();
                if let Some(chosen) = crate::window_style::popovers::open_popover_menu(
                    self.root,
                    anchor,
                    &items,
                    active,
                    self.appearance.dark(),
                ) {
                    set_text(self.controls.resolution, ALL_RESOLUTION_SPECS[chosen].1);
                    self.controls.redraw_presets();
                }
                return;
            }
        }
        match (id, notification as u32) {
            (DEVICES, LBN_SELCHANGE) => {
                self.device_changed();
                if self.page == Page::Add {
                    self.show_page(Page::Home, self.controls.devices);
                }
            }
            (DEVICES, LBN_DBLCLK) | (STREAM, BN_CLICKED) => self.enter_desktop(),
            (APPLICATIONS, LBN_SELCHANGE) => self.refresh_app_actions(),
            (APPLICATIONS, LBN_DBLCLK) | (SELECTED_APP, BN_CLICKED) => self.start_stream(),
            (HOME, BN_CLICKED) => self.show_page(Page::Home, self.controls.home),
            (CONNECTION_HISTORY, BN_CLICKED) => self.queue_history(HistoryRequest::Global),
            (SETTINGS, BN_CLICKED) => self.show_page(Page::Settings, self.controls.settings),
            (COPY_LOCAL_INVITE, BN_CLICKED) => self.copy_local_invite_clicked(),
            (SHOW_LOCAL_QR, BN_CLICKED) => self.show_local_qr_clicked(),
            (HOST, BN_CLICKED) => self.host_button_clicked(),
            (ADD, BN_CLICKED) => {
                self.editing_device = None;
                set_text(self.controls.add_name, "");
                set_text(self.controls.add_address, "");
                self.show_page(Page::Add, self.controls.add_name);
            }
            (EDIT_DEVICE, BN_CLICKED) => {
                let Some(device) = self.selected() else {
                    self.status("请先选择一台电脑。");
                    return;
                };
                set_text(self.controls.add_name, &device.name);
                set_text(self.controls.add_address, &device.address);
                self.editing_device = device.id.clone();
                self.show_page(Page::Add, self.controls.add_name);
            }
            (DEVICE_ROUTES, BN_CLICKED) => self.open_device_routes(),
            (DEVICE_SSH, BN_CLICKED) => self.open_ssh(),
            (IMPORT_QR, BN_CLICKED) if self.page == Page::Add && self.editing_device.is_none() => {
                self.import_qr();
            }
            (LOAD, BN_CLICKED) => self.start(Action::LoadDevices, "正在刷新已保存的电脑…"),
            (DISCOVER, BN_CLICKED) => self.start(Action::Discover, "正在局域网搜索 PiuLink Host…"),
            (SAVE, BN_CLICKED) => {
                let name = get_text(self.controls.add_name).trim().to_owned();
                let address = get_text(self.controls.add_address).trim().to_owned();
                if name.is_empty() || address.is_empty() || address.contains(['\r', '\n']) {
                    self.status("请输入设备名称和地址或邀请链接。");
                    return;
                }
                let action = match self.editing_device.clone() {
                    Some(id) => Action::Edit(id, name, address),
                    None => Action::Save(name, address),
                };
                self.start(action, "正在保存电脑…");
            }
            (REMOVE, BN_CLICKED) => {
                let Some(id) = self.editing_device.clone() else {
                    self.status("这台电脑还没有保存。");
                    return;
                };
                let name = self.selected().map_or("", |device| device.name.as_str());
                if confirm(self.root, &format!("从本机设备列表删除“{name}”？")) {
                    self.start(Action::Remove(id), "正在删除本机设备记录…");
                }
            }
            (APPS_ALL, BN_CLICKED) => self.set_app_view(AppView::All),
            (APPS_RECENT, BN_CLICKED) => self.set_app_view(AppView::Recent),
            (APPS_FAVORITES, BN_CLICKED) => self.set_app_view(AppView::Favorites),
            (APP_FAVORITE, BN_CLICKED) => self.toggle_app_favorite(),
            (APPS_SEARCH, EN_CHANGE) => {
                self.refresh_app_rows();
                self.layout();
            }
            (LOAD_APPS, BN_CLICKED) => self.with_target(Action::Apps, "正在读取远程应用…"),
            (LOAD_DISPLAYS, BN_CLICKED) => {
                self.with_target(Action::Displays, "正在读取远端显示器…")
            }
            (WAKE, BN_CLICKED) => self.with_target(Action::Wake, "正在发送唤醒请求…"),
            (QUIT_REMOTE, BN_CLICKED) => {
                if self.selected().is_some()
                    && confirm(
                        self.root,
                        "结束远端当前运行的串流应用？请先保存远端的工作。",
                    )
                {
                    self.with_target(Action::Quit, "正在结束远端应用…");
                }
            }
            (FILE_TRANSFER, BN_CLICKED) => self.file_menu(),
            (SAVE_SETTINGS, BN_CLICKED) if self.stream.is_some() => self.apply_running_settings(),
            (SAVE_SETTINGS, BN_CLICKED) => {
                let Some(id) = self.selected().and_then(|device| device.id.clone()) else {
                    self.status("请先保存这台电脑。");
                    return;
                };
                match self.stream_settings() {
                    Ok((settings, display)) => self.start(
                        Action::Configure(id, settings, display),
                        "正在保存该设备的连接设置…",
                    ),
                    Err(message) => self.status(&message),
                }
            }
            (ADVANCED_PROFILE, BN_CLICKED) => {
                if self.selected().is_none() {
                    self.status("请先选择一台电脑。");
                } else if let Some(extras) =
                    crate::settings::edit_profile(self.root, &self.profile_extras)
                {
                    self.profile_extras = extras;
                    self.status(if self.stream.is_some() {
                        "点击「应用并重连」将高级设置应用到当前连接。"
                    } else {
                        "高级设置已应用到本次连接，点击「保存设置」可保留。"
                    });
                }
                if self.stream.is_some() {
                    PostMessageW(self.root, COMPLETE, 0, 0);
                }
            }
            (KEY_MAPPINGS, BN_CLICKED) => match crate::stream::edit_key_mappings() {
                Ok(_) => self.status("已打开按键映射。"),
                Err(error) => self.status(&error),
            },
            (COMPATIBILITY, BN_CLICKED) => {
                if let Err(error) = crate::settings::open(self.root, &self.executable) {
                    self.status(&error);
                }
                self.poll_local_host();
            }
            _ => {}
        }
    }

    unsafe fn open_local_access(&mut self) {
        if let Err(message) = crate::settings::open_local_access(self.root, &self.executable) {
            self.status(&message);
        }
        self.poll_local_host();
    }

    unsafe fn open_device_routes(&mut self) {
        let Some(profile) = self.selected().and_then(|device| device.id.clone()) else {
            self.status("请先保存这台电脑，再添加备用线路。");
            return;
        };
        match settings::edit_routes(self.root, &self.executable, &profile) {
            Ok(Some(device)) => {
                if let Some(saved) = self.saved.iter_mut().find(|saved| saved.id == device.id) {
                    *saved = device;
                }
                self.rebuild_devices(Some(&profile));
                self.status("已切换当前连接线路。");
            }
            Ok(None) => {}
            Err(error) => self.status(&error),
        }
    }

    unsafe fn open_ssh(&self) {
        let Some(profile) = self.selected().and_then(|device| device.id.as_deref()) else {
            self.status("请先保存这台电脑，再设置 SSH。");
            return;
        };
        if let Err(message) = settings::open_device_ssh(self.root, &self.executable, profile) {
            self.status(&message);
        }
    }

    unsafe fn with_target(&mut self, action: impl FnOnce(String) -> Action, message: &str) {
        if let Some(device) = self.selected() {
            self.start(action(device.target().to_owned()), message);
        } else {
            self.status("请先选择一台电脑。");
        }
    }

    unsafe fn selected(&self) -> Option<&Device> {
        selected(self.controls.devices, LB_GETCURSEL).and_then(|index| self.visible.get(index))
    }

    unsafe fn is_device_online(&self, device: &Device) -> bool {
        device.id.is_none()
            || self
                .discovered
                .iter()
                .any(|found| found.address.eq_ignore_ascii_case(&device.address))
            || self
                .stream
                .as_ref()
                .is_some_and(|stream| stream.matches_profile(Some(device.target())))
            || (self
                .selected()
                .is_some_and(|current| current.target() == device.target())
                && (self.apps.is_some() || !self.displays.is_empty()))
    }

    unsafe fn rebuild_devices(&mut self, select_target: Option<&str>) {
        self.rebuild_device_list(select_target);
        self.device_changed();
    }

    unsafe fn rebuild_device_list(&mut self, select_target: Option<&str>) {
        self.visible.clone_from(&self.saved);
        history::sort_devices(&mut self.visible);
        for found in &self.discovered {
            if !self
                .visible
                .iter()
                .any(|device| device.address.eq_ignore_ascii_case(&found.address))
            {
                self.visible.push(found.clone());
            }
        }
        reset(self.controls.devices, LB_RESETCONTENT);
        for device in &self.visible {
            append(
                self.controls.devices,
                LB_ADDSTRING,
                &format!("{}    {}", device.name, device.address),
            );
        }
        if !self.visible.is_empty() {
            let index = select_target
                .and_then(|target| {
                    self.visible
                        .iter()
                        .position(|device| device.target() == target)
                })
                .unwrap_or(0);
            SendMessageW(self.controls.devices, LB_SETCURSEL, index, 0);
        }
        self.refresh_recent_devices();
    }

    unsafe fn device_changed(&mut self) {
        let device = self.selected().cloned();
        self.apps = None;
        self.app_catalog_host = None;
        self.app_rows.clear();
        set_text(self.controls.app_search, "");
        self.displays.clear();
        self.display_choice = device.as_ref().and_then(|device| device.display_id.clone());
        self.refresh_app_rows();
        self.rebuild_display_options();
        set_text(
            self.controls.selected,
            &device
                .as_ref()
                .map(|device| device.name.clone())
                .unwrap_or_else(|| "添加一台电脑".into()),
        );
        let details = device
            .as_ref()
            .map(|device| safe_address(&device.address))
            .unwrap_or("通过局域网发现电脑，或粘贴对方发来的连接码");
        set_text(self.controls.selected_detail, details);
        let settings = device
            .and_then(|device| device.stream_settings)
            .unwrap_or_default();
        self.populate_settings(&settings);
        self.layout();
        InvalidateRect(self.controls.devices, null(), 0);
        InvalidateRect(self.controls.stream, null(), 0);
    }

    unsafe fn populate_settings(&mut self, settings: &StreamSettings) {
        self.profile_extras = settings.extras.clone();
        let controls = &self.controls;
        set_text(controls.resolution, &settings.resolution);
        set_text(controls.fps, &settings.frames_per_second.to_string());
        set_text(controls.bitrate, &settings.bitrate_kbps.to_string());
        controls.redraw_presets();
        choose(
            controls.rate,
            if !settings.auto_bitrate {
                0
            } else {
                choice(
                    &settings.auto_bitrate_preference,
                    &["balanced", "stable", "quality"],
                ) + 1
            },
        );
        choose(
            controls.codec,
            choice(&settings.video_codec, &["auto", "H.264", "HEVC", "AV1"]),
        );
        choose(
            controls.mode,
            choice(
                &settings.display_mode,
                &["fullscreen", "windowed", "borderless"],
            ),
        );
        choose(
            controls.audio,
            choice(
                &settings.audio_configuration,
                &["stereo", "5.1-surround", "7.1-surround"],
            ),
        );
        check(controls.hdr, settings.enable_hdr);
        check(controls.desktop_mouse, settings.desktop_mouse_mode);
        check(controls.play_audio_on_host, settings.play_audio_on_host);
        check(controls.vsync, settings.enable_vsync);
        check(controls.share_clipboard, settings.share_clipboard);
        check(controls.privacy, false);
    }

    unsafe fn enter_desktop(&mut self) {
        self.enter_desktop_via(None);
    }

    unsafe fn enter_desktop_via(&mut self, route_id: Option<Uuid>) {
        if self.selected().is_none() {
            self.show_page(Page::Add, self.controls.add_name);
            return;
        }
        let privacy = checked(self.controls.privacy);
        let Some(apps) = &self.apps else {
            self.launch_app_via(
                Application {
                    id: None,
                    name: "Desktop".into(),
                },
                route_id,
                privacy,
            );
            return;
        };
        let desktop = apps.iter().find(|app| {
            app.name.eq_ignore_ascii_case("Desktop")
                || matches!(app.name.as_str(), "桌面" | "远程桌面")
        });
        if let Some(app) = desktop.cloned() {
            self.launch_app_via(app, route_id, privacy);
        } else {
            self.set_app_view(AppView::All);
            self.status("主机没有发布桌面，请在下方选择一个应用后连接。");
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.controls.apps);
        }
    }

    unsafe fn start_stream(&mut self) {
        let app =
            selected(self.controls.apps, LB_GETCURSEL).and_then(|index| self.app_rows.get(index));
        let Some(app) = app.cloned() else {
            self.status("请先读取并选择要连接的远程应用。");
            return;
        };
        self.launch_app(app);
    }

    unsafe fn launch_app(&mut self, app: Application) {
        self.launch_app_via(app, None, checked(self.controls.privacy));
    }

    unsafe fn launch_app_via(&mut self, app: Application, route_id: Option<Uuid>, privacy: bool) {
        let Some(device) = self.selected() else {
            self.status("请先选择一台电脑。");
            return;
        };
        let (settings, display) = match self.stream_settings() {
            Ok(values) => values,
            Err(message) => {
                self.status(&message);
                return;
            }
        };
        self.begin_stream(
            StreamDestination {
                target: device.target().to_owned(),
                app,
                privacy,
                route_id,
            },
            settings,
            display,
            None,
        );
    }

    unsafe fn stream_settings(&self) -> Result<(StreamSettings, Option<String>), String> {
        self.profile_extras.validate()?;
        let controls = &self.controls;
        let fps = get_text(controls.fps);
        let bitrate = get_text(controls.bitrate);
        let (Ok(fps), Ok(bitrate)) = (fps.trim().parse::<u16>(), bitrate.trim().parse::<u32>())
        else {
            return Err("请输入有效的整数帧率和码率。".into());
        };
        let rate = selected(controls.rate, CB_GETCURSEL).unwrap_or(1);
        let settings = StreamSettings {
            resolution: get_text(controls.resolution).trim().to_owned(),
            frames_per_second: fps,
            bitrate_kbps: bitrate,
            auto_bitrate: rate != 0,
            auto_bitrate_preference: ["balanced", "balanced", "stable", "quality"][rate.min(3)]
                .into(),
            video_codec: combo_value(controls.codec, &["auto", "H.264", "HEVC", "AV1"]),
            display_mode: combo_value(controls.mode, &["fullscreen", "windowed", "borderless"]),
            audio_configuration: combo_value(
                controls.audio,
                &["stereo", "5.1-surround", "7.1-surround"],
            ),
            enable_hdr: checked(controls.hdr),
            desktop_mouse_mode: checked(controls.desktop_mouse),
            play_audio_on_host: checked(controls.play_audio_on_host),
            enable_vsync: checked(controls.vsync),
            share_clipboard: checked(controls.share_clipboard),
            extras: self.profile_extras.clone(),
        };
        Ok((settings, self.selected_display()))
    }

    unsafe fn complete(&mut self, result: Result<Reply, String>) {
        let cancelled = self
            .cancel
            .take()
            .is_some_and(|flag| flag.load(Ordering::Acquire));
        let Some(result) = self.finish_stream(cancelled, result) else {
            return;
        };
        if self.closing {
            if !self.is_busy() {
                DestroyWindow(self.root);
            }
            return;
        }
        self.sync_worker_ui();
        let status = match result {
            Ok(Reply::Devices(devices)) => {
                let target = self.selected().map(|device| device.target().to_owned());
                self.saved = devices;
                self.rebuild_devices(target.as_deref());
                format!("已保存 {} 台电脑。", self.saved.len())
            }
            Ok(Reply::Discovered(devices)) => {
                let target = self.selected().map(|device| device.target().to_owned());
                self.discovered = devices;
                self.rebuild_devices(target.as_deref());
                format!("局域网发现 {} 台电脑。", self.discovered.len())
            }
            Ok(Reply::Saved(device)) => {
                let target = device.target().to_owned();
                if let Some(entry) = self.saved.iter_mut().find(|entry| entry.id == device.id) {
                    *entry = device;
                } else {
                    self.saved.push(device);
                }
                self.rebuild_devices(Some(&target));
                self.editing_device = None;
                self.show_page(Page::Home, self.controls.devices);
                "已保存电脑。".into()
            }
            Ok(Reply::Configured(device)) => {
                self.update_configured_device(device);
                "已保存该设备的连接设置。".into()
            }
            Ok(Reply::Removed) => {
                if let Some(id) = self.editing_device.take() {
                    self.saved.retain(|device| device.id.as_ref() != Some(&id));
                }
                self.rebuild_devices(None);
                self.show_page(Page::Home, self.controls.devices);
                "已从本机删除设备记录。".into()
            }
            Ok(Reply::Apps { host_id, items }) => {
                let count = items.len();
                self.app_catalog_host = Some(host_id);
                self.apps = Some(items);
                self.refresh_app_rows();
                self.layout();
                format!("主机发布了 {count} 个应用。")
            }
            Ok(Reply::AppFavoriteSaved { device, favorite }) => {
                self.app_favorite_saved(device);
                if favorite {
                    "已收藏应用。"
                } else {
                    "已取消收藏。"
                }
                .into()
            }
            Ok(Reply::Displays(displays)) => {
                self.update_displays(displays);
                format!("主机报告 {} 块显示器。", self.displays.len())
            }
            Ok(Reply::StreamClosed | Reply::StreamReadyToReconfigure(_)) => "已断开串流。".into(),
            Ok(Reply::StreamInterrupted(_)) => "远端串流已中断。".into(),
            Ok(Reply::StreamRouteUnavailable(reason)) => reason,
            Ok(Reply::Woken) => "已发送唤醒请求。".into(),
            Ok(Reply::ClosedRemoteApp) => "远端应用已结束。".into(),
            Ok(Reply::Cancelled) => "已取消。".into(),
            Err(message) => message,
        };
        self.status(&status);
    }

    unsafe fn update_displays(&mut self, displays: Vec<Display>) {
        self.display_choice = self.selected_display();
        self.displays = displays;
        self.rebuild_display_options();
    }

    unsafe fn selected_display(&self) -> Option<String> {
        let index = selected(self.controls.display, CB_GETCURSEL)?.checked_sub(1)?;
        self.displays
            .get(index)
            .map(|display| display.device_id.clone())
            .or_else(|| self.display_choice.clone())
    }

    unsafe fn rebuild_display_options(&self) {
        let display_combo = self.controls.display;
        reset(display_combo, CB_RESETCONTENT);
        append(display_combo, CB_ADDSTRING, "自动选择");
        for display in &self.displays {
            append(display_combo, CB_ADDSTRING, &display.name);
        }
        let selected = match self.display_choice.as_ref() {
            None => 0,
            Some(id) => match self
                .displays
                .iter()
                .position(|display| &display.device_id == id)
            {
                Some(index) => index + 1,
                None => {
                    append(display_combo, CB_ADDSTRING, "上次选择的显示器");
                    self.displays.len() + 1
                }
            },
        };
        choose(display_combo, selected);
    }

    unsafe fn update_configured_device(&mut self, device: Device) {
        if self
            .selected()
            .is_some_and(|current| current.id == device.id)
        {
            self.display_choice.clone_from(&device.display_id);
            self.rebuild_display_options();
        }
        if let Some(entry) = self.saved.iter_mut().find(|entry| entry.id == device.id) {
            *entry = device.clone();
        }
        if let Some(entry) = self.visible.iter_mut().find(|entry| entry.id == device.id) {
            *entry = device;
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    dpi: i32,
    width: i32,
    height: i32,
    rail: i32,
    main: i32,
    body: i32,
}

impl Layout {
    unsafe fn read(hwnd: HWND, dpi: i32) -> Self {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let width = rect.right * 96 / dpi;
        let height = rect.bottom * 96 / dpi;
        let rail = (width * 24 / 100).clamp(210, 266);
        let main = rail + 28;
        Self {
            dpi,
            width,
            height,
            rail,
            main,
            body: (width - main - 28).max(320),
        }
    }

    fn home_left_bento(&self) -> Bounds {
        let w = (self.body * 41 / 100).clamp(220, 344);
        Bounds::new(self.main, 86, w, 198)
    }

    fn home_right_bento(&self) -> Bounds {
        let left = self.home_left_bento();
        let rx = left.x + left.w + 14;
        Bounds::new(rx, 86, (self.main + self.body - rx).max(180), 198)
    }

    fn connection_cancel(&self) -> Bounds {
        let r = self.home_right_bento();
        Bounds::new(r.x + r.w - 118, r.y + 132, 100, 36)
    }

    fn connection_progress(&self) -> Bounds {
        let r = self.home_right_bento();
        let left = r.x + 20;
        Bounds::new(left, r.y + 148, self.connection_cancel().x - left - 14, 4)
    }

    fn app_search_capsule(&self, apps_y: i32) -> Option<Bounds> {
        let toolbar_y = apps_y + 12;
        let compact = self.body < 568;
        let filter_x = self.main + if compact { 14 } else { 92 };
        let search_x = filter_x + 164;
        let cap_x = search_x + 36;
        let cap_w = (self.width - 276 - cap_x).min(200);
        (cap_w >= 48).then(|| Bounds::new(cap_x, toolbar_y, cap_w, 32))
    }

    fn settings_left_studio(&self) -> Bounds {
        let left_w = (self.body - 14) / 2;
        Bounds::new(self.main, 86, left_w, 162)
    }

    fn settings_right_studio(&self) -> Bounds {
        let left = self.settings_left_studio();
        let rx = left.x + left.w + 14;
        Bounds::new(rx, 86, self.main + self.body - rx, 162)
    }

    fn settings_middle_studio(&self) -> Bounds {
        Bounds::new(self.main, 258, self.body, 96)
    }

    fn settings_resolution_capsule(&self) -> Bounds {
        let l = self.settings_left_studio();
        Bounds::new(l.x + 76, l.y + 34, (l.w - 94).max(80), 32)
    }

    fn settings_fps_capsule(&self) -> Bounds {
        let l = self.settings_left_studio();
        Bounds::new(l.x + 76, l.y + 108, 66, 32)
    }

    fn settings_bitrate_capsule(&self) -> Bounds {
        let r = self.settings_right_studio();
        Bounds::new(r.x + 92, r.y + 116, (r.w - 110).max(80), 32)
    }

    fn add_name_capsule(&self) -> Bounds {
        Bounds::new(self.main + 24, 168, self.body - 48, 36)
    }

    fn add_address_capsule(&self) -> Bounds {
        Bounds::new(self.main + 24, 256, self.body - 48, 36)
    }
}

fn safe_address(address: &str) -> &str {
    if address.contains("://") || address.contains("/i/") {
        "PiuLink 邀请"
    } else {
        address
            .strip_suffix(":48989")
            .or_else(|| address.strip_suffix(":47989"))
            .unwrap_or(address)
    }
}

struct Controls {
    title: HWND,
    subtitle: HWND,
    home: HWND,
    settings: HWND,
    add: HWND,
    connection_history: HWND,
    copy_local_invite: HWND,
    show_local_qr: HWND,
    host: HWND,
    edit_device: HWND,
    device_routes: HWND,
    device_ssh: HWND,
    start_app: HWND,
    selected_detail: HWND,
    apps_title: HWND,
    recent_devices_label: HWND,
    recent_devices: [HWND; RECENT_DEVICE_COUNT],
    apps_all: HWND,
    apps_recent: HWND,
    apps_favorites: HWND,
    app_search_label: HWND,
    app_search: HWND,
    app_favorite: HWND,
    load: HWND,
    discover: HWND,
    compatibility: HWND,
    key_mappings: HWND,
    devices_label: HWND,
    devices: HWND,
    name_label: HWND,
    add_name: HWND,
    address_label: HWND,
    add_address: HWND,
    import_qr: HWND,
    save: HWND,
    remove: HWND,
    selected: HWND,
    load_apps: HWND,
    load_displays: HWND,
    wake: HWND,
    quit_remote: HWND,
    file_transfer: HWND,
    apps: HWND,
    settings_label: HWND,
    save_settings: HWND,
    advanced_profile: HWND,
    resolution: HWND,
    fps: HWND,
    resolution_presets: [HWND; RESOLUTION_PRESETS.len()],
    more_resolutions: HWND,
    fps_presets: [HWND; FPS_PRESETS.len()],
    bitrate: HWND,
    rate: HWND,
    mode: HWND,
    codec: HWND,
    audio: HWND,
    display: HWND,
    setting_labels: [HWND; 8],
    hdr: HWND,
    desktop_mouse: HWND,
    play_audio_on_host: HWND,
    vsync: HWND,
    privacy: HWND,
    share_clipboard: HWND,
    stream: HWND,
    status: HWND,
    connection_heading: HWND,
    connection_status: HWND,
    cancel: HWND,
}

impl Controls {
    unsafe fn new(parent: HWND) -> Self {
        let create = |class, style_flags, id, label| control(parent, class, style_flags, id, label);
        let label = |id, value| create("STATIC", SS_LEFTNOWORDWRAP, id, value);
        let text = |value| label(0, value);
        let button = |id, label| create("BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32, id, label);
        let checkbox = |label| create("BUTTON", WS_TABSTOP | BS_AUTOCHECKBOX as u32, 0, label);
        let edit = |id| create("EDIT", WS_TABSTOP | ES_AUTOHSCROLL as u32, id, "");
        let list = |id| {
            let owner = if id == DEVICES || id == APPLICATIONS {
                LBS_OWNERDRAWFIXED | LBS_HASSTRINGS
            } else {
                0
            };
            create(
                "LISTBOX",
                WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | owner) as u32,
                id,
                "",
            )
        };
        let combo = |values: &[&str]| {
            let handle = create(
                "COMBOBOX",
                WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                0,
                "",
            );
            for value in values {
                append(handle, CB_ADDSTRING, value);
            }
            choose(handle, 0);
            handle
        };
        Self {
            title: label(TITLE, "连接"),
            subtitle: label(SUBTITLE, "允许其他设备连接这台电脑，或立即连接远端桌面"),
            home: button(HOME, "连接"),
            settings: button(SETTINGS, "画面与输入"),
            add: button(ADD, "＋ 添加设备"),
            connection_history: button(CONNECTION_HISTORY, "连接历史"),
            copy_local_invite: button(COPY_LOCAL_INVITE, "复制连接码"),
            show_local_qr: button(SHOW_LOCAL_QR, "二维码"),
            host: button(HOST, "被控管理"),
            edit_device: button(EDIT_DEVICE, "信息"),
            device_routes: button(DEVICE_ROUTES, "线路"),
            device_ssh: button(DEVICE_SSH, "SSH/SFTP"),
            start_app: button(SELECTED_APP, "连接应用"),
            selected_detail: label(
                SELECTED_DETAIL,
                "通过局域网发现电脑，或粘贴对方发来的连接码",
            ),
            apps_title: text("远程应用"),
            recent_devices_label: label(RECENT_DEVICES_LABEL, "最近连接"),
            recent_devices: std::array::from_fn(|i| button(RECENT_DEVICE_FIRST + i as u16, "")),
            apps_all: button(APPS_ALL, "全部"),
            apps_recent: button(APPS_RECENT, "最近"),
            apps_favorites: button(APPS_FAVORITES, "收藏"),
            app_search_label: text("搜索"),
            app_search: {
                let field = edit(APPS_SEARCH);
                SendMessageW(field, EM_SETLIMITTEXT, 128, 0);
                field
            },
            app_favorite: button(APP_FAVORITE, "收藏应用"),
            load: button(LOAD, "刷新"),
            discover: button(DISCOVER, "查找局域网设备"),
            compatibility: button(COMPATIBILITY, "应用设置"),
            key_mappings: button(KEY_MAPPINGS, "按键映射"),
            devices_label: label(DEVICES_LABEL, "我的设备"),
            devices: list(DEVICES),
            name_label: text("设备名称"),
            add_name: edit(0),
            address_label: text("电脑地址或 PiuLink 连接码"),
            add_address: edit(0),
            import_qr: button(IMPORT_QR, "识别二维码图片"),
            save: button(SAVE, "保存设备"),
            remove: button(REMOVE, "移除设备"),
            selected: label(SELECTED_DEVICE, "添加一台电脑"),
            load_apps: button(LOAD_APPS, "读取应用"),
            load_displays: button(LOAD_DISPLAYS, "刷新屏幕"),
            wake: button(WAKE, "唤醒"),
            quit_remote: button(QUIT_REMOTE, "结束应用"),
            file_transfer: button(FILE_TRANSFER, "文件传输"),
            apps: list(APPLICATIONS),
            settings_label: text("分辨率与高刷档位"),
            save_settings: button(SAVE_SETTINGS, "保存设置"),
            advanced_profile: button(ADVANCED_PROFILE, "高级参数"),
            resolution: edit(RESOLUTION_FIELD),
            fps: edit(FPS_FIELD),
            resolution_presets: std::array::from_fn(|index| {
                button(
                    RESOLUTION_PRESET + index as u16,
                    RESOLUTION_PRESETS[index].0,
                )
            }),
            more_resolutions: button(MORE_RESOLUTIONS, "规格库"),
            fps_presets: std::array::from_fn(|index| {
                let id = if index < 4 {
                    FPS_PRESET + index as u16
                } else {
                    FPS_PRESET_EXT + (index - 4) as u16
                };
                button(id, FPS_PRESETS[index])
            }),
            bitrate: edit(0),
            rate: combo(&["固定", "自动 · 均衡", "自动 · 稳定", "自动 · 画质"]),
            mode: combo(&["全屏", "窗口", "无边框全屏"]),
            codec: combo(&["自动", "H.264", "HEVC", "AV1"]),
            audio: combo(&["立体声", "5.1 声道", "7.1 声道"]),
            display: combo(&["自动选择"]),
            setting_labels: [
                "分辨率",
                "帧率",
                "码率 Kbps",
                "码率模式",
                "窗口模式",
                "视频编码",
                "声道",
                "显示器",
            ]
            .map(text),
            hdr: checkbox("HDR"),
            desktop_mouse: checkbox("桌面鼠标"),
            play_audio_on_host: checkbox("主机播放声音"),
            vsync: checkbox("垂直同步"),
            privacy: checkbox("隐私屏"),
            share_clipboard: checkbox("文本剪贴板"),
            stream: button(STREAM, "进入桌面"),
            status: create("STATIC", 0, STATUS, ""),
            connection_heading: label(CONNECTION_HEADING, "正在建立串流"),
            connection_status: create(
                "STATIC",
                SS_CENTERIMAGE | SS_ENDELLIPSIS,
                CONNECTION_STATUS,
                "",
            ),
            cancel: {
                let handle = button(CANCEL, "取消");
                set_enabled(handle, false);
                ShowWindow(handle, SW_HIDE);
                handle
            },
        }
    }

    unsafe fn set_busy(&self, busy: bool) {
        for handle in [
            self.load,
            self.home,
            self.settings,
            self.add,
            self.connection_history,
            self.copy_local_invite,
            self.show_local_qr,
            self.host,
            self.edit_device,
            self.device_routes,
            self.device_ssh,
            self.apps_all,
            self.apps_recent,
            self.apps_favorites,
            self.app_search,
            self.start_app,
            self.discover,
            self.compatibility,
            self.key_mappings,
            self.devices,
            self.apps,
            self.save,
            self.import_qr,
            self.remove,
            self.load_apps,
            self.load_displays,
            self.wake,
            self.quit_remote,
            self.file_transfer,
            self.stream,
        ]
        .into_iter()
        .chain(self.recent_devices)
        {
            set_enabled(handle, !busy);
        }
        self.enable_profile_fields(!busy);
        set_enabled(self.privacy, !busy);
        set_enabled(self.cancel, busy);
        ShowWindow(self.cancel, if busy { SW_SHOW } else { SW_HIDE });
    }

    unsafe fn enable_profile_fields(&self, enabled: bool) {
        for handle in [
            self.save_settings,
            self.advanced_profile,
            self.resolution,
            self.fps,
            self.bitrate,
            self.rate,
            self.mode,
            self.codec,
            self.audio,
            self.display,
            self.hdr,
            self.desktop_mouse,
            self.play_audio_on_host,
            self.vsync,
            self.share_clipboard,
        ]
        .into_iter()
        .chain(self.resolution_presets)
        .chain([self.more_resolutions])
        .chain(self.fps_presets)
        {
            set_enabled(handle, enabled);
        }
    }

    unsafe fn set_fonts(&self, fonts: &Fonts) {
        let groups: &[(HFONT, &[HWND])] = &[
            (fonts.title, &[self.title]),
            (fonts.hero, &[self.selected]),
            (fonts.section, &[self.settings_label, self.recent_devices_label]),
            (
                fonts.emphasis,
                &[
                    self.devices_label,
                    self.apps_title,
                    self.connection_heading,
                    self.hdr,
                    self.desktop_mouse,
                    self.play_audio_on_host,
                    self.vsync,
                    self.privacy,
                    self.share_clipboard,
                ],
            ),
            (fonts.small, &[self.status]),
            (
                fonts.body,
                &[
                    self.subtitle,
                    self.selected_detail,
                    self.connection_status,
                    self.add_name,
                    self.add_address,
                    self.app_search_label,
                    self.app_search,
                    self.name_label,
                    self.address_label,
                    self.resolution,
                    self.fps,
                    self.bitrate,
                    self.rate,
                    self.mode,
                    self.codec,
                    self.audio,
                    self.display,
                ],
            ),
            (fonts.body, &self.setting_labels),
        ];
        for &(font, handles) in groups {
            for &handle in handles {
                SendMessageW(handle, WM_SETFONT, font as usize, 0);
            }
        }
        SendMessageW(
            self.devices,
            LB_SETITEMHEIGHT,
            0,
            (58 * fonts.dpi / 96) as isize,
        );
        SendMessageW(
            self.apps,
            LB_SETITEMHEIGHT,
            0,
            (36 * fonts.dpi / 96) as isize,
        );
    }

    unsafe fn layout(
        &self,
        frame: Layout,
        page: Page,
        editing: bool,
        _presets: bool,
        recent_count: usize,
        connecting: bool,
    ) {
        let Layout {
            dpi,
            width,
            height,
            rail,
            main,
            body,
        } = frame;
        let show = |handle, visible: bool, x, y, w: i32, h: i32| {
            if !visible {
                ShowWindow(handle, SW_HIDE);
                return;
            }
            let bounds = Bounds::new(x, y, w.max(1), h.max(1)).rect(dpi);
            SetWindowPos(
                handle,
                null_mut(),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        };
        let show_in_capsule = |handle, visible: bool, cap: Bounds| {
            let ih = 20.min(cap.h.saturating_sub(6)).max(14);
            show(
                handle,
                visible,
                cap.x + 11,
                cap.y + (cap.h - ih) / 2,
                cap.w - 22,
                ih,
            );
        };

        let home = page == Page::Home;
        let connecting = home && connecting;
        let settings = page == Page::Settings;
        let add = page == Page::Add;

        set_text(
            self.title,
            if home {
                "连接"
            } else if settings {
                "画面与输入"
            } else if editing {
                "设备信息"
            } else {
                "添加设备"
            },
        );
        set_text(
            self.subtitle,
            if home {
                "允许其他设备连接这台电脑，或选择远端电脑进入桌面与传输文件"
            } else if settings {
                "点选分辨率档位、滑动编码分段或点亮功能磁贴，定制你的串流工作台"
            } else {
                "输入对方电脑地址，或直接粘贴对方发来的 PiuLink 连接码"
            },
        );

        // Left Navigation Rail: 连接 | 画面与输入 | 我的设备 | 查找局域网设备 | 应用设置
        show(self.home, true, 16, 78, rail - 32, 39);
        show(self.settings, true, 16, 121, rail - 32, 39);
        show(self.devices_label, true, 24, 186, rail - 98, 26);
        show(self.load, true, rail - 72, 186, 56, 26);
        show(
            self.devices,
            self.has_devices(),
            16,
            220,
            rail - 32,
            (height - 336).max(60),
        );
        show(self.discover, true, 16, height - 104, rail - 32, 37);
        show(self.compatibility, true, 16, height - 58, rail - 32, 38);

        // Top Page Header
        let show_history = home || (add && !editing);
        let show_add = home;
        let header_right_reserve = if home {
            280
        } else if settings || show_history {
            156
        } else {
            24
        };
        show(self.title, true, main, 20, (body - header_right_reserve).max(120), 36);
        show(self.subtitle, true, main, 56, (body - header_right_reserve).max(160), 22);
        show(
            self.connection_history,
            show_history,
            if home { width - 282 } else { width - 148 },
            26,
            112,
            38,
        );
        show(self.add, show_add, width - 162, 26, 134, 38);
        show(self.save_settings, settings, width - 154, 26, 126, 38);

        // Footer Status Bar
        let cancel_active =
            windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.cancel) != 0;
        show(
            self.status,
            !connecting,
            main + 4,
            height - 42,
            if cancel_active { body - 108 } else { body - 16 },
            24,
        );
        if connecting {
            let Bounds { x, y, w, h } = frame.connection_cancel();
            show(self.cancel, true, x, y, w, h);
        } else {
            show(self.cancel, cancel_active, width - 116, height - 46, 88, 34);
        }

        // ====================================================================
        // Page::Home — Asymmetric 2-Card Bento Pairing Deck + Remote Apps
        // ====================================================================
        let left_bento = frame.home_left_bento();
        let lb_inner = left_bento.w - 28;
        let copy_w = (lb_inner * 45 / 100).max(82);
        let qr_w = (lb_inner * 26 / 100).max(48);
        let host_w = (lb_inner - copy_w - qr_w - 12).max(48);
        let lb_btn_y = left_bento.y + left_bento.h - 50;
        show(
            self.copy_local_invite,
            home,
            left_bento.x + 14,
            lb_btn_y,
            copy_w,
            36,
        );
        show(
            self.show_local_qr,
            home,
            left_bento.x + 14 + copy_w + 6,
            lb_btn_y,
            qr_w,
            36,
        );
        show(
            self.host,
            home,
            left_bento.x + 14 + copy_w + 6 + qr_w + 6,
            lb_btn_y,
            host_w,
            36,
        );

        let right_bento = frame.home_right_bento();
        let art_reserve = if right_bento.w >= 360 { 104 } else { 24 };
        show(
            self.selected,
            home,
            right_bento.x + 20,
            right_bento.y + 38,
            (right_bento.w - 20 - art_reserve).max(120),
            34,
        );
        show(
            self.selected_detail,
            home && !connecting,
            right_bento.x + 20,
            right_bento.y + 74,
            (right_bento.w - 20 - art_reserve).max(120),
            20,
        );
        show(
            self.connection_heading,
            connecting,
            right_bento.x + 20,
            right_bento.y + 76,
            (right_bento.w - 40).max(120),
            22,
        );
        show(
            self.connection_status,
            connecting,
            right_bento.x + 20,
            right_bento.y + 100,
            (right_bento.w - 40).max(120),
            22,
        );

        let has_dev = self.has_devices();
        let rb_cta_y = right_bento.y + 104;
        let rb_avail = right_bento.w - 36;
        let stream_w = (rb_avail * 40 / 100).clamp(96, 134);
        let ft_w = (rb_avail * 31 / 100).clamp(76, 102);
        let ssh_w = (rb_avail - stream_w - ft_w - 16).clamp(64, 96);
        show(
            self.stream,
            home && !connecting,
            right_bento.x + 20,
            rb_cta_y,
            if has_dev { stream_w } else { 138 },
            38,
        );
        show(
            self.file_transfer,
            home && !connecting && has_dev,
            right_bento.x + 20 + stream_w + 8,
            rb_cta_y,
            ft_w,
            38,
        );
        show(
            self.device_ssh,
            home && !connecting && has_dev,
            right_bento.x + 20 + stream_w + 8 + ft_w + 8,
            rb_cta_y,
            ssh_w,
            38,
        );

        // Quick remote-device utility chips tucked neatly at bottom of Right Bento Card
        let chip_y = right_bento.y + 152;
        let wide_rb = right_bento.w >= 400;
        set_text(self.edit_device, if wide_rb { "设备信息" } else { "信息" });
        set_text(self.device_routes, if wide_rb { "连接线路" } else { "线路" });
        set_text(self.quit_remote, if wide_rb { "结束应用" } else { "结束" });
        let chips: &[(HWND, i32)] = if wide_rb {
            &[
                (self.wake, 54),
                (self.edit_device, 76),
                (self.device_routes, 76),
                (self.quit_remote, 78),
            ]
        } else {
            &[
                (self.wake, 44),
                (self.edit_device, 50),
                (self.device_routes, 50),
                (self.quit_remote, 54),
            ]
        };
        let mut chip_x = right_bento.x + 20;
        for &(handle, cw) in chips {
            show(handle, home && !connecting && has_dev, chip_x, chip_y, cw, 28);
            chip_x += cw + 6;
        }

        // Inline Recent Devices Strip
        show(
            self.recent_devices_label,
            home && recent_count != 0,
            main + 4,
            298,
            68,
            26,
        );
        let rec_area_x = main + 76;
        let rec_area_w = (body - 76).max(150);
        let recent_width = (rec_area_w - 2 * 8) / RECENT_DEVICE_COUNT as i32;
        for (i, button) in self.recent_devices.iter().copied().enumerate() {
            show(
                button,
                home && i < recent_count,
                rec_area_x + i as i32 * (recent_width + 8),
                295,
                recent_width,
                32,
            );
        }

        // Remote Applications Stage
        let apps_y = history::home_apps_y(recent_count != 0);
        let toolbar_y = apps_y + 12;
        let compact = body < 568;
        let filter_x = main + if compact { 14 } else { 92 };
        let search_x = filter_x + 164;
        let search_cap = frame.app_search_capsule(apps_y);
        let show_search = home && search_cap.is_some();
        show(
            self.apps_title,
            home && !compact,
            main + 18,
            toolbar_y,
            72,
            32,
        );
        show(self.apps_all, home, filter_x, toolbar_y, 48, 32);
        show(self.apps_recent, home, filter_x + 53, toolbar_y, 48, 32);
        show(self.apps_favorites, home, filter_x + 106, toolbar_y, 48, 32);
        show(
            self.app_search_label,
            show_search,
            search_x,
            toolbar_y + 4,
            34,
            24,
        );
        if let Some(cap) = search_cap {
            show_in_capsule(self.app_search, show_search, cap);
        } else {
            show(self.app_search, false, 0, 0, 1, 1);
        }
        show(self.app_favorite, home, width - 268, toolbar_y, 74, 32);
        show(self.load_apps, home, width - 188, toolbar_y, 68, 32);
        show(self.start_app, home, width - 114, toolbar_y, 68, 32);
        show(
            self.apps,
            home && SendMessageW(self.apps, LB_GETCOUNT, 0, 0) > 0,
            main + 14,
            apps_y + 52,
            body - 28,
            (height - apps_y - 114).max(40),
        );

        // ====================================================================
        // Page::Settings — Creative Bento Studio Layout
        // ====================================================================
        let left_s = frame.settings_left_studio();
        let right_s = frame.settings_right_studio();
        let mid_s = frame.settings_middle_studio();

        // Left Studio Card: Resolution & High-FPS Presets + Custom Capsules
        show(self.settings_label, settings, left_s.x + 18, left_s.y + 10, left_s.w - 36, 20);
        show(self.setting_labels[0], settings, left_s.x + 18, left_s.y + 39, 54, 22);
        let res_cap = frame.settings_resolution_capsule();
        show_in_capsule(self.resolution, settings, res_cap);

        let res_count = (self.resolution_presets.len() + 1) as i32;
        let res_preset_w = (res_cap.w - (res_count - 1) * 4) / res_count;
        for (i, &h) in self.resolution_presets.iter().enumerate() {
            show(
                h,
                settings,
                res_cap.x + i as i32 * (res_preset_w + 4),
                left_s.y + 72,
                res_preset_w,
                26,
            );
        }
        show(
            self.more_resolutions,
            settings,
            res_cap.x + self.resolution_presets.len() as i32 * (res_preset_w + 4),
            left_s.y + 72,
            res_preset_w,
            26,
        );

        show(self.setting_labels[1], settings, left_s.x + 18, left_s.y + 113, 54, 22);
        let fps_cap = frame.settings_fps_capsule();
        show_in_capsule(self.fps, settings, fps_cap);
        let fps_base_x = fps_cap.x + fps_cap.w + 8;
        let fps_avail_w = (left_s.x + left_s.w - 18 - fps_base_x).max(116);
        let fps_count = self.fps_presets.len() as i32;
        let fps_preset_w = (fps_avail_w - (fps_count - 1) * 3) / fps_count;
        for (i, &h) in self.fps_presets.iter().enumerate() {
            show(
                h,
                settings,
                fps_base_x + i as i32 * (fps_preset_w + 3),
                left_s.y + 111,
                fps_preset_w,
                26,
            );
        }

        // Right Studio Card: Segmented Codec + Segmented Bitrate Mode + Bitrate Capsule
        let seg_x = right_s.x + 92;
        let seg_w = (right_s.w - 110).max(120);
        show(self.setting_labels[5], settings, right_s.x + 18, right_s.y + 38, 70, 22);
        show(self.codec, settings, seg_x, right_s.y + 33, seg_w, 180);

        show(self.setting_labels[3], settings, right_s.x + 18, right_s.y + 79, 70, 22);
        show(self.rate, settings, seg_x, right_s.y + 74, seg_w, 180);

        show(self.setting_labels[2], settings, right_s.x + 18, right_s.y + 121, 72, 22);
        show_in_capsule(self.bitrate, settings, frame.settings_bitrate_capsule());

        // Middle Studio Card: Window Mode (Segmented) + Surround Audio (Segmented) + Display & Tools
        let half_m = (mid_s.w - 48) / 2;
        let m_left_x = mid_s.x + 18;
        let m_right_x = m_left_x + half_m + 12;
        show(self.setting_labels[4], settings, m_left_x, mid_s.y + 15, 68, 22);
        show(self.mode, settings, m_left_x + 74, mid_s.y + 10, (half_m - 78).max(110), 160);

        show(self.setting_labels[6], settings, m_right_x, mid_s.y + 15, 48, 22);
        show(self.audio, settings, m_right_x + 54, mid_s.y + 10, (half_m - 54).max(110), 160);

        show(self.setting_labels[7], settings, m_left_x, mid_s.y + 60, 56, 22);
        let disp_w = (half_m - 60 - 82).max(86);
        show(self.display, settings, m_left_x + 58, mid_s.y + 55, disp_w, 180);
        show(self.load_displays, settings, m_left_x + 58 + disp_w + 6, mid_s.y + 55, 74, 34);

        let adv_w = (half_m * 54 / 100).clamp(96, 132);
        let key_w = (half_m - adv_w - 8).clamp(76, 108);
        show(self.key_mappings, settings, m_right_x, mid_s.y + 55, key_w, 34);
        show(self.advanced_profile, settings, m_right_x + key_w + 8, mid_s.y + 55, adv_w, 34);

        // Bottom 3×2 Illuminated Control-Center Bento Feature Grid
        let bento_top = 366;
        let avail_bento_h = (height - 60 - bento_top).max(96);
        let tile_gap = 10;
        let tile_h = ((avail_bento_h - tile_gap) / 2).clamp(44, 62);
        let tile_w = (body - tile_gap * 2) / 3;
        let tiles = [
            self.hdr,
            self.vsync,
            self.privacy,
            self.play_audio_on_host,
            self.desktop_mouse,
            self.share_clipboard,
        ];
        for (idx, handle) in tiles.into_iter().enumerate() {
            let col = (idx % 3) as i32;
            let row = (idx / 3) as i32;
            show(
                handle,
                settings,
                main + col * (tile_w + tile_gap),
                bento_top + row * (tile_h + tile_gap),
                tile_w,
                tile_h,
            );
        }

        // ====================================================================
        // Page::Add — Device Pairing / Edit Card
        // ====================================================================
        show(self.name_label, add, main + 24, 138, body - 48, 24);
        show_in_capsule(self.add_name, add, frame.add_name_capsule());
        show(self.address_label, add, main + 24, 226, body - 48, 24);
        show_in_capsule(self.add_address, add, frame.add_address_capsule());
        show(self.save, add, main + 24, 320, 128, 38);
        show(self.import_qr, add && !editing, main + 162, 320, 152, 38);
        show(self.remove, add && editing, width - 156, 320, 102, 38);
    }

    unsafe fn has_devices(&self) -> bool {
        SendMessageW(self.devices, LB_GETCOUNT, 0, 0) > 0
    }

    unsafe fn redraw_presets(&self) {
        for &handle in self
            .resolution_presets
            .iter()
            .chain([&self.more_resolutions])
            .chain(&self.fps_presets)
        {
            InvalidateRect(handle, null(), 0);
        }
    }
}

fn preset_index(id: u16) -> Option<(bool, usize)> {
    if let Some(index) = id
        .checked_sub(RESOLUTION_PRESET)
        .filter(|&offset| (offset as usize) < RESOLUTION_PRESETS.len())
    {
        return Some((true, index as usize));
    }
    if let Some(index) = id
        .checked_sub(FPS_PRESET)
        .filter(|&offset| offset < 4 && (offset as usize) < FPS_PRESETS.len())
    {
        return Some((false, index as usize));
    }
    if let Some(index) = id
        .checked_sub(FPS_PRESET_EXT)
        .map(|offset| 4 + offset as usize)
        .filter(|&index| index < FPS_PRESETS.len())
    {
        return Some((false, index));
    }
    None
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe fn control(parent: HWND, class: &str, style_flags: u32, id: u16, label: &str) -> HWND {
    let handle = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(label).as_ptr(),
        WS_CHILD | WS_VISIBLE | style_flags,
        0,
        0,
        1,
        1,
        parent,
        id as usize as *mut c_void,
        GetModuleHandleW(null()),
        null(),
    );
    SendMessageW(
        handle,
        WM_SETFONT,
        GetStockObject(DEFAULT_GUI_FONT as i32) as usize,
        0,
    );
    style::controls::subclass_any_control(handle);
    handle
}

unsafe fn get_text(handle: HWND) -> String {
    let mut text = vec![0; GetWindowTextLengthW(handle).clamp(0, 8192) as usize + 1];
    let size = GetWindowTextW(handle, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&text[..size])
}

unsafe fn set_text(handle: HWND, label: &str) {
    SetWindowTextW(handle, wide(label).as_ptr());
}

unsafe fn set_enabled(handle: HWND, enabled: bool) {
    windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(handle, i32::from(enabled));
}

unsafe fn append(handle: HWND, message: u32, text: &str) {
    SendMessageW(handle, message, 0, wide(text).as_ptr() as LPARAM);
}

unsafe fn reset(handle: HWND, message: u32) {
    SendMessageW(handle, message, 0, 0);
}

unsafe fn selected(handle: HWND, message: u32) -> Option<usize> {
    usize::try_from(SendMessageW(handle, message, 0, 0)).ok()
}

unsafe fn choose(handle: HWND, index: usize) {
    SendMessageW(handle, CB_SETCURSEL, index, 0);
}

unsafe fn check(handle: HWND, enabled: bool) {
    SendMessageW(handle, BM_SETCHECK, usize::from(enabled), 0);
}

unsafe fn checked(handle: HWND) -> bool {
    SendMessageW(handle, BM_GETCHECK, 0, 0) == 1
}

unsafe fn combo_value(handle: HWND, options: &[&str]) -> String {
    selected(handle, CB_GETCURSEL)
        .and_then(|index| options.get(index))
        .unwrap_or(&options[0])
        .to_string()
}

fn choice(value: &str, options: &[&str]) -> usize {
    options.iter().position(|item| *item == value).unwrap_or(0)
}

unsafe fn confirm(window: HWND, message: &str) -> bool {
    confirm_connection(window, "确认操作", message, "确定")
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn dual_zone_home_and_bento_settings_pages_show_expected_controls_without_overlap() {
        unsafe {
            let root = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("BentoLayoutTest").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                1140,
                780,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!root.is_null());
            let mut win = Window::new(
                root,
                std::env::current_exe().unwrap(),
                Rc::new(RefCell::new(Brushes::new(style::Colors::load(true)))),
                Appearance::load(),
            );
            win.layout();

            let is_vis = |h: HWND| GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE != 0;
            // Home page shows BOTH Be-Connected ("这台电脑") and Connect-to-Others ("连接其他设备")
            assert_eq!(get_text(win.controls.home), "连接");
            assert_eq!(get_text(win.controls.settings), "画面与输入");
            assert_eq!(get_text(win.controls.compatibility), "应用设置");
            assert!(is_vis(win.controls.copy_local_invite));
            assert!(is_vis(win.controls.show_local_qr));
            assert!(is_vis(win.controls.host));
            assert!(is_vis(win.controls.stream));
            assert!(is_vis(win.controls.add));
            assert!(is_vis(win.controls.connection_history));

            // Settings page hides "+ 添加设备" & "连接历史", shows top-right "保存设置" and all 6 Bento tiles
            win.show_page(Page::Settings, null_mut());
            assert!(!is_vis(win.controls.add));
            assert!(!is_vis(win.controls.connection_history));
            assert!(is_vis(win.controls.save_settings));
            for tile in [
                win.controls.hdr,
                win.controls.vsync,
                win.controls.privacy,
                win.controls.play_audio_on_host,
                win.controls.desktop_mouse,
                win.controls.share_clipboard,
            ] {
                assert!(is_vis(tile));
            }

            // A modal dialog can receive a worker notification while its parent command owns the model.
            win.local_host_polling = true;
            win.sender.send(WorkerMessage::LocalHostState(settings::LocalHostPoll::Offline(
                LocalHostSummary::default(),
            ))).unwrap();
            let data = WindowData { brushes: win.brushes.clone(), model: RefCell::new(win) };
            SetWindowLongPtrW(root, GWLP_USERDATA, (&data as *const WindowData) as isize);
            {
                let borrowed = data.model.borrow_mut();
                complete_worker(root, &data.model);
                assert!(borrowed.local_host_polling);
            }
            window_proc(root, WM_COMMAND, 0, 1);
            let mut wake = MSG::default();
            assert_ne!(PeekMessageW(&mut wake, root, COMPLETE, COMPLETE, PM_REMOVE), 0);
            window_proc(root, wake.message, wake.wParam, wake.lParam);
            assert!(!data.model.borrow().local_host_polling);
            SetWindowLongPtrW(root, GWLP_USERDATA, 0);
            DestroyWindow(root);
        }
    }
}
