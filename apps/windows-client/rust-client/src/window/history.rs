use super::*;
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashSet},
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

pub(super) const RECENT_DEVICE_COUNT: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum AppView {
    #[default]
    All,
    Recent,
    Favorites,
}

pub(super) fn home_apps_y(has_recent_devices: bool) -> i32 {
    if has_recent_devices {
        336
    } else {
        296
    }
}

fn date(value: Option<&str>) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value?, &Rfc3339).ok()
}

pub(super) fn sort_devices(devices: &mut [Device]) {
    devices.sort_by_cached_key(|device| {
        (
            Reverse(date(device.last_connected_at.as_deref())),
            device.name.to_lowercase(),
            device.id.clone(),
        )
    });
}

fn recent_devices(devices: &[Device]) -> Vec<&Device> {
    let mut devices: Vec<_> = devices
        .iter()
        .filter(|device| device.id.is_some())
        .collect();
    devices.sort_by_cached_key(|device| {
        (
            Reverse(date(device.last_connected_at.as_deref())),
            Reverse(date(device.created_at.as_deref())),
            device.name.to_lowercase(),
            device.id.as_deref(),
        )
    });
    devices.truncate(RECENT_DEVICE_COUNT);
    devices
}

fn saved_applications(device: &Device) -> Vec<Application> {
    if let Some(applications) = &device.recent_apps {
        return applications.clone();
    }
    device
        .recent_applications
        .iter()
        .flatten()
        .map(|name| Application {
            id: None,
            name: name.clone(),
        })
        .collect()
}

fn application_index(apps: &[Application], app: &Application) -> Option<usize> {
    if let Some(id) = app.id {
        return apps.iter().position(|entry| entry.id == Some(id));
    }
    // A profile written by an older controller only identifies the app by name.
    let mut matches = apps
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.name == app.name);
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

fn application_rows(
    catalog: Option<&[Application]>,
    history: &[Application],
    view: AppView,
    favorites: Option<&BTreeSet<u32>>,
    search: &str,
) -> Vec<Application> {
    let search = search.trim().to_lowercase();
    let matches_query =
        |app: &&Application| search.is_empty() || app.name.to_lowercase().contains(&search);
    let Some(catalog) = catalog else {
        return if view == AppView::Recent {
            history.iter().filter(matches_query).cloned().collect()
        } else {
            Vec::new()
        };
    };
    if view == AppView::Favorites {
        return catalog
            .iter()
            .filter(|app| is_favorite(favorites, app))
            .filter(matches_query)
            .cloned()
            .collect();
    }
    let mut used = HashSet::new();
    let mut rows: Vec<_> = history
        .iter()
        .filter_map(|app| application_index(catalog, app))
        .filter(|index| used.insert(*index))
        .map(|index| &catalog[index])
        .collect();
    if view == AppView::All {
        rows.extend(
            catalog
                .iter()
                .enumerate()
                .filter(|(index, _)| !used.contains(index))
                .map(|(_, app)| app),
        );
    }
    rows.into_iter().filter(matches_query).cloned().collect()
}

fn is_favorite(favorites: Option<&BTreeSet<u32>>, app: &Application) -> bool {
    favorites
        .zip(app.id)
        .is_some_and(|(favorite_ids, id)| favorite_ids.contains(&id))
}

impl Window {
    pub(super) unsafe fn refresh_recent_devices(&mut self) {
        self.recent_targets.clear();
        for (button, device) in self
            .controls
            .recent_devices
            .into_iter()
            .zip(recent_devices(&self.saved))
        {
            self.recent_targets.push(device.target().to_owned());
            set_text(button, &device.name);
        }
    }

    pub(super) unsafe fn connect_recent_device(&mut self, slot: usize) {
        if let Some(target) = self.recent_targets.get(slot).cloned() {
            if self.select_device_target(&target) {
                self.enter_desktop();
            }
        }
    }

    pub(super) unsafe fn select_device_target(&mut self, target: &str) -> bool {
        let Some(index) = self
            .visible
            .iter()
            .position(|device| device.target() == target)
        else {
            return false;
        };
        if selected(self.controls.devices, LB_GETCURSEL) != Some(index) {
            SendMessageW(self.controls.devices, LB_SETCURSEL, index, 0);
            self.device_changed();
        }
        true
    }

    pub(super) unsafe fn device_activity(&mut self, updated: Device) {
        let Some(id) = updated.id.as_deref() else {
            return;
        };
        let target = self.selected().map(|device| device.target().to_owned());
        let Some(saved) = self
            .saved
            .iter_mut()
            .find(|device| device.id.as_deref() == Some(id))
        else {
            return;
        };
        if date(updated.last_connected_at.as_deref()) < date(saved.last_connected_at.as_deref()) {
            return;
        }
        saved.last_connected_at = updated.last_connected_at;
        saved.recent_applications = updated.recent_applications;
        saved.recent_apps = updated.recent_apps;
        self.rebuild_device_list(target.as_deref());
        if target.as_deref() == Some(id) {
            self.refresh_app_rows();
        }
        self.layout();
    }

    pub(super) unsafe fn set_app_view(&mut self, view: AppView) {
        self.app_view = view;
        self.refresh_app_rows();
        self.layout();
        if view == AppView::Favorites && self.apps.is_none() && self.selected().is_some() {
            self.with_target(Action::Apps, "正在读取远程应用…");
        }
    }

    unsafe fn current_favorites(&self) -> Option<&BTreeSet<u32>> {
        self.selected()?
            .favorite_apps
            .as_ref()?
            .get(self.app_catalog_host.as_ref()?)
    }

    pub(super) unsafe fn app_is_favorite(&self, app: &Application) -> bool {
        is_favorite(self.current_favorites(), app)
    }

    pub(super) unsafe fn toggle_app_favorite(&mut self) {
        let Some((profile, host_id, app)) = self.favorite_selection() else {
            return;
        };
        let Some(app_id) = app.id else { return };
        let favorite = !self.app_is_favorite(app);
        self.start(
            Action::SetAppFavorite {
                profile,
                host_id: host_id.to_owned(),
                app_id,
                favorite,
            },
            "正在保存应用收藏…",
        );
    }

    unsafe fn favorite_selection(&self) -> Option<(Uuid, &str, &Application)> {
        let profile = self.selected()?.id.as_deref()?.parse().ok()?;
        let host_id = self.app_catalog_host.as_deref()?;
        let index = selected(self.controls.apps, LB_GETCURSEL)?;
        let app = self.app_rows.get(index)?;
        app.id.map(|_| (profile, host_id, app))
    }

    pub(super) unsafe fn refresh_app_actions(&self) {
        let current = self.favorite_selection();
        let ready = !self.is_busy();
        set_enabled(self.controls.start_app, ready && !self.app_rows.is_empty());
        set_enabled(self.controls.app_favorite, ready && current.is_some());
        let label = if current.is_some_and(|(_, _, app)| self.app_is_favorite(app)) {
            "取消收藏"
        } else {
            "收藏应用"
        };
        if get_text(self.controls.app_favorite) != label {
            set_text(self.controls.app_favorite, label);
        }
    }

    pub(super) unsafe fn app_favorite_saved(&mut self, updated: Device) {
        let Some(id) = updated.id.as_deref() else {
            return;
        };
        let selected = self.selected().map(|device| device.target().to_owned());
        let Some(saved) = self
            .saved
            .iter_mut()
            .find(|device| device.id.as_deref() == Some(id))
        else {
            return;
        };
        saved.favorite_apps = updated.favorite_apps;
        self.rebuild_device_list(selected.as_deref());
        if selected.as_deref() == Some(id) {
            self.refresh_app_rows();
        }
        self.layout();
    }

    pub(super) unsafe fn refresh_app_rows(&mut self) {
        let previous =
            selected(self.controls.apps, LB_GETCURSEL).and_then(|index| self.app_rows.get(index));
        let history = self.selected().map(saved_applications).unwrap_or_default();
        let rows = application_rows(
            self.apps.as_deref(),
            &history,
            self.app_view,
            self.current_favorites(),
            &get_text(self.controls.app_search),
        );
        let selected = previous
            .and_then(|app| application_index(&rows, app))
            .unwrap_or(0);
        self.app_rows = rows;
        reset(self.controls.apps, LB_RESETCONTENT);
        for app in &self.app_rows {
            append(self.controls.apps, LB_ADDSTRING, &app.name);
        }
        if !self.app_rows.is_empty() {
            SendMessageW(self.controls.apps, LB_SETCURSEL, selected, 0);
        }
        self.refresh_app_actions();
    }

    pub(super) unsafe fn empty_apps_hint(&self) -> &'static str {
        if (self.apps.is_some() || self.app_view == AppView::Recent)
            && !get_text(self.controls.app_search).trim().is_empty()
        {
            return "没有符合搜索条件的应用";
        }
        match (self.visible.is_empty(), self.app_view, self.apps.is_some()) {
            (true, _, _) => "添加设备后可读取主机发布的应用",
            (_, AppView::Recent, _) => "这台电脑暂无最近应用",
            (_, AppView::Favorites, true) => "这台电脑暂无已收藏的远程应用",
            (_, AppView::All, true) => "这台电脑未发布远程应用",
            _ => "点击「读取应用」查看主机发布的应用",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, created: &str, connected: Option<&str>) -> Device {
        Device {
            id: Some(name.into()),
            name: name.into(),
            created_at: Some(created.into()),
            last_connected_at: connected.map(str::to_owned),
            ..Device::default()
        }
    }

    fn app(id: Option<u32>, name: &str) -> Application {
        Application {
            id,
            name: name.into(),
        }
    }

    #[test]
    fn favorites_use_published_ids_and_search_composes_with_each_filter() {
        let catalog = [
            app(Some(3), "Same"),
            app(Some(4), "Same"),
            app(Some(5), "Éditeur 远程"),
            app(None, "Same"),
        ];
        let history = [catalog[2].clone(), catalog[0].clone()];
        let favorites = BTreeSet::from([4, 5, 77]);
        let ids = |view, search| {
            application_rows(Some(&catalog), &history, view, Some(&favorites), search)
                .into_iter()
                .map(|app| app.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(AppView::Favorites, ""), [Some(4), Some(5)]);
        assert_eq!(ids(AppView::Favorites, "  sAmE "), [Some(4)]);
        assert_eq!(ids(AppView::All, "SAME"), [Some(3), Some(4), None]);
        assert_eq!(ids(AppView::Recent, "ÉDITEUR"), [Some(5)]);
        assert_eq!(ids(AppView::Favorites, "远程"), [Some(5)]);
        assert!(
            application_rows(None, &history, AppView::Favorites, Some(&favorites), "").is_empty()
        );
    }

    #[test]
    fn recent_devices_order_instants_and_use_creation_for_equal_history() {
        let mut devices = vec![
            host("New", "2026-02-19T10:00:00Z", None),
            host("Older", "2026-02-02T00:00:00Z", None),
            host(
                "First",
                "2026-02-05T00:00:00Z",
                Some("2026-08-01T12:01:00+08:00"),
            ),
            host(
                "Second",
                "2026-02-15T00:00:00Z",
                Some("2026-08-01T04:00:00Z"),
            ),
            Device {
                name: "Discovery".into(),
                ..Device::default()
            },
        ];
        assert_eq!(
            recent_devices(&devices)
                .iter()
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second", "New"]
        );
        devices.pop();
        sort_devices(&mut devices);
        assert_eq!(
            devices
                .iter()
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second", "New", "Older"]
        );
    }

    #[test]
    fn recent_apps_use_published_identity_skip_ambiguity_and_preserve_unranked_order() {
        let catalog = vec![
            app(Some(1), "Another"),
            app(Some(2), "Same"),
            app(Some(3), "Same"),
            app(Some(4), "Renamed"),
            app(Some(5), "Desktop"),
        ];
        let history = vec![
            app(Some(4), "Old name"),
            app(None, "Same"),
            app(Some(50), "Unpublished"),
            app(Some(3), "Same"),
            app(None, "Desktop"),
            app(Some(3), "Same"),
        ];
        let ids = |rows: Vec<Application>| {
            rows.into_iter()
                .filter_map(|app| app.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(application_rows(
                Some(&catalog),
                &history,
                AppView::Recent,
                None,
                ""
            )),
            [4, 3, 5]
        );
        assert_eq!(
            ids(application_rows(
                Some(&catalog),
                &history,
                AppView::All,
                None,
                ""
            )),
            [4, 3, 5, 1, 2]
        );
        assert!(application_rows(None, &history, AppView::All, None, "").is_empty());
        assert_eq!(
            application_rows(None, &history, AppView::Recent, None, "").len(),
            history.len()
        );
    }

    struct HiddenWindow(HWND);

    impl HiddenWindow {
        unsafe fn create() -> Self {
            let root = HiddenWindow(CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("PiuLink history test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                830,
                630,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            ));
            assert!(!root.0.is_null());
            root
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn favorite_filter_and_search_respond_to_native_control_commands() {
        unsafe {
            let root = HiddenWindow::create();
            let mut window = Window::new(
                root.0,
                std::env::current_exe().unwrap(),
                Rc::new(RefCell::new(Brushes::new(style::Colors::load(false)))),
                Appearance::load(),
            );
            let host_id = Uuid::from_u128(123).to_string();
            let mut device = host("Desk", "2026-01-01T00:00:00Z", None);
            device.id = Some(Uuid::from_u128(456).to_string());
            device.favorite_apps = Some([(host_id.clone(), BTreeSet::from([2]))].into());
            window.saved.push(device.clone());
            window.rebuild_devices(device.id.as_deref());
            let toolbar = [
                window.controls.apps_all,
                window.controls.apps_recent,
                window.controls.apps_favorites,
                window.controls.app_search_label,
                window.controls.app_search,
                window.controls.app_favorite,
                window.controls.load_apps,
                window.controls.start_app,
            ];
            let mut previous_right = i32::MIN;
            for control in toolbar {
                let mut rect = RECT::default();
                assert_ne!(GetWindowRect(control, &mut rect), 0);
                assert_ne!(GetWindowLongW(control, GWL_STYLE) as u32 & WS_VISIBLE, 0);
                assert!(
                    rect.left >= previous_right,
                    "library controls must not overlap"
                );
                previous_right = rect.right;
            }
            let items = vec![
                app(Some(1), "Desktop"),
                app(Some(2), "编辑器"),
                app(Some(3), "Game"),
            ];
            window.complete(Ok(Reply::Apps {
                host_id: host_id.clone(),
                items: items.clone(),
            }));
            assert_eq!(window.app_rows.len(), 3);

            set_text(window.controls.app_search, "编辑");
            window.command(APPS_SEARCH, EN_CHANGE as u16);
            assert_eq!(window.app_rows, [items[1].clone()]);
            assert_eq!(get_text(window.controls.app_favorite), "取消收藏");
            window.command(APPS_FAVORITES, BN_CLICKED as u16);
            assert_eq!(window.app_rows, [items[1].clone()]);

            device.favorite_apps.as_mut().unwrap().clear();
            window.complete(Ok(Reply::AppFavoriteSaved {
                device: device.clone(),
                favorite: false,
            }));
            assert!(window.app_rows.is_empty());
            assert_eq!(get_text(window.controls.app_favorite), "收藏应用");
            assert_eq!(get_text(window.controls.status), "已取消收藏。");

            device.favorite_apps = Some([(host_id, BTreeSet::from([2]))].into());
            window.app_favorite_saved(device);
            assert_eq!(window.app_rows, [items[1].clone()]);
            window.complete(Ok(Reply::Apps {
                host_id: Uuid::from_u128(789).to_string(),
                items,
            }));
            assert!(
                window.app_rows.is_empty(),
                "identical app ID on another Host"
            );
        }
    }

    #[test]
    fn activity_reorders_the_native_device_list_and_preserves_the_selected_draft() {
        unsafe {
            let root = HiddenWindow::create();
            let mut window = Window::new(
                root.0,
                std::env::current_exe().unwrap(),
                Rc::new(RefCell::new(Brushes::new(style::Colors::load(false)))),
                Appearance::load(),
            );
            let first = host(
                "Alpha",
                "2026-01-01T00:00:00Z",
                Some("2026-02-01T00:00:00Z"),
            );
            let mut selected_host = host("Beta", "2026-01-01T00:00:00Z", None);
            selected_host.address = "127.0.0.1:47999".into();
            window.saved = vec![first, selected_host.clone()];
            window.rebuild_devices(Some("Beta"));
            window.apps = Some(vec![app(Some(5), "Desktop"), app(Some(8), "Game")]);
            window.refresh_app_rows();
            SendMessageW(window.controls.apps, LB_SETCURSEL, 1, 0);
            set_text(window.controls.resolution, "2560x1440");
            set_text(window.controls.fps, "90");
            window.display_choice = Some("unsaved-display".into());
            window.rebuild_display_options();
            window.page = Page::Settings;
            assert_eq!(selected(window.controls.devices, LB_GETCURSEL), Some(1));

            let model = RefCell::new(window);
            let sender = model.borrow().sender.clone();
            selected_host.last_connected_at = Some("2026-05-01T00:00:00Z".into());
            selected_host.recent_apps = Some(vec![app(Some(8), "Game")]);
            selected_host.address = "stale-address".into();
            assert!(sender
                .send(WorkerMessage::DeviceActivity(selected_host))
                .is_ok());
            complete_worker(root.0, &model);

            let window = model.borrow();
            assert_eq!(selected(window.controls.devices, LB_GETCURSEL), Some(0));
            assert_eq!(
                window.selected().and_then(|device| device.id.as_deref()),
                Some("Beta")
            );
            assert_eq!(window.selected().unwrap().address, "127.0.0.1:47999");
            assert_eq!(window.recent_targets, ["Beta", "Alpha"]);
            assert_eq!(get_text(window.controls.resolution), "2560x1440");
            assert_eq!(get_text(window.controls.fps), "90");
            assert_eq!(
                window.selected_display().as_deref(),
                Some("unsaved-display")
            );
            assert!(window.page == Page::Settings);
            assert_eq!(window.app_rows[0].id, Some(8));
            assert_eq!(selected(window.controls.apps, LB_GETCURSEL), Some(0));
        }
    }

    #[test]
    fn legacy_names_are_used_only_when_the_typed_history_is_missing() {
        let mut device = Device {
            recent_applications: Some(vec!["Desktop".into()]),
            ..Device::default()
        };
        let history = saved_applications(&device);
        assert_eq!(history[0].id, None);
        assert_eq!(history[0].name, "Desktop");
        device.recent_apps = Some(Vec::new());
        assert!(saved_applications(&device).is_empty());
    }
}
