use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use dioxus::desktop::tao::platform::windows::WindowExtWindows;
use dioxus::desktop::tao::window::{Icon as TaoIcon, Theme};
use dioxus::desktop::{window, Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use tokio::sync::mpsc as tokio_mpsc;
use zeroize::{Zeroize, Zeroizing};
use uuid::Uuid;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_VendorMicrosoft,
    GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOWNORMAL,
};

use crate::commands::{
    Action, Answer, Application, Backend, Device, Display, Prompt, Reply, StreamSettings,
};
use crate::devices::routes::{self, HistoryEntry, RouteInfo, RouteKind};
use crate::matte_icons::{Icon, IconKind, PiuLinkMark};
use crate::matte_theme::PIULINK_THEME_CSS;
use crate::native_files::{FileReceiver, FileSession};
use crate::settings::{self, AuthorizedDeviceSummary, LocalHostPoll, LocalHostSummary, UpdateRelease};
use crate::ssh::{self, HostKeyPin, Profile as SshProfile, Session as SshSession, Store as SshStore};
use crate::stream::ReconfigureControl;
use crate::window::{files, qr_import, wide};

const EMBEDDED_ICO: &[u8] = include_bytes!("../../../../assets/brand/exports/windows/piulink-host.ico");

const URL_GITHUB_REPO: &str = "https://github.com/ATIpiu/PiuLink-Community";
const URL_QQ_GROUP: &str = "https://blog.atipiu.org/community/";
const URL_GITHUB_ISSUES: &str = "https://github.com/ATIpiu/PiuLink-Community/issues/new/choose";
const URL_BLOG: &str = "https://blog.atipiu.org/";
const URL_BILIBILI: &str = "https://space.bilibili.com/113593166";
const URL_XHS: &str = "https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac";
const URL_DOUYIN: &str = "https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr";

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppFilter {
    All,
    Recent,
    Favorites,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsScope {
    Client,
    Host,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostSettingsTab {
    Security,
    DisplayRuntime,
    Network,
    FilesService,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Stream,
    Appearance,
    Diagnostics,
    Updates,
    Community,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NewConnTab {
    Invite,
    Manual,
}

#[derive(Clone, PartialEq, Eq)]
enum ModalKind {
    None,
    NewConnection,
    Discovered,
    HistoryRoutes { profile_filter: Option<Uuid>, retry_reason: Option<String> },
    DeviceRoutes,
    EditDevice,
    UnlockCredential,
    AuthPrompt,
    Apps,
    Displays,
    Ssh,
    Transfer,
    Settings,
    About,
    RemoveDeviceConfirm,
    HostInviteQr,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferStatus {
    Sending,
    Done,
    Failed,
}

#[derive(Clone)]
struct TransferItem {
    id: u64,
    name: String,
    detail: String,
    progress: f64,
    status: TransferStatus,
}

struct PendingPrompt {
    prompt: Prompt,
    reply: Option<std_mpsc::Sender<Answer>>,
    password_input: Zeroizing<String>,
}

impl Drop for PendingPrompt {
    fn drop(&mut self) {
        self.password_input.zeroize();
        if let Some(tx) = self.reply.take() {
            let _ = tx.send(Answer {
                id: self.prompt.id,
                decision: "cancel",
                password: None,
                sequence: None,
                text: None,
                applied: false,
            });
        }
    }
}

struct ActiveFileReceiver {
    listener: FileReceiver,
    _route: Option<crate::invite::Route>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostUpdateKind {
    General,
    Password,
    Public,
    Port,
}

enum UiEvent {
    OpenHostAccess,
    DevicesLoaded(Result<Vec<Device>, String>),
    Prompt(u64, Prompt, std_mpsc::Sender<Answer>),
    Status(u64, String),
    Activity(Device),
    StreamFinished {
        serial: u64,
        result: Result<Reply, String>,
    },
    ActionFinished(u64, Result<Reply, String>),
    QrImported(Result<qr_import::Import, &'static str>),
    LocalHost {
        gen: u64,
        poll: LocalHostPoll,
    },
    LocalInviteUpdated {
        result: Result<LocalHostSummary, String>,
        notice: &'static str,
    },
    AuthorizedDevicesLoaded {
        result: Result<Vec<AuthorizedDeviceSummary>, String>,
        notice: Option<&'static str>,
    },
    HostLanguagesLoaded {
        result: Result<settings::HostLanguagesState, String>,
        notice: Option<&'static str>,
    },
    LocalHostSettingsUpdated {
        kind: HostUpdateKind,
        result: Result<LocalHostSummary, String>,
        notice: &'static str,
        clear_passwords: bool,
    },
    FileStatus(Arc<AtomicBool>, String),
    FileProgress {
        id: u64,
        progress: f64,
        detail: String,
        status: TransferStatus,
    },
    ReceiverStarted {
        request: Arc<AtomicBool>,
        device_name: String,
        receiver: ActiveFileReceiver,
    },
    ReceiverError(Arc<AtomicBool>, String),
    SshOutput(u64, String),
    SshStatus {
        session: u64,
        connected: bool,
        message: String,
        trust_required: Option<(SshProfile, HostKeyPin)>,
    },
    SshPublicKey(Result<String, String>),
    LogsLoaded(Result<String, String>),
    DiagnosticsPreviewReady(String, Result<String, String>),
    DiagnosticsUploaded(Result<String, String>),
    SkillExported(Result<Option<String>, String>),
    TransferFilesPicked {
        target: String,
        paths: Result<Vec<PathBuf>, String>,
    },
    UpdateChecked(Result<Option<UpdateRelease>, String>),
    UpdatePrepared(Result<(String, settings::PreparedUpdate), String>),
    UpdateOpened(Result<(), String>),
    HostCodecModesLoaded {
        device_key: String,
        codec_modes: Option<u32>,
        gamepad_modes: Vec<&'static str>,
    },
}

#[derive(Clone)]
struct SshInputChannel(tokio_mpsc::UnboundedSender<Vec<u8>>);

struct MatteUiState {
    exe_path: PathBuf,
    devices: Vec<Device>,
    selected_id: String,
    discovered: Vec<Device>,
    apps: Vec<Application>,
    app_host_id: Option<String>,
    app_filter: AppFilter,
    app_search: String,
    apps_loading: bool,
    displays: Vec<Display>,
    displays_loading: bool,
    history_entries: Vec<HistoryEntry>,
    device_routes: Vec<RouteInfo>,
    device_routes_fixed: bool,
    route_add_addr: String,
    route_add_label: String,
    route_rename_id: Option<Uuid>,

    // Connection & Stream
    busy: bool,
    connect_serial: u64,
    connecting: bool,
    progress: f64,
    connection_text: String,
    error: String,
    active_cancel: Option<Arc<AtomicBool>>,
    active_reconfigure: Option<Arc<ReconfigureControl>>,
    pending_prompt: Option<PendingPrompt>,

    // Add / Edit inputs
    new_conn_tab: NewConnTab,
    new_invite_input: String,
    new_device_id: String,
    new_device_password: String,
    new_server_url: String,
    home_fixed_pwd: String,
    home_show_temp_pwd: bool,
    home_remote_id: String,
    home_remote_pwd: String,
    home_remote_err: String,
    new_manual_port: String,
    new_advanced_open: bool,
    new_name_input: String,
    new_addr_input: String,
    new_addr_error: String,
    invite_copied: bool,
    edit_name_input: String,
    edit_addr_input: String,
    edit_unlock_input: String,
    edit_error: String,

    // Modal & Menu
    modal: ModalKind,
    menu_open: bool,
    menu_pos: (f64, f64),

    // Local Host
    local_host: LocalHostSummary,
    local_host_gen: u64,
    local_host_gen_atomic: Arc<AtomicU64>,
    local_host_busy: bool,
    local_host_error: String,
    public_toggle_rev: u64,
    host_new_pwd_input: String,
    host_pwd_error: String,
    host_port_custom_enabled: bool,
    host_port_toggle_rev: u64,
    host_port_input: String,
    host_port_dirty: bool,
    host_port_error: String,
    host_action_pwd_input: String,
    auth_devices: Vec<AuthorizedDeviceSummary>,
    auth_devices_loading: bool,
    auth_devices_error: String,

    // File Transfer & Receiver
    transfers: Vec<TransferItem>,
    transfer_serial: u64,
    file_picker_busy: bool,
    qr_import_busy: bool,
    receiver: Option<ActiveFileReceiver>,
    receiver_request: Option<Arc<AtomicBool>>,
    receiver_port: Option<u16>,
    receiver_device: String,

    // SSH
    ssh_device: String,
    ssh_serial: u64,
    ssh_host: String,
    ssh_port: String,
    ssh_user: String,
    ssh_connected: bool,
    ssh_connecting: bool,
    ssh_status: String,
    ssh_lines: Vec<String>,
    ssh_cmd: String,
    ssh_pending_trust: Option<(SshProfile, HostKeyPin)>,
    ssh_input_tx: Option<SshInputChannel>,
    ssh_cancel: Option<Arc<AtomicBool>>,

    // Settings
    settings_scope: SettingsScope,
    settings_tab: SettingsTab,
    host_tab: HostSettingsTab,
    host_languages: settings::HostLanguagesState,
    host_audio_exclude_input: String,
    draft_settings: StreamSettings,
    draft_display: Option<String>,
    privacy_target: Option<String>,
    host_codec_modes: std::collections::HashMap<String, u32>,
    host_gamepad_modes: std::collections::HashMap<String, Vec<&'static str>>,
    custom_port_enabled: bool,
    custom_port_input: String,
    custom_port_error: String,
    matte_theme: settings::MatteTheme,
    transparent: bool,
    reduced_motion: bool,
    logs_text: String,
    logs_loading: bool,
    diag_desc: String,
    diag_busy: bool,
    diag_result: String,
    diag_confirm_open: bool,
    diag_preview: String,
    skill_export_busy: bool,
    update_busy: bool,
    update_status: String,
    update_release: Option<UpdateRelease>,
    prepared_update: Option<settings::PreparedUpdate>,

    // Toast
    toast: String,
    toast_visible: bool,
    toast_serial: u64,

    // Event bus
    tx: tokio_mpsc::UnboundedSender<UiEvent>,
}

impl MatteUiState {
    fn new(exe_path: PathBuf, tx: tokio_mpsc::UnboundedSender<UiEvent>, open_host_on_start: bool) -> Self {
        let installed = settings::local_host_installed(&exe_path);
        Self {
            exe_path,
            devices: Vec::new(),
            selected_id: String::new(),
            discovered: Vec::new(),
            apps: Vec::new(),
            app_host_id: None,
            app_filter: AppFilter::All,
            app_search: String::new(),
            apps_loading: false,
            displays: Vec::new(),
            displays_loading: false,
            history_entries: Vec::new(),
            device_routes: Vec::new(),
            device_routes_fixed: false,
            route_add_addr: String::new(),
            route_add_label: String::new(),
            route_rename_id: None,
            busy: false,
            connect_serial: 0,
            connecting: false,
            progress: 0.0,
            connection_text: String::new(),
            error: String::new(),
            active_cancel: None,
            active_reconfigure: None,
            pending_prompt: None,
            new_conn_tab: NewConnTab::Invite,
            new_invite_input: String::new(),
            new_device_id: String::new(),
            new_device_password: String::new(),
            new_server_url: load_personal_server_url(),
            home_fixed_pwd: String::new(),
            home_show_temp_pwd: false,
            home_remote_id: String::new(),
            home_remote_pwd: String::new(),
            home_remote_err: String::new(),
            new_manual_port: String::new(),
            new_advanced_open: false,
            new_name_input: String::new(),
            new_addr_input: String::new(),
            new_addr_error: String::new(),
            invite_copied: false,
            edit_name_input: String::new(),
            edit_addr_input: String::new(),
            edit_unlock_input: String::new(),
            edit_error: String::new(),
            modal: if open_host_on_start {
                ModalKind::Settings
            } else {
                ModalKind::None
            },
            menu_open: false,
            menu_pos: (560.0, 184.0),
            local_host: LocalHostSummary {
                installed,
                host_port: crate::devices::DEFAULT_PORT,
                ..LocalHostSummary::default()
            },
            local_host_gen: 0,
            local_host_gen_atomic: Arc::new(AtomicU64::new(0)),
            local_host_busy: false,
            local_host_error: String::new(),
            public_toggle_rev: 0,
            host_new_pwd_input: String::new(),
            host_pwd_error: String::new(),
            host_port_custom_enabled: false,
            host_port_toggle_rev: 0,
            host_port_input: crate::devices::DEFAULT_PORT.to_string(),
            host_port_dirty: false,
            host_port_error: String::new(),
            host_action_pwd_input: String::new(),
            auth_devices: Vec::new(),
            auth_devices_loading: false,
            auth_devices_error: String::new(),
            transfers: Vec::new(),
            transfer_serial: 0,
            file_picker_busy: false,
            qr_import_busy: false,
            receiver: None,
            receiver_request: None,
            receiver_port: None,
            receiver_device: String::new(),
            ssh_device: String::new(),
            ssh_serial: 0,
            ssh_host: String::new(),
            ssh_port: "22".to_string(),
            ssh_user: String::new(),
            ssh_connected: false,
            ssh_connecting: false,
            ssh_status: String::new(),
            ssh_lines: vec![
                "PiuLink SSH · 真实设备密钥会话".to_string(),
                "请确认地址、端口与用户名，点击「连接终端」建立加密会话。".to_string(),
            ],
            ssh_cmd: String::new(),
            ssh_pending_trust: None,
            ssh_input_tx: None,
            ssh_cancel: None,
            settings_scope: if open_host_on_start {
                SettingsScope::Host
            } else {
                SettingsScope::Client
            },
            settings_tab: SettingsTab::Stream,
            host_tab: HostSettingsTab::Security,
            host_languages: settings::HostLanguagesState::default(),
            host_audio_exclude_input: load_audio_exclude_processes(),
            draft_settings: crate::devices::load_default_stream_settings(),
            draft_display: None,
            privacy_target: None,
            host_codec_modes: std::collections::HashMap::new(),
            host_gamepad_modes: std::collections::HashMap::new(),
            custom_port_enabled: crate::devices::custom_port().is_some(),
            custom_port_input: crate::devices::configured_default_port().to_string(),
            custom_port_error: String::new(),
            matte_theme: settings::load_matte_theme(),
            transparent: true,
            reduced_motion: false,
            logs_text: String::new(),
            logs_loading: false,
            diag_desc: String::new(),
            diag_busy: false,
            diag_result: String::new(),
            diag_confirm_open: false,
            diag_preview: String::new(),
            skill_export_busy: false,
            update_busy: false,
            update_status: String::new(),
            update_release: None,
            prepared_update: None,
            toast: String::new(),
            toast_visible: false,
            toast_serial: 0,
            tx,
        }
    }

    fn selected_device(&self) -> Option<&Device> {
        self.devices
            .iter()
            .find(|d| d.target() == self.selected_id)
            .or_else(|| self.devices.first())
    }

    fn sync_draft_from_selected(&mut self) {
        if let Some(d) = self.selected_device().cloned() {
            self.draft_settings = d
                .stream_settings
                .unwrap_or_else(crate::devices::load_default_stream_settings);
            self.draft_display = d.display_id;
        } else {
            self.draft_settings = crate::devices::load_default_stream_settings();
            self.draft_display = None;
        }
    }

    fn pending_for_current_work(&self, serial: u64, prompt: Prompt, tx: std_mpsc::Sender<Answer>) -> Option<PendingPrompt> {
        let mut pending = PendingPrompt { prompt, reply: Some(tx), password_input: Zeroizing::default() };
        if self.busy && serial == self.connect_serial {
            return Some(pending);
        }
        pending.prompt.text.zeroize();
        None
    }

    fn disconnect_ssh(&mut self) {
        self.ssh_serial = self.ssh_serial.wrapping_add(1);
        if let Some(cancel) = self.ssh_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.ssh_input_tx = None;
        self.ssh_pending_trust = None;
        self.ssh_connected = false;
        self.ssh_connecting = false;
    }

    fn open_ssh_device(&mut self, target: &str) -> bool {
        self.modal = ModalKind::Ssh;
        if self.ssh_device == target {
            return false;
        }
        self.disconnect_ssh();
        self.ssh_device = target.to_owned();
        self.ssh_lines.clear();
        self.ssh_status.clear();
        self.ssh_cmd.clear();
        true
    }

    fn stop_receiver(&mut self) {
        if let Some(request) = self.receiver_request.take() {
            request.store(true, Ordering::Release);
        }
        self.receiver = None;
        self.receiver_port = None;
        self.receiver_device.clear();
    }

    fn begin_receiver(&mut self, device_name: &str) -> Arc<AtomicBool> {
        self.stop_receiver();
        let request = Arc::new(AtomicBool::new(false));
        self.receiver_request = Some(Arc::clone(&request));
        self.receiver_device = device_name.to_owned();
        request
    }

    fn is_current_receiver(&self, request: &Arc<AtomicBool>) -> bool {
        self.receiver_request.as_ref().is_some_and(|current| Arc::ptr_eq(current, request))
    }

    fn cancel_active_work(&mut self) {
        self.connect_serial = self.connect_serial.wrapping_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.pending_prompt = None;
        self.connecting = false;
        self.busy = false;
        self.progress = 0.0;
        self.connection_text.clear();
        self.apps_loading = false;
        self.displays_loading = false;
    }
}

struct InstanceMutex(windows_sys::Win32::Foundation::HANDLE);

impl Drop for InstanceMutex {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

unsafe extern "system" fn activation_proc(
    hwnd: HWND, message: u32, wparam: usize, lparam: isize, id: usize, data: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;
    let sender = data as *mut tokio_mpsc::UnboundedSender<UiEvent>;
    if message == crate::window::ACTIVATE {
        if wparam == 1 { let _ = (*sender).send(UiEvent::OpenHostAccess); }
        return 0;
    }
    if message == WM_NCDESTROY {
        windows_sys::Win32::UI::WindowsAndMessaging::RemovePropW(hwnd, WINDOW_MARKER);
        RemoveWindowSubclass(hwnd, Some(activation_proc), id);
        drop(Box::from_raw(sender));
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

const WINDOW_MARKER: windows_sys::core::PCWSTR = windows_sys::w!("PiuLink.NativeController.Window");

unsafe extern "system" fn find_controller(hwnd: HWND, result: isize) -> i32 {
    if !windows_sys::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, WINDOW_MARKER).is_null() {
        *(result as *mut HWND) = hwnd;
        return 0;
    }
    1
}

fn install_activation_handler(hwnd: HWND, tx: tokio_mpsc::UnboundedSender<UiEvent>) {
    let sender = Box::into_raw(Box::new(tx));
    unsafe {
        if windows_sys::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(activation_proc), 1, sender as usize) == 0 {
            drop(Box::from_raw(sender));
        } else {
            windows_sys::Win32::UI::WindowsAndMessaging::SetPropW(hwnd, WINDOW_MARKER, 1usize as _);
        }
    }
}

#[cfg(test)]
mod activation_tests {
    use super::*;

    #[test]
    fn opening_another_ssh_device_retires_the_prior_terminal() {
        let (event_tx, _) = tokio_mpsc::unbounded_channel();
        let mut state = MatteUiState::new(PathBuf::new(), event_tx, false);
        assert!(state.open_ssh_device("device-A"));
        let (stdin, mut input) = tokio_mpsc::unbounded_channel();
        let cancel = Arc::new(AtomicBool::new(false));
        state.ssh_cancel = Some(cancel.clone());
        state.ssh_input_tx = Some(SshInputChannel(stdin));
        state.ssh_connected = true;
        state.ssh_lines.push("A terminal".into());
        let first = state.ssh_serial;
        assert!(!state.open_ssh_device("device-A"));
        assert!(state.ssh_connected);
        assert!(state.open_ssh_device("device-B"));
        assert_ne!(state.ssh_serial, first);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!state.ssh_connected);
        assert_eq!(input.blocking_recv(), None);
        assert!(state.ssh_lines.is_empty());
        assert_eq!(derive_device_name("", "[2001:db8::1]:47989"), "2001:db8::1");
    }

    #[test]
    fn receiver_switch_and_stop_invalidate_queued_callbacks() {
        let (ui, _) = tokio_mpsc::unbounded_channel();
        let mut state = MatteUiState::new(PathBuf::new(), ui, false);
        let first = state.begin_receiver("A");
        let second = state.begin_receiver("B");
        assert!(first.load(Ordering::Acquire));
        assert!(!state.is_current_receiver(&first));
        assert!(state.is_current_receiver(&second));
        assert_eq!(state.receiver_device, "B");
        state.stop_receiver();
        assert!(second.load(Ordering::Acquire));
        assert!(!state.is_current_receiver(&second));
        assert!(state.receiver_port.is_none());
    }

    #[test]
    fn cancelled_operation_cannot_display_a_prompt_in_the_next_connection() {
        let (ui, _) = tokio_mpsc::unbounded_channel();
        let mut state = MatteUiState::new(PathBuf::new(), ui, false);
        state.busy = true;
        let old = state.connect_serial;
        state.cancel_active_work();
        state.busy = true;
        let prompt = || Prompt { id: 1, kind: "authorize".into(), host: "fixture".into(), fingerprint: String::new(),
            status: String::new(), sequence: None, text: None };
        let (tx, rx) = std_mpsc::channel();
        assert!(state.pending_for_current_work(old, prompt(), tx).is_none());
        assert_eq!(rx.recv().unwrap().decision, "cancel");
        let (tx, rx) = std_mpsc::channel();
        let current = state.pending_for_current_work(state.connect_serial, prompt(), tx);
        assert!(current.is_some());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn running_controller_receives_local_access_navigation() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SendMessageW};
        unsafe {
            let hwnd = CreateWindowExW(0, wide("STATIC").as_ptr(), null(), 0, 0, 0, 1, 1,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), null());
            assert!(!hwnd.is_null());
            let (tx, mut rx) = tokio_mpsc::unbounded_channel();
            install_activation_handler(hwnd, tx);
            let mut found: HWND = std::ptr::null_mut();
            assert_eq!(find_controller(hwnd, (&mut found as *mut HWND) as isize), 0);
            assert_eq!(found, hwnd);
            SendMessageW(hwnd, crate::window::ACTIVATE, 1, 0);
            assert!(matches!(rx.try_recv(), Ok(UiEvent::OpenHostAccess)));
            DestroyWindow(hwnd);
            assert!(rx.is_closed());
        }
    }
}

pub fn run_matte_window() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mutex_name = wide("Local\\ATIPiuLabs.PiuLink.NativeController");
    let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(mutex) };
        let classic_name = wide("PiuLinkRustClient");
        let open_host = std::env::args_os().any(|arg| arg == "--local-access" || arg == "--host");
        for _ in 0..60 {
            let mut existing = unsafe { FindWindowW(classic_name.as_ptr(), null()) };
            if existing.is_null() {
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(Some(find_controller), (&mut existing as *mut HWND) as isize) };
            }
            if !existing.is_null() {
                unsafe {
                    if IsIconic(existing) != 0 {
                        ShowWindow(existing, SW_RESTORE);
                    }
                    SetForegroundWindow(existing);
                    if open_host {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(existing, crate::window::ACTIVATE, 1, 0);
                    }
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        return;
    }
    let _mutex = InstanceMutex(mutex);
    std::thread::spawn(|| settings::record_event("app.start"));

    let icon = load_window_icon();
    let mut wb = WindowBuilder::new()
        .with_title("PiuLink")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1120.0, 700.0))
        .with_min_inner_size(LogicalSize::new(880.0, 600.0))
        .with_theme(Some(Theme::Light))
        .with_resizable(true);
    if let Some(icon) = icon {
        wb = wb.with_window_icon(Some(icon));
    }

    let data_dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ATIPiu Labs")
        .join("PiuLink")
        .join("WebView2");
    let _ = std::fs::create_dir_all(&data_dir);

    dioxus::LaunchBuilder::desktop()
        .with_cfg(
            Config::new()
                .with_data_directory(data_dir)
                .with_menu(None)
                .with_window(wb),
        )
        .launch(App);
}

fn load_window_icon() -> Option<TaoIcon> {
    let exe_ico = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::read(p.with_file_name("PiuLink.ico")).ok());
    let ico_bytes = exe_ico.as_deref().unwrap_or(EMBEDDED_ICO);
    let png_slice = extract_best_png_from_ico(ico_bytes)?;
    let (w, h, rgba) = decode_png_rgba(png_slice)?;
    TaoIcon::from_rgba(rgba, w, h).ok()
}

fn extract_best_png_from_ico(ico: &[u8]) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
        let w = if entry[0] == 0 { 256 } else { u32::from(entry[0]) };
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if offset.checked_add(size).is_some_and(|end| end <= ico.len()) {
            let chunk = &ico[offset..offset + size];
            if chunk.starts_with(b"\x89PNG\r\n\x1a\n") {
                let score = if w == 64 { 1000 } else if w == 48 { 900 } else { w };
                if best.is_none_or(|(best_score, _)| score > best_score) {
                    best = Some((score, chunk));
                }
            }
        }
    }
    best.map(|(_, chunk)| chunk)
}

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    struct ComInit;
    impl Drop for ComInit {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return None;
        }
        let _com = ComInit;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoder(&GUID_ContainerFormatPng, &GUID_VendorMicrosoft)
            .ok()?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height).ok()?;
        if width == 0 || height == 0 || width > 512 || height > 512 {
            return None;
        }
        let stride = width.checked_mul(4)?;
        let total = (stride as usize).checked_mul(height as usize)?;
        let mut rgba = vec![0u8; total];
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        converter.CopyPixels(null(), stride, &mut rgba).ok()?;
        Some((width, height, rgba))
    }
}

fn current_hwnd() -> HWND {
    window().window.hwnd() as HWND
}

struct UrlShellSta(bool);

impl Drop for UrlShellSta {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn spawn_open_url(url: String) {
    std::thread::spawn(move || {
        let _sta = UrlShellSta(unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
        });
        let open_w = wide("open");
        let url_w = wide(&url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                open_w.as_ptr(),
                url_w.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    });
}

fn open_external_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    spawn_open_url(url.to_owned());
}

fn host_executable(exe_path: &Path) -> Option<PathBuf> {
    Some(
        exe_path
            .parent()?
            .parent()?
            .join("PiuLink Host")
            .join("PiuLink.Host.exe"),
    )
}

fn qr_svg_markup_sized(text: &str, px: u32) -> Option<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let w = code.width();
    let total = w + 8;
    let mut rects = String::new();
    for y in 0..w {
        for x in 0..w {
            if code[(x, y)] == qrcode::Color::Dark {
                rects.push_str(&format!(
                    r#"<rect x="{}" y="{}" width="1" height="1"/>"#,
                    x + 4,
                    y + 4
                ));
            }
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" width="{px}" height="{px}" shape-rendering="crispEdges"><rect width="{total}" height="{total}" fill="#ffffff"/><g fill="#24323a">{rects}</g></svg>"##
    ))
}

fn clear_host_passwords(s: &mut MatteUiState) {
    s.host_new_pwd_input.zeroize();
    s.host_action_pwd_input.zeroize();
    s.edit_unlock_input.zeroize();
    if let Some(p) = s.pending_prompt.as_mut() {
        p.password_input.zeroize();
    }
}

fn effective_host_action_password(s: &MatteUiState) -> Zeroizing<String> {
    Zeroizing::new(s.host_action_pwd_input.clone())
}

fn announce(mut state: Signal<MatteUiState>, msg: impl Into<String>) {
    let msg = msg.into();
    let serial = {
        let mut s = state.write();
        s.toast_serial += 1;
        s.toast = msg;
        s.toast_visible = true;
        s.toast_serial
    };
    spawn(async move {
        tokio::time::sleep(Duration::from_millis(3200)).await;
        let mut s = state.write();
        if s.toast_serial == serial {
            s.toast_visible = false;
            s.toast.clear();
        }
    });
}

fn copy_text(text: &str) -> bool {
    let hwnd = current_hwnd();
    unsafe {
        let seq = GetClipboardSequenceNumber();
        crate::clipboard::exchange(hwnd, Some(seq), Some(text)).is_some_and(|s| s.applied)
    }
}

fn read_clipboard_text() -> Option<String> {
    let hwnd = current_hwnd();
    unsafe { crate::clipboard::read_text(hwnd) }
}

fn trigger_export_skill(mut state: Signal<MatteUiState>) {
    let tx = {
        let mut st = state.write();
        if st.skill_export_busy {
            return;
        }
        st.skill_export_busy = true;
        st.tx.clone()
    };
    std::thread::spawn(move || {
        let outcome = match unsafe { settings::pick_skill_save_path(std::ptr::null_mut()) } {
            Ok(Some(path)) => settings::export_skill_zip(&path).map(|()| {
                Some(
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("piulink-diagnose-skill.zip")
                        .to_string(),
                )
            }),
            Ok(None) => Ok(None),
            Err(err) => Err(err),
        };
        let _ = tx.send(UiEvent::SkillExported(outcome));
    });
}

fn spawn_load_devices(state: Signal<MatteUiState>) {
    let tx = state.read().tx.clone();
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let res = Backend::call(Action::LoadDevices, &cancel, |_, _| {}).map(|reply| match reply {
            Reply::Devices(devices) => devices,
            _ => Vec::new(),
        });
        let _ = tx.send(UiEvent::DevicesLoaded(res));
    });
}

fn spawn_background_receiver(mut state: Signal<MatteUiState>, target: String, device_name: String) {
    let tx = state.read().tx.clone();
    let cancel = state.write().begin_receiver(&device_name);
    std::thread::spawn(move || {
        let result = (|| -> Result<ActiveFileReceiver, String> {
            let inbox = files::inbox()?;
            let resolved = crate::devices::routes::resolve_for_stream(&target, &cancel)?;
            let route = resolved.tunnel;
            let tunnel = route.as_ref().and_then(crate::invite::Route::file_route);
            let session = match resolved.paired_peer {
                Some(host) => FileSession::from_paired(host, tunnel)?,
                None => FileSession::open(&resolved.address, tunnel, &cancel)?,
            };
            let saved_tx = tx.clone();
            let saved_request = Arc::clone(&cancel);
            let listener = session.start_receiver(&inbox, &cancel, move |path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let kind = if path.is_dir() { "文件夹" } else { "文件" };
                let _ = saved_tx.send(UiEvent::FileStatus(Arc::clone(&saved_request), format!("已接收{kind}: {name}")));
            })?;
            Ok(ActiveFileReceiver {
                listener,
                _route: route,
            })
        })();
        if cancel.load(Ordering::Acquire) {
            return;
        }
        match result {
            Ok(receiver) => {
                let _ = tx.send(UiEvent::ReceiverStarted {
                    request: cancel,
                    device_name,
                    receiver,
                });
            }
            Err(err) => {
                let _ = tx.send(UiEvent::ReceiverError(cancel, err));
            }
        }
    });
}

fn available_video_codecs(codec_modes: Option<u32>) -> Vec<&'static str> {
    let mut codecs = vec!["auto", "H.264"];
    if codec_modes.is_none_or(|modes| modes & 0x0100 != 0) {
        codecs.push("HEVC");
    }
    if codec_modes.is_none_or(|modes| modes & 0x010000 != 0) {
        codecs.push("AV1");
    }
    codecs
}

fn spawn_probe_host_codecs(state: Signal<MatteUiState>) {
    let (device_key, address, tx) = {
        let st = state.read();
        let Some(dev) = st.selected_device() else {
            return;
        };
        (
            dev.target().to_string(),
            dev.address.clone(),
            st.tx.clone(),
        )
    };
    if address.trim().is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let route = crate::devices::routes::resolve_for_stream(&device_key, &cancel).ok();
        let gamepad_modes = route.as_ref().and_then(|route| {
            let discovered;
            let peer = if let Some(peer) = &route.paired_peer { peer } else {
                discovered = crate::native_session::PairedHost::discover_expected_cancellable(
                    &route.address, route.expected_host, Some(&cancel), "主机身份已变化。",
                ).ok()?;
                &discovered
            };
            crate::stream::launch::gamepad_modes(peer, &cancel).ok()
        }).unwrap_or_default();
        let codec_modes = route.and_then(|route| {
                route
                    .paired_peer
                    .as_ref()
                    .and_then(|peer| peer.advertisement().server_codec_modes)
                    .or_else(|| {
                        crate::native_session::stream_advertisement_cancellable(
                            &route.address,
                            Some(&cancel),
                        )
                        .ok()
                        .and_then(|adv| adv.server_codec_modes)
                    })
            })
            .or_else(|| {
                crate::native_session::stream_advertisement_cancellable(&address, Some(&cancel))
                    .ok()
                    .and_then(|adv| adv.server_codec_modes)
            });
        let _ = tx.send(UiEvent::HostCodecModesLoaded {
            device_key,
            codec_modes,
            gamepad_modes,
        });
    });
}

fn persist_draft_settings(mut state: Signal<MatteUiState>) {
    let (dev_id, stgs, disp) = {
        let mut st = state.write();
        let stgs = st.draft_settings.clone();
        let disp = st.draft_display.clone();
        let id = st.selected_device().and_then(|d| d.id.clone());
        if let Some(ref id) = id {
            if let Some(entry) = st.devices.iter_mut().find(|d| d.id.as_deref() == Some(id.as_str())) {
                entry.stream_settings = Some(stgs.clone());
                entry.display_id = disp.clone();
            }
        }
        (id, stgs, disp)
    };
    let mut defaults = stgs.clone();
    defaults.extras.host_gamepad.clear();
    defaults.extras.microphone_backend.clear();
    let _ = crate::devices::save_default_stream_settings(&defaults);
    let Some(dev_id) = dev_id else {
        return;
    };
    let tx = state.read().tx.clone();
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        if let Ok(Reply::Configured(device)) =
            Backend::call(Action::Configure(dev_id, stgs, disp), &cancel, |_, _| {})
        {
            let _ = tx.send(UiEvent::Activity(device));
        }
    });
}

fn start_stream(
    mut state: Signal<MatteUiState>,
    target: String,
    app: String,
    app_id: Option<u32>,
    route_id: Option<Uuid>,
) {
    let mut s = state.write();
    if s.busy {
        return;
    }
    let dev = s.devices.iter().find(|d| d.target() == target).cloned();
    let settings = dev
        .as_ref()
        .and_then(|d| d.stream_settings.clone())
        .unwrap_or_else(crate::devices::load_default_stream_settings);
    let display = dev.and_then(|d| d.display_id);
    let privacy = s.privacy_target.as_deref() == Some(target.as_str());
    let cancel = Arc::new(AtomicBool::new(false));
    let reconfigure = Arc::new(ReconfigureControl::default());
    s.active_cancel = Some(cancel.clone());
    s.active_reconfigure = Some(reconfigure.clone());
    s.busy = true;
    s.connecting = true;
    s.connect_serial = s.connect_serial.wrapping_add(1);
    s.progress = 0.16;
    s.connection_text = "正在查找可用连接线路…".to_string();
    s.error.clear();
    s.modal = ModalKind::None;
    s.menu_open = false;

    let tx = s.tx.clone();
    let serial = s.connect_serial;
    std::thread::spawn(move || {
        let prompt_tx = tx.clone();
        let status_tx = tx.clone();
        let activity_tx = tx.clone();
        let result = Backend::call_with_status(
            Action::Stream {
                target,
                app,
                app_id,
                route_id,
                display,
                settings,
                privacy,
                reconfigure_from: None,
                reconfigure,
            },
            &cancel,
            move |prompt, answer| {
                let _ = prompt_tx.send(UiEvent::Prompt(serial, prompt, answer));
            },
            move |msg| {
                let _ = status_tx.send(UiEvent::Status(serial, msg));
            },
            move |device| {
                let _ = activity_tx.send(UiEvent::Activity(device));
            },
        );
        settings::record_event(if result.is_err() { "app.error" } else { "app.event" });
        let _ = tx.send(UiEvent::StreamFinished { serial, result });
    });
}

fn spawn_action(mut state: Signal<MatteUiState>, action: Action, status_msg: &str) {
    let (tx, cancel, serial) = {
        let mut s = state.write();
        if s.busy {
            return;
        }
        let is_apps = matches!(action, Action::Apps(_));
        let is_displays = matches!(action, Action::Displays(_));
        let cancel = Arc::new(AtomicBool::new(false));
        s.active_cancel = Some(cancel.clone());
        s.busy = true;
        s.apps_loading = is_apps;
        s.displays_loading = is_displays;
        s.error.clear();
        s.connection_text = status_msg.to_string();
        s.connect_serial = s.connect_serial.wrapping_add(1);
        (s.tx.clone(), cancel, s.connect_serial)
    };
    std::thread::spawn(move || {
        let prompt_tx = tx.clone();
        let res = Backend::call(action, &cancel, move |prompt, answer| {
            let _ = prompt_tx.send(UiEvent::Prompt(serial, prompt, answer));
        });
        let _ = tx.send(UiEvent::ActionFinished(serial, res));
    });
}

fn prompt_status_text(status: &str) -> &'static str {
    match status {
        "PasswordRejected" => "远控密码不正确，请重试或请求主机端点击批准。",
        "ApprovalTimedOut" => "等待主机端批准超时，可重试或使用远控密码。",
        "ApprovalInterrupted" => "授权连接已中断，可重试或使用远控密码。",
        "Declined" => "主机端未批准本次连接，可重试或使用远控密码。",
        _ => "输入 Host 安全密码，或请求主机端点击确认本次连接。",
    }
}

#[component]
fn App() -> Element {
    let open_host_on_start = use_hook(|| {
        std::env::args_os().any(|arg| arg == "--local-access" || arg == "--host")
    });
    let exe_path = use_hook(|| {
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("PiuLink.Client.Rust.exe"))
    });
    let (tx_init, rx_init) = use_hook(|| {
        let (tx, rx) = tokio_mpsc::unbounded_channel::<UiEvent>();
        (tx, Arc::new(Mutex::new(Some(rx))))
    });

    let exe_path_hook = exe_path.clone();
    let tx_hook = tx_init.clone();
    let startup_once = use_hook(|| Arc::new(AtomicBool::new(false)));
    let mut state = use_signal(move || MatteUiState::new(exe_path, tx_init, open_host_on_start));

    // Startup: LoadDevices + background FileReceiver + silent Host startup + local host polling + UiEvent loop
    use_effect(move || {
        if startup_once.swap(true, Ordering::SeqCst) {
            return;
        }
        install_activation_handler(current_hwnd(), tx_hook.clone());
        spawn_load_devices(state);
        if open_host_on_start {
            spawn_load_authorized_devices(state);
            spawn_load_host_languages(state);
        }

        let exe = exe_path_hook.clone();
        let tx_poll = tx_hook.clone();
        let gen_atomic = state.read().local_host_gen_atomic.clone();
        if settings::local_host_installed(&exe) {
            if let Some(host_exe) = host_executable(&exe).filter(|p| p.is_file()) {
                let mut cmd = std::process::Command::new(&host_exe);
                if let Some(parent) = host_exe.parent() {
                    cmd.current_dir(parent);
                }
                let _ = cmd.arg("--silent").spawn();
            }
            std::thread::spawn(move || {
                loop {
                    let stop = AtomicBool::new(false);
                    let gen = gen_atomic.load(Ordering::Acquire);
                    let poll = settings::query_local_access_summary(&exe, &stop);
                    if tx_poll.send(UiEvent::LocalHost { gen, poll }).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(3));
                }
            });
        }

        let rx_opt = rx_init.lock().ok().and_then(|mut g| g.take());
        if let Some(mut rx) = rx_opt {
            spawn(async move {
                let mut auto_receiver_attempted = false;
                while let Some(ev) = rx.recv().await {
                    match ev {
                        UiEvent::OpenHostAccess => {
                            let mut s = state.write();
                            // A pending authentication choice must stay visible until the user answers it.
                            if s.pending_prompt.is_none() {
                                s.settings_scope = SettingsScope::Host;
                                s.host_tab = HostSettingsTab::Security;
                                s.modal = ModalKind::Settings;
                                s.menu_open = false;
                                drop(s);
                                spawn_load_authorized_devices(state);
                                spawn_load_host_languages(state);
                            }
                        }
                        UiEvent::DevicesLoaded(res) => match res {
                            Ok(devices) => {
                                let first_target = devices
                                    .first()
                                    .map(|d| (d.target().to_owned(), d.name.clone()));
                                {
                                    let mut s = state.write();
                                    s.devices = devices;
                                    if s.selected_id.is_empty()
                                        || !s.devices.iter().any(|d| d.target() == s.selected_id)
                                    {
                                        s.selected_id = s
                                            .devices
                                            .first()
                                            .map(|d| d.target().to_owned())
                                            .unwrap_or_default();
                                    }
                                    s.sync_draft_from_selected();
                                }
                                if !auto_receiver_attempted {
                                    auto_receiver_attempted = true;
                                    if let Some((target, name)) = first_target {
                                        spawn_background_receiver(state, target, name);
                                    }
                                }
                            }
                            Err(err) => {
                                state.write().error = err;
                            }
                        },
                        UiEvent::Prompt(serial, prompt, tx) => {
                            let Some(mut pending) = state.read().pending_for_current_work(serial, prompt, tx) else { continue; };
                            if pending.prompt.kind == "clipboard" {
                                let prompt = &mut pending.prompt;
                                let incoming = Zeroizing::new(prompt.text.take());
                                let hwnd = current_hwnd();
                                let mut answer = Answer {
                                    id: prompt.id,
                                    decision: "clipboard",
                                    password: None,
                                    sequence: None,
                                    text: None,
                                    applied: false,
                                };
                                if let Some(snap) = unsafe {
                                    crate::clipboard::exchange(
                                        hwnd,
                                        prompt.sequence,
                                        incoming.as_deref(),
                                    )
                                } {
                                    answer.sequence = Some(snap.sequence);
                                    answer.text = snap.text;
                                    answer.applied = snap.applied;
                                }
                                if let Some(reply) = pending.reply.take() { let _ = reply.send(answer); }
                            } else {
                                let mut s = state.write();
                                s.pending_prompt = Some(pending);
                                s.modal = ModalKind::AuthPrompt;
                            }
                        }
                        UiEvent::Status(serial, msg) => {
                            let mut s = state.write();
                            if s.connect_serial == serial && s.connecting {
                                s.connection_text = msg;
                                s.progress = (s.progress + 0.14).min(0.9);
                            }
                        }
                        UiEvent::Activity(updated) => {
                            let mut s = state.write();
                            if let Some(id) = updated.id.as_deref() {
                                if let Some(existing) =
                                    s.devices.iter_mut().find(|d| d.id.as_deref() == Some(id))
                                {
                                    existing.last_connected_at = updated.last_connected_at;
                                    existing.recent_applications = updated.recent_applications;
                                    existing.recent_apps = updated.recent_apps;
                                }
                            }
                        }
                        UiEvent::StreamFinished { serial, result } => {
                            let is_current = state.read().connect_serial == serial;
                            if !is_current {
                                continue;
                            }
                            let mut route_retry: Option<(Uuid, String)> = None;
                            let mut notice: Option<String> = None;
                            {
                                let mut s = state.write();
                                s.active_cancel = None;
                                s.active_reconfigure = None;
                                s.pending_prompt = None;
                                if s.modal == ModalKind::AuthPrompt {
                                    s.modal = ModalKind::None;
                                }
                                s.busy = false;
                                s.connecting = false;
                                s.progress = 0.0;
                                s.connection_text.clear();
                                match result {
                                    Ok(Reply::StreamClosed | Reply::StreamReadyToReconfigure(_)) => {
                                        notice = Some("串流会话已结束".to_string());
                                    }
                                    Ok(Reply::Cancelled) => {
                                        notice = Some("已取消连接".to_string());
                                    }
                                    Ok(Reply::StreamRouteUnavailable(reason)) => {
                                        if let Some(pid) = s
                                            .selected_device()
                                            .and_then(|d| d.id.as_deref())
                                            .and_then(|id| id.parse::<Uuid>().ok())
                                        {
                                            route_retry = Some((pid, reason));
                                        } else {
                                            s.error = reason;
                                        }
                                    }
                                    Ok(Reply::StreamInterrupted(_)) => {
                                        s.error = "远端串流已中断".to_string();
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        s.error = err;
                                    }
                                }
                            }
                            if let Some((pid, reason)) = route_retry {
                                if let Ok(entries) = routes::connection_history(Some(pid)) {
                                    let mut s = state.write();
                                    s.history_entries = entries;
                                    s.modal = ModalKind::HistoryRoutes {
                                        profile_filter: Some(pid),
                                        retry_reason: Some(reason),
                                    };
                                } else {
                                    state.write().error = reason;
                                }
                            }
                            if let Some(msg) = notice {
                                announce(state, msg);
                            }
                            spawn_load_devices(state);
                        }
                        UiEvent::ActionFinished(serial, res) => {
                            if state.read().connect_serial != serial { continue; }
                            let mut toast_msg: Option<String> = None;
                            let mut refresh_devices = false;
                            {
                                let mut s = state.write();
                                s.active_cancel = None;
                                s.busy = false;
                                s.apps_loading = false;
                                s.displays_loading = false;
                                match res {
                                    Ok(Reply::Devices(devices)) => {
                                        s.devices = devices;
                                        s.sync_draft_from_selected();
                                    }
                                    Ok(Reply::Discovered(found)) => {
                                        s.discovered = found;
                                        s.modal = ModalKind::Discovered;
                                    }
                                    Ok(Reply::Saved(device)) => {
                                        let target = device.target().to_owned();
                                        if let Some(entry) =
                                            s.devices.iter_mut().find(|d| d.id == device.id)
                                        {
                                            *entry = device;
                                        } else {
                                            s.devices.push(device);
                                        }
                                        s.selected_id = target;
                                        s.sync_draft_from_selected();
                                        s.new_invite_input.clear();
                                        s.new_manual_port.clear();
                                        s.new_advanced_open = false;
                                        s.new_name_input.clear();
                                        s.new_addr_input.clear();
                                        s.new_addr_error.clear();
                                        s.edit_error.clear();
                                        clear_host_passwords(&mut s);
                                        s.modal = ModalKind::None;
                                        refresh_devices = true;
                                        toast_msg = Some("设备已保存".to_string());
                                    }
                                    Ok(Reply::Configured(device)) => {
                                        if let Some(entry) =
                                            s.devices.iter_mut().find(|d| d.id == device.id)
                                        {
                                            *entry = device;
                                        }
                                        s.sync_draft_from_selected();
                                        toast_msg = Some("设置已保存".to_string());
                                    }
                                    Ok(Reply::Removed) => {
                                        let sel = s.selected_id.clone();
                                        s.devices.retain(|d| d.target() != sel);
                                        s.selected_id = s
                                            .devices
                                            .first()
                                            .map(|d| d.target().to_owned())
                                            .unwrap_or_default();
                                        s.sync_draft_from_selected();
                                        s.modal = ModalKind::None;
                                        refresh_devices = true;
                                        toast_msg = Some("已移除设备".to_string());
                                    }
                                    Ok(Reply::Apps { host_id, items }) => {
                                        s.app_host_id = Some(host_id);
                                        s.apps = items;
                                        s.modal = ModalKind::Apps;
                                    }
                                    Ok(Reply::AppFavoriteSaved { device, favorite }) => {
                                        if let Some(entry) =
                                            s.devices.iter_mut().find(|d| d.id == device.id)
                                        {
                                            *entry = device;
                                        }
                                        toast_msg = Some(if favorite {
                                            "已收藏应用".to_string()
                                        } else {
                                            "已取消收藏".to_string()
                                        });
                                    }
                                    Ok(Reply::Displays(displays)) => {
                                        s.displays = displays;
                                        s.modal = ModalKind::Displays;
                                    }
                                    Ok(Reply::Woken) => {
                                        toast_msg = Some("已发送网络唤醒魔术包".to_string());
                                    }
                                    Ok(Reply::ClosedRemoteApp) => {
                                        toast_msg = Some("已关闭远端当前应用".to_string());
                                    }
                                    Ok(Reply::Cancelled) => {
                                        toast_msg = Some("已取消操作".to_string());
                                    }
                                    Ok(_) => {}
                                    Err(err) => {
                                        match s.modal {
                                            ModalKind::NewConnection => s.new_addr_error = err,
                                            ModalKind::EditDevice | ModalKind::UnlockCredential => {
                                                s.edit_error = err;
                                            }
                                            _ => {
                                                s.error = err.clone();
                                                toast_msg = Some(err);
                                            }
                                        }
                                    }
                                }
                            }
                            if refresh_devices {
                                spawn_load_devices(state);
                            }
                            if let Some(msg) = toast_msg {
                                announce(state, msg);
                            }
                        }
                        UiEvent::QrImported(res) => {
                            state.write().qr_import_busy = false;
                            match res {
                                Ok(qr_import::Import::Invitation(addr)) => {
                                    let mut st = state.write();
                                    st.new_invite_input = (*addr).clone();
                                    st.new_addr_input = (*addr).clone();
                                    st.new_conn_tab = NewConnTab::Invite;
                                    st.new_addr_error.clear();
                                    drop(st);
                                    announce(state, "已识别 PiuLink 邀请二维码");
                                }
                                Ok(qr_import::Import::Presentation { authority, address }) => {
                                    spawn_open_url(address.as_str().to_owned());
                                    announce(state, format!("已在浏览器打开 {authority} 演示页"));
                                }
                                Ok(qr_import::Import::Cancelled) => {}
                                Err(err) => {
                                    state.write().new_addr_error = err.to_string();
                                    announce(state, err);
                                }
                            }
                        }
                        UiEvent::LocalHost { gen, poll } => {
                            let mut s = state.write();
                            if gen != s.local_host_gen {
                                continue;
                            }
                            if let LocalHostPoll::Ready(summary) | LocalHostPoll::Offline(summary) =
                                poll
                            {
                                if !s.host_port_dirty {
                                    let port = if summary.host_port == 0 {
                                        crate::devices::DEFAULT_PORT
                                    } else {
                                        summary.host_port
                                    };
                                    s.host_port_custom_enabled =
                                        port != crate::devices::DEFAULT_PORT;
                                    s.host_port_input = port.to_string();
                                }
                                s.local_host = summary;
                            }
                        }
                        UiEvent::LocalInviteUpdated { result, notice } => {
                            let mut s = state.write();
                            s.local_host_busy = false;
                            match result {
                                Ok(summary) => {
                                    let active = summary.enabled || summary.link.is_some();
                                    s.local_host_gen += 1;
                                    s.local_host_gen_atomic
                                        .store(s.local_host_gen, Ordering::Release);
                                    s.local_host = summary;
                                    s.local_host_error.clear();
                                    drop(s);
                                    if active || notice == "已关闭本机邀请链接" {
                                        announce(state, notice);
                                    }
                                }
                                Err(err) => {
                                    std::thread::spawn(|| settings::record_event("app.error"));
                                    s.local_host_error = err.clone();
                                    drop(s);
                                    announce(state, err);
                                }
                            }
                        }
                        UiEvent::LocalHostSettingsUpdated {
                            kind,
                            result,
                            notice,
                            clear_passwords,
                        } => {
                            let mut s = state.write();
                            s.local_host_busy = false;
                            match result {
                                Ok(summary) => {
                                    let port = if summary.host_port == 0 {
                                        crate::devices::DEFAULT_PORT
                                    } else {
                                        summary.host_port
                                    };
                                    s.local_host_gen += 1;
                                    s.local_host_gen_atomic
                                        .store(s.local_host_gen, Ordering::Release);
                                    s.local_host = summary;
                                    s.local_host_error.clear();
                                    s.host_pwd_error.clear();
                                    s.host_port_error.clear();
                                    s.host_port_dirty = false;
                                    s.host_port_custom_enabled =
                                        port != crate::devices::DEFAULT_PORT;
                                    s.host_port_input = port.to_string();
                                    if clear_passwords {
                                        clear_host_passwords(&mut s);
                                    }
                                    drop(s);
                                    announce(state, notice);
                                }
                                Err(err) => {
                                    std::thread::spawn(|| settings::record_event("app.error"));
                                    match kind {
                                        HostUpdateKind::Password => s.host_pwd_error = err.clone(),
                                        HostUpdateKind::Public | HostUpdateKind::Port => {
                                            s.host_port_error = err.clone();
                                            s.public_toggle_rev += 1;
                                            s.host_port_toggle_rev += 1;
                                        }
                                        HostUpdateKind::General => {}
                                    }
                                    s.local_host_error = err.clone();
                                    drop(s);
                                    announce(state, err);
                                }
                            }
                        }
                        UiEvent::AuthorizedDevicesLoaded { result, notice } => {
                            let mut s = state.write();
                            s.auth_devices_loading = false;
                            match result {
                                Ok(list) => {
                                    s.auth_devices = list;
                                    s.auth_devices_error.clear();
                                    drop(s);
                                    if let Some(msg) = notice {
                                        announce(state, msg);
                                    }
                                }
                                Err(err) => {
                                    s.auth_devices_error = err;
                                }
                            }
                        }
                        UiEvent::HostLanguagesLoaded { result, notice } => match result {
                            Ok(langs) => {
                                state.write().host_languages = langs;
                                if let Some(msg) = notice {
                                    announce(state, msg);
                                }
                            }
                            Err(err) => {
                                state.write().local_host_error = err.clone();
                                announce(state, err);
                            }
                        },
                        UiEvent::FileStatus(request, msg) => {
                            if state.read().is_current_receiver(&request) {
                                announce(state, msg);
                            }
                        }
                        UiEvent::FileProgress {
                            id,
                            progress,
                            detail,
                            status,
                        } => {
                            let mut s = state.write();
                            if let Some(item) = s.transfers.iter_mut().find(|t| t.id == id) {
                                item.progress = progress;
                                item.detail = detail;
                                item.status = status;
                            }
                        }
                        UiEvent::ReceiverStarted {
                            request,
                            device_name,
                            receiver,
                        } => {
                            let mut s = state.write();
                            if s.is_current_receiver(&request) {
                                s.receiver_port = Some(receiver.listener.port());
                                s.receiver = Some(receiver);
                                s.receiver_device = device_name;
                            }
                        }
                        UiEvent::ReceiverError(request, err) => {
                            if !state.read().is_current_receiver(&request) {
                                continue;
                            }
                            state.write().stop_receiver();
                            if state.read().modal == ModalKind::Transfer {
                                announce(state, err);
                            }
                        }
                        UiEvent::SshOutput(session, text) => {
                            let mut s = state.write();
                            if session == s.ssh_serial {
                                s.ssh_lines = text.lines().map(str::to_owned).collect();
                            }
                        }
                        UiEvent::SshStatus {
                            session,
                            connected,
                            message,
                            trust_required,
                        } => {
                            let mut s = state.write();
                            if session != s.ssh_serial {
                                continue;
                            }
                            s.ssh_connecting = false;
                            s.ssh_connected = connected;
                            s.ssh_status = message;
                            s.ssh_pending_trust = trust_required;
                            if !connected {
                                s.ssh_input_tx = None;
                            }
                        }
                        UiEvent::SshPublicKey(res) => match res {
                            Ok(pub_key) => {
                                if copy_text(&pub_key) {
                                    announce(state, "已复制本机 SSH 公钥");
                                } else {
                                    announce(state, "无法写入剪贴板");
                                }
                            }
                            Err(err) => announce(state, err),
                        },
                        UiEvent::LogsLoaded(res) => {
                            let mut s = state.write();
                            s.logs_loading = false;
                            s.logs_text = match res {
                                Ok(txt) if txt.trim().is_empty() => "暂无客户端日志。".to_string(),
                                Ok(txt) => txt,
                                Err(err) => err,
                            };
                        }
                        UiEvent::DiagnosticsPreviewReady(description, res) => {
                            let mut s = state.write();
                            s.diag_busy = false;
                            if s.diag_desc != description {
                                continue;
                            }
                            match res {
                                Ok(preview) => {
                                    s.diag_preview = preview;
                                    s.diag_confirm_open = true;
                                    s.diag_result.clear();
                                }
                                Err(err) => {
                                    s.diag_confirm_open = false;
                                    s.diag_result = err;
                                }
                            }
                        }
                        UiEvent::DiagnosticsUploaded(res) => {
                            let mut s = state.write();
                            s.diag_busy = false;
                            s.diag_result = match res {
                                Ok(receipt) => format!("诊断摘要已上传，回执编号：{receipt}"),
                                Err(err) => err,
                            };
                        }
                        UiEvent::HostCodecModesLoaded {
                            device_key,
                            codec_modes,
                            gamepad_modes,
                        } => {
                            let mut should_persist = false;
                            {
                                let mut s = state.write();
                                s.host_gamepad_modes.insert(device_key.clone(), gamepad_modes);
                                if let Some(modes) = codec_modes {
                                    s.host_codec_modes.insert(device_key.clone(), modes);
                                    let is_selected = s
                                        .selected_device()
                                        .is_some_and(|d| d.target() == device_key);
                                    if is_selected {
                                        let allowed = available_video_codecs(Some(modes));
                                        if !allowed.contains(&s.draft_settings.video_codec.as_str()) {
                                            s.draft_settings.video_codec = "auto".to_string();
                                            should_persist = true;
                                        }
                                    }
                                }
                            }
                            if should_persist {
                                persist_draft_settings(state);
                            }
                        }
                        UiEvent::SkillExported(res) => {
                            state.write().skill_export_busy = false;
                            match res {
                                Ok(Some(name)) => {
                                    announce(state, format!("已导出 AI 诊断 Skill 包：{name}"));
                                }
                                Ok(None) => {}
                                Err(err) => announce(state, err),
                            }
                        }
                        UiEvent::TransferFilesPicked { target, paths } => {
                            state.write().file_picker_busy = false;
                            match paths {
                                Ok(list) => start_send_paths(state, target, list),
                                Err(err) => announce(state, err),
                            }
                        }
                        UiEvent::UpdateChecked(res) => {
                            let mut s = state.write();
                            s.update_busy = false;
                            s.prepared_update = None;
                            match res {
                                Ok(Some(rel)) => {
                                    s.update_status = format!(
                                        "发现新版本 {}（{:.1} MB）",
                                        rel.version,
                                        rel.bytes as f64 / 1_048_576.0
                                    );
                                    s.update_release = Some(rel);
                                }
                                Ok(None) => {
                                    s.update_release = None;
                                    s.update_status = "当前已是最新版本。".to_string();
                                }
                                Err(err) => {
                                    s.update_status = err;
                                }
                            }
                        }
                        UiEvent::UpdateOpened(result) => {
                            let mut s = state.write();
                            s.update_busy = false;
                            s.update_status = match result {
                                Ok(()) => "已打开安装程序，请按向导完成升级。".into(),
                                Err(err) => {
                                    s.prepared_update = None;
                                    err
                                }
                            };
                        }
                        UiEvent::UpdatePrepared(res) => {
                            let mut s = state.write();
                            s.update_busy = false;
                            match res {
                                Ok((msg, path)) => {
                                    s.update_status = msg;
                                    s.prepared_update = Some(path);
                                }
                                Err(err) => {
                                    s.update_status = err;
                                    s.prepared_update = None;
                                }
                            }
                        }
                    }
                }
            });
        }
    });

    let s = state.read();
    let root_classes = format!(
        "{}{}",
        if s.reduced_motion { "p-reduced-motion " } else { "" },
        if !s.transparent { "p-solid" } else { "" }
    );
    let data_piu_theme = match s.matte_theme {
        settings::MatteTheme::Light => "light",
        settings::MatteTheme::Dark => "dark",
        settings::MatteTheme::System => {
            if settings::system_prefers_dark() {
                "dark"
            } else {
                "light"
            }
        }
    };
    let modal_open = s.modal != ModalKind::None;
    let heavy_modal = matches!(s.modal, ModalKind::Settings | ModalKind::About);
    let win_classes = format!(
        "p-windows{}{}{}",
        if s.connecting { " p-connecting" } else { "" },
        if modal_open { " is-modal-open" } else { "" },
        if heavy_modal { " is-heavy-modal" } else { "" },
    );
    let menu_open = s.menu_open;
    let toast = s.toast.clone();
    let toast_visible = s.toast_visible;
    let approval_pending = s.local_host.approval_id.is_some();
    drop(s);

    rsx! {
        style { "{PIULINK_THEME_CSS}" }
        div {
            id: "piulink-demo",
            class: "{root_classes}",
            "data-piu-theme": "{data_piu_theme}",
            tabindex: "-1",
            onclick: move |_| {
                if state.read().menu_open {
                    state.write().menu_open = false;
                }
            },
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    let has_modal = state.read().modal != ModalKind::None;
                    let has_menu = state.read().menu_open;
                    let connecting = state.read().connecting;
                    if has_modal {
                        let was_settings = state.read().modal == ModalKind::Settings;
                        {
                            let mut st = state.write();
                            if st.modal == ModalKind::AuthPrompt {
                                st.pending_prompt = None;
                            }
                            if matches!(st.modal, ModalKind::Settings | ModalKind::AuthPrompt) {
                                clear_host_passwords(&mut st);
                            }
                            st.modal = ModalKind::None;
                        }
                        if was_settings {
                            persist_draft_settings(state);
                        }
                    } else if has_menu {
                        state.write().menu_open = false;
                    } else if connecting {
                        state.write().cancel_active_work();
                        announce(state, "已取消连接");
                    }
                }
            },
            div { id: "p-stage",
                div { class: "p-wallpaper", "aria-hidden": "true",
                    div { class: "p-wallpaper-fold p-fold-cool" }
                    div { class: "p-wallpaper-fold p-fold-light" }
                    div { class: "p-wallpaper-fold p-fold-warm" }
                }
                section { id: "p-window", class: "{win_classes}", "aria-label": "PiuLink",
                    header {
                        id: "p-titlebar",
                        onmousedown: move |_| {
                            window().drag();
                        },
                        ondoubleclick: move |_| {
                            let win = window();
                            win.set_maximized(!win.is_maximized());
                        },
                        div { class: "p-brand-wrap",
                            button {
                                r#type: "button",
                                class: "p-brand-btn",
                                "aria-label": "关于 PiuLink · 开源与交流",
                                onmousedown: move |e| e.stop_propagation(),
                                ondoubleclick: move |e| e.stop_propagation(),
                                onclick: move |e| {
                                    e.stop_propagation();
                                    let mut st = state.write();
                                    st.menu_open = false;
                                    st.modal = ModalKind::About;
                                },
                                span { class: "p-brand-icon",
                                    PiuLinkMark { size: 17 }
                                }
                                span { "PiuLink" }
                                span { class: "p-brand-tag", "开源 · 关于" }
                            }
                            if approval_pending {
                                span { class: "p-badge p-badge-warn", "有待批准的本机连接" }
                            }
                        }
                        div {
                            class: "p-topbar-right",
                            onmousedown: move |e| e.stop_propagation(),
                            ondoubleclick: move |e| e.stop_propagation(),
                            div { class: "p-topbar-actions has-window-controls",
                                button {
                                    r#type: "button",
                                    class: "p-btn p-ghost",
                                    "data-act": "new",
                                    onclick: move |_| {
                                        let mut st = state.write();
                                        st.new_addr_error.clear();
                                        st.menu_open = false;
                                        st.modal = ModalKind::NewConnection;
                                    },
                                    Icon { kind: IconKind::Plus, size: 15 }
                                    span { "新连接" }
                                }
                                div { class: "p-settings-split",
                                    button {
                                        r#type: "button",
                                        class: "p-settings-trigger",
                                        "data-act": "settings",
                                        "aria-label": "设置",
                                        onclick: move |_| {
                                            {
                                                let mut st = state.write();
                                                st.menu_open = false;
                                                st.sync_draft_from_selected();
                                                st.settings_tab = SettingsTab::Stream;
                                                st.modal = ModalKind::Settings;
                                            }
                                            spawn_probe_host_codecs(state);
                                        },
                                        Icon { kind: IconKind::Settings2, size: 15 }
                                        span { "设置" }
                                        Icon { kind: IconKind::ChevronDown, size: 13 }
                                    }
                                    div { class: "p-settings-popover",
                                        button {
                                            r#type: "button",
                                            class: "p-settings-pop-item",
                                            onclick: move |_| {
                                                {
                                                    let mut st = state.write();
                                                    st.menu_open = false;
                                                    st.sync_draft_from_selected();
                                                    st.settings_scope = SettingsScope::Client;
                                                    st.settings_tab = SettingsTab::Stream;
                                                    st.modal = ModalKind::Settings;
                                                }
                                                spawn_probe_host_codecs(state);
                                            },
                                            Icon { kind: IconKind::Monitor, size: 16 }
                                            span {
                                                strong { "客户端设置" }
                                                small { "画面、高级连接端口与外观" }
                                            }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "p-settings-pop-item",
                                            onclick: move |_| {
                                                {
                                                    let mut st = state.write();
                                                    st.menu_open = false;
                                                    st.settings_scope = SettingsScope::Host;
                                                    st.auth_devices_error.clear();
                                                    st.host_pwd_error.clear();
                                                    st.host_port_error.clear();
                                                    st.modal = ModalKind::Settings;
                                                }
                                                spawn_load_authorized_devices(state);
                                                spawn_load_host_languages(state);
                                            },
                                            Icon { kind: IconKind::Shield, size: 16 }
                                            span {
                                                strong { "被控端设置" }
                                                small { "连接密码、公网直连与授权设备" }
                                            }
                                        }
                                    }
                                }
                            }
                            div {
                                class: "p-window-controls",
                                onclick: move |e| e.stop_propagation(),
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    "aria-label": "最小化",
                                    onclick: move |_| {
                                        window().set_minimized(true);
                                    },
                                    Icon { kind: IconKind::Minus, size: 16 }
                                }
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    "aria-label": "最大化或还原",
                                    onclick: move |_| {
                                        let win = window();
                                        win.set_maximized(!win.is_maximized());
                                    },
                                    Icon { kind: IconKind::Square, size: 14 }
                                }
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    "aria-label": "关闭",
                                    onclick: move |_| {
                                        state.write().cancel_active_work();
                                        state.write().stop_receiver();
                                        state.write().disconnect_ssh();
                                        window().close();
                                    },
                                    Icon { kind: IconKind::X, size: 16 }
                                }
                            }
                        }
                    }

                    main { id: "p-home",
                        HomeContent { state }
                        HomeFooterBar { state }
                        div { class: "p-home-skill-hint",
                            span { "遇到问题了？用 AI 导出诊断 Skill 试着自己解决一下（上传日志前会先征求同意并供检查隐私）" }
                            button {
                                r#type: "button",
                                class: "p-home-skill-link",
                                title: "导出便携式 AI 诊断 Skill 包 (piulink-diagnose-skill.zip)",
                                onclick: move |_| trigger_export_skill(state),
                                "导出诊断 Skill"
                            }
                        }
                    }

                    if modal_open {
                        ModalOverlay { state }
                    }

                    if menu_open {
                        ContextMenu { state }
                    }

                    div {
                        id: "p-toast",
                        class: if toast_visible { "is-visible" } else { "" },
                        role: "status",
                        "aria-live": "polite",
                        hidden: !toast_visible,
                        "{toast}"
                    }
                }
            }
        }
    }
}

#[component]
fn DeviceArt() -> Element {
    rsx! {
        div { class: "p-device-art", "aria-hidden": "true",
            div { class: "p-display-object",
                div { class: "p-glass-screen" }
                div { class: "p-glass-neck" }
                div { class: "p-glass-foot" }
            }
        }
    }
}

#[component]
fn HomeContent(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let active = s.selected_device().cloned();
    let others: Vec<Device> = active
        .as_ref()
        .map(|d| {
            s.devices
                .iter()
                .filter(|x| x.target() != d.target())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let connecting = s.connecting;
    let busy = s.busy;
    let progress = s.progress;
    let connection_text = s.connection_text.clone();
    let error = s.error.clone();
    drop(s);

    let progress_pct = active.as_ref().map(|_| (progress * 100.0).round() as i32).unwrap_or(0);
    let progress_style = format!("transform: scaleX({progress});");
    let total_devices = usize::from(active.is_some()) + others.len();
    let shell_class = if total_devices <= 3 {
        "p-home-shell is-few-devices"
    } else {
        "p-home-shell is-many-devices"
    };
    let others_grid_class = if others.len() > 6 {
        "p-device-grid is-compact"
    } else {
        "p-device-grid"
    };

    let _ = (progress_pct, &progress_style, shell_class, others_grid_class);
    rsx! {
        div { id: "p-home-content",
            div { class: "p-home-shell", style: "max-width: 980px; margin: 0 auto;",
                { render_desk_connect_panel(state, active.clone(), others.clone(), connecting, &connection_text, &error) }
            }
        }
    }
}

#[component]
fn HomeHostCard(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let exe_path = s.exe_path.clone();
    let host = s.local_host.clone();
    let busy = s.local_host_busy;
    let err = s.local_host_error.clone();
    let copied = s.invite_copied;
    drop(s);

    let exe_toggle = exe_path.clone();
    let exe_rotate = exe_path.clone();
    let exe_approve = exe_path;
    let invite_on = host.enabled || host.link.is_some();
    let link_text = host.link.as_ref().map(|l| (**l).clone());
    let inline_qr_svg = link_text.as_deref().and_then(|l| qr_svg_markup_sized(l, 128));
    let header_sub = if !host.installed {
        "未检测到本机被控组件。"
    } else if host.link.is_some() {
        "邀请已开启，可随时查看或刷新。"
    } else if host.enabled {
        "正在生成二维码与邀请链接…"
    } else {
        "开启邀请，分享二维码或链接。"
    };

    rsx! {
        aside { class: "p-host-home-card", "aria-label": "接收连接",
            div {
                div { class: "p-host-home-head",
                    h2 { "接收连接" }
                    small { class: "p-host-sub", "{header_sub}" }
                }

                if let (Some(aid), Some(alabel)) = (host.approval_id, host.approval_label.clone()) {
                    div { class: "p-banner", style: "margin: 10px 0 0;",
                        Icon { kind: IconKind::Shield, size: 16 }
                        span { strong { "连接请求：{alabel}" } }
                        button {
                            r#type: "button",
                            class: "p-btn p-primary",
                            disabled: busy,
                            title: String::from(if busy { "当前有其他操作正在进行" } else { "允许此设备连接本机" }),
                            onclick: move |_| {
                                state.write().local_host_busy = true;
                                let exe = exe_approve.clone();
                                let tx = state.read().tx.clone();
                                std::thread::spawn(move || {
                                    let stop = AtomicBool::new(false);
                                    let result = settings::approve_local_request(&exe, aid, &stop);
                                    let _ = tx.send(UiEvent::LocalInviteUpdated {
                                        result,
                                        notice: "已批准该设备连接本机",
                                    });
                                });
                            },
                            "允许"
                        }
                    }
                }

                if !err.is_empty() {
                    p { class: "p-form-error", style: "margin-top: 8px;", "{err}" }
                }

                div { class: "p-host-toggle-row",
                    strong { "开启邀请" }
                    for _k in [format!("home-inv-{}-{}", host.enabled, busy)] {
                        {
                            let exe_t = exe_toggle.clone();
                            rsx! {
                                input {
                                    key: "{_k}",
                                    class: "p-switch",
                                    r#type: "checkbox",
                                    "aria-label": "开启邀请",
                                    disabled: busy || !host.installed,
                                    title: String::from(if !host.installed { "请先安装本机 Host 服务" } else if busy { "当前有其他操作正在进行" } else { "切换远程邀请开关" }),
                                    checked: host.enabled,
                                    onchange: move |e| {
                                        let turn_on = e.checked();
                                        if turn_on && !host.ready {
                                            if let Some(host_exe) = host_executable(&exe_t).filter(|p| p.is_file()) {
                                                let mut cmd = std::process::Command::new(&host_exe);
                                                if let Some(parent) = host_exe.parent() {
                                                    cmd.current_dir(parent);
                                                }
                                                let _ = cmd.arg("--silent").spawn();
                                            }
                                        }
                                        {
                                            let mut st = state.write();
                                            st.local_host_busy = true;
                                            st.invite_copied = false;
                                        }
                                        let exe = exe_t.clone();
                                        let tx = state.read().tx.clone();
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let (result, notice) = if turn_on {
                                                (settings::enable_local_invite(&exe, &stop), "已开启并生成邀请二维码")
                                            } else {
                                                (settings::disable_local_invite(&exe, &stop), "已关闭本机邀请链接")
                                            };
                                            let _ = tx.send(UiEvent::LocalInviteUpdated { result, notice });
                                        });
                                    },
                                }
                            }
                        }
                    }
                }
                if invite_on {
                    div { class: "p-invite-inline",
                        if let Some(svg) = inline_qr_svg.as_ref() {
                            div { class: "p-qr-inline-frame", dangerous_inner_html: "{svg}" }
                        } else {
                            div { class: "p-qr-inline-wait",
                                Icon { kind: IconKind::LoaderCircle, size: 22, class: "p-spinner" }
                                span { "正在生成二维码…" }
                            }
                        }
                        if let Some(link) = link_text.clone() {
                            div { class: "p-invite-inline-actions",
                                button {
                                    r#type: "button",
                                    class: "p-btn p-primary p-compact-pill",
                                    onclick: move |_| {
                                        if copy_text(&link) {
                                            state.write().invite_copied = true;
                                            announce(state, "已复制本机邀请链接");
                                        }
                                    },
                                    Icon { kind: if copied { IconKind::CircleCheck } else { IconKind::Copy }, size: 14 }
                                    span { if copied { "已复制" } else { "复制邀请链接" } }
                                }
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    title: "刷新二维码",
                                    "aria-label": "刷新二维码",
                                    disabled: busy || !host.ready,
                                    onclick: move |_| {
                                        state.write().local_host_busy = true;
                                        state.write().invite_copied = false;
                                        let exe = exe_rotate.clone();
                                        let tx = state.read().tx.clone();
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let result = settings::rotate_local_invite(&exe, &stop);
                                            let _ = tx.send(UiEvent::LocalInviteUpdated {
                                                result,
                                                notice: "已更换全新二维码与邀请链接",
                                            });
                                        });
                                    },
                                    Icon { kind: IconKind::RefreshCw, size: 14 }
                                }
                            }
                        }
                    }
                    div { class: "p-invite-view-wrap",
                        button {
                            r#type: "button",
                            class: "p-invite-view-pill",
                            onclick: move |_| {
                                let mut st = state.write();
                                st.invite_copied = false;
                                st.modal = ModalKind::HostInviteQr;
                            },
                            Icon { kind: IconKind::QrCode, size: 15 }
                            span { "查看邀请" }
                        }
                    }
                }
            }

            div { class: "p-host-footer-rows",
                button {
                    r#type: "button",
                    class: "p-host-row-btn",
                    onclick: move |_| {
                        {
                            let mut st = state.write();
                            st.settings_scope = SettingsScope::Host;
                            st.host_tab = HostSettingsTab::Security;
                            st.auth_devices_error.clear();
                            st.host_pwd_error.clear();
                            st.host_port_error.clear();
                            st.modal = ModalKind::Settings;
                        }
                        spawn_load_authorized_devices(state);
                        spawn_load_host_languages(state);
                    },
                    Icon { kind: IconKind::Shield, size: 16 }
                    span { "连接设置" }
                    Icon { kind: IconKind::ChevronRight, size: 15 }
                }
            }
        }
    }
}

#[component]
fn HomeFooterBar(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let status_text = if s.connecting && !s.connection_text.is_empty() {
        s.connection_text.clone()
    } else if !s.error.is_empty() {
        format!("连接异常：{}", s.error)
    } else if s.local_host.ready {
        format!(
            "客户端与被控端已就绪 · 默认端口 {}",
            crate::devices::DEFAULT_PORT
        )
    } else {
        format!(
            "客户端与被控端一体化工作台 · 默认端口 {}",
            crate::devices::DEFAULT_PORT
        )
    };
    drop(s);
    rsx! {
        footer { class: "p-footer-bar",
            span { class: "p-note", style: "margin-top: 0;", "{status_text}" }
            div { class: "p-community-strip",
                button {
                    r#type: "button",
                    class: "p-community-pill",
                    onclick: move |_| open_external_url(URL_GITHUB_REPO),
                    Icon { kind: IconKind::Github, size: 14 }
                    span { "GitHub 开源" }
                }
                button {
                    r#type: "button",
                    class: "p-community-pill",
                    onclick: move |_| open_external_url(URL_QQ_GROUP),
                    Icon { kind: IconKind::MessageCircle, size: 14 }
                    span { "BUG 反馈群" }
                }
                button {
                    r#type: "button",
                    class: "p-community-pill is-accent",
                    onclick: move |_| {
                        let mut st = state.write();
                        st.menu_open = false;
                        st.modal = ModalKind::About;
                    },
                    Icon { kind: IconKind::Sparkles, size: 14 }
                    span { "博客与社媒" }
                }
                button {
                    r#type: "button",
                    class: "p-community-pill",
                    title: "查看脱敏诊断摘要并上传日志反馈",
                    onclick: move |_| {
                        let tx = {
                            let mut st = state.write();
                            st.menu_open = false;
                            st.settings_scope = SettingsScope::Client;
                            st.settings_tab = SettingsTab::Diagnostics;
                            st.diag_confirm_open = false;
                            st.diag_result.clear();
                            st.logs_loading = true;
                            st.modal = ModalKind::Settings;
                            st.tx.clone()
                        };
                        std::thread::spawn(move || {
                            let _ = tx.send(UiEvent::LogsLoaded(settings::load_logs()));
                        });
                    },
                    Icon { kind: IconKind::Upload, size: 14 }
                    span { "上传日志反馈" }
                }
                button {
                    r#type: "button",
                    class: "p-community-pill p-skill-export-btn",
                    title: "导出便携式 AI 诊断 Skill 包 (piulink-diagnose-skill.zip)",
                    onclick: move |_| trigger_export_skill(state),
                    Icon { kind: IconKind::ArrowDownToLine, size: 14 }
                    span { "导出诊断 Skill" }
                }
            }
        }
    }
}

#[component]
fn DeviceRow(
    mut state: Signal<MatteUiState>,
    target: String,
    name: String,
) -> Element {
    let target_sel = target.clone();
    let target_menu = target;
    let dev_name = name.clone();
    rsx! {
        div { class: "p-device-card",
            button {
                r#type: "button",
                class: "p-device-main",
                oncontextmenu: move |e| {
                    e.prevent_default();
                    let coords = e.data().client_coordinates();
                    open_device_menu(state, target_menu.clone(), coords.x, coords.y);
                },
                onclick: move |_| {
                    {
                        let mut st = state.write();
                        st.selected_id = target_sel.clone();
                        st.error.clear();
                        st.sync_draft_from_selected();
                    }
                    let dev_name_r = dev_name.clone();
                    spawn_background_receiver(state, target_sel.clone(), dev_name_r);
                },
                Icon { kind: IconKind::Monitor, size: 18 }
                span { class: "p-device-name", "{name}" }
                Icon { kind: IconKind::ChevronRight, size: 15, class: "p-device-chevron" }
            }
        }
    }
}

fn open_device_menu(mut state: Signal<MatteUiState>, target: String, click_x: f64, click_y: f64) {
    let mut st = state.write();
    if st.menu_open && st.selected_id == target {
        st.menu_open = false;
        return;
    }
    st.selected_id = target;
    st.sync_draft_from_selected();
    st.menu_pos = (
        (click_x - 200.0).max(16.0),
        (click_y + 10.0).clamp(56.0, 420.0),
    );
    st.menu_open = true;
}

#[component]
fn ContextMenu(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let dev = s.selected_device().cloned();
    let (mx, my) = s.menu_pos;
    let menu_style = format!("left: {mx:.0}px; top: {my:.0}px; right: auto;");
    drop(s);
    let Some(dev) = dev else {
        return rsx! {};
    };
    let target = dev.target().to_owned();
    let t_apps = target.clone();
    let t_disp = target.clone();
    let t_wake = target.clone();
    let dev_id_opt = dev.id.clone();
    let dev_id_ssh = dev.id.clone();
    let edit_name = dev.name.clone();
    let edit_addr = dev.address.clone();
    let ssh_addr = dev.address.clone();
    let ssh_target = target.clone();

    rsx! {
        div {
            id: "p-context",
            class: "is-open",
            style: "{menu_style}",
            role: "menu",
            "aria-label": "设备操作",
            onclick: move |e| e.stop_propagation(),
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    if !st.busy {
                        st.app_filter = AppFilter::All;
                        st.app_search.clear();
                    }
                    drop(st);
                    spawn_action(state, Action::Apps(t_apps.clone()), "正在读取远端应用…");
                },
                Icon { kind: IconKind::LayoutGrid, size: 16 }
                span { "打开应用列表" }
            }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    st.edit_name_input = edit_name.clone();
                    st.edit_addr_input = edit_addr.clone();
                    st.edit_error.clear();
                    st.modal = ModalKind::EditDevice;
                },
                Icon { kind: IconKind::Pencil, size: 16 }
                span { "编辑名称与地址" }
            }
            if dev_id_opt.is_some() {
                button {
                    r#type: "button",
                    role: "menuitem",
                    class: "p-menu-item",
                    onclick: move |_| {
                        let mut st = state.write();
                        st.menu_open = false;
                        st.edit_unlock_input.zeroize();
                        st.edit_error.clear();
                        st.modal = ModalKind::UnlockCredential;
                    },
                    Icon { kind: IconKind::KeyRound, size: 16 }
                    span {
                        if dev.has_unlock_credential {
                            "锁屏自动解锁密码（已保存）"
                        } else {
                            "锁屏自动解锁密码"
                        }
                    }
                }
            }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    drop(st);
                    spawn_action(state, Action::Displays(t_disp.clone()), "正在读取显示器列表…");
                },
                Icon { kind: IconKind::Monitor, size: 16 }
                span { "显示器列表" }
            }
            if let Some(pid) = dev_id_opt.clone() {
                button {
                    r#type: "button",
                    role: "menuitem",
                    class: "p-menu-item",
                    onclick: move |_| {
                        state.write().menu_open = false;
                        match routes::list(&pid) {
                            Ok((list, fixed)) => {
                                let mut st = state.write();
                                st.device_routes = list;
                                st.device_routes_fixed = fixed;
                                st.route_add_addr.clear();
                                st.route_add_label.clear();
                                st.route_rename_id = None;
                                st.modal = ModalKind::DeviceRoutes;
                            }
                            Err(err) => announce(state, err),
                        }
                    },
                    Icon { kind: IconKind::History, size: 16 }
                    span { "连接线路管理" }
                }
            }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    st.modal = ModalKind::Transfer;
                },
                Icon { kind: IconKind::Send, size: 16 }
                span { "发送文件" }
            }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    if !st.open_ssh_device(&ssh_target) {
                        return;
                    }
                    let host_fallback = crate::devices::Endpoint::parse_persisted(&ssh_addr)
                        .map(|endpoint| endpoint.host)
                        .unwrap_or_default();
                    if let Some(uid) = dev_id_ssh.as_deref().and_then(|v| Uuid::parse_str(v).ok()) {
                        if let Ok(Some(prof)) = ssh_store().and_then(|store| store.profile(uid)) {
                            st.ssh_host = prof.host().to_string();
                            st.ssh_port = prof.port().to_string();
                            st.ssh_user = prof.user().to_string();
                        } else {
                            st.ssh_host = host_fallback;
                            st.ssh_port = "22".to_string();
                            st.ssh_user = std::env::var("USERNAME").unwrap_or_default();
                        }
                    } else {
                        st.ssh_host = host_fallback;
                        st.ssh_port = "22".to_string();
                        st.ssh_user = std::env::var("USERNAME").unwrap_or_default();
                    }
                },
                Icon { kind: IconKind::Terminal, size: 16 }
                span { "SSH 终端" }
            }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item",
                onclick: move |_| {
                    state.write().menu_open = false;
                    spawn_action(state, Action::Wake(t_wake.clone()), "正在发送网络唤醒…");
                },
                Icon { kind: IconKind::Power, size: 16 }
                span { "网络唤醒" }
            }
            div { class: "p-menu-divider" }
            button {
                r#type: "button",
                role: "menuitem",
                class: "p-menu-item p-danger",
                onclick: move |_| {
                    let mut st = state.write();
                    st.menu_open = false;
                    st.modal = ModalKind::RemoveDeviceConfirm;
                },
                Icon { kind: IconKind::Trash2, size: 16 }
                span { "移除设备" }
            }
        }
    }
}

fn ssh_store() -> Result<SshStore, ssh::Error> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or(ssh::Error::Storage)?;
    let dir = PathBuf::from(local).join("ATIPiu Labs").join("PiuLink Client");
    Ok(SshStore::new(&dir))
}

#[component]
fn ModalOverlay(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let modal = s.modal.clone();
    let dev_name = s
        .selected_device()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "电脑".to_string());
    let wide_modal = matches!(
        modal,
        ModalKind::Settings
        | ModalKind::About
        | ModalKind::Ssh
        | ModalKind::Apps
        | ModalKind::DeviceRoutes
    );
    let qr_modal = matches!(modal, ModalKind::HostInviteQr);
    let modal_class = if qr_modal {
        "p-modal-qr"
    } else if wide_modal {
        "p-modal-wide"
    } else {
        ""
    };
    let title = match &modal {
        ModalKind::NewConnection => "新连接".to_string(),
        ModalKind::Discovered => "发现附近的电脑".to_string(),
        ModalKind::HistoryRoutes { retry_reason: Some(_), .. } => "选择历史线路重试".to_string(),
        ModalKind::HistoryRoutes { .. } => "连接历史路线".to_string(),
        ModalKind::DeviceRoutes => format!("{dev_name} · 连接线路"),
        ModalKind::EditDevice => "编辑名称与地址".to_string(),
        ModalKind::UnlockCredential => format!("{dev_name} · 锁屏自动解锁"),
        ModalKind::AuthPrompt => "连接授权".to_string(),
        ModalKind::Apps => format!("{dev_name} · 应用工作台"),
        ModalKind::Displays => format!("{dev_name} · 显示器"),
        ModalKind::Ssh => format!("{dev_name} · SSH 终端"),
        ModalKind::Transfer => format!("文件传输 · {dev_name}"),
        ModalKind::Settings => "设置".to_string(),
        ModalKind::About => "关于 PiuLink · 开源与交流".to_string(),
        ModalKind::RemoveDeviceConfirm => "移除设备？".to_string(),
        ModalKind::HostInviteQr => "邀请连接".to_string(),
        ModalKind::None => String::new(),
    };
    drop(s);

    rsx! {
        div {
            id: "p-overlay",
            class: "is-open",
            onclick: move |_| {
                let was_settings = state.read().modal == ModalKind::Settings;
                {
                    let mut st = state.write();
                    if st.modal == ModalKind::AuthPrompt {
                        st.pending_prompt = None;
                    }
                    if matches!(st.modal, ModalKind::Settings | ModalKind::AuthPrompt | ModalKind::UnlockCredential) {
                        clear_host_passwords(&mut st);
                    }
                    st.modal = ModalKind::None;
                }
                if was_settings {
                    persist_draft_settings(state);
                }
            },
            section {
                id: "p-modal",
                class: "{modal_class}",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "{title}",
                onclick: move |e| e.stop_propagation(),
                div { id: "p-modal-content",
                    div { class: "p-modal-head",
                        h2 { "{title}" }
                        button {
                            r#type: "button",
                            class: "p-icon-button",
                            "aria-label": "关闭面板",
                            onclick: move |_| {
                                let was_settings = state.read().modal == ModalKind::Settings;
                                {
                                    let mut st = state.write();
                                    if st.modal == ModalKind::AuthPrompt {
                                        st.pending_prompt = None;
                                    }
                                    if matches!(st.modal, ModalKind::Settings | ModalKind::AuthPrompt | ModalKind::UnlockCredential) {
                                        clear_host_passwords(&mut st);
                                    }
                                    st.modal = ModalKind::None;
                                }
                                if was_settings {
                                    persist_draft_settings(state);
                                }
                            },
                            Icon { kind: IconKind::X, size: 16 }
                        }
                    }
                    ModalBody { state, modal }
                }
            }
        }
    }
}

#[component]
fn ModalBody(mut state: Signal<MatteUiState>, modal: ModalKind) -> Element {
    match modal {
        ModalKind::NewConnection => render_new_connection_modal(state),
        ModalKind::Discovered => render_discovered_modal(state),
        ModalKind::HistoryRoutes {
            profile_filter,
            retry_reason,
        } => render_history_routes_modal(state, profile_filter, retry_reason),
        ModalKind::DeviceRoutes => render_device_routes_modal(state),
        ModalKind::EditDevice => render_edit_device_modal(state),
        ModalKind::UnlockCredential => render_unlock_credential_modal(state),
        ModalKind::AuthPrompt => render_auth_prompt_modal(state),
        ModalKind::Apps => render_apps_modal(state),
        ModalKind::Displays => render_displays_modal(state),
        ModalKind::Ssh => render_ssh_modal(state),
        ModalKind::Transfer => render_transfer_modal(state),
        ModalKind::Settings => render_settings_modal(state),
        ModalKind::About => render_about_modal(state),
        ModalKind::RemoveDeviceConfirm => render_remove_confirm_modal(state),
        ModalKind::HostInviteQr => render_host_invite_qr_modal(state),
        ModalKind::None => rsx! {},
    }
}

fn render_host_invite_qr_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let exe_path = s.exe_path.clone();
    let host = s.local_host.clone();
    let busy = s.local_host_busy;
    let err = s.local_host_error.clone();
    let copied = s.invite_copied;
    drop(s);

    let exe_rotate = exe_path;
    let machine_name = std::env::var("COMPUTERNAME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| format!("这台电脑 · {v}"))
        .unwrap_or_else(|| "这台电脑".to_string());
    let link_text = host.link.as_ref().map(|l| (**l).clone());
    let qr_svg = link_text.as_deref().and_then(|l| qr_svg_markup_sized(l, 180));

    rsx! {
        div { class: "p-modal-body",
            div { class: "p-qr-modal-stage",
                span { class: "p-qr-subtitle", "{machine_name}" }
                if let Some(svg) = qr_svg.as_ref() {
                    div { class: "p-qr-modal-frame", dangerous_inner_html: "{svg}" }
                } else {
                    div { class: "p-qr-modal-wait",
                        Icon { kind: IconKind::LoaderCircle, size: 28, class: "p-spinner" }
                        small { "正在生成二维码与邀请链接…" }
                    }
                }
                span { class: "p-qr-caption", "扫描二维码，或复制链接" }
                if let Some(link) = link_text {
                    div { class: "p-host-qr-actions",
                        button {
                            r#type: "button",
                            class: "p-btn p-primary",
                            onclick: move |_| {
                                if copy_text(&link) {
                                    state.write().invite_copied = true;
                                    announce(state, "已复制本机邀请链接");
                                }
                            },
                            Icon { kind: if copied { IconKind::CircleCheck } else { IconKind::Copy }, size: 15 }
                            span { if copied { "已复制" } else { "复制邀请链接" } }
                        }
                        div { class: "p-host-qr-secondary-row",
                            button {
                                r#type: "button",
                                class: "p-btn p-ghost",
                                disabled: busy || !host.ready,
                                title: String::from(if !host.ready { "本机 Host 服务未就绪" } else if busy { "当前有其他操作正在进行" } else { "生成新的邀请二维码与链接" }),
                                onclick: move |_| {
                                    state.write().local_host_busy = true;
                                    state.write().invite_copied = false;
                                    let exe = exe_rotate.clone();
                                    let tx = state.read().tx.clone();
                                    std::thread::spawn(move || {
                                        let stop = AtomicBool::new(false);
                                        let result = settings::rotate_local_invite(&exe, &stop);
                                        let _ = tx.send(UiEvent::LocalInviteUpdated {
                                            result,
                                            notice: "已更换全新二维码与邀请链接",
                                        });
                                    });
                                },
                                Icon { kind: IconKind::RefreshCw, size: 14 }
                                span { "刷新二维码" }
                            }
                        }
                    }
                } else {
                    p { class: "p-note", style: "margin-top: 0; text-align: center;", "正在登记本机连接地址，请稍候…" }
                }
                if !err.is_empty() {
                    p { class: "p-form-error", "{err}" }
                }
                p { class: "p-qr-footer-note", "关闭邀请后，此链接失效。关闭此窗口不会停用当前邀请。" }
            }
        }
    }
}

fn derive_device_name(name_input: &str, addr: &str) -> String {
    let trimmed = name_input.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if addr.contains("://") {
        "受邀电脑".to_string()
    } else {
        crate::devices::Endpoint::parse_persisted(addr)
            .map(|endpoint| endpoint.host)
            .unwrap_or_else(|_| "新电脑".to_owned())
    }
}

fn combine_host_and_port(host: &str, port: &str) -> String {
    let host = host.trim();
    let port = port.trim();
    if port.is_empty() || host.contains("://") {
        return host.to_string();
    }
    if host.starts_with('[') {
        if host.contains("]:") {
            return host.to_string();
        }
        return format!("{host}:{port}");
    }
    if host.matches(':').count() == 1 {
        return host.to_string();
    }
    if host.contains(':') {
        return format!("[{host}]:{port}");
    }
    format!("{host}:{port}")
}

/// 渲染参考 nnDesk 设计的极简快速连接主页面：
/// 1. 顶部横贯卡片「连接远端设备」（ID + 密码 + 发起连接）
/// 2. 左下卡片「本机协助凭证」（9 位设备 ID + 临时密码 + 一键复制，无二维码/固定密码/接收开关）
/// 3. 右下卡片「我的设备与局域网发现」（列表直连 + 一键扫描局域网）
/// 参数：state - 主界面状态信号；active - 最近使用设备；others - 其余已保存设备；connecting - 是否正在连接；connection_text - 连接状态文本；error - 当前错误提示
/// 返回：Dioxus UI Element
fn render_desk_connect_panel(
    mut state: Signal<MatteUiState>,
    active: Option<Device>,
    others: Vec<Device>,
    connecting: bool,
    connection_text: &str,
    error: &str,
) -> Element {
    let s = state.read();
    let host = s.local_host.clone();
    let host_busy = s.local_host_busy;
    let busy = s.busy;
    let exe_path = s.exe_path.clone();
    let show_temp = s.home_show_temp_pwd;
    let remote_id_val = s.home_remote_id.clone();
    let remote_pwd_val = s.home_remote_pwd.clone();
    let remote_err = s.home_remote_err.clone();
    drop(s);

    // 1. 整理本机 9 位设备 ID、临时密码与连接状态
    let formatted_id = host
        .device_id
        .as_deref()
        .map(piulink_tunnel::device_id::format_device_id)
        .unwrap_or_else(|| {
            if !host.installed {
                "未安装被控组件".to_string()
            } else if !host.enabled {
                "已在设置中关闭被控".to_string()
            } else {
                "正在向服务器注册…".to_string()
            }
        });
    let raw_id_copy = host.device_id.clone().unwrap_or_default();
    let temp_pwd_copy = host.temp_password.clone();
    let temp_pwd_display = if host.temp_password.is_empty() {
        "------".to_string()
    } else if show_temp {
        host.temp_password.clone()
    } else {
        "••• •••".to_string()
    };
    let share_bundle = if !raw_id_copy.is_empty() && !temp_pwd_copy.is_empty() {
        format!("设备 ID: {}\n临时密码: {}", formatted_id, temp_pwd_copy)
    } else {
        String::new()
    };
    let status_dot = if !host.enabled {
        "已暂停接入"
    } else if host.relay_enabled {
        "● P2P 就绪 · 中继已连"
    } else {
        "● 局域网 / P2P 就绪"
    };
    let exe_refresh = exe_path;

    // 2. 合并已保存设备用于右下卡片展示
    let mut all_devices = Vec::new();
    if let Some(first) = active {
        all_devices.push(first);
    }
    all_devices.extend(others);

    rsx! {
        div { style: "display: flex; flex-direction: column; gap: 16px; padding: 6px 2px 18px;",
            // 顶部页面标题
            div {
                h1 { style: "margin: 0; font-size: 24px; font-weight: 700;", "快速连接" }
                p { class: "p-note", style: "margin: 4px 0 0; font-size: 13px;", "端到端加密 P2P 直连，打洞失败自动降级云端加密中继" }
            }

            // 顶部横贯大卡：连接远端设备
            section {
                class: "p-hero-card",
                style: "padding: 18px 20px; display: flex; flex-direction: column; gap: 12px;",
                div { style: "display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap;",
                    div { style: "display: flex; align-items: center; gap: 8px;",
                        Icon { kind: IconKind::Link2, size: 17 }
                        strong { style: "font-size: 15px;", "连接远端设备" }
                    }
                    span { class: "p-note", style: "margin: 0; font-size: 12px;", "输入 9 位设备 ID 与密码即可直连或中继" }
                }
                form {
                    style: "display: flex; align-items: center; gap: 10px; flex-wrap: wrap;",
                    onsubmit: move |e| {
                        e.prevent_default();
                        let (id_raw, pwd_raw, svc_raw) = {
                            let st = state.read();
                            (
                                st.home_remote_id.trim().to_string(),
                                st.home_remote_pwd.trim().to_string(),
                                st.new_server_url.trim().to_string(),
                            )
                        };
                        let clean_id = match piulink_tunnel::device_id::normalize_device_id(&id_raw) {
                            Ok(v) => v,
                            Err(msg) => {
                                state.write().home_remote_err = msg;
                                return;
                            }
                        };
                        if pwd_raw.is_empty() {
                            state.write().home_remote_err = "请输入连接密码（固定密码或临时密码）。".to_string();
                            return;
                        }
                        state.write().home_remote_err.clear();
                        let combined = if !svc_raw.is_empty() {
                            format!("id:{clean_id}:{pwd_raw}@{svc_raw}")
                        } else {
                            format!("id:{clean_id}:{pwd_raw}")
                        };
                        let name = format!("设备 {}", piulink_tunnel::device_id::format_device_id(&clean_id));
                        spawn_action(state, Action::Save(name, combined), "正在连接远端设备…");
                    },
                    input {
                        class: "p-field",
                        style: "flex: 1; min-width: 240px;",
                        autocomplete: "off",
                        placeholder: "输入对端 9 位设备 ID（例如 384 912 605）",
                        value: "{remote_id_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.home_remote_id = e.value();
                            st.home_remote_err.clear();
                        },
                    }
                    input {
                        class: "p-field",
                        r#type: "password",
                        style: "width: 180px;",
                        autocomplete: "off",
                        placeholder: "连接密码",
                        value: "{remote_pwd_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.home_remote_pwd = e.value();
                            st.home_remote_err.clear();
                        },
                    }
                    button {
                        r#type: "submit",
                        class: "p-btn p-primary",
                        style: "min-width: 104px;",
                        disabled: busy || remote_id_val.trim().is_empty() || remote_pwd_val.trim().is_empty(),
                        if connecting {
                            if connection_text.is_empty() { "连接中…" } else { "{connection_text}" }
                        } else if busy {
                            "处理中…"
                        } else {
                            "发起连接"
                        }
                    }
                    if connecting || busy {
                        button {
                            r#type: "button",
                            class: "p-btn p-ghost",
                            onclick: move |_| {
                                state.write().cancel_active_work();
                                announce(state, "已取消当前操作");
                            },
                            "取消"
                        }
                    }
                }
                if !remote_err.is_empty() {
                    p { class: "p-form-error", style: "margin: 0;", role: "alert", "{remote_err}" }
                }
                if !error.is_empty() {
                    div { class: "p-banner p-error", style: "margin: 0;", role: "alert",
                        Icon { kind: IconKind::CircleAlert, size: 15 }
                        span { "{error}" }
                    }
                }
            }

            // 下方左右双卡
            div { style: "display: grid; grid-template-columns: repeat(auto-fit, minmax(310px, 1fr)); gap: 16px;",
                // 左下卡：本机协助凭证（仅展示 ID、临时密码与一键复制，固定密码和开关全部放在设置页）
                section {
                    class: "p-hero-card",
                    style: "padding: 18px 20px; display: flex; flex-direction: column; gap: 14px;",
                    div { style: "display: flex; align-items: center; justify-content: space-between; gap: 8px;",
                        div { style: "display: flex; align-items: center; gap: 8px;",
                            strong { style: "font-size: 15px;", "本机协助凭证" }
                            span {
                                style: "font-size: 11px; padding: 2px 8px; border-radius: 999px; background: rgba(59,130,246,0.12); color: #3b82f6;",
                                if host.enabled { "可被接入" } else { "已关闭" }
                            }
                        }
                        span {
                            style: "font-size: 12px; color: #16a34a;",
                            "{status_dot}"
                        }
                    }

                    // 本机 9 位设备 ID
                    div { style: "display: flex; flex-direction: column; gap: 6px;",
                        span { class: "p-note", style: "margin: 0; font-size: 12px;", "本机设备 ID" }
                        div { style: "display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 10px 14px; border-radius: 10px; background: rgba(128,128,128,0.08);",
                            strong { style: "font-size: 20px; letter-spacing: 1.5px;", "{formatted_id}" }
                            button {
                                r#type: "button",
                                class: "p-icon-button",
                                title: "复制 9 位设备 ID",
                                disabled: raw_id_copy.is_empty(),
                                onclick: move |_| {
                                    if copy_text(&raw_id_copy) {
                                        announce(state, "已复制本机 9 位设备 ID");
                                    }
                                },
                                Icon { kind: IconKind::Copy, size: 15 }
                            }
                        }
                    }

                    // 临时密码（支持显示/隐藏、复制、刷新）
                    div { style: "display: flex; flex-direction: column; gap: 6px;",
                        div { style: "display: flex; align-items: center; justify-content: space-between;",
                            span { class: "p-note", style: "margin: 0; font-size: 12px;", "临时密码" }
                            span { class: "p-note", style: "margin: 0; font-size: 11px;", "固定密码可在右上角设置中配置" }
                        }
                        div { style: "display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 10px 14px; border-radius: 10px; background: rgba(128,128,128,0.08);",
                            strong { style: "font-size: 18px; letter-spacing: 2px;", "{temp_pwd_display}" }
                            div { style: "display: flex; align-items: center; gap: 4px;",
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    title: "复制临时密码",
                                    disabled: temp_pwd_copy.is_empty(),
                                    onclick: move |_| {
                                        if copy_text(&temp_pwd_copy) {
                                            announce(state, "已复制临时密码");
                                        }
                                    },
                                    Icon { kind: IconKind::Copy, size: 15 }
                                }
                                button {
                                    r#type: "button",
                                    class: "p-btn p-ghost p-compact-pill",
                                    style: "padding: 2px 8px; font-size: 12px;",
                                    onclick: move |_| {
                                        let mut st = state.write();
                                        st.home_show_temp_pwd = !st.home_show_temp_pwd;
                                    },
                                    if show_temp { "隐藏" } else { "显示" }
                                }
                                button {
                                    r#type: "button",
                                    class: "p-icon-button",
                                    title: "刷新临时密码",
                                    disabled: host_busy || !host.installed,
                                    onclick: move |_| {
                                        state.write().local_host_busy = true;
                                        let exe = exe_refresh.clone();
                                        let tx = state.read().tx.clone();
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let result = settings::refresh_local_temp_password(&exe, &stop);
                                            let _ = tx.send(UiEvent::LocalInviteUpdated {
                                                result,
                                                notice: "已刷新本机临时密码",
                                            });
                                        });
                                    },
                                    Icon { kind: IconKind::RotateCw, size: 15 }
                                }
                            }
                        }
                    }

                    // 底部通栏：一键复制 ID 与临时密码
                    button {
                        r#type: "button",
                        class: "p-btn p-secondary",
                        style: "width: 100%; justify-content: center;",
                        disabled: share_bundle.is_empty(),
                        onclick: move |_| {
                            if copy_text(&share_bundle) {
                                announce(state, "已复制本机设备 ID 与临时密码");
                            }
                        },
                        "复制 ID 与临时密码"
                    }
                }

                // 右下卡：我的设备与局域网发现
                section {
                    class: "p-hero-card",
                    style: "padding: 18px 20px; display: flex; flex-direction: column; gap: 12px;",
                    div { style: "display: flex; align-items: center; justify-content: space-between; gap: 8px;",
                        div { style: "display: flex; align-items: center; gap: 8px;",
                            strong { style: "font-size: 15px;", "我的设备" }
                            span {
                                style: "font-size: 11px; padding: 2px 8px; border-radius: 999px; background: rgba(59,130,246,0.12); color: #3b82f6;",
                                "{all_devices.len()} 台"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-ghost p-compact-pill",
                            disabled: busy,
                            onclick: move |_| {
                                let mut st = state.write();
                                st.discovered.clear();
                                st.modal = ModalKind::Discovered;
                                drop(st);
                                spawn_action(state, Action::Discover, "正在局域网发现电脑…");
                            },
                            "扫描局域网"
                        }
                    }
                    if all_devices.is_empty() {
                        div { style: "flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center; padding: 24px 10px;",
                            p { class: "p-note", style: "margin: 0;", "暂无已保存设备" }
                            p { class: "p-note", style: "margin: 6px 0 0; font-size: 12px;", "在上方输入 9 位设备 ID 与密码发起连接，或点击右上角扫描局域网。" }
                        }
                    } else {
                        div { style: "display: flex; flex-direction: column; gap: 8px; max-height: 220px; overflow-y: auto;",
                            for item in all_devices {
                                {
                                    let target = item.target().to_owned();
                                    let target_menu = target.clone();
                                    let dev_name = item.name.clone();
                                    rsx! {
                                        div { style: "display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 10px 12px; border-radius: 10px; background: rgba(128,128,128,0.06);",
                                            div { style: "min-width: 0; flex: 1;",
                                                div { style: "font-weight: 600; font-size: 13.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;", "{dev_name}" }
                                            }
                                            div { style: "display: flex; align-items: center; gap: 6px;",
                                                button {
                                                    r#type: "button",
                                                    class: "p-btn p-secondary p-compact-pill",
                                                    disabled: busy,
                                                    onclick: move |_| {
                                                        start_stream(state, target.clone(), "Desktop".to_string(), None, None);
                                                    },
                                                    "连接"
                                                }
                                                button {
                                                    r#type: "button",
                                                    class: "p-icon-button",
                                                    title: "更多操作",
                                                    onclick: move |e| {
                                                        e.stop_propagation();
                                                        let coords = e.data().client_coordinates();
                                                        open_device_menu(state, target_menu.clone(), coords.x, coords.y);
                                                    },
                                                    Icon { kind: IconKind::Ellipsis, size: 15 }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 读取用户本地保存的自建服务器地址（支持纯 IP），未保存时尝试环境变量
/// 返回：服务器地址文本
fn load_personal_server_url() -> String {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let path = std::path::PathBuf::from(local).join("PiuLink").join("personal-server.txt");
        if let Ok(text) = std::fs::read_to_string(path) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    std::env::var("PIULINK_SERVICE_BASE").unwrap_or_default()
}

/// 将用户输入的自建服务器地址持久化到本地，方便下次打开自动回填
/// 参数：url - 服务器地址（如 http://1.2.3.4:5086/piulink/ 或 1.2.3.4:5086）
fn save_personal_server_url(url: &str) {
    let trimmed = url.trim();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = std::path::PathBuf::from(local).join("PiuLink");
        let file = dir.join("personal-server.txt");
        if trimmed.is_empty() {
            let _ = std::fs::remove_file(file);
        } else {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(file, trimmed);
        }
    }
}

fn render_new_connection_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let tab = s.new_conn_tab;
    let device_id_val = s.new_device_id.clone();
    let device_pwd_val = s.new_device_password.clone();
    let name_val = s.new_name_input.clone();
    let addr_val = s.new_addr_input.clone();
    let port_val = s.new_manual_port.clone();
    let adv_open = s.new_advanced_open;
    let err = s.new_addr_error.clone();
    let busy = s.busy;
    drop(s);

    let can_submit = match tab {
        NewConnTab::Invite => !busy && !device_id_val.trim().is_empty() && !device_pwd_val.trim().is_empty(),
        NewConnTab::Manual => !busy && !addr_val.trim().is_empty(),
    };

    rsx! {
        div { class: "p-modal-body",
            p { class: "p-note", style: "margin-top: 0;",
                if tab == NewConnTab::Invite {
                    "输入被控端的 9 位设备 ID 和连接密码，自动走直连或云端中继。"
                } else {
                    "输入局域网 IP 地址，直接连接同一网络中的电脑。"
                }
            }
            div { class: "p-segmented", role: "tablist", "aria-label": "连接方式",
                button {
                    r#type: "button",
                    role: "tab",
                    "aria-selected": tab == NewConnTab::Invite,
                    class: if tab == NewConnTab::Invite { "p-seg-btn is-active" } else { "p-seg-btn" },
                    onclick: move |_| {
                        let mut st = state.write();
                        st.new_conn_tab = NewConnTab::Invite;
                        st.new_addr_error.clear();
                    },
                    "ID 与密码"
                }
                button {
                    r#type: "button",
                    role: "tab",
                    "aria-selected": tab == NewConnTab::Manual,
                    class: if tab == NewConnTab::Manual { "p-seg-btn is-active" } else { "p-seg-btn" },
                    onclick: move |_| {
                        let mut st = state.write();
                        st.new_conn_tab = NewConnTab::Manual;
                        st.new_addr_error.clear();
                    },
                    "局域网 IP"
                }
            }
            form {
                id: "p-new-form",
                onsubmit: move |e| {
                    e.prevent_default();
                    let (cur_tab, name_raw, id_raw, pwd_raw, svc_raw, addr_raw, port_raw) = {
                        let st = state.read();
                        (
                            st.new_conn_tab,
                            st.new_name_input.clone(),
                            st.new_device_id.trim().to_string(),
                            st.new_device_password.trim().to_string(),
                            st.new_server_url.trim().to_string(),
                            st.new_addr_input.trim().to_string(),
                            st.new_manual_port.trim().to_string(),
                        )
                    };
                    let combined = match cur_tab {
                        NewConnTab::Invite => {
                            let clean_id = match piulink_tunnel::device_id::normalize_device_id(&id_raw) {
                                Ok(v) => v,
                                Err(msg) => {
                                    state.write().new_addr_error = msg;
                                    return;
                                }
                            };
                            if pwd_raw.is_empty() {
                                state.write().new_addr_error = "请输入被控端的固定密码或临时密码。".to_string();
                                return;
                            }
                            if !svc_raw.is_empty() {
                                save_personal_server_url(&svc_raw);
                                format!("id:{clean_id}:{pwd_raw}@{svc_raw}")
                            } else {
                                format!("id:{clean_id}:{pwd_raw}")
                            }
                        }
                        NewConnTab::Manual => combine_host_and_port(&addr_raw, &port_raw),
                    };
                    if combined.is_empty() || combined.contains(['\r', '\n']) {
                        state.write().new_addr_error = "请输入有效的 9 位设备 ID、密码或局域网 IP。".to_string();
                        return;
                    }
                    let final_name = if cur_tab == NewConnTab::Invite && name_raw.trim().is_empty() {
                        format!("设备 {}", piulink_tunnel::device_id::format_device_id(&id_raw))
                    } else {
                        derive_device_name(&name_raw, &combined)
                    };
                    spawn_action(state, Action::Save(final_name, combined), "正在验证设备 ID 与密码…");
                },
                if tab == NewConnTab::Invite {
                    label { class: "p-form-field", style: "margin-top: 2px;", r#for: "p-new-device-id", "被控端设备 ID（9 位数字）" }
                    input {
                        id: "p-new-device-id",
                        class: "p-field",
                        autocomplete: "off",
                        placeholder: "例如 384 912 605",
                        value: "{device_id_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.new_device_id = e.value();
                            st.new_addr_error.clear();
                        },
                    }
                    label { class: "p-form-field", r#for: "p-new-device-pwd", "连接密码（固定密码或临时密码）" }
                    input {
                        id: "p-new-device-pwd",
                        r#type: "password",
                        class: "p-field",
                        autocomplete: "off",
                        placeholder: "输入被控端显示的密码",
                        value: "{device_pwd_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.new_device_password = e.value();
                            st.new_addr_error.clear();
                        },
                    }
                    p { class: "p-note", "自建服务器 IP 请在「连接设置 → 客户端设置」中配置；无法直连时自动走云端加密中继。" }
                } else {
                    label { class: "p-form-field", style: "margin-top: 2px;", r#for: "p-new-addr", "设备地址" }
                    input {
                        id: "p-new-addr",
                        class: "p-field",
                        autocomplete: "off",
                        placeholder: "输入设备地址，例如 192.168.1.26",
                        value: "{addr_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.new_addr_input = e.value();
                            st.new_addr_error.clear();
                        },
                    }
                    label { class: "p-form-field", r#for: "p-new-port", "端口" }
                    input {
                        id: "p-new-port",
                        class: "p-field",
                        autocomplete: "off",
                        inputmode: "numeric",
                        placeholder: "按连接配置填写（默认 {crate::devices::DEFAULT_PORT}）",
                        value: "{port_val}",
                        oninput: move |e| {
                            let mut st = state.write();
                            st.new_manual_port = e.value();
                            st.new_addr_error.clear();
                        },
                    }
                    button {
                        r#type: "button",
                        class: "p-advanced-toggle",
                        onclick: move |_| {
                            let mut st = state.write();
                            st.new_advanced_open = !st.new_advanced_open;
                        },
                        Icon { kind: if adv_open { IconKind::ChevronDown } else { IconKind::ChevronRight }, size: 15 }
                        span { "高级选项" }
                    }
                    if adv_open {
                        label { class: "p-form-field", r#for: "p-new-name", "设备名称（可选）" }
                        input {
                            id: "p-new-name",
                            class: "p-field",
                            autocomplete: "off",
                            placeholder: "留空则自动根据地址命名",
                            value: "{name_val}",
                            oninput: move |e| {
                                state.write().new_name_input = e.value();
                            },
                        }
                        button {
                            r#type: "button",
                            class: "p-list-item",
                            disabled: busy,
                            title: String::from(if busy { "当前有其他操作正在进行" } else { "扫描同一局域网内正在运行的 PiuLink Host" }),
                            onclick: move |_| {
                                spawn_action(state, Action::Discover, "正在局域网发现电脑…");
                            },
                            Icon { kind: IconKind::Radar, size: 17 }
                            span {
                                strong { "发现附近的电脑" }
                                small { "扫描同一局域网内正在运行的 PiuLink Host" }
                            }
                            Icon { kind: IconKind::ChevronRight, size: 16 }
                        }
                        button {
                            r#type: "button",
                            class: "p-list-item",
                            disabled: busy,
                            title: String::from(if busy { "当前有其他操作正在进行" } else { "扫描同一局域网内正在运行的 PiuLink Host" }),
                            onclick: move |_| match routes::connection_history(None) {
                                Ok(entries) => {
                                    let mut st = state.write();
                                    st.history_entries = entries;
                                    st.modal = ModalKind::HistoryRoutes {
                                        profile_filter: None,
                                        retry_reason: None,
                                    };
                                }
                                Err(err) => {
                                    state.write().new_addr_error = err;
                                }
                            },
                            Icon { kind: IconKind::History, size: 17 }
                            span {
                                strong { "连接历史路线" }
                                small { "从已保存的局域网或邀请路线快速发起连接" }
                            }
                            Icon { kind: IconKind::ChevronRight, size: 16 }
                        }
                    }
                }
                if !err.is_empty() {
                    p { class: "p-form-error", role: "alert", "{err}" }
                }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-secondary",
                onclick: move |_| { state.write().modal = ModalKind::None; },
                "取消"
            }
            button {
                r#type: "submit",
                form: "p-new-form",
                class: "p-btn p-primary",
                disabled: !can_submit,
                title: String::from(if busy { "正在验证，请稍候" } else if !can_submit { "请填写完整的设备名称和地址或邀请链接" } else { "" }),
                if busy {
                    "正在验证…"
                } else if tab == NewConnTab::Invite {
                    "继续"
                } else {
                    "连接"
                }
            }
        }
    }
}

fn render_discovered_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let found = s.discovered.clone();
    let busy = s.busy;
    drop(s);

    rsx! {
        div { class: "p-modal-body",
            if found.is_empty() {
                div { class: "p-empty-state",
                    Icon { kind: IconKind::MonitorOff, size: 30 }
                    p { "未在当前局域网发现可用的 PiuLink Host" }
                    small { class: "p-note", "请确认目标电脑已启动 PiuLink Host 并处于同一子网。" }
                }
            } else {
                p { class: "p-note", "点击下方任意主机将其添加到设备列表：" }
                for dev in found {
                    {
                        let name = dev.name.clone();
                        let addr = dev.address.clone();
                        rsx! {
                            button {
                                r#type: "button",
                                class: "p-list-item",
                                disabled: busy,
                                onclick: move |_| {
                                    spawn_action(state, Action::Save(name.clone(), addr.clone()), "正在保存发现的电脑…");
                                },
                                Icon { kind: IconKind::Monitor, size: 17 }
                                span {
                                    strong { "{dev.name}" }
                                    small { "{dev.address}" }
                                }
                                Icon { kind: IconKind::ArrowRight, size: 16 }
                            }
                        }
                    }
                }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| { state.write().modal = ModalKind::NewConnection; },
                "返回"
            }
            button {
                r#type: "button",
                class: "p-btn p-secondary",
                disabled: busy,
                onclick: move |_| spawn_action(state, Action::Discover, "正在重新扫描…"),
                "重新扫描"
            }
        }
    }
}

fn render_history_routes_modal(
    mut state: Signal<MatteUiState>,
    profile_filter: Option<Uuid>,
    retry_reason: Option<String>,
) -> Element {
    let entries = state.read().history_entries.clone();
    let can_clear_auth = profile_filter.is_some()
        && retry_reason.as_deref().is_some_and(|reason| {
            reason.contains("另一台电脑")
                || reason.contains("设备授权")
                || reason.contains("配对证书")
                || reason.contains("主机身份")
                || reason.contains("原配对")
        });
    rsx! {
        div { class: "p-modal-body",
            if let Some(reason) = retry_reason {
                div { class: "p-banner p-error",
                    Icon { kind: IconKind::CircleAlert, size: 16 }
                    span { "{reason}" }
                }
            }
            if entries.is_empty() {
                div { class: "p-empty-state",
                    Icon { kind: IconKind::History, size: 28 }
                    p { "暂无历史连接线路" }
                    small { class: "p-note", "保存设备或成功连接后，可用路线会记录在这里。" }
                }
            } else {
                for entry in entries {
                    {
                        let pid = entry.profile_id.to_string();
                        let rid = entry.route.id;
                        let kind_label = match entry.route.kind {
                            RouteKind::Direct => "直连地址",
                            RouteKind::Invite => "PiuLink 邀请",
                        };
                        let addr_sub = entry
                            .route
                            .address
                            .as_deref()
                            .filter(|a| !a.contains("://"))
                            .unwrap_or("加密邀请路线");
                        let title = if entry.route.label.trim().is_empty() {
                            format!("{} · {kind_label}", entry.device_name)
                        } else {
                            format!("{} · {} ({kind_label})", entry.device_name, entry.route.label)
                        };
                        let active_mark = if entry.route.active { " · 默认" } else { "" };
                        rsx! {
                            button {
                                r#type: "button",
                                class: "p-list-item",
                                onclick: move |_| {
                                    state.write().selected_id = pid.clone();
                                    start_stream(state, pid.clone(), "Desktop".to_string(), None, Some(rid));
                                },
                                Icon { kind: IconKind::Link, size: 16 }
                                span {
                                    strong { "{title}{active_mark}" }
                                    small { "{addr_sub}" }
                                }
                                Icon { kind: IconKind::ArrowRight, size: 16 }
                            }
                        }
                    }
                }
            }
        }
        div { class: "p-modal-foot",
            if let (true, Some(pid)) = (can_clear_auth, profile_filter) {
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    onclick: move |_| {
                        let cancel = AtomicBool::new(false);
                        match routes::clear_host_authorization(pid, &cancel) {
                            Ok(()) => {
                                {
                                    let mut st = state.write();
                                    clear_host_passwords(&mut st);
                                    st.modal = ModalKind::None;
                                    st.selected_id = pid.to_string();
                                }
                                start_stream(state, pid.to_string(), "Desktop".to_string(), None, None);
                            }
                            Err(err) => {
                                state.write().error = err;
                            }
                        }
                    },
                    "清除旧授权并重连"
                }
            }
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| {
                    let mut st = state.write();
                    clear_host_passwords(&mut st);
                    st.modal = ModalKind::None;
                },
                "关闭"
            }
        }
    }
}

fn render_device_routes_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let profile_id = s.selected_device().and_then(|d| d.id.clone()).unwrap_or_default();
    let list = s.device_routes.clone();
    let fixed = s.device_routes_fixed;
    let add_addr = s.route_add_addr.clone();
    let add_label = s.route_add_label.clone();
    drop(s);

    let pid_mode = profile_id.clone();
    let pid_add = profile_id.clone();

    rsx! {
        div { class: "p-modal-body",
            div { class: "p-banner",
                span {
                    if fixed { "模式：固定当前默认线路" } else { "模式：自动选线（当前线路优先）" }
                }
                button {
                    r#type: "button",
                    class: "p-text-button",
                    onclick: move |_| {
                        let cancel = AtomicBool::new(false);
                        match routes::set_fixed(&pid_mode, !fixed, &cancel) {
                            Ok(()) => {
                                state.write().device_routes_fixed = !fixed;
                                announce(state, "线路模式已更新");
                            }
                            Err(err) => announce(state, err),
                        }
                    },
                    if fixed { "切换为自动选线" } else { "固定当前线路" }
                }
            }
            for route in list {
                {
                    let rid = route.id;
                    let pid_act = profile_id.clone();
                    let pid_del = profile_id.clone();
                    let kind = match route.kind {
                        RouteKind::Direct => "直连",
                        RouteKind::Invite => "邀请",
                    };
                    let desc = route
                        .address
                        .as_deref()
                        .filter(|a| !a.contains("://"))
                        .unwrap_or("PiuLink 邀请");
                    let label = if route.label.trim().is_empty() { kind.to_string() } else { route.label.clone() };
                    rsx! {
                        div { class: "p-setting-row",
                            span {
                                strong {
                                    "{label} · {kind}"
                                    if route.active {
                                        span { class: "p-badge", " 默认" }
                                    }
                                }
                                small { "{desc}" }
                            }
                            div { class: "p-inline-actions",
                                if !route.active {
                                    button {
                                        r#type: "button",
                                        class: "p-btn p-secondary",
                                        onclick: move |_| {
                                            let cancel = AtomicBool::new(false);
                                            match routes::activate(&pid_act, rid, &cancel) {
                                                Ok(_) => {
                                                    if let Ok((next, f)) = routes::list(&pid_act) {
                                                        let mut st = state.write();
                                                        st.device_routes = next;
                                                        st.device_routes_fixed = f;
                                                    }
                                                    spawn_load_devices(state);
                                                    announce(state, "已切换默认线路");
                                                }
                                                Err(err) => announce(state, err),
                                            }
                                        },
                                        "设为主线"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "p-btn p-danger",
                                        onclick: move |_| {
                                            let cancel = AtomicBool::new(false);
                                            match routes::remove(&pid_del, rid, &cancel) {
                                                Ok(next) => {
                                                    state.write().device_routes = next;
                                                    announce(state, "备用线路已删除");
                                                }
                                                Err(err) => announce(state, err),
                                            }
                                        },
                                        "删除"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "p-divider-label", span { "添加备用线路" } }
            label { class: "p-form-field", "地址或邀请链接" }
            input {
                class: "p-field",
                placeholder: "例如 192.168.1.26 或 https://.../piulink/join#...",
                value: "{add_addr}",
                oninput: move |e| { state.write().route_add_addr = e.value(); },
            }
            label { class: "p-form-field", "线路名称（可选）" }
            input {
                class: "p-field",
                placeholder: "例如 客厅 Wi-Fi",
                value: "{add_label}",
                oninput: move |e| { state.write().route_add_label = e.value(); },
            }
            button {
                r#type: "button",
                class: "p-btn p-primary p-wide",
                onclick: move |_| {
                    let (addr, label) = {
                        let st = state.read();
                        (st.route_add_addr.trim().to_string(), st.route_add_label.trim().to_string())
                    };
                    if addr.is_empty() {
                        announce(state, "请输入线路地址或邀请链接");
                        return;
                    }
                    let cancel = AtomicBool::new(false);
                    match routes::add(&pid_add, &addr, &label, &cancel) {
                        Ok(next) => {
                            let mut st = state.write();
                            st.device_routes = next;
                            st.route_add_addr.clear();
                            st.route_add_label.clear();
                            drop(st);
                            announce(state, "已添加备用线路");
                        }
                        Err(err) => announce(state, err),
                    }
                },
                "添加备用线路"
            }
        }
    }
}

fn render_edit_device_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let target = s.selected_device().and_then(|d| d.id.clone()).unwrap_or_default();
    let name_val = s.edit_name_input.clone();
    let addr_val = s.edit_addr_input.clone();
    let err = s.edit_error.clone();
    let busy = s.busy;
    drop(s);

    rsx! {
        div { class: "p-modal-body",
            label { class: "p-form-field", "设备名称" }
            input {
                class: "p-field",
                value: "{name_val}",
                oninput: move |e| {
                    let mut st = state.write();
                    st.edit_name_input = e.value();
                    st.edit_error.clear();
                },
            }
            label { class: "p-form-field", "地址或连接目标" }
            input {
                class: "p-field",
                value: "{addr_val}",
                oninput: move |e| {
                    let mut st = state.write();
                    st.edit_addr_input = e.value();
                    st.edit_error.clear();
                },
            }
            if !err.is_empty() {
                p { class: "p-form-error", "{err}" }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| { state.write().modal = ModalKind::None; },
                "取消"
            }
            button {
                r#type: "button",
                class: "p-btn p-primary",
                disabled: busy || target.is_empty(),
                title: String::from(if target.is_empty() { "未选中设备" } else if busy { "当前有其他操作正在进行" } else { "保存修改" }),
                onclick: move |_| {
                    let (name, addr) = {
                        let st = state.read();
                        (st.edit_name_input.trim().to_string(), st.edit_addr_input.trim().to_string())
                    };
                    if name.is_empty() || addr.is_empty() {
                        state.write().edit_error = "请填写名称和地址。".to_string();
                        return;
                    }
                    spawn_action(state, Action::Edit(target.clone(), name, addr), "正在保存设备修改…");
                },
                "保存修改"
            }
        }
    }
}

fn render_unlock_credential_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let target = s.selected_device().and_then(|d| d.id.clone()).unwrap_or_default();
    let has_saved = s
        .selected_device()
        .is_some_and(|d| d.has_unlock_credential);
    let unlock_val = s.edit_unlock_input.clone();
    let err = s.edit_error.clone();
    let busy = s.busy;
    drop(s);
    let target_clear = target.clone();

    rsx! {
        div { class: "p-modal-body",
            p { class: "p-note", style: "margin-top: 0;",
                if has_saved {
                    "已为此设备在本机加密保存 Windows 锁屏 PIN 或登录密码。发起远控时若检测到电脑处于锁屏状态，将自动输入并回车解锁；电脑未锁屏时不会发送任何按键。"
                } else {
                    "保存此电脑的 Windows 锁屏 PIN 或登录密码后，远控遇到锁屏将自动唤醒并输入密码回车解锁。密码仅使用当前系统用户 DPAPI 加密存储在本地，不会上传到远端电脑。"
                }
            }
            label { class: "p-form-field", "Windows 锁屏 PIN 或密码" }
            input {
                r#type: "password",
                class: "p-field",
                placeholder: if has_saved { "输入新密码以更新（当前已保存）" } else { "输入 Windows 锁屏 PIN 或密码" },
                value: "{unlock_val}",
                oninput: move |e| {
                    let mut st = state.write();
                    st.edit_unlock_input = e.value();
                    st.edit_error.clear();
                },
            }
            if !err.is_empty() {
                p { class: "p-form-error", "{err}" }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| {
                    let mut st = state.write();
                    clear_host_passwords(&mut st);
                    st.modal = ModalKind::None;
                },
                "取消"
            }
            if has_saved {
                button {
                    r#type: "button",
                    class: "p-btn p-danger",
                    disabled: busy || target.is_empty(),
                    onclick: move |_| {
                        let mut st = state.write();
                        clear_host_passwords(&mut st);
                        drop(st);
                        spawn_action(
                            state,
                            Action::SetUnlockCredential {
                                id: target_clear.clone(),
                                credential: None,
                            },
                            "正在清除解锁密码…",
                        );
                    },
                    "清除密码"
                }
            }
            button {
                r#type: "button",
                class: "p-btn p-primary",
                disabled: busy || target.is_empty() || unlock_val.is_empty(),
                onclick: move |_| {
                    let cred = {
                        let mut st = state.write();
                        let val = Zeroizing::new(st.edit_unlock_input.clone());
                        clear_host_passwords(&mut st);
                        val
                    };
                    if cred.is_empty() {
                        state.write().edit_error = "请输入 Windows 锁屏 PIN 或密码。".to_string();
                        return;
                    }
                    spawn_action(
                        state,
                        Action::SetUnlockCredential {
                            id: target.clone(),
                            credential: Some(cred),
                        },
                        "正在保存解锁密码…",
                    );
                },
                "保存密码"
            }
        }
    }
}

fn send_prompt_decision(
    mut state: Signal<MatteUiState>,
    decision: &'static str,
    password: Option<Zeroizing<String>>,
) {
    let mut st = state.write();
    if let Some(mut p) = st.pending_prompt.take() {
        p.password_input.zeroize();
        if let Some(tx) = p.reply.take() {
            let _ = tx.send(Answer {
                id: p.prompt.id,
                decision,
                password: password.map(|s| s.to_string()),
                sequence: None,
                text: None,
                applied: false,
            });
        }
    }
    clear_host_passwords(&mut st);
    st.modal = ModalKind::None;
}

fn render_auth_prompt_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let Some(pending) = s.pending_prompt.as_ref() else {
        return rsx! {};
    };
    let kind = pending.prompt.kind.clone();
    let host = pending.prompt.host.clone();
    let fp = pending.prompt.fingerprint.clone();
    let status = pending.prompt.status.clone();
    let pwd = pending.password_input.clone();
    drop(s);

    if kind == "authorize" {
        let msg = prompt_status_text(&status);
        let fp_short: String = fp.chars().take(24).collect();
        rsx! {
            div { class: "p-modal-body",
                div { class: "p-banner",
                    Icon { kind: IconKind::Shield, size: 17 }
                    span {
                        strong { "{host}" }
                        if !fp_short.is_empty() {
                            small { " · 指纹 {fp_short}…" }
                        }
                    }
                }
                p { "{msg}" }
                label { class: "p-form-field", r#for: "p-auth-pwd", "Host 安全密码" }
                input {
                    id: "p-auth-pwd",
                    class: "p-field",
                    r#type: "password",
                    autocomplete: "off",
                    placeholder: "输入 Host 安全密码",
                    value: "{pwd.as_str()}",
                    oninput: move |e| {
                        if let Some(p) = state.write().pending_prompt.as_mut() {
                            p.password_input = Zeroizing::new(e.value());
                        }
                    },
                }
                p { class: "p-note", "也可直接点击下方「请求 Host 端点击确认」，在对方电脑上批准本次连接。" }
            }
            div { class: "p-modal-foot",
                button {
                    r#type: "button",
                    class: "p-btn p-ghost",
                    onclick: move |_| send_prompt_decision(state, "cancel", None),
                    "取消"
                }
                button {
                    r#type: "button",
                    class: "p-btn p-secondary",
                    onclick: move |_| send_prompt_decision(state, "once", None),
                    "请求 Host 端点击确认"
                }
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    disabled: pwd.is_empty(),
                    onclick: move |_| {
                        let p = state
                            .read()
                            .pending_prompt
                            .as_ref()
                            .map(|x| x.password_input.clone())
                            .unwrap_or_default();
                        send_prompt_decision(state, "password", Some(p));
                    },
                    "使用密码连接"
                }
            }
        }
    } else if kind == "compare" {
        let prefix: String = fp.chars().take(16).collect();
        rsx! {
            div { class: "p-modal-body",
                p { "请在对方电脑的「允许连接本机」中核对主机标识是否一致：" }
                div { class: "p-banner",
                    Icon { kind: IconKind::Shield, size: 17 }
                    span {
                        strong { "{host}" }
                        small { " · 标识 {prefix}" }
                    }
                }
            }
            div { class: "p-modal-foot",
                button {
                    r#type: "button",
                    class: "p-btn p-ghost",
                    onclick: move |_| send_prompt_decision(state, "cancel", None),
                    "取消"
                }
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    onclick: move |_| send_prompt_decision(state, "approve", None),
                    "一致，继续连接"
                }
            }
        }
    } else {
        let body = if kind == "streamReplace" {
            "远端已有其他串流应用正在运行。是否结束它并打开所选应用？"
        } else {
            "应用新的屏幕设置需要重启当前远端串流会话，确认继续吗？"
        };
        rsx! {
            div { class: "p-modal-body",
                p { "{body}" }
            }
            div { class: "p-modal-foot",
                button {
                    r#type: "button",
                    class: "p-btn p-ghost",
                    onclick: move |_| send_prompt_decision(state, "cancel", None),
                    "取消"
                }
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    onclick: move |_| send_prompt_decision(state, "approve", None),
                    "确认继续"
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppCategory {
    Desktop,
    Game,
    Tool,
    Other,
}

fn classify_app(name: &str) -> AppCategory {
    let lower = name.to_lowercase();
    if lower.contains("desktop") || lower.contains("桌面") || lower == "windows" {
        AppCategory::Desktop
    } else if lower.contains("steam")
        || lower.contains("epic")
        || lower.contains("xbox")
        || lower.contains("playnite")
        || lower.contains("game")
        || lower.contains("游戏")
    {
        AppCategory::Game
    } else if lower.contains("terminal")
        || lower.contains("powershell")
        || lower.contains("cmd")
        || lower.contains("code")
        || lower.contains("studio")
    {
        AppCategory::Tool
    } else {
        AppCategory::Other
    }
}

fn app_monogram(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".to_string())
}

fn render_apps_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let dev = s.selected_device().cloned();
    let target = dev.as_ref().map(|d| d.target().to_owned()).unwrap_or_default();
    let profile_uuid = dev.as_ref().and_then(|d| d.id.as_deref()).and_then(|id| id.parse::<Uuid>().ok());
    let host_id = s.app_host_id.clone().unwrap_or_default();
    let fav_set: BTreeSet<u32> = dev
        .as_ref()
        .and_then(|d| d.favorite_apps.as_ref())
        .and_then(|map| map.get(&host_id))
        .cloned()
        .unwrap_or_default();
    let recent_names: Vec<String> = dev
        .as_ref()
        .and_then(|d| d.recent_apps.as_ref())
        .map(|list| list.iter().map(|a| a.name.to_lowercase()).collect())
        .unwrap_or_default();
    let filter = s.app_filter;
    let search = s.app_search.trim().to_lowercase();
    let mut apps: Vec<Application> = s
        .apps
        .iter()
        .filter(|app| {
            let match_q = search.is_empty() || app.name.to_lowercase().contains(&search);
            let match_tab = match filter {
                AppFilter::All => true,
                AppFilter::Recent => recent_names.contains(&app.name.to_lowercase()),
                AppFilter::Favorites => app.id.is_some_and(|id| fav_set.contains(&id)),
            };
            match_q && match_tab
        })
        .cloned()
        .collect();
    apps.sort_by_key(|app| {
        let is_fav = app.id.is_some_and(|id| fav_set.contains(&id));
        let is_desktop = classify_app(&app.name) == AppCategory::Desktop;
        let is_recent = recent_names.contains(&app.name.to_lowercase());
        (!is_fav, !is_desktop, !is_recent, app.name.to_lowercase())
    });
    let busy = s.busy;
    drop(s);

    let t_quit = target.clone();
    let t_refresh = target.clone();

    rsx! {
        div { class: "p-modal-body",
            div { class: "p-app-toolbar",
                input {
                    class: "p-field",
                    placeholder: "搜索远端应用或工作区…",
                    value: "{state.read().app_search}",
                    oninput: move |e| { state.write().app_search = e.value(); },
                }
                div { class: "p-tabs",
                    button {
                        r#type: "button",
                        class: if filter == AppFilter::All { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().app_filter = AppFilter::All; },
                        "全部"
                    }
                    button {
                        r#type: "button",
                        class: if filter == AppFilter::Recent { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().app_filter = AppFilter::Recent; },
                        "最近"
                    }
                    button {
                        r#type: "button",
                        class: if filter == AppFilter::Favorites { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().app_filter = AppFilter::Favorites; },
                        "收藏"
                    }
                }
            }
            if apps.is_empty() {
                div { class: "p-empty-state",
                    Icon { kind: IconKind::LayoutGrid, size: 28 }
                    p { "没有匹配的远端应用" }
                }
            } else {
                div { class: "p-app-grid",
                    for app in apps {
                        {
                            let app_name = app.name.clone();
                            let app_id = app.id;
                            let t_launch = target.clone();
                            let is_fav = app.id.is_some_and(|id| fav_set.contains(&id));
                            let is_recent = recent_names.contains(&app.name.to_lowercase());
                            let hid = host_id.clone();
                            let cat = classify_app(&app.name);
                            let badge_cls = match cat {
                                AppCategory::Desktop => "p-app-badge is-desktop",
                                AppCategory::Game => "p-app-badge is-game",
                                AppCategory::Tool => "p-app-badge is-tool",
                                AppCategory::Other => "p-app-badge",
                            };
                            let subtitle = if is_fav {
                                "已收藏 · 点击直连"
                            } else if is_recent {
                                "最近使用"
                            } else {
                                match cat {
                                    AppCategory::Desktop => "完整桌面环境",
                                    AppCategory::Game => "游戏平台",
                                    AppCategory::Tool => "效率与工具",
                                    AppCategory::Other => "远端应用",
                                }
                            };
                            let mono = app_monogram(&app.name);
                            rsx! {
                                div { class: "p-app-tile",
                                    button {
                                        r#type: "button",
                                        class: "p-app-launch",
                                        disabled: busy,
                                        onclick: move |_| {
                                            start_stream(state, t_launch.clone(), app_name.clone(), app_id, None);
                                        },
                                        div { class: "{badge_cls}",
                                            match cat {
                                                AppCategory::Desktop => rsx! { Icon { kind: IconKind::Monitor, size: 18 } },
                                                AppCategory::Game => rsx! { Icon { kind: IconKind::Gamepad2, size: 18 } },
                                                AppCategory::Tool => rsx! { Icon { kind: IconKind::Terminal, size: 18 } },
                                                AppCategory::Other => rsx! { span { "{mono}" } },
                                            }
                                        }
                                        div { class: "p-app-info",
                                            strong { "{app.name}" }
                                            small { "{subtitle}" }
                                        }
                                        span { class: "p-app-arrow",
                                            Icon { kind: IconKind::ArrowUpRight, size: 15 }
                                        }
                                    }
                                    if let (Some(pid), Some(aid)) = (profile_uuid, app_id) {
                                        if !hid.is_empty() {
                                            div { class: "p-app-actions",
                                                button {
                                                    r#type: "button",
                                                    class: if is_fav { "p-icon-button p-star-btn is-fav" } else { "p-icon-button p-star-btn" },
                                                    "aria-label": if is_fav { "取消收藏" } else { "收藏应用" },
                                                    disabled: busy,
                                                    onclick: move |_| {
                                                        spawn_action(
                                                            state,
                                                            Action::SetAppFavorite {
                                                                profile: pid,
                                                                host_id: hid.clone(),
                                                                app_id: aid,
                                                                favorite: !is_fav,
                                                            },
                                                            "正在保存应用收藏…",
                                                        );
                                                    },
                                                    Icon { kind: IconKind::Star, size: 15, filled: is_fav }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-danger",
                disabled: busy,
                onclick: move |_| spawn_action(state, Action::Quit(t_quit.clone()), "正在关闭远端应用…"),
                Icon { kind: IconKind::Power, size: 15 }
                span { "关闭远端应用" }
            }
            button {
                r#type: "button",
                class: "p-btn p-secondary",
                disabled: busy,
                onclick: move |_| spawn_action(state, Action::Apps(t_refresh.clone()), "正在刷新应用列表…"),
                Icon { kind: IconKind::RefreshCw, size: 15 }
                span { "刷新" }
            }
        }
    }
}

fn render_displays_modal(state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let displays = s.displays.clone();
    let dev = s.selected_device().cloned();
    let current_disp = dev.as_ref().and_then(|d| d.display_id.clone());
    let busy = s.busy;
    drop(s);

    let dev_id = dev.as_ref().and_then(|d| d.id.clone()).unwrap_or_default();
    let dev_settings = dev.and_then(|d| d.stream_settings).unwrap_or_default();
    let dev_id_auto = dev_id.clone();
    let dev_settings_auto = dev_settings.clone();

    rsx! {
        div { class: "p-modal-body",
            button {
                r#type: "button",
                class: "p-list-item",
                disabled: busy || dev_id.is_empty(),
                onclick: move |_| {
                    spawn_action(
                        state,
                        Action::Configure(dev_id_auto.clone(), dev_settings_auto.clone(), None),
                        "正在保存显示器设置…",
                    );
                },
                Icon { kind: IconKind::Monitor, size: 17 }
                span {
                    strong {
                        "自动选择显示器"
                        if current_disp.is_none() {
                            span { class: "p-badge", " 当前" }
                        }
                    }
                    small { "跟随远端主机默认主屏" }
                }
                Icon { kind: IconKind::ChevronRight, size: 16 }
            }
            for disp in displays {
                {
                    let did = disp.device_id.clone();
                    let is_curr = current_disp.as_deref() == Some(did.as_str());
                    let pid = dev_id.clone();
                    let stgs = dev_settings.clone();
                    rsx! {
                        button {
                            r#type: "button",
                            class: "p-list-item",
                            disabled: busy || pid.is_empty(),
                            onclick: move |_| {
                                spawn_action(
                                    state,
                                    Action::Configure(pid.clone(), stgs.clone(), Some(did.clone())),
                                    "正在保存显示器设置…",
                                );
                            },
                            Icon { kind: IconKind::Monitor, size: 17 }
                            span {
                                strong {
                                    "{disp.name}"
                                    if is_curr {
                                        span { class: "p-badge", " 当前" }
                                    }
                                }
                                small { "{disp.device_id}" }
                            }
                            Icon { kind: IconKind::ChevronRight, size: 16 }
                        }
                    }
                }
            }
        }
    }
}

fn start_ssh_worker(mut state: Signal<MatteUiState>, profile: SshProfile, dev_uuid: Option<Uuid>) {
    let tx = state.read().tx.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let (in_tx, mut in_rx) = tokio_mpsc::unbounded_channel::<Vec<u8>>();
    let session_id = {
        let mut s = state.write();
        s.disconnect_ssh();
        s.ssh_lines.clear();
        s.ssh_connecting = true;
        s.ssh_connected = false;
        s.ssh_pending_trust = None;
        s.ssh_status = "正在建立加密 SSH 会话…".to_string();
        s.ssh_input_tx = Some(SshInputChannel(in_tx));
        s.ssh_cancel = Some(cancel.clone());
        s.ssh_serial
    };
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            let _ = tx.send(UiEvent::SshStatus {
                session: session_id,
                connected: false,
                message: "无法创建 SSH 运行时。".to_string(),
                trust_required: None,
            });
            return;
        };
        rt.block_on(async move {
            let store = match ssh_store() {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: e.to_string(),
                        trust_required: None,
                    });
                    return;
                }
            };
            if let Some(uid) = dev_uuid {
                let _ = store.save_profile(uid, &profile);
            }
            let pin = match store.host_pin(&profile) {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: e.to_string(),
                        trust_required: None,
                    });
                    return;
                }
            };
            let identity = match store.device_identity() {
                Ok(i) => i,
                Err(e) => {
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: e.to_string(),
                        trust_required: None,
                    });
                    return;
                }
            };
            let session = match SshSession::connect(&profile, pin.as_ref(), &identity, &cancel).await {
                Ok(s) => s,
                Err(ssh::Error::TrustRequired(new_pin)) => {
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: format!("请核对主机密钥指纹：{}", new_pin.fingerprint()),
                        trust_required: Some((profile, new_pin)),
                    });
                    return;
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: e.to_string(),
                        trust_required: None,
                    });
                    return;
                }
            };
            let mut terminal = match session.open_terminal(80, 24, &cancel).await {
                Ok(t) => t,
                Err(e) => {
                    let _ = session.close(&AtomicBool::new(false)).await;
                    let _ = tx.send(UiEvent::SshStatus {
                        session: session_id,
                        connected: false,
                        message: e.to_string(),
                        trust_required: None,
                    });
                    return;
                }
            };
            let _ = tx.send(UiEvent::SshStatus {
                session: session_id,
                connected: true,
                message: format!("已连接 {}@{}", profile.user(), profile.endpoint()),
                trust_required: None,
            });
            let mut parser = vt100::Parser::new(
                NonZeroU16::new(24).unwrap(),
                NonZeroU16::new(80).unwrap(),
                500,
            );
            loop {
                tokio::select! {
                    maybe_bytes = in_rx.recv() => match maybe_bytes {
                        Some(bytes) => {
                            if terminal.send(&bytes, &cancel).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    },
                    ev = terminal.read(&cancel) => match ev {
                        Ok(ssh::TerminalEvent::Output(bytes)) | Ok(ssh::TerminalEvent::ErrorOutput(bytes)) => {
                            parser.process(&bytes);
                            let screen = parser.screen().contents();
                            let _ = tx.send(UiEvent::SshOutput(session_id, screen));
                        }
                        Ok(ssh::TerminalEvent::Exit(_)) | Ok(ssh::TerminalEvent::Closed) | Err(_) => break,
                    }
                }
            }
            let _ = terminal.close(&AtomicBool::new(false)).await;
            let _ = session.close(&AtomicBool::new(false)).await;
            let _ = tx.send(UiEvent::SshStatus {
                session: session_id,
                connected: false,
                message: "SSH 会话已断开".to_string(),
                trust_required: None,
            });
        });
    });
}

fn render_ssh_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let dev = s.selected_device().cloned();
    let dev_name = dev.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "主机".to_string());
    let dev_id = dev.as_ref().and_then(|d| d.id.clone());
    let host_val = s.ssh_host.clone();
    let port_val = s.ssh_port.clone();
    let user_val = s.ssh_user.clone();
    let connected = s.ssh_connected;
    let connecting = s.ssh_connecting;
    let status = s.ssh_status.clone();
    let trust = s.ssh_pending_trust.clone();
    let lines = s.ssh_lines.join("\n");
    let cmd_val = s.ssh_cmd.clone();
    drop(s);

    rsx! {
        div { class: "p-modal-body",
            div { class: "p-grid-2",
                div {
                    label { class: "p-form-field", "SSH 主机" }
                    input {
                        class: "p-field",
                        disabled: connected || connecting,
                        value: "{host_val}",
                        oninput: move |e| { state.write().ssh_host = e.value(); },
                    }
                }
                div {
                    label { class: "p-form-field", "端口" }
                    input {
                        class: "p-field",
                        disabled: connected || connecting,
                        value: "{port_val}",
                        oninput: move |e| { state.write().ssh_port = e.value(); },
                    }
                }
            }
            label { class: "p-form-field", "SSH 用户名" }
            input {
                class: "p-field",
                disabled: connected || connecting,
                placeholder: "例如 Administrator 或 piulink",
                value: "{user_val}",
                oninput: move |e| { state.write().ssh_user = e.value(); },
            }
            if !status.is_empty() {
                div { class: "p-banner",
                    Icon { kind: IconKind::Terminal, size: 16 }
                    span { "{status}" }
                }
            }
            if let Some((prof, pin)) = trust {
                div { class: "p-banner",
                    Icon { kind: IconKind::Shield, size: 16 }
                    span { "是否信任并保存该 SSH 主机指纹？" }
                    button {
                        r#type: "button",
                        class: "p-btn p-primary",
                        onclick: move |_| {
                            if let Ok(store) = ssh_store() {
                                if let Err(e) = store.remember_host(&prof, &pin) {
                                    announce(state, e.to_string());
                                    return;
                                }
                                let uid = dev_id.as_deref().and_then(|v| Uuid::parse_str(v).ok());
                                start_ssh_worker(state, prof.clone(), uid);
                            }
                        },
                        "信任并连接"
                    }
                }
            }
            div { class: "p-terminal", style: "margin-top: 12px;",
                div { class: "p-terminal-top",
                    span { "{dev_name}" }
                    small { if connected { "SSH 已连接" } else { "SSH" } }
                }
                pre { class: "p-terminal-log", "{lines}" }
                form {
                    class: "p-terminal-form",
                    onsubmit: move |e| {
                        e.prevent_default();
                        let cmd = {
                            let mut st = state.write();
                            let c = st.ssh_cmd.clone();
                            st.ssh_cmd.clear();
                            c
                        };
                        let channel = { let s = state.read(); s.ssh_input_tx.clone().filter(|_| s.ssh_connected) };
                        if let Some(ch) = channel {
                            let mut bytes = cmd.into_bytes();
                            bytes.push(b'\r');
                            let _ = ch.0.send(bytes);
                        } else {
                            announce(state, "请先连接 SSH 终端");
                        }
                    },
                    label { "$" }
                    input {
                        autocomplete: "off",
                        disabled: !connected,
                        placeholder: if connected { "输入命令并回车…" } else { "连接后输入命令…" },
                        value: "{cmd_val}",
                        oninput: move |e| { state.write().ssh_cmd = e.value(); },
                    }
                }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| {
                    let tx = state.read().tx.clone();
                    std::thread::spawn(move || {
                        let res = ssh_store()
                            .and_then(|s| s.device_identity())
                            .and_then(|id| id.public_key())
                            .map_err(|e| e.to_string());
                        let _ = tx.send(UiEvent::SshPublicKey(res));
                    });
                },
                Icon { kind: IconKind::Copy, size: 15 }
                span { "复制设备公钥" }
            }
            if dev.as_ref().and_then(|d| d.id.as_ref()).is_some() {
                button {
                    r#type: "button",
                    class: "p-btn p-secondary",
                    onclick: move |_| {
                        state.write().modal = ModalKind::Transfer;
                    },
                    "打开文件传输"
                }
            }
            if connected || connecting {
                button {
                    r#type: "button",
                    class: "p-btn p-danger",
                    onclick: move |_| {
                        let mut st = state.write();
                        st.disconnect_ssh();
                        st.ssh_status = "SSH 会话已断开".into();
                    },
                    "断开连接"
                }
            } else {
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    onclick: move |_| {
                        let (h, p, u, uid) = {
                            let st = state.read();
                            (
                                st.ssh_host.clone(),
                                st.ssh_port.trim().parse::<u16>().ok().filter(|port| *port != 0),
                                st.ssh_user.clone(),
                                st.selected_device()
                                    .and_then(|d| d.id.as_deref())
                                    .and_then(|v| Uuid::parse_str(v).ok()),
                            )
                        };
                        let Some(p) = p else {
                            announce(state, "请输入 1–65535 之间的 SSH 端口");
                            return;
                        };
                        match SshProfile::new(&h, p, &u) {
                            Ok(profile) => start_ssh_worker(state, profile, uid),
                            Err(err) => announce(state, err.to_string()),
                        }
                    },
                    "连接终端"
                }
            }
        }
    }
}

fn start_send_paths(mut state: Signal<MatteUiState>, target: String, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let summary = match files::selection_description(&paths) {
        Ok(desc) => desc,
        Err(err) => {
            announce(state, err);
            return;
        }
    };
    let (id, tx) = {
        let mut st = state.write();
        st.transfer_serial += 1;
        let id = st.transfer_serial;
        st.transfers.push(TransferItem {
            id,
            name: summary.clone(),
            detail: "正在连接文件传输服务…".to_string(),
            progress: 0.0,
            status: TransferStatus::Sending,
        });
        (id, st.tx.clone())
    };
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let res = (|| -> Result<(), String> {
            let resolved = crate::devices::routes::resolve_for_stream(&target, &cancel)?;
            let route = resolved.tunnel;
            let tunnel = route.as_ref().and_then(crate::invite::Route::file_route);
            let session = match resolved.paired_peer {
                Some(host) => FileSession::from_paired(host, tunnel)?,
                None => FileSession::open(&resolved.address, tunnel, &cancel)?,
            };
            session.send(&paths, &cancel, |p| {
                let pct = if p.size == 0 {
                    100.0
                } else {
                    (p.bytes_sent as f64 / p.size as f64) * 100.0
                };
                let phase = if p.saved {
                    "远端已保存"
                } else if p.is_directory && p.size == 0 {
                    "正在打包目录"
                } else {
                    "正在发送"
                };
                let _ = tx.send(UiEvent::FileProgress {
                    id,
                    progress: pct,
                    detail: format!("{phase} {}/{} · {}", p.number, p.total_files, p.name),
                    status: TransferStatus::Sending,
                });
            })
        })();
        match res {
            Ok(()) => {
                let _ = tx.send(UiEvent::FileProgress {
                    id,
                    progress: 100.0,
                    detail: "远端已确认保存".to_string(),
                    status: TransferStatus::Done,
                });
            }
            Err(err) => {
                let _ = tx.send(UiEvent::FileProgress {
                    id,
                    progress: 0.0,
                    detail: err,
                    status: TransferStatus::Failed,
                });
            }
        }
    });
}

fn render_transfer_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let dev = s.selected_device().cloned();
    let target = dev.as_ref().map(|d| d.target().to_owned()).unwrap_or_default();
    let dev_name = dev.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| "设备".to_string());
    let transfers = s.transfers.clone();
    let recv_port = s.receiver_port;
    let recv_requested = s.receiver_request.is_some();
    let recv_dev = s.receiver_device.clone();
    let picker_busy = s.file_picker_busy;
    drop(s);

    let t_file = target.clone();
    let t_dir = target.clone();
    let t_recv = target.clone();

    rsx! {
        div { class: "p-modal-body",
            div { class: "p-banner",
                span { class: if recv_port.is_some() { "p-dot online" } else { "p-dot" } }
                span {
                    if let Some(port) = recv_port {
                        "本机接收监听中 · 端口 {port} ({recv_dev})"
                    } else if recv_requested {
                        "正在开启本机文件接收 ({recv_dev})"
                    } else {
                        "本机文件接收未启动"
                    }
                }
                if recv_requested {
                    button {
                        r#type: "button",
                        class: "p-text-button",
                        onclick: move |_| {
                            state.write().stop_receiver();
                            announce(state, "已停止接收服务");
                        },
                        "停止接收"
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "p-text-button",
                        disabled: target.is_empty(),
                        onclick: move |_| {
                            spawn_background_receiver(state, t_recv.clone(), dev_name.clone());
                            announce(state, "正在开启本机文件接收…");
                        },
                        "开启接收"
                    }
                }
            }
            if transfers.is_empty() {
                div { class: "p-empty-state",
                    Icon { kind: IconKind::Files, size: 30 }
                    p { "还没有文件传输任务" }
                    small { "选择本地文件或文件夹，通过加密 TLS 通道发送到对方下载目录。" }
                }
            } else {
                div { class: "p-transfer-list",
                    for item in transfers {
                        {
                            let pct = item.progress.round() as i32;
                            let bar_style = format!("width: {:.0}%;", item.progress);
                            rsx! {
                                div { class: "p-queue-item",
                                    Icon { kind: IconKind::File, size: 17 }
                                    div { class: "p-queue-body",
                                        strong { "{item.name}" }
                                        small { "{item.detail} · {pct}%" }
                                        div { class: "p-mini-progress",
                                            span { style: "{bar_style}" }
                                        }
                                    }
                                    if item.status == TransferStatus::Done {
                                        Icon { kind: IconKind::CircleCheck, size: 18 }
                                    } else if item.status == TransferStatus::Failed {
                                        Icon { kind: IconKind::CircleAlert, size: 18 }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| match files::inbox() {
                    Ok(folder) => {
                        let _ = std::fs::create_dir_all(&folder);
                        let _ = std::process::Command::new("explorer.exe").arg(folder).spawn();
                    }
                    Err(e) => announce(state, e),
                },
                Icon { kind: IconKind::Folder, size: 15 }
                span { "打开接收目录" }
            }
            button {
                r#type: "button",
                class: "p-btn p-secondary",
                disabled: target.is_empty() || picker_busy,
                onclick: move |_| {
                    let target = t_dir.clone();
                    let tx = {
                        let mut st = state.write();
                        if st.file_picker_busy {
                            return;
                        }
                        st.file_picker_busy = true;
                        st.tx.clone()
                    };
                    std::thread::spawn(move || {
                        let paths = unsafe { files::pick_folders(std::ptr::null_mut()) };
                        let _ = tx.send(UiEvent::TransferFilesPicked { target, paths });
                    });
                },
                "发送文件夹…"
            }
            button {
                r#type: "button",
                class: "p-btn p-primary",
                disabled: target.is_empty() || picker_busy,
                onclick: move |_| {
                    let target = t_file.clone();
                    let tx = {
                        let mut st = state.write();
                        if st.file_picker_busy {
                            return;
                        }
                        st.file_picker_busy = true;
                        st.tx.clone()
                    };
                    std::thread::spawn(move || {
                        let paths = unsafe { files::pick_files(std::ptr::null_mut()) };
                        let _ = tx.send(UiEvent::TransferFilesPicked { target, paths });
                    });
                },
                Icon { kind: IconKind::Plus, size: 15 }
                span { "发送文件…" }
            }
        }
    }
}

const COMMUNITY_LINKS: &[(&str, &str, &str, IconKind)] = &[
    (
        "GitHub 开源仓库",
        "ATIpiu/PiuLink-Community · 源代码、发布版本与 GPL-3.0 协议",
        URL_GITHUB_REPO,
        IconKind::Github,
    ),
    (
        "QQ 交流与 BUG 反馈群",
        "blog.atipiu.org/community · 玩家交流、联机答疑与问题反馈",
        URL_QQ_GROUP,
        IconKind::MessageCircle,
    ),
    (
        "提交 GitHub Issue",
        "报告客户端 / 被控端 BUG 或提交新功能建议",
        URL_GITHUB_ISSUES,
        IconKind::CircleAlert,
    ),
];

const SOCIAL_LINKS: &[(&str, &str, &str, IconKind)] = &[
    ("ATIPIU 个人博客", "blog.atipiu.org", URL_BLOG, IconKind::Globe),
    ("哔哩哔哩", "B 站主页 · 演示与教程", URL_BILIBILI, IconKind::Sparkles),
    ("小红书", "@ATIPIU · 桌面与日常动态", URL_XHS, IconKind::Sparkles),
    ("抖音", "@ATIPIU · 更新速览", URL_DOUYIN, IconKind::Globe),
];

#[component]
fn CommunitySections() -> Element {
    rsx! {
        section { class: "p-modal-group",
            div { class: "p-modal-group-title", "开源仓库与交流反馈" }
            for (title, desc, url, icon_kind) in COMMUNITY_LINKS.iter().copied() {
                button {
                    r#type: "button",
                    class: "p-list-item",
                    onclick: move |_| open_external_url(url),
                    Icon { kind: icon_kind, size: 17 }
                    span {
                        strong { "{title}" }
                        small { "{desc}" }
                    }
                    Icon { kind: IconKind::ArrowUpRight, size: 16 }
                }
            }
        }
        section { class: "p-modal-group",
            div { class: "p-modal-group-title", "作者博客与社交媒体" }
            div { class: "p-social-grid",
                for (title, desc, url, icon_kind) in SOCIAL_LINKS.iter().copied() {
                    button {
                        r#type: "button",
                        class: "p-social-card",
                        onclick: move |_| open_external_url(url),
                        span { class: "p-social-card-icon",
                            Icon { kind: icon_kind, size: 16 }
                        }
                        span { class: "p-social-card-body",
                            strong { "{title}" }
                            small { "{desc}" }
                        }
                        Icon { kind: IconKind::ArrowUpRight, size: 14 }
                    }
                }
            }
        }
    }
}

fn render_about_modal(mut state: Signal<MatteUiState>) -> Element {
    let exe_path = state.read().exe_path.clone();
    let ver_label = settings::installed_version_label(&exe_path);

    rsx! {
        div { class: "p-modal-body",
            section { class: "p-modal-group",
                div { class: "p-about-hero",
                    div { class: "p-about-id",
                        span { class: "p-about-mark",
                            PiuLinkMark { size: 22 }
                        }
                        div { class: "p-about-meta",
                            h3 { "PiuLink Windows 客户端" }
                            p { "开源跨平台低延迟远程桌面与游戏串流 · GPL-3.0" }
                        }
                    }
                    span { class: "p-badge", "v{ver_label}" }
                }
            }
            CommunitySections {}
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-secondary",
                onclick: move |_| {
                    let mut st = state.write();
                    st.settings_tab = SettingsTab::Updates;
                    st.modal = ModalKind::Settings;
                },
                "检查版本更新"
            }
            button {
                r#type: "button",
                class: "p-btn p-primary",
                onclick: move |_| { state.write().modal = ModalKind::None; },
                "关闭"
            }
        }
    }
}

fn render_settings_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let scope = s.settings_scope;
    let tab = s.settings_tab;
    let exe_path = s.exe_path.clone();
    let dev = s.selected_device().cloned();
    let dev_id = dev.as_ref().and_then(|d| d.id.clone()).unwrap_or_default();
    let privacy_device = dev.as_ref().map(|d| d.target().to_owned());
    let privacy_enabled = privacy_device.is_some() && s.privacy_target == privacy_device;
    let dev_codec_modes = dev
        .as_ref()
        .and_then(|d| s.host_codec_modes.get(d.target()).copied());
    let codec_options = available_video_codecs(dev_codec_modes);
    let gamepad_modes = dev.as_ref().and_then(|d| s.host_gamepad_modes.get(d.target())).cloned().unwrap_or_default();
    let stgs = s.draft_settings.clone();
    let selected_gamepad = if gamepad_modes.contains(&stgs.extras.host_gamepad.as_str()) { stgs.extras.host_gamepad.clone() } else { String::new() };
    let custom_port_enabled = s.custom_port_enabled;
    let custom_port_input = s.custom_port_input.clone();
    let custom_port_error = s.custom_port_error.clone();
    let current_theme = s.matte_theme;
    let transparent = s.transparent;
    let reduced = s.reduced_motion;
    let logs_txt = s.logs_text.clone();
    let logs_loading = s.logs_loading;
    let diag_desc = s.diag_desc.clone();
    let diag_busy = s.diag_busy;
    let diag_res = s.diag_result.clone();
    let diag_confirm_open = s.diag_confirm_open;
    let diag_preview = s.diag_preview.clone();
    let upd_busy = s.update_busy;
    let upd_status = s.update_status.clone();
    let upd_rel = s.update_release.clone();
    let prepared_update = s.prepared_update.clone();
    let server_url_val = s.new_server_url.clone();
    let local_host = s.local_host.clone();
    let local_host_busy = s.local_host_busy;
    let fixed_pwd_setting = if s.home_fixed_pwd.is_empty() && !local_host.fixed_password.is_empty() {
        local_host.fixed_password.clone()
    } else {
        s.home_fixed_pwd.clone()
    };
    let busy = s.busy;
    drop(s);

    let ver_label = settings::installed_version_label(&exe_path);
    let exe_upd = exe_path.clone();
    let exe_dl = exe_path.clone();

    rsx! {
        div { class: "p-modal-body",
            div { style: "display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap; margin-bottom: 10px;",
                div { class: "p-scope-switch", style: "margin-bottom: 0;",
                    button {
                        r#type: "button",
                        class: if scope == SettingsScope::Client { "p-scope-btn is-active" } else { "p-scope-btn" },
                        onclick: move |_| { state.write().settings_scope = SettingsScope::Client; },
                        "客户端设置"
                    }
                    button {
                        r#type: "button",
                        class: if scope == SettingsScope::Host { "p-scope-btn is-active" } else { "p-scope-btn" },
                        onclick: move |_| {
                            {
                                let mut st = state.write();
                                st.settings_scope = SettingsScope::Host;
                                st.auth_devices_error.clear();
                                st.host_pwd_error.clear();
                                st.host_port_error.clear();
                            }
                            spawn_load_authorized_devices(state);
                            spawn_load_host_languages(state);
                        },
                        "被控端设置"
                    }
                }
                span { class: "p-note", style: "margin-top: 0;", "默认端口 {crate::devices::DEFAULT_PORT}" }
            }

            if scope == SettingsScope::Host {
                { render_host_settings_body(state) }
            } else {
                div { class: "p-tabs",
                    button {
                        r#type: "button",
                        class: if tab == SettingsTab::Stream { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().settings_tab = SettingsTab::Stream; },
                        "画面与连接"
                    }
                    button {
                        r#type: "button",
                        class: if tab == SettingsTab::Appearance { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().settings_tab = SettingsTab::Appearance; },
                        "外观体验"
                    }
                    button {
                        r#type: "button",
                        class: if tab == SettingsTab::Diagnostics { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| {
                            {
                                let mut st = state.write();
                                st.settings_tab = SettingsTab::Diagnostics;
                                st.logs_loading = true;
                            }
                            let tx = state.read().tx.clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(UiEvent::LogsLoaded(settings::load_logs()));
                            });
                        },
                        "日志与诊断"
                    }
                    button {
                        r#type: "button",
                        class: if tab == SettingsTab::Updates { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().settings_tab = SettingsTab::Updates; },
                        "版本与更新"
                    }
                    button {
                        r#type: "button",
                        class: if tab == SettingsTab::Community { "p-tab is-active" } else { "p-tab" },
                        onclick: move |_| { state.write().settings_tab = SettingsTab::Community; },
                        "社区与反馈"
                    }
                }

                match tab {
                    SettingsTab::Stream => rsx! {
                        section { class: "p-modal-group",
                            div { class: "p-modal-group-title", "自建服务器与本机接收安全" }
                            div { class: "p-setting-row", style: "margin-top: 0; gap: 8px;",
                                input {
                                    class: "p-field",
                                    style: "flex: 1;",
                                    autocomplete: "off",
                                    placeholder: "例如 http://1.2.3.4:5086/piulink/ 或 1.2.3.4:5086",
                                    value: "{server_url_val}",
                                    oninput: move |e| {
                                        state.write().new_server_url = e.value();
                                    },
                                }
                                button {
                                    r#type: "button",
                                    class: "p-btn p-primary",
                                    onclick: move |_| {
                                        let (url, exe, tx) = {
                                            let mut st = state.write();
                                            st.local_host_busy = true;
                                            (st.new_server_url.trim().to_string(), st.exe_path.clone(), st.tx.clone())
                                        };
                                        // 1. 保存到客户端本地配置
                                        save_personal_server_url(&url);
                                        // 2. 同步下发到本机后台 Host 立即生效并重新注册 9 位设备 ID（无需单独打开 Host UI）
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let result = settings::set_local_server_url(&exe, &url, &stop);
                                            let _ = tx.send(UiEvent::LocalInviteUpdated {
                                                result,
                                                notice: "已保存自建服务器地址并同步到本机服务",
                                            });
                                        });
                                    },
                                    "保存并生效"
                                }
                            }
                            // 本机接收连接总开关（默认开启，放在设置页控制）
                            div { class: "p-setting-row", style: "margin-top: 10px;",
                                span { "允许本机被远程连接（默认开启）" }
                                button {
                                    r#type: "button",
                                    class: if local_host.enabled { "p-btn p-secondary" } else { "p-btn p-primary" },
                                    disabled: local_host_busy || !local_host.installed,
                                    onclick: move |_| {
                                        let (exe, tx, turn_on) = {
                                            let mut st = state.write();
                                            st.local_host_busy = true;
                                            (st.exe_path.clone(), st.tx.clone(), !st.local_host.enabled)
                                        };
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let (result, notice) = if turn_on {
                                                (settings::enable_local_invite(&exe, &stop), "已开启本机远程接收")
                                            } else {
                                                (settings::disable_local_invite(&exe, &stop), "已关闭本机远程接收")
                                            };
                                            let _ = tx.send(UiEvent::LocalInviteUpdated { result, notice });
                                        });
                                    },
                                    if local_host_busy { "处理中…" } else if local_host.enabled { "已开启（点击关闭）" } else { "已关闭（点击开启）" }
                                }
                            }
                            // 固定密码设置（无人值守免弹窗）
                            div { class: "p-setting-row", style: "margin-top: 10px; gap: 8px;",
                                input {
                                    class: "p-field",
                                    r#type: "password",
                                    style: "flex: 1;",
                                    autocomplete: "off",
                                    placeholder: "本机固定密码（无人值守免弹窗，留空仅用临时密码）",
                                    value: "{fixed_pwd_setting}",
                                    oninput: move |e| {
                                        state.write().home_fixed_pwd = e.value();
                                    },
                                }
                                button {
                                    r#type: "button",
                                    class: "p-btn p-secondary",
                                    disabled: local_host_busy || !local_host.installed,
                                    onclick: move |_| {
                                        let (pwd, exe, tx) = {
                                            let mut st = state.write();
                                            st.local_host_busy = true;
                                            (st.home_fixed_pwd.trim().to_string(), st.exe_path.clone(), st.tx.clone())
                                        };
                                        std::thread::spawn(move || {
                                            let stop = AtomicBool::new(false);
                                            let result = settings::set_local_fixed_password(&exe, &pwd, &stop);
                                            let _ = tx.send(UiEvent::LocalInviteUpdated {
                                                result,
                                                notice: "已保存本机固定密码",
                                            });
                                        });
                                    },
                                    "保存固定密码"
                                }
                            }
                            p { class: "p-note", style: "margin-top: 4px;", "配置一次后自动持久化，主界面直接显示本机 9 位 ID 与临时密码。" }
                        }
                        section { class: "p-modal-group",
                            div { class: "p-modal-group-title", "画面与码率" }
                        if let Some(d) = dev {
                            div { class: "p-setting-row", style: "margin-top: 0;",
                                span { class: "p-note", style: "margin: 0;", "当前配置设备：{d.name}（同时更新默认设置）" }
                                {
                                    let target_for_disp = d.target().to_owned();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "p-btn p-ghost",
                                            disabled: busy,
                                            onclick: move |_| {
                                                spawn_action(state, Action::Displays(target_for_disp.clone()), "正在读取显示器列表…");
                                            },
                                            "选择目标显示器"
                                        }
                                    }
                                }
                            }
                        } else {
                            p { class: "p-note", style: "margin-top: 0;", "当前保存为全局默认串流参数，新连接或未单独配置的设备将自动生效。" }
                        }
                        label { class: "p-setting-row",
                            span { "分辨率" }
                            select {
                                class: "p-field",
                                value: "{stgs.resolution}",
                                onchange: move |e| {
                                    state.write().draft_settings.resolution = e.value();
                                    persist_draft_settings(state);
                                },
                                for res_opt in ["1280x720", "1920x1080", "1920x1200", "2560x1440", "2560x1600", "3440x1440", "3840x2160"] {
                                    option { value: "{res_opt}", selected: stgs.resolution == res_opt, "{res_opt}" }
                                }
                            }
                        }
                        label { class: "p-setting-row",
                            span { "目标帧率" }
                            select {
                                class: "p-field",
                                value: "{stgs.frames_per_second}",
                                onchange: move |e| {
                                    if let Ok(v) = e.value().parse::<u16>() {
                                        state.write().draft_settings.frames_per_second = v;
                                        persist_draft_settings(state);
                                    }
                                },
                                for fps_opt in [30u16, 60, 90, 120, 144, 165] {
                                    option { value: "{fps_opt}", selected: stgs.frames_per_second == fps_opt, "{fps_opt} FPS" }
                                }
                            }
                        }
                        label { class: "p-form-field",
                            "目标码率 "
                            strong { "{stgs.bitrate_kbps / 1000} Mbps ({stgs.bitrate_kbps} Kbps)" }
                        }
                        input {
                            class: "p-range",
                            r#type: "range",
                            min: "5000",
                            max: "120000",
                            step: "1000",
                            value: "{stgs.bitrate_kbps}",
                            oninput: move |e| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    state.write().draft_settings.bitrate_kbps = v;
                                }
                            },
                            onchange: move |e| {
                                if let Ok(v) = e.value().parse::<u32>() {
                                    state.write().draft_settings.bitrate_kbps = v;
                                    persist_draft_settings(state);
                                }
                            },
                        }
                        label { class: "p-setting-row",
                            span { "自动码率策略" }
                            select {
                                class: "p-field",
                                value: if !stgs.auto_bitrate { "fixed" } else { stgs.auto_bitrate_preference.as_str() },
                                onchange: move |e| {
                                    let val = e.value();
                                    {
                                        let mut st = state.write();
                                        if val == "fixed" {
                                            st.draft_settings.auto_bitrate = false;
                                        } else {
                                            st.draft_settings.auto_bitrate = true;
                                            st.draft_settings.auto_bitrate_preference = val;
                                        }
                                    }
                                    persist_draft_settings(state);
                                },
                                option { value: "balanced", selected: stgs.auto_bitrate && stgs.auto_bitrate_preference == "balanced", "自动 · 均衡" }
                                option { value: "stable", selected: stgs.auto_bitrate && stgs.auto_bitrate_preference == "stable", "自动 · 稳定" }
                                option { value: "quality", selected: stgs.auto_bitrate && stgs.auto_bitrate_preference == "quality", "自动 · 画质" }
                                option { value: "fixed", selected: !stgs.auto_bitrate, "固定码率" }
                            }
                        }
                        label { class: "p-setting-row",
                            span { "视频编码" }
                            select {
                                class: "p-field",
                                value: if codec_options.contains(&stgs.video_codec.as_str()) { stgs.video_codec.as_str() } else { "auto" },
                                onchange: move |e| {
                                    state.write().draft_settings.video_codec = e.value();
                                    persist_draft_settings(state);
                                },
                                for codec in codec_options.iter().copied() {
                                    option { value: "{codec}", selected: stgs.video_codec == codec, "{codec}" }
                                }
                            }
                        }
                        label { class: "p-setting-row",
                            span { "隐私屏 · 本次打开客户端期间" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: privacy_enabled,
                                disabled: privacy_device.is_none(),
                                title: "连接时要求主机使用虚拟屏幕并关闭物理屏幕，无法满足时停止连接",
                                onchange: move |e| {
                                    state.write().privacy_target = if e.checked() { privacy_device.clone() } else { None };
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "高动态范围画面（HDR）" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.enable_hdr,
                                onchange: move |e| {
                                    state.write().draft_settings.enable_hdr = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "4:4:4 色度采样" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.enable_yuv444,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.enable_yuv444 = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                    }
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "音频与输入" }
                        label { class: "p-setting-row",
                            span { "窗口模式" }
                            select {
                                class: "p-field",
                                value: "{stgs.display_mode}",
                                onchange: move |e| {
                                    state.write().draft_settings.display_mode = e.value();
                                    persist_draft_settings(state);
                                },
                                option { value: "fullscreen", selected: stgs.display_mode == "fullscreen", "全屏" }
                                option { value: "windowed", selected: stgs.display_mode == "windowed", "窗口" }
                                option { value: "borderless", selected: stgs.display_mode == "borderless", "无边框全屏" }
                            }
                        }
                        small { class: "p-hint", "全屏/串流快捷键：Ctrl + Alt + Shift + Q 断开 · X 切换全屏 · Z 释放鼠标 · S 性能统计" }
                        label { class: "p-setting-row",
                            span { "声道" }
                            select {
                                class: "p-field",
                                value: "{stgs.audio_configuration}",
                                onchange: move |e| {
                                    state.write().draft_settings.audio_configuration = e.value();
                                    persist_draft_settings(state);
                                },
                                option { value: "stereo", selected: stgs.audio_configuration == "stereo", "立体声" }
                                option { value: "5.1-surround", selected: stgs.audio_configuration == "5.1-surround", "5.1 环绕声" }
                                option { value: "7.1-surround", selected: stgs.audio_configuration == "7.1-surround", "7.1 环绕声" }
                            }
                        }
                        label { class: "p-setting-row",
                            span { "垂直同步 (VSync)" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.enable_vsync,
                                onchange: move |e| {
                                    state.write().draft_settings.enable_vsync = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "减少画面抖动" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.frame_pacing,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.frame_pacing = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "两端同时播放声音" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.play_audio_on_host,
                                onchange: move |e| {
                                    state.write().draft_settings.play_audio_on_host = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "切到其他窗口时静音" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.mute_on_focus_loss,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.mute_on_focus_loss = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "桌面绝对鼠标" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.desktop_mouse_mode,
                                onchange: move |e| {
                                    state.write().draft_settings.desktop_mouse_mode = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "主机麦克风接收方式" }
                            select {
                                value: stgs.extras.microphone_backend.clone(),
                                onchange: move |e| {
                                    state.write().draft_settings.extras.microphone_backend = e.value();
                                    persist_draft_settings(state);
                                },
                                option { value: "", "由主机选择" }
                                option { value: "wasapi", "Windows 虚拟音频（WASAPI）" }
                                option { value: "usbip", "USB/IP 虚拟麦克风（需在会话中手动开启）" }
                            }
                        }
                        if !gamepad_modes.is_empty() {
                            label { class: "p-setting-row",
                                span { "主机模拟手柄类型" }
                                select {
                                    value: selected_gamepad.clone(),
                                    onchange: move |e| {
                                        state.write().draft_settings.extras.host_gamepad = e.value();
                                        persist_draft_settings(state);
                                    },
                                    option { value: "", "沿用主机设置" }
                                    for mode in gamepad_modes {
                                        option { value: mode, {match mode { "x360" => "Xbox 360", "ds4" => "DualShock 4", "ds5" => "DualSense（USB/IP）", _ => "自动识别" }} }
                                    }
                                }
                            }
                        }
                        label { class: "p-setting-row",
                            span { "允许多个手柄" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.multi_controller,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.multi_controller = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "显示虚拟手柄" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.show_virtual_gamepad,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.show_virtual_gamepad = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "文本剪贴板同步" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.share_clipboard,
                                onchange: move |e| {
                                    state.write().draft_settings.share_clipboard = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                        label { class: "p-setting-row",
                            span { "显示性能浮层" }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: stgs.extras.show_performance_overlay,
                                onchange: move |e| {
                                    state.write().draft_settings.extras.show_performance_overlay = e.checked();
                                    persist_draft_settings(state);
                                },
                            }
                        }
                    }
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "高级网络端口（一般无需开启）" }
                        label { class: "p-setting-row",
                            span {
                                "使用自定义连接与扫描端口"
                                small { "未开启时，扫描和裸 IP 连接默认使用 {crate::devices::DEFAULT_PORT}" }
                            }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: custom_port_enabled,
                                onchange: move |e| {
                                    let on = e.checked();
                                    let mut st = state.write();
                                    st.custom_port_enabled = on;
                                    st.custom_port_error.clear();
                                    if !on {
                                        st.custom_port_input = crate::devices::DEFAULT_PORT.to_string();
                                        drop(st);
                                        if let Err(err) = crate::devices::set_custom_port(None) {
                                            state.write().custom_port_error = err;
                                        } else {
                                            announce(state, format!("已恢复默认连接端口 {}", crate::devices::DEFAULT_PORT));
                                        }
                                    }
                                },
                            }
                        }
                        if custom_port_enabled {
                            div { class: "p-port-row",
                                input {
                                    class: "p-field",
                                    placeholder: "{crate::devices::DEFAULT_PORT}",
                                    value: "{custom_port_input}",
                                    oninput: move |e| {
                                        let mut st = state.write();
                                        st.custom_port_input = e.value();
                                        st.custom_port_error.clear();
                                    },
                                }
                                button {
                                    r#type: "button",
                                    class: "p-btn p-secondary",
                                    onclick: move |_| {
                                        let raw = state.read().custom_port_input.trim().to_string();
                                        match raw.parse::<u16>() {
                                            Ok(port) if (crate::devices::MIN_CUSTOM_PORT..=crate::devices::MAX_CUSTOM_PORT).contains(&port) => {
                                                if let Err(err) = crate::devices::set_custom_port(Some(port)) {
                                                    state.write().custom_port_error = err;
                                                } else {
                                                    state.write().custom_port_error.clear();
                                                    announce(state, format!("已保存自定义连接与扫描端口 {port}"));
                                                }
                                            }
                                            _ => {
                                                state.write().custom_port_error = format!(
                                                    "请输入 {}–{} 之间的端口。",
                                                    crate::devices::MIN_CUSTOM_PORT,
                                                    crate::devices::MAX_CUSTOM_PORT
                                                );
                                            }
                                        }
                                    },
                                    "保存端口"
                                }
                            }
                        }
                        if !custom_port_error.is_empty() {
                            p { class: "p-form-error", "{custom_port_error}" }
                        }
                    }
                },
                SettingsTab::Appearance => rsx! {
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "主题" }
                        div { class: "p-theme-grid",
                            for (theme_opt, label, thumb_cls) in [
                                (settings::MatteTheme::Light, "浅色", "p-theme-thumb is-light"),
                                (settings::MatteTheme::Dark, "深色", "p-theme-thumb is-dark"),
                                (settings::MatteTheme::System, "跟随系统", "p-theme-thumb is-system"),
                            ] {
                                button {
                                    r#type: "button",
                                    class: if current_theme == theme_opt { "p-theme-card is-active" } else { "p-theme-card" },
                                    onclick: move |_| {
                                        state.write().matte_theme = theme_opt;
                                        if let Err(err) = settings::save_matte_theme(theme_opt) {
                                            announce(state, err);
                                        }
                                    },
                                    div { class: "{thumb_cls}",
                                        div { class: "p-theme-mini-card" }
                                        div { class: "p-theme-mini-card" }
                                        if current_theme == theme_opt {
                                            span { class: "p-theme-check", "✓" }
                                        }
                                    }
                                    span { class: "p-theme-label", "{label}" }
                                }
                            }
                        }
                    }
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "界面效果" }
                        label { class: "p-setting-row",
                            span {
                                "透明效果"
                                small { "关闭后使用更实的雾面底色" }
                            }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: transparent,
                                onchange: move |e| { state.write().transparent = e.checked(); },
                            }
                        }
                        label { class: "p-setting-row",
                            span {
                                "减少动态效果"
                                small { "减弱弹窗动画与过渡位移" }
                            }
                            input {
                                class: "p-switch",
                                r#type: "checkbox",
                                checked: reduced,
                                onchange: move |e| { state.write().reduced_motion = e.checked(); },
                            }
                        }
                        p { class: "p-note", "设置自动保存" }
                    }
                },
                SettingsTab::Diagnostics => rsx! {
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "客户端运行日志" }
                        div { class: "p-inline-actions", style: "margin-top: 0;",
                            button {
                                r#type: "button",
                                class: "p-btn p-secondary",
                                disabled: logs_loading,
                                onclick: move |_| {
                                    state.write().logs_loading = true;
                                    let tx = state.read().tx.clone();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(UiEvent::LogsLoaded(settings::load_logs()));
                                    });
                                },
                                "刷新日志"
                            }
                            button {
                                r#type: "button",
                                class: "p-btn p-ghost",
                                onclick: move |_| {
                                    let txt = state.read().logs_text.clone();
                                    if copy_text(&txt) {
                                        announce(state, "已复制日志");
                                    }
                                },
                                "复制日志"
                            }
                            button {
                                r#type: "button",
                                class: "p-btn p-ghost",
                                onclick: move |_| match settings::log_directory() {
                                    Ok(dir) => {
                                        let _ = std::fs::create_dir_all(&dir);
                                        let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
                                    }
                                    Err(e) => announce(state, e),
                                },
                                "打开日志目录"
                            }
                            button {
                                r#type: "button",
                                class: "p-btn p-danger",
                                onclick: move |_| match settings::clear_logs() {
                                    Ok(()) => {
                                        state.write().logs_text = "日志已清空。".to_string();
                                        announce(state, "日志已清空");
                                    }
                                    Err(e) => announce(state, e),
                                },
                                "清空"
                            }
                            button {
                                r#type: "button",
                                class: "p-btn p-secondary",
                                onclick: move |_| trigger_export_skill(state),
                                Icon { kind: IconKind::ArrowDownToLine, size: 15 }
                                span { "导出 AI 诊断 Skill" }
                            }
                        }
                        pre { class: "p-log-box",
                            if logs_loading { "正在读取日志…" } else { "{logs_txt}" }
                        }
                    }
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "上传脱敏诊断摘要" }
                        label { class: "p-form-field", style: "margin-top: 4px;", "问题描述（可选，自动过滤 IP、路径与链接）" }
                        input {
                            class: "p-field",
                            placeholder: "例如：切换分辨率后连接超时",
                            value: "{diag_desc}",
                            oninput: move |e| {
                                let mut st = state.write();
                                st.diag_desc = e.value();
                                st.diag_confirm_open = false;
                                st.diag_preview.clear();
                            },
                        }
                        if !diag_confirm_open {
                            div { class: "p-inline-actions",
                                button {
                                    r#type: "button",
                                    class: "p-btn p-primary",
                                    disabled: diag_busy,
                                    onclick: move |_| {
                                        let (desc, exe, tx) = {
                                            let mut st = state.write();
                                            if st.diag_busy {
                                                return;
                                            }
                                            st.diag_busy = true;
                                            (st.diag_desc.clone(), st.exe_path.clone(), st.tx.clone())
                                        };
                                        std::thread::spawn(move || {
                                            let res = settings::preview_diagnostics_json(&exe, &desc);
                                            let _ = tx.send(UiEvent::DiagnosticsPreviewReady(desc, res));
                                        });
                                    },
                                    Icon { kind: IconKind::Upload, size: 15 }
                                    span { if diag_busy { "正在上传…" } else { "上传诊断日志" } }
                                }
                            }
                        } else {
                            div { class: "p-banner", style: "margin-top: 10px;",
                                Icon { kind: IconKind::Shield, size: 16 }
                                span { "请核对下面的报告。报告包含应用版本、系统信息、诊断事件和你填写的描述。请确认描述中没有私人信息。" }
                            }
                            pre { class: "p-log-box", "{diag_preview}" }
                            div { class: "p-inline-actions",
                                button {
                                    r#type: "button",
                                    class: "p-btn p-secondary",
                                    disabled: diag_busy,
                                    onclick: move |_| {
                                        let mut st = state.write();
                                        st.diag_confirm_open = false;
                                        st.diag_preview.clear();
                                    },
                                    "取消"
                                }
                                button {
                                    r#type: "button",
                                    class: "p-btn p-primary",
                                    disabled: diag_busy,
                                    onclick: move |_| {
                                        let (preview, tx) = {
                                            let mut st = state.write();
                                            if !st.diag_confirm_open || st.diag_busy {
                                                return;
                                            }
                                            st.diag_confirm_open = false;
                                            st.diag_busy = true;
                                            (std::mem::take(&mut st.diag_preview), st.tx.clone())
                                        };
                                        std::thread::spawn(move || {
                                            let res = settings::upload_diagnostics(&preview);
                                            let _ = tx.send(UiEvent::DiagnosticsUploaded(res));
                                        });
                                    },
                                    Icon { kind: IconKind::Upload, size: 15 }
                                    span { "允许并上传" }
                                }
                            }
                        }
                        if !diag_res.is_empty() {
                            p { class: "p-note", "{diag_res}" }
                        }
                    }
                },
                SettingsTab::Updates => rsx! {
                    section { class: "p-modal-group",
                        div { class: "p-modal-group-title", "版本信息与增量更新" }
                        div { class: "p-banner",
                            span { class: "p-dot online" }
                            span { "当前客户端版本：{ver_label}" }
                        }
                        p { class: "p-note", "支持自动复用本地已有组件进行增量更新下载。" }
                        if !upd_status.is_empty() {
                            div { class: "p-banner",
                                Icon { kind: IconKind::CircleCheck, size: 16 }
                                span { "{upd_status}" }
                            }
                        }
                        div { class: "p-inline-actions",
                            if let Some(installer) = prepared_update.clone() {
                                button {
                                    r#type: "button",
                                    class: "p-btn p-primary",
                                    disabled: upd_busy,
                                    onclick: move |_| {
                                        let installer = installer.clone();
                                        let tx = state.read().tx.clone();
                                        state.write().update_busy = true;
                                        state.write().update_status = "正在重新校验安装包…".into();
                                        std::thread::spawn(move || {
                                            let _sta = UrlShellSta(unsafe {
                                                CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok()
                                            });
                                            let _ = tx.send(UiEvent::UpdateOpened(installer.open_verified()));
                                        });
                                    },
                                    "立即安装"
                                }
                            }
                            button {
                                r#type: "button",
                                class: if prepared_update.is_some() { "p-btn p-secondary" } else { "p-btn p-primary" },
                                disabled: upd_busy,
                                onclick: move |_| {
                                    state.write().update_busy = true;
                                    let exe = exe_upd.clone();
                                    let tx = state.read().tx.clone();
                                    std::thread::spawn(move || {
                                        let cancel = AtomicBool::new(false);
                                        let res = settings::check_for_update(&exe, &cancel);
                                        let _ = tx.send(UiEvent::UpdateChecked(res));
                                    });
                                },
                                if upd_busy { "检查中…" } else { "检查更新" }
                            }
                            if let Some(rel) = upd_rel {
                                if prepared_update.is_none() {
                                    button {
                                        r#type: "button",
                                        class: "p-btn p-secondary",
                                        disabled: upd_busy,
                                        onclick: move |_| {
                                            state.write().update_busy = true;
                                            let exe = exe_dl.clone();
                                            let rel_c = rel.clone();
                                            let tx = state.read().tx.clone();
                                            std::thread::spawn(move || {
                                                let cancel = AtomicBool::new(false);
                                                let res = settings::prepare_update(&exe, &rel_c, &cancel).map(|prep| {
                                                    let msg = format!(
                                                        "更新包已校验就绪（复用 {:.1} MB / 下载 {:.1} MB），点击「立即安装」开始升级。",
                                                        prep.reused as f64 / 1_048_576.0,
                                                        prep.downloaded as f64 / 1_048_576.0,
                                                    );
                                                    (msg, prep)
                                                });
                                                let _ = tx.send(UiEvent::UpdatePrepared(res));
                                            });
                                        },
                                        "下载增量更新"
                                    }
                                }
                            }
                        }
                    }
                },
                SettingsTab::Community => rsx! {
                    CommunitySections {}
                    section { class: "p-modal-group",
                        div { class: "p-about-hero",
                            span { class: "p-note", style: "margin-top: 0;", "PiuLink v{ver_label} · 开源免费远程桌面与游戏串流" }
                            button {
                                r#type: "button",
                                class: "p-btn p-secondary",
                                onclick: move |_| { state.write().modal = ModalKind::About; },
                                "关于 PiuLink"
                            }
                        }
                    }
                },
            }
            }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| {
                    {
                        let mut st = state.write();
                        clear_host_passwords(&mut st);
                        st.modal = ModalKind::None;
                    }
                    persist_draft_settings(state);
                },
                "关闭"
            }
            if scope == SettingsScope::Client && tab == SettingsTab::Stream {
                button {
                    r#type: "button",
                    class: "p-btn p-primary",
                    disabled: busy,
                    onclick: move |_| {
                        let (stgs_save, disp_save) = {
                            let st = state.read();
                            (st.draft_settings.clone(), st.draft_display.clone())
                        };
                        let default_res = crate::devices::save_default_stream_settings(&stgs_save);
                        if !dev_id.is_empty() {
                            spawn_action(
                                state,
                                Action::Configure(dev_id.clone(), stgs_save, disp_save),
                                "正在保存串流设置…",
                            );
                        } else {
                            match default_res {
                                Ok(()) => announce(state, "默认串流设置已保存"),
                                Err(err) => announce(state, format!("保存失败：{err}")),
                            }
                        }
                    },
                    "保存设置"
                }
            }
        }
    }
}

#[component]
fn LocalPasswordField(mut state: Signal<MatteUiState>) -> Element {
    let mut shown = use_signal(|| None::<Zeroizing<String>>);
    let mut pending = use_signal(|| false);
    let cancelled = use_hook(|| Arc::new(AtomicBool::new(false)));
    let on_exit = cancelled.clone();
    use_drop(move || on_exit.store(true, Ordering::Release));

    let mut request = move |copy: bool| {
        if *pending.peek() { return; }
        pending.set(true);
        let exe = state.peek().exe_path.clone();
        let stop = cancelled.clone();
        let worker_stop = stop.clone();
        spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                settings::reveal_local_password(&exe, &worker_stop)
            }).await;
            if stop.load(Ordering::Acquire) { return; }
            pending.set(false);
            match result {
                Ok(Ok(password)) if copy => {
                    let message = if copy_text(password.as_str()) {
                        "已复制本机连接密码"
                    } else {
                        "无法写入系统剪贴板"
                    };
                    announce(state, message);
                }
                Ok(Ok(password)) => shown.set(Some(password)),
                Ok(Err(error)) => announce(state, error),
                Err(_) => announce(state, "无法向本机接收组件请求连接密码"),
            }
        });
    };
    let mut show = request.clone();
    let visible = shown.read().is_some();
    let display = shown.read().as_ref().map(|p| p.as_str().to_owned()).unwrap_or_else(|| "●●●●●●".into());
    rsx! {
        label { class: "p-form-field", "当前连接密码" }
        div { class: "p-inline-actions", style: "margin-top: 0; align-items: center;",
            input { class: "p-field", style: "flex: 1; min-width: 180px;", readonly: true, value: "{display}" }
            button {
                r#type: "button", class: "p-btn p-secondary", disabled: *pending.read(),
                onclick: move |_| { if visible { shown.set(None); } else { show(false); } },
                if visible { "隐藏" } else { "显示" }
            }
            button {
                r#type: "button", class: "p-btn p-secondary", disabled: *pending.read(),
                onclick: move |_| request(true), "复制"
            }
        }
    }
}

fn render_host_settings_body(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let exe_path = s.exe_path.clone();
    let tx = s.tx.clone();
    let host = s.local_host.clone();
    let host_tab = s.host_tab;
    let host_langs = s.host_languages.clone();
    let audio_exclude_input = s.host_audio_exclude_input.clone();
    let busy = s.local_host_busy;
    let local_host_err = s.local_host_error.clone();
    let new_pwd = s.host_new_pwd_input.clone();
    let pwd_err = s.host_pwd_error.clone();
    let action_pwd = s.host_action_pwd_input.clone();
    let host_port_custom = s.host_port_custom_enabled;
    let public_rev = s.public_toggle_rev;
    let port_rev = s.host_port_toggle_rev;
    let host_port_input = s.host_port_input.clone();
    let host_port_err = s.host_port_error.clone();
    let devices = s.auth_devices.clone();
    let loading = s.auth_devices_loading;
    let dev_err = s.auth_devices_error.clone();
    drop(s);

    let exe_pwd = exe_path.clone();
    let exe_pub = exe_path.clone();
    let exe_port_reset = exe_path.clone();
    let exe_port_save = exe_path.clone();
    let tx_pwd = tx.clone();
    let tx_pub = tx.clone();
    let tx_port_reset = tx.clone();
    let tx_port_save = tx;

    let port_now = if host.host_port == 0 {
        crate::devices::DEFAULT_PORT
    } else {
        host.host_port
    };
    let addr_text = if host.addresses.is_empty() {
        "局域网自动获取".to_string()
    } else {
        host.addresses.join(" · ")
    };

    let device_count = host.authorized_device_count.map_or_else(|| "未知".to_string(), |count| format!("{count} 台"));
    let vdd_state = if host.vdd_enabled {
        "超级屏已开启"
    } else if host.vdd_installed {
        "虚拟屏就绪"
    } else {
        "物理屏采集"
    };
    let mic_state = if host.mic_ready { "已就绪" } else if host.mic_has_package { "待安装" } else { "未捆绑" };
    let ssh_state = if host.ssh_running { "已启动" } else { "未开启" };
    let net_state = if let Some(ip) = host.tailscale_ip.as_deref().filter(|_| host.tailscale_ready) {
        format!("TS {ip}")
    } else {
        host.addresses.first().cloned().unwrap_or_else(|| "局域网".to_string())
    };
    let pwd_state = if host.has_password { "已设连接密码" } else { "未设连接密码" };

    rsx! {
        div { class: "p-banner", style: "margin-top: 2px;",
            span { class: if host.ready { "p-dot online" } else { "p-dot" } }
            span {
                if !host.installed {
                    "未检测到本机被控组件"
                } else if host.ready {
                    if host.active_stream_count > 0 {
                        "正在被远程连接 ({host.active_stream_count}) · 端口 {port_now}/{port_now.saturating_add(1)}"
                    } else {
                        "本机被控服务已就绪 · 端口 {port_now}/{port_now.saturating_add(1)}"
                    }
                } else {
                    "正在启动本机被控服务…"
                }
            }
            div { style: "margin-left: auto; display: inline-flex; align-items: center; gap: 8px;",
                if let Some(fp) = host.host_fingerprint.clone() {
                    small { "{fp}" }
                }
                button {
                    r#type: "button",
                    class: "p-text-button",
                    disabled: busy || !host.installed,
                    onclick: move |_| {
                        spawn_refresh_host_all(state);
                    },
                    "刷新"
                }
            }
        }

        div { class: "p-host-status-grid",
            div { class: "p-host-stat", small { "安全密码" } strong { "{pwd_state}" } }
            div { class: "p-host-stat", small { "监听端口" } strong { ":{port_now} / {port_now.saturating_add(1)}" } }
            div { class: "p-host-stat", small { "网络地址" } strong { "{net_state}" } }
            div { class: "p-host-stat", small { "虚拟显示" } strong { "{vdd_state}" } }
            div { class: "p-host-stat", small { "虚拟麦克风" } strong { "{mic_state}" } }
            div { class: "p-host-stat", small { "OpenSSH" } strong { "{ssh_state}" } }
            div { class: "p-host-stat", small { "已授权设备" } strong { "{device_count}" } }
            div { class: "p-host-stat", small { "活跃串流" } strong { "{host.active_stream_count} 路" } }
        }

        div { class: "p-tabs",
            button {
                r#type: "button",
                class: if host_tab == HostSettingsTab::Security { "p-tab is-active" } else { "p-tab" },
                onclick: move |_| { state.write().host_tab = HostSettingsTab::Security; },
                "安全与授权"
            }
            button {
                r#type: "button",
                class: if host_tab == HostSettingsTab::DisplayRuntime { "p-tab is-active" } else { "p-tab" },
                onclick: move |_| { state.write().host_tab = HostSettingsTab::DisplayRuntime; },
                "显示与运行"
            }
            button {
                r#type: "button",
                class: if host_tab == HostSettingsTab::Network { "p-tab is-active" } else { "p-tab" },
                onclick: move |_| { state.write().host_tab = HostSettingsTab::Network; },
                "网络与端口"
            }
            button {
                r#type: "button",
                class: if host_tab == HostSettingsTab::FilesService { "p-tab is-active" } else { "p-tab" },
                onclick: move |_| {
                    state.write().host_tab = HostSettingsTab::FilesService;
                    spawn_load_host_languages(state);
                },
                "文件与服务"
            }
        }

        if !local_host_err.is_empty() {
            div { class: "p-banner p-error", role: "alert",
                Icon { kind: IconKind::CircleAlert, size: 16 }
                span { "{local_host_err}" }
            }
        }

        if host.has_password {
            div { class: "p-modal-group", style: "padding-top: 10px; padding-bottom: 10px;",
                label { class: "p-form-field", style: "margin-top: 0;",
                    "连接密码确认（修改设备信任、公网直连、端口或系统服务前填写，与连接密码相同）"
                }
                input {
                    class: "p-field",
                    r#type: "password",
                    placeholder: "输入本机连接密码",
                    value: "{action_pwd}",
                    oninput: move |e| {
                        let mut st = state.write();
                        st.host_action_pwd_input = e.value();
                        st.local_host_error.clear();
                        st.host_port_error.clear();
                        st.auth_devices_error.clear();
                    },
                }
            }
        }

        match host_tab {
            HostSettingsTab::Security => rsx! {
                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "本机连接密码" }
                    p { class: "p-note", style: "margin-top: 0;",
                        if host.has_password {
                            "所有远端连接与本机敏感操作均使用这一个连接密码；修改或重置密码无需输入旧密码。"
                        } else {
                            "尚未设置连接密码。设置后将同时用于远端连接验证与本机敏感操作确认。"
                        }
                    }
                    if host.has_password {
                        LocalPasswordField { state }
                    }
                    label { class: "p-form-field", if host.has_password { "设置 / 重置连接密码（无需旧密码）" } else { "设置连接密码" } }
                    div { class: "p-inline-actions", style: "margin-top: 0;",
                        input {
                            class: "p-field",
                            style: "flex: 1; min-width: 180px;",
                            r#type: "password",
                            placeholder: "8 到 128 个字符",
                            value: "{new_pwd}",
                            oninput: move |e| {
                                let mut st = state.write();
                                st.host_new_pwd_input = e.value();
                                st.host_pwd_error.clear();
                            },
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-primary",
                            disabled: busy,
                            onclick: move |_| {
                                let next = Zeroizing::new(state.read().host_new_pwd_input.clone());
                                let len = next.chars().count();
                                if !(8..=128).contains(&len)
                                    || next.chars().all(char::is_whitespace)
                                    || next.chars().any(char::is_control)
                                {
                                    state.write().host_pwd_error = "请输入 8 到 128 个字符的连接密码，不能全为空白或包含控制字符。".to_string();
                                    return;
                                }
                                state.write().local_host_busy = true;
                                let exe = exe_pwd.clone();
                                let tx = tx_pwd.clone();
                                std::thread::spawn(move || {
                                    let stop = AtomicBool::new(false);
                                    let result = settings::set_local_password(&exe, None, &next, &stop);
                                    let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
                                        kind: HostUpdateKind::Password,
                                        result,
                                        notice: "本机连接密码已更新",
                                        clear_passwords: true,
                                    });
                                });
                            },
                            if host.has_password { "保存新密码" } else { "设置密码" }
                        }
                    }
                    if !pwd_err.is_empty() {
                        p { class: "p-form-error", "{pwd_err}" }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "已授权设备 ({devices.len()})" }
                    if !dev_err.is_empty() {
                        p { class: "p-form-error", "{dev_err}" }
                    }
                    if loading && devices.is_empty() {
                        p { class: "p-note", "正在读取已授权设备…" }
                    } else if devices.is_empty() {
                        p { class: "p-note", "还没有已授权的远端设备。" }
                    } else {
                        for dev in devices {
                            {
                                let fp_trust = dev.fingerprint.clone();
                                let fp_remove = dev.fingerprint.clone();
                                let trusted = dev.trusted;
                                let has_pwd = host.has_password;
                                let meta = if dev.last_connected.is_empty() {
                                    if trusted { "自动信任 · 已授权".to_string() } else { "连接前需确认".to_string() }
                                } else if trusted {
                                    format!("自动信任 · 最近 {}", dev.last_connected)
                                } else {
                                    format!("连接前需确认 · 最近 {}", dev.last_connected)
                                };
                                rsx! {
                                    div { class: "p-setting-row",
                                        div {
                                            strong { "{dev.name}" }
                                            small { "{meta}" }
                                        }
                                        div { class: "p-inline-actions", style: "margin-top: 0;",
                                            button {
                                                r#type: "button",
                                                class: if trusted { "p-btn p-secondary" } else { "p-btn p-ghost" },
                                                disabled: loading,
                                                onclick: move |_| {
                                                    let pwd = effective_host_action_password(&state.read());
                                                    if has_pwd && pwd.is_empty() {
                                                        state.write().auth_devices_error = "请先在上方输入本机连接密码。".to_string();
                                                        return;
                                                    }
                                                    let (cmd, msg) = if trusted {
                                                        ("revokeDeviceTrust", "已取消自动信任")
                                                    } else {
                                                        ("trustDevice", "已设为自动信任")
                                                    };
                                                    spawn_change_authorized_device(
                                                        state,
                                                        fp_trust.clone(),
                                                        cmd,
                                                        if pwd.is_empty() { None } else { Some(pwd) },
                                                        msg,
                                                    );
                                                },
                                                if trusted { "取消信任" } else { "设为信任" }
                                            }
                                            button {
                                                r#type: "button",
                                                class: "p-btn p-danger",
                                                disabled: loading,
                                                onclick: move |_| {
                                                    let pwd = effective_host_action_password(&state.read());
                                                    if has_pwd && pwd.is_empty() {
                                                        state.write().auth_devices_error = "请先在上方输入本机连接密码。".to_string();
                                                        return;
                                                    }
                                                    spawn_change_authorized_device(
                                                        state,
                                                        fp_remove.clone(),
                                                        "removeDevice",
                                                        if pwd.is_empty() { None } else { Some(pwd) },
                                                        "已移除该设备授权",
                                                    );
                                                },
                                                "移除"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            HostSettingsTab::DisplayRuntime => rsx! {
                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "启动行为与会话保护" }
                    label { class: "p-setting-row",
                        span {
                            "开机自动就绪"
                            small { "登录 Windows 后自动在后台准备被控服务" }
                        }
                        input {
                            class: "p-switch",
                            r#type: "checkbox",
                            disabled: busy || !host.ready,
                            checked: host.auto_start,
                            onchange: move |e| {
                                spawn_host_pref(state, "autoStart", e.checked(), "已更新开机自启设置");
                            },
                        }
                    }
                    label { class: "p-setting-row",
                        span {
                            "静默驻留托盘"
                            small { "启动时不自动弹出被控端窗口" }
                        }
                        input {
                            class: "p-switch",
                            r#type: "checkbox",
                            disabled: busy || !host.ready,
                            checked: host.silent_start,
                            onchange: move |e| {
                                spawn_host_pref(state, "silentStart", e.checked(), "已更新静默托盘设置");
                            },
                        }
                    }
                    label { class: "p-setting-row",
                        span {
                            "离线窗口自动归位"
                            small { "断开虚拟屏或副屏时自动把应用窗口移回主桌面" }
                        }
                        input {
                            class: "p-switch",
                            r#type: "checkbox",
                            disabled: busy || !host.ready,
                            checked: host.recover_windows,
                            onchange: move |e| {
                                spawn_host_pref(state, "recoverWindows", e.checked(), "已更新窗口归位设置");
                            },
                        }
                    }
                    label { class: "p-setting-row",
                        span {
                            "残留会话自动守护"
                            small { "客户端异常断连后自动清理编码器与会话占用" }
                        }
                        input {
                            class: "p-switch",
                            r#type: "checkbox",
                            disabled: busy || !host.ready,
                            checked: host.session_guardian,
                            onchange: move |e| {
                                spawn_host_pref(state, "sessionGuardian", e.checked(), "已更新会话守护设置");
                            },
                        }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "声音屏蔽（按进程排除回声）" }
                    p { class: "p-note", style: "margin-top: 0;",
                        "多个进程名用逗号分隔。只有一个目标进程树运行时，主机会从串流音频中排除它。多个独立目标同时运行或排除录音无法启动时，串流音频会暂时静音；条件恢复后自动继续。"
                    }
                    input {
                        class: "p-field",
                        r#type: "text",
                        placeholder: "例如：QQ.exe, Discord.exe, KOOK.exe",
                        value: "{audio_exclude_input}",
                        oninput: move |e| {
                            state.write().host_audio_exclude_input = e.value();
                        },
                    }
                    div { class: "p-inline-actions", style: "margin-top: 8px; flex-wrap: wrap;",
                        for preset in ["QQ.exe", "WeChat.exe", "Discord.exe", "KOOK.exe"] {
                            button {
                                r#type: "button",
                                class: "p-btn p-ghost",
                                onclick: move |_| {
                                    let mut st = state.write();
                                    let mut items: Vec<String> = st
                                        .host_audio_exclude_input
                                        .split([',', ';', '\n'])
                                        .map(|s| s.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                        .collect();
                                    if let Some(pos) = items.iter().position(|x| x.eq_ignore_ascii_case(preset)) {
                                        items.remove(pos);
                                    } else {
                                        items.push(preset.to_string());
                                    }
                                    st.host_audio_exclude_input = items.join(", ");
                                },
                                "+ {preset}"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-primary",
                            onclick: move |_| {
                                let val = state.read().host_audio_exclude_input.clone();
                                match save_audio_exclude_processes(&val) {
                                    Ok(()) => announce(state, "声音屏蔽进程已保存（串流中自动生效）"),
                                    Err(err) => announce(state, format!("保存失败：{err}")),
                                }
                            },
                            "保存屏蔽列表"
                        }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "超级隐私虚拟屏 (MttVDD) 与窗口修复" }
                    p { class: "p-note", style: "margin-top: 0;",
                        "状态：{host.vdd_status}。因微软尚未签发 WHQL 目录签名，整合安装包不强制静默写入未经签名验证的虚拟显示驱动；你可下方一键安装或启用。"
                    }
                    div { class: "p-inline-actions", style: "margin-top: 8px;",
                        if host.vdd_installed {
                            button {
                                r#type: "button",
                                class: if host.vdd_enabled { "p-btn p-secondary" } else { "p-btn p-primary" },
                                disabled: busy || !host.ready,
                                onclick: move |_| {
                                    let act = if host.vdd_enabled { "disableVdd" } else { "createVdd" };
                                    let msg = if host.vdd_enabled { "已关闭超级隐私虚拟屏" } else { "已创建超级隐私虚拟屏" };
                                    spawn_host_action(state, act, msg);
                                },
                                if host.vdd_enabled { "关闭虚拟屏" } else { "创建虚拟屏" }
                            }
                        } else {
                            button {
                                r#type: "button",
                                class: "p-btn p-primary",
                                disabled: busy || !host.ready,
                                onclick: move |_| { spawn_host_action(state, "wingetVdd", "已打开 winget 安装虚拟屏驱动"); },
                                "一键安装 VDD (winget)"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openVddReleases", "已打开官方 MttVDD 下载页"); },
                            "官方驱动页"
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "recoverWindows", "已将屏幕外窗口移回主桌面"); },
                            "找回窗口"
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "repairDesktop", "已执行桌面布局修复"); },
                            "修复桌面"
                        }
                        if host.active_stream_count > 0 {
                            button {
                                r#type: "button",
                                class: "p-btn p-danger",
                                disabled: busy || !host.ready,
                                onclick: move |_| { spawn_host_action(state, "disconnectStream", "已断开当前远端串流会话"); },
                                "断开当前串流"
                            }
                        }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "远程麦克风与 USB/IP 手柄" }
                    p { class: "p-note", style: "margin-top: 0;", "状态：{host.mic_status}" }
                    div { class: "p-inline-actions", style: "margin-top: 8px;",
                        if host.mic_has_package && !host.mic_ready {
                            button {
                                r#type: "button",
                                class: "p-btn p-primary",
                                disabled: busy || !host.ready,
                                onclick: move |_| { spawn_host_action(state, "installMic", "已完成虚拟麦克风安装"); },
                                "安装 PiuLinkMic（WASAPI）"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openSoundSettings", "已打开 Windows 声音设置"); },
                            "Windows 声音设置"
                        }
                    }
                }
            },
            HostSettingsTab::Network => rsx! {
                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "本机网络、公网直连与被控端口" }
                    p { class: "p-note", style: "margin-top: 0;", "局域网 IP：{addr_text}" }
                    p { class: "p-note", style: "margin-top: 4px;",
                        if let Some(ip) = host.tailscale_ip.as_deref().filter(|_| host.tailscale_ready) {
                            "Tailscale 私有组网已连接：{ip}"
                        } else {
                            "Tailscale 未连接或未安装（跨网自动通过 P2P 打洞直连）。"
                        }
                    }
                    label { class: "p-setting-row",
                        span {
                            "允许公网直连"
                            small { "允许从其他网络发起 P2P 或公网连接请求" }
                        }
                        for _k in [format!("{public_rev}-{}", host.public_enabled)] {
                            {
                                let exe_pub = exe_pub.clone();
                                let tx_pub = tx_pub.clone();
                                rsx! {
                                    input {
                                        key: "{_k}",
                                        class: "p-switch",
                                        r#type: "checkbox",
                                        disabled: busy || !host.ready,
                                        checked: host.public_enabled,
                                        onchange: move |e| {
                                            let desired = e.checked();
                                            let pwd = effective_host_action_password(&state.read());
                                            if host.has_password && pwd.is_empty() {
                                                let mut st = state.write();
                                                st.host_port_error = "请先在上方输入本机连接密码。".to_string();
                                                st.local_host_error = st.host_port_error.clone();
                                                st.public_toggle_rev = st.public_toggle_rev.saturating_add(1);
                                                drop(st);
                                                announce(state, "请先输入本机连接密码");
                                                return;
                                            }
                                            state.write().local_host_busy = true;
                                            let exe = exe_pub.clone();
                                            let tx = tx_pub.clone();
                                            std::thread::spawn(move || {
                                                let stop = AtomicBool::new(false);
                                                let pwd_opt = if pwd.is_empty() { None } else { Some(pwd.as_str()) };
                                                let result = settings::set_local_public(&exe, desired, pwd_opt, &stop);
                                                let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
                                                    kind: HostUpdateKind::Public,
                                                    result,
                                                    notice: if desired { "已开启公网直连" } else { "已关闭公网直连" },
                                                    clear_passwords: false,
                                                });
                                            });
                                        },
                                    }
                                }
                            }
                        }
                    }
                    label { class: "p-setting-row",
                        span {
                            "启用高级自定义被控端口"
                            small { "默认端口 {crate::devices::DEFAULT_PORT}，修改后会重启本机串流服务" }
                        }
                        for _k in [format!("{port_rev}-{host_port_custom}")] {
                            {
                                let exe_port_reset = exe_port_reset.clone();
                                let tx_port_reset = tx_port_reset.clone();
                                rsx! {
                                    input {
                                        key: "{_k}",
                                        class: "p-switch",
                                        r#type: "checkbox",
                                        disabled: busy || !host.ready,
                                        checked: host_port_custom,
                                        onchange: move |e| {
                                            let on = e.checked();
                                            if !on {
                                                let pwd = effective_host_action_password(&state.read());
                                                if host.has_password && pwd.is_empty() {
                                                    let mut st = state.write();
                                                    st.host_port_error = "恢复默认端口需在上方输入本机连接密码。".to_string();
                                                    st.local_host_error = st.host_port_error.clone();
                                                    st.host_port_toggle_rev = st.host_port_toggle_rev.saturating_add(1);
                                                    drop(st);
                                                    announce(state, "恢复默认端口需先输入本机连接密码");
                                                    return;
                                                }
                                                {
                                                    let mut st = state.write();
                                                    st.host_port_custom_enabled = false;
                                                    st.host_port_dirty = true;
                                                    st.host_port_error.clear();
                                                    st.local_host_busy = true;
                                                }
                                                let exe = exe_port_reset.clone();
                                                let tx = tx_port_reset.clone();
                                                std::thread::spawn(move || {
                                                    let stop = AtomicBool::new(false);
                                                    let pwd_opt = if pwd.is_empty() { None } else { Some(pwd.as_str()) };
                                                    let result = settings::set_local_host_port(&exe, None, pwd_opt, &stop);
                                                    let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
                                                        kind: HostUpdateKind::Port,
                                                        result,
                                                        notice: "已恢复默认被控端口，正在重启串流服务",
                                                        clear_passwords: false,
                                                    });
                                                });
                                            } else {
                                                let mut st = state.write();
                                                st.host_port_custom_enabled = true;
                                                st.host_port_dirty = true;
                                                st.host_port_error.clear();
                                            }
                                        },
                                    }
                                }
                            }
                        }
                    }
                    if host_port_custom {
                        div { class: "p-port-row",
                            input {
                                class: "p-field",
                                placeholder: "{crate::devices::DEFAULT_PORT}",
                                value: "{host_port_input}",
                                oninput: move |e| {
                                    let mut st = state.write();
                                    st.host_port_input = e.value();
                                    st.host_port_dirty = true;
                                    st.host_port_error.clear();
                                },
                            }
                            button {
                                r#type: "button",
                                class: "p-btn p-secondary",
                                disabled: busy || !host.ready,
                                onclick: move |_| {
                                    let (raw, pwd) = {
                                        let st = state.read();
                                        (
                                            st.host_port_input.trim().to_string(),
                                            effective_host_action_password(&st),
                                        )
                                    };
                                    let Ok(port) = raw.parse::<u16>() else {
                                        state.write().host_port_error = "请输入有效的数字端口。".to_string();
                                        return;
                                    };
                                    if !(crate::devices::MIN_CUSTOM_PORT..=crate::devices::MAX_CUSTOM_PORT).contains(&port) {
                                        state.write().host_port_error = format!(
                                            "被控端口须在 {} 到 {} 之间。",
                                            crate::devices::MIN_CUSTOM_PORT,
                                            crate::devices::MAX_CUSTOM_PORT
                                        );
                                        return;
                                    }
                                    if host.has_password && pwd.is_empty() {
                                        state.write().host_port_error = "请先在上方输入本机连接密码。".to_string();
                                        return;
                                    }
                                    state.write().local_host_busy = true;
                                    let exe = exe_port_save.clone();
                                    let tx = tx_port_save.clone();
                                    std::thread::spawn(move || {
                                        let stop = AtomicBool::new(false);
                                        let pwd_opt = if pwd.is_empty() { None } else { Some(pwd.as_str()) };
                                        let result = settings::set_local_host_port(&exe, Some(port), pwd_opt, &stop);
                                        let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
                                            kind: HostUpdateKind::Port,
                                            result,
                                            notice: "被控端口已保存，正在重启串流服务",
                                            clear_passwords: false,
                                        });
                                    });
                                },
                                "应用端口"
                            }
                        }
                    }
                    if !host_port_err.is_empty() {
                        p { class: "p-form-error", "{host_port_err}" }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "OpenSSH 远端终端与浏览器免安装投屏" }
                    p { class: "p-note", style: "margin-top: 0;", "{host.ssh_status} · 账户 {host.ssh_username} · 端口 {host.ssh_port}" }
                    div { class: "p-inline-actions", style: "margin-top: 8px;",
                        button {
                            r#type: "button",
                            class: if host.ssh_running { "p-btn p-secondary" } else { "p-btn p-primary" },
                            disabled: busy || !host.ready,
                            onclick: move |_| {
                                let (act, msg) = if host.ssh_running {
                                    ("disableSsh", "已停止 OpenSSH 服务")
                                } else {
                                    ("enableSsh", "已启用 OpenSSH 远端终端服务")
                                };
                                spawn_host_action(state, act, msg);
                            },
                            if host.ssh_running { "停止 OpenSSH" } else { "启用 OpenSSH" }
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openWebAccess", "已打开网页投屏窗口"); },
                            "网页免安装访问…"
                        }
                    }
                }
            },
            HostSettingsTab::FilesService => rsx! {
                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "文件收发与通道状态" }
                    p { class: "p-note", style: "margin-top: 0;",
                        "伴随服务(48011)：",
                        if host.companion_listening { "监听中" } else { "待机" },
                        " · 文件传输(48012)：",
                        if host.file_transfer_listening { "监听中" } else { "待机" }
                    }
                    if !host.file_inbox.is_empty() {
                        p { class: "p-note", style: "margin-top: 4px;", "收件目录：{host.file_inbox}" }
                    }
                    div { class: "p-inline-actions", style: "margin-top: 8px;",
                        button {
                            r#type: "button",
                            class: "p-btn p-primary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openSendFiles", "正在打开文件发送窗口"); },
                            "发送文件到设备…"
                        }
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openInbox", "已打开收件目录"); },
                            "打开收件目录"
                        }
                    }
                }

                section { class: "p-modal-group",
                    div { class: "p-modal-group-title", "被控端界面语言、日志与完整控制台" }
                    if !host_langs.options.is_empty() {
                        label { class: "p-setting-row",
                            span { "被控端界面语言" }
                            select {
                                class: "p-field",
                                value: "{host_langs.selected}",
                                onchange: move |e| { spawn_set_host_language(state, e.value()); },
                                for opt in host_langs.options.iter() {
                                    option {
                                        value: "{opt.code}",
                                        selected: opt.code == host_langs.selected,
                                        "{opt.display_name}"
                                    }
                                }
                            }
                        }
                    }
                    div { class: "p-inline-actions", style: "margin-top: 8px;",
                        button {
                            r#type: "button",
                            class: "p-btn p-secondary",
                            disabled: busy || !host.ready,
                            onclick: move |_| { spawn_host_action(state, "openHostLogs", "已打开被控端日志目录"); },
                            "打开被控端日志"
                        }
                    }
                }
            },
        }
    }
}

fn spawn_host_pref(
    mut state: Signal<MatteUiState>,
    name: &'static str,
    value: bool,
    notice: &'static str,
) {
    let exe = state.read().exe_path.clone();
    let tx = state.read().tx.clone();
    state.write().local_host_busy = true;
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::set_local_host_pref(&exe, name, value, &stop);
        let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
            kind: HostUpdateKind::General,
            result,
            notice,
            clear_passwords: false,
        });
    });
}

fn spawn_host_action(
    mut state: Signal<MatteUiState>,
    action: &'static str,
    notice: &'static str,
) {
    let requires_pwd = matches!(
        action,
        "enableSsh" | "disableSsh" | "disableVdd" | "wingetVdd" | "openHostConsole"
    );
    let (exe, tx, pwd, has_pwd) = {
        let s = state.read();
        (
            s.exe_path.clone(),
            s.tx.clone(),
            effective_host_action_password(&s),
            s.local_host.has_password,
        )
    };
    if requires_pwd && has_pwd && pwd.is_empty() {
        let msg = "请先在上方输入本机连接密码。";
        state.write().local_host_error = msg.to_string();
        announce(state, msg);
        return;
    }
    state.write().local_host_busy = true;
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let pwd_opt = (requires_pwd && !pwd.is_empty()).then_some(pwd.as_str());
        let result = settings::run_local_host_action(&exe, action, pwd_opt, &stop);
        let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
            kind: HostUpdateKind::General,
            result,
            notice,
            clear_passwords: false,
        });
    });
}

fn spawn_refresh_host_all(mut state: Signal<MatteUiState>) {
    let (exe, tx) = {
        let s = state.read();
        (s.exe_path.clone(), s.tx.clone())
    };
    {
        let mut s = state.write();
        s.local_host_busy = true;
        s.auth_devices_loading = true;
    }
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::run_local_host_action(&exe, "refreshStatus", None, &stop);
        let _ = tx.send(UiEvent::LocalHostSettingsUpdated {
            kind: HostUpdateKind::General,
            result,
            notice: "已刷新本机被控状态",
            clear_passwords: false,
        });
        let devices = settings::list_authorized_devices(&exe, &stop);
        let _ = tx.send(UiEvent::AuthorizedDevicesLoaded {
            result: devices,
            notice: None,
        });
        let langs = settings::local_host_languages(&exe, &stop);
        let _ = tx.send(UiEvent::HostLanguagesLoaded {
            result: langs,
            notice: None,
        });
    });
}

fn spawn_load_host_languages(state: Signal<MatteUiState>) {
    let exe = state.read().exe_path.clone();
    let tx = state.read().tx.clone();
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::local_host_languages(&exe, &stop);
        let _ = tx.send(UiEvent::HostLanguagesLoaded {
            result,
            notice: None,
        });
    });
}

fn spawn_set_host_language(state: Signal<MatteUiState>, code: String) {
    let exe = state.read().exe_path.clone();
    let tx = state.read().tx.clone();
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::set_local_host_language(&exe, &code, &stop);
        let _ = tx.send(UiEvent::HostLanguagesLoaded {
            result,
            notice: Some("已切换被控端语言"),
        });
    });
}

fn spawn_load_authorized_devices(mut state: Signal<MatteUiState>) {
    let exe = state.read().exe_path.clone();
    let tx = state.read().tx.clone();
    state.write().auth_devices_loading = true;
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::list_authorized_devices(&exe, &stop);
        let _ = tx.send(UiEvent::AuthorizedDevicesLoaded {
            result,
            notice: None,
        });
    });
}

fn spawn_change_authorized_device(
    mut state: Signal<MatteUiState>,
    fingerprint: String,
    command: &'static str,
    password: Option<Zeroizing<String>>,
    notice: &'static str,
) {
    let exe = state.read().exe_path.clone();
    let tx = state.read().tx.clone();
    state.write().auth_devices_loading = true;
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = settings::change_authorized_device(
            &exe,
            &fingerprint,
            command,
            password.as_deref().map(|s| s.as_str()),
            &stop,
        );
        let _ = tx.send(UiEvent::AuthorizedDevicesLoaded {
            result,
            notice: Some(notice),
        });
    });
}

fn render_remove_confirm_modal(mut state: Signal<MatteUiState>) -> Element {
    let s = state.read();
    let target = s.selected_device().map(|d| d.target().to_owned()).unwrap_or_default();
    let name = s.selected_device().map(|d| d.name.clone()).unwrap_or_default();
    let busy = s.busy;
    drop(s);

    rsx! {
        div { class: "p-modal-body",
            p { "确认从本机设备列表中移除「{name}」吗？" }
        }
        div { class: "p-modal-foot",
            button {
                r#type: "button",
                class: "p-btn p-ghost",
                onclick: move |_| { state.write().modal = ModalKind::None; },
                "取消"
            }
            button {
                r#type: "button",
                class: "p-btn p-danger",
                disabled: busy || target.is_empty(),
                onclick: move |_| {
                    spawn_action(state, Action::Remove(target.clone()), "正在移除设备…");
                },
                "确认移除"
            }
        }
    }
}

fn audio_exclude_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        paths.push(
            std::path::PathBuf::from(dir)
                .join("PiuLink")
                .join("Host")
                .join("audio-exclude-processes.txt"),
        );
    }
    if let Some(dir) = std::env::var_os("PROGRAMDATA") {
        paths.push(
            std::path::PathBuf::from(dir)
                .join("PiuLink")
                .join("Host")
                .join("audio-exclude-processes.txt"),
        );
    }
    paths
}

fn load_audio_exclude_processes() -> String {
    for path in audio_exclude_paths() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let cleaned = text.trim();
            if !cleaned.is_empty() {
                return cleaned.to_string();
            }
        }
    }
    String::new()
}

fn save_audio_exclude_processes(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    let paths = audio_exclude_paths();
    let mut saved_any = false;
    let mut last_err = None;
    for path in paths {
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                last_err = Some(e.to_string());
                continue;
            }
        }
        match std::fs::write(&path, trimmed) {
            Ok(()) => saved_any = true,
            Err(e) => last_err = Some(e.to_string()),
        }
    }
    if saved_any {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| "无法写入声音屏蔽配置".into()))
    }
}
