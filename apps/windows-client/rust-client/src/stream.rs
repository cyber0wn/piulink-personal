pub(crate) mod access;
mod clipboard;
mod display;
pub(crate) mod launch;
mod live;
mod microphone;
mod pipe;
mod player;
#[cfg(test)]
mod tests;

use crate::{
    commands::{Answer, Application, Display, Prompt, Reply, StreamSettings},
    native_session::{stream_advertisement_cancellable, PairedHost},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

use display::{Inventory, Lease, Mode, PrepareError};
use pipe::{EnginePipe, ReadStatus};
pub(crate) use player::edit_key_mappings;
use player::{Player, StartOutcome};

const CANCELLED: &str = "串流操作已取消。";

#[derive(Clone, Copy)]
pub(crate) struct InviteAccess<'a> {
    pub host_id: Uuid,
    pub host_key: Option<&'a str>,
    pub secret: Option<&'a str>,
    pub companion_port: Option<u16>,
}

impl<'a> InviteAccess<'a> {
    pub fn from_route(route: &'a crate::invite::Route) -> Self {
        Self {
            host_id: route.host_id(),
            host_key: route.host_key(),
            secret: route.access_secret(),
            companion_port: route.forwarded_companion_port(),
        }
    }
}

pub(crate) fn display_inventory(address: &str, forwarded_port: Option<u16>, cancel: &AtomicBool) -> Result<Inventory, String> {
    let host = PairedHost::discover_cancellable(address, Some(cancel))?;
    Inventory::read(
        &host,
        forwarded_port.unwrap_or(host.companion_port()),
        Instant::now() + Duration::from_secs(15),
        cancel,
    )
}

pub(crate) struct StreamRequest<'a> {
    pub address: &'a str,
    pub app: &'a str,
    pub app_id: Option<u32>,
    pub display: Option<&'a str>,
    pub settings: &'a StreamSettings,
    pub privacy: bool,
    pub label: Option<&'a str>,
    pub unlock_profile: Option<Uuid>,
    pub invite: Option<InviteAccess<'a>>,
    pub auto_reconnect: bool,
    pub report_route_failure: bool,
    pub reconnect_to: Option<&'a RecoveryPeer>,
    pub expected_host: Option<Uuid>,
    pub paired_route: Option<&'a PairedHost>,
    pub reconfigure: Option<&'a ReconfigureControl>,
    pub reconfigure_app_id: Option<u32>,
    pub on_progress: &'a dyn Fn(&'static str),
    pub on_frame: &'a dyn Fn(Application, Uuid),
}

enum PlaybackEnd {
    Closed,
    RouteUnavailable(String),
    Interrupted(RecoveryPeer),
    Reconfigure(RecoveryPeer),
}

/// The controller can request a single handoff after the first frame of each attempt.
#[derive(Default)]
pub struct ReconfigureControl {
    state: AtomicU8,
    displays: Mutex<Option<Vec<Display>>>,
}

impl ReconfigureControl {
    const IDLE: u8 = 0;
    const READY: u8 = 1;
    const REQUESTED: u8 = 2;

    pub fn is_ready(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::READY
    }

    pub fn request_stop(&self) -> bool {
        self.state
            .compare_exchange(
                Self::READY,
                Self::REQUESTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub fn take_displays(&self) -> Option<Vec<Display>> {
        if !self.is_ready() {
            return None;
        }
        self.displays.lock().ok()?.take()
    }

    fn publish_displays(&self, displays: Vec<Display>) {
        if let Ok(mut slot) = self.displays.lock() {
            *slot = Some(displays);
        }
    }

    fn is_requested(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::REQUESTED
    }

    fn set_ready(&self, ready: bool) {
        self.state.store(
            if ready { Self::READY } else { Self::IDLE },
            Ordering::Release,
        );
    }
}

#[derive(PartialEq, Eq)]
pub struct RecoveryPeer {
    host_id: String,
    fingerprint: [u8; 32],
    app_id: Option<u32>,
}

impl RecoveryPeer {
    #[cfg(test)]
    pub(crate) fn for_window_test() -> Self {
        Self {
            host_id: "fixture-host".into(),
            fingerprint: [0x12; 32],
            app_id: Some(7),
        }
    }

    pub(crate) fn from_host(host: &PairedHost) -> Self {
        Self {
            host_id: host.host_id().to_string(),
            fingerprint: host.pinned_host_fingerprint(),
            app_id: None,
        }
    }

    pub(crate) fn app_id(&self) -> Option<u32> {
        self.app_id
    }

    fn verify(&self, host: &PairedHost) -> Result<(), String> {
        if !host.host_id().eq_ignore_ascii_case(&self.host_id) {
            return Err("保存的线路指向其他主机，已停止自动重连。".into());
        }
        if host.pinned_host_fingerprint() != self.fingerprint {
            return Err("主机配对证书已更改，请手动重新连接。".into());
        }
        Ok(())
    }
}
type PromptSender<'a> = dyn Fn(Prompt, mpsc::Sender<Answer>) + Send + Sync + 'a;

struct PromptBridge<'a> {
    send: &'a PromptSender<'a>,
    sequence: AtomicU64,
}

impl PromptBridge<'_> {
    #[allow(clippy::too_many_arguments)]
    fn ask(
        &self,
        kind: &str,
        host: &str,
        fingerprint: &str,
        status: &str,
        clipboard_sequence: Option<u32>,
        clipboard_text: Option<&str>,
        cancel: &AtomicBool,
        deadline: Option<Instant>,
    ) -> Result<Answer, String> {
        cancelled(cancel)?;
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        let (response, inbox) = mpsc::channel();
        (self.send)(
            Prompt {
                id,
                kind: kind.into(),
                host: host.into(),
                fingerprint: fingerprint.into(),
                status: status.into(),
                sequence: clipboard_sequence,
                text: clipboard_text.map(str::to_owned),
            },
            response,
        );
        loop {
            cancelled(cancel)?;
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err("等待操作超时。".into());
            }
            match inbox.recv_timeout(Duration::from_millis(100)) {
                Ok(answer) if answer.id == id => return Ok(answer),
                Ok(_) => return Err("无法确认客户端窗口的响应。".into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("客户端窗口已关闭。".into())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

pub(crate) fn run(
    request: StreamRequest<'_>,
    cancel: &AtomicBool,
    prompt: impl Fn(Prompt, mpsc::Sender<Answer>) + Send + Sync,
) -> Result<Reply, String> {
    let prompts = PromptBridge {
        send: &prompt,
        sequence: AtomicU64::new(1),
    };
    let result = run_stream(request, cancel, &prompts);
    if cancel.load(Ordering::Acquire) {
        return Ok(Reply::Cancelled);
    }
    match result {
        Ok(PlaybackEnd::Closed) => Ok(Reply::StreamClosed),
        Ok(PlaybackEnd::RouteUnavailable(error)) => Ok(Reply::StreamRouteUnavailable(error)),
        Ok(PlaybackEnd::Interrupted(peer)) => Ok(Reply::StreamInterrupted(peer)),
        Ok(PlaybackEnd::Reconfigure(peer)) => Ok(Reply::StreamReadyToReconfigure(peer)),
        Err(error) if error == CANCELLED => Ok(Reply::Cancelled),
        Err(error) => Err(error),
    }
}

fn run_stream(
    request: StreamRequest<'_>,
    cancel: &AtomicBool,
    prompts: &PromptBridge<'_>,
) -> Result<PlaybackEnd, String> {
    cancelled(cancel)?;
    let app = request.app.trim();
    if app.is_empty()
        || app.starts_with('-')
        || app.contains(['\0', '\r', '\n'])
        || app.len() > 1024
    {
        return Err("请选择有效的远端应用。".into());
    }
    let mode = Mode::parse(request.settings)?;
    request.settings.extras.validate()?;
    if !matches!(
        request.settings.video_codec.as_str(),
        "auto" | "H.264" | "HEVC" | "AV1"
    ) || !matches!(
        request.settings.display_mode.as_str(),
        "fullscreen" | "windowed" | "borderless"
    ) || !matches!(
        request.settings.audio_configuration.as_str(),
        "stereo" | "5.1-surround" | "7.1-surround"
    ) || !matches!(
        request.settings.auto_bitrate_preference.as_str(),
        "balanced" | "stable" | "quality"
    ) {
        return Err("画面模式、编码或声道设置无效。".into());
    }
    let address = crate::devices::Endpoint::parse_persisted(request.address)?.moonlight_target();
    let player = Player::find()?;
    let label = request.label.unwrap_or(&address);
    let announcement = match request.paired_route {
        Some(peer) => peer.advertisement(),
        None => match stream_advertisement_cancellable(&address, Some(cancel))
            .inspect_err(|_| log_failure(cancel, "connect.host"))
        {
            Ok(announcement) => announcement,
            Err(error) if request.report_route_failure => {
                return Ok(PlaybackEnd::RouteUnavailable(error))
            }
            Err(error) => return Err(error),
        },
    };
    if request.expected_host.is_some_and(|expected| announcement.host_id.parse::<Uuid>().ok() != Some(expected)) {
        return Err(crate::devices::routes::WRONG_HOST.into());
    }
    let reconnected_host = if let Some(expected) = request
        .reconnect_to
        .filter(|_| request.paired_route.is_none())
    {
        if !announcement.host_id.eq_ignore_ascii_case(&expected.host_id) {
            return Err("保存的线路指向其他主机，已停止自动重连。".into());
        }
        let host = PairedHost::from_advertisement(&announcement)?;
        expected.verify(&host)?;
        Some(host)
    } else {
        None
    };
    let known_host = request.paired_route.or(reconnected_host.as_ref());
    if let (Some(expected), Some(peer)) = (request.reconnect_to, request.paired_route) {
        expected.verify(peer)?;
    }
    let port = request
        .invite
        .and_then(|invite| invite.companion_port)
        .unwrap_or(announcement.companion_port);
    let authorize = || {
        (request.on_progress)("正在验证主机授权…");
        access::authorize(
            &announcement,
            port,
            request.invite,
            label,
            prompts,
            cancel,
            request.on_progress,
        )
        .inspect_err(|_| log_failure(cancel, "connect.auth"))
    };
    let permit = authorize()?;
    cancelled(cancel)?;
    let newly_paired;
    let host = match known_host {
        Some(host) => host,
        None => {
            newly_paired = PairedHost::from_advertisement(&announcement)
                .inspect_err(|_| log_failure(cancel, "connect.pair"))?;
            &newly_paired
        }
    };
    if permit.is_none() && request.invite.is_none() && !announcement.device_access {
        if let Some(has_vdd) = launch::foundation_display_support(host, cancel)? {
            if request.display.is_some() || request.settings.extras.gather_windows || request.settings.extras.display_scale_percent != 0 {
                return Err("该主机使用 Sunshine 显示策略。请在本机选择自动显示器并关闭 PiuLink 的窗口集中和缩放。".into());
            }
            if request.privacy && !has_vdd {
                return Err("Sunshine 主机没有公布虚拟显示驱动支持，无法启动隐私屏。".into());
            }
            let lease = Lease::foundation(host, port, request.privacy);
            return playback(&player, &lease, &address, app, &request, mode, label, false, prompts, cancel);
        }
    }
    // Only a route already authenticated with the profile's original certificate
    // can receive a saved login credential. Re-pairing can proceed without it.
    if let (Some(profile), Some(verified), Some(peer_id)) = (request.unlock_profile, request.paired_route, request.expected_host) {
        if let Ok(Some(credential)) = crate::devices::unlock_store::load(profile, peer_id, verified.pinned_host_fingerprint()) {
            verified.trigger_auto_unlock(&credential, Some(cancel));
        }
    }
    (request.on_progress)("正在准备主机显示器…");
    let inventory = Inventory::read(host, port, Instant::now() + Duration::from_secs(15), cancel)
        .inspect_err(|_| log_failure(cancel, "connect.control"))?;
    let prepare = |permit: Option<&str>| {
        Lease::prepare(
            host,
            port,
            &inventory,
            request.display,
            mode,
            request.settings,
            request.privacy,
            permit,
            cancel,
        )
    };
    let prepared = match (
        prepare(permit.as_deref().map(String::as_str)),
        request.reconfigure_app_id,
    ) {
        (Err(PrepareError::RetainedApplication), Some(expected_app)) => {
            launch::release_retained_app(host, expected_app, label, prompts, cancel)?;
            let renewed = authorize()?;
            prepare(renewed.as_deref().map(String::as_str))
        }
        (result, _) => result,
    };
    drop(permit);
    let lease = prepared
        .map_err(PrepareError::message)
        .inspect_err(|_| log_failure(cancel, "connect.control"))?;
    if let Some(control) = request.reconfigure {
        control.publish_displays(
            inventory
                .displays
                .iter()
                .map(|display| Display {
                    device_id: display.device_id.clone(),
                    name: display.name.clone(),
                })
                .collect(),
        );
    }
    let outcome = playback(
        &player,
        &lease,
        &address,
        app,
        &request,
        mode,
        label,
        inventory.live(),
        prompts,
        cancel,
    );
    let released = lease.finish();
    match (outcome, released) {
        (Ok(PlaybackEnd::Closed | PlaybackEnd::Reconfigure(_)), Err(_)) => {
            log_failure(cancel, "connect.control");
            Err("串流已结束，未能确认主机恢复了显示器设置。".into())
        }
        (outcome, _) => outcome,
    }
}

#[allow(clippy::too_many_arguments)]
fn playback(
    player: &Player,
    lease: &Lease<'_>,
    endpoint: &str,
    app: &str,
    request: &StreamRequest<'_>,
    mode: Mode,
    label: &str,
    live: bool,
    prompts: &PromptBridge<'_>,
    cancel: &AtomicBool,
) -> Result<PlaybackEnd, String> {
    let settings = request.settings;
    let reconfigure = request.reconfigure;
    (request.on_progress)("正在启动远端应用…");
    let mut pipe = EnginePipe::new()?;
    let parameters = launch::negotiate(
        lease,
        endpoint,
        app,
        settings,
        mode,
        label,
        prompts,
        cancel,
        request.reconfigure_app_id,
        request.app_id,
    )
    .inspect_err(|_| log_failure(cancel, "connect.rtsp"))?;
    let application = parameters.application.clone();
    let recovery = || {
        let mut peer = RecoveryPeer::from_host(lease.host);
        peer.app_id = application.id;
        peer
    };
    cancelled(cancel)?;
    (request.on_progress)("正在等待远端画面…");
    let mut session = player.launch(&parameters, &pipe, live, request.auto_reconnect)?;
    let foundation = lease.id.is_empty().then(|| microphone::foundation::Session::new(parameters.ri_key, parameters.ri_key_id as u32));
    drop(parameters);
    let startup = session
        .startup(&mut pipe, cancel)
        .inspect_err(|_| log_failure(cancel, "connect.frame"))?;
    if matches!(startup, StartOutcome::Interrupted) {
        return if request.auto_reconnect {
            Ok(PlaybackEnd::Interrupted(recovery()))
        } else {
            Err("远端连接在显示首帧前中断。".into())
        };
    }
    crate::settings::record_event("app.event");
    if let Some(control) = reconfigure {
        control.set_ready(true);
    }

    let stopped = AtomicBool::new(false);
    thread::scope(|scope| {
        let stop = &stopped;
        let clipboard_thread = (settings.share_clipboard && !lease.id.is_empty())
            .then(|| scope.spawn(|| clipboard::sync(lease, prompts, stop)));
        let control_thread = scope.spawn(move || control(pipe, lease, live, settings, foundation.as_ref(), stop));
        if let Ok(host_id) = Uuid::parse_str(lease.host.host_id()) {
            (request.on_frame)(application.clone(), host_id);
        }
        let result = loop {
            if cancel.load(Ordering::Acquire) {
                let _ = session.stop();
                break Err(CANCELLED.into());
            }
            match session.poll() {
                Ok(Some(exit)) if exit.success() => break Ok(PlaybackEnd::Closed),
                Ok(Some(exit)) if request.auto_reconnect && exit.code() == Some(10) => {
                    break Ok(PlaybackEnd::Interrupted(recovery()));
                }
                Ok(Some(exit)) => {
                    log_failure(cancel, "connect.ended");
                    break Err(format!("播放器异常退出（{exit}）。"));
                }
                Ok(None) => {
                    if reconfigure.is_some_and(ReconfigureControl::is_requested) {
                        break session.stop().map(|()| PlaybackEnd::Reconfigure(recovery()));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(error) => break Err(error),
            }
        };
        if let Some(control) = reconfigure {
            control.set_ready(false);
        }
        stopped.store(true, Ordering::Release);
        let _ = control_thread.join();
        if let Some(clipboard_thread) = clipboard_thread {
            let _ = clipboard_thread.join();
        }
        result
    })
}

fn control(
    mut pipe: EnginePipe,
    lease: &Lease<'_>,
    live: bool,
    settings: &StreamSettings,
    foundation: Option<&microphone::foundation::Session>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    pipe.send(
        &json!({ "protocolVersion": 1, "command": "setContentAdaptive", "value": u8::from(settings.extras.content_adaptive) }),
        cancel,
    )?;
    let mut coordinator = live.then(|| live::Coordinator::new(lease));
    let stop_probing = AtomicBool::new(false);
    let demand_confirmed = AtomicBool::new(false);
    thread::scope(|scope| {
        let (events, microphone_updates) = std::sync::mpsc::channel::<(&'static str, String)>();
        let (demand_events, demand_updates) = mpsc::channel();
        let confirmed = &demand_confirmed;
        // The USB recording endpoint appears only after a manual share attaches it.
        // Until then Windows can only report demand for the existing WASAPI endpoint.
        if settings.extras.auto_microphone_on_demand && settings.extras.microphone_backend != "usbip" && !lease.id.is_empty() {
            let stop = &stop_probing;
            scope.spawn(move || microphone::demand::poll(lease, demand_events, confirmed, stop));
        }
        let start_microphone = |automatic: bool, port: Option<u16>| {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_capture = Arc::clone(&stop);
            let events = events.clone();
            scope.spawn(move || {
                let result = microphone::run(
                    lease,
                    &stop_capture,
                    automatic.then_some(confirmed),
                    foundation.zip(port),
                    &settings.extras.microphone_backend,
                    |device| {
                        let detail = if foundation.is_some() {
                            "正在发送麦克风音频（Sunshine 未提供接收回执）".into()
                        } else if device.is_empty() {
                            "麦克风正在共享".into()
                        } else {
                            format!("麦克风正在共享 · {device}")
                        };
                        let _ = events.send(("on", detail));
                    },
                );
                let update = match result {
                    Ok(()) => ("off", String::new()),
                    Err(error) => ("failed", error.message().into()),
                };
                let _ = events.send(update);
            });
            (stop, automatic)
        };
        let mut active: Option<(Arc<AtomicBool>, bool)> = None;
        let mut demand = microphone::demand::Demand::default();
        let result = (|| loop {
            cancelled(cancel)?;
            while let Ok((state, detail)) = microphone_updates.try_recv() {
                if state == "on"
                    && active
                        .as_ref()
                        .is_some_and(|(stop, _)| stop.load(Ordering::Acquire))
                {
                    continue;
                }
                if state == "failed" {
                    demand.suppress();
                }
                if matches!(state, "off" | "failed") {
                    active = None;
                }
                send_microphone_status(&mut pipe, state, &detail, cancel)?;
            }
            match pipe.read()? {
                ReadStatus::Pending => {
                    for update in demand_updates.try_iter() {
                        demand.update(update);
                        if let Some((stop, true)) = &active {
                            if !demand.wants_capture() {
                                stop.store(true, Ordering::Release);
                            }
                        }
                    }
                    if demand.wants_capture()
                        && active.is_none()
                        && confirmed.load(Ordering::Acquire)
                    {
                        send_microphone_status(&mut pipe, "starting", "正在开启麦克风", cancel)?;
                        active = Some(start_microphone(true, None));
                    }
                    wait(cancel, Duration::from_millis(25))?;
                }
                ReadStatus::Closed => return Ok(()),
                ReadStatus::Line(line) => {
                    let line = Zeroizing::new(line);
                    let message: Telemetry = serde_json::from_slice(&line)
                        .map_err(|_| "播放器返回了无效的串流控制事件。")?;
                    if message.protocol_version != 1 {
                        return Err("播放器的串流控制协议版本不受支持。".into());
                    }
                    match message.microphone_requested {
                        Some(true) if active.is_some() => {}
                        Some(true) if !lease.id.is_empty() || (foundation.is_some() && message.microphone_port.is_some_and(|port| port != 0)) => {
                            active = Some(start_microphone(false, message.microphone_port));
                        }
                        Some(true) if lease.id.is_empty() => send_microphone_status(
                            &mut pipe,
                            "failed",
                            "当前主机会话不支持麦克风回传。",
                            cancel,
                        )?,
                        Some(false) => {
                            demand.suppress();
                            if let Some((stop, _)) = &active {
                                stop.store(true, Ordering::Release);
                            } else {
                                send_microphone_status(&mut pipe, "off", "", cancel)?;
                            }
                        }
                        _ => {}
                    }
                    if let Some(coordinator) = &mut coordinator {
                        coordinator.handle(
                            &mut pipe,
                            message.display_mode_request,
                            message.display_menu_supported,
                            cancel,
                        )?;
                    }
                }
            }
        })();
        stop_probing.store(true, Ordering::Release);
        if let Some((stop, _)) = active {
            stop.store(true, Ordering::Release);
        }
        result
    })
}

fn send_microphone_status(
    pipe: &mut EnginePipe,
    state: &str,
    detail: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    pipe.send(
        &json!({
            "protocolVersion": 1,
            "command": "microphoneStatus",
            "microphoneState": state,
            "microphoneDetail": detail,
        }),
        cancel,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Telemetry {
    protocol_version: u8,
    #[serde(default)]
    display_mode_request: i32,
    #[serde(default)]
    display_menu_supported: bool,
    microphone_requested: Option<bool>,
    microphone_port: Option<u16>,
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn log_failure(cancel: &AtomicBool, code: &str) {
    if !cancel.load(Ordering::Acquire) {
        crate::settings::record_event(code);
    }
}

pub(crate) fn wait(cancel: &AtomicBool, duration: Duration) -> Result<(), String> {
    let end = Instant::now() + duration;
    loop {
        cancelled(cancel)?;
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}
