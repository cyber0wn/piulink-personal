#[path = "ssh/worker.rs"]
mod worker;

use super::{
    confirm, open_panel, set_text, system, wide, Bounds, Context, Dialog, Page, Typography, Work,
    CLOSE,
};
use crate::{
    auth_dialog::field_text,
    clipboard,
    ssh::{Directory, Entry, EntryKind, Error, Profile, Store},
};
use std::{
    num::NonZeroU16,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::DataExchange::GetClipboardSequenceNumber,
    UI::{
        Controls::Dialogs::{
            GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
            OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Controls::{EM_SETLIMITTEXT, EM_SETSEL},
        Input::KeyboardAndMouse::{
            EnableWindow, SetFocus, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT,
            VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP,
        },
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
use worker::{Command, Mode, Notice, Worker};

pub(super) const TIMER: usize = 2;
pub(super) const HOST: u16 = 580;
const PORT: u16 = 581;
const USER: u16 = 582;
pub(super) const SAVE: u16 = 583;
const COPY_KEY: u16 = 584;
pub(super) const CONNECT_TERMINAL: u16 = 585;
const CONNECT_FILES: u16 = 586;
pub(super) const DISCONNECT: u16 = 587;
pub(super) const TERMINAL: u16 = 588;
const FOLDER: u16 = 589;
pub(super) const FILE_LIST: u16 = 590;
const BROWSE: u16 = 591;
const PARENT: u16 = 592;
const UPLOAD: u16 = 593;
const DOWNLOAD: u16 = 594;
pub(super) const FILES_DISCONNECT: u16 = 595;
pub(super) const CANCEL_SETUP: u16 = 596;

pub(super) struct Panel {
    device: Uuid,
    store: Arc<Store>,
    stored: Option<Profile>,
    requested: Option<(Profile, Mode)>,
    worker: Option<Worker>,
    last_directory: Option<Directory>,
    file_busy: bool,
    terminal: vt100::Parser,
    surrogate: Option<u16>,
    consume_character: Option<u16>,
}

pub(crate) unsafe fn open_device_ssh(
    owner: HWND,
    executable: &Path,
    device: &str,
) -> Result<(), String> {
    let id = Uuid::parse_str(device).map_err(|_| "请先保存这台电脑。")?;
    let directory = system::local_app_data()?
        .join("ATIPiu Labs")
        .join("PiuLink Client");
    let store = Arc::new(Store::new(&directory));
    let stored = store.profile(id).map_err(|error| error.to_string())?;
    let panel = Panel {
        device: id,
        store,
        stored,
        requested: None,
        worker: None,
        last_directory: None,
        file_busy: false,
        terminal: new_screen(),
        surrogate: None,
        consume_character: None,
    };
    open_panel(owner, executable, Page::Ssh, Context::Ssh(Box::new(panel))).map(|_| ())
}

fn new_screen() -> vt100::Parser {
    vt100::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        1000,
    )
}

impl Dialog {
    pub(super) unsafe fn initialize_ssh(&mut self) {
        let frame = Bounds::new;
        let profile = Some(Page::Ssh);
        self.text(
            "这是所选设备的独立 SSH 设置。连接需要在远端账户中添加本设备的公钥。",
            frame(28, 74, 696, 28),
            profile,
        );
        self.text("SSH 主机地址", frame(50, 158, 151, 27), profile);
        self.ssh_edit(HOST, frame(206, 147, 491, 34), 253, Page::Ssh);
        self.text("端口", frame(50, 216, 151, 27), profile);
        self.ssh_edit(PORT, frame(206, 206, 168, 34), 5, Page::Ssh);
        self.text("SSH 用户名", frame(50, 277, 151, 27), profile);
        self.ssh_edit(USER, frame(206, 266, 491, 34), 128, Page::Ssh);
        self.button("保存设备设置", SAVE, frame(50, 351, 147, 38), profile);
        self.button("复制设备公钥", COPY_KEY, frame(207, 351, 147, 38), profile);
        self.button(
            "打开 SSH 终端",
            CONNECT_TERMINAL,
            frame(363, 351, 157, 38),
            profile,
        );
        self.button(
            "打开 SFTP 文件",
            CONNECT_FILES,
            frame(530, 351, 167, 38),
            profile,
        );
        self.text(
            "首次连接时请核对主机密钥指纹。",
            frame(50, 421, 485, 34),
            profile,
        );
        self.button("取消连接", CANCEL_SETUP, frame(546, 411, 151, 38), profile);

        let terminal = Some(Page::SshTerminal);
        self.text(
            "Ctrl+C 发送中断。Ctrl+Shift+C 复制，Ctrl+Shift+V 粘贴。",
            frame(28, 74, 550, 26),
            terminal,
        );
        self.button("断开连接", DISCONNECT, frame(614, 69, 110, 35), terminal);
        let console = self.boxed_multiline_edit(
            TERMINAL,
            WS_HSCROLL | ES_READONLY as u32 | ES_AUTOHSCROLL as u32,
            frame(48, 137, 652, 344),
            terminal,
            Typography::Mono,
        );
        SetWindowSubclass(console, Some(terminal_proc), 1, 0);

        let files = Some(Page::SshFiles);
        self.text("远端目录", frame(28, 75, 115, 23), files);
        self.button("断开连接", FILES_DISCONNECT, frame(614, 69, 110, 35), files);
        self.ssh_edit(FOLDER, frame(48, 136, 423, 35), 4096, Page::SshFiles);
        self.button("打开目录", BROWSE, frame(481, 136, 111, 35), files);
        self.button("上一级", PARENT, frame(601, 136, 99, 35), files);
        self.boxed_list(
            FILE_LIST,
            frame(48, 184, 652, 232),
            files,
        );
        self.button("上传文件…", UPLOAD, frame(48, 435, 136, 37), files);
        self.button("下载选中文件…", DOWNLOAD, frame(195, 435, 158, 37), files);
        self.text("传输时保留同名文件。", frame(378, 444, 315, 25), files);
        self.ssh_buttons();
    }

    unsafe fn ssh_edit(&mut self, id: u16, frame: Bounds, limit: usize, page: Page) {
        let field = self.edit_capsule(id, frame, 0, Some(page));
        SendMessageW(field, EM_SETLIMITTEXT, limit, 0);
    }

    pub(super) unsafe fn load_ssh_fields(&self) {
        let Some(panel) = &self.ssh else {
            return;
        };
        let profile = panel.stored.as_ref();
        set_text(self.ssh_control(HOST), profile.map_or("", Profile::host));
        set_text(self.ssh_control(USER), profile.map_or("", Profile::user));
        set_text(
            self.ssh_control(PORT),
            &profile.map_or(22, Profile::port).to_string(),
        );
    }

    unsafe fn ssh_profile(&self) -> Result<Profile, Error> {
        let host = super::get_text(self.ssh_control(HOST));
        let user = super::get_text(self.ssh_control(USER));
        let port = super::get_text(self.ssh_control(PORT))
            .trim()
            .parse::<u16>()
            .map_err(|_| Error::InvalidProfile)?;
        Profile::new(&host, port, &user)
    }

    pub(super) unsafe fn ssh_command(&mut self, id: u16) {
        match id {
            CLOSE => self.close(),
            DISCONNECT | FILES_DISCONNECT | CANCEL_SETUP => self.ssh_disconnected("已断开 SSH。"),
            SAVE => {
                let profile = self.ssh_profile();
                let Some(panel) = &mut self.ssh else {
                    return;
                };
                let result = profile.and_then(|profile| {
                    panel.store.save_profile(panel.device, &profile)?;
                    panel.stored = Some(profile);
                    Ok(())
                });
                match result {
                    Ok(()) => self.status("已保存这台设备的 SSH 设置。"),
                    Err(error) => self.status(&error.to_string()),
                }
            }
            COPY_KEY => {
                let Some(panel) = &self.ssh else {
                    return;
                };
                let store = panel.store.clone();
                self.started("正在读取设备公钥…", move |_| {
                    let identity = store.device_identity().map_err(|error| error.to_string())?;
                    identity
                        .public_key()
                        .map(Work::SshPublicKey)
                        .map_err(|error| error.to_string())
                });
            }
            CONNECT_TERMINAL | CONNECT_FILES => match self.ssh_profile() {
                Ok(profile) => self.connect_ssh(
                    profile,
                    if id == CONNECT_TERMINAL {
                        Mode::Terminal
                    } else {
                        Mode::Files
                    },
                ),
                Err(error) => self.status(&error.to_string()),
            },
            BROWSE => {
                let path = read_path(self.ssh_control(FOLDER));
                if path.trim().is_empty() {
                    self.status("请输入要打开的远端目录。");
                } else {
                    self.ssh_operation(Command::Browse(path), "正在读取目录…");
                }
            }
            PARENT => {
                if let Some(directory) = self
                    .ssh
                    .as_ref()
                    .and_then(|panel| panel.last_directory.as_ref())
                {
                    let path = format!("{}/..", directory.path.trim_end_matches('/'));
                    self.ssh_operation(Command::Browse(path), "正在读取上一级目录…");
                }
            }
            UPLOAD => self.ssh_upload(),
            DOWNLOAD => self.ssh_download(),
            _ => {}
        }
    }

    unsafe fn connect_ssh(&mut self, profile: Profile, mode: Mode) {
        let Some(panel) = &mut self.ssh else {
            return;
        };
        if panel.worker.is_some() {
            return;
        }
        match Worker::start(panel.store.clone(), profile.clone(), mode) {
            Ok(worker) => {
                panel.requested = Some((profile, mode));
                panel.worker = Some(worker);
                self.status("正在连接 SSH…");
                self.ssh_buttons();
            }
            Err(error) => self.status(&error.to_string()),
        }
    }

    pub(super) unsafe fn copy_ssh_key(&self, key: &str) {
        let sequence = GetClipboardSequenceNumber();
        let copied = clipboard::exchange(self.hwnd, Some(sequence), Some(key))
            .is_some_and(|snapshot| snapshot.applied);
        self.status(if copied {
            "已复制设备公钥。请添加到已授权的 SSH 账户。"
        } else {
            "剪贴板暂不可用，请重试。"
        });
    }

    pub(super) unsafe fn poll_ssh(&mut self) {
        let mut repaint = false;
        for _ in 0..16 {
            let notice = {
                let Some(panel) = &mut self.ssh else {
                    return;
                };
                let Some(worker) = &mut panel.worker else {
                    break;
                };
                worker.notices.try_recv()
            };
            let notice = match notice {
                Ok(notice) => notice,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(_) => {
                    self.ssh_disconnected("SSH 会话已结束。");
                    return;
                }
            };
            match notice {
                Notice::Finished(result) => {
                    let pending = self.ssh.as_mut().and_then(|panel| panel.requested.take());
                    if self.page == Page::SshTerminal {
                        if let Some(panel) = &mut self.ssh {
                            panel.worker = None;
                        }
                        set_text(self.ssh_control(DISCONNECT), "返回设置");
                        self.status("SSH 终端会话已结束。");
                        self.ssh_result(result, pending);
                        break;
                    }
                    self.ssh_disconnected("SSH 会话已结束。");
                    self.ssh_result(result, pending);
                    return;
                }
                Notice::TerminalOpened => {
                    set_text(self.ssh_control(DISCONNECT), "断开连接");
                    if let Some(panel) = &mut self.ssh {
                        panel.terminal = new_screen();
                    }
                    self.show(Page::SshTerminal);
                    SetFocus(self.ssh_control(TERMINAL));
                    self.status("已连接 SSH。");
                    repaint = true;
                }
                Notice::TerminalOutput(bytes) => {
                    if let Some(panel) = &mut self.ssh {
                        panel.terminal.process(&bytes);
                    }
                    repaint = true;
                }
                Notice::FilesOpened => {
                    self.show(Page::SshFiles);
                    self.status("正在读取远端主目录…");
                    if let Some(panel) = &mut self.ssh {
                        panel.file_busy = true;
                    }
                    self.ssh_buttons();
                }
                Notice::Directory(directory) => self.show_ssh_directory(directory),
                Notice::Progress(bytes) => {
                    self.status(&format!("已传输 {:.1} MiB…", bytes as f64 / 1_048_576.0))
                }
                Notice::Transferred(bytes) => {
                    if let Some(panel) = &mut self.ssh {
                        panel.file_busy = false;
                    }
                    self.ssh_buttons();
                    self.status(&format!("传输完成 · {bytes} 字节。"));
                }
                Notice::OperationFailed(error) => {
                    if let Some(path) = self.ssh.as_ref().and_then(|panel| panel.last_directory.as_ref()).map(|dir| &dir.path) {
                        set_text(self.ssh_control(FOLDER), path);
                    }
                    if let Some(panel) = &mut self.ssh {
                        panel.file_busy = false;
                    }
                    self.ssh_buttons();
                    self.status(&error.to_string());
                }
            }
        }
        if repaint {
            if let Some(panel) = &self.ssh {
                let control = self.ssh_control(TERMINAL);
                let contents = panel.terminal.screen().contents().replace('\n', "\r\n");
                set_text(control, &contents);
                SendMessageW(control, EM_SETSEL, usize::MAX, -1);
            }
        }
    }

    unsafe fn ssh_result(&mut self, result: Result<(), Error>, pending: Option<(Profile, Mode)>) {
        match (result, pending) {
            (Err(Error::TrustRequired(pin)), Some((profile, mode))) => {
                let message = format!("SSH 主机 {}\n\n{}\n\n请在远端电脑或可信管理渠道核对以上指纹。是否信任此密钥并连接？", pin.endpoint(), pin.fingerprint());
                if !confirm(self.hwnd, &message, "核对 SSH 主机密钥") {
                    self.status("已取消连接。");
                    return;
                }
                let Some(panel) = &self.ssh else {
                    return;
                };
                match panel.store.remember_host(&profile, &pin) {
                    Ok(()) => self.connect_ssh(profile, mode),
                    Err(error) => self.status(&error.to_string()),
                }
            }
            (Err(error), _) => self.status(&error.to_string()),
            _ => {}
        }
    }

    unsafe fn ssh_disconnected(&mut self, message: &str) {
        if let Some(panel) = &mut self.ssh {
            panel.worker = None;
            panel.requested = None;
            panel.last_directory = None;
            panel.file_busy = false;
            panel.surrogate = None;
            panel.consume_character = None;
        }
        set_text(self.ssh_control(FOLDER), "");
        SendMessageW(self.ssh_control(FILE_LIST), LB_RESETCONTENT, 0, 0);
        self.show(Page::Ssh);
        self.ssh_buttons();
        self.status(message);
    }

    pub(super) unsafe fn ssh_buttons(&self) {
        let Some(panel) = &self.ssh else {
            return;
        };
        let ready_to_connect = panel.worker.is_none() && self.cancellation.is_none();
        let pending = panel.worker.is_some() && self.page == Page::Ssh;
        ShowWindow(
            self.ssh_control(CANCEL_SETUP),
            if pending { SW_SHOW } else { SW_HIDE },
        );
        EnableWindow(self.ssh_control(CANCEL_SETUP), i32::from(pending));
        let directory = panel.last_directory.is_some() && !panel.file_busy;
        let file = directory
            && self
                .ssh_selection()
                .is_some_and(|entry| entry.kind == EntryKind::File);
        for id in [
            HOST,
            PORT,
            USER,
            SAVE,
            COPY_KEY,
            CONNECT_TERMINAL,
            CONNECT_FILES,
        ] {
            EnableWindow(self.ssh_control(id), i32::from(ready_to_connect));
        }
        for (id, enabled) in [
            (FOLDER, !panel.file_busy),
            (BROWSE, !panel.file_busy),
            (PARENT, directory),
            (FILE_LIST, directory),
            (UPLOAD, directory),
            (DOWNLOAD, file),
        ] {
            EnableWindow(self.ssh_control(id), i32::from(enabled));
        }
    }

    unsafe fn show_ssh_directory(&mut self, directory: Directory) {
        let field = self.ssh_control(FILE_LIST);
        set_text(self.ssh_control(FOLDER), &directory.path);
        SendMessageW(field, LB_RESETCONTENT, 0, 0);
        for entry in &directory.entries {
            let kind = match entry.kind {
                EntryKind::Directory => "文件夹",
                EntryKind::File => "文件",
                EntryKind::Other => "其他",
            };
            let label = format!("{}    ·    {kind}", field_text(&entry.name, 120));
            SendMessageW(field, LB_ADDSTRING, 0, wide(&label).as_ptr() as LPARAM);
        }
        if let Some(panel) = &mut self.ssh {
            panel.last_directory = Some(directory);
            panel.file_busy = false;
        }
        self.ssh_buttons();
        self.status("");
    }

    unsafe fn ssh_selection(&self) -> Option<&Entry> {
        let directory = self.ssh.as_ref()?.last_directory.as_ref()?;
        let index = usize::try_from(SendMessageW(
            self.ssh_control(FILE_LIST),
            LB_GETCURSEL,
            0,
            0,
        ))
        .ok()?;
        directory.entries.get(index)
    }

    pub(super) unsafe fn open_ssh_selection(&mut self) {
        if let Some(entry) = self.ssh_selection() {
            if entry.kind == EntryKind::Directory {
                if let Some(directory) = self
                    .ssh
                    .as_ref()
                    .and_then(|panel| panel.last_directory.as_ref())
                {
                    if let Ok(path) = directory.target(&entry.name) {
                        self.ssh_operation(Command::Browse(path), "正在读取目录…");
                    }
                }
            }
        }
    }

    unsafe fn ssh_operation(&mut self, command: Command, message: &str) {
        if let Some(panel) = &mut self.ssh {
            if let Some(worker) = &panel.worker {
                if !panel.file_busy && worker.commands.try_send(command).is_ok() {
                    panel.file_busy = true;
                    self.ssh_buttons();
                    self.status(message);
                }
            }
        }
    }

    unsafe fn ssh_upload(&mut self) {
        let Some(directory) = self
            .ssh
            .as_ref()
            .and_then(|panel| panel.last_directory.as_ref())
        else {
            return;
        };
        if read_path(self.ssh_control(FOLDER)) != directory.path {
            self.status("请先打开并确认目标目录，再上传文件。");
            return;
        }
        let Some(source) = file_picker(self.hwnd, None) else {
            return;
        };
        let remote = source
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| directory.target(name).ok());
        if let Some(remote) = remote {
            self.ssh_operation(Command::Upload { source, remote }, "正在上传选中的文件…");
        } else {
            self.status("无法使用所选文件名。");
        }
    }

    unsafe fn ssh_download(&mut self) {
        let Some(entry) = self
            .ssh_selection()
            .filter(|item| item.kind == EntryKind::File)
        else {
            return;
        };
        let Some(directory) = self
            .ssh
            .as_ref()
            .and_then(|panel| panel.last_directory.as_ref())
        else {
            return;
        };
        let Ok(remote) = directory.target(&entry.name) else {
            return;
        };
        if let Some(target) = file_picker(self.hwnd, Some(&entry.name)) {
            self.ssh_operation(Command::Download { remote, target }, "正在下载选中的文件…");
        }
    }

    unsafe fn ssh_control(&self, id: u16) -> HWND {
        GetDlgItem(self.hwnd, i32::from(id))
    }
}

unsafe fn read_path(control: HWND) -> String {
    let mut words = [0; 4097];
    let count = GetWindowTextW(control, words.as_mut_ptr(), words.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&words[..count])
}

unsafe fn file_picker(owner: HWND, download: Option<&str>) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    if let Some(default) = download {
        let safe =
            field_text(default, 180).replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*'], "_");
        for (slot, word) in buffer.iter_mut().zip(safe.encode_utf16()) {
            *slot = word;
        }
    }
    let title = wide(if download.is_some() {
        "保存为新文件"
    } else {
        "选取要上传的文件"
    });
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    let has_path = if download.is_some() {
        GetSaveFileNameW(&mut dialog)
    } else {
        dialog.Flags |= OFN_FILEMUSTEXIST;
        GetOpenFileNameW(&mut dialog)
    };
    if has_path == 0 {
        return None;
    }
    let end = buffer.iter().position(|&word| word == 0)?;
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..end]));
    path.is_absolute().then_some(path)
}

unsafe extern "system" fn terminal_proc(
    control: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_GETDLGCODE {
        return (DLGC_WANTALLKEYS | DLGC_WANTCHARS) as LRESULT;
    }
    let owner = GetParent(control);
    let state = GetWindowLongPtrW(owner, GWLP_USERDATA) as *const super::WindowState;
    let Some(mut dialog) = state
        .as_ref()
        .and_then(|state| state.dialog.try_borrow_mut().ok())
    else {
        return DefSubclassProc(control, message, wparam, lparam);
    };
    let Some(panel) = &mut dialog.ssh else {
        return DefSubclassProc(control, message, wparam, lparam);
    };
    let Some(worker) = &panel.worker else {
        return DefSubclassProc(control, message, wparam, lparam);
    };
    let bytes = if message == WM_CHAR {
        let word = match wparam as u16 {
            8 => 127,
            word => word,
        };
        if panel.consume_character.take() == Some(word) || word == 0x1b {
            return 0;
        }
        if (0xd800..=0xdbff).contains(&word) {
            panel.surrogate = Some(word);
            return 0;
        }
        let words = [panel.surrogate.take().unwrap_or(0), word];
        let input = if words[0] != 0 {
            &words[..]
        } else {
            &words[1..]
        };
        String::from_utf16_lossy(input).into_bytes()
    } else if message == WM_KEYDOWN {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
        let clipboard_shortcut =
            GetKeyState(VK_CONTROL as i32) < 0 && GetKeyState(VK_SHIFT as i32) < 0;
        if wparam == b'C' as usize && clipboard_shortcut {
            panel.consume_character = Some(0x03);
            SendMessageW(control, WM_COPY, 0, 0);
            return 0;
        }
        if wparam == b'V' as usize && clipboard_shortcut {
            panel.consume_character = Some(0x16);
            let Some(paste) = clipboard::read_text(owner) else {
                return 0;
            };
            let bytes = paste.as_bytes();
            if bytes.len() > 64 * 1024 {
                dialog.status("剪贴板文字超过终端单次粘贴限制。");
                return 0;
            }
            if panel.terminal.screen().bracketed_paste() {
                [b"\x1b[200~".as_slice(), bytes, b"\x1b[201~".as_slice()].concat()
            } else {
                bytes.to_vec()
            }
        } else {
            let Some(keys) =
                terminal_key(wparam as u16, panel.terminal.screen().application_cursor())
            else {
                return DefSubclassProc(control, message, wparam, lparam);
            };
            keys.to_vec()
        }
    } else {
        return DefSubclassProc(control, message, wparam, lparam);
    };
    if worker.commands.try_send(Command::Input(bytes)).is_err() {
        dialog.status("终端输入队列已满，请稍后重试。");
    }
    0
}

fn terminal_key(key: u16, application_cursor: bool) -> Option<&'static [u8]> {
    Some(match (key, application_cursor) {
        (VK_UP, true) => b"\x1bOA",
        (VK_DOWN, true) => b"\x1bOB",
        (VK_RIGHT, true) => b"\x1bOC",
        (VK_LEFT, true) => b"\x1bOD",
        (VK_UP, false) => b"\x1b[A",
        (VK_DOWN, false) => b"\x1b[B",
        (VK_RIGHT, false) => b"\x1b[C",
        (VK_LEFT, false) => b"\x1b[D",
        (VK_HOME, _) => b"\x1b[H",
        (VK_END, _) => b"\x1b[F",
        (VK_INSERT, _) => b"\x1b[2~",
        (VK_DELETE, _) => b"\x1b[3~",
        (VK_PRIOR, _) => b"\x1b[5~",
        (VK_NEXT, _) => b"\x1b[6~",
        (VK_ESCAPE, _) => b"\x1b",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_screen_interprets_cursor_commands_and_never_shows_escape_bytes() {
        let mut terminal = new_screen();
        terminal.process(b"remote prompt\r\x1b[2Kfresh");
        assert_eq!(terminal.screen().contents(), "fresh");
        assert_eq!(terminal_key(VK_UP, false), Some(&b"\x1b[A"[..]));
        terminal.process(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            terminal_key(VK_UP, terminal.screen().application_cursor()),
            Some(&b"\x1bOA"[..])
        );
        assert!(terminal.screen().bracketed_paste());
    }
}
