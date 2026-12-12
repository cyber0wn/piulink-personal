use super::{
    confirm, open_panel, set_text, wide, Bounds, Context, Dialog, Page, Typography, Work, CLOSE,
};
use crate::{
    auth_dialog::field_text,
    commands::Device,
    devices::routes::{self, RouteInfo, RouteKind},
};
use std::path::Path;
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::{
        Controls::EM_SETLIMITTEXT, Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

pub(super) const LIST: u16 = 560;
pub(super) const REFRESH: u16 = 561;
const SELECTED_LABEL: u16 = 562;
const RENAME: u16 = 563;
pub(super) const REMOVE: u16 = 564;
pub(super) const ACTIVATE: u16 = 565;
const ADDRESS: u16 = 566;
const NEW_LABEL: u16 = 567;
pub(super) const ADD: u16 = 568;
const ROUTE_DETAIL: u16 = 569;
const MODE: u16 = 570;
const MODE_DETAIL: u16 = 571;
const LABEL_LIMIT: usize = 64;
const ADDRESS_LIMIT: usize = 4096;

pub(super) struct Panel {
    profile: String,
    pub(super) applied: Option<Device>,
    pub(super) closing: bool,
    list: Vec<RouteInfo>,
    fixed: Option<bool>,
}

pub(super) enum Outcome {
    Catalog {
        list: Vec<RouteInfo>,
        selection: Option<Uuid>,
        message: &'static str,
        added: bool,
        fixed: Option<bool>,
    },
    Activated(Device),
    Mode(bool),
}

pub(crate) unsafe fn edit_routes(
    owner: HWND,
    executable: &Path,
    profile: &str,
) -> Result<Option<Device>, String> {
    open_panel(
        owner,
        executable,
        Page::Routes,
        Context::Routes(Panel {
            profile: profile.to_owned(),
            applied: None,
            closing: false,
            list: Vec::new(),
            fixed: None,
        }),
    )
}

impl Dialog {
    pub(super) unsafe fn initialize_routes(&mut self) {
        let frame = Bounds::new;
        let page = Some(Page::Routes);
        self.text(
            "可为同一台电脑保存局域网、其他网络地址或 PiuLink 邀请。切换线路前会验证主机身份。",
            frame(28, 73, 572, 30),
            page,
        );
        self.button("刷新", REFRESH, frame(616, 69, 108, 35), page);
        self.add(
            "STATIC",
            "",
            0,
            MODE_DETAIL,
            frame(48, 112, 480, 22),
            page,
            Typography::Body,
        );
        self.button("固定当前线路", MODE, frame(548, 105, 152, 29), page);
        self.boxed_list(
            LIST,
            frame(48, 137, 652, 137),
            page,
        );
        self.add(
            "STATIC",
            "",
            0,
            ROUTE_DETAIL,
            frame(48, 282, 652, 22),
            page,
            Typography::Body,
        );
        self.text("线路名称", frame(48, 317, 81, 23), page);
        self.route_edit(SELECTED_LABEL, frame(131, 311, 218, 32), LABEL_LIMIT);
        self.button("重命名", RENAME, frame(359, 309, 101, 35), page);
        self.button("删除", REMOVE, frame(470, 309, 92, 35), page);
        self.button("固定此线路", ACTIVATE, frame(572, 309, 128, 35), page);
        self.text("添加备用线路", frame(48, 365, 195, 25), page);
        self.text("地址或邀请链接", frame(48, 404, 111, 23), page);
        self.route_edit(ADDRESS, frame(165, 398, 535, 32), ADDRESS_LIMIT);
        self.text("线路名称（可选）", frame(48, 451, 119, 23), page);
        self.route_edit(NEW_LABEL, frame(165, 445, 399, 32), LABEL_LIMIT);
        self.button("添加线路", ADD, frame(574, 443, 126, 35), page);
        self.route_buttons();
    }

    unsafe fn route_edit(&mut self, id: u16, bounds: Bounds, limit: usize) {
        let handle = self.edit_capsule(id, bounds, 0, Some(Page::Routes));
        SendMessageW(handle, EM_SETLIMITTEXT, limit, 0);
    }

    pub(super) unsafe fn load_routes(&mut self) {
        let Some(panel) = &self.routes else { return };
        let profile = panel.profile.clone();
        let selection = self.selected_route().map(|route| route.id);
        self.started("正在读取连接线路…", move |_| {
            let (list, fixed) = routes::list(&profile)?;
            Ok(Work::Routes(Outcome::Catalog {
                list,
                selection,
                message: "",
                added: false,
                fixed: Some(fixed),
            }))
        });
    }

    unsafe fn selected_route(&self) -> Option<&RouteInfo> {
        let panel = self.routes.as_ref()?;
        let index = SendMessageW(self.route_control(LIST), LB_GETCURSEL, 0, 0);
        panel.list.get(usize::try_from(index).ok()?)
    }

    pub(super) unsafe fn route_selection_changed(&self) {
        let selected = self.selected_route();
        let fixed = self.routes.as_ref().and_then(|panel| panel.fixed);
        let (mode, action) = match fixed {
            Some(true) => ("固定线路 · 始终使用当前线路", "开启自动选线"),
            Some(false) => ("自动选线 · 当前线路优先", "固定当前线路"),
            None => ("正在读取线路模式…", "固定当前线路"),
        };
        set_text(self.route_control(MODE_DETAIL), mode);
        set_text(self.route_control(MODE), action);
        let label = selected
            .map(|route| field_text(&route.label, LABEL_LIMIT))
            .unwrap_or_default();
        set_text(self.route_control(SELECTED_LABEL), &label);
        let detail = match selected {
            None => "暂无可选线路。".to_owned(),
            Some(route) if !route.active => route
                .last_used
                .as_deref()
                .map(|used| format!("上次使用 {}", field_text(used, 50)))
                .unwrap_or_else(|| "切换前将验证这台电脑的身份。".to_owned()),
            Some(_) if fixed == Some(false) => "新连接优先尝试此线路。".to_owned(),
            Some(_) => "新连接使用此线路。".to_owned(),
        };
        set_text(self.route_control(ROUTE_DETAIL), &detail);
        self.route_buttons();
    }

    pub(super) unsafe fn route_buttons(&self) {
        let idle = self.cancellation.is_none();
        let selected = self.selected_route();
        let alternate = selected.is_some_and(|route| !route.active);
        for (id, enabled) in [
            (LIST, idle),
            (REFRESH, idle),
            (
                MODE,
                idle && self
                    .routes
                    .as_ref()
                    .is_some_and(|panel| panel.fixed.is_some()),
            ),
            (SELECTED_LABEL, idle && selected.is_some()),
            (RENAME, idle && selected.is_some()),
            (ACTIVATE, idle && alternate),
            (REMOVE, idle && alternate),
            (ADDRESS, idle),
            (NEW_LABEL, idle),
            (ADD, idle),
        ] {
            EnableWindow(self.route_control(id), i32::from(enabled));
        }
    }

    pub(super) unsafe fn route_command(&mut self, id: u16) {
        if id == CLOSE {
            self.close();
            return;
        }
        if self.cancellation.is_some() {
            return;
        }
        let Some(panel) = &self.routes else { return };
        let profile = panel.profile.clone();
        let fixed = panel.fixed;
        let selection = self.selected_route().map(|route| (route.id, route.active));
        match (id, selection) {
            (REFRESH, _) => self.load_routes(),
            (MODE, _) => {
                let Some(fixed) = fixed else { return };
                self.started("正在保存线路模式…", move |cancel| {
                    routes::set_fixed(&profile, !fixed, cancel)?;
                    Ok(Work::Routes(Outcome::Mode(!fixed)))
                });
            }
            (ADD, _) => {
                let address = read(self.route_control(ADDRESS), ADDRESS_LIMIT);
                let label = read(self.route_control(NEW_LABEL), LABEL_LIMIT);
                if address.trim().is_empty() {
                    self.status("请填写 IP 地址、主机名或 PiuLink 邀请链接。");
                    return;
                }
                self.started("正在保存备用线路…", move |cancel| {
                    let list = routes::add(&profile, address.trim(), label.trim(), cancel)?;
                    Ok(catalog(list, None, "备用线路已添加。", true))
                });
            }
            (RENAME, Some((route, _))) => {
                let label = read(self.route_control(SELECTED_LABEL), LABEL_LIMIT);
                if label.trim().is_empty() {
                    self.status("请输入新的线路名称。");
                    return;
                }
                self.started("正在保存线路名称…", move |cancel| {
                    let list = routes::rename(&profile, route, label.trim(), cancel)?;
                    Ok(catalog(list, Some(route), "线路名称已保存。", false))
                });
            }
            (REMOVE, Some((route, false)))
                if confirm(self.hwnd, "删除选中的备用线路？", "删除连接线路") =>
            {
                self.started("正在删除备用线路…", move |cancel| {
                    let list = routes::remove(&profile, route, cancel)?;
                    Ok(catalog(list, None, "备用线路已删除。", false))
                });
            }
            (ACTIVATE, Some((route, false))) => {
                self.started("正在验证并切换线路…", move |cancel| {
                    routes::activate(&profile, route, cancel)
                        .map(Outcome::Activated)
                        .map(Work::Routes)
                });
            }
            _ => {}
        }
    }

    pub(super) unsafe fn routes_complete(&mut self, outcome: Outcome) {
        let Some(panel) = &mut self.routes else {
            return;
        };
        match outcome {
            Outcome::Activated(device) => {
                panel.applied = Some(device);
                DestroyWindow(self.hwnd);
            }
            Outcome::Mode(fixed) => {
                panel.fixed = Some(fixed);
                self.route_selection_changed();
                self.status(if fixed {
                    "已固定当前线路。"
                } else {
                    "已开启自动选线。"
                });
            }
            Outcome::Catalog {
                list,
                selection,
                message,
                added,
                fixed,
            } => {
                if fixed.is_some() {
                    panel.fixed = fixed;
                }
                panel.list = list;
                let field = GetDlgItem(self.hwnd, i32::from(LIST));
                SendMessageW(field, LB_RESETCONTENT, 0, 0);
                for route in &panel.list {
                    SendMessageW(
                        field,
                        LB_ADDSTRING,
                        0,
                        wide(&row_text(route)).as_ptr() as LPARAM,
                    );
                }
                let index = route_index(&panel.list, selection);
                SendMessageW(field, LB_SETCURSEL, index, 0);
                if added {
                    set_text(self.route_control(ADDRESS), "");
                    set_text(self.route_control(NEW_LABEL), "");
                }
                self.route_selection_changed();
                self.status(message);
            }
        }
    }

    unsafe fn route_control(&self, id: u16) -> HWND {
        GetDlgItem(self.hwnd, i32::from(id))
    }
}

fn catalog(
    list: Vec<RouteInfo>,
    selection: Option<Uuid>,
    message: &'static str,
    added: bool,
) -> Work {
    Work::Routes(Outcome::Catalog {
        list,
        selection,
        message,
        added,
        fixed: None,
    })
}

unsafe fn read(control: HWND, limit: usize) -> Zeroizing<String> {
    let mut words = Zeroizing::new(vec![0u16; limit + 1]);
    let length = GetWindowTextW(control, words.as_mut_ptr(), words.len() as i32).max(0) as usize;
    Zeroizing::new(String::from_utf16_lossy(&words[..length]))
}

fn route_index(list: &[RouteInfo], selection: Option<Uuid>) -> usize {
    selection
        .and_then(|id| list.iter().position(|route| route.id == id))
        .or_else(|| list.iter().position(|route| route.active))
        .unwrap_or(0)
}

fn row_text(route: &RouteInfo) -> String {
    let kind = match route.kind {
        RouteKind::Direct => "网络地址",
        RouteKind::Invite => "PiuLink 邀请",
    };
    let state = if route.active { "当前" } else { "备用" };
    let label = field_text(&route.label, 52);
    match (&route.kind, &route.address) {
        (RouteKind::Direct, Some(address)) => format!(
            "{state}  ·  {label}  ·  {kind}  ·  {}",
            field_text(address, 105)
        ),
        _ => format!("{state}  ·  {label}  ·  {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(number: u128, kind: RouteKind, active: bool) -> RouteInfo {
        RouteInfo {
            id: Uuid::from_u128(number),
            label: "Workstation".into(),
            kind,
            address: None,
            active,
            last_used: None,
        }
    }

    #[test]
    fn rows_never_show_invitation_addresses_and_label_direction_controls() {
        let mut invite = route(1, RouteKind::Invite, false);
        invite.label = "Work\u{202e}station".into();
        invite.address = Some("https://example.invalid/i/private".into());
        assert_eq!(row_text(&invite), "备用  ·  Work station  ·  PiuLink 邀请");
        let mut direct = route(2, RouteKind::Direct, true);
        direct.address = Some("192.168.1.10".into());
        assert_eq!(
            row_text(&direct),
            "当前  ·  Workstation  ·  网络地址  ·  192.168.1.10"
        );
    }

    #[test]
    fn keeps_the_selected_route_across_reordering_or_falls_back_to_active() {
        let list = [
            route(1, RouteKind::Direct, false),
            route(3, RouteKind::Invite, false),
            route(2, RouteKind::Direct, true),
        ];
        assert_eq!(route_index(&list, Some(Uuid::from_u128(3))), 1);
        assert_eq!(route_index(&list, Some(Uuid::from_u128(4))), 2);
        assert_eq!(route_index(&list, None), 2);
    }
}
