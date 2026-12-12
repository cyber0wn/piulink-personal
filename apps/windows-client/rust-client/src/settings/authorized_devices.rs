use super::{access, get_text, set_text, wide, Bounds, Dialog, Page, Typography, Work, CLOSE};
use crate::auth_dialog::field_text;
use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::{
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

pub(super) const OPEN: u16 = 551;
pub(super) const LIST: u16 = 660;
pub(super) const BACK: u16 = 661;
pub(super) const REFRESH: u16 = 662;
pub(super) const TRUST: u16 = 663;
pub(super) const REMOVE: u16 = 664;
const DETAIL: u16 = 665;
const PASSWORD_LABEL: u16 = 666;
const PASSWORD: u16 = 667;

impl Dialog {
    pub(super) unsafe fn initialize_authorized_devices(&mut self) {
        let frame = Bounds::new;
        let page = Some(Page::AuthorizedDevices);
        self.button("返回准入", BACK, frame(512, 22, 100, 34), page);
        self.button("刷新设备", REFRESH, frame(620, 22, 104, 34), page);
        self.boxed_list(
            LIST,
            frame(240, 96, 464, 212),
            page,
        );
        self.add(
            "STATIC",
            "",
            0,
            DETAIL,
            frame(240, 318, 464, 38),
            page,
            Typography::SmallMuted,
        );
        self.add(
            "STATIC",
            "连接密码（已设密码时必填）：",
            0,
            PASSWORD_LABEL,
            frame(240, 370, 206, 26),
            page,
            Typography::SmallMuted,
        );
        self.edit_capsule(
            PASSWORD,
            frame(450, 364, 254, 34),
            ES_PASSWORD as u32,
            page,
        );
        self.button("设为信任", TRUST, frame(240, 438, 134, 36), page);
        self.button("移除设备", REMOVE, frame(386, 438, 126, 36), page);
    }

    pub(super) unsafe fn open_authorized_devices(&mut self) {
        self.authorized_requested = self.cancellation.is_some();
        if self.authorized_requested {
            return;
        }
        self.show(Page::AuthorizedDevices);
        SetFocus(GetDlgItem(self.hwnd, LIST.into()));
        self.authorized_request(access::Command::Devices, "正在读取授权设备…");
    }

    unsafe fn selected_authorized_device(&self) -> Option<&access::AuthorizedDevice> {
        let list = GetDlgItem(self.hwnd, LIST.into());
        let index = usize::try_from(SendMessageW(list, LB_GETCURSEL, 0, 0)).ok()?;
        self.authorized_devices.get(index)
    }

    pub(super) unsafe fn authorized_controls(&self) {
        let idle = self.cancellation.is_none();
        let selected = self.selected_authorized_device();
        for (id, enabled) in [
            (LIST, idle),
            (BACK, idle),
            (REFRESH, idle),
            (PASSWORD, idle && selected.is_some()),
            (TRUST, idle && selected.is_some()),
            (REMOVE, idle && selected.is_some()),
        ] {
            EnableWindow(GetDlgItem(self.hwnd, id.into()), i32::from(enabled));
        }
        let trusted = selected.is_some_and(|device| device.trusted);
        set_text(
            GetDlgItem(self.hwnd, TRUST.into()),
            if trusted {
                "取消信任"
            } else {
                "设为信任"
            },
        );
        let detail = selected.map(device_detail).unwrap_or_else(|| {
            if self.authorized_devices.is_empty() && idle {
                "暂无授权设备。".into()
            } else {
                String::new()
            }
        });
        set_text(GetDlgItem(self.hwnd, DETAIL.into()), &detail);
    }

    pub(super) unsafe fn authorized_command(&mut self, id: u16) {
        if id == CLOSE {
            self.close();
            return;
        }
        if self.cancellation.is_some() {
            return;
        }
        match id {
            BACK => {
                self.show(Page::Access);
                self.status("");
                self.access_controls();
                SetFocus(GetDlgItem(self.hwnd, OPEN.into()));
            }
            REFRESH => self.authorized_request(access::Command::Devices, "正在刷新授权设备…"),
            TRUST | REMOVE => {
                let Some(device) = self.selected_authorized_device() else {
                    return;
                };
                let action = match (id, device.trusted) {
                    (REMOVE, _) => access::DeviceAction::Remove,
                    (_, true) => access::DeviceAction::RevokeTrust,
                    (_, false) => access::DeviceAction::Trust,
                };
                let pwd_hwnd = GetDlgItem(self.hwnd, PASSWORD.into());
                let pwd = Zeroizing::new(get_text(pwd_hwnd));
                set_text(pwd_hwnd, "");
                let password = (!pwd.is_empty()).then_some(pwd);
                self.authorized_request(
                    access::Command::ChangeDevice {
                        fingerprint: device.fingerprint.clone(),
                        action,
                        password,
                    },
                    "请在本机窗口中确认设备权限变更…",
                );
            }
            _ => {}
        }
    }

    unsafe fn authorized_request(&mut self, command: access::Command, status: &str) {
        let Some(target) = self.local_access.clone() else {
            self.status("找不到本机安装的接收组件。");
            return;
        };
        self.started(status, move |stop| {
            let state = target.request(command, stop)?;
            let devices = state
                .devices
                .ok_or_else(|| "本机接收组件没有返回授权设备清单。".to_owned())?;
            Ok(Work::AuthorizedDevices(devices, state.device_outcome))
        });
    }

    pub(super) unsafe fn authorized_complete(
        &mut self,
        devices: Vec<access::AuthorizedDevice>,
        outcome: Option<access::DeviceOutcome>,
    ) {
        let selected = self
            .selected_authorized_device()
            .map(|device| device.fingerprint.clone());
        self.authorized_devices = devices;
        let list: HWND = GetDlgItem(self.hwnd, LIST.into());
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        for (index, device) in self.authorized_devices.iter().enumerate() {
            let label = device_label(device);
            SendMessageW(list, LB_ADDSTRING, 0, wide(&label).as_ptr() as LPARAM);
            if selected.as_ref() == Some(&device.fingerprint) {
                SendMessageW(list, LB_SETCURSEL, index, 0);
            }
        }
        self.authorized_controls();
        match outcome {
            Some(access::DeviceOutcome::Changed) => self.status("设备权限已更新。"),
            Some(access::DeviceOutcome::Declined) => self.status("未完成本机确认。"),
            None => self.status(&format!(
                "已读取 {} 台授权设备。",
                self.authorized_devices.len()
            )),
        }
    }
}

fn device_label(device: &access::AuthorizedDevice) -> String {
    let state = if device.trusted {
        "已信任"
    } else {
        "需授权"
    };
    format!(
        "{} · {} · {state}",
        field_text(&device.name, 80),
        &device.fingerprint[..12]
    )
}

fn device_detail(device: &access::AuthorizedDevice) -> String {
    let mut detail = if device.trusted {
        "验证设备身份后可免密连接。".to_owned()
    } else {
        "再次连接时，需要本机允许或输入连接密码。".to_owned()
    };
    if let Ok(used) = OffsetDateTime::parse(&device.last_connected, &Rfc3339) {
        let used = used.to_offset(UtcOffset::UTC);
        detail.push_str(&format!(
            " 上次连接 {:04}-{:02}-{:02} {:02}:{:02} UTC",
            used.year(),
            u8::from(used.month()),
            used.day(),
            used.hour(),
            used.minute(),
        ));
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_page_preserves_selection_and_changes_trust_only_from_the_host_reply() {
        use super::super::{get_text, Context};
        use std::{
            path::Path,
            ptr::{null, null_mut},
            sync::{
                atomic::{AtomicBool, Ordering},
                Arc,
            },
        };
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

        fn device(key: char, trusted: bool) -> access::AuthorizedDevice {
            access::AuthorizedDevice {
                fingerprint: key.to_string().repeat(64),
                name: format!("Fixture {key}"),
                trusted,
                last_connected: "2026-12-03T11:15:00Z".into(),
            }
        }

        unsafe {
            let window = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Access fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                752,
                580,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!window.is_null());
            let mut dialog = Dialog::new(
                window,
                null_mut(),
                Path::new("AccessFixture.exe"),
                96,
                Page::Access,
                Context::Settings,
            );
            dialog.cancellation = Some(Arc::new(AtomicBool::new(false)));
            dialog.command(OPEN);
            assert!(dialog.page == Page::Access);
            assert!(dialog
                .send
                .send(Ok(Work::AccessUpdated(
                    access::State::default(),
                    super::super::AccessReply::Quiet,
                )))
                .is_ok());
            dialog.done();
            assert!(dialog.page == Page::AuthorizedDevices);
            assert!(dialog.local_access.is_none());

            dialog.authorized_complete(vec![device('A', false), device('B', true)], None);
            SendMessageW(GetDlgItem(window, LIST.into()), LB_SETCURSEL, 0, 0);
            dialog.authorized_controls();
            assert_eq!(get_text(GetDlgItem(window, TRUST.into())), "设为信任");

            dialog.authorized_complete(
                vec![device('B', true), device('A', false)],
                Some(access::DeviceOutcome::Declined),
            );
            assert_eq!(
                dialog.selected_authorized_device().unwrap().fingerprint,
                "A".repeat(64)
            );
            assert_eq!(get_text(GetDlgItem(window, TRUST.into())), "设为信任");
            assert_eq!(get_text(dialog.status), "未完成本机确认。");

            dialog.authorized_complete(
                vec![device('B', true), device('A', true)],
                Some(access::DeviceOutcome::Changed),
            );
            assert_eq!(get_text(GetDlgItem(window, TRUST.into())), "取消信任");
            dialog.authorized_complete(
                vec![device('B', true)],
                Some(access::DeviceOutcome::Changed),
            );
            assert!(dialog.selected_authorized_device().is_none());

            let pending = Arc::new(AtomicBool::new(false));
            dialog.cancellation = Some(pending.clone());
            dialog.close();
            assert!(pending.load(Ordering::Acquire));
            assert_eq!(IsWindow(window), 0);
        }
    }

    #[test]
    fn device_rows_identify_the_record_without_rendering_direction_controls() {
        let device = access::AuthorizedDevice {
            fingerprint: "A".repeat(64),
            name: "远端\u{202e}设备\n".into(),
            trusted: true,
            last_connected: "2026-12-03T11:15:00+08:00".into(),
        };
        let label = device_label(&device);
        assert!(!label.contains(['\u{202e}', '\n']));
        assert!(label.contains("AAAAAAAAAAAA · 已信任"));
        let detail = device_detail(&device);
        assert!(detail.contains("2026-12-03 03:15 UTC"));
    }
}
