use super::*;
use uuid::Uuid;

pub(super) const OPEN_CONNECTION_HISTORY: u32 = WM_APP + 4;

pub(super) enum HistoryRequest {
    Global,
    Retry {
        profile_id: Uuid,
        app: Application,
        privacy: bool,
        reason: String,
    },
}

impl HistoryRequest {
    fn profile(&self) -> Option<Uuid> {
        match self {
            Self::Global => None,
            Self::Retry { profile_id, .. } => Some(*profile_id),
        }
    }

    fn reason(&self) -> Option<&str> {
        match self {
            Self::Global => None,
            Self::Retry { reason, .. } => Some(reason),
        }
    }

    fn accepts(&self, selection: settings::HistorySelection) -> bool {
        self.profile().is_none_or(|id| selection.profile_id == id)
    }
}

pub(super) unsafe fn show_pending_history(owner: HWND, model: &RefCell<Window>) {
    let request = {
        let Ok(mut view) = model.try_borrow_mut() else {
            return;
        };
        if view.is_busy() || view.closing || view.history_open {
            return;
        }
        let Some(request) = view.history_request.take() else {
            return;
        };
        view.history_open = true;
        request
    };
    // The modal runs a Win32 message loop while the controller owner is disabled.
    let selection = settings::choose_connection_history(owner, request.profile(), request.reason());
    let mut view = model.borrow_mut();
    view.history_open = false;
    if IsWindow(owner) == 0 || view.is_busy() || view.closing {
        return;
    }
    match selection {
        Ok(Some(selection)) if request.accepts(selection) => {
            view.launch_from_history(request, selection);
        }
        Ok(Some(_)) => view.status("所选线路不属于正在连接的设备。"),
        Ok(None) => {}
        Err(error) => view.status(&error),
    }
}

impl Window {
    pub(super) unsafe fn queue_history(&mut self, request: HistoryRequest) {
        if self.history_request.is_some() || self.history_open || self.closing {
            return;
        }
        self.history_request = Some(request);
        self.wake_history();
    }

    pub(super) unsafe fn wake_history(&mut self) {
        if self.history_request.is_none() || self.is_busy() || self.closing {
            return;
        }
        if PostMessageW(self.root, OPEN_CONNECTION_HISTORY, 0, 0) == 0 {
            self.history_request = None;
            self.status("无法打开连接历史。");
        }
    }

    fn history_target(&self, profile: Uuid) -> Option<String> {
        self.visible.iter().find_map(|device| {
            let id = device.id.as_deref()?;
            (id.parse::<Uuid>().ok() == Some(profile)).then(|| id.to_owned())
        })
    }

    unsafe fn launch_from_history(
        &mut self,
        request: HistoryRequest,
        selection: settings::HistorySelection,
    ) {
        if self.history_target(selection.profile_id).is_none() {
            if let Ok(Reply::Devices(devices)) =
                crate::devices::handle(Action::LoadDevices, &AtomicBool::new(false))
            {
                let previous = self.selected().map(|device| device.target().to_owned());
                self.saved = devices;
                self.rebuild_device_list(previous.as_deref());
            }
        }
        let Some(target) = self.history_target(selection.profile_id) else {
            self.status("找不到该设备，请刷新设备列表后重试。");
            return;
        };
        if !self.select_device_target(&target) {
            self.status("找不到该设备。");
            return;
        }
        self.show_page(Page::Home, self.controls.devices);
        match request {
            HistoryRequest::Global => self.enter_desktop_via(Some(selection.route_id)),
            HistoryRequest::Retry { app, privacy, .. } => {
                self.launch_app_via(app, Some(selection.route_id), privacy);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scoped_retry_accepts_only_the_original_saved_device() {
        let expected = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let selection = |profile_id| settings::HistorySelection {
            profile_id,
            route_id: Uuid::from_u128(3),
        };
        let retry = HistoryRequest::Retry {
            profile_id: expected,
            app: Application {
                id: Some(4),
                name: "Desktop".into(),
            },
            privacy: true,
            reason: "fixture".into(),
        };
        assert!(retry.accepts(selection(expected)));
        assert!(!retry.accepts(selection(other)));
        assert!(HistoryRequest::Global.accepts(selection(other)));
    }
}
