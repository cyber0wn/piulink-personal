use super::{
    dialog_template::{self, Control},
    set_text, wide, Appearance, Palette,
};
use crate::{
    auth_dialog::field_text,
    devices::routes::{self, HistoryEntry, RouteInfo, RouteKind},
    window_style::{self as style, Fonts},
};
use std::{cmp::Reverse, collections::BTreeMap, ptr::null};
use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::*,
    },
};

const DEVICES: u16 = 650;
const LINES: u16 = 651;
const INTRO: u16 = 652;
const DETAIL: u16 = 653;
const CONNECT: u16 = IDOK as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub profile_id: Uuid,
    pub route_id: Uuid,
}

struct DeviceGroup {
    id: Uuid,
    name: String,
    routes: Vec<RouteInfo>,
}

struct Picker {
    groups: Vec<DeviceGroup>,
    reason: Option<String>,
    chosen: Option<Selection>,
    palette: Palette,
    fonts: Option<Fonts>,
}

pub(crate) unsafe fn choose_connection_history(
    owner: HWND,
    profile: Option<Uuid>,
    reason: Option<&str>,
) -> Result<Option<Selection>, String> {
    let groups = group_routes(routes::connection_history(profile)?, profile);
    let mut picker = Picker {
        groups,
        reason: reason.map(|reason| field_text(reason, 89)),
        chosen: None,
        palette: Palette::new(Appearance::load().dark()),
        fonts: None,
    };
    let title = if reason.is_some() {
        "PiuLink · 选择其他连接线路"
    } else {
        "PiuLink · 连接历史"
    };
    let template = template(title);
    let result = DialogBoxIndirectParamW(
        GetModuleHandleW(null()),
        template.as_ptr().cast(),
        owner,
        Some(dialog_proc),
        (&mut picker as *mut Picker) as LPARAM,
    );
    if result == -1 {
        Err("无法打开连接历史。".into())
    } else {
        Ok(picker.chosen)
    }
}

fn used_at(route: &RouteInfo) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(route.last_used.as_deref()?, &Rfc3339).ok()
}

fn group_routes(entries: Vec<HistoryEntry>, profile: Option<Uuid>) -> Vec<DeviceGroup> {
    let mut groups = BTreeMap::new();
    for entry in entries
        .into_iter()
        .filter(|entry| profile.is_none_or(|id| id == entry.profile_id))
    {
        groups
            .entry(entry.profile_id)
            .or_insert_with(|| DeviceGroup {
                id: entry.profile_id,
                name: field_text(&entry.device_name, 64),
                routes: Vec::new(),
            })
            .routes
            .push(entry.route);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group.routes.sort_by_cached_key(|route| {
            (
                Reverse(used_at(route)),
                Reverse(route.active),
                route.label.to_lowercase(),
                route.id,
            )
        });
    }
    groups.sort_by_cached_key(|group| {
        (
            Reverse(group.routes.first().and_then(used_at)),
            group.name.to_lowercase(),
            group.id,
        )
    });
    groups
}

fn kind_name(kind: RouteKind) -> &'static str {
    match kind {
        RouteKind::Direct => "地址",
        RouteKind::Invite => "邀请",
    }
}

fn route_label(route: &RouteInfo) -> String {
    let label = field_text(&route.label, 64);
    let kind = kind_name(route.kind);
    let mut title = if label.trim().is_empty() || label == kind {
        kind.to_owned()
    } else {
        format!("{label} · {kind}")
    };
    if route.active {
        title.push_str(" · 默认");
    }
    title
}

fn route_detail(route: &RouteInfo) -> String {
    let mut info = match route.kind {
        RouteKind::Direct => route
            .address
            .as_deref()
            .filter(|address| !address.contains("://"))
            .map(|address| field_text(address, 86))
            .unwrap_or_else(|| "地址线路".to_owned()),
        RouteKind::Invite => "PiuLink 邀请".to_owned(),
    };
    if let Some(used) = used_at(route) {
        let used = used.to_offset(UtcOffset::UTC);
        info.push_str(&format!(
            " · 上次使用 {:04}-{:02}-{:02} {:02}:{:02} UTC",
            used.year(),
            u8::from(used.month()),
            used.day(),
            used.hour(),
            used.minute(),
        ));
    }
    info
}

fn selection(groups: &[DeviceGroup], device: usize, route: usize) -> Option<Selection> {
    let group = groups.get(device)?;
    Some(Selection {
        profile_id: group.id,
        route_id: group.routes.get(route)?.id,
    })
}

unsafe fn selected_index(window: HWND, id: u16) -> Option<usize> {
    usize::try_from(SendMessageW(
        GetDlgItem(window, id.into()),
        LB_GETCURSEL,
        0,
        0,
    ))
    .ok()
}

unsafe fn insert(list: HWND, text: &str) {
    SendMessageW(list, LB_ADDSTRING, 0, wide(text).as_ptr() as LPARAM);
}

unsafe fn update_details(window: HWND, groups: &[DeviceGroup]) {
    let route = selected_index(window, DEVICES)
        .and_then(|index| groups.get(index))
        .and_then(|group| selected_index(window, LINES).and_then(|index| group.routes.get(index)));
    set_text(
        GetDlgItem(window, DETAIL.into()),
        &route.map(route_detail).unwrap_or_default(),
    );
    EnableWindow(GetDlgItem(window, IDOK), i32::from(route.is_some()));
}

unsafe fn update_routes(window: HWND, groups: &[DeviceGroup]) {
    let list = GetDlgItem(window, LINES.into());
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    if let Some(group) = selected_index(window, DEVICES).and_then(|index| groups.get(index)) {
        for route in &group.routes {
            insert(list, &route_label(route));
        }
        if !group.routes.is_empty() {
            SendMessageW(list, LB_SETCURSEL, 0, 0);
        }
    }
    update_details(window, groups);
}

unsafe extern "system" fn dialog_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
    }
    let Some(picker) = (GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Picker).as_mut() else {
        return 0;
    };
    match message {
        WM_INITDIALOG => {
            let dpi = GetDpiForWindow(window).max(96) as i32;
            style::apply_dialog_caption(
                window,
                picker.palette.colors,
                picker.palette.colors.dark,
            );
            picker.fonts = Some(Fonts::new(dpi));
            style::controls::install_modern_controls(window);
            style::popovers::animate_modal_entrance(window);
            let intro = if picker.groups.is_empty() {
                "暂无已保存的连接线路。".to_owned()
            } else if let Some(reason) = &picker.reason {
                format!("当前连接失败。{reason}")
            } else {
                "选择设备和线路，直接进入远程桌面。".to_owned()
            };
            set_text(GetDlgItem(window, INTRO.into()), &intro);
            let devices = GetDlgItem(window, DEVICES.into());
            for group in &picker.groups {
                insert(devices, &group.name);
            }
            if !picker.groups.is_empty() {
                SendMessageW(devices, LB_SETCURSEL, 0, 0);
            }
            update_routes(window, &picker.groups);
            SendMessageW(window, DM_SETDEFID, IDOK as usize, 0);
            1
        }
        WM_NCACTIVATE => {
            style::apply_caption_border(window, picker.palette.colors, wparam != 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let dpi = picker.fonts.as_ref().map_or(96, |f| f.dpi);
            style::paint_buffered(window, |dc, ps| {
                FillRect(dc, &ps.rcPaint, picker.palette.background_brush);
                let mut card = RECT {
                    left: 8,
                    top: 32,
                    right: 367,
                    bottom: 198,
                };
                MapDialogRect(window, &mut card);
                style::rounded(
                    dc,
                    card,
                    16 * dpi / 96,
                    picker.palette.card,
                    Some(picker.palette.border),
                );
                for box_dlu in [[14, 53, 112, 116], [132, 53, 229, 116]] {
                    let mut box_rc = RECT {
                        left: box_dlu[0],
                        top: box_dlu[1],
                        right: box_dlu[0] + box_dlu[2],
                        bottom: box_dlu[1] + box_dlu[3],
                    };
                    MapDialogRect(window, &mut box_rc);
                    style::rounded(
                        dc,
                        box_rc,
                        10 * dpi / 96,
                        picker.palette.colors.rail_light,
                        Some(picker.palette.border),
                    );
                }
            });
            1
        }
        WM_DRAWITEM => {
            if let Some(fonts) = picker.fonts.as_ref() {
                let item = &*(lparam as *const DRAWITEMSTRUCT);
                let colors = picker.palette.colors;
                let primary = item.CtlID == IDOK as u32;
                let (hover, press) = style::controls::button_motion(item.hwndItem);
                let pressed = (item.itemState & ODS_SELECTED != 0) || press > 0.4;
                let disabled = item.itemState & ODS_DISABLED != 0;
                let (base_fill, ink, border) = if disabled {
                    (colors.card, colors.muted, Some(colors.border))
                } else if pressed {
                    (colors.selected, colors.on_selected, Some(colors.border))
                } else if primary {
                    (colors.accent, colors.on_accent, None)
                } else {
                    (colors.rail_light, colors.ink, Some(colors.border))
                };
                let fill = if !disabled && !pressed && hover > 0.01 {
                    style::brighten(base_fill, if primary { -10 } else { 8 } * (hover * 100.0) as i32 / 100)
                } else {
                    base_fill
                };
                let press_amt = if item.itemState & ODS_SELECTED != 0 {
                    press.max(1.0)
                } else {
                    press
                };
                let mut text = [0u16; 32];
                let count = GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32)
                    .max(0) as usize;
                let caption = String::from_utf16_lossy(&text[..count]);
                let font = if primary { fonts.emphasis } else { fonts.body };
                style::draw_item_buffered(item, |dc, rc| {
                    FillRect(dc, &rc, picker.palette.background_brush);
                    let squished = style::controls::squish_rect(rc, press_amt, fonts.dpi);
                    let pill = (squished.bottom - squished.top).max(2);
                    style::rounded(dc, squished, pill, fill, border);
                    style::label(dc, squished, &caption, font, ink, DT_CENTER);
                    if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
                        let mut focus = squished;
                        InflateRect(&mut focus, -4, -4);
                        DrawFocusRect(dc, &focus);
                    }
                });
                return 1;
            }
            0
        }
        WM_COMMAND => match (wparam as u16, (wparam >> 16) as u32) {
            (DEVICES, LBN_SELCHANGE) => {
                update_routes(window, &picker.groups);
                1
            }
            (LINES, LBN_SELCHANGE) => {
                update_details(window, &picker.groups);
                1
            }
            (id, BN_CLICKED) if id == IDCANCEL as u16 => {
                EndDialog(window, IDCANCEL as isize);
                1
            }
            (LINES, LBN_DBLCLK) | (CONNECT, BN_CLICKED) => {
                let chosen = selected_index(window, DEVICES)
                    .zip(selected_index(window, LINES))
                    .and_then(|(device, route)| selection(&picker.groups, device, route));
                if let Some(chosen) = chosen {
                    picker.chosen = Some(chosen);
                    EndDialog(window, IDOK as isize);
                }
                1
            }
            _ => 0,
        },
        WM_CTLCOLORDLG => picker.palette.background_brush as isize,
        WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let dc = wparam as HDC;
            let id = GetDlgCtrlID(lparam as HWND) as u16;
            SetTextColor(
                dc,
                if id == DETAIL {
                    picker.palette.colors.muted
                } else {
                    picker.palette.text
                },
            );
            if message == WM_CTLCOLORSTATIC {
                SetBkMode(dc, TRANSPARENT as i32);
                if id == INTRO {
                    picker.palette.background_brush as isize
                } else {
                    picker.palette.card_brush as isize
                }
            } else {
                SetBkColor(dc, picker.palette.colors.rail_light);
                picker.palette.field_brush as isize
            }
        }
        WM_CLOSE => {
            EndDialog(window, IDCANCEL as isize);
            1
        }
        _ => 0,
    }
}

fn template(title: &str) -> Vec<u32> {
    let label = |id, text, position| Control {
        class: 0x82,
        id,
        style: 0,
        position,
        text,
    };
    let list = |id, position| Control {
        class: 0x83,
        id,
        style: WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
        position,
        text: "",
    };
    let button = |id, text, style, position| Control {
        class: 0x80,
        id: id as u16,
        style: WS_TABSTOP | style,
        position,
        text,
    };
    dialog_template::build(
        title,
        375,
        234,
        &[
            label(INTRO, "", [14, 10, 347, 18]),
            label(u16::MAX, "已存设备", [16, 39, 108, 13]),
            label(u16::MAX, "可用线路", [134, 39, 225, 13]),
            list(DEVICES, [16, 55, 108, 112]),
            list(LINES, [134, 55, 225, 112]),
            label(DETAIL, "", [16, 173, 343, 18]),
            button(
                IDOK,
                "连接此线路",
                BS_OWNERDRAW as u32,
                [205, 204, 80, 20],
            ),
            button(IDCANCEL, "取消", BS_OWNERDRAW as u32, [291, 204, 72, 20]),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(profile: u128, route: u128, when: &str, kind: RouteKind) -> HistoryEntry {
        HistoryEntry {
            profile_id: Uuid::from_u128(profile),
            device_name: format!("PC {profile}"),
            route: RouteInfo {
                id: Uuid::from_u128(route),
                label: format!("Line {route}"),
                kind,
                address: None,
                active: false,
                last_used: Some(when.into()),
            },
        }
    }

    #[test]
    fn history_groups_devices_and_sorts_by_real_time_with_device_scope() {
        let entries = || {
            vec![
                entry(1, 11, "2026-06-05T09:00:00+08:00", RouteKind::Direct),
                entry(2, 22, "2026-06-05T02:00:00Z", RouteKind::Direct),
                entry(1, 12, "2026-06-05T03:00:00Z", RouteKind::Invite),
            ]
        };
        let groups = group_routes(entries(), None);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].id, Uuid::from_u128(1));
        assert_eq!(groups[0].routes[0].id, Uuid::from_u128(12));
        assert_eq!(groups[0].routes[1].id, Uuid::from_u128(11));
        assert_eq!(groups[1].id, Uuid::from_u128(2));
        assert_eq!(
            selection(&groups, 1, 0),
            Some(Selection {
                profile_id: Uuid::from_u128(2),
                route_id: Uuid::from_u128(22),
            })
        );
        assert!(selection(&groups, 1, 1).is_none());
        let filtered = group_routes(entries(), Some(Uuid::from_u128(2)));
        assert_eq!(filtered.len(), 1);
        assert_eq!(selection(&filtered, 0, 0), selection(&groups, 1, 0));
    }

    #[test]
    fn invitation_addresses_are_never_rendered() {
        let mut entry = entry(1, 2, "2026-06-05T01:00:00Z", RouteKind::Invite);
        entry.route.address = Some("https://example.test/invite-secret".into());
        entry.route.label = "邀请\u{202e}线路".into();
        assert!(!route_detail(&entry.route).contains("secret"));
        assert!(!route_label(&entry.route).contains('\u{202e}'));
        assert!(route_detail(&entry.route).contains("2026-06-05 01:00 UTC"));
    }
}
