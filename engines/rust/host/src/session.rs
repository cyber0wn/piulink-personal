use crate::{
    app_catalog::Application, app_lifecycle::ApplicationSession, encoder_policy::Selection, media,
    rtsp_record, rtsp_request, Query,
};
use crate::{
    audio_route::{AudioRouteCoordinator, Route},
    diagnostics::{Diagnostics, Event},
    display_modes::{DisplayModes, StreamDisplayMode},
    engine_config::{display_preparation::Preparation, display_remap::ModeChange, AudioSinks, VideoSettings},
    listener::{Bind, HostAddress},
    teardown_watchdog::{SessionStop, Watchdog},
};
use anyhow::{anyhow, ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

struct Active {
    lease: Option<String>,
    encoder: Selection,
    live: Arc<media::LiveCapture>,
    app_id: i32,
    playing: Arc<AtomicBool>,
    owner: Vec<u8>,
    stop: Arc<SessionStop>,
    done: Arc<AtomicBool>,
    desktop: Option<Weak<SharedDesktop>>,
}

#[derive(Clone)]
struct DesktopRoute {
    output: Option<String>,
    display: Option<NativeDisplay>,
    local_playback: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct NativeDisplay {
    mode: Option<ModeChange>,
    hdr: Option<bool>,
    preparation: Option<Preparation>,
}

impl NativeDisplay {
    fn for_launch(video: &VideoSettings, output: Option<&str>, prepared: bool, q: &Query) -> Option<Self> {
        if prepared {
            return None;
        }
        let Some(options) = &video.display_mode else {
            // Disabled configuration retains the coordinator's normal recovery path.
            return Some(Self::default());
        };
        if video.output.is_some() && output.is_none() {
            eprintln!("Display configuration skipped: configured output is not available");
            return None;
        }
        let sops = q.get("sops")
            .and_then(|value| value.parse::<i32>().ok())
            .is_some_and(|value| value != 0);
        let mode = match options.as_ref().map_err(|error| anyhow!("{error:#}"))
            .and_then(|options| options.resolve_launch(q.get("mode").map(String::as_str), sops))
        {
            Ok(mode) => mode,
            Err(error) => {
                // A failed configuration must also leave an earlier session's recovery pending.
                eprintln!("Display configuration skipped: {error:#}");
                return None;
            }
        };
        Some(Self {
            mode,
            hdr: video.display_hdr.requested(q.get("hdrmode").map(String::as_str), false),
            preparation: video.display_preparation.filter(|choice| *choice != Preparation::Verify),
        })
    }
}

struct SharedDesktop {
    access: Mutex<DesktopAccess>,
    // Publish the lease's final owner before the capture feeds can disappear.
    _mode: Option<StreamDisplayMode>,
    feeds: Arc<crate::shared_capture::CaptureFeeds>,
}

struct DesktopAccess {
    route: DesktopRoute,
    users: usize,
    switching: bool,
}

pub(crate) struct DesktopLease(Arc<SharedDesktop>);

// A worker finishing after disconnect must not keep the display mode leased.
pub(crate) struct DesktopCaptureChange(Weak<SharedDesktop>);

impl DesktopLease {
    fn new(route: DesktopRoute, mode: Option<StreamDisplayMode>) -> Self {
        Self(Arc::new(SharedDesktop {
            access: Mutex::new(DesktopAccess {
                route,
                users: 1,
                switching: false,
            }),
            _mode: mode,
            feeds: Arc::default(),
        }))
    }

    fn share(group: Arc<SharedDesktop>) -> Option<(Self, DesktopRoute)> {
        let route = {
            let mut access = group.access.lock().unwrap();
            if access.switching || access.users == 0 {
                return None;
            }
            access.users = access.users.checked_add(1)?;
            access.route.clone()
        };
        Some((Self(group), route))
    }

    pub(crate) fn begin_capture_change(&self) -> Option<DesktopCaptureChange> {
        let mut access = self.0.access.lock().unwrap();
        if access.users != 1 || access.switching {
            return None;
        }
        access.switching = true;
        Some(DesktopCaptureChange(Arc::downgrade(&self.0)))
    }

    pub(crate) fn feeds(&self) -> &Arc<crate::shared_capture::CaptureFeeds> {
        &self.0.feeds
    }

    pub(crate) fn first_frame_sent(&self) {
        if let Some(mode) = &self.0._mode {
            mode.first_frame_sent();
        }
    }

    fn bind_capture(&self) {
        if let Some(mode) = &self.0._mode {
            mode.bind_capture(&self.0.feeds);
        }
    }
}

impl Drop for DesktopLease {
    fn drop(&mut self) {
        self.0.access.lock().unwrap().users -= 1;
    }
}

impl DesktopCaptureChange {
    pub(crate) fn switched(self, output: String) {
        if let Some(group) = self.0.upgrade() {
            group.access.lock().unwrap().route.output = Some(output);
        }
    }
}

impl Drop for DesktopCaptureChange {
    fn drop(&mut self) {
        if let Some(group) = self.0.upgrade() {
            group.access.lock().unwrap().switching = false;
        }
    }
}

pub struct Sessions {
    registry: Arc<Mutex<Registry>>,
    diagnostics: Arc<Diagnostics>,
    media_udp: crate::media_udp::MediaUdp,
    control_host: crate::control_transport::ControlHost,
    base: u16,
    audio_sinks: Option<AudioSinks>,
    audio_route: Arc<AudioRouteCoordinator>,
    display_modes: DisplayModes,
    fec_percentage: u32,
    ping_timeout: Duration,
    input: crate::input::Settings,
    windows: Arc<WindowsSessionSettings>,
    teardown_watchdog: Option<Watchdog>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CancelOutcome {
    Finished,
    StillStopping,
    NotOwner,
}
pub struct Launch(std::sync::mpsc::Receiver<Result<u16>>);
impl Launch {
    pub fn wait(self) -> Result<u16> {
        self.0.recv().context("session startup interrupted")?
    }
}

#[derive(Default)]
struct Registry {
    stopping: bool,
    launching: bool,
    rtsp: Option<TcpListener>,
    active: Vec<Active>,
    application: Option<Arc<ApplicationSession>>,
    local_playback: bool,
    used_keys: std::collections::HashSet<[u8; 32]>,
}

struct LaunchReservation<'a> {
    registry: &'a Mutex<Registry>,
    active: bool,
}

impl Drop for LaunchReservation<'_> {
    fn drop(&mut self) {
        if self.active {
            self.registry.lock().unwrap().launching = false;
        }
    }
}

impl Registry {
    fn prune_finished_active(&mut self) -> Vec<Active> {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < self.active.len() {
            if self.active[index].done.load(Ordering::Acquire) {
                removed.push(self.active.swap_remove(index));
            } else {
                index += 1;
            }
        }
        removed
    }

    fn active(&self) -> impl Iterator<Item = &Active> {
        self.active.iter().filter(|session| !session.done.load(Ordering::Acquire))
    }
}

fn finish_active_session(registry: &std::sync::Weak<Mutex<Registry>>, done: &Arc<AtomicBool>) {
    done.store(true, Ordering::Release);
    if let Some(registry) = registry.upgrade() {
        let retired = {
            let mut registry = registry.lock().unwrap();
            registry
                .active
                .iter()
                .position(|active| Arc::ptr_eq(&active.done, done))
                .map(|index| registry.active.swap_remove(index))
        };
        drop(retired);
    }
}

fn playback_mode(request: Option<&str>, retained: Option<bool>) -> Result<bool> {
    match request {
        Some(value) => Ok(value
            .parse::<i32>()
            .context("invalid local audio play mode")?
            != 0),
        None => Ok(retained.unwrap_or(false)),
    }
}

fn continuous_audio(request: Option<&str>) -> Result<bool> {
    request
        .map(|value| value.parse::<i64>().context("invalid continuous audio mode"))
        .transpose()
        .map(|value| value.is_some_and(|value| value != 0))
}

pub(crate) struct NvidiaProfiles {
    high_power: bool,
    global_dxgi: bool,
    global: Mutex<Option<crate::nvprefs::GlobalProfile>>,
}

impl NvidiaProfiles {
    pub(crate) fn start(high_power: bool, global_dxgi: bool) -> Self {
        let profiles = Self {
            high_power,
            global_dxgi,
            global: Mutex::new(None),
        };
        profiles.refresh();
        profiles
    }

    fn refresh(&self) {
        if let Err(error) = crate::nvprefs::configure_application(self.high_power) {
            eprintln!("NVIDIA application profile: {error:#}");
        }
        if let Err(error) = crate::nvprefs::GlobalProfile::refresh(
            &mut self.global.lock().unwrap(),
            self.global_dxgi,
        ) {
            eprintln!("NVIDIA global profile: {error:#}");
        }
    }

    fn restore(&self) -> Result<()> {
        if let Some(mut profile) = self.global.lock().unwrap().take() {
            profile.finish()?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct WindowsSessionSettings {
    nvidia: Option<NvidiaProfiles>,
    platform: crate::stream_platform::Shared,
}

impl WindowsSessionSettings {
    fn begin(&self) -> Option<crate::stream_platform::Lease> {
        if let Some(nvidia) = &self.nvidia {
            nvidia.refresh();
        }
        match self.platform.acquire() {
            Ok(lease) => Some(lease),
            Err(error) => {
                eprintln!("Session Windows platform settings: {error}");
                None
            }
        }
    }
}

impl Sessions {
    pub fn new(
        bind: Bind,
        base: u16,
        audio_sinks: Option<AudioSinks>,
        fec_percentage: u32,
        ping_timeout: Duration,
        input: crate::input::Settings,
        diagnostics: Diagnostics,
    ) -> Result<Self> {
        let rtsp = bind.tcp(base.checked_add(21).context("invalid RTSP port")?)?;
        Ok(Self {
            registry: Arc::new(Mutex::new(Registry {
                rtsp: Some(rtsp),
                ..Registry::default()
            })),
            diagnostics: Arc::new(diagnostics),
            media_udp: crate::media_udp::MediaUdp::default(),
            control_host: crate::control_transport::ControlHost::default(),
            base,
            audio_sinks,
            audio_route: Arc::default(),
            display_modes: DisplayModes::default(),
            fec_percentage,
            ping_timeout,
            input,
            windows: Arc::default(),
            teardown_watchdog: None,
        })
    }

    pub(crate) fn enable_teardown_watchdog(&mut self) -> io::Result<()> {
        self.teardown_watchdog = Some(Watchdog::start()?);
        Ok(())
    }

    pub(crate) fn configure_nvidia(&mut self, high_power: bool, global_dxgi: bool) {
        self.windows = Arc::new(WindowsSessionSettings {
            nvidia: Some(NvidiaProfiles::start(high_power, global_dxgi)),
            ..WindowsSessionSettings::default()
        });
    }

    pub(crate) fn recover_display_on_start(&self) {
        self.display_modes.recover_on_start();
    }

    pub(crate) fn restore_nvidia(&self) -> Result<()> {
        self.windows.nvidia.as_ref().map_or(Ok(()), NvidiaProfiles::restore)
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    pub fn status(&self) -> (Option<i32>, usize) {
        let mut registry = self.registry.lock().unwrap();
        let retired = registry.prune_finished_active();
        let app_id = registry.active().next().map(|s| s.app_id).or_else(|| {
            registry
                .application
                .as_ref()
                .filter(|a| !a.done.load(Ordering::Acquire))
                .map(|a| a.id)
        });
        let playing = registry.active().filter(|s| s.playing.load(Ordering::Acquire)).count();
        drop(registry);
        drop(retired);
        (app_id, playing)
    }
    pub fn active_encoder(&self) -> Option<Selection> {
        self.registry.lock().unwrap().active().next().map(|s| s.encoder)
    }

    pub fn launch(
        &self,
        owner: &[u8],
        launch: Option<&Application>,
        q: &Query,
        peer: HostAddress,
        local: HostAddress,
        output: Option<String>,
        video: &crate::engine_config::VideoSettings,
        prepared_display: bool,
    ) -> Result<Option<Launch>> {
        let capture = video.capture.as_deref();
        ensure!(
            q.get("corever")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0)
                >= 1,
            "encrypted RTSP required"
        );
        let key_id = q.get("rikeyid").context("missing key ID")?.parse::<i64>()?;
        ensure!(
            (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&key_id),
            "invalid key ID"
        );
        ensure!(matches!(capture, None | Some("wgc" | "ddx")), "unsupported Windows capture method");
        media::encoder_path()?;
        let mut key = Zeroizing::new([0; 16]);
        hex::decode_to_slice(q.get("rikey").context("missing session key")?, &mut key[..])?;
        let mut registry = self.registry.lock().unwrap();
        let retired = registry.prune_finished_active();
        if !retired.is_empty() {
            drop(registry);
            drop(retired);
            registry = self.registry.lock().unwrap();
        }
        if registry.stopping || registry.launching {
            return Ok(None);
        }
        registry.launching = true;
        let mut reservation = LaunchReservation {
            registry: &self.registry,
            active: true,
        };
        let mut retained = registry
            .application
            .as_ref()
            .filter(|a| !a.done.load(Ordering::Acquire))
            .cloned();
        let can_share_current = || {
            let Some(current) = registry.active().next() else {
                return None;
            };
            if prepared_display
                || launch.is_some()
                || retained.as_ref().is_some_and(|app| app.owner != owner)
                || registry.active().any(|s| {
                    !s.playing.load(Ordering::Acquire) || s.stop.flag().load(Ordering::Acquire)
                })
            {
                return None;
            }
            let group = current.desktop.as_ref().and_then(Weak::upgrade)?;
            let (lease, route) = DesktopLease::share(group)?;
            Some((current.app_id, Some((lease, route, current.encoder))))
        };
        let mut preempted_app_id = None;
        let (app_id, shared_desktop) = if let Some(shared) = can_share_current() {
            shared
        } else {
            let same_owner_active = registry.active().next().is_some()
                && registry.active().all(|s| s.owner == owner)
                && retained.as_ref().is_none_or(|app| app.owner == owner);
            let same_owner_retained = registry.active().next().is_none()
                && launch.is_some()
                && retained.as_ref().is_some_and(|app| app.owner == owner);
            if same_owner_active || same_owner_retained {
                let streams = registry
                    .active()
                    .map(|s| {
                        preempted_app_id.get_or_insert(s.app_id);
                        s.stop.request();
                        s.done.clone()
                    })
                    .collect::<Vec<_>>();
                let stop_retained = if launch.is_some() {
                    retained.as_ref().inspect(|app| {
                        app.stop.store(true, Ordering::Release);
                    })
                } else {
                    None
                };
                drop(registry);
                let deadline = Instant::now() + Duration::from_secs(5);
                while streams.iter().any(|done| !done.load(Ordering::Acquire))
                    || stop_retained.is_some_and(|app| !app.done.load(Ordering::Acquire))
                {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Ok(None);
                    }
                    thread::sleep(remaining.min(Duration::from_millis(10)));
                }
                registry = self.registry.lock().unwrap();
                let retired = registry.prune_finished_active();
                if !retired.is_empty() {
                    drop(registry);
                    drop(retired);
                    registry = self.registry.lock().unwrap();
                }
                if registry.stopping || registry.active().next().is_some() {
                    return Ok(None);
                }
                retained = registry
                    .application
                    .as_ref()
                    .filter(|a| !a.done.load(Ordering::Acquire))
                    .cloned();
            } else if registry.active().next().is_some() {
                return Ok(None);
            }
            match (launch, &retained) {
                (Some(app), None) => (app.id, None),
                (None, Some(app)) if app.owner == owner => (app.id, None),
                (None, None) if preempted_app_id.is_some() => (preempted_app_id.unwrap(), None),
                _ => return Ok(None),
            }
        };
        let continuous = continuous_audio(q.get("continuousaudio").map(String::as_str))?;
        let requested_mode = q.get("mode").cloned();
        let (joining, route) = if let Some((lease, route, encoder)) = shared_desktop {
            // An additional receiver negotiates its own encoder mode but does
            // not change the Windows display or audio already in use.
            (Some((lease, encoder)), route)
        } else {
            let local_playback = playback_mode(
                q.get("localaudioplaymode").map(String::as_str),
                launch.is_none().then_some(registry.local_playback),
            )?;
            let display = NativeDisplay::for_launch(video, output.as_deref(), prepared_display, q);
            (None, DesktopRoute { output, display, local_playback })
        };
        let local_playback = route.local_playback;
        use sha2::{Digest, Sha256};
        let fingerprint: [u8; 32] = Sha256::digest(&key[..]).into();
        ensure!(
            !registry.used_keys.contains(&fingerprint),
            "session requires a fresh key"
        );
        let listener = registry
            .rtsp
            .as_ref()
            .context("RTSP listener closed")?
            .try_clone()?;
        let port = listener.local_addr()?.port();
        drop(registry);
        if !local_playback {
            if let Some(sinks) = &self.audio_sinks {
                crate::audio_route::require_silent_output(sinks)?;
            }
        }
        let stop = Arc::new(SessionStop::new(self.teardown_watchdog.as_ref()));
        let launch_app = launch.filter(|app| !app.desktop_only);
        let new_app = launch_app.map(|_| ApplicationSession::new(app_id, owner, &stop));
        let application = new_app.as_ref().or(retained.as_ref());
        let output = route.output.clone();
        let (desktop, encoder) = if let Some((lease, encoder)) = joining {
            if let Some(mode) = &lease.0._mode {
                mode.add_viewer(&stop);
            }
            (lease, encoder)
        } else {
            let mode_lease = route.display.and_then(|display| {
                self.display_modes
                    .begin(
                        route.output.clone(),
                        video.adapter.clone(),
                        display.mode,
                        display.hdr,
                        display.preparation,
                        video.display_release,
                        application,
                        &stop,
                    )
                    .unwrap_or_else(|error| {
                        eprintln!("Display preparation skipped: {error:#}");
                        None
                    })
            });
            let desktop = DesktopLease::new(route, mode_lease);
            // Display preparation may activate a monitor before the first session probes it.
            let Ok(Some(encoder)) = crate::codec::select(video) else {
                return Ok(None);
            };
            (desktop, encoder)
        };
        let mut transport = Transport::new(
            &self.media_udp, &self.control_host, local, peer, Some(self.base), encoder,
            Arc::downgrade(&stop),
        )?;
        transport.fec_percentage = self.fec_percentage;
        transport.ping_timeout = self.ping_timeout;
        transport.windows = Some(self.windows.clone());
        transport.output = output;
        transport.desktop = Some(desktop);
        transport.prepared_display = prepared_display;
        transport.capture = capture.map(str::to_owned);
        transport.capture_adapter = video.adapter.clone();
        transport.encoder_options = video.encoder_options;
        transport.input = self.input.with_client_gamepad(q.get("gamepad").map(String::as_str));
        transport.audio_route = self.audio_sinks.clone().map(|sinks| Route {
            sinks,
            local_playback,
            continuous,
            ownership: self.audio_route.clone(),
        });
        transport.requested_mode = requested_mode;
        transport.surround = q
            .get("surroundparams")
            .and_then(|value| crate::stream_budget::AudioLayout::custom(value));
        let done = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(AtomicBool::new(false));
        let worker_playing = playing.clone();
        let worker_stop = stop.clone();
        let worker_done = done.clone();
        let mut registry = self.registry.lock().unwrap();
        registry.launching = false;
        reservation.active = false;
        if registry.stopping {
            return Ok(None);
        }
        ensure!(
            !registry.used_keys.contains(&fingerprint),
            "session requires a fresh key"
        );
        let mut ready = None;
        if let Some((app, runtime)) = launch_app.zip(new_app.as_ref()) {
            ready = Some(runtime.start(app, q, self.display_modes.on_application_exit(runtime, &app.name))?);
            registry.application = Some(runtime.clone());
        } else if let Some(app) = &retained {
            app.attach(&stop)?;
        }
        registry.local_playback = local_playback;
        registry.used_keys.insert(fingerprint);
        registry.active.push(Active {
            lease: q.get("piulinkprepared").map(|id| id.to_ascii_lowercase()),
            encoder,
            live: transport.live.clone(),
            app_id,
            playing,
            owner: owner.to_vec(),
            stop: stop.clone(),
            done: done.clone(),
            desktop: transport.desktop.as_ref().map(|lease| Arc::downgrade(&lease.0)),
        });
        drop(registry);
        let (confirm, pending) = std::sync::mpsc::channel();
        let diagnostics = self.diagnostics.clone();
        let worker_registry = Arc::downgrade(&self.registry);
        let worker = thread::Builder::new()
            .name("piulink-session".into())
            .spawn(move || {
                let started = (|| -> Result<()> {
                    if let Some(ready) = ready {
                        ready.recv().context("application launch interrupted")??;
                    }
                    ensure!(!worker_stop.flag().load(Ordering::Acquire), "session cancelled");
                    Ok(())
                })();
                if let Err(e) = started {
                    worker_stop.begin_teardown();
                    diagnostics.record(Event::SessionFailed);
                    drop(listener);
                    drop(transport);
                    finish_active_session(&worker_registry, &worker_done);
                    worker_stop.finish();
                    let _ = confirm.send(Err(e));
                    return;
                }
                diagnostics.record(Event::SessionNegotiating);
                let _ = confirm.send(Ok(port));
                let result = transport.run(
                    listener,
                    peer,
                    &key,
                    key_id as u32,
                    &worker_stop,
                    &worker_playing,
                    &diagnostics,
                );
                if let Err(e) = result {
                    eprintln!("Session ended: {e}");
                    diagnostics.record(Event::SessionFailed);
                } else if worker_playing.load(Ordering::Acquire) {
                    diagnostics.record(Event::SessionEnded);
                } else {
                    diagnostics.record(Event::NegotiationEnded);
                }
                finish_active_session(&worker_registry, &worker_done);
                worker_stop.finish();
            });
        if let Err(e) = worker {
            self.diagnostics.record(Event::SessionFailed);
            if let Some(app) = new_app {
                app.stop.store(true, Ordering::Release);
            }
            finish_active_session(&Arc::downgrade(&self.registry), &done);
            stop.finish();
            return Err(e.into());
        }
        Ok(Some(Launch(pending)))
    }
    pub fn shutdown(&self) {
        let (listener, media, application) = {
            let mut registry = self.registry.lock().unwrap();
            registry.stopping = true;
            let media: Vec<_> = registry.active().map(|s| {
                s.stop.request();
                s.done.clone()
            }).collect();
            let app = registry.application.as_ref().map(|a| {
                a.stop.store(true, Ordering::Release);
                a.clone()
            });
            (registry.rtsp.take(), media, app)
        };
        drop(listener);
        while media.iter().any(|s| !s.load(Ordering::Acquire))
            || application.as_ref().is_some_and(|a| !a.done.load(Ordering::Acquire))
        {
            thread::sleep(Duration::from_millis(20));
        }
        let retired = {
            let mut registry = self.registry.lock().unwrap();
            (std::mem::take(&mut registry.active), registry.application.take())
        };
        drop(retired);
        self.display_modes.close();
    }

    pub fn begin_restart(&self) -> bool {
        let mut registry = self.registry.lock().unwrap();
        !std::mem::replace(&mut registry.stopping, true)
    }

    pub fn can_save_configuration(&self) -> bool {
        let registry = self.registry.lock().unwrap();
        !registry.stopping
            && !registry.launching
            && registry.active().next().is_none()
            && registry.application.as_ref().is_none_or(|a| a.done.load(Ordering::Acquire))
    }

    pub(crate) fn cancel(&self, owner: &[u8], timeout: Duration) -> CancelOutcome {
        let (streams, application) = {
            let registry = self.registry.lock().unwrap();
            let application = registry.application.as_ref()
                .filter(|app| !app.done.load(Ordering::Acquire));
            if application.is_some_and(|app| app.owner != owner) ||
                (registry.active().next().is_some() && !registry.active().any(|s| s.owner == owner))
            {
                return CancelOutcome::NotOwner;
            }
            let streams = registry.active().filter(|s| s.owner == owner).map(|s| {
                s.stop.request();
                s.done.clone()
            }).collect::<Vec<_>>();
            if let Some(app) = application {
                app.stop.store(true, Ordering::Release);
            }
            (streams, application.cloned())
        };
        // Moonlight reads currentgame immediately after a successful cancel.
        // Wait for the original workers, leaving the registry free for cleanup.
        let deadline = Instant::now() + timeout;
        while streams.iter().any(|done| !done.load(Ordering::Acquire)) ||
            application.as_ref().is_some_and(|app| !app.done.load(Ordering::Acquire))
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return CancelOutcome::StillStopping;
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
        CancelOutcome::Finished
    }
    pub fn stop_clients(&self, revoked: impl Fn(&[u8]) -> bool) {
        let registry = self.registry.lock().unwrap();
        if let Some(app) = registry.application.as_ref().filter(|app| revoked(&app.owner)) {
            app.stop.store(true, Ordering::Release);
        }
        for active in registry.active().filter(|active| revoked(&active.owner)) {
            active.stop.request();
        }
    }

    pub fn close_retained(&self) -> bool {
        let (streams, app) = {
            let state = self.registry.lock().unwrap();
            let streams = state.active().map(|s| {
                s.stop.request();
                s.done.clone()
            }).collect::<Vec<_>>();
            let app = state.application.as_ref().map(|a| {
                a.stop.store(true, Ordering::Release);
                a.clone()
            });
            (streams, app)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while (streams.iter().any(|done| !done.load(Ordering::Acquire)) ||
            app.as_ref().is_some_and(|a| !a.done.load(Ordering::Acquire))) &&
            Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(20));
        }
        streams.iter().all(|done| done.load(Ordering::Acquire)) &&
            app.as_ref().is_none_or(|app| app.done.load(Ordering::Acquire))
    }
    pub fn with_live_capture<T>(
        &self,
        id: &str,
        owner: &[u8; 32],
        action: impl FnOnce(&crate::media::LiveCapture) -> Result<T>,
    ) -> Result<T> {
        use sha2::{Digest, Sha256};
        let active_capture = || {
            let registry = self.registry.lock().unwrap();
            let mut sessions = registry.active();
            let active = sessions.next()?;
            (sessions.next().is_none()
                && active
                    .lease
                    .as_deref()
                    .is_some_and(|lease| lease.eq_ignore_ascii_case(id))
                && active.playing.load(Ordering::Acquire)
                && !active.stop.flag().load(Ordering::Acquire)
                && <[u8; 32]>::from(Sha256::digest(&active.owner)) == *owner)
                .then(|| active.live.clone())
        };
        let live = active_capture().context("no matching active display session")?;
        let result = action(&live)?;
        ensure!(
            active_capture().is_some_and(|current| Arc::ptr_eq(&current, &live)),
            "display session ended"
        );
        Ok(result)
    }

    pub fn is_stopping(&self) -> bool {
        self.registry.lock().unwrap().stopping
    }

    pub fn display_busy(&self, owner: &[u8; 32]) -> bool {
        use sha2::{Digest, Sha256};
        let state = self.registry.lock().unwrap();
        state.stopping
            || state.active().next().is_some()
            || state.application.as_ref().is_some_and(|a| {
                !a.done.load(Ordering::Acquire)
                    && (a.stop.load(Ordering::Acquire)
                        || &<[u8; 32]>::from(Sha256::digest(&a.owner)) != owner)
            })
    }
}

struct Transport {
    live: Arc<media::LiveCapture>,
    encoder: Selection,
    changes: std::sync::mpsc::Receiver<media::Change>,
    capture: Option<String>,
    capture_adapter: Option<String>,
    encoder_options: crate::engine_config::EncoderOptions,
    input: crate::input::Settings,
    audio_route: Option<Route>,
    surround: Option<crate::stream_budget::AudioLayout>,
    fec_percentage: u32,
    ping_timeout: Duration,
    requested_mode: Option<String>,
    output: Option<String>,
    prepared_display: bool,
    desktop: Option<DesktopLease>,
    windows: Option<Arc<WindowsSessionSettings>>,
    audio: crate::media_udp::Endpoint,
    video: crate::media_udp::Endpoint,
    control: crate::control_transport::Endpoint,
    ping: String,
    connect: u32,
    id: String,
}
#[cfg(test)]
use crate::rtsp_request::MAX_PAYLOAD_SIZE as MAX_RTSP_PAYLOAD_SIZE;

#[cfg(all(test, windows))]
#[path = "../tests/live-capture/switch_fixture.rs"]
mod live_capture_fixture;

impl Transport {
    fn new(
        media_udp: &crate::media_udp::MediaUdp,
        control_host: &crate::control_transport::ControlHost,
        local: HostAddress,
        peer: HostAddress,
        base: Option<u16>,
        encoder: Selection,
        stop: Weak<SessionStop>,
    ) -> Result<Self> {
        // The authenticated local endpoint supplies the UDP family and source address.
        // IPv4 tunnel connections use IPv4 loopback on every channel.
        let address = |offset| local.with_port(base.map_or(0, |p| p + offset));
        let ping = format!("{:016X}", OsRng.next_u64());
        let cookie = ping.as_bytes().try_into()?;
        let connect = OsRng.next_u32();
        let (live, changes) = media::LiveCapture::channel();
        Ok(Self {
            live,
            encoder,
            changes,
            capture: None,
            capture_adapter: None,
            encoder_options: Default::default(),
            input: crate::input::Settings::read(""),
            audio_route: None,
            requested_mode: None,
            surround: None,
            fec_percentage: crate::stream_budget::DEFAULT_FEC_PERCENT,
            ping_timeout: crate::session_timeout::DEFAULT_PING_TIMEOUT,
            output: None,
            prepared_display: false,
            desktop: None,
            windows: None,
            audio: media_udp.subscribe(address(11), peer, cookie, false)?,
            video: media_udp.subscribe(address(9), peer, cookie, true)?,
            control: control_host.register(address(10), peer, connect, stop)?,
            ping,
            connect,
            id: uuid::Uuid::new_v4().simple().to_string(),
        })
    }
    fn run(
        self,
        listener: TcpListener,
        peer: HostAddress,
        key: &[u8; 16],
        key_id: u32,
        termination: &SessionStop,
        playing: &AtomicBool,
        diagnostics: &Diagnostics,
    ) -> Result<()> {
        let _teardown = termination.on_teardown();
        let stop = termination.flag();
        listener.set_nonblocking(true)?;
        let deadline = crate::session_timeout::Deadline::new(self.ping_timeout);
        let mut incoming = 0;
        let mut outgoing = 0u32;
        let mut setup = 0;
        let mut described = false;
        let mut mode = None;
        while !deadline.expired() && !stop.load(Ordering::Acquire) {
            let (mut socket, from) = match listener.accept() {
                Ok(p) => p,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if HostAddress::from(from) != peer {
                eprintln!("Ignored RTSP connection from unexpected peer {from} (expected {peer:?})");
                continue;
            }
            let _ = socket.set_nodelay(true);
            socket.set_nonblocking(false)?;
            while !deadline.expired() && !stop.load(Ordering::Acquire) {
            let wait_first = deadline.remaining();
            if wait_first.is_zero() {
                break;
            }
            let request_timeout = deadline.remaining().min(Duration::from_secs(8));
            if request_timeout.is_zero() {
                break;
            }
            socket.set_write_timeout(Some(request_timeout))?;
            let Some(first_byte) = await_first_byte(&mut socket, wait_first, stop)? else {
                break;
            };
            let read_timeout = deadline.remaining().min(Duration::from_secs(8));
            if read_timeout.is_zero() {
                break;
            }
            let (seq, msg) = match read_request_after_first_byte(
                &mut socket,
                first_byte,
                key,
                read_timeout,
                stop,
            ) {
                Ok(request) => request,
                Err(_) if stop.load(Ordering::Acquire) => break,
                Err(e) => {
                    reject_request(&mut socket, key, &mut outgoing, e);
                    // The pinned Sunshine server closes this TCP connection after
                    // rejecting a malformed, oversized, truncated, or unauthenticated
                    // encrypted record. Keep the total read bounded by both the
                    // session deadline and the existing two-second request limit.
                    break;
                }
            };
            if stop.load(Ordering::Acquire) {
                break;
            }
            if seq <= incoming {
                break;
            }
            incoming = seq;
            let request = match Request::parse(&msg, &self.id) {
                Ok(request) => request,
                Err(e) => {
                    reject_request(&mut socket, key, &mut outgoing, e);
                    break;
                }
            };
            let Request { method, target, body, cseq, host, keep_alive } = request;
            let mut extra = String::new();
            let mut payload = String::new();
            let mut play = false;
            let code = match method {
                "OPTIONS" => 200,
                "DESCRIBE" => {
                    described = true;
                    payload.push_str(&format!("a=x-ss-general.featureFlags:{}\n", self.input.feature_flags()));
                    payload.push_str("a=x-ss-general.encryptionSupported:7\na=x-ss-general.encryptionRequested:7\n");
                    self.encoder.support.describe(&mut payload);
                    crate::stream_budget::AudioLayout::describe_all(self.surround, &mut payload);
                    200
                }
                "SETUP" if described => {
                    use crate::rtsp_setup_target::SetupChannel;
                    let stream = match SetupChannel::from_target(target.as_bytes()) {
                        Some(SetupChannel::Audio) => Some((1, self.audio.socket().local_addr()?.port(), format!("X-SS-Ping-Payload: {}", self.ping))),
                        Some(SetupChannel::Video) => Some((2, self.video.socket().local_addr()?.port(), format!("X-SS-Ping-Payload: {}", self.ping))),
                        Some(SetupChannel::Control) => Some((
                            4,
                            self.control.local_addr().port(),
                            format!("X-SS-Connect-Data: {}", self.connect),
                        )),
                        None => None,
                    };
                    if let Some((bit, port, hdr)) = stream {
                        setup |= bit;
                        extra = format!(
                            "Session: {};timeout = 90\r\nTransport: server_port={}\r\n{hdr}\r\n",
                            self.id,
                            port
                        );
                        200
                    } else {
                        404
                    }
                }
                "ANNOUNCE" if setup == 7 => {
                    match media::Mode::negotiate(
                        body,
                        host,
                        self.surround,
                        self.encoder,
                        self.fec_percentage,
                    )
                        .and_then(|m| m.check_launch(self.requested_mode.as_deref()))
                    {
                        Ok(m) => {
                            mode = Some(m.with_encoder_options(self.encoder_options));
                            200
                        }
                        Err(e) => {
                            mode = None;
                            eprintln!("ANNOUNCE rejected: {e}");
                            media::announce_failure_code(&e)
                        }
                    }
                }
                "PLAY" if mode.is_some() => {
                    play = true;
                    200
                }
                "SETUP" | "ANNOUNCE" | "PLAY" => 455,
                _ => 404,
            };
            let persist = keep_alive && !play;
            if persist {
                extra.push_str("Connection: keep-alive\r\n");
            }
            eprintln!("RTSP {method} {code} CSeq={cseq}");
            let reason = match code {
                200 => "OK",
                404 => "NOT FOUND",
                400 => "BAD REQUEST",
                403 => "Forbidden",
                _ => "Unsupported stream configuration",
            };
            let response=format!("RTSP/1.0 {code} {reason}\r\nCSeq: {cseq}\r\n{extra}Content-Length: {}\r\n\r\n{payload}",payload.len());
            outgoing = outgoing.checked_add(1).context("RTSP sequence exhausted")?;
            let mut record = vec![0; 24];
            record.extend_from_slice(response.as_bytes());
            ensure!(
                rtsp_record::seal(key, true, outgoing, &mut record),
                "RTSP reply encryption failed"
            );
            if play && !stop.load(Ordering::Acquire) {
                termination.start_media();
                self.control.activate()?;
            }
            socket.write_all(&record)?;
            socket.flush()?;
            if persist {
                continue;
            }
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(25));
                let _ = socket.shutdown(std::net::Shutdown::Write);
                let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
                let _ = socket.read(&mut [0u8; 64]);
            });
            if play {
                drop(listener);
                if let Some(desktop) = &self.desktop {
                    desktop.bind_capture();
                }
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let _windows = self.windows.as_deref().and_then(WindowsSessionSettings::begin);
                let _teardown = termination.on_teardown();
                playing.store(true, Ordering::Release);
                diagnostics.record(Event::SessionNegotiated);
                let ping_timeout = self.ping_timeout;
                return media::stream(
                    self.video.socket().local_addr()?.ip(),
                    self.audio,
                    self.audio_route,
                    key_id,
                    self.control,
                    self.video,
                    key,
                    mode.unwrap(),
                    self.output.as_deref(),
                    self.capture.as_deref(),
                    self.capture_adapter.as_deref(),
                    self.input,
                    self.prepared_display,
                    self.desktop.as_ref(),
                    self.live,
                    self.changes,
                    termination,
                    diagnostics,
                    ping_timeout,
                );
            }
            break;
            }
        }
        Ok(())
    }
}

struct Request<'a> {
    method: &'a str,
    target: &'a str,
    body: &'a str,
    cseq: u32,
    host: Option<&'a str>,
    keep_alive: bool,
}

impl<'a> Request<'a> {
    fn parse(msg: &'a str, session_id: &str) -> Result<Self> {
        let (head, body) = msg.split_once("\r\n\r\n").context("missing RTSP header")?;
        let (line, headers) = head.split_once("\r\n").context("missing RTSP headers")?;
        let mut request = line.split_whitespace();
        let method = request.next().context("missing RTSP method")?;
        let target = request.next().context("missing RTSP target")?;
        ensure!(request.next() == Some("RTSP/1.0"), "invalid RTSP request");
        let field = |name: &str| {
            headers
                .split("\r\n")
                .filter_map(|line| line.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        };
        let cseq = field("CSeq").context("missing CSeq")?.parse()?;
        let len = field("Content-Length").unwrap_or("0").parse::<usize>()?;
        ensure!(len == body.len(), "invalid SDP length");
        if let Some(id) = field("Session") {
            ensure!(id == session_id, "unexpected session ID");
        }
        let keep_alive = field("Connection").is_some_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("keep-alive"))
        });
        Ok(Self {
            method,
            target,
            body,
            cseq,
            host: field("Host"),
            keep_alive,
        })
    }
}

fn reject_request(socket: &mut TcpStream, key: &[u8; 16], outgoing: &mut u32, error: anyhow::Error) {
    eprintln!("Rejected RTSP record: {error}");
    if let Err(reply_error) = send_bad_request(socket, key, outgoing) {
        eprintln!("Unable to send encrypted RTSP error: {reply_error}");
    }
}

fn send_bad_request(socket: &mut TcpStream, key: &[u8; 16], outgoing: &mut u32) -> Result<()> {
    *outgoing = (*outgoing)
        .checked_add(1)
        .context("RTSP sequence exhausted")?;
    let mut record = vec![0; rtsp_record::HEADER];
    record.extend_from_slice(b"RTSP/1.0 400 BAD REQUEST\r\n\r\n");
    ensure!(
        rtsp_record::seal(key, true, *outgoing, &mut record),
        "RTSP error reply encryption failed"
    );
    socket.write_all(&record)?;
    Ok(())
}

#[cfg(test)]
fn read_request(socket: &mut TcpStream, key: &[u8; 16]) -> Result<(u32, String)> {
    read_request_with_timeout(socket, key, Duration::from_secs(2), &AtomicBool::new(false))
}

fn await_first_byte(
    socket: &mut TcpStream,
    timeout: Duration,
    stop: &AtomicBool,
) -> std::io::Result<Option<u8>> {
    use std::io::ErrorKind;
    let deadline = Instant::now() + timeout;
    let mut byte = [0u8; 1];
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        socket.set_read_timeout(Some(remaining.min(Duration::from_millis(50))))?;
        match socket.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
}

fn read_request_after_first_byte(
    socket: &mut TcpStream,
    first_byte: u8,
    key: &[u8; 16],
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<(u32, String)> {
    let deadline = Instant::now() + timeout;
    let mut header = [0; rtsp_record::HEADER];
    header[0] = first_byte;
    read_exact_before(socket, &mut header[1..], deadline, stop)?;
    finish_request_record(socket, header, key, deadline, stop)
}

#[cfg(test)]
fn read_request_with_timeout(
    socket: &mut TcpStream,
    key: &[u8; 16],
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<(u32, String)> {
    let deadline = Instant::now() + timeout;
    let mut header = [0; rtsp_record::HEADER];
    read_exact_before(socket, &mut header, deadline, stop)?;
    finish_request_record(socket, header, key, deadline, stop)
}

fn finish_request_record(
    socket: &mut TcpStream,
    header: [u8; rtsp_record::HEADER],
    key: &[u8; 16],
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<(u32, String)> {
    rtsp_request::decode(header, key, |body| {
        read_exact_before(socket, body, deadline, stop)?;
        Ok(())
    })
}

fn read_exact_before(
    socket: &mut TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    use std::io::ErrorKind;

    let mut received = 0;
    while received < buffer.len() {
        if stop.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                ErrorKind::TimedOut,
                "RTSP record read deadline expired",
            ));
        }
        // Allow shutdown to interrupt an incomplete record while preserving
        // the same overall deadline across the header and payload.
        socket.set_read_timeout(Some(remaining.min(Duration::from_millis(50))))?;
        match socket.read(&mut buffer[received..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(size) => received += size,
            Err(error) if matches!(
                error.kind(),
                ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
            ) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Shutdown, UdpSocket};

    fn active_session(owner: Vec<u8>, done: Arc<AtomicBool>) -> Active {
        let (live, _changes) = media::LiveCapture::channel();
        Active {
            lease: None,
            encoder: Selection {
                backend: crate::encoder_policy::Backend::Nvenc,
                support: crate::codec_support::CodecSupport::AVC_ONLY,
            },
            live,
            app_id: 1,
            playing: Arc::new(AtomicBool::new(false)),
            owner,
            stop: Arc::new(SessionStop::default()),
            done,
            desktop: None,
        }
    }

    fn test_sessions(active: Active) -> Sessions {
        Sessions {
            registry: Arc::new(Mutex::new(Registry {
                active: vec![active],
                rtsp: Some(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()),
                ..Registry::default()
            })),
            diagnostics: Arc::new(Diagnostics::default()),
            media_udp: crate::media_udp::MediaUdp::default(),
            control_host: crate::control_transport::ControlHost::default(),
            base: 0,
            audio_sinks: None,
            audio_route: Arc::default(),
            display_modes: DisplayModes::default(),
            fec_percentage: crate::stream_budget::DEFAULT_FEC_PERCENT,
            ping_timeout: Duration::from_secs(1),
            input: crate::input::Settings::read(""),
            windows: Arc::default(),
            teardown_watchdog: None,
        }
    }

    #[test]
    fn completed_session_is_removed_before_status_is_reported() {
        let done = Arc::new(AtomicBool::new(true));
        let sessions = test_sessions(active_session(vec![1, 2, 3], done));
        assert_eq!(sessions.status(), (None, 0));
        assert!(sessions.registry.lock().unwrap().active.is_empty());
    }

    #[test]
    fn late_old_session_completion_cannot_prune_same_owner_reconnect() {
        let owner = vec![0xa1; 32];
        let old_done = Arc::new(AtomicBool::new(false));
        let sessions = test_sessions(active_session(owner.clone(), old_done.clone()));
        old_done.store(true, Ordering::Release);
        let new_done = Arc::new(AtomicBool::new(false));
        sessions.registry.lock().unwrap().active.push(active_session(owner.clone(), new_done.clone()));

        finish_active_session(&Arc::downgrade(&sessions.registry), &old_done);

        let registry = sessions.registry.lock().unwrap();
        let active = registry.active.first().expect("new session remains registered");
        assert_eq!(active.owner, owner);
        assert!(Arc::ptr_eq(&active.done, &new_done));
        assert!(!active.done.load(Ordering::Acquire));
    }

    #[test]
    fn pending_session_is_not_pruned() {
        let sessions = test_sessions(active_session(
            vec![0x5a; 32],
            Arc::new(AtomicBool::new(false)),
        ));
        assert_eq!(sessions.status(), (Some(1), 0));
        assert_eq!(sessions.registry.lock().unwrap().active.len(), 1);
    }

    #[test]
    fn native_display_never_applies_an_unavailable_explicit_output_to_the_default() {
        let request = Query::from([
            ("mode".into(), "1280x720x60".into()),
            ("sops".into(), "1".into()),
        ]);
        let config = "dd_configuration_option=verify_only";
        let default_output = VideoSettings::read(config);
        let default = NativeDisplay::for_launch(&default_output, None, false, &request).unwrap();
        assert_eq!(default.mode.unwrap().resolution, Some([1280, 720]));
        let selected_output = VideoSettings::read(&format!("{config}\noutput_name=external"));
        assert_eq!(NativeDisplay::for_launch(&selected_output, None, false, &request), None);
        assert_eq!(
            NativeDisplay::for_launch(&selected_output, Some("selected-id"), false, &request),
            Some(default),
        );
        assert_eq!(
            NativeDisplay::for_launch(&selected_output, Some("selected-id"), true, &request),
            None,
        );
    }

    #[test]
    fn invalid_display_requests_leave_pending_recovery_alone_while_disabled_requests_revert() {
        let request = Query::from([
            ("mode".into(), "-1x720x60".into()),
            ("sops".into(), "1".into()),
        ]);
        for config in [
            "dd_configuration_option=ensure_primary",
            "dd_configuration_option=ensure_primary\ndd_resolution_option=manual\ndd_manual_resolution=invalid",
            "dd_configuration_option=ensure_primary\ndd_mode_remapping={invalid",
        ] {
            assert_eq!(
                NativeDisplay::for_launch(&VideoSettings::read(config), None, false, &request),
                None,
            );
        }
        assert_eq!(
            NativeDisplay::for_launch(&VideoSettings::read("dd_configuration_option=disabled"), None, false, &request),
            Some(NativeDisplay::default()),
        );
    }

    #[test]
    fn desktop_admission_pins_one_output_and_resumes_after_failed_or_successful_switch() {
        let route = DesktopRoute {
            output: Some("first monitor".into()),
            display: Some(NativeDisplay { hdr: Some(true), ..Default::default() }),
            local_playback: false,
        };
        let first = DesktopLease::new(route, None);
        let group = &first.0;
        let change = first.begin_capture_change().unwrap();
        assert!(first.begin_capture_change().is_none());
        assert!(DesktopLease::share(group.clone()).is_none());
        drop(change);
        let (second, unchanged) = DesktopLease::share(group.clone()).unwrap();
        assert_eq!(unchanged.output.as_deref(), Some("first monitor"));
        assert_eq!(unchanged.display.unwrap().hdr, Some(true));
        assert!(first.begin_capture_change().is_none());
        assert!(second.begin_capture_change().is_none());
        drop(second);
        let change = first.begin_capture_change().unwrap();
        assert!(DesktopLease::share(group.clone()).is_none());
        change.switched("second monitor".into());
        let (_, current) = DesktopLease::share(group.clone()).unwrap();
        assert_eq!(current.output.as_deref(), Some("second monitor"));
        assert!(current.display.unwrap().mode.is_none());
        assert!(!current.local_playback);
        let change = first.begin_capture_change().unwrap();
        let group = Arc::downgrade(group);
        drop(first);
        assert!(group.upgrade().is_none());
        change.switched("third monitor".into());
    }

    #[test]
    fn finishing_one_viewer_preserves_the_other_and_its_owner() {
        let first_done = Arc::new(AtomicBool::new(false));
        let first = active_session(vec![1], first_done.clone());
        let first_stop = first.stop.clone();
        first.playing.store(true, Ordering::Release);
        let second = active_session(vec![2], Arc::new(AtomicBool::new(false)));
        let second_stop = second.stop.clone();
        second.playing.store(true, Ordering::Release);
        let sessions = test_sessions(first);
        sessions.registry.lock().unwrap().active.push(second);
        assert_eq!(sessions.status(), (Some(1), 2));
        assert_eq!(sessions.cancel(&[3], Duration::ZERO), CancelOutcome::NotOwner);
        assert_eq!(sessions.cancel(&[1], Duration::ZERO), CancelOutcome::StillStopping);
        assert!(first_stop.flag().load(Ordering::Acquire));
        assert!(!second_stop.flag().load(Ordering::Acquire));

        finish_active_session(&Arc::downgrade(&sessions.registry), &first_done);
        assert_eq!(sessions.status(), (Some(1), 1));
        assert!(sessions.display_busy(&[0; 32]));
        sessions.stop_clients(|owner| owner == [2]);
        assert!(second_stop.flag().load(Ordering::Acquire));
    }

    #[test]
    fn cancel_acknowledges_after_media_and_owned_application_complete() {
        let done = Arc::new(AtomicBool::new(false));
        let active = active_session(vec![1], done.clone());
        let stop = active.stop.clone();
        let app = ApplicationSession::new(active.app_id, &[1], &stop);
        let sessions = test_sessions(active);
        sessions.registry.lock().unwrap().application = Some(app.clone());

        assert_eq!(sessions.cancel(&[2], Duration::ZERO), CancelOutcome::NotOwner);
        assert!(!app.stop.load(Ordering::Acquire));
        assert_eq!(sessions.cancel(&[1], Duration::ZERO), CancelOutcome::StillStopping);
        finish_active_session(&Arc::downgrade(&sessions.registry), &done);
        assert_eq!(sessions.cancel(&[1], Duration::ZERO), CancelOutcome::StillStopping);
        app.done.store(true, Ordering::Release);
        assert_eq!(sessions.cancel(&[1], Duration::ZERO), CancelOutcome::Finished);
        assert_eq!(sessions.status(), (None, 0));
    }

    #[test]
    fn shutdown_closes_rtsp_listener_and_cancels_incomplete_reads() {
        for complete_header in [false, true] {
            let done = Arc::new(AtomicBool::new(false));
            let active = active_session(vec![1, 2, 3], done.clone());
            let stop = active.stop.clone();
            let playing = active.playing.clone();
            let encoder = active.encoder;
            let sessions = test_sessions(active);
            let listener = sessions.registry.lock().unwrap()
                .rtsp.as_ref().unwrap().try_clone().unwrap();
            let addr = listener.local_addr().unwrap();
            let registry = Arc::downgrade(&sessions.registry);
            let transport = test_transport(loopback(), encoder);
            let key = [0x37; 16];
            let worker = thread::spawn(move || {
                let result = transport.run(
                    listener,
                    loopback(),
                    &key,
                    0,
                    &stop,
                    &playing,
                    &Diagnostics::default(),
                );
                finish_active_session(&registry, &done);
                result
            });

            let options = exchange_request(loopback(), addr.port(), &key, 1, "OPTIONS", "/", "")
                .unwrap();
            assert!(options.starts_with("RTSP/1.0 200"));
            let mut socket = TcpStream::connect(addr).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut record = vec![0; rtsp_record::HEADER];
            record.extend_from_slice(b"OPTIONS / RTSP/1.0\r\nCSeq: 2\r\n\r\n");
            assert!(rtsp_record::seal(&key, false, 2, &mut record));
            let sent = if complete_header { rtsp_record::HEADER + 1 } else { 8 };
            socket.write_all(&record[..sent]).unwrap();
            thread::sleep(Duration::from_millis(120));

            let started = Instant::now();
            sessions.shutdown();
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(worker.join().unwrap().is_ok());
            let mut reply = Vec::new();
            match socket.read_to_end(&mut reply) {
                Ok(_) => (),
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => (),
                Err(error) => panic!("expected RTSP socket closure: {error}"),
            }
            assert!(reply.is_empty());
            assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_err());
            assert_eq!(sessions.status(), (None, 0));
            sessions.shutdown();
        }
    }

    #[test]
    fn rtsp_record_can_span_multiple_cancellation_checks() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            read_request(&mut tcp, &[0x5a; 16]).unwrap()
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let mut record = vec![0; rtsp_record::HEADER];
        record.extend_from_slice(b"OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n");
        assert!(rtsp_record::seal(&[0x5a; 16], false, 1, &mut record));
        let (header, body) = record.split_at(rtsp_record::HEADER);
        client.write_all(&header[..8]).unwrap();
        thread::sleep(Duration::from_millis(80));
        client.write_all(&header[8..]).unwrap();
        thread::sleep(Duration::from_millis(80));
        client.write_all(body).unwrap();
        assert_eq!(
            server.join().unwrap(),
            (1, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n".into())
        );
    }

    fn loopback() -> HostAddress {
        "127.0.0.1".parse().unwrap()
    }

    fn test_transport(address: HostAddress, encoder: Selection) -> Transport {
        Transport::new(
            &crate::media_udp::MediaUdp::default(),
            &crate::control_transport::ControlHost::default(),
            address, address, None, encoder, Weak::new(),
        )
            .unwrap()
    }

    fn exchange(port: u16, key: &[u8; 16], seq: u32, method: &str) -> Option<String> {
        exchange_to(loopback(), port, key, seq, method)
    }

    fn exchange_to(
        address: HostAddress,
        port: u16,
        key: &[u8; 16],
        seq: u32,
        method: &str,
    ) -> Option<String> {
        exchange_request(address, port, key, seq, method, "/", "")
    }

    fn exchange_request(
        address: HostAddress,
        port: u16,
        key: &[u8; 16],
        seq: u32,
        method: &str,
        target: &str,
        body: &str,
    ) -> Option<String> {
        let mut record = exchange_raw(address, port, key, seq, method, target, body);
        if record.is_empty() {
            return None;
        }
        assert!(rtsp_record::open(key, true, &mut record));
        String::from_utf8(record.split_off(24)).ok()
    }

    fn exchange_raw(
        address: HostAddress,
        port: u16,
        key: &[u8; 16],
        seq: u32,
        method: &str,
        target: &str,
        body: &str,
    ) -> Vec<u8> {
        let mut socket = TcpStream::connect(address.with_port(port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = vec![0; 24];
        write!(
            request,
            "{method} {target} RTSP/1.0\r\nCSeq: {seq}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        assert!(rtsp_record::seal(key, false, seq, &mut request));
        socket.write_all(&request).unwrap();
        let mut record = vec![];
        socket.read_to_end(&mut record).unwrap();
        record
    }

    fn rejected_record(input: &[u8], timeout: Duration, close_write: bool) -> (u32, String) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let key = [0x61; 16];
        let server_key = key;
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut outgoing = 0;
            assert!(read_request_with_timeout(
                &mut socket, &server_key, timeout, &AtomicBool::new(false)
            ).is_err());
            send_bad_request(&mut socket, &server_key, &mut outgoing).unwrap();
            outgoing
        });
        let mut client = TcpStream::connect(address).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        client.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
        client.write_all(input).unwrap();
        if close_write {
            client.shutdown(Shutdown::Write).unwrap();
        }
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let outgoing = server.join().unwrap();
        assert!(rtsp_record::open(&key, true, &mut response));
        assert_eq!(u32::from_be_bytes(response[4..8].try_into().unwrap()), outgoing);
        let text = String::from_utf8(response.split_off(24)).unwrap();
        assert_eq!(
            text,
            "RTSP/1.0 400 BAD REQUEST\r\n\r\n"
        );
        (outgoing, text)
    }

    #[test]
    fn malformed_oversized_and_unauthenticated_records_get_encrypted_400_then_close() {
        let mut oversized = vec![0; rtsp_record::HEADER];
        oversized[..4].copy_from_slice(&(0x8001_0001u32).to_be_bytes());
        let mut unauthenticated = vec![0; 24];
        unauthenticated[..4].copy_from_slice(&(0x8000_0001u32).to_be_bytes());
        unauthenticated.extend_from_slice(&[0; 1]);
        for input in [&[][..], &[0; 8][..], oversized.as_slice(), unauthenticated.as_slice()] {
            assert_eq!(
                rejected_record(input, Duration::from_millis(100), true).0,
                1,
                "input length {}",
                input.len()
            );
        }
        // An idle peer is bounded by the socket's existing read timeout and
        // receives the same authenticated error response before this socket closes.
        assert_eq!(
            rejected_record(&[], Duration::from_millis(100), false).0,
            1
        );
    }

    #[test]
    fn encrypted_record_within_the_existing_rust_limit_is_accepted() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let key = [0x62; 16];
        let server_key = key;
        let payload_len = MAX_RTSP_PAYLOAD_SIZE as usize;
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            read_request(&mut socket, &server_key).unwrap()
        });
        let mut client = TcpStream::connect(address).unwrap();
        let mut record = vec![0; rtsp_record::HEADER + payload_len];
        record[rtsp_record::HEADER..].fill(b'A');
        assert!(rtsp_record::seal(&key, false, 7, &mut record));
        client.write_all(&record).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let (sequence, message) = server.join().unwrap();
        assert_eq!(sequence, 7);
        assert_eq!(message.len(), payload_len);
    }

    #[test]
    fn repeated_partial_header_reads_share_one_total_deadline() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let key = [0x63; 16];
        let server_key = key;
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
            let started = Instant::now();
            let mut outgoing = 0;
            assert!(read_request_with_timeout(
                &mut socket,
                &server_key,
                Duration::from_millis(200),
                &AtomicBool::new(false),
            )
            .is_err());
            assert!(started.elapsed() < Duration::from_secs(1));
            send_bad_request(&mut socket, &server_key, &mut outgoing).unwrap();
        });
        let mut client = TcpStream::connect(address).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut trickle = client.try_clone().unwrap();
        let writer = thread::spawn(move || {
            for _ in 0..40 {
                if trickle.write_all(&[0]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let expected = b"RTSP/1.0 400 BAD REQUEST\r\n\r\n";
        let mut response = vec![0; rtsp_record::HEADER + expected.len()];
        // The sender may still be writing as the server rejects the record.
        // Read the response itself without requiring a clean TCP close.
        client.read_exact(&mut response).unwrap();
        server.join().unwrap();
        let _ = writer.join();
        assert!(rtsp_record::open(&key, true, &mut response));
        assert_eq!(&response[rtsp_record::HEADER..], expected);
    }

    #[test]
    fn describe_returns_complete_sunshine_sdp_over_encrypted_rtsp() {
        use crate::{codec_support::CodecSupport, encoder_policy::Backend, stream_budget::AudioLayout};
        use std::fmt::Write as _;

        let cases = [
            // HEVC mode, AV1 mode, RFI, gamepads, custom launch map, visible custom SDP rows.
            (1, 1, false, false, "", None),
            (2, 1, true, true, "642543210", Some(["642543102", "642543210"])),
            (1, 3, true, false, "85376543210", Some(["85376532104", "85376543210"])),
            (3, 2, false, true, "642012344", None),
            (2, 2, false, false, "642012345\r\na=unexpected", None),
        ];
        for (hevc, av1, invalidate, gamepads, custom, custom_rows) in cases {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let key = [0x3b; 16];
            let stop = SessionStop::default();
            let mut transport = test_transport(loopback(), Selection {
                backend: Backend::Nvenc,
                support: CodecSupport { hevc, av1, invalidate, ..CodecSupport::AVC_ONLY },
            });
            transport.surround = AudioLayout::custom(custom);
            let controller = if gamepads { "enabled" } else { "disabled" };
            transport.input = crate::input::Settings::read(&format!(
                "native_pen_touch = disabled\ncontroller = {controller}\ngamepad = ds4\n"
            ));
            let response = thread::scope(|scope| {
                let worker = scope.spawn(|| transport.run(listener, loopback(), &key, 0, &stop,
                    &AtomicBool::new(false), &Diagnostics::default()));
                let result = std::panic::catch_unwind(|| exchange(port, &key, 19, "DESCRIBE"));
                stop.request();
                worker.join().unwrap().unwrap();
                result.unwrap().unwrap()
            });

            let touch_available = gamepads && vigem_rust::Client::connect().is_ok();
            let mut body = format!("a=x-ss-general.featureFlags:{}\n", if touch_available { 2 } else { 0 });
            body.push_str("a=x-ss-general.encryptionSupported:7\na=x-ss-general.encryptionRequested:7\n");
            if invalidate { body.push_str("a=x-nv-video[0].refPicInvalidation:1\n"); }
            if hevc != 1 { body.push_str("sprop-parameter-sets=AAAAAU\n"); }
            if av1 != 1 { body.push_str("a=rtpmap:98 AV1/90000\n"); }
            let standard = ["21101", "21101", "642012453", "660012345", "85301245673", "88001234567"];
            for row in custom_rows.into_iter().flatten().chain(standard) {
                writeln!(body, "a=fmtp:97 surround-params={row}").unwrap();
            }
            assert_eq!(response, format!("RTSP/1.0 200 OK\r\nCSeq: 19\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        }
    }

    #[test]
    fn negotiated_rtsp_session_reports_capabilities_and_recovers_from_a_rejected_offer() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = SessionStop::default();
        let playing = AtomicBool::new(false);
        let key = [0x37; 16];
        let transport = test_transport(
            loopback(),
            Selection {
                backend: crate::encoder_policy::Backend::Nvenc,
                support: crate::codec_support::CodecSupport {
                    hevc: 3,
                    av1: 3,
                    invalidate: true,
                    ..crate::codec_support::CodecSupport::AVC_ONLY
                },
            },
        );
        let session = transport.id.clone();
        let ping = transport.ping.clone();
        let connect = transport.connect;
        let ports = [
            ("audio", transport.audio.socket().local_addr().unwrap().port()),
            ("video", transport.video.socket().local_addr().unwrap().port()),
            ("control", transport.control.local_addr().port()),
        ];

        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                transport.run(
                    listener,
                    loopback(),
                    &key,
                    0,
                    &stop,
                    &playing,
                    &Diagnostics::default(),
                )
            });
            let result = std::panic::catch_unwind(|| {
                // Exercise the production accept loop and then negotiate on the
                // same session to verify only the rejected socket was closed.
                let mut rejected = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                rejected.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                rejected.write_all(&[0; 8]).unwrap();
                rejected.shutdown(Shutdown::Write).unwrap();
                let mut error = Vec::new();
                rejected.read_to_end(&mut error).unwrap();
                assert!(rtsp_record::open(&key, true, &mut error));
                assert_eq!(
                    &error[rtsp_record::HEADER..],
                    b"RTSP/1.0 400 BAD REQUEST\r\n\r\n"
                );
                let mut rejected = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
                rejected.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut record = vec![0; rtsp_record::HEADER];
                record.extend_from_slice(b"OPTIONS / RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 1\r\n\r\n");
                assert!(rtsp_record::seal(&key, false, 1, &mut record));
                rejected.write_all(&record).unwrap();
                let mut error = Vec::new();
                rejected.read_to_end(&mut error).unwrap();
                assert!(rtsp_record::open(&key, true, &mut error));
                assert_eq!(
                    &error[rtsp_record::HEADER..],
                    b"RTSP/1.0 400 BAD REQUEST\r\n\r\n"
                );
                let mut seq = 1u32;
                let mut request = |method: &str, target: &str, body: &str, code: &str| {
                    seq += 1;
                    let response = exchange_request(loopback(), port, &key, seq, method, target, body)
                        .expect("authenticated RTSP response");
                    let (headers, payload) = response.split_once("\r\n\r\n").unwrap();
                    let status = headers.lines().next().unwrap();
                    assert_eq!(status.split_whitespace().nth(1).unwrap(), code);
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .unwrap();
                    assert_eq!(length.parse::<usize>().unwrap(), payload.len());
                    assert!(headers.lines().any(|line| line == format!("CSeq: {seq}")));
                    response
                };
                request("SETUP", "streamid=video", "", "455");
                let description = request("DESCRIBE", "/", "", "200");
                for field in [
                    "a=x-ss-general.featureFlags:",
                    "a=x-ss-general.encryptionSupported:7",
                    "a=x-ss-general.encryptionRequested:7",
                    "a=x-nv-video[0].refPicInvalidation:1",
                    "sprop-parameter-sets=AAAAAU",
                    "a=rtpmap:98 AV1/90000",
                    "a=fmtp:97 surround-params=",
                ] {
                    assert!(description.contains(field), "missing DESCRIBE field {field}");
                }
                for target in ["streamid", "streamid=", "streamid=microphone", "streamid=VIDEO"] {
                    request("SETUP", target, "", "404");
                }
                for (channel, udp_port) in ports {
                    for target in [
                        format!("streamid={channel}"),
                        format!("rtsp://localhost/session/track={channel}/0/0"),
                    ] {
                        let reply = request("SETUP", &target, "", "200");
                        assert!(reply.contains(&format!("\r\nSession: {session};timeout = 90\r\n")));
                        assert!(reply.contains(&format!("\r\nTransport: server_port={udp_port}\r\n")));
                        if channel == "control" {
                            assert!(reply.contains(&format!("\r\nX-SS-Connect-Data: {connect}\r\n")));
                        } else {
                            assert!(reply.contains(&format!("\r\nX-SS-Ping-Payload: {ping}\r\n")));
                        }
                    }
                }
                let sdp = crate::media::TEST_STEREO_SDP;
                request("ANNOUNCE", "/", sdp, "200");
                let malformed = sdp.replace("a=x-nv-video[0].clientViewportWd:1280\r\n", "");
                let bad_request = request("ANNOUNCE", "/", &malformed, "400");
                assert!(bad_request.starts_with("RTSP/1.0 400 BAD REQUEST\r\n"));
                let insufficient_encryption = sdp.replace("encryptionEnabled:7", "encryptionEnabled:2");
                let forbidden = request("ANNOUNCE", "/", &insufficient_encryption, "403");
                assert!(forbidden.starts_with("RTSP/1.0 403 Forbidden\r\n"));
                request("PLAY", "/", "", "455");
                let duration = |ms: u32| sdp.replace("packetDuration:5", &format!("packetDuration:{ms}"));
                request("ANNOUNCE", "/", &duration(20), "200");
                request("ANNOUNCE", "/", &duration(30), "461");
                request("PLAY", "/", "", "455");
                request("ANNOUNCE", "/", &duration(40), "200");
                request("ANNOUNCE", "/", &duration(60), "200");
                let play = request("PLAY", "/", "", "200");
                assert!(play.starts_with("RTSP/1.0 200 OK\r\n"));
            });
            stop.request();
            if let Err(failure) = result {
                std::panic::resume_unwind(failure);
            }
            worker.join().unwrap().unwrap();
            assert!(playing.load(Ordering::Acquire));
        });
    }

    #[test]
    fn resume_preserves_or_overrides_the_retained_audio_preference() {
        assert!(!playback_mode(None, None).unwrap());
        assert!(playback_mode(Some("1"), None).unwrap());
        assert!(playback_mode(None, Some(true)).unwrap());
        assert!(!playback_mode(None, Some(false)).unwrap());
        assert!(!playback_mode(Some("0"), Some(true)).unwrap());
        assert!(playback_mode(Some("1"), Some(false)).unwrap());
        assert!(playback_mode(Some("invalid"), Some(true)).is_err());
    }

    #[test]
    fn continuous_audio_defaults_to_off_and_accepts_signed_numeric_flags() {
        for (input, expected) in [
            (None, false),
            (Some("0"), false),
            (Some("000"), false),
            (Some("-0"), false),
            (Some("1"), true),
            (Some("-1"), true),
            (Some("2"), true),
        ] {
            assert_eq!(continuous_audio(input).unwrap(), expected, "{input:?}");
        }
        for input in ["", "on", "0x1", "9223372036854775808"] {
            assert!(continuous_audio(Some(input)).is_err(), "{input}");
        }
    }

    #[test]
    fn rtsp_rejects_unauthenticated_records_replays_and_premature_play() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = SessionStop::default();
        let key = [0x41; 16];
        thread::scope(|scope| {
            scope.spawn(|| {
                let encoder = Selection {
                    backend: crate::encoder_policy::Backend::Nvenc,
                    support: crate::codec_support::CodecSupport::AVC_ONLY,
                };
                test_transport(loopback(), encoder)
                    .run(
                        listener,
                        loopback(),
                        &key,
                        0,
                        &stop,
                        &AtomicBool::new(false),
                        &Diagnostics::default(),
                    )
                    .unwrap()
            });
            let result = std::panic::catch_unwind(|| {
                assert!(!exchange_raw(loopback(), port, &[0x42; 16], 1, "OPTIONS", "/", "").is_empty());
                assert!(exchange(port, &key, 1, "PLAY")
                    .unwrap()
                    .starts_with("RTSP/1.0 455"));
                assert!(exchange(port, &key, 1, "OPTIONS").is_none());
                let unknown = exchange(port, &key, 2, "UNKNOWN").unwrap();
                assert!(unknown.starts_with("RTSP/1.0 404 NOT FOUND\r\n"));
                assert!(unknown.contains("\r\nCSeq: 2\r\n"));
                assert!(exchange(port, &key, 3, "DESCRIBE")
                    .unwrap()
                    .starts_with("RTSP/1.0 200"));
                assert!(exchange(port, &key, 4, "SETUP")
                    .unwrap()
                    .starts_with("RTSP/1.0 404 NOT FOUND"));
                let reply = exchange(port, &key, 5, "OPTIONS").unwrap();
                assert!(reply.starts_with("RTSP/1.0 200"));
                assert!(reply.contains("\r\nCSeq: 5\r\n"));
            });
            stop.request();
            if let Err(failure) = result {
                std::panic::resume_unwind(failure);
            }
        });
    }

    #[test]
    fn authenticated_rtsp_and_udp_bindings_work_over_both_tcp_families() {
        let listener = Bind::configured("address_family=both").unwrap().tcp(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let encoder = Selection {
            backend: crate::encoder_policy::Backend::Nvenc,
            support: crate::codec_support::CodecSupport::AVC_ONLY,
        };
        for address in [loopback(), "::1".parse().unwrap()] {
            let transport = test_transport(address, encoder);
            let client = UdpSocket::bind(address.with_port(0)).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            for (socket, tag) in [
                (transport.video.socket(), b'V'),
                (transport.audio.socket(), b'A'),
            ] {
                let bound = socket.local_addr().unwrap();
                assert_eq!(HostAddress::from(bound), address);
                socket.send_to(&[tag], client.local_addr().unwrap()).unwrap();
                let mut byte = [0];
                let (received, source) = client.recv_from(&mut byte).unwrap();
                assert_eq!((received, source, byte[0]), (1, bound, tag));
            }
            let peer = listener.try_clone().unwrap();
            let stop = SessionStop::default();
            let key = [0x79; 16];
            thread::scope(|scope| {
                scope.spawn(|| {
                    transport
                        .run(peer, address, &key, 0, &stop, &AtomicBool::new(false), &Diagnostics::default())
                        .unwrap();
                });
                let result = std::panic::catch_unwind(|| {
                    assert!(!exchange_raw(address, port, &[0x61; 16], 1, "OPTIONS", "/", "").is_empty());
                    assert!(exchange_to(address, port, &key, 2, "DESCRIBE")
                        .unwrap().starts_with("RTSP/1.0 200"));
                });
                stop.request();
                if let Err(failure) = result {
                    std::panic::resume_unwind(failure);
                }
            });
        }
    }

    #[test]
    fn preconnected_rtsp_socket_is_not_poisoned_across_two_second_control_handshake() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = SessionStop::default();
        let key = [0x52; 16];
        let mut transport = test_transport(
            loopback(),
            Selection {
                backend: crate::encoder_policy::Backend::Nvenc,
                support: crate::codec_support::CodecSupport::AVC_ONLY,
            },
        );
        transport.ping_timeout = Duration::from_secs(5);
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                transport.run(
                    listener,
                    loopback(),
                    &key,
                    0,
                    &stop,
                    &AtomicBool::new(false),
                    &Diagnostics::default(),
                )
            });
            let result = std::panic::catch_unwind(|| {
                // Match Moonlight rtsp_tcp.rs wire order: connect #1 and send OPTIONS,
                // immediately preconnect #2 before reading #1's reply, then wait >2s
                // (simulating ENet connectControlStream retries) before sending DESCRIBE on #2.
                let mut first = TcpStream::connect(addr).unwrap();
                first.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut opt = vec![0; 24];
                write!(opt, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\nContent-Length: 0\r\n\r\n").unwrap();
                assert!(rtsp_record::seal(&key, false, 1, &mut opt));
                first.write_all(&opt).unwrap();

                let mut preconnected = TcpStream::connect(addr).unwrap();
                preconnected
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut opt_reply = Vec::new();
                first.read_to_end(&mut opt_reply).unwrap();
                assert!(rtsp_record::open(&key, true, &mut opt_reply));
                assert!(String::from_utf8(opt_reply.split_off(24))
                    .unwrap()
                    .starts_with("RTSP/1.0 200 OK"));

                thread::sleep(Duration::from_millis(2150));
                let mut req = vec![0; 24];
                write!(req, "DESCRIBE / RTSP/1.0\r\nCSeq: 2\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
                assert!(rtsp_record::seal(&key, false, 2, &mut req));
                preconnected.write_all(&req).unwrap();
                let mut reply = Vec::new();
                preconnected.read_to_end(&mut reply).unwrap();
                assert!(rtsp_record::open(&key, true, &mut reply));
                let text = String::from_utf8(reply.split_off(24)).unwrap();
                assert!(text.starts_with("RTSP/1.0 200 OK\r\nCSeq: 2\r\n"), "got: {text}");
            });
            stop.request();
            worker.join().unwrap().unwrap();
            if let Err(failure) = result {
                std::panic::resume_unwind(failure);
            }
        });
    }

    #[test]
    fn persistent_rtsp_keep_alive_completes_handshake_on_one_tcp_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = SessionStop::default();
        let playing = AtomicBool::new(false);
        let key = [0x47; 16];
        let transport = test_transport(
            loopback(),
            Selection {
                backend: crate::encoder_policy::Backend::Nvenc,
                support: crate::codec_support::CodecSupport::AVC_ONLY,
            },
        );
        let session = transport.id.clone();

        fn read_framed_reply(socket: &mut TcpStream, key: &[u8; 16]) -> String {
            let mut header = [0u8; rtsp_record::HEADER];
            socket.read_exact(&mut header).unwrap();
            let size = rtsp_record::encrypted_payload_length(header[..4].try_into().unwrap()).unwrap() as usize;
            let mut record = vec![0u8; rtsp_record::HEADER + size];
            record[..rtsp_record::HEADER].copy_from_slice(&header);
            socket.read_exact(&mut record[rtsp_record::HEADER..]).unwrap();
            assert!(rtsp_record::open(key, true, &mut record));
            String::from_utf8(record.split_off(rtsp_record::HEADER)).unwrap()
        }

        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                transport.run(
                    listener,
                    loopback(),
                    &key,
                    0,
                    &stop,
                    &playing,
                    &Diagnostics::default(),
                )
            });
            let result = std::panic::catch_unwind(|| {
                let mut stream = TcpStream::connect(addr).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut seq = 0u32;
                let mut send = |method: &str, target: &str, headers: &str, body: &str, keep_alive: bool| {
                    seq += 1;
                    let mut req = vec![0u8; rtsp_record::HEADER];
                    let ka = if keep_alive { "Connection: keep-alive\r\n" } else { "" };
                    write!(
                        req,
                        "{method} {target} RTSP/1.0\r\nCSeq: {seq}\r\n{ka}{headers}Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    assert!(rtsp_record::seal(&key, false, seq, &mut req));
                    stream.write_all(&req).unwrap();
                    read_framed_reply(&mut stream, &key)
                };

                let r1 = send("OPTIONS", "/", "", "", true);
                assert!(r1.starts_with("RTSP/1.0 200 OK\r\n") && r1.contains("\r\nConnection: keep-alive\r\n"));
                let r2 = send("DESCRIBE", "/", "", "", true);
                assert!(r2.starts_with("RTSP/1.0 200 OK\r\n") && r2.contains("\r\nConnection: keep-alive\r\n"));
                for channel in ["audio", "video", "control"] {
                    let r = send(
                        "SETUP",
                        &format!("streamid={channel}/0/0"),
                        &format!("Session: {session}\r\n"),
                        "",
                        true,
                    );
                    assert!(r.starts_with("RTSP/1.0 200 OK\r\n") && r.contains("\r\nConnection: keep-alive\r\n"));
                }
                let r6 = send(
                    "ANNOUNCE",
                    "/",
                    &format!("Session: {session}\r\n"),
                    crate::media::TEST_STEREO_SDP,
                    true,
                );
                assert!(r6.starts_with("RTSP/1.0 200 OK\r\n") && r6.contains("\r\nConnection: keep-alive\r\n"));
                let r7 = send("PLAY", "/", &format!("Session: {session}\r\n"), "", false);
                assert!(r7.starts_with("RTSP/1.0 200 OK\r\n") && !r7.contains("Connection: keep-alive"));
                // Verify the Host closes the persistent TCP socket after PLAY and begins streaming.
                let mut eof = Vec::new();
                let _ = stream.read_to_end(&mut eof);
                assert!(eof.is_empty());
            });
            stop.request();
            if let Err(failure) = result {
                std::panic::resume_unwind(failure);
            }
            worker.join().unwrap().unwrap();
            assert!(playing.load(Ordering::Acquire));
        });
    }
}
