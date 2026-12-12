use super::*;
use crate::stream::{ReconfigureControl, RecoveryPeer};

pub(super) const STREAM_SETTINGS_TIMER: usize = 1;

pub(super) struct StreamDestination {
    pub target: String,
    pub app: Application,
    pub privacy: bool,
    pub route_id: Option<Uuid>,
}

pub(super) struct ActiveStream {
    destination: StreamDestination,
    control: Arc<ReconfigureControl>,
}

impl ActiveStream {
    pub(super) fn matches_profile(&self, selected_id: Option<&str>) -> bool {
        selected_id == Some(self.destination.target.as_str())
    }
}

pub(super) enum PendingReconfigure {
    Saving {
        target: String,
        stream: Arc<ReconfigureControl>,
        cancel: Arc<AtomicBool>,
    },
    Stopping(StreamSettings, Option<String>),
}

impl PendingReconfigure {
    fn take_restart(pending: &mut Option<Self>) -> Option<(StreamSettings, Option<String>)> {
        match pending.take_if(|phase| matches!(phase, Self::Stopping(..))) {
            Some(Self::Stopping(settings, display)) => Some((settings, display)),
            _ => None,
        }
    }
}

impl Window {
    pub(super) fn is_busy(&self) -> bool {
        self.cancel.is_some() || self.reconfigure.is_some()
    }

    pub(super) fn cancel_jobs(&mut self) {
        self.history_request = None;
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release);
        }
        match &self.reconfigure {
            Some(PendingReconfigure::Saving { cancel, .. }) => {
                cancel.store(true, Ordering::Release)
            }
            Some(PendingReconfigure::Stopping(..)) => self.reconfigure = None,
            None => {}
        }
    }

    unsafe fn selected_profile(&self) -> Option<&str> {
        self.selected().and_then(|device| device.id.as_deref())
    }

    pub(super) fn cancelling_stream(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    pub(super) unsafe fn can_apply_running_settings(&self) -> bool {
        !self.closing
            && self.reconfigure.is_none()
            && !self.cancelling_stream()
            && self.stream.as_ref().is_some_and(|stream| {
                stream.matches_profile(self.selected_profile()) && stream.control.is_ready()
            })
    }

    pub(super) unsafe fn refresh_stream_settings(&mut self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

        self.sync_connection_layout();
        let Some(stream) = &self.stream else {
            return;
        };
        let editable = self.can_apply_running_settings();
        if (IsWindowEnabled(self.controls.save_settings) != 0) != editable {
            self.controls.enable_profile_fields(editable);
        }
        if editable {
            if let Some(displays) = stream.control.take_displays() {
                self.update_displays(displays);
                self.status("串流已连接。可在「连接设置」中应用新设置并重连。");
            }
        }
    }

    unsafe fn sync_connection_layout(&mut self) {
        let ready = self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.control.is_ready());
        let connecting = self
            .stream
            .as_ref()
            .is_some_and(|_| !self.closing && !ready);
        if self.connection_banner != connecting {
            self.connection_banner = connecting;
            self.connection_tick = 0;
            self.layout();
            if ready {
                self.status("串流已连接。");
            }
        }
        let cancel_label = if connecting {
            "取消连接"
        } else if self.stream.is_some() {
            "断开串流"
        } else {
            "取消"
        };
        if get_text(self.controls.cancel) != cancel_label {
            set_text(self.controls.cancel, cancel_label);
        }
    }

    pub(super) unsafe fn sync_worker_ui(&mut self) {
        self.controls.set_busy(self.is_busy());
        self.refresh_app_actions();
        set_text(
            self.controls.save_settings,
            if self.stream.is_some() || self.reconfigure.is_some() {
                "应用并重连"
            } else {
                "保存设置"
            },
        );
        if self.stream.is_some() && !self.closing {
            set_enabled(self.controls.home, true);
            set_enabled(self.controls.settings, true);
        }
        self.refresh_stream_settings();
        if self.cancelling_stream()
            || matches!(&self.reconfigure, Some(PendingReconfigure::Saving { cancel, .. }) if cancel.load(Ordering::Acquire))
        {
            set_enabled(self.controls.cancel, false);
        }
    }

    pub(super) unsafe fn begin_stream(
        &mut self,
        destination: StreamDestination,
        settings: StreamSettings,
        display: Option<String>,
        previous: Option<RecoveryPeer>,
    ) {
        if self.is_busy() || self.closing {
            return;
        }
        let control = Arc::new(ReconfigureControl::default());
        let message = if previous.is_some() {
            "正在用新设置重新连接…"
        } else {
            "正在查找可用连接线路…"
        };
        let action = Action::Stream {
            target: destination.target.clone(),
            app: destination.app.name.clone(),
            app_id: destination.app.id,
            display,
            settings,
            privacy: destination.privacy,
            route_id: destination.route_id,
            reconfigure_from: previous,
            reconfigure: control.clone(),
        };
        self.stream = Some(ActiveStream {
            destination,
            control,
        });
        self.start(action, message);
        SetTimer(self.root, STREAM_SETTINGS_TIMER, 150, None);
    }

    pub(super) unsafe fn apply_running_settings(&mut self) {
        let Some(stream) = self
            .stream
            .as_ref()
            .filter(|_| self.can_apply_running_settings())
        else {
            return;
        };
        let (settings, display) = match self.stream_settings() {
            Ok(settings) => settings,
            Err(error) => {
                self.status(&error);
                return;
            }
        };
        let target = stream.destination.target.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.reconfigure = Some(PendingReconfigure::Saving {
            target: target.clone(),
            stream: stream.control.clone(),
            cancel: cancel.clone(),
        });
        self.sync_worker_ui();
        self.status("正在保存连接设置…");
        let sender = self.sender.clone();
        let window = self.root as usize;
        thread::spawn(move || {
            let result =
                crate::devices::handle(Action::Configure(target, settings, display), &cancel);
            if sender.send(WorkerMessage::ReconfigureSaved(result)).is_ok() {
                PostMessageW(window as HWND, COMPLETE, 0, 0);
            }
        });
    }

    pub(super) unsafe fn finish_reconfigure_save(&mut self, result: Result<Reply, String>) {
        let Some(PendingReconfigure::Saving {
            target,
            stream,
            cancel,
        }) = self
            .reconfigure
            .take_if(|phase| matches!(phase, PendingReconfigure::Saving { .. }))
        else {
            return;
        };
        if self.closing {
            if !self.is_busy() {
                DestroyWindow(self.root);
            }
            return;
        }
        let message = match result {
            Ok(Reply::Configured(device)) if device.id.as_deref() == Some(target.as_str()) => {
                let settings = device.stream_settings.clone();
                let display = device.display_id.clone();
                self.update_configured_device(device);
                if let Some(settings) = settings.filter(|_| {
                    !cancel.load(Ordering::Acquire)
                        && !self.cancelling_stream()
                        && self.stream.as_ref().is_some_and(|active| {
                            active.matches_profile(self.selected_profile())
                                && Arc::ptr_eq(&active.control, &stream)
                        })
                        && stream.request_stop()
                }) {
                    self.reconfigure = Some(PendingReconfigure::Stopping(settings, display));
                    "已保存设置，正在关闭当前串流并等待主机恢复…"
                } else {
                    "已保存设置，下次手动连接时生效。"
                }
            }
            Ok(Reply::Cancelled) => "已取消应用设置。",
            Err(ref error) => error.as_str(),
            _ => "未收到该设备的设置保存确认。",
        };
        self.sync_worker_ui();
        self.status(message);
        self.wake_history();
    }

    pub(super) unsafe fn finish_stream(
        &mut self,
        cancelled: bool,
        result: Result<Reply, String>,
    ) -> Option<Result<Reply, String>> {
        let Some(stream) = self.stream.take() else {
            return Some(result);
        };
        KillTimer(self.root, STREAM_SETTINGS_TIMER);
        let restart = PendingReconfigure::take_restart(&mut self.reconfigure);
        let peer = match result {
            Ok(Reply::StreamReadyToReconfigure(peer)) => peer,
            Ok(Reply::StreamRouteUnavailable(reason)) => {
                if !cancelled
                    && !self.closing
                    && stream.destination.route_id.is_none()
                    && stream.matches_profile(self.selected_profile())
                {
                    if let Ok(profile_id) = stream.destination.target.parse::<Uuid>() {
                        self.queue_history(HistoryRequest::Retry {
                            profile_id,
                            app: stream.destination.app,
                            privacy: stream.destination.privacy,
                            reason: reason.clone(),
                        });
                    }
                }
                return Some(Ok(Reply::StreamRouteUnavailable(reason)));
            }
            result => return Some(result),
        };
        if let Some((settings, display)) = restart.filter(|_| {
            !cancelled && !self.closing && stream.matches_profile(self.selected_profile())
        }) {
            let mut destination = stream.destination;
            destination.app.id = peer.app_id().or(destination.app.id);
            self.begin_stream(destination, settings, display, Some(peer));
            None
        } else {
            Some(Ok(Reply::StreamClosed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HiddenWindow(HWND);

    impl HiddenWindow {
        unsafe fn create() -> Self {
            let window = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("PiuLink stream connection test").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                830,
                630,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!window.is_null());
            Self(window)
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            unsafe {
                if IsWindow(self.0) != 0 {
                    DestroyWindow(self.0);
                }
            }
        }
    }

    #[test]
    fn pending_connection_uses_the_brand_panel_and_native_cancel() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

        unsafe {
            let root = HiddenWindow::create();
            let mut window = Window::new(
                root.0,
                std::env::current_exe().unwrap(),
                Rc::new(RefCell::new(Brushes::new(style::Colors::load(false)))),
                Appearance::load(),
            );
            window.layout();
            let visible = |handle| GetWindowLongW(handle, GWL_STYLE) as u32 & WS_VISIBLE != 0;
            assert!(!visible(window.controls.connection_status));
            assert!(!visible(window.controls.connection_heading));
            assert!(visible(window.controls.selected_detail));
            assert!(visible(window.controls.stream));

            let cancel = Arc::new(AtomicBool::new(false));
            window.cancel = Some(cancel.clone());
            window.stream = Some(ActiveStream {
                destination: StreamDestination {
                    target: "fixture-device".into(),
                    app: Application {
                        id: Some(1),
                        name: "Desktop".into(),
                    },
                    privacy: false,
                    route_id: None,
                },
                control: Arc::new(ReconfigureControl::default()),
            });
            window.sync_worker_ui();
            window.status("正在等待远端画面…");
            assert!(visible(window.controls.connection_status));
            assert!(visible(window.controls.connection_heading));
            assert_eq!(get_text(window.controls.connection_heading), "正在建立串流");
            assert!(!visible(window.controls.selected_detail));
            assert!(!visible(window.controls.stream));
            assert!(!visible(window.controls.status));
            assert_eq!(
                get_text(window.controls.connection_status),
                "正在等待远端画面…"
            );
            assert_eq!(get_text(window.controls.cancel), "取消连接");
            assert_ne!(IsWindowEnabled(window.controls.cancel), 0);

            window.command(CANCEL, BN_CLICKED as u16);
            assert!(cancel.load(Ordering::Acquire));
            assert_eq!(get_text(window.controls.connection_status), "正在取消…");
            assert_eq!(IsWindowEnabled(window.controls.cancel), 0);
            window.complete(Ok(Reply::Cancelled));
            assert!(!visible(window.controls.connection_status));
            assert!(!visible(window.controls.connection_heading));
            assert!(visible(window.controls.selected_detail));
            assert!(visible(window.controls.status));
            assert_eq!(get_text(window.controls.status), "已取消。");
        }
    }

    #[test]
    fn only_the_active_saved_device_matches_the_handoff() {
        let stream = ActiveStream {
            destination: StreamDestination {
                target: "original-device".into(),
                app: Application {
                    id: Some(1),
                    name: "Desktop".into(),
                },
                privacy: true,
                route_id: None,
            },
            control: Arc::new(ReconfigureControl::default()),
        };
        assert!(stream.matches_profile(Some("original-device")));
        assert!(!stream.matches_profile(Some("different-device")));
        assert!(!stream.matches_profile(None));
    }

    #[test]
    fn late_cleanup_confirmation_cannot_restart_after_cancel_close_or_device_change() {
        const ACTIVE: &str = "invalid/device fixture";
        for (cancelled, closing, selected_id) in [
            (true, false, ACTIVE),
            (false, true, ACTIVE),
            (false, false, "another-device"),
        ] {
            unsafe {
                let root = HiddenWindow::create();
                let appearance = Appearance::load();
                let mut window = Window::new(
                    root.0,
                    std::env::current_exe().unwrap(),
                    Rc::new(RefCell::new(Brushes::new(style::Colors::load(false)))),
                    appearance,
                );
                window.saved.push(Device {
                    id: Some(selected_id.into()),
                    name: "fixture".into(),
                    address: "invalid/device fixture".into(),
                    stream_settings: None,
                    display_id: None,
                    ..Device::default()
                });
                window.rebuild_devices(Some(selected_id));
                assert_eq!(window.selected_profile(), Some(selected_id));
                window.stream = Some(ActiveStream {
                    destination: StreamDestination {
                        target: ACTIVE.into(),
                        app: Application {
                            id: Some(1),
                            name: "Desktop".into(),
                        },
                        privacy: true,
                        route_id: None,
                    },
                    control: Arc::new(ReconfigureControl::default()),
                });
                window.reconfigure = Some(PendingReconfigure::Stopping(
                    StreamSettings::default(),
                    None,
                ));
                window.cancel = Some(Arc::new(AtomicBool::new(cancelled)));
                window.closing = closing;
                window.complete(Ok(Reply::StreamReadyToReconfigure(
                    RecoveryPeer::for_window_test(),
                )));
                assert!(window.stream.is_none());
                assert!(!window.is_busy());
                if closing {
                    assert_eq!(IsWindow(root.0), 0);
                }
            }
        }
    }

    #[test]
    fn a_saved_profile_snapshot_is_consumed_at_most_once() {
        let mut pending = Some(PendingReconfigure::Saving {
            target: "original-device".into(),
            stream: Arc::new(ReconfigureControl::default()),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(PendingReconfigure::take_restart(&mut pending).is_none());
        assert!(matches!(pending, Some(PendingReconfigure::Saving { .. })));

        let settings = StreamSettings {
            resolution: "2560x1440".into(),
            frames_per_second: 90,
            ..StreamSettings::default()
        };
        pending = Some(PendingReconfigure::Stopping(
            settings,
            Some("display-2".into()),
        ));
        let (settings, display) = PendingReconfigure::take_restart(&mut pending).unwrap();
        assert_eq!(settings.resolution, "2560x1440");
        assert_eq!(settings.frames_per_second, 90);
        assert_eq!(display.as_deref(), Some("display-2"));
        assert!(PendingReconfigure::take_restart(&mut pending).is_none());
    }
}
