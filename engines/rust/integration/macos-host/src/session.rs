use crate::{
    announce,
    applications::{Application, DESKTOP},
    audio::{self, Audio, AudioInput, Layout as AudioLayout},
    codec_support::CodecSupport,
    control::Control,
    device_access::Channel,
    display_modes::{self, DesktopChange},
    input::Input,
    Query,
    listener::HostAddress,
    media_udp::{Endpoint, MediaUdp},
    network, read_access_unit_for_codec, rtsp_record, rtsp_request,
    rtsp_setup_target::SetupChannel,
    video::{av1_random_access, Codec, Packetizer},
    virtual_displays::VirtualDisplays,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) mod display_power;

const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(8);
const DISPLAY_SWITCH_TIMEOUT: Duration = Duration::from_secs(4);
const DESKTOP_MODE_TIMEOUT: Duration = Duration::from_millis(1800);
const VIDEO_FEC_PERCENTAGE: u32 = 20;
const MIN_VIDEO_KBPS: i64 = 100;
const MAX_VIDEO_KBPS: i64 = 70_000;
const RETAINED_SESSION_GRACE: Duration = Duration::from_secs(12);
pub(crate) const HEADLESS_DISPLAY: u32 = 314159265;

pub(crate) struct Sessions {
    capture: PathBuf,
    base_port: u16,
    codecs: CodecSupport,
    display: Option<u32>,
    headless: bool,
    media: MediaUdp,
    registry: Mutex<Registry>,
    virtual_displays: Option<Arc<Mutex<VirtualDisplays>>>,
}

#[derive(Default)]
struct Registry {
    active: Option<Active>,
    last_launch: Option<RetainedLaunch>,
    guardian_enabled: bool,
    guardian_observation: Option<(Uuid, Instant)>,
    used_keys: HashSet<[u8; 32]>,
    stopping: bool,
}

struct RetainedLaunch {
    id: Uuid,
    owner: Vec<u8>,
    application: i32,
    resumable: Arc<AtomicBool>,
}

pub(crate) enum LaunchApplication {
    Open(Application),
    Resume(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Preparation {
    pub request: Uuid,
    pub channel: Channel,
    pub display: u32,
}

struct Active {
    id: Uuid,
    owner: Vec<u8>,
    address: IpAddr,
    application: i32,
    preparation: Option<Preparation>,
    capture_state: Arc<Mutex<CaptureState>>,
    switches: mpsc::SyncSender<SwitchRequest>,
    switching: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionInfo {
    pub(crate) id: String,
    address: String,
    width: u32,
    height: u32,
    fps: u32,
    pub(crate) display_id: Option<u32>,
    phase: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SessionDisplay {
    pub display: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

struct CaptureState {
    output: SessionDisplay,
    streaming: bool,
}

impl CaptureState {
    fn new(output: SessionDisplay) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            output,
            streaming: false,
        }))
    }
}

enum CaptureChange {
    Display(u32),
    StreamMode(SessionDisplay),
    DesktopMode {
        change: DesktopChange,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DisplaySwitchError {
    OutputsChanged,
    OutputUnavailable,
    Busy,
    InvalidMode,
    DesktopMode(display_modes::Error),
}

impl DisplaySwitchError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::OutputsChanged => "outputs_changed",
            Self::OutputUnavailable => "output_unavailable",
            Self::Busy => "display_switching",
            Self::InvalidMode => "unsupported_stream_mode",
            Self::DesktopMode(display_modes::Error::OutputsChanged) => "outputs_changed",
            Self::DesktopMode(display_modes::Error::OutputProtected) => "output_protected",
            Self::DesktopMode(display_modes::Error::Unavailable) => "display_mode_unavailable",
            Self::DesktopMode(display_modes::Error::RestorePending) => "output_restore_pending",
        }
    }
}

type DisplayResult = Result<SessionDisplay, DisplaySwitchError>;

pub(crate) enum DisplayUpdate {
    Immediate(SessionDisplay),
    Pending(mpsc::Receiver<DisplayResult>, Duration),
}

impl DisplayUpdate {
    pub(crate) fn wait(self) -> DisplayResult {
        match self {
            Self::Immediate(display) => Ok(display),
            Self::Pending(reply, timeout) => reply
                .recv_timeout(timeout)
                .unwrap_or(Err(DisplaySwitchError::OutputUnavailable)),
        }
    }
}

#[derive(Debug)]
struct SwitchReservation(Arc<AtomicBool>);

impl Drop for SwitchReservation {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug)]
struct SwitchRequest {
    target: SessionDisplay,
    desktop: Option<DesktopChange>,
    deadline: Instant,
    reply: mpsc::SyncSender<DisplayResult>,
    reservation: SwitchReservation,
}

impl SwitchRequest {
    fn finish(self, result: DisplayResult) {
        let Self {
            reply, reservation, ..
        } = self;
        drop(reservation);
        let _ = reply.send(result);
    }
}

impl Active {
    fn stop(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.worker.join();
    }

    fn capture_update(
        &self,
        change: Option<CaptureChange>,
        display_active: impl Fn(u32) -> bool,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        let capture = self.capture_state.lock().unwrap();
        if !capture.streaming || self.stop.load(Ordering::Acquire) {
            return None;
        }
        let current = capture.output;
        let (target, desktop) = match change {
            None => return Some(Ok(DisplayUpdate::Immediate(current))),
            Some(CaptureChange::Display(display)) => (SessionDisplay { display, ..current }, None),
            Some(CaptureChange::StreamMode(target)) => {
                if target.display != current.display {
                    return Some(Err(DisplaySwitchError::OutputsChanged));
                }
                (target, None)
            }
            Some(CaptureChange::DesktopMode {
                change,
                width,
                height,
            }) => {
                if change.display != current.display {
                    return Some(Err(DisplaySwitchError::OutputsChanged));
                }
                let target = SessionDisplay {
                    width,
                    height,
                    ..current
                };
                (target, change.changes_display().then_some(change))
            }
        };
        if !Mode::from(target).supported() {
            return Some(Err(DisplaySwitchError::InvalidMode));
        }
        if self.switching.load(Ordering::Acquire) {
            return Some(Err(DisplaySwitchError::Busy));
        }
        if !display_active(target.display) {
            return Some(Err(DisplaySwitchError::OutputsChanged));
        }
        if target == current && desktop.is_none() {
            return Some(Ok(DisplayUpdate::Immediate(current)));
        }
        if self
            .switching
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Some(Err(DisplaySwitchError::Busy));
        }
        let (send, reply) = mpsc::sync_channel(1);
        let timeout = DISPLAY_SWITCH_TIMEOUT
            + Duration::from_millis(500)
            + if desktop.is_some() {
                DESKTOP_MODE_TIMEOUT + Duration::from_millis(600)
            } else {
                Duration::ZERO
            };
        let request = SwitchRequest {
            target,
            desktop,
            deadline: Instant::now() + DISPLAY_SWITCH_TIMEOUT,
            reply: send,
            reservation: SwitchReservation(self.switching.clone()),
        };
        Some(
            self.switches
                .try_send(request)
                .map(|()| DisplayUpdate::Pending(reply, timeout))
                .map_err(|_| DisplaySwitchError::OutputUnavailable),
        )
    }
}

impl Registry {
    fn retained_session_id(&self) -> Option<Uuid> {
        self.last_launch
            .as_ref()
            .filter(|launch| {
                !self.stopping && self.active.is_none() && launch.resumable.load(Ordering::Acquire)
            })
            .map(|launch| launch.id)
    }

    fn reap(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.worker.is_finished())
        {
            if let Some(active) = self.active.take() {
                let _ = active.worker.join();
            }
        }
    }
}

impl Sessions {
    pub(crate) fn new(
        capture: PathBuf,
        base_port: u16,
        codecs: CodecSupport,
        display: Option<u32>,
    ) -> Self {
        Self {
            capture,
            base_port,
            codecs,
            display,
            headless: false,
            media: MediaUdp::default(),
            registry: Mutex::default(),
            virtual_displays: None,
        }
    }

    pub(crate) fn headless(capture: PathBuf, base_port: u16, codecs: CodecSupport) -> Self {
        Self {
            headless: true,
            ..Self::new(capture, base_port, codecs, Some(HEADLESS_DISPLAY))
        }
    }

    pub(crate) fn capture_path(&self) -> &Path {
        &self.capture
    }

    pub(crate) fn wake_display_if_interactive(&self) {
        if !self.headless {
            let _ = display_power::wake_display();
        }
    }

    pub(crate) fn with_virtual_displays(mut self, manager: Arc<Mutex<VirtualDisplays>>) -> Self {
        self.virtual_displays = Some(manager);
        self
    }

    pub(crate) fn set_guardian(&self, enabled: bool) {
        let mut registry = self.registry.lock().unwrap();
        if registry.guardian_enabled != enabled {
            registry.guardian_enabled = enabled;
            registry.guardian_observation = None;
        }
    }

    pub(crate) fn guardian_enabled(&self) -> bool {
        self.registry.lock().unwrap().guardian_enabled
    }

    pub(crate) fn poll_guardian(&self, now: Instant) -> Option<Uuid> {
        let mut registry = self.registry.try_lock().ok()?;
        if !registry.guardian_enabled {
            return None;
        }
        registry.reap();
        let Some(id) = registry.retained_session_id() else {
            registry.guardian_observation = None;
            return None;
        };
        if !registry
            .guardian_observation
            .is_some_and(|(observed, _)| observed == id)
        {
            registry.guardian_observation = Some((id, now));
            return None;
        }
        let (_, observed_at) = registry.guardian_observation?;
        if now.saturating_duration_since(observed_at) < RETAINED_SESSION_GRACE {
            return None;
        }
        registry.last_launch = None;
        registry.guardian_observation = None;
        Some(id)
    }

    fn display_available(&self, id: u32) -> bool {
        display_available(id, self.headless, self.virtual_displays.as_deref())
    }

    pub(crate) fn configured_display(&self) -> Option<u32> {
        self.display
    }

    /// The caller serializes display mutations with session admission.
    pub(crate) fn display_in_use(&self, id: u32) -> bool {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        registry.active.as_ref().is_some_and(|active| {
            active.switching.load(Ordering::Acquire)
                || active.capture_state.lock().unwrap().output.display == id
        })
    }

    pub(crate) fn display_change_in_progress(&self) -> bool {
        let registry = self.registry.lock().unwrap();
        registry
            .active
            .as_ref()
            .is_some_and(|active| active.switching.load(Ordering::Acquire))
    }

    pub(crate) fn codecs(&self) -> CodecSupport {
        self.codecs
    }

    pub(crate) fn busy(&self) -> bool {
        self.current_application().is_some()
    }

    pub(crate) fn current_application(&self) -> Option<i32> {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        registry.active.as_ref().map(|active| active.application)
    }

    pub(crate) fn resume_application(&self, owner: &[u8]) -> Option<i32> {
        self.registry
            .lock()
            .unwrap()
            .last_launch
            .as_ref()
            .filter(|launch| launch.owner == owner && launch.resumable.load(Ordering::Acquire))
            .map(|launch| launch.application)
    }

    pub(crate) fn overview(&self) -> (Option<SessionInfo>, Option<Uuid>) {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        let session = registry.active.as_ref().map(|active| {
            let capture = active.capture_state.lock().unwrap();
            let output = capture.output;
            SessionInfo {
                id: active.id.to_string(),
                address: active.address.to_string(),
                width: output.width,
                height: output.height,
                fps: output.fps,
                display_id: Some(output.display).filter(|display| *display != 0),
                phase: if capture.streaming {
                    "streaming"
                } else {
                    "starting"
                },
            }
        });
        (session, registry.retained_session_id())
    }

    pub(crate) fn release_retained(&self, id: Uuid) -> bool {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        if registry.retained_session_id() != Some(id) {
            return false;
        }
        registry.last_launch = None;
        true
    }

    pub(crate) fn with_prepared_session<T>(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
        operation: impl FnOnce(u32, &Arc<AtomicBool>) -> T,
    ) -> Option<T> {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        let active = registry
            .active
            .as_ref()
            .filter(|active| active.owner == owner)?;
        active
            .preparation
            .filter(|prepared| prepared.request == request && prepared.channel == channel)?;
        // Serialize against session teardown and discard a result if the
        // control channel signals a disconnect while the operation runs.
        let capture = active.capture_state.lock().unwrap();
        if !capture.streaming || active.stop.load(Ordering::Acquire) {
            return None;
        }
        let result = operation(capture.output.display, &active.stop);
        (!active.stop.load(Ordering::Acquire)).then_some(result)
    }

    pub(crate) fn prepared_session_token(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
    ) -> Option<Arc<AtomicBool>> {
        self.with_prepared_session(owner, channel, request, |_, stop| stop.clone())
    }

    pub(crate) fn display_session(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
        target: Option<u32>,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        self.prepared_capture_update(owner, channel, request, target.map(CaptureChange::Display))
    }

    pub(crate) fn stream_mode(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
        target: SessionDisplay,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        self.prepared_capture_update(
            owner,
            channel,
            request,
            Some(CaptureChange::StreamMode(target)),
        )
    }

    pub(crate) fn desktop_mode(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
        change: DesktopChange,
        width: u32,
        height: u32,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        self.prepared_capture_update(
            owner,
            channel,
            request,
            Some(CaptureChange::DesktopMode {
                change,
                width,
                height,
            }),
        )
    }

    fn prepared_capture_update(
        &self,
        owner: &[u8],
        channel: Channel,
        request: Uuid,
        change: Option<CaptureChange>,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        let active = registry
            .active
            .as_ref()
            .filter(|active| active.owner == owner)?;
        active
            .preparation
            .filter(|prepared| prepared.request == request && prepared.channel == channel)?;
        active.capture_update(change, |id| self.display_available(id))
    }

    pub(crate) fn switch_local_display(
        &self,
        id: Uuid,
        target: u32,
    ) -> Option<Result<DisplayUpdate, DisplaySwitchError>> {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        registry
            .active
            .as_ref()
            .filter(|active| active.id == id)?
            .capture_update(Some(CaptureChange::Display(target)), |id| {
                self.display_available(id)
            })
    }

    pub(crate) fn disconnect(&self, id: Uuid) -> bool {
        let active = {
            let mut registry = self.registry.lock().unwrap();
            registry.reap();
            if !registry
                .active
                .as_ref()
                .is_some_and(|active| active.id == id)
            {
                return false;
            }
            registry.last_launch = None;
            registry.active.take().unwrap()
        };
        active.stop();
        true
    }

    pub(crate) fn launch(
        &self,
        owner: &[u8],
        local: HostAddress,
        remote: HostAddress,
        query: Query,
        application: LaunchApplication,
        preparation: Option<Preparation>,
    ) -> Result<u16> {
        let display = preparation
            .map(|lease| lease.display)
            .or(self.display)
            .unwrap_or_else(Input::main_display);
        ensure!(
            self.display_available(display),
            "Selected display is unavailable"
        );
        let mode = Mode::parse(query.get("mode").context("missing video mode")?)?;
        let hdr = match query.get("hdrmode").map(String::as_str) {
            None => None,
            Some("0") => Some(false),
            Some("1") if self.codecs.hevc >= 3 => Some(true),
            Some(_) => bail!("unsupported requested dynamic range"),
        };
        let key = Zeroizing::new(parse_key(&query)?);
        let key_id: i64 = query
            .get("rikeyid")
            .context("missing session key ID")?
            .parse()?;
        ensure!(
            (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&key_id),
            "invalid key ID"
        );
        let key_id = key_id as u32;
        ensure!(
            query
                .get("corever")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0)
                >= 1,
            "encrypted RTSP required"
        );
        let fingerprint: [u8; 32] = Sha256::digest(&key[..]).into();
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        ensure!(
            !registry.stopping && registry.active.is_none(),
            "Host is already streaming"
        );
        let (application_id, application) = match application {
            LaunchApplication::Open(application) => (application.id, Some(application)),
            LaunchApplication::Resume(id) => {
                ensure!(
                    registry.last_launch.as_ref().is_some_and(|launch| {
                        launch.owner == owner
                            && launch.application == id
                            && launch.resumable.load(Ordering::Acquire)
                    }),
                    "no session to resume"
                );
                (id, None)
            }
        };
        ensure!(
            !self.headless || application_id == DESKTOP,
            "The headless fixture only streams Desktop"
        );
        ensure!(
            registry.used_keys.len() < 65_536 && registry.used_keys.insert(fingerprint),
            "session requires a fresh key"
        );
        let stop = Arc::new(AtomicBool::new(false));
        let local_address = |offset| local.with_port(self.base_port + offset);
        let rtsp = network::listen(local_address(21), 16).context("RTSP listener")?;
        rtsp.set_nonblocking(true)?;
        let rtsp_port = rtsp.local_addr()?.port();
        let token = OsRng.next_u32();
        let ping = format!("{:016X}", OsRng.next_u64());
        let cookie: [u8; 16] = ping.as_bytes().try_into()?;
        let client = remote;
        let video = self
            .media
            .subscribe(local_address(9), client, cookie, true)?;
        let video_sock = socket2::SockRef::from(video.socket());
        for size in [2 * 1024 * 1024, 1024 * 1024, 512 * 1024] {
            if video_sock.set_send_buffer_size(size).is_ok() {
                break;
            }
        }
        let audio = self
            .media
            .subscribe(local_address(11), client, cookie, false)?;
        let control = if self.headless {
            Control::start_with_input(
                local_address(10),
                remote,
                token,
                *key,
                stop.clone(),
                Default::default(),
                || {
                    let mut observed = false;
                    let mut primary_click = false;
                    Ok(move |_: u32, packet: &[u8]| {
                        use crate::input::{decode_packet, InputReport};
                        let report = decode_packet(packet);
                        if !primary_click && matches!(report, Some(InputReport::Button { index: 0, pressed: true })) {
                            println!("PIULINK_TEST_HEADLESS_PRIMARY_CLICK");
                            primary_click = true;
                        }
                        if !observed
                            && matches!(
                                report,
                                Some(InputReport::Relative { delta: [3, -2] })
                            )
                        {
                            println!("PIULINK_TEST_HEADLESS_INPUT_RECEIVED");
                            observed = true;
                        }
                        Ok(true)
                    })
                },
            )?
        } else {
            Control::start(
                local_address(10),
                remote,
                token,
                *key,
                Some(display),
                [mode.width, mode.height],
                stop.clone(),
            )?
        };
        let id = Uuid::new_v4();
        let resumable = Arc::new(AtomicBool::new(
            application.is_none() || application_id == DESKTOP,
        ));
        let capture_state = CaptureState::new(mode.session_display(display));
        let (switches, switch_requests) = mpsc::sync_channel(1);
        let session = Session {
            rtsp,
            audio: Some(audio),
            video,
            control,
            application,
            resumable: resumable.clone(),
            codecs: self.codecs,
            hdr,
            audio_channels: audio::supported_channels(&self.capture, self.headless),
            capture_state: capture_state.clone(),
            switch_requests,
            key,
            key_id,
            remote,
            token,
            ping,
            id: id.simple().to_string(),
            stop: stop.clone(),
            capture: self.capture.clone(),
            headless: self.headless,
        };
        let virtual_displays = self.virtual_displays.clone();
        let worker = thread::Builder::new()
            .name("piulink-session".into())
            .spawn(move || {
                let _virtual_scope = VirtualDisplayScope {
                    manager: virtual_displays.as_deref(),
                    session: session.stop.clone(),
                };
                if let Err(error) = session.run(virtual_displays.as_deref()) {
                    eprintln!("Streaming ended: {error:#}");
                }
            })?;
        registry.last_launch = Some(RetainedLaunch {
            id,
            owner: owner.to_vec(),
            application: application_id,
            resumable,
        });
        registry.active = Some(Active {
            id,
            owner: owner.to_vec(),
            address: remote.ip(),
            application: application_id,
            preparation,
            capture_state,
            switches,
            switching: Arc::new(AtomicBool::new(false)),
            stop,
            worker,
        });
        Ok(rtsp_port)
    }

    pub(crate) fn cancel(&self, owner: &[u8]) -> bool {
        let mut registry = self.registry.lock().unwrap();
        registry.reap();
        if let Some(active) = &registry.active {
            if active.owner != owner {
                return false;
            }
            active.stop.store(true, Ordering::Release);
        } else if registry
            .last_launch
            .as_ref()
            .is_some_and(|previous| previous.owner != owner)
        {
            return false;
        }
        registry.last_launch = None;
        true
    }

    pub(crate) fn stop_clients(&self, revoked: impl Fn(&[u8]) -> bool) {
        let active = {
            let mut registry = self.registry.lock().unwrap();
            if registry
                .last_launch
                .as_ref()
                .is_some_and(|launch| revoked(&launch.owner))
            {
                registry.last_launch = None;
            }
            if registry
                .active
                .as_ref()
                .is_some_and(|session| revoked(&session.owner))
            {
                registry.active.take()
            } else {
                None
            }
        };
        if let Some(active) = active {
            active.stop();
        }
    }

    pub(crate) fn shutdown(&self) {
        let active = {
            let mut registry = self.registry.lock().unwrap();
            registry.stopping = true;
            registry.active.take()
        };
        if let Some(active) = active {
            active.stop();
        }
    }
}

fn display_active(display: u32, headless: bool) -> bool {
    if headless {
        display == HEADLESS_DISPLAY
    } else {
        Input::display_active(display)
    }
}

fn display_available(
    display: u32,
    headless: bool,
    manager: Option<&Mutex<VirtualDisplays>>,
) -> bool {
    display_active(display, headless)
        || (headless && manager.is_some_and(|manager| manager.lock().unwrap().contains(display)))
}

struct VirtualDisplayScope<'a> {
    manager: Option<&'a Mutex<VirtualDisplays>>,
    session: Arc<AtomicBool>,
}

impl Drop for VirtualDisplayScope<'_> {
    fn drop(&mut self) {
        self.session.store(true, Ordering::Release);
        if let Some(manager) = self.manager {
            manager.lock().unwrap().clear_session(&self.session);
        }
    }
}

fn parse_key(args: &Query) -> Result<[u8; 16]> {
    let mut key = [0; 16];
    hex::decode_to_slice(args.get("rikey").context("missing session key")?, &mut key)?;
    Ok(key)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mode {
    width: u32,
    height: u32,
    fps: u32,
}

impl From<SessionDisplay> for Mode {
    fn from(output: SessionDisplay) -> Self {
        Self {
            width: output.width,
            height: output.height,
            fps: output.fps,
        }
    }
}

impl Mode {
    fn session_display(&self, display: u32) -> SessionDisplay {
        SessionDisplay {
            display,
            width: self.width,
            height: self.height,
            fps: self.fps,
        }
    }

    fn parse(value: &str) -> Result<Self> {
        let [width, height, fps]: [&str; 3] = value
            .split('x')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| anyhow!("invalid video mode"))?;
        let mode = Self {
            width: width.parse()?,
            height: height.parse()?,
            fps: fps.parse()?,
        };
        ensure!(mode.supported(), "unsupported video mode");
        Ok(mode)
    }

    fn supported(self) -> bool {
        (64..=3840).contains(&self.width)
            && self.width % 2 == 0
            && (64..=2160).contains(&self.height)
            && self.height % 2 == 0
            && (1..=240).contains(&self.fps)
    }

    fn negotiate(self, body: &str, codecs: CodecSupport) -> Result<Offer, u16> {
        let offer = announce::parse(body.as_bytes()).ok_or(400u16)?;
        let encryption = offer.encryption | if offer.nv_flags & 0x20 != 0 { 4 } else { 0 };
        if encryption & 7 != 7 {
            return Err(403);
        }
        if !self.supported() {
            return Err(461);
        }
        let codec = match (offer.codec, offer.hdr, offer.chroma) {
            (0, 0, 0) => Codec::Avc,
            (1, 0, 0) if codecs.hevc >= 2 => Codec::Hevc,
            (2, 0, 0) if codecs.av1 >= 2 && self.fps <= 120 => Codec::Av1,
            (1, 1, 0) if codecs.hevc >= 3 => Codec::HevcMain10,
            (1, 0, 1) if codecs.hevc >= 2 && codecs.yuv444[1] => Codec::Hevc444,
            (1, 1, 1) if codecs.hevc >= 3 && codecs.yuv444_10[1] => Codec::Hevc444Main10,
            _ => return Err(461),
        };
        let audio = AudioLayout::negotiate(offer.channels, offer.mask, 8).ok_or(461u16)?;
        if offer.width != i64::from(self.width)
            || offer.height != i64::from(self.height)
            || offer.fps != i64::from(self.fps)
            || !(256..=1472).contains(&offer.packet_size)
            || !(0..=255).contains(&offer.fec_min)
            || offer.control != 13
            || !matches!(offer.packet_duration, 5 | 10 | 20)
            || (audio != AudioLayout::Stereo && offer.quality != 0)
        {
            return Err(461);
        }
        let video_kbps = if offer.configured == 0 {
            offer.bitrate
        } else {
            // The macOS Host always streams the standard audio quality.
            i64::from(announce::pl_announced_bitrate(
                offer.configured,
                VIDEO_FEC_PERCENTAGE as i32,
                false,
                audio.channels() as i32,
            ))
        };
        if video_kbps < MIN_VIDEO_KBPS {
            return Err(461);
        }
        Ok(Offer {
            codec,
            bitrate_kbps: video_kbps.min(MAX_VIDEO_KBPS) as u32,
            packet_size: offer.packet_size as usize,
            min_fec: offer.fec_min as u32,
            audio_ms: offer.packet_duration as u32,
            audio,
        })
    }
}

#[derive(Clone, Copy)]
struct Offer {
    codec: Codec,
    bitrate_kbps: u32,
    packet_size: usize,
    min_fec: u32,
    audio_ms: u32,
    audio: AudioLayout,
}

struct Session {
    rtsp: TcpListener,
    audio: Option<Endpoint>,
    video: Endpoint,
    control: Control,
    application: Option<Application>,
    resumable: Arc<AtomicBool>,
    codecs: CodecSupport,
    hdr: Option<bool>,
    audio_channels: usize,
    capture_state: Arc<Mutex<CaptureState>>,
    switch_requests: mpsc::Receiver<SwitchRequest>,
    key: Zeroizing<[u8; 16]>,
    key_id: u32,
    remote: HostAddress,
    token: u32,
    ping: String,
    id: String,
    stop: Arc<AtomicBool>,
    capture: PathBuf,
    headless: bool,
}

impl Session {
    fn run(self, virtual_displays: Option<&Mutex<VirtualDisplays>>) -> Result<()> {
        let headless = self.headless;
        if !headless {
            let _ = display_power::wake_display();
        }
        self.run_with_display_probe(
            |id| display_available(id, headless, virtual_displays),
            |id| {
                !headless
                    && !virtual_displays.is_some_and(|manager| manager.lock().unwrap().contains(id))
                    && display_power::display_can_stay_awake(id)
            },
            display_power::PowerAssertion::acquire,
        )
    }

    fn run_with_display_probe<T>(
        mut self,
        display_active: impl Fn(u32) -> bool,
        display_power_eligible: impl Fn(u32) -> bool,
        acquire_display_power: impl Fn() -> Option<T>,
    ) -> Result<()> {
        let Some(offer) = self.negotiate()? else {
            return Ok(());
        };
        if let Some(application) = &self.application {
            application.open(&self.stop)?;
            self.resumable.store(true, Ordering::Release);
        }
        let input = if self.headless {
            AudioInput::HeadlessTone
        } else {
            AudioInput::SystemCapture(self.capture.with_file_name("PiuLinkAudioCapture"))
        };
        let _audio = match Audio::start(
            input,
            self.audio.take().expect("audio endpoint"),
            *self.key,
            self.key_id,
            offer.audio_ms,
            offer.audio,
            self.stop.clone(),
        ) {
            Ok(audio) => Some(audio),
            Err(error) => {
                eprintln!("System audio unavailable: {error}");
                None
            }
        };
        self.stream(
            offer,
            &display_active,
            &display_power_eligible,
            &acquire_display_power,
        )
    }

    fn negotiate(&self) -> Result<Option<Offer>> {
        let deadline = Instant::now() + NEGOTIATION_TIMEOUT;
        let mode = Mode::from(self.capture_state.lock().unwrap().output);
        let mut described = false;
        let mut setup = 0;
        let mut offer = None;
        let mut incoming = 0;
        let mut outgoing = 0;
        while Instant::now() < deadline && !self.stop.load(Ordering::Acquire) {
            let (mut socket, peer) = match self.rtsp.accept() {
                Ok(result) => result,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if HostAddress::from(peer) != self.remote {
                continue;
            }
            socket.set_nonblocking(false)?;
            socket.set_write_timeout(Some(REQUEST_TIMEOUT))?;
            let until = (Instant::now() + REQUEST_TIMEOUT).min(deadline);
            let (sequence, message) = match read_request(&mut socket, &self.key, until, &self.stop)
            {
                Ok(record) => record,
                Err(_) => continue,
            };
            if sequence <= incoming {
                continue;
            }
            incoming = sequence;
            let request = match Request::parse(&message, &self.id) {
                Ok(request) => request,
                Err(_) => {
                    send_record(
                        &mut socket,
                        &self.key,
                        &mut outgoing,
                        "RTSP/1.0 400 BAD REQUEST\r\n\r\n",
                    )?;
                    continue;
                }
            };
            let mut extra = String::new();
            let mut payload = String::new();
            let mut play = false;
            let code = match request.method {
                "OPTIONS" => 200,
                "DESCRIBE" => {
                    described = true;
                    payload.push_str("a=x-ss-general.featureFlags:0\na=x-ss-general.encryptionSupported:7\na=x-ss-general.encryptionRequested:7\n");
                    self.codecs.describe(&mut payload);
                    AudioLayout::describe(self.audio_channels, &mut payload);
                    200
                }
                "SETUP" if described => {
                    let channel = match SetupChannel::from_target(request.target.as_bytes()) {
                        Some(SetupChannel::Audio) => Some((
                            1,
                            self.audio
                                .as_ref()
                                .expect("audio endpoint")
                                .socket()
                                .local_addr()?
                                .port(),
                            format!("X-SS-Ping-Payload: {}", self.ping),
                        )),
                        Some(SetupChannel::Video) => Some((
                            2,
                            self.video.socket().local_addr()?.port(),
                            format!("X-SS-Ping-Payload: {}", self.ping),
                        )),
                        Some(SetupChannel::Control) => Some((
                            4,
                            self.control.local_addr().port(),
                            format!("X-SS-Connect-Data: {}", self.token),
                        )),
                        None => None,
                    };
                    if let Some((bit, port, header)) = channel {
                        setup |= bit;
                        extra = format!("Session: {};timeout = 90\r\nTransport: server_port={port}\r\n{header}\r\n", self.id);
                        200
                    } else {
                        404
                    }
                }
                "ANNOUNCE" if setup == 7 => {
                    match mode.negotiate(request.body, self.codecs).and_then(|mode| {
                        if mode.audio.channels() > self.audio_channels
                            || self
                                .hdr
                                .is_some_and(|requested| requested != mode.codec.is_hdr())
                        {
                            Err(461)
                        } else {
                            Ok(mode)
                        }
                    }) {
                        Ok(mode) => {
                            offer = Some(mode);
                            200
                        }
                        Err(status) => {
                            offer = None;
                            status
                        }
                    }
                }
                "PLAY" if offer.is_some() => {
                    play = true;
                    200
                }
                "SETUP" | "ANNOUNCE" | "PLAY" => 455,
                _ => 404,
            };
            let reason = match code {
                200 => "OK",
                400 => "BAD REQUEST",
                403 => "Forbidden",
                404 => "NOT FOUND",
                _ => "Unsupported stream configuration",
            };
            let response = format!("RTSP/1.0 {code} {reason}\r\nCSeq: {}\r\n{extra}Content-Length: {}\r\n\r\n{payload}", request.cseq, payload.len());
            if send_record(&mut socket, &self.key, &mut outgoing, &response).is_err() {
                continue;
            }
            if play {
                self.control
                    .activate(offer.is_some_and(|mode| mode.codec.is_hdr()));
                return Ok(offer);
            }
        }
        Ok(None)
    }

    fn stream<T>(
        &self,
        offer: Offer,
        display_active: &impl Fn(u32) -> bool,
        display_power_eligible: &impl Fn(u32) -> bool,
        acquire_display_power: &impl Fn() -> Option<T>,
    ) -> Result<()> {
        struct StreamingScope<'a>(&'a Mutex<CaptureState>);
        impl Drop for StreamingScope<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().streaming = false;
            }
        }
        let deadline = Instant::now() + NEGOTIATION_TIMEOUT;
        let target = loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "client did not open the video channel"
            );
            if let Some(target) = self.video.wait(Duration::from_millis(30))? {
                break target;
            }
        };
        if offer.codec.is_hdr() {
            while !self.control.connected() {
                if self.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                ensure!(
                    Instant::now() < deadline,
                    "HDR control peer did not authenticate"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        let initial = self.capture_state.lock().unwrap().output;
        let mut current_display = initial.display;
        let mut display_power = display_power::IdleDisplay::new();
        let mut capture = CaptureWorker::start_with_cursor(
            &self.capture,
            Mode::from(initial),
            offer.codec,
            offer.bitrate_kbps,
            initial.display,
            !self.headless,
            !self.control.cursor_hidden(),
        )?;
        let mut packetizer = Packetizer::with_codec(
            &self.key,
            offer.packet_size,
            VIDEO_FEC_PERCENTAGE,
            offer.min_fec,
            offer.codec,
        )?;
        crate::promote_realtime_thread();
        let _ = socket2::SockRef::from(self.video.socket()).set_send_buffer_size(2 * 1024 * 1024);
        let _streaming_scope = StreamingScope(&self.capture_state);
        let epoch = Instant::now();
        let mut first_frame = true;
        let mut candidate = None;
        let mut desktop_modes = display_modes::Leases::default();
        let mut incumbent_lost = false;
        while !self.stop.load(Ordering::Acquire) {
            if candidate.is_none() {
                if let Ok(request) = self.switch_requests.try_recv() {
                    candidate = self.stage_capture(
                        request,
                        offer,
                        display_active,
                        &mut desktop_modes,
                    );
                }
            }
            if let Some(result) = candidate
                .as_ref()
                .and_then(|candidate| candidate.poll(offer.codec))
            {
                let staged = candidate.take().unwrap();
                let mut result = result.and_then(|frame| {
                    self.publish_capture(
                        &staged.request,
                        &frame,
                        &mut packetizer,
                        epoch,
                        target,
                        display_active,
                    )
                });
                if result.is_ok() {
                    current_display = staged.request.target.display;
                } else {
                    if let Some(change) = staged.request.desktop {
                        if let Err(failure) = Self::restore_desktop_mode(&mut desktop_modes, change)
                        {
                            result = Err(failure);
                        }
                    }
                    // The incumbent stays live. Request a new keyframe if the
                    // candidate used packet counters before losing its socket write.
                    if incumbent_lost && !self.stop.load(Ordering::Acquire) {
                        let current = self.capture_state.lock().unwrap().output;
                        capture = CaptureWorker::start_with_cursor(
                            &self.capture,
                            Mode::from(current),
                            offer.codec,
                            offer.bitrate_kbps,
                            current.display,
                            false,
                            !self.control.cursor_hidden(),
                        )?;
                    } else if !incumbent_lost {
                        capture.request_keyframe();
                    }
                }
                staged.finish(&mut capture, result);
                incumbent_lost = false;
            }
            let active_display = (!self.headless && !first_frame && self.control.connected())
                .then_some(current_display);
            display_power.update(
                active_display,
                display_power_eligible,
                acquire_display_power,
            );
            if self.control.take_keyframe_request() && !first_frame {
                capture.request_keyframe();
            }
            if let Some(hidden) = self.control.take_cursor_change() {
                capture.set_cursor_visible(!hidden);
                if let Some(staged) = candidate.as_mut() {
                    staged.capture.set_cursor_visible(!hidden);
                }
            }
            match capture.frames.recv_timeout(Duration::from_millis(1)) {
                Ok(Ok(frame)) => {
                    if first_frame
                        && offer.codec == Codec::Av1
                        && !decoder_start(offer.codec, &frame)
                    {
                        ensure!(
                            epoch.elapsed() < CAPTURE_TIMEOUT,
                            "AV1 capture did not return an independently decodable frame"
                        );
                        continue;
                    }
                    let timestamp = (epoch.elapsed().as_nanos() * 90_000 / 1_000_000_000) as u32;
                    let packets = packetizer.packetize(&frame, timestamp)?;
                    let sent = send_video(&packets, &self.stop, false, |packet| {
                        self.video.socket().send_to(packet, target)
                    })?;
                    if first_frame && sent {
                        self.capture_state.lock().unwrap().streaming = true;
                        println!("Streaming to {target}");
                        if !self.control.connected() {
                            eprintln!("Waiting for authenticated control.");
                        }
                        first_frame = false;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    ensure!(
                        !first_frame || epoch.elapsed() < CAPTURE_TIMEOUT,
                        "screen capture did not return a frame"
                    );
                }
                Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected)
                    if candidate
                        .as_ref()
                        .is_some_and(|next| next.request.desktop.is_some()) =>
                {
                    // Reconfiguring a display can end its old ScreenCaptureKit source.
                    incumbent_lost = true;
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(Err(error)) => return Err(error.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("screen capture stopped"),
            }
        }
        Ok(())
    }

    fn stage_capture(
        &self,
        request: SwitchRequest,
        offer: Offer,
        display_active: &impl Fn(u32) -> bool,
        desktop_modes: &mut display_modes::Leases,
    ) -> Option<CaptureSwitch> {
        if offer.codec == Codec::Av1 && request.target.fps > 120 {
            request.finish(Err(DisplaySwitchError::OutputUnavailable));
            return None;
        }
        if self.stop.load(Ordering::Acquire) || Instant::now() >= request.deadline {
            request.finish(Err(DisplaySwitchError::OutputUnavailable));
            return None;
        }
        if !display_active(request.target.display) {
            request.finish(Err(DisplaySwitchError::OutputsChanged));
            return None;
        }
        if let Some(change) = request.desktop {
            let deadline = request.deadline.min(Instant::now() + DESKTOP_MODE_TIMEOUT);
            let changed = desktop_modes
                .apply(&self.capture, change, deadline, &self.stop)
                .map_err(DisplaySwitchError::DesktopMode);
            if let Err(error) = changed {
                request.finish(Err(error));
                return None;
            }
        }
        match CaptureSwitch::start(
            &self.capture,
            offer.codec,
            offer.bitrate_kbps,
            !self.control.cursor_hidden(),
            request,
        ) {
            Ok(staged) => Some(staged),
            Err((request, error)) => {
                eprintln!("Display switch capture failed: {error}");
                let failure = request
                    .desktop
                    .and_then(|change| Self::restore_desktop_mode(desktop_modes, change).err())
                    .unwrap_or(DisplaySwitchError::OutputUnavailable);
                request.finish(Err(failure));
                None
            }
        }
    }

    fn restore_desktop_mode(
        desktop_modes: &mut display_modes::Leases,
        change: DesktopChange,
    ) -> Result<(), DisplaySwitchError> {
        desktop_modes
            .restore(change, Instant::now() + DESKTOP_MODE_TIMEOUT)
            .map_err(DisplaySwitchError::DesktopMode)
    }

    fn publish_capture(
        &self,
        request: &SwitchRequest,
        frame: &[u8],
        packetizer: &mut Packetizer,
        epoch: Instant,
        target: SocketAddr,
        display_active: &impl Fn(u32) -> bool,
    ) -> Result<(), DisplaySwitchError> {
        let display = request.target.display;
        let can_commit = || {
            if self.stop.load(Ordering::Acquire) || Instant::now() >= request.deadline {
                return Err(DisplaySwitchError::OutputUnavailable);
            }
            if !display_active(display) {
                return Err(DisplaySwitchError::OutputsChanged);
            }
            Ok(())
        };
        can_commit()?;
        let timestamp = (epoch.elapsed().as_nanos() * 90_000 / 1_000_000_000) as u32;
        let packets = packetizer
            .packetize(frame, timestamp)
            .map_err(|_| DisplaySwitchError::OutputUnavailable)?;
        let mut state = self.capture_state.lock().unwrap();
        let video = [request.target.width, request.target.height];
        let published = self.control.publish_capture(display, video, || {
            can_commit()?;
            let sent = send_video(&packets, &self.stop, true, |packet| {
                if Instant::now() >= request.deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                self.video.socket().send_to(packet, target)
            })
            .map_err(|_| DisplaySwitchError::OutputUnavailable)?;
            if sent {
                can_commit()?;
                state.output = request.target;
            }
            Ok(sent)
        })?;
        published
            .then_some(())
            .ok_or(DisplaySwitchError::OutputUnavailable)
    }
}

fn send_video(
    packets: &[Vec<u8>],
    stop: &AtomicBool,
    require_complete: bool,
    mut send: impl FnMut(&[u8]) -> io::Result<usize>,
) -> io::Result<bool> {
    const BATCH_SIZE: usize = 24;
    const WOULD_BLOCK_RETRIES: usize = 32;
    let mut sent = false;
    for (batch_idx, batch) in packets.chunks(BATCH_SIZE).enumerate() {
        if stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        if batch_idx > 0 {
            thread::sleep(Duration::from_micros(100));
        }
        for packet in batch {
            let mut attempts = 0;
            loop {
                match send(packet) {
                    Ok(bytes) if bytes == packet.len() => {
                        sent = true;
                        break;
                    }
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "partial video datagram",
                        ))
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if require_complete {
                            return Ok(false);
                        }
                        attempts += 1;
                        if attempts >= WOULD_BLOCK_RETRIES || stop.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_micros(150));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(sent)
}

struct Request<'a> {
    method: &'a str,
    target: &'a str,
    body: &'a str,
    cseq: u32,
}

impl<'a> Request<'a> {
    fn parse(message: &'a str, session: &str) -> Result<Self> {
        let (header, body) = message
            .split_once("\r\n\r\n")
            .context("missing RTSP header")?;
        let (line, fields) = header.split_once("\r\n").context("missing RTSP fields")?;
        let mut request = line.split_ascii_whitespace();
        let method = request.next().context("missing RTSP method")?;
        let target = request.next().context("missing RTSP target")?;
        ensure!(
            request.next() == Some("RTSP/1.0") && request.next().is_none(),
            "invalid RTSP version"
        );
        let field = |name: &str| {
            fields
                .split("\r\n")
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.trim())
        };
        ensure!(
            field("Content-Length").unwrap_or("0").parse::<usize>()? == body.len(),
            "invalid SDP length"
        );
        if let Some(id) = field("Session") {
            ensure!(id == session, "wrong RTSP session");
        }
        Ok(Self {
            method,
            target,
            body,
            cseq: field("CSeq").context("missing CSeq")?.parse()?,
        })
    }
}

fn read_request(
    socket: &mut TcpStream,
    key: &[u8; 16],
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<(u32, String)> {
    let mut header = [0; rtsp_record::HEADER];
    read_before(socket, &mut header, deadline, stop)?;
    rtsp_request::decode(header, key, |body| {
        read_before(socket, body, deadline, stop)
    })
}

fn read_before(
    socket: &mut TcpStream,
    mut target: &mut [u8],
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<()> {
    while !target.is_empty() {
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        ensure!(
            !timeout.is_zero() && !stop.load(Ordering::Acquire),
            "RTSP read interrupted"
        );
        socket.set_read_timeout(Some(timeout))?;
        match socket.read(target) {
            Ok(0) => bail!("RTSP peer closed"),
            Ok(size) => target = &mut target[size..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                ()
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn send_record(
    socket: &mut TcpStream,
    key: &[u8; 16],
    seq: &mut u32,
    response: &str,
) -> Result<()> {
    *seq = seq.checked_add(1).context("RTSP sequence exhausted")?;
    let mut record = vec![0; rtsp_record::HEADER];
    record.extend_from_slice(response.as_bytes());
    ensure!(
        rtsp_record::seal(key, true, *seq, &mut record),
        "cannot seal RTSP reply"
    );
    socket.write_all(&record)?;
    Ok(())
}

struct CaptureSwitch {
    request: SwitchRequest,
    capture: CaptureWorker,
}

impl CaptureSwitch {
    fn start(
        path: &Path,
        codec: Codec,
        bitrate_kbps: u32,
        shows_cursor: bool,
        request: SwitchRequest,
    ) -> Result<Self, (SwitchRequest, anyhow::Error)> {
        let output = request.target;
        let capture = CaptureWorker::start_with_cursor(
            path,
            Mode::from(output),
            codec,
            bitrate_kbps,
            output.display,
            false,
            shows_cursor,
        );
        match capture {
            Ok(capture) => Ok(Self { request, capture }),
            Err(error) => Err((request, error)),
        }
    }

    fn poll(&self, codec: Codec) -> Option<Result<Vec<u8>, DisplaySwitchError>> {
        if Instant::now() >= self.request.deadline {
            return Some(Err(DisplaySwitchError::OutputUnavailable));
        }
        match self.capture.frames.try_recv() {
            Ok(Ok(frame)) if decoder_start(codec, &frame) => Some(Ok(frame)),
            Ok(Ok(_)) | Err(mpsc::TryRecvError::Empty) => None,
            Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(DisplaySwitchError::OutputUnavailable))
            }
        }
    }

    fn finish(self, incumbent: &mut CaptureWorker, result: Result<(), DisplaySwitchError>) {
        let Self { request, capture } = self;
        let target = request.target;
        if result.is_ok() {
            *incumbent = capture;
        }
        request.finish(result.map(|()| target));
    }
}

fn decoder_start(codec: Codec, frame: &[u8]) -> bool {
    if codec != Codec::Av1 && !frame.starts_with(&[0, 0, 1]) && !frame.starts_with(&[0, 0, 0, 1]) {
        return false;
    }
    // Keep the same decoder start contract used by the packetizer and by the
    // ScreenCaptureKit helper. An isolated parameter set is not a ready source.
    let mut kinds = frame.windows(3).enumerate().filter_map(|(offset, prefix)| {
        (prefix == [0, 0, 1])
            .then(|| frame.get(offset + 3))
            .flatten()
            .map(|&header| {
                if codec.is_hevc() {
                    (header >> 1) & 63
                } else {
                    header & 31
                }
            })
    });
    match codec {
        Codec::Av1 => av1_random_access(frame).is_ok_and(|random_access| random_access),
        Codec::Avc => {
            kinds.next() == Some(7) && kinds.next() == Some(8) && kinds.any(|kind| kind == 5)
        }
        Codec::Hevc | Codec::HevcMain10 | Codec::Hevc444 | Codec::Hevc444Main10 => {
            kinds.next() == Some(32)
                && kinds.next() == Some(33)
                && kinds.next() == Some(34)
                && kinds.any(|kind| (16..=21).contains(&kind))
        }
    }
}

struct CaptureWorker {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    frames: mpsc::Receiver<io::Result<Vec<u8>>>,
}

impl CaptureWorker {
    #[cfg(test)]
    fn start(
        executable: &Path,
        mode: Mode,
        codec: Codec,
        bitrate_kbps: u32,
        display: u32,
        request_access: bool,
    ) -> Result<Self> {
        Self::start_with_cursor(
            executable,
            mode,
            codec,
            bitrate_kbps,
            display,
            request_access,
            true,
        )
    }

    fn start_with_cursor(
        executable: &Path,
        mode: Mode,
        codec: Codec,
        bitrate_kbps: u32,
        display: u32,
        request_access: bool,
        shows_cursor: bool,
    ) -> Result<Self> {
        let mut command = Command::new(executable);
        if codec != Codec::Avc {
            command.args(["--codec", codec.capture_arg()]);
        }
        command.arg("--display-id").arg(display.to_string());
        if request_access {
            command.arg("--request-access");
        }
        if !shows_cursor {
            command.arg("--hide-cursor");
        }
        let mut child = command
            .args([
                "--framed",
                "--width",
                &mode.width.to_string(),
                "--height",
                &mode.height.to_string(),
                "--fps",
                &mode.fps.to_string(),
                "--bitrate-kbps",
                &bitrate_kbps.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (send, frames) = mpsc::sync_channel(2);
        let stdin = child.stdin.take();
        let mut worker = Self { child, stdin, frames };
        let mut output = BufReader::with_capacity(
            256 * 1024,
            worker.child.stdout.take().context("missing capture output")?,
        );
        thread::Builder::new()
            .name("piulink-macos-capture-rx".into())
            .spawn(move || {
                crate::promote_realtime_thread();
                loop {
                    match read_access_unit_for_codec(&mut output, codec) {
                        Ok(Some(frame)) => {
                            if send.send(Ok(frame)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = send.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .context("spawning macOS capture reader")?;
        Ok(worker)
    }

    fn set_cursor_visible(&mut self, visible: bool) {
        if let Some(stdin) = &mut self.stdin {
            let cmd: &[u8] = if visible { b"cursor 1\n" } else { b"cursor 0\n" };
            let _ = stdin.write_all(cmd).and_then(|()| stdin.flush());
        }
    }

    fn request_keyframe(&self) {
        // The helper catches SIGUSR1 and requests a random-access picture.
        // The child is not reaped until this worker is dropped.
        let _ = unsafe { libc::kill(self.child.id() as i32, libc::SIGUSR1) };
    }
}

impl Drop for CaptureWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod headless_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn decoder_start_requires_parameter_sets_and_a_random_access_picture() {
        let avc = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3];
        let hevc = [
            0, 0, 0, 1, 0x40, 1, 0, 0, 1, 0x42, 1, 0, 0, 1, 0x44, 1, 0, 0, 1, 0x26, 1,
        ];
        assert!(decoder_start(Codec::Avc, &avc));
        assert!(decoder_start(Codec::Hevc, &hevc));
        assert!(!decoder_start(Codec::Hevc, &hevc[..16]));
        assert!(!decoder_start(Codec::Avc, &avc[..11]));
        assert!(!decoder_start(Codec::Avc, &hevc));
    }

    #[test]
    fn staged_capture_subprocesses_rollback_and_share_one_udp_and_rtp_stream() {
        use aes_gcm::{
            aead::{AeadInPlace, KeyInit},
            Aes128Gcm, Nonce, Tag,
        };
        use std::{fmt::Write as _, fs, net::UdpSocket, os::unix::fs::PermissionsExt};

        fn access_unit(marker: u8) -> Vec<u8> {
            let mut frame = Vec::new();
            for header in [0x67, 0x68, 0x65] {
                frame.extend([0, 0, 0, 1, header, marker]);
            }
            frame.resize(1518, marker);
            frame
        }

        fn print_frame(frame: &[u8]) -> String {
            let mut command = String::from("printf '");
            for byte in (frame.len() as u32).to_be_bytes().iter().chain(frame) {
                write!(command, "\\{byte:03o}").unwrap();
            }
            command.push('\'');
            command
        }

        let fixture = tempfile::tempdir().unwrap();
        let helper = fixture.path().join("capture-fixture");
        let old_frame = access_unit(b'A');
        let new_frame = access_unit(b'B');
        let commands = format!(
            "#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\ncase \"$1\" in\n--display-id) display=\"$2\"; shift;;\n--request-access) prompt=1;;\nesac\nshift\ndone\ncase \"$display\" in\n10) frame=old;;\n20) [ -z \"$prompt\" ] || exit 1; frame=new;;\n*) exit 1;;\nesac\nfor f in 1 2 3; do\ncase \"$frame\" in\nold) {};;\nnew) {};;\nesac\ndone\nexec /bin/sleep 5\n",
            print_frame(&old_frame), print_frame(&new_frame),
        );
        fs::write(&helper, commands).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();

        let mode = Mode::parse("1280x720x30").unwrap();
        let mut incumbent = CaptureWorker::start(&helper, mode, Codec::Avc, 4_500, 10, true).unwrap();
        let old_pid = incumbent.child.id();
        let receive_frame = |worker: &CaptureWorker| {
            worker
                .frames
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap()
        };
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let address = receiver.local_addr().unwrap();
        let stop = AtomicBool::new(false);
        let key = [3; 16];
        let aes = Aes128Gcm::new_from_slice(&key).unwrap();
        let mut packets = Packetizer::new(&key, 1024, 0, 0).unwrap();
        let send_and_check =
            |packetizer: &mut Packetizer, frame: &[u8], timestamp, sequence, index| {
                let shards = packetizer.packetize(frame, timestamp).unwrap();
                assert_eq!(shards.len(), 2);
                assert!(send_video(&shards, &stop, true, |packet| sender
                    .send_to(packet, address))
                .unwrap());
                for i in 0..shards.len() {
                    let mut packet = [0; 2048];
                    let (length, source) = receiver.recv_from(&mut packet).unwrap();
                    assert_eq!(source, sender.local_addr().unwrap());
                    let (header, body) = packet[..length].split_at_mut(32);
                    assert_eq!(
                        u64::from_le_bytes(header[..8].try_into().unwrap()),
                        sequence + i as u64
                    );
                    assert_eq!(
                        u32::from_le_bytes(header[12..16].try_into().unwrap()),
                        index
                    );
                    aes.decrypt_in_place_detached(
                        Nonce::from_slice(&header[..12]),
                        b"",
                        body,
                        Tag::from_slice(&header[16..]),
                    )
                    .unwrap();
                    assert_eq!(
                        u16::from_be_bytes(body[2..4].try_into().unwrap()),
                        (sequence as usize + i) as u16
                    );
                    assert_eq!(
                        u32::from_be_bytes(body[4..8].try_into().unwrap()),
                        timestamp
                    );
                    if i == 0 {
                        assert_eq!(&body[40..58], &frame[..18]);
                    }
                }
            };
        let reserve = || {
            let (reply, response) = mpsc::sync_channel(1);
            let busy = Arc::new(AtomicBool::new(true));
            (
                SwitchRequest {
                    target: mode.session_display(20),
                    desktop: None,
                    deadline: Instant::now() + Duration::from_secs(1),
                    reply,
                    reservation: SwitchReservation(busy.clone()),
                },
                response,
                busy,
            )
        };
        let await_ready = |candidate: &CaptureSwitch| loop {
            if let Some(result) = candidate.poll(Codec::Avc) {
                break result.unwrap();
            }
            thread::sleep(Duration::from_millis(1));
        };

        let first = receive_frame(&incumbent);
        assert_eq!(first, old_frame);
        send_and_check(&mut packets, &first, 9000, 0, 1);

        let (request, reply, busy) = reserve();
        let candidate = CaptureSwitch::start(&helper, Codec::Avc, 4_500, true, request).unwrap();
        let replacement = await_ready(&candidate);
        assert_eq!(replacement, new_frame);
        let shards = packets.packetize(&replacement, 12000).unwrap();
        let mut calls = 0;
        assert!(!send_video(&shards, &stop, true, |packet| {
            calls += 1;
            if calls == 1 {
                Ok(packet.len())
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            }
        })
        .unwrap());
        let mut retry_calls = 0;
        let mut delivered = 0;
        assert!(send_video(&shards, &stop, false, |packet| {
            retry_calls += 1;
            if retry_calls <= 2 {
                Err(io::ErrorKind::WouldBlock.into())
            } else {
                delivered += 1;
                Ok(packet.len())
            }
        })
        .unwrap());
        assert_eq!(delivered, shards.len());
        candidate.finish(&mut incumbent, Err(DisplaySwitchError::OutputUnavailable));
        assert_eq!(
            reply.recv().unwrap(),
            Err(DisplaySwitchError::OutputUnavailable)
        );
        assert!(!busy.load(Ordering::Acquire));
        assert_eq!(incumbent.child.id(), old_pid);
        let retained = receive_frame(&incumbent);
        assert_eq!(retained, old_frame);
        send_and_check(&mut packets, &retained, 15000, 4, 3);

        let (request, reply, busy) = reserve();
        let candidate = CaptureSwitch::start(&helper, Codec::Avc, 4_500, true, request).unwrap();
        let replacement = await_ready(&candidate);
        send_and_check(&mut packets, &replacement, 18000, 6, 4);
        candidate.finish(&mut incumbent, Ok(()));
        assert_eq!(reply.recv().unwrap(), Ok(mode.session_display(20)));
        assert!(!busy.load(Ordering::Acquire));
        assert_ne!(incumbent.child.id(), old_pid);
        let next = receive_frame(&incumbent);
        assert_eq!(next, new_frame);
        send_and_check(&mut packets, &next, 21000, 8, 5);
    }

    #[test]
    fn inactive_selected_display_rejects_launch_before_opening_session() {
        let sessions = Sessions::new(
            PathBuf::new(),
            47989,
            CodecSupport::AVC_ONLY,
            Some(u32::MAX),
        );
        let local = "127.0.0.1:47989".parse::<SocketAddr>().unwrap();
        let result = sessions.launch(
            b"paired",
            local.into(),
            local.into(),
            Query::new(),
            LaunchApplication::Open(Application::desktop()),
            None,
        );
        assert_eq!(
            result.unwrap_err().to_string(),
            "Selected display is unavailable"
        );
        assert!(!sessions.busy());
    }

    #[test]
    fn negotiation_accepts_only_probed_codecs_and_dynamic_range() {
        let mode = Mode::parse("1280x720x30").unwrap();
        let offer = concat!(
            "a=x-nv-audio.surround.numChannels:2\n",
            "a=x-nv-audio.surround.channelMask:3\n",
            "a=x-nv-audio.surround.AudioQuality:0\n",
            "a=x-nv-general.useReliableUdp:13\n",
            "a=x-nv-video[0].packetSize:1024\n",
            "a=x-ss-general.encryptionEnabled:7\n",
            "a=x-nv-video[0].clientViewportWd:1280\n",
            "a=x-nv-video[0].clientViewportHt:720\n",
            "a=x-nv-video[0].maxFPS:30\n",
            "a=x-nv-vqos[0].bw.maximumBitrateKbps:10000\n",
            "a=x-nv-video[0].videoEncoderSlicesPerFrame:1\n",
            "a=x-nv-video[0].maxNumReferenceFrames:1\n",
        );
        let hevc_offer = format!("{offer}a=x-nv-vqos[0].bitStreamFormat:1\n");
        let hevc = CodecSupport {
            hevc: 2,
            ..CodecSupport::AVC_ONLY
        };
        let avc = mode.negotiate(offer, hevc).unwrap();
        assert_eq!(avc.codec, Codec::Avc);
        assert_eq!(avc.bitrate_kbps, 10_000);
        let configured = format!("{offer}a=x-ml-video.configuredBitrateKbps:20000\n");
        assert_eq!(mode.negotiate(&configured, hevc).unwrap().bitrate_kbps, 15_308);
        let excessive = format!("{offer}a=x-ml-video.configuredBitrateKbps:200000\n");
        assert_eq!(mode.negotiate(&excessive, hevc).unwrap().bitrate_kbps, 70_000);
        let too_low = offer.replace("maximumBitrateKbps:10000", "maximumBitrateKbps:99");
        assert_eq!(mode.negotiate(&too_low, hevc).err(), Some(461));
        assert_eq!(
            mode.negotiate(&hevc_offer, CodecSupport::AVC_ONLY).err(),
            Some(461)
        );
        assert_eq!(
            mode.negotiate(&hevc_offer, hevc).unwrap().codec,
            Codec::Hevc
        );
        let hdr_offer = format!("{hevc_offer}a=x-nv-video[0].dynamicRangeMode:1\n");
        assert_eq!(mode.negotiate(&hdr_offer, hevc).err(), Some(461));
        let main10 = CodecSupport { hevc: 3, ..hevc };
        assert_eq!(
            mode.negotiate(&hdr_offer, main10).unwrap().codec,
            Codec::HevcMain10
        );
        assert_eq!(
            mode.negotiate(&hevc_offer, main10).unwrap().codec,
            Codec::Hevc
        );
        let avc_hdr = format!("{offer}a=x-nv-video[0].dynamicRangeMode:1\n");
        assert_eq!(mode.negotiate(&avc_hdr, main10).err(), Some(461));
        let chroma = "a=x-ss-video[0].chromaSamplingType:1\n";
        let sdr_full = format!("{hevc_offer}{chroma}");
        let hdr_full = format!("{hdr_offer}{chroma}");
        let sdr_full_support = CodecSupport {
            yuv444: [false, true, false],
            ..main10
        };
        assert_eq!(mode.negotiate(&sdr_full, main10).err(), Some(461));
        assert_eq!(
            mode.negotiate(&sdr_full, sdr_full_support).unwrap().codec,
            Codec::Hevc444
        );
        assert_eq!(mode.negotiate(&hdr_full, sdr_full_support).err(), Some(461));
        let hdr_full_support = CodecSupport {
            yuv444_10: [false, true, false],
            ..sdr_full_support
        };
        assert_eq!(
            mode.negotiate(&hdr_full, hdr_full_support).unwrap().codec,
            Codec::Hevc444Main10
        );
        let av1_offer = format!("{offer}a=x-nv-vqos[0].bitStreamFormat:2\n");
        assert_eq!(mode.negotiate(&av1_offer, hevc).err(), Some(461));
        let av1_support = CodecSupport { av1: 2, ..hevc };
        assert_eq!(
            mode.negotiate(&av1_offer, av1_support).unwrap().codec,
            Codec::Av1
        );
        let fast_mode = Mode { fps: 144, ..mode };
        let fast_offer = av1_offer.replace(&format!("maxFPS:{}", mode.fps), "maxFPS:144");
        assert_ne!(fast_offer, av1_offer);
        assert_eq!(fast_mode.negotiate(&fast_offer, av1_support).err(), Some(461));
        for option in ["a=x-nv-video[0].dynamicRangeMode:1\n", chroma] {
            assert_eq!(
                mode.negotiate(&format!("{av1_offer}{option}"), av1_support)
                    .err(),
                Some(461)
            );
        }
        let unencrypted = av1_offer.replace("encryptionEnabled:7", "encryptionEnabled:1");
        assert_ne!(unencrypted, av1_offer);
        assert_eq!(mode.negotiate(&unencrypted, av1_support).err(), Some(403));
    }

    #[test]
    fn session_guardian_preserves_the_grace_period_for_each_retained_session() {
        let sessions = Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None);
        let owner = b"device certificate";
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let start = Instant::now();
        sessions.registry.lock().unwrap().last_launch = Some(test_launch(first, owner));
        assert_eq!(sessions.poll_guardian(start), None);
        sessions.set_guardian(true);
        assert_eq!(sessions.poll_guardian(start), None);
        assert_eq!(
            sessions.poll_guardian(start + Duration::from_secs(11)),
            None
        );
        assert_eq!(sessions.resume_application(owner), Some(DESKTOP));

        let (active, drained) = test_active(second, owner);
        let stop = active.stop.clone();
        {
            let mut registry = sessions.registry.lock().unwrap();
            registry.active = Some(active);
            registry.last_launch = Some(test_launch(second, owner));
        }
        let later = start + RETAINED_SESSION_GRACE;
        assert_eq!(sessions.poll_guardian(later), None);
        assert!(!stop.load(Ordering::Acquire));
        stop.store(true, Ordering::Release);
        assert_eq!(drained.recv_timeout(Duration::from_secs(1)), Ok(()));
        let deadline = Instant::now() + Duration::from_secs(1);
        while sessions.overview().0.is_some() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(sessions.poll_guardian(later), None);
        sessions.set_guardian(false);
        assert_eq!(sessions.poll_guardian(later + RETAINED_SESSION_GRACE), None);
        assert_eq!(sessions.overview().1, Some(second));
        sessions.set_guardian(true);
        assert_eq!(sessions.poll_guardian(later), None);
        assert_eq!(
            sessions.poll_guardian(later + RETAINED_SESSION_GRACE),
            Some(second)
        );
        assert_eq!(sessions.resume_application(owner), None);
    }

    #[test]
    fn retained_session_can_only_be_released_without_an_active_session_and_by_exact_id() {
        let sessions = Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None);
        let owner = b"device certificate";
        let old_id = Uuid::new_v4();
        let new_id = Uuid::new_v4();
        let (active, drained) = test_active(new_id, owner);
        let stop = active.stop.clone();
        let launch = test_launch(old_id, owner);
        launch.resumable.store(false, Ordering::Release);
        let resumable = launch.resumable.clone();
        {
            let mut registry = sessions.registry.lock().unwrap();
            registry.last_launch = Some(launch);
        }
        assert_eq!(sessions.overview().1, None);
        assert!(!sessions.release_retained(old_id));
        resumable.store(true, Ordering::Release);
        assert_eq!(sessions.overview().1, Some(old_id));
        assert_eq!(sessions.resume_application(owner), Some(DESKTOP));

        {
            let mut registry = sessions.registry.lock().unwrap();
            registry.last_launch = Some(test_launch(new_id, owner));
            registry.active = Some(active);
        }
        assert!(sessions.overview().0.is_some());
        assert_eq!(sessions.overview().1, None);
        assert!(!sessions.release_retained(old_id));
        assert!(!sessions.release_retained(new_id));
        assert!(!stop.load(Ordering::Acquire));

        stop.store(true, Ordering::Release);
        assert_eq!(drained.recv_timeout(Duration::from_secs(1)), Ok(()));
        let deadline = Instant::now() + Duration::from_secs(1);
        while sessions.overview().0.is_some() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(sessions.overview().1, Some(new_id));
        assert!(!sessions.release_retained(old_id));
        assert!(sessions.release_retained(new_id));
        assert_eq!(sessions.overview().1, None);
        assert_eq!(sessions.resume_application(owner), None);
        assert!(!sessions.release_retained(new_id));
    }

    #[test]
    fn disconnect_rejects_stale_ids_and_drains_the_matching_session() {
        let sessions = Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None);
        assert!(sessions.overview().0.is_none());
        let owner = b"device certificate";
        let id = Uuid::new_v4();
        let (active, drained) = test_active(id, owner);
        let capture_state = active.capture_state.clone();
        {
            let mut registry = sessions.registry.lock().unwrap();
            registry.last_launch = Some(test_launch(id, owner));
            registry.active = Some(active);
        }

        assert_eq!(
            serde_json::to_value(sessions.overview().0).unwrap(),
            serde_json::json!({
                "id": id.to_string(), "address": "127.0.0.1",
                "width": 1280, "height": 720, "fps": 30, "displayId": null, "phase": "starting",
            })
        );
        assert!(!sessions.disconnect(Uuid::new_v4()));
        assert!(sessions.busy());
        capture_state.lock().unwrap().streaming = true;
        assert_eq!(sessions.overview().0.unwrap().phase, "streaming");
        assert!(sessions.disconnect(id));
        assert_eq!(drained.try_recv(), Ok(()));
        assert!(sessions.overview().0.is_none());
        assert!(sessions.registry.lock().unwrap().last_launch.is_none());
    }

    fn test_active(id: Uuid, owner: &[u8]) -> (Active, mpsc::Receiver<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (finished, drained) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !worker_stop.load(Ordering::Acquire) {
                assert!(
                    Instant::now() < deadline,
                    "disconnect did not stop the worker"
                );
                thread::sleep(Duration::from_millis(1));
            }
            finished.send(()).unwrap();
        });
        (
            Active {
                id,
                owner: owner.to_vec(),
                address: "127.0.0.1".parse().unwrap(),
                application: DESKTOP,
                preparation: None,
                capture_state: CaptureState::new(
                    Mode::parse("1280x720x30").unwrap().session_display(0),
                ),
                switches: mpsc::sync_channel(1).0,
                switching: Arc::new(AtomicBool::new(false)),
                stop,
                worker,
            },
            drained,
        )
    }

    pub(crate) fn start_prepared_fixture(
        sessions: &Sessions,
        owner: &[u8],
        preparation: Preparation,
    ) -> mpsc::Receiver<()> {
        let (mut active, drained) = test_active(Uuid::new_v4(), owner);
        active.preparation = Some(preparation);
        {
            let mut capture = active.capture_state.lock().unwrap();
            capture.output.display = preparation.display;
            capture.streaming = true;
        }
        assert!(sessions
            .registry
            .lock()
            .unwrap()
            .active
            .replace(active)
            .is_none());
        drained
    }

    fn test_launch(id: Uuid, owner: &[u8]) -> RetainedLaunch {
        RetainedLaunch {
            id,
            owner: owner.to_vec(),
            application: DESKTOP,
            resumable: Arc::new(AtomicBool::new(true)),
        }
    }

    #[test]
    fn companion_operation_requires_the_live_owner_and_consumed_preparation_on_the_same_route() {
        use crate::device_access::ChannelRoute;

        let sessions = Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None);
        let owner = b"fixture certificate";
        let id = Uuid::new_v4();
        let request = Uuid::new_v4();
        let channel = Channel {
            owner: [41; 32],
            local: "127.0.0.1".parse().unwrap(),
            remote: "127.0.0.1".parse().unwrap(),
            route: ChannelRoute::Lan,
        };
        let rejected = || panic!("companion backend ran without a live authorized request");
        assert_eq!(
            sessions.with_prepared_session(owner, channel, request, |_, _| rejected()),
            None::<()>
        );

        let (active, drained) = test_active(id, owner);
        let capture_state = active.capture_state.clone();
        let instance = active.stop.clone();
        sessions.registry.lock().unwrap().active = Some(active);
        capture_state.lock().unwrap().streaming = true;
        // A legacy stream without a consumed display request cannot opt in
        // merely by guessing the current Host session UUID.
        assert_eq!(
            sessions.with_prepared_session(owner, channel, id, |_, _| rejected()),
            None::<()>
        );
        {
            let mut registry = sessions.registry.lock().unwrap();
            let active = registry.active.as_mut().unwrap();
            active.preparation = Some(Preparation {
                request,
                channel,
                display: 12,
            });
            active.capture_state.lock().unwrap().output.display = 12;
        }
        capture_state.lock().unwrap().streaming = false;
        assert_eq!(
            sessions.with_prepared_session(owner, channel, request, |_, _| rejected()),
            None::<()>
        );
        capture_state.lock().unwrap().streaming = true;
        let tunnel = Channel {
            route: ChannelRoute::Tunnel,
            ..channel
        };
        let other_remote = Channel {
            remote: "127.0.0.2".parse().unwrap(),
            ..channel
        };
        let other_local = Channel {
            local: "127.0.0.2".parse().unwrap(),
            ..channel
        };
        let target = Mode::parse("1920x1080x60").unwrap().session_display(12);
        for (certificate, route, candidate) in [
            (owner.as_slice(), channel, id),
            (b"another fixture certificate".as_slice(), channel, request),
            (owner.as_slice(), tunnel, request),
            (owner.as_slice(), other_remote, request),
            (owner.as_slice(), other_local, request),
        ] {
            assert_eq!(
                sessions.with_prepared_session(certificate, route, candidate, |_, _| rejected()),
                None::<()>
            );
            assert!(sessions
                .stream_mode(certificate, route, candidate, target)
                .is_none());
        }
        assert!(matches!(
            sessions.stream_mode(
                owner,
                channel,
                request,
                SessionDisplay {
                    display: 22,
                    ..target
                }
            ),
            Some(Err(DisplaySwitchError::OutputsChanged))
        ));
        assert!(matches!(
            sessions.stream_mode(
                owner,
                channel,
                request,
                SessionDisplay {
                    width: 1921,
                    ..target
                }
            ),
            Some(Err(DisplaySwitchError::InvalidMode))
        ));
        assert_eq!(
            sessions
                .display_session(owner, channel, request, None)
                .unwrap()
                .unwrap()
                .wait(),
            Ok(Mode::parse("1280x720x30").unwrap().session_display(12))
        );
        assert_eq!(
            sessions.with_prepared_session(owner, channel, request, |display, _| display),
            Some(12)
        );
        let lease = sessions
            .prepared_session_token(owner, channel, request)
            .unwrap();
        assert!(Arc::ptr_eq(&lease, &instance));
        assert_eq!(
            sessions.with_prepared_session(owner, channel, request, |_, stop| {
                stop.store(true, Ordering::Release);
                "not sent after stop"
            }),
            None
        );
        assert!(lease.load(Ordering::Acquire));
        assert!(sessions
            .prepared_session_token(owner, channel, request)
            .is_none());
        assert_eq!(drained.recv_timeout(Duration::from_secs(1)), Ok(()));
        sessions.shutdown();
    }

    #[test]
    fn revoked_owner_cannot_resume_and_their_active_worker_is_drained() {
        let sessions = Sessions::new(PathBuf::new(), 47989, CodecSupport::AVC_ONLY, None);
        let owner = b"device certificate".to_vec();
        let (active, drained) = test_active(Uuid::new_v4(), &owner);
        {
            let mut registry = sessions.registry.lock().unwrap();
            registry.last_launch = Some(test_launch(active.id, &owner));
            registry.active = Some(active);
        }

        sessions.stop_clients(|certificate| certificate == b"another certificate");
        assert!(sessions.busy());
        assert_eq!(sessions.resume_application(&owner), Some(DESKTOP));
        assert_eq!(sessions.resume_application(b"another certificate"), None);

        sessions.stop_clients(|certificate| certificate == owner);
        assert_eq!(drained.try_recv(), Ok(()));
        assert!(!sessions.busy());
        assert!(sessions.registry.lock().unwrap().last_launch.is_none());
    }

    #[test]
    fn validates_client_mode_and_session_length() {
        assert_eq!(
            Mode::parse("1280x720x60").unwrap(),
            Mode {
                width: 1280,
                height: 720,
                fps: 60
            }
        );
        assert!(Mode::parse("64x64x1").is_ok());
        assert!(Mode::parse("3840x2160x120").is_ok());
        assert!(Mode::parse("3840x2160x240").is_ok());
        assert!(Mode::parse("62x720x30").is_err());
        assert!(Mode::parse("1280x62x30").is_err());
        assert!(Mode::parse("3840x2162x120").is_err());
        assert!(Mode::parse("3840x2160x241").is_err());
        assert!(Mode::parse("4096x720x60").is_err());
        assert!(Mode::parse("1281x720x60").is_err());
        assert!(Mode::parse("1280x720x60x1").is_err());
        let message = "PLAY rtsp://client/ RTSP/1.0\r\nCSeq: 7\r\nSession: Test\r\nContent-Length: 3\r\n\r\nSDP";
        let request = Request::parse(message, "Test").unwrap();
        assert_eq!(request.cseq, 7);
        assert!(Request::parse(message, "Other").is_err());
        assert!(Request::parse(&message[..message.len() - 1], "Test").is_err());
    }
}
