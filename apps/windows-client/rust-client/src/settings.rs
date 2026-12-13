#[path = "settings/access.rs"]
mod access;
#[path = "settings/authorized_devices.rs"]
mod authorized_devices;
#[path = "settings/connection_history.rs"]
mod connection_history;
#[path = "settings/dialog_template.rs"]
mod dialog_template;
#[path = "settings/logs.rs"]
mod logs;
#[path = "settings/profile.rs"]
mod profile;
#[path = "settings/routes.rs"]
mod routes;
#[path = "settings/skill_export.rs"]
mod skill_export;
#[path = "settings/ssh.rs"]
mod ssh;
#[path = "settings/system.rs"]
mod system;
#[path = "settings/update.rs"]
mod update;

use self::system::{wide, Installation};
use crate::commands::Device;
use crate::window_style::{self as style, Bounds, Fonts, FrameClock, Spring};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, SystemServices::SS_CENTER},
    UI::{
        Controls::{
            DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETSEL, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT,
            ODS_SELECTED, ODT_BUTTON,
        },
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus, VK_ESCAPE},
        WindowsAndMessaging::*,
    },
};

pub(crate) use connection_history::{choose_connection_history, Selection as HistorySelection};
pub(crate) use profile::edit_profile;
pub(crate) use routes::edit_routes;
pub(crate) use skill_export::{export_skill_zip, pick_skill_save_path};
pub(crate) use ssh::open_device_ssh;
pub(crate) use system::{
    load_matte_theme, save_matte_theme, system_prefers_dark, Appearance, Layout, MatteTheme, Theme,
};
pub(crate) const APPEARANCE_CHANGED: u32 = WM_APP + 20;

#[derive(Clone, Default)]
pub(crate) struct LocalHostSummary {
    pub installed: bool,
    pub ready: bool,
    pub enabled: bool,
    pub link: Option<zeroize::Zeroizing<String>>,
    pub approval_id: Option<uuid::Uuid>,
    pub approval_label: Option<String>,
    pub has_password: bool,
    pub public_enabled: bool,
    pub host_port: u16,
    pub addresses: Vec<String>,
    pub host_fingerprint: Option<String>,
    pub authorized_device_count: Option<u32>,
    pub auto_start: bool,
    pub silent_start: bool,
    pub recover_windows: bool,
    pub session_guardian: bool,
    pub vdd_installed: bool,
    pub vdd_enabled: bool,
    pub vdd_status: String,
    pub mic_ready: bool,
    pub mic_has_package: bool,
    pub mic_status: String,
    pub tailscale_ready: bool,
    pub tailscale_ip: Option<String>,
    pub ssh_running: bool,
    pub ssh_status: String,
    pub ssh_username: String,
    pub ssh_port: u16,
    pub active_stream_count: u32,
    pub companion_listening: bool,
    pub file_transfer_listening: bool,
    pub file_inbox: String,
    pub device_id: Option<String>,
    pub temp_password: String,
    pub fixed_password: String,
    pub server_url: String,
    pub relay_enabled: bool,
}

impl LocalHostSummary {
    fn from_state(state: access::State) -> Self {
        let (approval_id, approval_label) = match state.approval {
            Some(req) => (Some(req.id), Some(req.label)),
            None => (None, None),
        };
        Self {
            installed: true,
            ready: state.ready,
            enabled: state.enabled,
            link: state.link,
            approval_id,
            approval_label,
            has_password: state.has_password,
            public_enabled: state.public_enabled,
            host_port: if state.host_port == 0 {
                crate::devices::DEFAULT_PORT
            } else {
                state.host_port
            },
            addresses: state.addresses,
            host_fingerprint: state.host_fingerprint,
            authorized_device_count: state.authorized_device_count,
            auto_start: state.auto_start,
            silent_start: state.silent_start,
            recover_windows: state.recover_windows,
            session_guardian: state.session_guardian,
            vdd_installed: state.vdd_installed,
            vdd_enabled: state.vdd_enabled,
            vdd_status: state.vdd_status,
            mic_ready: state.mic_ready,
            mic_has_package: state.mic_has_package,
            mic_status: state.mic_status,
            tailscale_ready: state.tailscale_ready,
            tailscale_ip: state.tailscale_ip,
            ssh_running: state.ssh_running,
            ssh_status: state.ssh_status,
            ssh_username: state.ssh_username,
            ssh_port: if state.ssh_port == 0 { 22 } else { state.ssh_port },
            active_stream_count: state.active_stream_count,
            companion_listening: state.companion_listening,
            file_transfer_listening: state.file_transfer_listening,
            file_inbox: state.file_inbox,
            device_id: state.device_id,
            temp_password: state.temp_password,
            fixed_password: state.fixed_password,
            server_url: state.server_url,
            relay_enabled: state.relay_enabled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostLanguageOption {
    pub code: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostLanguagesState {
    pub selected: String,
    pub options: Vec<HostLanguageOption>,
}

impl From<access::Languages> for HostLanguagesState {
    fn from(value: access::Languages) -> Self {
        Self {
            selected: value.selected,
            options: value
                .options
                .into_iter()
                .map(|o| HostLanguageOption {
                    code: o.code,
                    display_name: o.display_name,
                })
                .collect(),
        }
    }
}

pub(crate) fn local_host_installed(executable: &Path) -> bool {
    access::Target::beside(executable).is_some_and(|target| target.is_installed())
}

pub(crate) enum LocalHostPoll {
    Ready(LocalHostSummary),
    Offline(LocalHostSummary),
    TransientBusy,
}

pub(crate) fn query_local_access_summary(executable: &Path, stop: &AtomicBool) -> LocalHostPoll {
    let Some(target) = access::Target::beside(executable) else {
        return LocalHostPoll::Offline(LocalHostSummary::default());
    };
    if !target.is_installed() {
        return LocalHostPoll::Offline(LocalHostSummary::default());
    }
    match target.request(access::Command::Status, stop) {
        Ok(state) => LocalHostPoll::Ready(LocalHostSummary::from_state(state)),
        Err(_) => match target.check_pipe_state() {
            access::ConnectFailure::NotRunning => LocalHostPoll::Offline(LocalHostSummary {
                installed: true,
                ..LocalHostSummary::default()
            }),
            _ => LocalHostPoll::TransientBusy,
        },
    }
}

fn issue_and_poll_invite(
    executable: &Path,
    command: access::Command,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    let mut state = target.request(command, stop)?;
    for _ in 0..18 {
        if state.link.is_some() || stop.load(Ordering::Relaxed) {
            break;
        }
        thread::sleep(Duration::from_millis(120));
        if let Ok(next) = target.request(access::Command::Status, stop) {
            state = next;
        }
    }
    Ok(LocalHostSummary::from_state(state))
}

pub(crate) fn enable_local_invite(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    issue_and_poll_invite(executable, access::Command::Enable, stop)
}

pub(crate) fn rotate_local_invite(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    issue_and_poll_invite(executable, access::Command::Rotate, stop)
}

pub(crate) fn approve_local_request(
    executable: &Path,
    id: uuid::Uuid,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(access::Command::Approve(id), stop)
        .map(LocalHostSummary::from_state)
}

pub(crate) fn disable_local_invite(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(access::Command::Disable, stop)
        .map(LocalHostSummary::from_state)
}

/// 同步更新后台 Host 的自建服务器地址并立即触发重新注册 9 位设备 ID
/// 参数：executable - 当前控制端可执行路径；server_url - 服务器地址（支持纯 IP）；stop - 取消标志
/// 返回：更新后的本机 Host 状态摘要
pub(crate) fn set_local_server_url(
    executable: &Path,
    server_url: &str,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(access::Command::SetServerUrl(server_url.to_owned()), stop)
        .map(LocalHostSummary::from_state)
}

/// 同步设置后台 Host 的固定密码（无人值守）并立即刷新服务端密码摘要
/// 参数：executable - 当前控制端可执行路径；fixed_password - 新固定密码（留空表示关闭）；stop - 取消标志
/// 返回：更新后的本机 Host 状态摘要
pub(crate) fn set_local_fixed_password(
    executable: &Path,
    fixed_password: &str,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(access::Command::SetFixedPassword(fixed_password.to_owned()), stop)
        .map(LocalHostSummary::from_state)
}

/// 刷新后台 Host 的 6 位随机临时密码并同步到自建服务器
/// 参数：executable - 当前控制端可执行路径；stop - 取消标志
/// 返回：更新后的本机 Host 状态摘要
pub(crate) fn refresh_local_temp_password(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(access::Command::RefreshTempPassword, stop)
        .map(LocalHostSummary::from_state)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuthorizedDeviceSummary {
    pub fingerprint: String,
    pub name: String,
    pub trusted: bool,
    pub last_connected: String,
}

impl From<access::AuthorizedDevice> for AuthorizedDeviceSummary {
    fn from(d: access::AuthorizedDevice) -> Self {
        Self {
            fingerprint: d.fingerprint,
            name: d.name,
            trusted: d.trusted,
            last_connected: d.last_connected,
        }
    }
}

pub(crate) fn list_authorized_devices(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<Vec<AuthorizedDeviceSummary>, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    let state = target.request(access::Command::Devices, stop)?;
    Ok(state
        .devices
        .unwrap_or_default()
        .into_iter()
        .map(AuthorizedDeviceSummary::from)
        .collect())
}

pub(crate) fn change_authorized_device(
    executable: &Path,
    fingerprint: &str,
    command: &str,
    password: Option<&str>,
    stop: &AtomicBool,
) -> Result<Vec<AuthorizedDeviceSummary>, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    let action = match command {
        "trustDevice" => access::DeviceAction::Trust,
        "revokeDeviceTrust" => access::DeviceAction::RevokeTrust,
        "removeDevice" => access::DeviceAction::Remove,
        _ => return Err("不支持的设备操作。".to_owned()),
    };
    let state = target.request(
        access::Command::ChangeDevice {
            fingerprint: fingerprint.to_owned(),
            action,
            password: password.map(|p| zeroize::Zeroizing::new(p.to_owned())),
        },
        stop,
    )?;
    Ok(state
        .devices
        .unwrap_or_default()
        .into_iter()
        .map(AuthorizedDeviceSummary::from)
        .collect())
}

pub(crate) fn set_local_public(
    executable: &Path,
    enabled: bool,
    password: Option<&str>,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(
            access::Command::SetPublic {
                enabled,
                password: password.map(|p| zeroize::Zeroizing::new(p.to_owned())),
            },
            stop,
        )
        .map(LocalHostSummary::from_state)
}

pub(crate) fn reveal_local_password(executable: &Path, stop: &AtomicBool) -> Result<zeroize::Zeroizing<String>, String> {
    let target = access::Target::beside(executable)
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target.request(access::Command::RevealPassword, stop)?.current_password
        .ok_or_else(|| "本机接收组件没有提供连接密码。".to_owned())
}

pub(crate) fn set_local_password(
    executable: &Path,
    current_password: Option<&str>,
    new_password: &str,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(
            access::Command::SetPassword {
                current_password: current_password.map(|p| zeroize::Zeroizing::new(p.to_owned())),
                new_password: zeroize::Zeroizing::new(new_password.to_owned()),
            },
            stop,
        )
        .map(LocalHostSummary::from_state)
}

pub(crate) fn set_local_host_port(
    executable: &Path,
    port: Option<u16>,
    password: Option<&str>,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(
            access::Command::SetHostPort {
                port,
                password: password.map(|p| zeroize::Zeroizing::new(p.to_owned())),
            },
            stop,
        )
        .map(LocalHostSummary::from_state)
}

pub(crate) fn set_local_host_pref(
    executable: &Path,
    name: &str,
    value: bool,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(
            access::Command::SetHostPref {
                name: name.to_owned(),
                value,
            },
            stop,
        )
        .map(LocalHostSummary::from_state)
}

pub(crate) fn run_local_host_action(
    executable: &Path,
    action: &str,
    password: Option<&str>,
    stop: &AtomicBool,
) -> Result<LocalHostSummary, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    target
        .request(
            access::Command::HostAction {
                action: action.to_owned(),
                password: password.map(|p| zeroize::Zeroizing::new(p.to_owned())),
            },
            stop,
        )
        .map(LocalHostSummary::from_state)
}

pub(crate) fn local_host_languages(
    executable: &Path,
    stop: &AtomicBool,
) -> Result<HostLanguagesState, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    let state = target.request(access::Command::Language, stop)?;
    Ok(state.languages.map(HostLanguagesState::from).unwrap_or_default())
}

pub(crate) fn set_local_host_language(
    executable: &Path,
    code: &str,
    stop: &AtomicBool,
) -> Result<HostLanguagesState, String> {
    let target = access::Target::beside(executable)
        .filter(|t| t.is_installed())
        .ok_or_else(|| "这台电脑没有安装 PiuLink 本机接收组件。".to_owned())?;
    let state = target.request(access::Command::SetLanguage(code.to_owned()), stop)?;
    Ok(state.languages.map(HostLanguagesState::from).unwrap_or_default())
}

pub(crate) fn load_logs() -> Result<String, String> {
    logs::recent()
}

pub(crate) fn clear_logs() -> Result<(), String> {
    logs::clear()
}

pub(crate) fn log_directory() -> Result<PathBuf, String> {
    logs::directory()
}

pub(crate) fn installed_version_label(executable: &Path) -> String {
    if let Some(inst) = system::installation(executable) {
        inst.version
    } else {
        include_str!("../installer-version.txt").trim().to_owned()
    }
}

pub(crate) fn preview_diagnostics_json(executable: &Path, description: &str) -> Result<String, String> {
    let version = installed_version_label(executable);
    logs::preview_json(&version, description)
}

pub(crate) fn diagnostic_env_summary() -> String {
    logs::device_summary()
}

pub(crate) fn diagnostic_events_json() -> Vec<serde_json::Value> {
    logs::recent_events_json()
}

pub(crate) fn upload_diagnostics(preview: &str) -> Result<String, String> {
    logs::upload_preview(preview)
}

#[derive(Clone, Debug)]
pub(crate) struct UpdateRelease {
    pub version: String,
    pub bytes: u64,
    inner: update::Release,
}

#[derive(Clone)]
pub(crate) struct PreparedUpdate {
    pub path: PathBuf,
    pub downloaded: u64,
    pub reused: u64,
    inner: update::Prepared,
}

impl PreparedUpdate {
    pub(crate) fn open_verified(&self) -> Result<(), String> {
        let _file = self.inner.verified_handle(&AtomicBool::new(false))?;
        system::open(null_mut(), self.path.as_os_str())
    }
}

pub(crate) fn check_for_update(
    executable: &Path,
    cancelled: &AtomicBool,
) -> Result<Option<UpdateRelease>, String> {
    let inst = system::installation(executable).ok_or_else(|| {
        "当前运行为便携版或开发构建，仅 Windows 整合安装版支持在线增量更新。".to_owned()
    })?;
    Ok(update::check(&inst, cancelled)?.map(|inner| UpdateRelease {
        version: inner.version.clone(),
        bytes: inner.bytes,
        inner,
    }))
}

pub(crate) fn prepare_update(
    executable: &Path,
    release: &UpdateRelease,
    cancelled: &AtomicBool,
) -> Result<PreparedUpdate, String> {
    let inst = system::installation(executable).ok_or_else(|| {
        "当前运行为便携版或开发构建，仅 Windows 整合安装版支持在线增量更新。".to_owned()
    })?;
    let prepared = update::prepare(&inst, &release.inner, cancelled)?;
    Ok(PreparedUpdate {
        path: prepared.path.clone(),
        downloaded: prepared.downloaded,
        reused: prepared.reused,
        inner: prepared,
    })
}

const WORKER_COMPLETE: u32 = WM_APP + 21;
const WIDTH: i32 = 752;
const HEIGHT: i32 = 580;
const RAIL_WIDTH: i32 = 196;
const ACCESS_TAB: u16 = 500;
const APPEARANCE_TAB: u16 = 501;
const UPDATE_TAB: u16 = 502;
const DIAGNOSTIC_TAB: u16 = 503;
const GUIDE_TAB: u16 = 504;
const CLOSE: u16 = 505;
const THEME: u16 = 506;
const LAYOUT: u16 = 507;
const APPLY_APPEARANCE: u16 = 508;
const HOST_LANGUAGE: u16 = 509;
const UPDATE: u16 = 510;
const UPDATE_RESET: u16 = 511;
const PACKAGE_MANAGER: u16 = 512;
const UNINSTALL_PACKAGE: u16 = 513;
const RELOAD_LOG: u16 = 520;
const COPY_LOG: u16 = 521;
const OPEN_LOGS: u16 = 522;
const CLEAR_LOG: u16 = 523;
const UPLOAD: u16 = 524;
const REPO: u16 = 530;
const SUPPORT: u16 = 531;
const SET_HOST_LANGUAGE: u16 = 532;
const ACCESS_REFRESH: u16 = 540;
const ACCESS_INVITE: u16 = 541;
const ACCESS_STOP: u16 = 542;
const ACCESS_APPROVE: u16 = 544;
const ACCESS_INFO: u16 = 547;
const ACCESS_QR: u16 = 548;
const ACCESS_BACK: u16 = 549;
const ACCESS_QR_COPY: u16 = 550;
const STATUS: u16 = 552;
const ACCESS_TIMER: usize = 1;
const RAIL_ANIM_TIMER: usize = 3;

pub(crate) fn record_event(code: &str) {
    logs::record(code);
}

pub(crate) unsafe fn open(owner: HWND, executable: &Path) -> Result<(), String> {
    open_panel(owner, executable, Page::Appearance, Context::Settings).map(|_| ())
}

pub(crate) unsafe fn open_local_access(owner: HWND, executable: &Path) -> Result<(), String> {
    open_panel(owner, executable, Page::Access, Context::Settings).map(|_| ())
}

enum Context {
    Settings,
    Routes(routes::Panel),
    Ssh(Box<ssh::Panel>),
}

#[repr(C)]
pub(super) struct WindowState {
    pub(super) dialog: RefCell<Dialog>,
    pub(super) chrome: Rc<RefCell<SharedChrome>>,
}

#[derive(Clone, Copy)]
struct ChromeMeta {
    hwnd: HWND,
    y: i32,
    muted: bool,
    in_field: bool,
}

pub(super) struct SharedChrome {
    palette: Palette,
    heading: HWND,
    status: HWND,
    has_sidebar: bool,
    is_qr_page: bool,
    controls: Vec<ChromeMeta>,
}

impl SharedChrome {
    unsafe fn control_color(&self, message: u32, dc: HDC, child: HWND) -> HBRUSH {
        let meta = self.controls.iter().find(|c| c.hwnd == child).copied();
        if meta.is_some_and(|m| m.in_field)
            || matches!(message, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX)
        {
            SetTextColor(dc, self.palette.text);
            SetBkColor(dc, self.palette.colors.rail_light);
            return self.palette.field_brush;
        }
        let on_canvas = child == self.heading
            || child == self.status
            || (!self.has_sidebar && !self.is_qr_page && meta.is_some_and(|c| c.y < 102));
        let muted = meta.is_some_and(|c| c.muted);
        SetTextColor(
            dc,
            if muted {
                self.palette.colors.muted
            } else {
                self.palette.text
            },
        );
        SetBkColor(
            dc,
            if on_canvas {
                self.palette.background
            } else {
                self.palette.card
            },
        );
        if message == WM_CTLCOLORSTATIC {
            SetBkMode(dc, TRANSPARENT as i32);
        }
        if on_canvas {
            self.palette.background_brush
        } else {
            self.palette.card_brush
        }
    }
}

unsafe fn open_panel(
    owner: HWND,
    executable: &Path,
    page: Page,
    context: Context,
) -> Result<Option<Device>, String> {
    let class_name = wide("PiuLinkNativeSettings");
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        lpfnWndProc: Some(window_proc),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        style: CS_HREDRAW | CS_VREDRAW,
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
        return Err("无法注册 PiuLink 设置窗口。".into());
    }
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: WIDTH * dpi / 96,
        bottom: HEIGHT * dpi / 96,
    };
    let flags = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    AdjustWindowRectEx(
        &mut rect,
        flags,
        0,
        WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME,
    );
    let mut parent = RECT::default();
    GetWindowRect(owner, &mut parent);
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
    let mut monitor_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    GetMonitorInfoW(monitor, &mut monitor_info);
    let work = monitor_info.rcWork;
    let x = (parent.left + (parent.right - parent.left - width) / 2)
        .clamp(work.left, (work.right - width).max(work.left));
    let y = (parent.top + (parent.bottom - parent.top - height) / 2)
        .clamp(work.top, (work.bottom - height).max(work.top));
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME,
        class_name.as_ptr(),
        wide(match page {
            Page::Access => "PiuLink · 允许连接本机",
            Page::Routes => "PiuLink · 连接线路",
            Page::Ssh | Page::SshTerminal | Page::SshFiles => "PiuLink · SSH 与 SFTP",
            _ => "PiuLink · 应用设置",
        })
        .as_ptr(),
        flags,
        x,
        y,
        width,
        height,
        owner,
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return Err("无法打开 PiuLink 设置窗口。".into());
    }
    let dialog = Dialog::new(hwnd, owner, executable, dpi, page, context);
    let chrome = dialog.chrome.clone();
    let dark = dialog.appearance.dark();
    let colors = chrome.borrow().palette.colors;
    style::apply_caption(hwnd, colors, dark);

    let state = Box::new(WindowState {
        dialog: RefCell::new(dialog),
        chrome,
    });
    SetWindowLongPtrW(
        hwnd,
        GWLP_USERDATA,
        (&*state as *const WindowState) as isize,
    );
    style::popovers::animate_modal_entrance(hwnd);
    {
        let mut dlg = state.dialog.borrow_mut();
        dlg.show(page);
        match page {
            Page::Access => {
                dlg.refresh_access(false);
                SetTimer(hwnd, ACCESS_TIMER, 1800, None);
            }
            Page::Routes => dlg.load_routes(),
            Page::Ssh => {
                dlg.load_ssh_fields();
                SetTimer(hwnd, ssh::TIMER, 50, None);
            }
            _ => dlg.load_languages(),
        }
    }
    EnableWindow(owner, 0);
    ShowWindow(hwnd, SW_SHOWNORMAL);
    SetFocus(GetDlgItem(
        hwnd,
        match page {
            Page::Access => ACCESS_INVITE,
            Page::Routes => routes::LIST,
            Page::Ssh => ssh::HOST,
            _ => APPEARANCE_TAB,
        } as i32,
    ));
    let mut message = MSG::default();
    loop {
        if IsWindow(hwnd) == 0 {
            break;
        }
        let next = GetMessageW(&mut message, null_mut(), 0, 0);
        if next <= 0 {
            if next == 0 {
                PostQuitMessage(message.wParam as i32);
            }
            break;
        }
        if message.message == WM_KEYDOWN
            && message.wParam == VK_ESCAPE as usize
            && GetDlgCtrlID(message.hwnd) != i32::from(ssh::TERMINAL)
        {
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
        } else if IsDialogMessageW(hwnd, &message) == 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    if IsWindow(hwnd) != 0 {
        DestroyWindow(hwnd);
    }
    EnableWindow(owner, 1);
    SetForegroundWindow(owner);
    if state.dialog.borrow().appearance_changed {
        PostMessageW(owner, APPEARANCE_CHANGED, 0, 0);
    }
    let routes = state.dialog.borrow_mut().routes.take();
    Ok(routes.and_then(|panel| panel.applied))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Update,
    Diagnostics,
    Guide,
    Access,
    AuthorizedDevices,
    InviteCode,
    Routes,
    Ssh,
    SshTerminal,
    SshFiles,
}

struct Control {
    hwnd: HWND,
    id: u16,
    bounds: Bounds,
    capsule: Option<(Bounds, bool)>,
    font: Typography,
    page: Option<Page>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Typography {
    Body,
    Section,
    Emphasis,
    SmallMuted,
    Title,
    Mono,
}

pub(super) struct Palette {
    pub(super) colors: style::Colors,
    pub(super) background: u32,
    pub(super) text: u32,
    pub(super) card: u32,
    pub(super) border: u32,
    pub(super) background_brush: HBRUSH,
    pub(super) card_brush: HBRUSH,
    pub(super) rail_brush: HBRUSH,
    pub(super) field_brush: HBRUSH,
}

impl Palette {
    unsafe fn new(dark: bool) -> Self {
        let colors = style::Colors::load(dark);
        let (background, text, card, border) =
            (colors.canvas, colors.ink, colors.card, colors.border);
        Self {
            colors,
            background,
            text,
            card,
            border,
            background_brush: CreateSolidBrush(background),
            card_brush: CreateSolidBrush(card),
            rail_brush: CreateSolidBrush(colors.rail),
            field_brush: CreateSolidBrush(colors.rail_light),
        }
    }
}

impl Drop for Palette {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.background_brush);
            DeleteObject(self.card_brush);
            DeleteObject(self.rail_brush);
            DeleteObject(self.field_brush);
        }
    }
}

enum Work {
    Checked(Option<update::Release>),
    Downloaded(update::Prepared),
    Verified(PathBuf, std::fs::File),
    Logs(String),
    Uploaded(String),
    AccessUpdated(access::State, AccessReply),
    AuthorizedDevices(Vec<access::AuthorizedDevice>, Option<access::DeviceOutcome>),
    Languages(Option<access::Languages>, bool),
    Routes(routes::Outcome),
    SshPublicKey(String),
}

#[derive(Clone, Copy)]
enum AccessReply {
    Quiet,
    Refreshed,
    Enabled,
    Disabled,
    Approved,
}

enum UpdateStage {
    Ready,
    Available(update::Release),
    Downloaded(update::Prepared),
}

fn tab_target_y(page: Page) -> f32 {
    let idx = match page {
        Page::Appearance => 0,
        Page::Access | Page::AuthorizedDevices => 1,
        Page::Update => 2,
        Page::Diagnostics => 3,
        Page::Guide => 4,
        _ => 0,
    };
    (72 + idx * 43) as f32
}

pub(super) struct Dialog {
    hwnd: HWND,
    owner: HWND,
    executable: PathBuf,
    controls: Vec<Control>,
    fonts: Fonts,
    chrome: Rc<RefCell<SharedChrome>>,
    appearance: Appearance,
    appearance_changed: bool,
    page: Page,
    rail_pill_y: Spring,
    anim_clock: FrameClock,
    pending_copy_invite: bool,
    pending_show_qr: bool,
    heading: HWND,
    status: HWND,
    log_view: HWND,
    report_text: HWND,
    version_label: HWND,
    update_button: HWND,
    installation: Option<Installation>,
    local_access: Option<access::Target>,
    access_state: access::State,
    authorized_devices: Vec<access::AuthorizedDevice>,
    authorized_requested: bool,
    languages: Option<access::Languages>,
    invite_code: Option<qrcode::QrCode>,
    routes: Option<routes::Panel>,
    ssh: Option<Box<ssh::Panel>>,
    stage: UpdateStage,
    cancellation: Option<Arc<AtomicBool>>,
    send: mpsc::Sender<Result<Work, String>>,
    receive: mpsc::Receiver<Result<Work, String>>,
}

impl Dialog {
    unsafe fn new(
        hwnd: HWND,
        owner: HWND,
        executable: &Path,
        dpi: i32,
        page: Page,
        context: Context,
    ) -> Self {
        let appearance = Appearance::load();
        let (send, receive) = mpsc::channel();
        let (routes, ssh) = match context {
            Context::Routes(routes) => (Some(routes), None),
            Context::Ssh(ssh) => (None, Some(ssh)),
            Context::Settings => (None, None),
        };
        let chrome = Rc::new(RefCell::new(SharedChrome {
            palette: Palette::new(appearance.dark()),
            heading: null_mut(),
            status: null_mut(),
            has_sidebar: routes.is_none() && ssh.is_none() && page != Page::InviteCode,
            is_qr_page: page == Page::InviteCode,
            controls: Vec::new(),
        }));
        let mut dialog = Self {
            hwnd,
            owner,
            executable: executable.to_path_buf(),
            controls: Vec::new(),
            fonts: Fonts::new(dpi),
            chrome,
            appearance,
            appearance_changed: false,
            page,
            rail_pill_y: Spring::new(tab_target_y(page)),
            anim_clock: FrameClock::new(),
            pending_copy_invite: false,
            pending_show_qr: false,
            heading: null_mut(),
            status: null_mut(),
            log_view: null_mut(),
            report_text: null_mut(),
            version_label: null_mut(),
            update_button: null_mut(),
            installation: if matches!(page, Page::Access | Page::Routes | Page::Ssh) {
                None
            } else {
                system::installation(executable)
            },
            local_access: access::Target::beside(executable),
            access_state: access::State::default(),
            authorized_devices: Vec::new(),
            authorized_requested: false,
            languages: None,
            invite_code: None,
            routes,
            ssh,
            stage: UpdateStage::Ready,
            cancellation: None,
            send,
            receive,
        };
        dialog.initialize();
        dialog.sync_chrome_meta();
        dialog
    }

    fn has_sidebar(&self) -> bool {
        self.routes.is_none() && self.ssh.is_none() && self.page != Page::InviteCode
    }

    fn sync_chrome_meta(&self) {
        if let Ok(mut ch) = self.chrome.try_borrow_mut() {
            ch.heading = self.heading;
            ch.status = self.status;
            ch.has_sidebar = self.has_sidebar();
            ch.is_qr_page = self.page == Page::InviteCode;
            ch.controls = self
                .controls
                .iter()
                .map(|c| ChromeMeta {
                    hwnd: c.hwnd,
                    y: c.bounds.y,
                    muted: c.font == Typography::SmallMuted,
                    in_field: c.capsule.is_some(),
                })
                .collect();
        }
    }

    unsafe fn initialize(&mut self) {
        let label = Bounds::new;
        self.heading = self.add(
            "STATIC",
            "",
            0,
            0,
            label(28, 18, 680, 40),
            None,
            Typography::Title,
        );
        self.status = self.add(
            "STATIC",
            "",
            0,
            STATUS,
            label(28, 522, 570, 46),
            None,
            Typography::SmallMuted,
        );
        self.button("关闭", CLOSE, label(624, 528, 100, 36), None);
        match self.page {
            Page::Routes => return self.initialize_routes(),
            Page::Ssh => return self.initialize_ssh(),
            _ => {}
        }
        for (index, (title, id)) in [
            ("通用与外观", APPEARANCE_TAB),
            ("本机被控准入", ACCESS_TAB),
            ("版本与更新", UPDATE_TAB),
            ("诊断与日志", DIAGNOSTIC_TAB),
            ("使用说明", GUIDE_TAB),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                title,
                id,
                label(14, 72 + index as i32 * 43, RAIL_WIDTH - 28, 36),
                None,
            );
        }

        let appearance = Some(Page::Appearance);
        self.section("界面外观", label(240, 88, 220, 20), appearance);
        self.text("主题配色", label(240, 124, 160, 24), appearance);
        let theme = self.combo(
            THEME,
            label(448, 117, 256, 160),
            appearance,
            &["跟随 Windows", "日间 · 冰霜", "夜间 · 冰晶"],
        );
        SendMessageW(theme, CB_SETCURSEL, self.appearance.theme as usize, 0);
        self.text("画质工作台布局", label(240, 168, 160, 24), appearance);
        let layout = self.combo(
            LAYOUT,
            label(448, 161, 256, 130),
            appearance,
            &["分组列表", "直接选档"],
        );
        SendMessageW(layout, CB_SETCURSEL, self.appearance.layout as usize, 0);
        self.button(
            "应用外观",
            APPLY_APPEARANCE,
            label(580, 208, 124, 34),
            appearance,
        );
        self.section("本机服务", label(240, 282, 220, 20), appearance);
        self.text("接收端状态语言", label(240, 322, 140, 24), appearance);
        let host_language = self.combo(
            HOST_LANGUAGE,
            label(390, 316, 192, 164),
            appearance,
            &["正在读取…"],
        );
        SendMessageW(host_language, CB_SETCURSEL, 0, 0);
        self.button(
            "应用语言",
            SET_HOST_LANGUAGE,
            label(592, 316, 112, 34),
            appearance,
        );
        EnableWindow(host_language, 0);

        let updates = Some(Page::Update);
        self.section("版本状态", label(240, 88, 220, 20), updates);
        self.version_label = self.add(
            "STATIC",
            "",
            0,
            0,
            label(240, 118, 464, 24),
            updates,
            Typography::Emphasis,
        );
        self.refresh_version_label();
        self.muted(
            "自动复用本地已有组件，仅增量下载变更内容",
            label(240, 148, 464, 22),
            updates,
        );
        self.update_button = self.button("检查更新", UPDATE, label(240, 192, 148, 36), updates);
        self.button("重新检查", UPDATE_RESET, label(398, 192, 112, 36), updates);
        self.section("安装与卸载", label(240, 282, 220, 20), updates);
        self.muted(
            "通过系统应用设置修复或卸载整合端组件",
            label(240, 312, 464, 22),
            updates,
        );
        self.button(
            "管理已安装应用",
            PACKAGE_MANAGER,
            label(240, 348, 144, 34),
            updates,
        );
        self.button(
            "打开卸载程序…",
            UNINSTALL_PACKAGE,
            label(396, 348, 140, 34),
            updates,
        );

        let diagnostics = Some(Page::Diagnostics);
        self.section("客户端日志", label(240, 88, 220, 20), diagnostics);
        self.log_view = self.boxed_multiline_edit(
            0,
            ES_READONLY as u32,
            label(240, 116, 464, 178),
            diagnostics,
            Typography::Body,
        );
        for (index, (title, id)) in [
            ("刷新日志", RELOAD_LOG),
            ("复制日志", COPY_LOG),
            ("日志目录", OPEN_LOGS),
            ("清空日志", CLEAR_LOG),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                title,
                id,
                label(240 + index as i32 * 118, 304, 110, 32),
                diagnostics,
            );
        }
        self.section("提交诊断摘要", label(240, 378, 240, 20), diagnostics);
        self.muted(
            "仅上传脱敏事件摘要与问题描述，不附带完整原始日志",
            label(240, 404, 464, 20),
            diagnostics,
        );
        self.report_text = self.edit_capsule(0, label(240, 434, 326, 34), 0, diagnostics);
        SendMessageW(self.report_text, EM_SETLIMITTEXT, 500, 0);
        self.button(
            "提交摘要…",
            UPLOAD,
            label(578, 434, 126, 34),
            diagnostics,
        );

        let guide = Some(Page::Guide);
        self.section("三步连接远端电脑", label(240, 88, 260, 20), guide);
        self.text(
            "1. 在首页「这台电脑」一键复制本机连接码，或弹出二维码给对方扫描",
            label(240, 124, 464, 24),
            guide,
        );
        self.text(
            "2. 控制端粘贴连接码或局域网自动发现电脑，核对身份后授权",
            label(240, 162, 464, 24),
            guide,
        );
        self.text(
            "3. 点击「进入桌面」开始串流，顶部控制栏可随时调画质或断开",
            label(240, 200, 464, 24),
            guide,
        );
        self.muted(
            "串流快捷键：Ctrl + Alt + Shift + Q 断开 · X 全屏 · Z 释放鼠标 · S 性能统计",
            label(240, 244, 464, 24),
            guide,
        );
        self.section("文档与支持", label(240, 330, 220, 20), guide);
        self.button("项目主页", REPO, label(240, 366, 132, 36), guide);
        self.button("使用说明", SUPPORT, label(384, 366, 132, 36), guide);

        self.initialize_access();
    }

    unsafe fn refresh_version_label(&self) {
        if self.version_label.is_null() {
            return;
        }
        let version = self
            .installation
            .as_ref()
            .map(|item| format!("当前 Windows 整合版  {}", item.version))
            .unwrap_or_else(|| "未在此目录找到已注册的 PiuLink Windows 整合版。".to_owned());
        set_text(self.version_label, &version);
    }

    unsafe fn text(&mut self, text: &str, bounds: Bounds, page: Option<Page>) -> HWND {
        self.add("STATIC", text, 0, 0, bounds, page, Typography::Body)
    }

    unsafe fn section(&mut self, text: &str, bounds: Bounds, page: Option<Page>) -> HWND {
        self.add("STATIC", text, 0, 0, bounds, page, Typography::Section)
    }

    unsafe fn muted(&mut self, text: &str, bounds: Bounds, page: Option<Page>) -> HWND {
        self.add("STATIC", text, 0, 0, bounds, page, Typography::SmallMuted)
    }

    unsafe fn edit_capsule(
        &mut self,
        id: u16,
        capsule: Bounds,
        extra_style: u32,
        page: Option<Page>,
    ) -> HWND {
        let inner_h = 20.min(capsule.h.saturating_sub(6)).max(14);
        let inner = Bounds::new(
            capsule.x + 12,
            capsule.y + (capsule.h - inner_h) / 2,
            (capsule.w - 24).max(16),
            inner_h,
        );
        let hwnd = self.add(
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32 | extra_style,
            id,
            inner,
            page,
            Typography::Body,
        );
        if let Some(ctrl) = self.controls.last_mut() {
            ctrl.capsule = Some((capsule, true));
        }
        hwnd
    }

    unsafe fn boxed_list(
        &mut self,
        id: u16,
        box_bounds: Bounds,
        page: Option<Page>,
    ) -> HWND {
        let inner = box_bounds.inset(8, 6);
        let hwnd = self.add(
            "LISTBOX",
            "",
            WS_VSCROLL | WS_TABSTOP | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            id,
            inner,
            page,
            Typography::Body,
        );
        if let Some(ctrl) = self.controls.last_mut() {
            ctrl.capsule = Some((box_bounds, false));
        }
        hwnd
    }

    unsafe fn boxed_multiline_edit(
        &mut self,
        id: u16,
        extra_style: u32,
        box_bounds: Bounds,
        page: Option<Page>,
        font: Typography,
    ) -> HWND {
        let inner = box_bounds.inset(10, 8);
        let hwnd = self.add(
            "EDIT",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | extra_style,
            id,
            inner,
            page,
            font,
        );
        if let Some(ctrl) = self.controls.last_mut() {
            ctrl.capsule = Some((box_bounds, false));
        }
        hwnd
    }

    unsafe fn initialize_access(&mut self) {
        let frame = Bounds::new;
        let page = Some(Page::Access);
        self.button("刷新状态", ACCESS_REFRESH, frame(502, 22, 104, 34), page);
        self.button(
            "授权设备",
            authorized_devices::OPEN,
            frame(614, 22, 110, 34),
            page,
        );
        self.add(
            "STATIC",
            "正在读取本机接收状态…",
            0,
            ACCESS_INFO,
            frame(286, 92, 418, 24),
            page,
            Typography::Emphasis,
        );
        self.muted(
            "一键生成加密连接码或出示二维码，供其他手机、平板与电脑连接本机",
            frame(286, 118, 418, 20),
            page,
        );
        self.button("复制本机连接码", ACCESS_INVITE, frame(240, 160, 152, 36), page);
        self.button("显示二维码", ACCESS_QR, frame(402, 160, 116, 36), page);
        self.button("关闭邀请", ACCESS_STOP, frame(528, 160, 98, 36), page);
        self.button(
            "审核网络请求",
            ACCESS_APPROVE,
            frame(240, 212, 200, 34),
            page,
        );

        let qr = Some(Page::InviteCode);
        self.button("返回准入", ACCESS_BACK, frame(28, 22, 106, 34), qr);
        self.button("复制邀请链接", ACCESS_QR_COPY, frame(286, 462, 180, 36), qr);
        self.add(
            "STATIC",
            "使用 PiuLink 扫描二维码即可发起连接",
            WS_CHILD | SS_CENTER,
            0,
            frame(210, 434, 332, 22),
            qr,
            Typography::SmallMuted,
        );
        self.initialize_authorized_devices();
        self.access_controls();
    }

    unsafe fn access_controls(&self) {
        let button = |id| GetDlgItem(self.hwnd, i32::from(id));
        let state = &self.access_state;
        let idle = self.cancellation.is_none();
        EnableWindow(button(authorized_devices::OPEN), i32::from(idle));
        let label = if state.link.is_some() {
            "复制邀请链接"
        } else if state.enabled {
            "正在准备邀请…"
        } else {
            "复制本机连接码"
        };
        set_text(button(ACCESS_INVITE), label);
        EnableWindow(
            button(ACCESS_INVITE),
            i32::from(idle && (state.link.is_some() || !state.enabled && state.ready)),
        );
        EnableWindow(button(ACCESS_STOP), i32::from(idle && state.enabled));
        EnableWindow(
            button(ACCESS_QR),
            i32::from(idle && (state.link.is_some() || (!state.enabled && state.ready))),
        );
        EnableWindow(button(ACCESS_QR_COPY), i32::from(state.link.is_some()));
        EnableWindow(
            button(ACCESS_APPROVE),
            i32::from(idle && state.approval.is_some()),
        );
    }

    unsafe fn refresh_access(&mut self, quiet: bool) {
        let acknowledgement = if quiet {
            AccessReply::Quiet
        } else {
            AccessReply::Refreshed
        };
        self.start_access(access::Command::Status, acknowledgement, "");
    }

    unsafe fn start_access(
        &mut self,
        command: access::Command,
        acknowledgement: AccessReply,
        message: &str,
    ) {
        let quiet = matches!(acknowledgement, AccessReply::Quiet);
        let Some(target) = self.local_access.clone() else {
            if !quiet {
                self.status("找不到本机安装的接收组件。");
            }
            return;
        };
        let status = if quiet { None } else { Some(message) };
        self.start_worker(status, move |cancelled| {
            let mut result = target.request(command, cancelled);
            if let Ok(ref mut state) = result {
                if matches!(acknowledgement, AccessReply::Enabled) && state.link.is_none() {
                    for _ in 0..16 {
                        if state.link.is_some() || cancelled.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(120));
                        if let Ok(next) = target.request(access::Command::Status, cancelled) {
                            *state = next;
                        }
                    }
                }
            }
            if quiet && result.is_err() {
                return Ok(Work::AccessUpdated(
                    access::State::default(),
                    AccessReply::Quiet,
                ));
            }
            result.map(|state| Work::AccessUpdated(state, acknowledgement))
        });
    }

    unsafe fn load_languages(&mut self) {
        let Some(target) = self.local_access.clone() else {
            self.show_languages(None);
            return;
        };
        self.start_worker(None, move |stop| {
            let list = target
                .request(access::Command::Language, stop)
                .ok()
                .and_then(|state| state.languages);
            Ok(Work::Languages(list, false))
        });
    }

    unsafe fn show_languages(&mut self, languages: Option<access::Languages>) {
        let field = GetDlgItem(self.hwnd, HOST_LANGUAGE as i32);
        SendMessageW(field, CB_RESETCONTENT, 0, 0);
        self.languages = languages;
        if let Some(list) = &self.languages {
            for (index, item) in list.options.iter().enumerate() {
                SendMessageW(
                    field,
                    CB_ADDSTRING,
                    0,
                    wide(&item.display_name).as_ptr() as LPARAM,
                );
                if item.code.eq_ignore_ascii_case(&list.selected) {
                    SendMessageW(field, CB_SETCURSEL, index, 0);
                }
            }
        } else {
            SendMessageW(
                field,
                CB_ADDSTRING,
                0,
                wide("接收组件暂不可用").as_ptr() as LPARAM,
            );
            SendMessageW(field, CB_SETCURSEL, 0, 0);
        }
        EnableWindow(field, i32::from(self.languages.is_some()));
        set_text(
            GetDlgItem(self.hwnd, SET_HOST_LANGUAGE as i32),
            if self.languages.is_some() {
                "应用语言"
            } else {
                "重试读取"
            },
        );
    }

    unsafe fn set_host_language(&mut self) {
        let Some(list) = &self.languages else {
            self.load_languages();
            return;
        };
        let selected = SendMessageW(
            GetDlgItem(self.hwnd, HOST_LANGUAGE as i32),
            CB_GETCURSEL,
            0,
            0,
        );
        let Some(chosen) = list.options.get(selected as usize) else {
            return;
        };
        let Some(target) = self.local_access.clone() else {
            return;
        };
        let code = chosen.code.clone();
        self.started("正在应用本机服务语言…", move |stop| {
            let state = target.request(access::Command::SetLanguage(code), stop)?;
            let list = state.languages.ok_or("本机接收组件没有确认语言设置。")?;
            Ok(Work::Languages(Some(list), true))
        });
    }

    unsafe fn button(&mut self, text: &str, id: u16, bounds: Bounds, page: Option<Page>) -> HWND {
        self.add(
            "BUTTON",
            text,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            id,
            bounds,
            page,
            Typography::Body,
        )
    }

    unsafe fn combo(
        &mut self,
        id: u16,
        bounds: Bounds,
        page: Option<Page>,
        items: &[&str],
    ) -> HWND {
        let hwnd = self.add(
            "COMBOBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            id,
            bounds,
            page,
            Typography::Body,
        );
        for item in items {
            SendMessageW(hwnd, CB_ADDSTRING, 0, wide(item).as_ptr() as LPARAM);
        }
        hwnd
    }

    unsafe fn add(
        &mut self,
        class: &str,
        value: &str,
        style_flags: u32,
        id: u16,
        bounds: Bounds,
        page: Option<Page>,
        font: Typography,
    ) -> HWND {
        let child = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(value).as_ptr(),
            WS_CHILD | style_flags,
            0,
            0,
            0,
            0,
            self.hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        style::controls::subclass_any_control(child);
        self.controls.push(Control {
            hwnd: child,
            id,
            bounds,
            capsule: None,
            font,
            page,
        });
        child
    }

    unsafe fn show(&mut self, page: Page) {
        self.page = page;
        let target_y = tab_target_y(page);
        if self.has_sidebar() && IsWindowVisible(self.hwnd) != 0 && style::animations_enabled() {
            self.rail_pill_y.set_target(target_y);
            self.anim_clock.reset();
            SetTimer(self.hwnd, RAIL_ANIM_TIMER, 8, None);
        } else {
            self.rail_pill_y.snap(target_y);
        }
        set_text(
            self.heading,
            match page {
                Page::Appearance => "通用与外观",
                Page::Update => "版本与更新",
                Page::Diagnostics => "诊断与日志",
                Page::Guide => "使用说明",
                Page::Access => "本机被控准入",
                Page::AuthorizedDevices => "授权设备",
                Page::InviteCode => "扫码连接此电脑",
                Page::Routes => "连接线路",
                Page::Ssh => "SSH 与 SFTP",
                Page::SshTerminal => "SSH 终端",
                Page::SshFiles => "SFTP 文件",
            },
        );
        self.sync_chrome_meta();
        self.layout();
    }

    unsafe fn tick_rail_spring(&mut self) {
        let dt = self.anim_clock.dt();
        let moving = self.rail_pill_y.step(dt, 440.0, 30.0);
        let band = Bounds::new(10, 66, RAIL_WIDTH - 20, 224).rect(self.fonts.dpi);
        RedrawWindow(
            self.hwnd,
            &band,
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
        if !moving {
            KillTimer(self.hwnd, RAIL_ANIM_TIMER);
        }
    }

    unsafe fn layout(&self) {
        let sidebar = self.has_sidebar();
        let qr_page = self.page == Page::InviteCode;
        for control in &self.controls {
            let is_tab = matches!(
                control.id,
                APPEARANCE_TAB | ACCESS_TAB | UPDATE_TAB | DIAGNOSTIC_TAB | GUIDE_TAB
            );
            let bounds = if control.hwnd == self.heading {
                if sidebar {
                    Bounds::new(220, 20, 276, 38)
                } else if qr_page {
                    Bounds::new(208, 78, 336, 34)
                } else {
                    Bounds::new(28, 18, 570, 40)
                }
            } else if control.hwnd == self.status {
                if sidebar {
                    Bounds::new(220, 524, 504, 38)
                } else if qr_page {
                    Bounds::new(196, 524, 360, 34)
                } else {
                    Bounds::new(28, 522, 570, 46)
                }
            } else if control.id == CLOSE {
                if sidebar {
                    Bounds::new(14, 524, RAIL_WIDTH - 28, 36)
                } else {
                    Bounds::new(624, 528, 100, 36)
                }
            } else {
                control.bounds
            };
            let rect = bounds.rect(self.fonts.dpi);
            MoveWindow(
                control.hwnd,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                1,
            );
            let font = match control.font {
                Typography::Body => self.fonts.body,
                Typography::Section => self.fonts.section,
                Typography::Emphasis => self.fonts.emphasis,
                Typography::SmallMuted => self.fonts.small,
                Typography::Title => self.fonts.title,
                Typography::Mono => GetStockObject(ANSI_FIXED_FONT) as HFONT,
            };
            SendMessageW(control.hwnd, WM_SETFONT, font as usize, 1);
            let visible = if is_tab {
                sidebar
            } else if control.id == CLOSE && qr_page {
                false
            } else {
                control.page.is_none() || control.page == Some(self.page)
            };
            ShowWindow(control.hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
        if self.ssh.is_some() {
            self.ssh_buttons();
        }
        RedrawWindow(
            self.hwnd,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }

    unsafe fn status(&self, message: &str) {
        set_text(self.status, message);
    }

    unsafe fn started(
        &mut self,
        message: &str,
        work: impl FnOnce(&AtomicBool) -> Result<Work, String> + Send + 'static,
    ) {
        self.start_worker(Some(message), work);
    }

    unsafe fn start_worker(
        &mut self,
        message: Option<&str>,
        work: impl FnOnce(&AtomicBool) -> Result<Work, String> + Send + 'static,
    ) {
        if self.cancellation.is_some() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.cancellation = Some(flag.clone());
        if let Some(message) = message {
            self.status(message);
            self.set_busy(true);
        }
        let sender = self.send.clone();
        let hwnd = self.hwnd as usize;
        thread::spawn(move || {
            let result = work(&flag);
            if sender.send(result).is_ok() {
                unsafe { PostMessageW(hwnd as HWND, WORKER_COMPLETE, 0, 0) };
            }
        });
    }

    unsafe fn set_busy(&self, busy: bool) {
        for id in [
            UPDATE,
            UPDATE_RESET,
            RELOAD_LOG,
            UPLOAD,
            CLEAR_LOG,
            ACCESS_REFRESH,
            SET_HOST_LANGUAGE,
        ] {
            EnableWindow(GetDlgItem(self.hwnd, id as i32), i32::from(!busy));
        }
        if matches!(self.page, Page::Access | Page::InviteCode) {
            self.access_controls();
        }
        if self.page == Page::Routes {
            self.route_buttons();
        }
        if self.page == Page::AuthorizedDevices {
            self.authorized_controls();
        }
        if self.ssh.is_some() {
            self.ssh_buttons();
        }
    }

    unsafe fn update(&mut self) {
        let Some(installed) = self.installation.as_ref() else {
            self.status("请从已安装的 PiuLink Windows 整合版检查更新。");
            return;
        };
        let installed = installed.clone();
        match &self.stage {
            UpdateStage::Ready => self.started("正在检查整合版更新…", move |flag| {
                update::check(&installed, flag).map(Work::Checked)
            }),
            UpdateStage::Available(release) => {
                let release = release.clone();
                self.started("正在准备并校验新整合安装包…", move |flag| {
                    update::prepare(&installed, &release, flag).map(Work::Downloaded)
                });
            }
            UpdateStage::Downloaded(installer) => {
                let installer = installer.clone();
                self.started("正在复核安装包…", move |flag| {
                    let file = installer.verified_handle(flag)?;
                    Ok(Work::Verified(installer.path, file))
                });
            }
        }
    }

    unsafe fn copy_current_invite_link(&self) -> bool {
        let Some(link) = &self.access_state.link else {
            return false;
        };
        let sequence = windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber();
        crate::clipboard::exchange(self.hwnd, Some(sequence), Some(link))
            .is_some_and(|snapshot| snapshot.applied)
    }

    unsafe fn done(&mut self) {
        let Ok(result) = self.receive.try_recv() else {
            return;
        };
        self.cancellation = None;
        self.set_busy(false);
        match result {
            Ok(Work::Checked(None)) => self.status("当前已是最新版本。"),
            Ok(Work::Checked(Some(release))) => {
                self.status(&format!(
                    "可更新至 {}。完整安装包 {:.1} MiB。",
                    release.version,
                    release.bytes as f64 / 1_048_576.0
                ));
                set_text(self.update_button, "下载已确认的更新");
                self.stage = UpdateStage::Available(release);
            }
            Ok(Work::Downloaded(installer)) => {
                self.status(&format!(
                    "安装包已校验。下载 {:.1} MiB，复用 {:.1} MiB。",
                    installer.downloaded as f64 / 1_048_576.0,
                    installer.reused as f64 / 1_048_576.0
                ));
                set_text(self.update_button, "打开整合安装包");
                self.stage = UpdateStage::Downloaded(installer);
            }
            Ok(Work::Verified(path, _file)) => self.show_result(
                system::open(self.hwnd, path.as_os_str()),
                "已打开整合安装程序。",
            ),
            Ok(Work::Logs(text)) => {
                set_text(
                    self.log_view,
                    if text.is_empty() {
                        "暂时没有日志。"
                    } else {
                        &text
                    },
                );
                self.status("");
            }
            Ok(Work::Uploaded(receipt)) => self.status(&format!("诊断已提交。报告编号 {receipt}")),
            Ok(Work::Routes(result)) => self.routes_complete(result),
            Ok(Work::AuthorizedDevices(devices, outcome)) => {
                self.authorized_complete(devices, outcome)
            }
            Ok(Work::SshPublicKey(key)) => self.copy_ssh_key(&key),
            Ok(Work::Languages(list, saved)) => {
                self.show_languages(list);
                if saved {
                    self.status("本机服务语言已应用。");
                }
            }
            Ok(Work::AccessUpdated(state, response)) => {
                let presented =
                    state.invitation_presentations != self.access_state.invitation_presentations;
                let changed = state.link != self.access_state.link;
                self.access_state = state;
                if self.page == Page::InviteCode && (presented || changed) {
                    self.close_invite_code();
                    if presented {
                        self.status("已收到邀请连接请求。");
                    } else {
                        self.status("本机邀请已更新。");
                    }
                }
                set_text(
                    GetDlgItem(self.hwnd, ACCESS_INFO as i32),
                    if self.access_state.ready {
                        "本机接收服务已就绪"
                    } else {
                        "本机接收服务尚未就绪"
                    },
                );
                self.access_controls();
                InvalidateRect(self.hwnd, null(), 0);
                let auto_copy = std::mem::take(&mut self.pending_copy_invite);
                let auto_qr = std::mem::take(&mut self.pending_show_qr);
                if auto_qr && self.access_state.link.is_some() {
                    self.open_qr_page_now();
                    return;
                }
                if auto_copy && self.access_state.link.is_some() {
                    let ok = self.copy_current_invite_link();
                    self.status(if ok {
                        "已开启并复制本机连接码，发给对方即可远程连接。"
                    } else {
                        "邀请已开启，但剪贴板暂不可用，请再点一次复制。"
                    });
                    return;
                }
                match response {
                    AccessReply::Quiet => {}
                    AccessReply::Refreshed => self.status("已刷新本机接收状态。"),
                    AccessReply::Enabled => self.status("邀请准备好后，可以复制链接或显示二维码。"),
                    AccessReply::Disabled => self.status("已关闭邀请。"),
                    AccessReply::Approved => self.status("已允许此次网络请求。"),
                }
            }
            Err(error) => {
                self.pending_copy_invite = false;
                self.pending_show_qr = false;
                self.status(&error);
            }
        }
        if IsWindow(self.hwnd) != 0 && self.routes.as_ref().is_some_and(|panel| panel.closing) {
            DestroyWindow(self.hwnd);
        }
        if self.authorized_requested && self.page == Page::Access && IsWindow(self.hwnd) != 0 {
            self.open_authorized_devices();
        }
    }

    unsafe fn show_result(&self, result: Result<(), String>, success: &str) {
        match result {
            Ok(()) => self.status(success),
            Err(error) => self.status(&error),
        }
    }

    unsafe fn command(&mut self, id: u16) {
        if self.page == Page::Routes {
            self.route_command(id);
            return;
        }
        let is_tab = matches!(
            id,
            APPEARANCE_TAB | ACCESS_TAB | UPDATE_TAB | DIAGNOSTIC_TAB | GUIDE_TAB
        );
        if self.page == Page::AuthorizedDevices && (!is_tab || self.cancellation.is_some()) {
            self.authorized_command(id);
            return;
        }
        if self.ssh.is_some() {
            self.ssh_command(id);
            return;
        }
        match id {
            APPEARANCE_TAB => {
                self.show(Page::Appearance);
                if self.languages.is_none() && self.cancellation.is_none() {
                    self.load_languages();
                }
            }
            ACCESS_TAB => {
                self.show(Page::Access);
                SetTimer(self.hwnd, ACCESS_TIMER, 1800, None);
                self.refresh_access(false);
            }
            UPDATE_TAB => {
                if self.installation.is_none() {
                    self.installation = system::installation(&self.executable);
                    self.refresh_version_label();
                }
                self.show(Page::Update);
            }
            DIAGNOSTIC_TAB => {
                self.show(Page::Diagnostics);
                self.started("正在读取最近的客户端日志…", |_| logs::recent().map(Work::Logs));
            }
            GUIDE_TAB => self.show(Page::Guide),
            ACCESS_REFRESH => self.refresh_access(false),
            authorized_devices::OPEN => self.open_authorized_devices(),
            ACCESS_INVITE | ACCESS_QR_COPY => self.access_invite(),
            ACCESS_QR => self.show_invite_code(),
            ACCESS_BACK => self.close_invite_code(),
            ACCESS_STOP if confirm(self.hwnd, "关闭这台电脑当前的连接邀请？", "关闭邀请") => {
                self.start_access(
                    access::Command::Disable,
                    AccessReply::Disabled,
                    "正在关闭邀请…",
                )
            }
            ACCESS_APPROVE => self.access_approve(),
            SET_HOST_LANGUAGE => self.set_host_language(),
            CLOSE => self.close(),
            APPLY_APPEARANCE => {
                let chosen = |id| SendMessageW(GetDlgItem(self.hwnd, id), CB_GETCURSEL, 0, 0);
                let theme = match chosen(THEME as i32) {
                    1 => Theme::Day,
                    2 => Theme::Night,
                    _ => Theme::System,
                };
                let layout = if chosen(LAYOUT as i32) == 1 {
                    Layout::Presets
                } else {
                    Layout::Grouped
                };
                let appearance = Appearance { theme, layout };
                if let Err(error) = appearance.save() {
                    self.status(&error);
                    return;
                }
                self.appearance = appearance;
                let new_palette = Palette::new(appearance.dark());
                let colors = new_palette.colors;
                if let Ok(mut ch) = self.chrome.try_borrow_mut() {
                    ch.palette = new_palette;
                }
                style::apply_caption(self.hwnd, colors, appearance.dark());
                self.appearance_changed = true;
                self.status("本机外观已保存。");
                RedrawWindow(
                    self.hwnd,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            }
            UPDATE => self.update(),
            UPDATE_RESET => {
                self.stage = UpdateStage::Ready;
                set_text(self.update_button, "检查更新");
                self.update();
            }
            PACKAGE_MANAGER => {
                self.show_result(system::open(self.hwnd, "ms-settings:appsfeatures"), "")
            }
            UNINSTALL_PACKAGE
                if confirm(
                    self.hwnd,
                    "打开 PiuLink Windows 整合版卸载程序？进行中的远控可能断开。",
                    "卸载整合版",
                ) =>
            {
                let result = self
                    .installation
                    .as_ref()
                    .ok_or("此目录没有已注册的整合版。".to_owned())
                    .and_then(|installation| system::uninstall(self.hwnd, installation));
                if result.is_ok() {
                    DestroyWindow(self.hwnd);
                    PostMessageW(self.owner, WM_CLOSE, 0, 0);
                } else {
                    self.show_result(result, "");
                }
            }
            RELOAD_LOG => self.started("正在刷新日志…", |_| logs::recent().map(Work::Logs)),
            COPY_LOG => {
                SendMessageW(self.log_view, EM_SETSEL, 0, -1);
                SendMessageW(self.log_view, WM_COPY, 0, 0);
                SendMessageW(self.log_view, EM_SETSEL, 0, 0);
                self.status("已复制当前日志。");
            }
            OPEN_LOGS => self.show_result(
                logs::directory().and_then(|path| {
                    logs::create_log_directory(&path)?;
                    system::open(self.hwnd, path.as_os_str())
                }),
                "",
            ),
            CLEAR_LOG
                if confirm(
                    self.hwnd,
                    "永久删除这台电脑上的 PiuLink 客户端日志？",
                    "清空客户端日志",
                ) =>
            {
                self.started("正在清空日志…", |_| {
                    logs::clear()?;
                    Ok(Work::Logs(String::new()))
                });
            }
            UPLOAD
                if confirm(
                    self.hwnd,
                    "提交诊断事件摘要和你填写的描述？本机完整日志不会作为附件发送。",
                    "提交诊断",
                ) =>
            {
                let description = get_text(self.report_text);
                let version = self
                    .installation
                    .as_ref()
                    .and_then(|item| item.client_version.clone())
                    .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
                self.started("正在提交已确认的诊断摘要…", move |_| {
                    logs::upload(&version, &description).map(Work::Uploaded)
                });
            }
            REPO => self.show_result(
                system::open(self.hwnd, "https://github.com/ATIpiu/PiuLink-Community"),
                "",
            ),
            SUPPORT => self.show_result(
                system::open(
                    self.hwnd,
                    "https://github.com/ATIpiu/PiuLink-Community/blob/main/apps/windows-client/README.md",
                ),
                "",
            ),
            _ => {}
        }
    }

    unsafe fn close(&mut self) {
        if self.page == Page::AuthorizedDevices {
            if let Some(cancel) = &self.cancellation {
                cancel.store(true, Ordering::Release);
            }
        }
        if let (Some(panel), Some(cancel)) = (&mut self.routes, &self.cancellation) {
            cancel.store(true, Ordering::Relaxed);
            panel.closing = true;
            self.status("正在停止线路操作…");
        } else {
            DestroyWindow(self.hwnd);
        }
    }

    unsafe fn access_invite(&mut self) {
        if self.access_state.link.is_some() {
            let applied = self.copy_current_invite_link();
            self.status(if applied {
                "已复制邀请链接，发送给可信接收人即可远程连接。"
            } else {
                "暂时无法写入剪贴板，请重试。"
            });
        } else if !self.access_state.enabled {
            self.pending_copy_invite = true;
            self.start_access(
                access::Command::Enable,
                AccessReply::Enabled,
                "正在生成并复制本机连接码…",
            );
        }
    }

    unsafe fn open_qr_page_now(&mut self) {
        let Some(link) = &self.access_state.link else {
            return;
        };
        match qrcode::QrCode::new(link.as_bytes()) {
            Ok(code) => {
                self.invite_code = Some(code);
                self.status("");
                self.show(Page::InviteCode);
            }
            Err(_) => self.status("无法生成邀请二维码，可以复制邀请链接。"),
        }
    }

    unsafe fn show_invite_code(&mut self) {
        if self.access_state.link.is_some() {
            self.open_qr_page_now();
        } else if !self.access_state.enabled {
            self.pending_show_qr = true;
            self.start_access(
                access::Command::Enable,
                AccessReply::Enabled,
                "正在准备连接二维码…",
            );
        }
    }

    unsafe fn close_invite_code(&mut self) {
        self.invite_code = None;
        self.show(Page::Access);
    }

    unsafe fn access_approve(&mut self) {
        let Some(request) = &self.access_state.approval else {
            return;
        };
        let label = request
            .label
            .chars()
            .filter(|ch| {
                !ch.is_control()
                    && !('\u{202a}'..='\u{202e}').contains(ch)
                    && !('\u{2066}'..='\u{2069}').contains(ch)
            })
            .collect::<String>();
        if confirm(
            self.hwnd,
            &format!("{label}\n\n仅在确认对方身份后允许此次请求。"),
            "审核网络请求",
        ) {
            self.start_access(
                access::Command::Approve(request.id),
                AccessReply::Approved,
                "正在确认网络请求…",
            );
        }
    }

    unsafe fn paint(&self) {
        let ch = self.chrome.borrow();
        let palette = &ch.palette;
        let dpi = self.fonts.dpi;
        let px = |v| v * dpi / 96;
        let colors = palette.colors;
        let focus_hwnd = GetFocus();

        style::paint_buffered(self.hwnd, |context, paint| {
            FillRect(context, &paint.rcPaint, palette.background_brush);
            let card = |x, y, w, h, radius| {
                style::rounded(
                    context,
                    Bounds::new(x, y, w, h).rect(dpi),
                    px(radius),
                    palette.card,
                    Some(palette.border),
                );
            };
            if self.has_sidebar() {
                FillRect(
                    context,
                    &Bounds::new(0, 0, RAIL_WIDTH, HEIGHT).rect(dpi),
                    palette.rail_brush,
                );
                style::stroke(
                    context,
                    (px(RAIL_WIDTH) - 1, 0),
                    (px(RAIL_WIDTH) - 1, px(HEIGHT)),
                    1,
                    colors.border,
                );
                // Sliding rail pill across the gap between sidebar tabs
                let pill_y = self.rail_pill_y.pos;
                let pill_rect = RECT {
                    left: px(14),
                    top: (pill_y * dpi as f32 / 96.0).round() as i32,
                    right: px(RAIL_WIDTH - 14),
                    bottom: ((pill_y + 36.0) * dpi as f32 / 96.0).round() as i32,
                };
                style::rounded(
                    context,
                    pill_rect,
                    px(36),
                    colors.selected,
                    Some(colors.border),
                );

                style::rounded(
                    context,
                    Bounds::new(18, 20, 30, 30).rect(dpi),
                    px(9),
                    colors.accent,
                    None,
                );
                style::monitor(
                    context,
                    Bounds::new(24, 27, 18, 12),
                    dpi,
                    colors.accent,
                    colors.on_accent,
                );
                style::label(
                    context,
                    Bounds::new(56, 20, RAIL_WIDTH - 68, 30).rect(dpi),
                    "PiuLink 设置",
                    self.fonts.emphasis,
                    colors.rail_text,
                    DT_LEFT,
                );
                match self.page {
                    Page::Appearance => {
                        card(220, 74, 504, 182, 16);
                        style::stroke(
                            context,
                            (px(240), px(155)),
                            (px(704), px(155)),
                            1,
                            style::hairline_color(colors),
                        );
                        card(220, 268, 504, 116, 16);
                    }
                    Page::Access => {
                        card(220, 74, 504, 194, 18);
                        let badge_fill = if self.access_state.ready {
                            if colors.dark {
                                style::rgb(38, 41, 49)
                            } else {
                                colors.selected
                            }
                        } else {
                            colors.rail_light
                        };
                        let badge_ink = if self.access_state.ready {
                            colors.online
                        } else {
                            colors.muted
                        };
                        style::rounded(
                            context,
                            Bounds::new(240, 92, 36, 36).rect(dpi),
                            px(11),
                            badge_fill,
                            Some(if self.access_state.ready && colors.dark {
                                style::rgb(74, 80, 96)
                            } else {
                                colors.border
                            }),
                        );
                        style::dot(context, px(258), px(110), px(5).max(3), badge_ink);
                    }
                    Page::AuthorizedDevices => {
                        card(220, 74, 504, 420, 16);
                    }
                    Page::Update => {
                        card(220, 74, 504, 178, 16);
                        card(220, 268, 504, 134, 16);
                    }
                    Page::Diagnostics => {
                        card(220, 74, 504, 276, 16);
                        card(220, 364, 504, 130, 16);
                    }
                    Page::Guide => {
                        card(220, 74, 504, 226, 16);
                        card(220, 316, 504, 108, 16);
                    }
                    _ => {}
                }
            } else if self.page == Page::InviteCode {
                card(186, 62, 380, 452, 22);
                style::rounded(
                    context,
                    Bounds::new(221, 131, 310, 310).rect(dpi),
                    px(16),
                    style::WHITE,
                    Some(colors.border),
                );
                if let Some(code) = &self.invite_code {
                    draw_invite_code(context, dpi, code);
                }
            } else {
                card(28, 102, WIDTH - 56, 400, 16);
            }

            // Frosted capsules & recessed containers for visible EDIT / LISTBOX controls
            for ctrl in &self.controls {
                let Some((cap, is_edit)) = ctrl.capsule else {
                    continue;
                };
                if ctrl.page.is_some() && ctrl.page != Some(self.page) {
                    continue;
                }
                style::input_capsule(
                    context,
                    cap.rect(dpi),
                    dpi,
                    colors,
                    is_edit && focus_hwnd == ctrl.hwnd,
                );
            }
        });
    }

    unsafe fn draw_button(&self, item: &DRAWITEMSTRUCT) -> bool {
        if item.CtlType != ODT_BUTTON {
            return false;
        }
        let ch = self.chrome.borrow();
        let palette = &ch.palette;
        let id = item.CtlID as u16;
        let dpi = self.fonts.dpi;
        let px = |v| v * dpi / 96;
        let colors = palette.colors;
        let sidebar = self.has_sidebar();
        let is_tab = matches!(
            id,
            APPEARANCE_TAB | ACCESS_TAB | UPDATE_TAB | DIAGNOSTIC_TAB | GUIDE_TAB
        );
        let active_tab = (id == APPEARANCE_TAB && self.page == Page::Appearance)
            || (id == ACCESS_TAB && matches!(self.page, Page::Access | Page::AuthorizedDevices))
            || (id == UPDATE_TAB && self.page == Page::Update)
            || (id == DIAGNOSTIC_TAB && self.page == Page::Diagnostics)
            || (id == GUIDE_TAB && self.page == Page::Guide);
        let in_rail = is_tab || (id == CLOSE && sidebar);
        let on_canvas = !in_rail
            && matches!(
                id,
                CLOSE
                    | ACCESS_REFRESH
                    | authorized_devices::OPEN
                    | authorized_devices::BACK
                    | authorized_devices::REFRESH
                    | ACCESS_BACK
                    | routes::REFRESH
                    | ssh::DISCONNECT
                    | ssh::FILES_DISCONNECT
            );
        let (hover, press) = style::controls::button_motion(item.hwndItem);
        let pressed = (item.itemState & ODS_SELECTED != 0) || press > 0.4;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let primary = matches!(
            id,
            APPLY_APPEARANCE
                | UPDATE
                | UPLOAD
                | ACCESS_INVITE
                | ACCESS_QR_COPY
                | ACCESS_APPROVE
                | authorized_devices::TRUST
                | routes::ADD
                | routes::ACTIVATE
                | ssh::SAVE
                | ssh::CONNECT_TERMINAL
        );
        let destructive = matches!(
            id,
            ACCESS_STOP
                | UNINSTALL_PACKAGE
                | CLEAR_LOG
                | authorized_devices::REMOVE
                | routes::REMOVE
                | ssh::DISCONNECT
                | ssh::FILES_DISCONNECT
                | ssh::CANCEL_SETUP
        );
        let label = get_text(item.hwndItem);
        let bg_brush = if in_rail {
            palette.rail_brush
        } else if on_canvas {
            palette.background_brush
        } else {
            palette.card_brush
        };

        if is_tab {
            let tab_idx = match id {
                APPEARANCE_TAB => 0,
                ACCESS_TAB => 1,
                UPDATE_TAB => 2,
                DIAGNOSTIC_TAB => 3,
                _ => 4,
            };
            let btn_top_logical = (72 + tab_idx * 43) as f32;
            let pill_offset = ((self.rail_pill_y.pos - btn_top_logical) * dpi as f32 / 96.0).round() as i32;
            let overlap = (1.0 - (self.rail_pill_y.pos - btn_top_logical).abs() / 36.0).clamp(0.0, 1.0);
            let ink = style::lerp_color(
                if hover > 0.1 { colors.rail_text } else { colors.rail_muted },
                colors.on_selected,
                overlap,
            );
            let font = if active_tab {
                self.fonts.emphasis
            } else {
                self.fonts.body
            };
            style::draw_item_buffered(item, |dc, rc| {
                FillRect(dc, &rc, palette.rail_brush);
                if hover > 0.02 && overlap < 0.2 {
                    let h_fill = style::lerp_color(colors.rail, colors.rail_light, hover * 0.65);
                    style::rounded(dc, rc, rc.bottom - rc.top, h_fill, None);
                }
                let local_pill = RECT {
                    left: rc.left,
                    top: rc.top + pill_offset,
                    right: rc.right,
                    bottom: rc.bottom + pill_offset,
                };
                if local_pill.bottom > rc.top && local_pill.top < rc.bottom {
                    style::rounded(
                        dc,
                        local_pill,
                        rc.bottom - rc.top,
                        colors.selected,
                        Some(colors.border),
                    );
                }
                let mut text_rc = rc;
                text_rc.left += px(15);
                style::label(dc, text_rc, &label, font, ink, DT_LEFT);
            });
            return true;
        }

        let (base_fill, ink, border) = if id == CLOSE && sidebar {
            (colors.rail_light, colors.rail_text, Some(colors.border))
        } else if disabled {
            (colors.rail_light, colors.muted, Some(colors.border))
        } else if pressed {
            (colors.selected, colors.on_selected, Some(colors.border))
        } else if primary {
            (colors.accent, colors.on_accent, None)
        } else if destructive {
            (colors.danger_pill, colors.danger, Some(colors.border))
        } else if on_canvas {
            (colors.card, colors.ink, Some(colors.border))
        } else {
            (colors.rail_light, colors.ink, Some(colors.border))
        };
        let fill = if !disabled && !pressed && hover > 0.01 {
            style::brighten(
                base_fill,
                if primary { -10 } else { 8 } * (hover * 100.0) as i32 / 100,
            )
        } else {
            base_fill
        };
        let press_amt = if item.itemState & ODS_SELECTED != 0 {
            press.max(1.0)
        } else {
            press
        };
        let font = if primary {
            self.fonts.emphasis
        } else {
            self.fonts.body
        };

        style::draw_item_buffered(item, |dc, rc| {
            FillRect(dc, &rc, bg_brush);
            let squished = style::controls::squish_rect(rc, press_amt, dpi);
            let radius = (squished.bottom - squished.top).max(2);
            style::rounded(dc, squished, radius, fill, border);
            style::label(dc, squished, &label, font, ink, DT_CENTER);
            if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                let mut focus = squished;
                InflateRect(&mut focus, -4, -4);
                DrawFocusRect(dc, &focus);
            }
        });
        true
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Some(flag) = &self.cancellation {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState;
    if let Some(state) = state.as_ref() {
        match message {
            WM_ERASEBKGND => return 1,
            WM_NCACTIVATE => {
                if let Ok(ch) = state.chrome.try_borrow() {
                    style::apply_caption_border(hwnd, ch.palette.colors, wparam != 0);
                }
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                if let Ok(ch) = state.chrome.try_borrow() {
                    return ch.control_color(message, wparam as HDC, lparam as HWND) as isize;
                }
            }
            _ => {}
        }
        if let Ok(mut dialog) = state.dialog.try_borrow_mut() {
            match message {
                WM_PAINT => {
                    dialog.paint();
                    return 0;
                }
                WM_DRAWITEM => {
                    if dialog.draw_button(&*(lparam as *const DRAWITEMSTRUCT)) {
                        return 1;
                    }
                }
                WM_COMMAND if lparam != 0 && (wparam >> 16) as u32 == BN_CLICKED => {
                    dialog.command(wparam as u16);
                    // A nested confirmation can dispatch the worker notification while this borrow is held.
                    if IsWindow(hwnd) != 0 && dialog.cancellation.is_some() {
                        PostMessageW(hwnd, WORKER_COMPLETE, 0, 0);
                    }
                    return 0;
                }
                WM_COMMAND
                    if matches!(wparam as u16, THEME | LAYOUT | HOST_LANGUAGE)
                        && (wparam >> 16) as u32 == CBN_SELCHANGE =>
                {
                    return 0;
                }
                WM_COMMAND
                    if wparam as u16 == routes::LIST && (wparam >> 16) as u32 == LBN_SELCHANGE =>
                {
                    dialog.route_selection_changed();
                    return 0;
                }
                WM_COMMAND
                    if wparam as u16 == authorized_devices::LIST
                        && (wparam >> 16) as u32 == LBN_SELCHANGE =>
                {
                    dialog.authorized_controls();
                    return 0;
                }
                WM_CLOSE => {
                    dialog.close();
                    return 0;
                }
                WORKER_COMPLETE => {
                    dialog.done();
                    return 0;
                }
                WM_TIMER if wparam == RAIL_ANIM_TIMER => {
                    dialog.tick_rail_spring();
                    return 0;
                }
                WM_TIMER
                    if wparam == ACCESS_TIMER
                        && matches!(dialog.page, Page::Access | Page::InviteCode) =>
                {
                    dialog.refresh_access(true);
                    return 0;
                }
                WM_TIMER if wparam == ssh::TIMER && dialog.ssh.is_some() => {
                    dialog.poll_ssh();
                    return 0;
                }
                WM_COMMAND
                    if wparam as u16 == ssh::FILE_LIST
                        && (wparam >> 16) as u32 == LBN_SELCHANGE =>
                {
                    dialog.ssh_buttons();
                    return 0;
                }
                WM_COMMAND
                    if wparam as u16 == ssh::FILE_LIST && (wparam >> 16) as u32 == LBN_DBLCLK =>
                {
                    dialog.open_ssh_selection();
                    return 0;
                }
                WM_DPICHANGED => {
                    let rect = &*(lparam as *const RECT);
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let current_fonts = Fonts::new((wparam as u16).max(96) as i32);
                    let old = std::mem::replace(&mut dialog.fonts, current_fonts);
                    dialog.layout();
                    drop(old);
                    return 0;
                }
                _ => {}
            }
        }
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

unsafe fn draw_invite_code(context: HDC, dpi: i32, code: &qrcode::QrCode) {
    const QUIET_MODULES: i32 = 4;
    let count = code.width();
    let side = count as i32 + 2 * QUIET_MODULES;
    let module = (309 * dpi / 96 / side).max(1);
    let size = module * side;
    let left = (WIDTH * dpi / 96 - size) / 2;
    let top = 132 * dpi / 96 + (309 * dpi / 96 - size) / 2;
    let white = GetStockObject(WHITE_BRUSH) as HBRUSH;
    let black = GetStockObject(BLACK_BRUSH) as HBRUSH;
    FillRect(
        context,
        &RECT {
            left,
            top,
            right: left + size,
            bottom: top + size,
        },
        white,
    );
    let inside_left = left + QUIET_MODULES * module;
    let inside_top = top + QUIET_MODULES * module;
    for y in 0..count {
        let mut x = 0;
        let row = inside_top + y as i32 * module;
        while x < count {
            if code[(x, y)] == qrcode::Color::Light {
                x += 1;
                continue;
            }
            let start = x;
            while x < count && code[(x, y)] == qrcode::Color::Dark {
                x += 1;
            }
            FillRect(
                context,
                &RECT {
                    left: inside_left + start as i32 * module,
                    top: row,
                    right: inside_left + x as i32 * module,
                    bottom: row + module,
                },
                black,
            );
        }
    }
}

unsafe fn set_text(child: HWND, value: &str) {
    SetWindowTextW(child, wide(value).as_ptr());
}

unsafe fn get_text(child: HWND) -> String {
    let mut value = [0; 501];
    let length = GetWindowTextW(child, value.as_mut_ptr(), value.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&value[..length])
}

unsafe fn confirm(owner: HWND, message: &str, title: &str) -> bool {
    crate::auth_dialog::confirm_connection(owner, title, message, "确定")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_every_qr_module_and_four_module_border_at_windows_dpi_scales() {
        let code = qrcode::QrCode::new(b"piulink:test").unwrap();
        assert_eq!(code.width(), 21);
        unsafe {
            let context = CreateCompatibleDC(null_mut());
            let bitmap = CreateBitmap(1600, 900, 1, 1, null());
            assert!(!context.is_null() && !bitmap.is_null());
            let previous = SelectObject(context, bitmap);
            assert!(!previous.is_null());
            for (dpi, module, left, top) in [(96, 10, 231, 141), (144, 15, 346, 212)] {
                draw_invite_code(context, dpi, &code);
                for row in 0..29 {
                    for column in 0..29 {
                        let dark = (4..25).contains(&row)
                            && (4..25).contains(&column)
                            && code[((column - 4) as usize, (row - 4) as usize)]
                                == qrcode::Color::Dark;
                        let actual = GetPixel(
                            context,
                            left + column * module + module / 2,
                            top + row * module + module / 2,
                        );
                        assert_eq!(actual, if dark { 0 } else { 0x00ff_ffff });
                    }
                }
            }
            SelectObject(context, previous);
            DeleteObject(bitmap);
            DeleteDC(context);
        }
    }

    #[test]
    fn ctlcolorstatic_never_falls_back_to_white_while_dialog_is_mutably_borrowed() {
        unsafe {
            let class_name = wide("PiuLinkCtlColorBorrowTest");
            let instance = GetModuleHandleW(null());
            let _ = RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                lpfnWndProc: Some(window_proc),
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("Borrow test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                752,
                580,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!hwnd.is_null());

            let dialog = Dialog::new(
                hwnd,
                null_mut(),
                Path::new("BorrowFixture.exe"),
                96,
                Page::Access,
                Context::Settings,
            );
            let chrome = dialog.chrome.clone();
            if let Ok(mut ch) = chrome.try_borrow_mut() {
                ch.palette = Palette::new(true);
            }
            let state = Box::new(WindowState {
                dialog: RefCell::new(dialog),
                chrome,
            });
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (&*state as *const WindowState) as isize,
            );

            // Hold a mutable borrow of `dialog` (simulating `done()` / `command()`)
            let mut active_borrow = state.dialog.borrow_mut();
            let info_label = GetDlgItem(hwnd, ACCESS_INFO as i32);
            assert!(!info_label.is_null());

            let dc = CreateCompatibleDC(null_mut());
            let brush = SendMessageW(
                hwnd,
                WM_CTLCOLORSTATIC,
                dc as WPARAM,
                info_label as LPARAM,
            ) as HBRUSH;
            assert!(!brush.is_null());
            let mut lb = LOGBRUSH::default();
            assert!(
                GetObjectW(
                    brush as _,
                    std::mem::size_of::<LOGBRUSH>() as i32,
                    (&mut lb as *mut LOGBRUSH).cast(),
                ) > 0
            );
            assert_eq!(lb.lbColor, style::Colors::palette(true).card);
            assert_ne!(lb.lbColor, 0x00ff_ffff);

            active_borrow.cancellation = Some(Arc::new(AtomicBool::new(false)));
            assert!(active_borrow.send.send(Ok(Work::Logs("fixture".into()))).is_ok());
            SendMessageW(hwnd, WORKER_COMPLETE, 0, 0);
            assert!(active_borrow.cancellation.is_some());
            drop(active_borrow);
            SendMessageW(hwnd, WM_COMMAND, 0, info_label as LPARAM);
            let mut posted = MSG::default();
            assert_ne!(PeekMessageW(&mut posted, hwnd, WORKER_COMPLETE, WORKER_COMPLETE, PM_REMOVE), 0);
            DispatchMessageW(&posted);
            assert!(state.dialog.borrow().cancellation.is_none());
            DeleteDC(dc);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
    }
}
