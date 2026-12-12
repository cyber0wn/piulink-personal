use super::*;
use crate::{devices, invite, native_files::FileSession};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::Path};
use windows::{
    core::{w, HRESULT},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND as ShellWindow},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        },
        UI::Shell::{
            FileOpenDialog, IFileOpenDialog, IShellItem, FOS_ALLOWMULTISELECT, FOS_DONTADDTORECENT,
            FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
            SIGDN_FILESYSPATH,
        },
    },
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};

pub(super) struct DroppedFiles(HDROP);

impl DroppedFiles {
    pub(super) unsafe fn from_message(handle: WPARAM) -> Self {
        Self(handle as HDROP)
    }

    fn paths(&self) -> Result<Vec<PathBuf>, String> {
        if self.0.is_null() {
            return Ok(Vec::new());
        }
        let count = unsafe { DragQueryFileW(self.0, u32::MAX, null_mut(), 0) };
        (0..count)
            .map(|index| {
                let length = unsafe { DragQueryFileW(self.0, index, null_mut(), 0) };
                if length == 0 {
                    return Err("无法读取拖入的文件名。".into());
                }
                let mut name = vec![0; length as usize + 1];
                let copied =
                    unsafe { DragQueryFileW(self.0, index, name.as_mut_ptr(), length + 1) };
                if copied != length {
                    return Err("无法读取完整的拖入路径。".into());
                }
                Ok(PathBuf::from(OsString::from_wide(&name[..length as usize])))
            })
            .collect()
    }
}

impl Drop for DroppedFiles {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DragFinish(self.0) };
        }
    }
}

impl Window {
    pub(super) unsafe fn send_dropped_files(&mut self, drop: DroppedFiles) {
        if self.closing || self.is_busy() {
            return;
        }
        if self.page != Page::Home {
            self.status("在「连接」页选择接收设备后，可把文件或文件夹拖入窗口。");
            return;
        }
        let Some(device) = self.selected() else {
            self.status("请先选择接收设备。");
            return;
        };
        let paths = match drop.paths() {
            Ok(paths) if paths.is_empty() => return,
            Ok(paths) => paths,
            Err(message) => {
                self.status(&message);
                return;
            }
        };
        let target = device.target().to_owned();
        let destination = device.name.clone();
        std::mem::drop(drop);
        self.confirm_paths(target, &destination, paths);
    }

    pub(super) unsafe fn file_menu(&mut self) {
        let Some(device) = self.selected() else {
            self.status("请先选择一台电脑。");
            return;
        };
        let target = device.target().to_owned();
        let destination = device.name.clone();
        let receiving = self.file_receiver.is_some();
        let items = vec![
            "发送文件…".to_owned(),
            "发送文件夹…".to_owned(),
            if receiving {
                "停止接收文件".to_owned()
            } else {
                "接收这台设备的文件或文件夹".to_owned()
            },
            "打开接收文件夹".to_owned(),
        ];
        let mut position = RECT::default();
        GetWindowRect(self.controls.file_transfer, &mut position);
        let selected = style::popovers::open_popover_menu(
            self.root,
            position,
            &items,
            None,
            self.appearance.dark(),
        );
        match selected {
            Some(0) => match pick_files(self.root) {
                Ok(paths) if paths.is_empty() => {}
                Ok(paths) => self.start_files(target, Some(paths)),
                Err(message) => self.status(&message),
            },
            Some(1) => match pick_folders(self.root) {
                Ok(paths) if paths.is_empty() => {}
                Ok(paths) => self.confirm_paths(target, &destination, paths),
                Err(message) => self.status(&message),
            },
            Some(2) if !receiving => self.start_files(target, None),
            Some(2) => {
                self.file_receiver = None;
                InvalidateRect(self.controls.file_transfer, null(), 0);
                self.status("已停止接收。");
            }
            Some(3) => match inbox().and_then(|folder| {
                std::fs::create_dir_all(&folder)
                    .map_err(|error| format!("无法创建接收目录（{error}）。"))?;
                std::process::Command::new("explorer.exe")
                    .arg(folder)
                    .spawn()
                    .map_err(|error| format!("无法打开接收目录（{error}）。"))
            }) {
                Ok(_) => {}
                Err(message) => self.status(&message),
            },
            _ => {}
        }
    }

    unsafe fn confirm_paths(&mut self, target: String, destination: &str, paths: Vec<PathBuf>) {
        match selection_description(&paths) {
            Ok(description)
                if confirm(
                    self.root,
                    &format!("向「{destination}」发送 {description}？"),
                ) =>
            {
                self.start_files(target, Some(paths))
            }
            Ok(_) => {}
            Err(message) => self.status(&message),
        }
    }

    unsafe fn start_files(&mut self, target: String, files: Option<Vec<PathBuf>>) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.controls.set_busy(true);
        self.status("正在连接文件传输服务…");
        let window = self.root as usize;
        let sender = self.sender.clone();
        thread::spawn(move || {
            let post = move |message| {
                if sender.send(message).is_ok() {
                    PostMessageW(window as HWND, COMPLETE, 0, 0);
                }
            };
            let report = |message| post(WorkerMessage::FileStatus(message));
            let result = (|| {
                let resolved = devices::routes::resolve_for_stream(&target, &cancel)?;
                let route = resolved.tunnel;
                let tunnel = route.as_ref().and_then(invite::Route::file_route);
                let session = match resolved.paired_peer {
                    Some(host) => FileSession::from_paired(host, tunnel),
                    None => FileSession::open(&resolved.address, tunnel, &cancel),
                }?;
                if cancel.load(Ordering::Relaxed) {
                    return Ok(FileOutcome::Cancelled);
                }
                if let Some(paths) = files {
                    let mut previous = None;
                    session.send(&paths, &cancel, |progress| {
                        let preparing = progress.is_directory && progress.size == 0;
                        let percent = if progress.size == 0 {
                            100
                        } else {
                            progress.bytes_sent.saturating_mul(100) / progress.size
                        };
                        let marker = (progress.number, percent / 10, preparing);
                        if Some(marker) != previous || progress.saved {
                            previous = Some(marker);
                            let kind = item_kind(progress.is_directory);
                            let phase = if progress.saved {
                                "远端已保存"
                            } else if preparing {
                                "正在整理"
                            } else {
                                "正在发送"
                            };
                            let percent = if preparing || progress.saved {
                                String::new()
                            } else {
                                format!(" · {percent}%")
                            };
                            report(format!(
                                "{phase}{kind} {}/{} · {}{percent}",
                                progress.number, progress.total_files, progress.name
                            ));
                        }
                    })?;
                    Ok(FileOutcome::Sent)
                } else {
                    let receiver_sender = post.clone();
                    let receiver = session.start_receiver(&inbox()?, &cancel, move |path| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let kind = item_kind(path.is_dir());
                        receiver_sender(WorkerMessage::FileStatus(format!("已接收{kind} {name}")));
                    })?;
                    Ok(FileOutcome::Listening(ActiveFileReceiver {
                        listener: receiver,
                        _route: route,
                    }))
                }
            })();
            let result =
                if cancel.load(Ordering::Relaxed) && !matches!(&result, Ok(FileOutcome::Sent)) {
                    Ok(FileOutcome::Cancelled)
                } else {
                    result
                };
            post(WorkerMessage::FileFinished(result));
        });
    }

    pub(super) unsafe fn finish_files(&mut self, result: Result<FileOutcome, String>) {
        self.cancel = None;
        if self.closing {
            DestroyWindow(self.root);
            return;
        }
        self.controls.set_busy(false);
        match result {
            Ok(FileOutcome::Sent) => self.status("远端已确认保存本次传输。"),
            Ok(FileOutcome::Cancelled) => self.status("已取消文件传输。"),
            Ok(FileOutcome::Listening(receiver)) => {
                self.status(&format!(
                    "正在接收文件或文件夹 · 端口 {} · 下载/PiuLink",
                    receiver.listener.port()
                ));
                self.file_receiver = Some(receiver);
            }
            Err(message) => self.status(&message),
        }
    }
}

fn item_kind(directory: bool) -> &'static str {
    if directory {
        "文件夹"
    } else {
        "文件"
    }
}

pub(crate) fn selection_description(paths: &[PathBuf]) -> Result<String, String> {
    let mut files = 0usize;
    let mut folders = 0usize;
    for path in paths {
        let metadata = std::fs::metadata(path).map_err(|_| {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            format!("无法读取「{name}」。")
        })?;
        if metadata.is_dir() {
            folders += 1;
        } else {
            files += 1;
        }
    }
    Ok(match (files, folders) {
        (files, 0) => format!("{files} 个文件"),
        (0, folders) => format!("{folders} 个文件夹及其内容"),
        (files, folders) => format!("{files} 个文件和 {folders} 个文件夹及其内容"),
    })
}

struct ShellApartment;

impl ShellApartment {
    unsafe fn new() -> windows::core::Result<Self> {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        Ok(Self)
    }
}

impl Drop for ShellApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

unsafe fn folder_dialog() -> windows::core::Result<IFileOpenDialog> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    dialog.SetOptions(
        dialog.GetOptions()?
            | FOS_PICKFOLDERS
            | FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST
            | FOS_ALLOWMULTISELECT
            | FOS_NOCHANGEDIR
            | FOS_DONTADDTORECENT,
    )?;
    dialog.SetTitle(w!("PiuLink · 选择要发送的文件夹"))?;
    dialog.SetOkButtonLabel(w!("选择文件夹"))?;
    Ok(dialog)
}

unsafe fn shell_item_path(item: &IShellItem) -> windows::core::Result<PathBuf> {
    let display = item.GetDisplayName(SIGDN_FILESYSPATH)?;
    if display.is_null() {
        return Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_FAIL,
        ));
    }
    let path = PathBuf::from(OsString::from_wide(display.as_wide()));
    CoTaskMemFree(Some(display.0.cast()));
    Ok(path)
}

pub(crate) unsafe fn pick_folders(owner: HWND) -> Result<Vec<PathBuf>, String> {
    let run = || {
        let _apartment = ShellApartment::new()?;
        let dialog = folder_dialog()?;
        let parent = (!owner.is_null()).then_some(ShellWindow(owner));
        match dialog.Show(parent) {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => {
                return Ok(Vec::new());
            }
            result => result?,
        }
        let selection = dialog.GetResults()?;
        (0..selection.GetCount()?)
            .map(|index| shell_item_path(&selection.GetItemAt(index)?))
            .collect::<windows::core::Result<_>>()
    };
    run().map_err(|error| format!("无法选择文件夹（{:#x}）。", error.code().0 as u32))
}

pub(crate) fn inbox() -> Result<PathBuf, String> {
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
    };
    unsafe {
        let mut path = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut path) < 0 || path.is_null()
        {
            return Err("Windows 无法定位当前用户的下载文件夹。".into());
        }
        let length = (0..).take_while(|&index| *path.add(index) != 0).count();
        let downloads = OsString::from_wide(std::slice::from_raw_parts(path, length));
        CoTaskMemFree(path.cast());
        Ok(Path::new(&downloads).join("PiuLink"))
    }
}

pub(crate) unsafe fn pick_files(owner: HWND) -> Result<Vec<PathBuf>, String> {
    let _apartment = ShellApartment::new().ok();
    let mut names = vec![0u16; 32768];
    let filter = wide("所有文件\0*.*\0");
    let title = wide("选择要发送的文件");
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: names.as_mut_ptr(),
        nMaxFile: names.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_ALLOWMULTISELECT
            | OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut dialog) == 0 {
        return match CommDlgExtendedError() {
            0 => Ok(Vec::new()),
            error => Err(format!("无法选择文件（{error:#x}）。")),
        };
    }
    let mut entries = names
        .split(|&unit| unit == 0)
        .take_while(|value| !value.is_empty())
        .map(OsString::from_wide);
    let Some(first) = entries.next() else {
        return Ok(Vec::new());
    };
    let base = PathBuf::from(first);
    let selected: Vec<_> = entries.map(|name| base.join(name)).collect();
    if selected.is_empty() {
        Ok(vec![base])
    } else {
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        UI::Shell::DROPFILES,
    };

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let folder =
                std::env::temp_dir().join(format!("piulink-folder-picker-{}", Uuid::new_v4()));
            std::fs::create_dir(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folder_dialog_uses_shell_multi_selection_and_returns_unicode_filesystem_paths() {
        use std::os::windows::ffi::OsStrExt;
        use windows::{core::PCWSTR, Win32::UI::Shell::SHCreateItemFromParsingName};

        let scratch = Scratch::new();
        let folder = scratch.0.join("带空格的 文件夹");
        std::fs::create_dir(&folder).unwrap();
        let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let _apartment = ShellApartment::new().unwrap();
            let dialog = folder_dialog().unwrap();
            let options = dialog.GetOptions().unwrap();
            let folder_options = FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT;
            assert_eq!(options & folder_options, folder_options);
            let item: IShellItem =
                SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).unwrap();
            assert_eq!(shell_item_path(&item).unwrap(), folder);
        }
    }

    #[test]
    fn send_confirmation_names_files_folders_and_mixed_drops_without_flattening_selection() {
        let scratch = Scratch::new();
        let file = scratch.0.join("发送 文件.txt");
        let folder = scratch.0.join("项目 文件夹");
        std::fs::write(&file, b"file").unwrap();
        std::fs::create_dir_all(folder.join("子目录")).unwrap();
        assert_eq!(
            selection_description(std::slice::from_ref(&file)).unwrap(),
            "1 个文件"
        );
        assert_eq!(
            selection_description(std::slice::from_ref(&folder)).unwrap(),
            "1 个文件夹及其内容"
        );
        let selected = [file, folder];
        assert_eq!(
            selection_description(&selected).unwrap(),
            "1 个文件和 1 个文件夹及其内容"
        );
        assert!(selection_description(&[scratch.0.join("已删除")]).is_err());
    }

    #[test]
    fn windows_drop_preserves_multiple_unicode_paths() {
        let files = [r"C:\测试 数据\报告.pdf", r"D:\项目\视频 样片.mp4"];
        let names: Vec<u16> = files
            .iter()
            .flat_map(|path| path.encode_utf16().chain([0]))
            .chain([0])
            .collect();
        let header = size_of::<DROPFILES>();
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, header + names.len() * size_of::<u16>());
            assert!(!handle.is_null());
            let dropped = DroppedFiles::from_message(handle as WPARAM);
            let storage = GlobalLock(handle).cast::<u8>();
            assert!(!storage.is_null());
            storage.cast::<DROPFILES>().write(DROPFILES {
                pFiles: header as u32,
                fWide: 1,
                ..Default::default()
            });
            std::ptr::copy_nonoverlapping(names.as_ptr(), storage.add(header).cast(), names.len());
            GlobalUnlock(handle);
            assert_eq!(dropped.paths().unwrap(), files.map(PathBuf::from));
        }
    }
}
