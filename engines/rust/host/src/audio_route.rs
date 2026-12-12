use crate::engine_config::AudioSinks;
#[path = "audio_display_context.rs"]
mod display_context;
pub(crate) use display_context::{recover_display_context, DisplayAudioContext};
#[cfg(target_arch = "x86_64")]
#[path = "steam_speaker_package.rs"]
mod steam_package;
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use windows::{
    core::{IUnknown_Vtbl, Interface, GUID, HRESULT, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::{
            PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
        },
        Media::Audio::*,
        System::Com::{
            StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            *,
        },
    },
};

pub struct Route {
    pub sinks: AudioSinks,
    pub local_playback: bool,
    pub continuous: bool,
    pub ownership: Arc<AudioRouteCoordinator>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RouteKey {
    physical: Option<String>,
    virtual_sink: Option<String>,
    local_playback: bool,
    channels: u8,
}

struct ActiveRoute<T> {
    key: RouteKey,
    users: usize,
    lease: T,
}

struct SharedRoute<T> {
    active: Mutex<Option<ActiveRoute<T>>>,
}

impl<T> Default for SharedRoute<T> {
    fn default() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }
}

impl<T> SharedRoute<T> {
    fn acquire(&self, key: RouteKey, create: impl FnOnce() -> Result<T>) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if let Some(current) = active.as_mut() {
            ensure!(
                current.key == key,
                "audio output route conflicts with active stream"
            );
            current.users = current
                .users
                .checked_add(1)
                .context("audio route user count exhausted")?;
            return Ok(());
        }
        *active = Some(ActiveRoute {
            key,
            users: 1,
            lease: create()?,
        });
        Ok(())
    }

    fn release(&self, key: &RouteKey) {
        let mut active = self.active.lock().unwrap();
        let Some(current) = active.as_mut() else {
            return;
        };
        if &current.key != key {
            return;
        }
        current.users -= 1;
        if current.users == 0 {
            // Keep the mutex held through OutputLease::drop and its journaled
            // endpoint restoration so a new route cannot race that rollback.
            drop(active.take());
        }
    }
}

#[derive(Default)]
pub struct AudioRouteCoordinator {
    state: SharedRoute<OutputLease>,
}

pub struct AudioRouteLease {
    ownership: Arc<AudioRouteCoordinator>,
    key: RouteKey,
    format_revision: u64,
}

impl AudioRouteLease {
    pub(crate) fn restore_stream_output(&mut self) -> Result<bool> {
        let mut active = self.ownership.state.active.lock().unwrap();
        let route = active.as_mut()
            .filter(|route| route.key == self.key)
            .context("audio route is no longer active")?;
        let result = route.lease.restore_stream_output(self.key.channels);
        let changed = self.format_revision != route.lease.format_revision;
        self.format_revision = route.lease.format_revision;
        result.map(|_| changed)
    }
}

impl Drop for AudioRouteLease {
    fn drop(&mut self) {
        self.ownership.state.release(&self.key);
    }
}

// The Windows endpoint policy interface used by the original engine. Its methods
// precede SetDefaultEndpoint in the order defined in platform/windows/PolicyConfig.h.
windows_core::imp::define_interface!(
    IPolicyConfig,
    PolicyVtbl,
    0xf8679f50_850a_41cf_9c72_430f290290c8
);
#[repr(C)]
pub struct PolicyVtbl {
    base: IUnknown_Vtbl,
    get_mix_format: usize,
    get_device_format:
        unsafe extern "system" fn(*mut c_void, PCWSTR, i32, *mut *mut WAVEFORMATEX) -> HRESULT,
    reset_device_format: usize,
    set_device_format: unsafe extern "system" fn(
        *mut c_void,
        PCWSTR,
        *mut WAVEFORMATEX,
        *mut WAVEFORMATEX,
    ) -> HRESULT,
    period_share_and_property_methods: [usize; 6],
    set_default: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

fn take_string(value: PWSTR) -> Result<String> {
    let text = unsafe { value.to_string() };
    unsafe { CoTaskMemFree(Some(value.as_ptr().cast())) };
    Ok(text?)
}

struct Devices(IMMDeviceEnumerator);

impl Devices {
    fn open() -> Result<Self> {
        Ok(Self(unsafe {
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?
        }))
    }

    fn role(&self, role: ERole) -> Result<String> {
        take_string(unsafe { self.0.GetDefaultAudioEndpoint(eRender, role)?.GetId()? })
    }

    fn roles(&self) -> Result<[String; 3]> {
        Ok([
            self.role(eConsole)?,
            self.role(eMultimedia)?,
            self.role(eCommunications)?,
        ])
    }

    fn endpoints(&self) -> Result<Vec<[String; 4]>> {
        let collection = unsafe { self.0.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
        let mut endpoints = Vec::new();
        for i in 0..unsafe { collection.GetCount()? } {
            let device = unsafe { collection.Item(i)? };
            let id = take_string(unsafe { device.GetId()? })?;
            let mut fields = [id, String::new(), String::new(), String::new()];
            if let Ok(store) = unsafe { device.OpenPropertyStore(STGM_READ) } {
                let keys = [
                    PKEY_Device_FriendlyName,
                    PKEY_Device_DeviceDesc,
                    PKEY_DeviceInterface_FriendlyName,
                ];
                for (out, key) in fields[1..].iter_mut().zip(keys) {
                    if let Ok(mut var) = unsafe { store.GetValue(&key) } {
                        let value = unsafe { PropVariantToStringAlloc(&var) };
                        unsafe { PropVariantClear(&mut var)? };
                        if let Ok(value) = value {
                            *out = take_string(value)?;
                        }
                    }
                }
            }
            endpoints.push(fields);
        }
        Ok(endpoints)
    }
}

fn matched<'a>(devices: &'a [[String; 4]], name: &str, adapter_only: bool) -> Option<&'a str> {
    if name.is_empty() {
        return None;
    }
    for index in (if adapter_only { 3 } else { 0 })..4 {
        if let Some(device) = devices.iter().find(|d| d[index] == name) {
            return Some(&device[0]);
        }
    }
    None
}

// Sunshine encodes a virtual endpoint's channel profile and endpoint ID in
// the sink name. The Rust capture route uses the negotiated channel count.
fn virtual_sink_id(sink: &str) -> Option<&str> {
    let encoded = sink.strip_prefix("virtual-")?;
    ["Stereo", "Surround 5.1", "Surround 7.1"]
        .into_iter()
        .find_map(|format| encoded.strip_prefix(format))
}

pub(crate) const NO_SILENT_OUTPUT: &str = "Host audio playback is disabled and the configured virtual speakers are unavailable. Enable a virtual render endpoint on the Host or allow audio playback on the Host.";

#[derive(Debug)]
pub(crate) struct SilentOutputUnavailable;

impl std::fmt::Display for SilentOutputUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(NO_SILENT_OUTPUT) }
}
impl std::error::Error for SilentOutputUnavailable {}

fn virtual_endpoint<'a>(sinks: &AudioSinks, devices: &'a [[String; 4]]) -> Option<&'a str> {
    match sinks.virtual_sink.as_deref() {
        Some(name) => match virtual_sink_id(name) {
            Some(id) => devices.iter().map(|device| device[0].as_str()).find(|value| *value == id),
            None => matched(devices, name, false),
        },
        None => matched(devices, "Steam Streaming Speakers", true),
    }
}

pub(crate) fn require_silent_output(sinks: &AudioSinks) -> Result<()> {
    display_context::com(|| {
        let devices = Devices::open()?;
        if virtual_endpoint(sinks, &devices.endpoints()?).is_some() {
            return Ok(());
        }
        #[cfg(target_arch = "x86_64")]
        if sinks.install_steam_drivers && sinks.virtual_sink.is_none() {
            let mut lease = OutputLease::lock()?;
            lease.restore()?;
            if let Err(error) = lease.try_install_speakers(&devices) {
                eprintln!("Audio: optional virtual speaker setup: {error:#}");
                lease.restore()?;
            }
            if virtual_endpoint(sinks, &devices.endpoints()?).is_some() {
                return Ok(());
            }
        }
        Err(SilentOutputUnavailable.into())
    })
}

impl Route {
    fn select<'a>(&self, devices: &'a [[String; 4]], default: &'a str) -> Result<(&'a str, bool)> {
        let physical = self.sinks.physical.as_deref();
        if !self.local_playback || (physical.is_none() && default.is_empty()) {
            if let Some(id) = virtual_endpoint(&self.sinks, devices) {
                return Ok((id, true));
            }
            ensure!(self.local_playback, NO_SILENT_OUTPUT);
        }
        let result = match physical {
            Some(name) => {
                matched(devices, name, false).context("configured audio sink is unavailable")
            }
            None => Ok(default),
        }?;
        Ok((result, false))
    }

    pub fn acquire(self, channels: u8) -> Result<AudioRouteLease> {
        let key = RouteKey {
            physical: self.sinks.physical.clone(),
            virtual_sink: self.sinks.virtual_sink.clone(),
            local_playback: self.local_playback,
            channels,
        };
        let ownership = self.ownership.clone();
        ownership
            .state
            .acquire(key.clone(), || self.acquire_output(channels))?;
        Ok(AudioRouteLease { ownership, key, format_revision: 0 })
    }

    fn acquire_output(&self, channels: u8) -> Result<OutputLease> {
        self.acquire_locked(channels, OutputLease::lock()?)
    }

    fn acquire_locked(&self, channels: u8, mut lease: OutputLease) -> Result<OutputLease> {
        let devices = Devices::open()?;
        if let Err(error) = lease.restore() {
            // A disconnected endpoint can retain a format/role journal until it
            // returns. Streaming the independent current default needs no write.
            if self.local_playback && self.sinks.physical.is_none() {
                if let (Some(pending), Ok(current)) = (lease.pending()?, devices.role(eConsole)) {
                    if pending.can_use_independent_default(&current) {
                        eprintln!("Audio: using current default while disconnected endpoint restoration is pending: {error}");
                        lease.owned = true;
                        return Ok(lease);
                    }
                }
            }
            return Err(error);
        }
        #[cfg(target_arch = "x86_64")]
        if self.sinks.install_steam_drivers {
            if let Err(error) = lease.try_install_speakers(&devices) {
                eprintln!("Audio: optional Steam speaker installation: {error:#}");
                // A partial driver operation may have changed a role. Resolve
                // its journal before starting an independent route mutation.
                lease.restore()?;
            }
        }
        if self.local_playback && self.sinks.physical.is_none() && devices.role(eConsole).is_ok() {
            return Ok(lease);
        }
        let previous = devices.roles()?;
        let inventory = devices.endpoints()?;
        let (selected, virtual_device) = self.select(&inventory, &previous[0])?;
        let target = selected.to_owned();
        if target == previous[0] && !virtual_device {
            return Ok(lease);
        }
        let policy = unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL)? };
        let mut pending = Pending {
            generation: Some(uuid::Uuid::new_v4().to_string()),
            driver_wait_until_ms: None,
            target,
            previous,
            linked: Default::default(),
            format: None,
        };
        if virtual_device {
            let bits = preferred_bits(&policy, &pending.previous[0]);
            lease.configure_virtual_format(&mut pending, &policy, channels, bits)?;
        }
        lease.record(&pending)?;
        for role in ROLES {
            set_default(&policy, &pending.target, role)?;
        }
        ensure!(
            devices.roles()?.iter().all(|d| d == &pending.target),
            "audio output switch was not applied"
        );
        lease.managed_virtual = virtual_device;
        eprintln!("Audio: session output selected");
        Ok(lease)
    }
}

#[cfg(test)]
mod virtual_sink_tests {
    use super::*;

    #[test]
    fn extracts_supported_virtual_sink_profiles_and_preserves_endpoint_id() {
        for input in [
            "virtual-Stereo{0.0.0.00000000}.{ABC}",
            "virtual-Surround 5.1{0.0.0.00000000}.{ABC}",
            "virtual-Surround 7.1{0.0.0.00000000}.{ABC}",
        ] {
            assert_eq!(virtual_sink_id(input), Some("{0.0.0.00000000}.{ABC}"));
        }
    }

    #[test]
    fn preserves_sunshine_prefix_and_format_matching_rules() {
        assert_eq!(virtual_sink_id("virtual-Stereo"), Some(""));
        for input in [
            "Virtual-Stereo{ID}",
            "virtual-stereo{ID}",
            "virtual-Surround 5{ID}",
            "physical-Stereo{ID}",
            "virtual-Unknown{ID}",
        ] {
            assert_eq!(virtual_sink_id(input), None, "{input}");
        }
        assert_eq!(virtual_sink_id("virtual-StereoX"), Some("X"));
    }

    #[test]
    fn silent_playback_requires_an_available_virtual_endpoint() {
        let physical = [["{physical}", "Speakers", "speaker", "Physical"].map(str::to_owned)];
        let mut route = Route {
            sinks: AudioSinks { install_steam_drivers: false, ..Default::default() },
            local_playback: false, continuous: false, ownership: Default::default(),
        };
        assert!(route.select(&physical, "{physical}").is_err());
        route.sinks.virtual_sink = Some("Missing endpoint".into());
        assert!(route.select(&physical, "{physical}").is_err());
        route.local_playback = true;
        assert_eq!(route.select(&physical, "{physical}").unwrap(), ("{physical}", false));
    }

    #[test]
    #[ignore = "queries real Windows audio endpoints without changing roles or installing drivers"]
    fn unavailable_named_endpoint_does_not_change_windows_playback_roles() -> Result<()> {
        let read = || display_context::com(|| display_context::read_defaults(&Devices::open()?));
        let original = read()?;
        let settings = AudioSinks {
            physical: None, virtual_sink: Some(format!("PiuLink absent {}", uuid::Uuid::new_v4())),
            install_steam_drivers: false,
        };
        let error = require_silent_output(&settings).unwrap_err();
        assert!(error.is::<SilentOutputUnavailable>());
        assert_eq!(read()?, original);
        Ok(())
    }

    #[test]
    fn pending_restore_requires_an_independent_default_and_no_driver_install() {
        let mut pending = Pending {
            generation: None, driver_wait_until_ms: None, previous: Default::default(),
            target: "offline".into(), linked: [Some("linked".into()), None, None], format: None,
        };
        assert!(pending.can_use_independent_default("independent"));
        for id in ["", "offline", "linked"] { assert!(!pending.can_use_independent_default(id)); }
        pending.driver_wait_until_ms = Some(400);
        assert!(!pending.can_use_independent_default("independent"));
    }

    #[test]
    #[ignore = "reads real Windows endpoints using an isolated fake offline-route journal"]
    fn offline_virtual_format_does_not_disable_current_default_capture() -> Result<()> {
        display_context::com(|| {
            let original = display_context::read_defaults(&Devices::open()?)?;
            let directory = std::env::temp_dir().join(format!("piulink-audio-test-{}", uuid::Uuid::new_v4()));
            let path = directory.join("route.json");
            let mut lease = OutputLease::lock_path(path.clone())?;
            let pending = Pending {
                generation: Some(uuid::Uuid::new_v4().to_string()), driver_wait_until_ms: None,
                previous: Default::default(), linked: Default::default(),
                target: format!("missing-{}", uuid::Uuid::new_v4()),
                format: Some(FormatChange { original: vec![1], selected: vec![2], before_apply: None }),
            };
            lease.write_pending(&pending, false)?;
            let route = Route { sinks: AudioSinks { install_steam_drivers: false, ..Default::default() },
                local_playback: true, continuous: false, ownership: Default::default() };
            let lease = route.acquire_locked(2, lease)?;
            assert_eq!(lease.pending()?.unwrap().generation, pending.generation);
            assert!(!lease.managed_virtual);
            assert_eq!(display_context::read_defaults(&Devices::open()?)?, original);
            // Remove only our synthetic journal before dropping the lease.
            fs::remove_file(path)?;
            drop(lease);
            fs::remove_dir_all(directory)?;
            Ok(())
        })
    }

    #[test]
    fn encoded_virtual_sink_routes_by_endpoint_id() {
        let devices = vec![
            ["{physical}", "Speakers", "speaker", "Physical"].map(str::to_owned),
            [
                "{virtual}",
                "Virtual Speakers",
                "speaker",
                "Steam Streaming Speakers",
            ]
            .map(str::to_owned),
        ];
        let route = Route {
            sinks: AudioSinks {
                physical: None,
                virtual_sink: Some("virtual-Surround 5.1{virtual}".into()),
                ..AudioSinks::default()
            },
            local_playback: false,
            continuous: false,
            ownership: Arc::new(AudioRouteCoordinator::default()),
        };
        assert_eq!(
            route.select(&devices, "{physical}").unwrap(),
            ("{virtual}", true)
        );
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct TestKey(u8);

    impl From<TestKey> for RouteKey {
        fn from(value: TestKey) -> Self {
            Self {
                physical: None,
                virtual_sink: Some(format!("test-{}", value.0)),
                local_playback: false,
                channels: value.0,
            }
        }
    }

    struct DropCount(Arc<AtomicUsize>);

    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn compatible_users_share_one_lease_until_the_last_release() {
        let state = SharedRoute::default();
        let drops = Arc::new(AtomicUsize::new(0));
        let key = RouteKey::from(TestKey(6));
        state
            .acquire(key.clone(), || Ok(DropCount(drops.clone())))
            .unwrap();
        state
            .acquire(key.clone(), || panic!("compatible join reapplied route"))
            .unwrap();
        assert_eq!(state.active.lock().unwrap().as_ref().unwrap().users, 2);

        state.release(&key);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!(state.active.lock().unwrap().as_ref().unwrap().users, 1);

        state.release(&key);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(state.active.lock().unwrap().is_none());
    }

    #[test]
    fn incompatible_route_is_rejected_without_releasing_incumbent() {
        let state = SharedRoute::default();
        let drops = Arc::new(AtomicUsize::new(0));
        let incumbent = RouteKey::from(TestKey(2));
        state
            .acquire(incumbent.clone(), || Ok(DropCount(drops.clone())))
            .unwrap();
        let attempted = state.acquire(RouteKey::from(TestKey(8)), || {
            panic!("conflicting route must not change endpoint state")
        });
        assert!(attempted.is_err());
        assert_eq!(state.active.lock().unwrap().as_ref().unwrap().users, 1);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        state.release(&incumbent);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failed_initial_route_does_not_leave_an_owner() {
        let state = SharedRoute::<DropCount>::default();
        let key = RouteKey::from(TestKey(2));
        let result = state.acquire(key, || anyhow::bail!("simulated output switch failure"));
        assert!(result.is_err());
        assert!(state.active.lock().unwrap().is_none());
    }
}

fn device_format(policy: &IPolicyConfig, id: &str) -> Result<Vec<u8>> {
    let id = HSTRING::from(id);
    let mut ptr: *mut WAVEFORMATEX = std::ptr::null_mut();
    unsafe {
        (policy.vtable().get_device_format)(policy.as_raw(), PCWSTR(id.as_ptr()), 0, &mut ptr)
            .ok()?;
        ensure!(!ptr.is_null(), "missing policy audio format");
        let size = size_of::<WAVEFORMATEX>() + usize::from((*ptr).cbSize);
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        CoTaskMemFree(Some(ptr.cast()));
        ensure!(
            crate::audio_format::valid_bits(&bytes).is_some(),
            "invalid Windows audio format"
        );
        Ok(bytes)
    }
}

fn apply_format(policy: &IPolicyConfig, id: &str, data: &[u8]) -> Result<()> {
    ensure!(
        crate::audio_format::valid_bits(data).is_some(),
        "invalid saved audio format"
    );
    let id = HSTRING::from(id);
    let mut format = data.to_vec();
    let mut mix = WAVEFORMATEXTENSIBLE::default();
    unsafe {
        (policy.vtable().set_device_format)(
            policy.as_raw(),
            PCWSTR(id.as_ptr()),
            format.as_mut_ptr().cast(),
            &raw mut mix.Format,
        )
        .ok()?;
    }
    Ok(())
}

fn preferred_bits(policy: &IPolicyConfig, id: &str) -> u16 {
    device_format(policy, id)
        .ok()
        .and_then(|bytes| crate::audio_format::valid_bits(&bytes))
        .unwrap_or(32)
}

fn set_default(policy: &IPolicyConfig, id: &str, role: ERole) -> Result<()> {
    let id = HSTRING::from(id);
    unsafe { (policy.vtable().set_default)(policy.as_raw(), PCWSTR(id.as_ptr()), role).ok()? };
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Pending {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    driver_wait_until_ms: Option<u64>,
    previous: [String; 3],
    target: String,
    // Windows may change a second role when SetDefaultEndpoint succeeds.
    // Only an observed side effect is eligible for rollback on the next retry.
    #[serde(default, skip_serializing_if = "unlinked")]
    linked: [Option<String>; 3],
    #[serde(default)]
    format: Option<FormatChange>,
}

fn unlinked(roles: &[Option<String>; 3]) -> bool {
    roles.iter().all(Option::is_none)
}
#[derive(Serialize, Deserialize)]
struct FormatChange {
    original: Vec<u8>,
    selected: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_apply: Option<Vec<u8>>,
}

impl FormatChange {
    fn applied(original: Vec<u8>, selected: Vec<u8>) -> Option<Self> {
        (original != selected).then_some(Self { original, selected, before_apply: None })
    }

    fn owns(&self, current: &[u8]) -> bool {
        current == self.selected || self.before_apply.as_deref() == Some(current)
    }
}

impl Pending {
    fn can_use_independent_default(&self, current: &str) -> bool {
        self.driver_wait_until_ms.is_none() && !current.is_empty() && current != self.target
            && self.linked[0].as_deref() != Some(current)
    }

    fn find_installed_driver_target(
        &mut self,
        endpoints: &[[String; 4]],
        now: u64,
    ) -> Result<bool> {
        if let Some(steam) = matched(endpoints, "Steam Streaming Speakers", true) {
            self.target = steam.to_owned();
            self.driver_wait_until_ms = None;
            Ok(true)
        } else {
            ensure!(
                self.driver_wait_until_ms.is_some_and(|deadline| now >= deadline),
                "waiting for the installed Steam render endpoint"
            );
            Ok(false)
        }
    }

    fn remember_external_roles(&mut self, current: &[String; 3]) -> bool {
        let mut changed = false;
        for (previous, actual) in self.previous.iter_mut().zip(current) {
            if actual != &self.target {
                previous.clone_from(actual);
                changed = true;
            }
        }
        changed
    }
}

fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(target_arch = "x86_64")]
impl OutputLease {
    fn try_install_speakers(&mut self, devices: &Devices) -> Result<()> {
        let directory = steam_package::vendor_directory()?;
        if !directory.join("SteamStreamingSpeakers.inf").try_exists()? {
            return Ok(());
        }
        if matched(&devices.endpoints()?, "Steam Streaming Speakers", true).is_some() {
            return Ok(());
        }
        let Some(package) = steam_package::Package::open(&directory)? else {
            return Ok(());
        };
        // A remote Windows session can hide the audio endpoint even when the
        // present PnP device is already bound to precisely this driver package.
        if package.already_bound(&directory)? {
            eprintln!("Audio: matching Steam speaker driver already bound");
            return Ok(());
        }
        let previous = display_context::read_defaults(devices)?.map(Option::unwrap_or_default);
        let mut intent = Pending {
            generation: Some(uuid::Uuid::new_v4().to_string()),
            driver_wait_until_ms: Some(wall_clock_ms() + 5000),
            previous,
            target: String::new(),
            linked: Default::default(),
            format: None,
        };
        self.record(&intent)?;
        let result = package.install();
        if let Ok(reboot) = &result {
            eprintln!("Audio: Windows accepted the Steam speaker driver (reboot requested: {reboot})");
            // Endpoint publication and automatic role changes can arrive
            // separately after SetupAPI returns. Give both the reference window.
            intent.driver_wait_until_ms = Some(wall_clock_ms() + 5000);
            self.write_pending(&intent, true)?;
            thread::sleep(Duration::from_secs(5));
        }
        // Once the synchronous call and its notification window finish,
        // retire a no-op install immediately, including access denied.
        intent.driver_wait_until_ms = Some(0);
        self.write_pending(&intent, true)?;
        self.restore()?;
        result.map(|_| ())
    }
}

fn recovery_path() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LocalAppData")?)
            .join("PiuLink")
            .join("RustAudioRecovery")
            .join("route.json"),
    )
}

pub struct OutputLease {
    _lock: fs::File,
    path: PathBuf,
    owned: bool,
    managed_virtual: bool,
    format_revision: u64,
}

impl OutputLease {
    fn lock() -> Result<Self> {
        Self::lock_path(recovery_path()?)
    }

    fn lock_path(path: PathBuf) -> Result<Self> {
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("route.lock"))?;
        lock.try_lock_exclusive()
            .context("audio output is owned by another Host")?;
        Ok(Self {
            _lock: lock,
            path,
            owned: false,
            managed_virtual: false,
            format_revision: 0,
        })
    }

    fn record(&mut self, pending: &Pending) -> Result<()> {
        self.write_pending(pending, self.owned)?;
        self.owned = true;
        Ok(())
    }

    fn write_pending(&self, pending: &Pending, replace: bool) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut temp, pending)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        if replace {
            temp.persist(&self.path)?;
        } else {
            temp.persist_noclobber(&self.path)?;
        }
        Ok(())
    }

    fn configure_virtual_format(
        &mut self,
        pending: &mut Pending,
        policy: &IPolicyConfig,
        channels: u8,
        bits: u16,
    ) -> Result<()> {
        let current = device_format(policy, &pending.target)?;
        let original = pending.format.as_ref()
            .filter(|change| change.owns(&current))
            .map_or_else(|| current.clone(), |change| change.original.clone());
        for candidate in crate::audio_format::candidates(channels, bits) {
            if current == candidate {
                pending.format = FormatChange::applied(original, current);
                return Ok(());
            }
            // A crash before SetDeviceFormat finishes can leave either
            // the previous owned format or the proposed format installed.
            pending.format = Some(FormatChange {
                original: original.clone(),
                selected: candidate.clone(),
                before_apply: (current != original).then(|| current.clone()),
            });
            self.record(pending)?;
            let applied = apply_format(policy, &pending.target, &candidate);
            let readback = device_format(policy, &pending.target)?;
            if readback != current {
                self.format_revision = self.format_revision.wrapping_add(1);
                let exact = applied.is_ok() && readback == candidate;
                pending.format = FormatChange::applied(original, readback);
                self.record(pending)?;
                ensure!(exact, "virtual audio format differs from the negotiated format");
                eprintln!("Audio: virtual stream output selected {bits} valid bits");
                return Ok(());
            }
        }
        pending.format = FormatChange::applied(original, current);
        if self.owned {
            self.record(pending)?;
        }
        anyhow::bail!("virtual output does not support the negotiated audio format");
    }

    fn restore_stream_output(&mut self, channels: u8) -> Result<()> {
        if !self.managed_virtual {
            return Ok(());
        }
        let mut pending: Pending = serde_json::from_slice(&fs::read(&self.path)?)?;
        let devices = Devices::open()?;
        let current = devices.roles()?;
        if !pending.remember_external_roles(&current) {
            return Ok(());
        }
        let device = unsafe { devices.0.GetDevice(&HSTRING::from(&pending.target)) }?;
        ensure!(
            unsafe { device.GetState()? } == DEVICE_STATE_ACTIVE,
            "virtual stream output is unavailable"
        );
        // Keep later Windows selections recoverable if any role write fails
        // or the Host stops before the audio worker can release the lease.
        let policy = unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL)? };
        if current[0] != pending.target {
            let bits = preferred_bits(&policy, &current[0]);
            self.configure_virtual_format(&mut pending, &policy, channels, bits)?;
        }
        self.record(&pending)?;
        let mut first_error = None;
        for role in ROLES {
            let result = devices.role(role).and_then(|id| {
                if id == pending.target {
                    Ok(())
                } else {
                    set_default(&policy, &pending.target, role)
                }
            });
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        ensure!(
            devices.roles()?.iter().all(|id| id == &pending.target),
            "virtual stream output restoration incomplete"
        );
        eprintln!("Audio: reselected virtual stream output");
        Ok(())
    }

    fn pending(&self) -> Result<Option<Pending>> {
        match fs::read(&self.path) {
            Ok(contents) => Ok(Some(serde_json::from_slice(&contents)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn restore(&mut self) -> Result<()> {
        self.restore_matching(None)
    }

    fn restore_matching(&mut self, generation: Option<&str>) -> Result<()> {
        let Some(mut pending) = self.pending()? else {
            return Ok(());
        };
        // A retry may wake after another stream has already recovered the old
        // endpoint and recorded its own route.
        if generation.is_some_and(|id| pending.generation.as_deref() != Some(id)) {
            return Ok(());
        }
        let devices = Devices::open()?;
        if pending.driver_wait_until_ms.is_some() {
            let inventory = devices.endpoints()?;
            if pending.find_installed_driver_target(&inventory, wall_clock_ms())? {
                self.write_pending(&pending, true)?;
            } else {
                fs::remove_file(&self.path)?;
                self.owned = false;
                return Ok(());
            }
        }
        let policy = unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL)? };
        let roles = restore_roles(&mut pending, |i| devices.role(ROLES[i]), |i, id| {
            set_default(&policy, id, ROLES[i])
        }, |pending| self.write_pending(pending, true));
        // The format is owned independently of the default roles. Restore it
        // even when a previous speaker for one role is still unavailable.
        if let Some(format) = pending.format {
            let current = device_format(&policy, &pending.target)?;
            if format.owns(&current) && current != format.original {
                apply_format(&policy, &pending.target, &format.original)?;
                ensure!(
                    device_format(&policy, &pending.target)? == format.original,
                    "virtual output format restoration incomplete"
                );
            }
        }
        roles?;
        fs::remove_file(&self.path)?;
        self.owned = false;
        eprintln!("Audio: session output restored");
        Ok(())
    }
}

fn restore_roles(
    pending: &mut Pending,
    read: impl Fn(usize) -> Result<String>,
    set: impl Fn(usize, &str) -> Result<()>,
    save: impl Fn(&Pending) -> Result<()>,
) -> Result<()> {
    let mut error = None;
    for i in 0..3 {
        // A driver may have been installed when Windows had no default for this role.
        if pending.previous[i].is_empty() {
            continue;
        }
        let result = read(i).and_then(|current| {
            if current == pending.previous[i]
                || (current != pending.target && pending.linked[i].as_ref() != Some(&current))
            {
                return Ok(());
            }
            let id = pending.previous[i].clone();
            let before: [_; 3] = std::array::from_fn(|j| read(j).ok());
            set(i, &id)?;
            let mut displaced = false;
            for (j, prior) in before.iter().enumerate() {
                let Some(prior) = prior else { continue };
                if j != i && prior != &id && read(j).ok().as_ref() == Some(&id) {
                    // The role just switched to this write's endpoint. If it
                    // held an independent selection, capture that actual
                    // selection instead of restoring an older journal value.
                    if prior != &pending.target && pending.linked[j].as_ref() != Some(prior) {
                        pending.previous[j].clone_from(prior);
                    }
                    pending.linked[j] = Some(id.clone());
                    displaced = true;
                }
            }
            if displaced {
                save(pending)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            error.get_or_insert(e);
        }
    }
    for i in 0..3 {
        if pending.previous[i].is_empty() {
            continue;
        }
        let result = read(i).and_then(|current| {
            ensure!(
                current == pending.previous[i]
                    || (current != pending.target && pending.linked[i].as_ref() != Some(&current)),
                "audio output role {i} restoration incomplete"
            );
            Ok(())
        });
        if let Err(e) = result {
            error.get_or_insert(e);
        }
    }
    error.map_or(Ok(()), Err)
}

impl Drop for OutputLease {
    fn drop(&mut self) {
        if self.owned {
            if let Err(e) = self.restore() {
                eprintln!("Audio: output restoration pending: {e}");
                if let Ok(Some(Pending { generation: Some(id), .. })) = self.pending() {
                    schedule_restoration(self.path.clone(), id);
                }
            }
        }
    }
}

pub fn recover_on_start() -> Result<()> {
    let path = recovery_path()?;
    if !path.try_exists()? {
        return Ok(());
    }
    recover_output(&path, None)
}

// Only the long-lived Host starts a retry worker. One-shot recovery helpers
// must report their actual result before the supervisor terminates the job.
pub fn recover_while_running() -> Result<()> {
    let path = recovery_path()?;
    if !path.try_exists()? {
        return Ok(());
    }
    let mut lease = OutputLease::lock_path(path)?;
    restore_or_schedule(
        &mut lease,
        |lease| display_context::com(|| lease.restore()),
        schedule_restoration,
    )
}

fn restore_or_schedule(
    lease: &mut OutputLease,
    restore: impl FnOnce(&mut OutputLease) -> Result<()>,
    schedule: impl FnOnce(PathBuf, String),
) -> Result<()> {
    if lease.pending()?.is_none() {
        return Ok(());
    }
    let Err(error) = restore(lease) else {
        return Ok(());
    };
    let Some(mut pending) = lease.pending()? else {
        return Err(error);
    };
    let generation = match pending.generation.clone() {
        Some(id) => id,
        None => {
            // Older journals have no generation. Bind retries to this record
            // under the route lock before another Host can acquire it.
            let id = uuid::Uuid::new_v4().to_string();
            pending.generation = Some(id.clone());
            lease.write_pending(&pending, true)?;
            id
        }
    };
    schedule(lease.path.clone(), generation);
    Err(error)
}

fn schedule_restoration(path: PathBuf, id: String) {
    if let Err(error) = thread::Builder::new()
        .name("audio-output-restore".into())
        .spawn(move || retry_restoration(&path, &id))
    {
        eprintln!("Audio: could not schedule output restoration: {error}");
    }
}

fn recover_output(path: &std::path::Path, generation: Option<&str>) -> Result<()> {
    let mut lease = OutputLease::lock_path(path.to_owned())?;
    display_context::com(|| lease.restore_matching(generation))
}

const RESTORE_RETRIES: usize = 15;
const RESTORE_INTERVAL: Duration = Duration::from_secs(2);

fn retry_restoration(path: &std::path::Path, generation: &str) {
    let result = retry_delayed(thread::sleep, || recover_output(path, Some(generation)));
    if let Err(error) = result {
        eprintln!("Audio: output restoration still pending: {error}");
    }
}

fn retry_delayed(
    mut sleep: impl FnMut(Duration),
    mut attempt: impl FnMut() -> Result<()>,
) -> Result<()> {
    for _ in 1..RESTORE_RETRIES {
        sleep(RESTORE_INTERVAL);
        if attempt().is_ok() {
            return Ok(());
        }
    }
    sleep(RESTORE_INTERVAL);
    attempt()
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn driver_crash_recovery_uses_only_the_new_steam_adapter_and_owned_roles() -> Result<()> {
        let mut intent = pending_restore();
        intent.driver_wait_until_ms = Some(5000);
        intent.target.clear();
        intent.previous = ["before-console", "before-media", ""].map(str::to_owned);
        let mut restored: Pending = serde_json::from_slice(&serde_json::to_vec(&intent)?)?;
        let mut inventory = vec![["other", "Steam Streaming Speakers", "", "another vendor"].map(str::to_owned)];
        assert!(restored.find_installed_driver_target(&inventory, 4999).is_err());
        assert!(!restored.find_installed_driver_target(&inventory, 5000)?);
        inventory.push(["steam", "Speakers", "", "Steam Streaming Speakers"].map(str::to_owned));
        assert!(restored.find_installed_driver_target(&inventory, 5000)?);
        let current = std::cell::RefCell::new(["steam", "user-choice", "steam"].map(str::to_owned));
        restore_roles(&mut restored, |i| Ok(current.borrow()[i].clone()), |i, id| {
            current.borrow_mut()[i] = id.to_owned();
            Ok(())
        }, |_| Ok(()))?;
        assert_eq!(current.into_inner(), ["before-console", "user-choice", "steam"]);
        Ok(())
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    #[ignore = "requires an explicitly provisioned disposable Windows Sandbox"]
    fn sandbox_steam_speaker_factory_and_role_readback() -> Result<()> {
        ensure!(std::env::var("USERNAME")? == "WDAGUtilityAccount", "sandbox required");
        let mode = std::env::var("PIULINK_QA_STEAM_FACTORY")?;
        ensure!(matches!(mode.as_str(), "absent" | "disabled" | "tampered" | "enabled" | "repeat"), "unexpected QA input");
        display_context::com(|| {
            let devices = Devices::open()?;
            let before = display_context::read_defaults(&devices)?;
            let available_before = matched(&devices.endpoints()?, "Steam Streaming Speakers", true).is_some();
            let package = steam_package::vendor_directory()?.join("SteamStreamingSpeakers.inf");
            ensure!(package.try_exists()? == (mode != "absent"), "unexpected package presence");
            let config = if mode == "disabled" { "install_steam_audio_drivers = disabled" } else { "" };
            let route = Route {
                sinks: AudioSinks::read(config), local_playback: true, continuous: false,
                ownership: Arc::new(AudioRouteCoordinator::default()),
            };
            let started = std::time::Instant::now();
            drop(route.acquire(2)?);
            let elapsed = started.elapsed().as_millis();
            let available_after = matched(&devices.endpoints()?, "Steam Streaming Speakers", true).is_some();
            ensure!(display_context::read_defaults(&devices)? == before, "actual default roles changed");
            ensure!(!recovery_path()?.try_exists()?, "driver restore journal remains");
            println!("factory={mode}, elapsed_ms={elapsed}, active Steam before={available_before}, after={available_after}, verified all default roles, journal retired");
            Ok(())
        })
    }

    fn pending_restore() -> Pending {
        Pending {
            generation: None,
            driver_wait_until_ms: None,
            previous: ["speaker", "monitor", "headset"].map(str::to_owned),
            target: "virtual".into(),
            linked: Default::default(),
            format: None,
        }
    }

    #[test]
    fn independent_roles_recover_while_another_output_is_unplugged() {
        use std::cell::RefCell;
        let mut pending = pending_restore();
        let current = RefCell::new(["virtual", "virtual", "manual"].map(str::to_owned));
        let mut apply = |plugged_in: bool| {
            restore_roles(
                &mut pending,
                |i| Ok(current.borrow()[i].clone()),
                |i, id| {
                    ensure!(i != 0 || plugged_in, "speaker unplugged");
                    current.borrow_mut()[i] = id.to_owned();
                    Ok(())
                },
                |_| Ok(()),
            )
        };
        assert!(apply(false).is_err());
        assert_eq!(*current.borrow(), ["virtual", "monitor", "manual"]);
        apply(true).unwrap();
        assert_eq!(*current.borrow(), ["speaker", "monitor", "manual"]);
    }

    #[test]
    fn restoring_linked_defaults_reinstates_an_independent_user_choice() {
        use std::cell::RefCell;
        let current = RefCell::new(["virtual", "virtual", "manual"].map(str::to_owned));
        restore_roles(
            &mut pending_restore(),
            |i| Ok(current.borrow()[i].clone()),
            |i, id| {
                current.borrow_mut()[i] = id.into();
                if i == 0 {
                    current.borrow_mut()[2] = id.into();
                }
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(*current.borrow(), ["speaker", "monitor", "manual"]);
    }

    #[test]
    fn linked_partial_write_is_recoverable_after_process_restart() -> Result<()> {
        use std::cell::RefCell;
        let mut pending = pending_restore();
        let current = RefCell::new(["virtual", "virtual", "manual"].map(str::to_owned));
        let saved = RefCell::new(None);
        assert!(restore_roles(
            &mut pending,
            |i| Ok(current.borrow()[i].clone()),
            |i, id| {
                ensure!(i == 0, "remaining endpoint unavailable");
                *current.borrow_mut() = std::array::from_fn(|_| id.to_owned());
                Ok(())
            },
            |state| {
                *saved.borrow_mut() = Some(serde_json::to_vec(state)?);
                Ok(())
            }
        )
        .is_err());
        let mut restarted = serde_json::from_slice(&saved.into_inner().unwrap())?;
        assert_eq!(*current.borrow(), ["speaker", "speaker", "speaker"]);
        // An independent choice made after the failure takes precedence.
        current.borrow_mut()[1] = "bluetooth".into();
        restore_roles(
            &mut restarted,
            |i| Ok(current.borrow()[i].clone()),
            |i, id| {
                current.borrow_mut()[i] = id.into();
                Ok(())
            },
            |_| Ok(()),
        )?;
        assert_eq!(*current.borrow(), ["speaker", "bluetooth", "manual"]);
        Ok(())
    }

    #[test]
    fn legacy_startup_failure_assigns_a_generation_before_scheduling() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("route.json");
        let mut lease = OutputLease::lock_path(path.clone())?;
        let pending = pending_restore();
        lease.write_pending(&pending, false)?;
        let mut id = None;
        assert!(restore_or_schedule(
            &mut lease,
            |_| anyhow::bail!("speaker absent"),
            |p, next| {
                assert_eq!(p, path);
                id = Some(next);
            }
        )
        .is_err());
        assert!(id.is_some());
        let stored = lease.pending()?.unwrap();
        assert_eq!(stored.generation, id);
        assert_eq!(stored.previous, pending.previous);
        assert_eq!(stored.target, pending.target);
        restore_or_schedule(&mut lease, |_| Ok(()), |_, _| panic!("unexpected retry"))?;
        Ok(())
    }

    #[test]
    fn reselecting_virtual_output_preserves_later_external_choices() {
        let mut pending = Pending {
            generation: None,
            driver_wait_until_ms: None,
            previous: ["speakers", "speakers", "headset"].map(str::to_owned),
            linked: Default::default(),
            target: "virtual".into(),
            format: None,
        };
        assert!(!pending.remember_external_roles(&["virtual"; 3].map(str::to_owned)));
        assert!(pending.remember_external_roles(&["virtual", "virtual", "monitor"].map(str::to_owned)));
        assert!(pending.remember_external_roles(&["headphones", "headphones", "virtual"].map(str::to_owned)));
        assert!(!pending.remember_external_roles(&["virtual"; 3].map(str::to_owned)));
        assert_eq!(pending.previous, ["headphones", "headphones", "monitor"]);
    }

    #[test]
    fn interrupted_format_change_remembers_both_owned_formats() {
        let interrupted = FormatChange {
            original: vec![10],
            selected: vec![12],
            before_apply: Some(vec![11]),
        };
        let stored = serde_json::to_vec(&interrupted).unwrap();
        let recovered: FormatChange = serde_json::from_slice(&stored).unwrap();
        assert!(recovered.owns(&[11]));
        assert!(recovered.owns(&[12]));
        assert!(!recovered.owns(&[13]));
        let legacy: FormatChange = serde_json::from_str(r#"{"original":[10],"selected":[11]}"#).unwrap();
        assert!(legacy.owns(&[11]));
        assert!(!legacy.owns(&[12]));
    }

    #[test]
    fn delayed_restoration_uses_the_original_retry_budget() {
        use std::cell::Cell;
        for successful_attempt in [Some(1), Some(5), Some(15), None] {
            let time = Cell::new(Duration::ZERO);
            let mut attempts = 0;
            let result = retry_delayed(
                |duration| time.set(time.get() + duration),
                || {
                    attempts += 1;
                    assert_eq!(time.get(), Duration::from_secs(2 * attempts));
                    ensure!(successful_attempt == Some(attempts), "endpoint unavailable");
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), successful_attempt.is_some());
            assert_eq!(attempts, successful_attempt.unwrap_or(15));
        }
    }

    #[test]
    fn delayed_restoration_cannot_take_over_a_new_journal_or_an_active_lease() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("route.json");
        let mut new = OutputLease::lock_path(path.clone())?;
        let pending = Pending {
            generation: Some("new".into()),
            driver_wait_until_ms: None,
            previous: ["speaker".into(), "multimedia".into(), "communications".into()],
            linked: Default::default(),
            target: "virtual".into(),
            format: None,
        };
        new.record(&pending)?;
        assert!(recover_output(&path, Some("expired")).is_err());
        // Keep the simulated acquisition from trying to change Windows endpoints.
        new.owned = false;
        drop(new);
        let mut check = OutputLease::lock_path(path.clone())?;
        check.restore_matching(Some("expired"))?;
        assert_eq!(check.pending()?.unwrap().generation, pending.generation);
        Ok(())
    }
}
