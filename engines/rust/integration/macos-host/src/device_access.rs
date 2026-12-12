//! Windows-compatible device authorization for the macOS Host.
//! The transport supplies the certificate and observed route after TLS proof of possession.
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::{rngs::OsRng, RngCore};
use ring::{pbkdf2, signature};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Write},
    net::IpAddr,
    num::NonZeroU32,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const MAX_FRAME: usize = 4096;
const MAX_DEPTH: usize = 4;
const MAX_SETTINGS: u64 = 128 * 1024;
const MAX_PENDING: usize = 32;
const MAX_DEVICES: usize = 128;
const ATTEMPTS_PER_WINDOW: usize = 12;
const MAX_CONCURRENT_PASSWORDS: usize = 2;
const PASSWORD_WINDOW: Duration = Duration::from_secs(60);
const CHALLENGE_LIFETIME: Duration = Duration::from_secs(30);
const APPROVAL_LIFETIME: Duration = Duration::from_secs(28);
const PERMIT_LIFETIME: Duration = Duration::from_secs(45);
pub(crate) const INVITATION_LIFETIME: Duration = Duration::from_secs(120);
const ITERATIONS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
// Canonical DER SubjectPublicKeyInfo for an uncompressed P-256 point.
const P256_SPKI: &[u8] = &[
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

#[derive(Serialize)]
pub(crate) struct ChallengeResponse<'a> {
    pub nonce: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proof {
    key: Option<String>,
    signature: Option<String>,
    name: Option<String>,
    password: Option<String>,
    invitation: Option<String>,
    #[serde(default)]
    request_approval: bool,
    #[serde(default)]
    direct_address: bool,
}

impl Drop for Proof {
    fn drop(&mut self) {
        self.password.zeroize();
        self.invitation.zeroize();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Reply {
    pub status: &'static str,
    pub launch_permit: Option<String>,
    pub method: Option<&'static str>,
}

impl Reply {
    pub fn new(status: &'static str) -> Self {
        Self {
            status,
            launch_permit: None,
            method: None,
        }
    }
}

pub(crate) fn read_frame<T: DeserializeOwned>(stream: &mut impl Read) -> Result<T> {
    let mut header = [0; 4];
    stream
        .read_exact(&mut header)
        .context("read device access frame length")?;
    let length = u32::from_be_bytes(header) as usize;
    ensure!(
        (1..=MAX_FRAME).contains(&length),
        "invalid device access frame length"
    );
    let mut payload = Zeroizing::new(vec![0; length]);
    stream
        .read_exact(&mut payload)
        .context("read device access frame")?;
    ensure!(
        bounded_json(&payload),
        "device access frame is too deeply nested"
    );
    // Do not include JSON parser errors in logs. They may include untrusted values.
    serde_json::from_slice(&payload).map_err(|_| anyhow::anyhow!("invalid device access frame"))
}

pub(crate) fn write_frame<T: Serialize>(stream: &mut impl Write, frame: &T) -> Result<()> {
    let payload = Zeroizing::new(serde_json::to_vec(frame)?);
    ensure!(
        (1..=MAX_FRAME).contains(&payload.len()),
        "invalid device access frame length"
    );
    stream.write_all(&(payload.len() as u32).to_be_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(())
}

fn bounded_json(bytes: &[u8]) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return false;
                    }
                }
                b'}' | b']' => {
                    let Some(next) = depth.checked_sub(1) else {
                        return false;
                    };
                    depth = next;
                }
                _ => {}
            }
        }
    }
    !in_string && depth == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelRoute {
    Lan,
    Tunnel,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Channel {
    pub owner: [u8; 32],
    pub local: crate::listener::HostAddress,
    pub remote: crate::listener::HostAddress,
    pub route: ChannelRoute,
}

pub(crate) struct Challenge {
    pub id: Uuid,
    pub nonce: String,
}

pub(crate) struct Approval {
    pub id: Uuid,
    pub name: String,
    pub fingerprint: String,
    pub can_trust: bool,
}

pub(crate) enum Decision {
    Once,
    Trust,
    Deny,
}

pub(crate) struct Enrollment {
    id: Uuid,
}

pub(crate) enum Outcome {
    Reply(Reply),
    Approval(Approval),
    Enrollment(Enrollment),
}

impl Outcome {
    fn reject(status: &'static str) -> Self {
        Self::Reply(Reply::new(status))
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Password {
    salt: [u8; 16],
    hash: [u8; 32],
}

impl Password {
    fn valid(text: &str) -> bool {
        (8..=128).contains(&text.encode_utf16().count())
            && !text.chars().all(char::is_whitespace)
            && !text.chars().any(char::is_control)
    }

    fn derive(text: &str) -> Result<Self> {
        ensure!(
            Self::valid(text),
            "Use 8 to 128 characters for the connection password"
        );
        let mut password = Self {
            salt: [0; 16],
            hash: [0; 32],
        };
        OsRng.fill_bytes(&mut password.salt);
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            ITERATIONS,
            &password.salt,
            text.as_bytes(),
            &mut password.hash,
        );
        Ok(password)
    }

    fn matches(&self, text: &str) -> bool {
        Self::valid(text)
            && pbkdf2::verify(
                pbkdf2::PBKDF2_HMAC_SHA256,
                ITERATIONS,
                &self.salt,
                text.as_bytes(),
                &self.hash,
            )
            .is_ok()
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    key: String,
    certificate: [u8; 32],
    name: String,
    trusted: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TrustedDevice {
    fingerprint: String,
    name: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    version: u32,
    host_pin: String,
    enabled: bool,
    password: Option<Password>,
    devices: Vec<Device>,
}

impl Settings {
    fn load(path: &Path, host_pin: &str) -> Result<Self> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    version: 1,
                    host_pin: host_pin.to_owned(),
                    enabled: true,
                    password: None,
                    devices: Vec::new(),
                });
            }
            Err(error) => return Err(error.into()),
        };
        ensure!(
            metadata.is_file()
                && metadata.permissions().mode() & 0o077 == 0
                && metadata.len() <= MAX_SETTINGS,
            "invalid permissions or size for device access settings"
        );
        let mut state: Self = serde_json::from_slice(&fs::read(path)?)
            .map_err(|_| anyhow::anyhow!("invalid device access settings"))?;
        state.enabled = true;
        ensure!(
            state.version == 1 && state.host_pin == host_pin,
            "device access settings belong to a different Host identity"
        );
        ensure!(
            state.devices.len() <= MAX_DEVICES,
            "invalid device access device count"
        );
        let mut keys = HashSet::new();
        let mut certificates = HashSet::new();
        for device in &state.devices {
            ensure!(
                is_token(&device.key)
                    && device.name == device_name(Some(&device.name))
                    && keys.insert(&device.key)
                    && certificates.insert(device.certificate),
                "invalid device access device"
            );
        }
        Ok(state)
    }
}

struct Entry {
    channel: Channel,
    nonce: String,
    expires: Instant,
    allow_approval: bool,
    invitation: Option<[u8; 32]>,
    stage: Stage,
}

enum Stage {
    Challenge,
    VerifyPassword,
    Approval(Device),
    Enrollment(Device, &'static str),
    Enrolling(Device),
}

impl Stage {
    fn device(&self) -> Option<&Device> {
        match self {
            Self::Approval(device) | Self::Enrollment(device, _) | Self::Enrolling(device) => {
                Some(device)
            }
            _ => None,
        }
    }
}

struct Permit {
    channel: Channel,
    expires: Instant,
    request: Option<Uuid>,
}

struct Invitation {
    digest: [u8; 32],
    route: InvitationRoute,
    expires: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InvitationRoute {
    Direct(IpAddr),
    Tunnel,
}

impl InvitationRoute {
    fn allows(self, channel: Channel) -> bool {
        match self {
            Self::Direct(address) => {
                channel.route == ChannelRoute::Lan && channel.local.ip() == address
            }
            Self::Tunnel => {
                channel.route == ChannelRoute::Tunnel
                    && channel.local.ip().is_loopback()
                    && channel.remote.ip().is_loopback()
            }
        }
    }
}

struct State {
    settings: Settings,
    current_password: Option<Zeroizing<String>>,
    entries: HashMap<Uuid, Entry>,
    permits: HashMap<String, Permit>,
    failed_passwords: VecDeque<Instant>,
    failed_local_passwords: VecDeque<Instant>,
    verifying_passwords: usize,
    invitation: Option<Invitation>,
}

impl State {
    fn purge(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.expires > now);
        self.permits.retain(|_, permit| permit.expires > now);
        while self
            .failed_passwords
            .front()
            .is_some_and(|attempt| now.duration_since(*attempt) >= PASSWORD_WINDOW)
        {
            self.failed_passwords.pop_front();
        }
        while self
            .failed_local_passwords
            .front()
            .is_some_and(|attempt| now.duration_since(*attempt) >= PASSWORD_WINDOW)
        {
            self.failed_local_passwords.pop_front();
        }
        if self
            .invitation
            .as_ref()
            .is_some_and(|invite| invite.expires <= now)
        {
            self.close_invitation();
        }
    }

    fn clear_pending(&mut self) {
        self.entries.clear();
        self.permits.clear();
    }

    fn close_invitation(&mut self) {
        if self
            .invitation
            .take()
            .is_some_and(|invite| invite.route == InvitationRoute::Tunnel)
        {
            self.entries
                .retain(|_, entry| entry.channel.route != ChannelRoute::Tunnel);
            self.permits
                .retain(|_, permit| permit.channel.route != ChannelRoute::Tunnel);
        }
    }

    fn tunnel_active(&self, now: Instant) -> bool {
        self.settings.enabled
            && self.invitation.as_ref().is_some_and(|invite| {
                invite.route == InvitationRoute::Tunnel && invite.expires > now
            })
    }

    fn route_enabled(&self, channel: Channel, now: Instant) -> bool {
        match channel.route {
            ChannelRoute::Lan => true,
            ChannelRoute::Tunnel => {
                self.tunnel_active(now) && InvitationRoute::Tunnel.allows(channel)
            }
            ChannelRoute::Unavailable => false,
        }
    }

    fn invitation_valid(&self, digest: &[u8; 32], channel: Channel, now: Instant) -> bool {
        self.invitation.as_ref().is_some_and(|invite| {
            invite.route.allows(channel)
                && invite.expires > now
                && bool::from(invite.digest.ct_eq(digest))
        })
    }

    fn verify_invitation(
        &self,
        encoded: Option<&str>,
        channel: Channel,
        now: Instant,
    ) -> Option<[u8; 32]> {
        let secret = Zeroizing::new(STANDARD.decode(encoded?).ok()?);
        if secret.len() != 32 {
            return None;
        }
        let digest = Sha256::digest(&*secret).into();
        self.invitation_valid(&digest, channel, now)
            .then_some(digest)
    }

    fn entry_invitation_valid(&self, entry: &Entry, now: Instant) -> bool {
        entry
            .invitation
            .as_ref()
            .is_none_or(|digest| self.invitation_valid(digest, entry.channel, now))
    }

    fn clear_owner_grants(&mut self, owner: [u8; 32]) {
        self.entries.retain(|_, entry| entry.channel.owner != owner);
        self.permits
            .retain(|_, permit| permit.channel.owner != owner);
    }

    fn binding_status(&self, device: &Device, allow_rebind: bool) -> Option<&'static str> {
        let key_mismatch = self
            .settings
            .devices
            .iter()
            .any(|item| item.key == device.key && item.certificate != device.certificate);
        let cert_mismatch = self
            .settings
            .devices
            .iter()
            .any(|item| item.certificate == device.certificate && item.key != device.key);
        if (key_mismatch || cert_mismatch) && !allow_rebind {
            return Some("ProofRejected");
        }
        if self.entries.values().any(|entry| {
            entry.stage.device().is_some_and(|item| {
                item.key == device.key || item.certificate == device.certificate
            })
        }) {
            return Some("Unavailable");
        }
        if !self
            .settings
            .devices
            .iter()
            .any(|item| item.key == device.key || item.certificate == device.certificate)
        {
            let new_pending = self
                .entries
                .values()
                .filter(|entry| {
                    entry.stage.device().is_some_and(|item| {
                        !self
                            .settings
                            .devices
                            .iter()
                            .any(|existing| {
                                existing.key == item.key || existing.certificate == item.certificate
                            })
                    })
                })
                .count();
            if self.settings.devices.len() + new_pending >= MAX_DEVICES {
                return Some("DeviceLimit");
            }
        }
        None
    }
}

pub(crate) struct Authority {
    path: PathBuf,
    secret_path: PathBuf,
    host_pin: String,
    state: Mutex<State>,
}

impl Authority {
    pub fn open(profile: &Path, host_spki: &[u8]) -> Result<Self> {
        ensure!(!host_spki.is_empty(), "missing Host public key");
        let host_pin = fingerprint(host_spki);
        let path = profile.join("device-access.json");
        let secret_path = profile.join("device-access.secret");
        let settings = Settings::load(&path, &host_pin)?;
        let pending = secret_path.with_extension("secret.next");
        let current_password = load_saved_password(&secret_path, &host_pin, settings.password.as_ref())
            .or_else(|| load_saved_password(&pending, &host_pin, settings.password.as_ref()));
        Ok(Self {
            path,
            secret_path,
            host_pin,
            state: Mutex::new(State {
                settings,
                current_password,
                entries: HashMap::new(),
                permits: HashMap::new(),
                failed_passwords: VecDeque::new(),
                failed_local_passwords: VecDeque::new(),
                verifying_passwords: 0,
                invitation: None,
            }),
        })
    }

    pub fn host_pin(&self) -> &str {
        &self.host_pin
    }

    pub fn enabled(&self) -> bool {
        true
    }

    pub fn has_password(&self) -> bool {
        self.state.lock().unwrap().settings.password.is_some()
    }

    pub fn current_password(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .current_password
            .as_ref()
            .map(|value| value.as_str().to_owned())
    }

    pub fn verify_local_password(&self, candidate: &str) -> std::result::Result<(), &'static str> {
        let (verifier, now) = {
            let mut state = self.state.lock().unwrap();
            let now = Instant::now();
            state.purge(now);
            let Some(verifier) = state.settings.password.clone() else {
                return Ok(());
            };
            if state.failed_local_passwords.len() >= ATTEMPTS_PER_WINDOW {
                return Err("密码尝试次数过多，请一分钟后重试。");
            }
            (verifier, now)
        };
        if verifier.matches(candidate) {
            let mut state = self.state.lock().unwrap();
            state.failed_local_passwords.clear();
            return Ok(());
        }
        let mut state = self.state.lock().unwrap();
        state.purge(now);
        state.failed_local_passwords.push_back(now);
        Err("连接密码不正确，请重试。")
    }

    pub fn configure(&self, enabled: bool, password: Option<&str>) -> Result<()> {
        ensure!(enabled, "device access is always enabled");
        let derived = password.map(Password::derive).transpose()?;
        let mut state = self.state.lock().unwrap();
        if state.settings.enabled && derived.is_none() && self.path.exists() {
            return Ok(());
        }
        let mut settings = state.settings.clone();
        settings.enabled = true;
        if let Some(derived) = derived {
            settings.password = Some(derived);
        }
        let pending = self.secret_path.with_extension("secret.next");
        if let Some(raw) = password {
            // Finish a previously committed rotation before reusing its staging slot.
            if load_saved_password(&pending, &self.host_pin, state.settings.password.as_ref()).is_some() {
                fs::rename(&pending, &self.secret_path)?;
            }
            save_saved_password(&pending, &self.host_pin, raw)?;
        }
        if let Err(error) = self.save_settings(&settings) {
            if password.is_some() { let _ = fs::remove_file(&pending); }
            return Err(error);
        }
        if let Some(raw) = password {
            // The verifier is the commit point. Startup also reads the staged file if
            // a crash or filesystem error precedes this final rename.
            let _ = fs::rename(&pending, &self.secret_path);
            state.current_password = Some(Zeroizing::new(raw.to_owned()));
        }
        state.settings = settings;
        state.clear_pending();
        state.failed_passwords.clear();
        state.failed_local_passwords.clear();
        state.close_invitation();
        Ok(())
    }

    /// Replace the active invitation. Only its SHA-256 digest is kept in memory.
    pub fn mint_invitation(&self, local: IpAddr) -> Result<Zeroizing<[u8; 32]>> {
        ensure!(
            matches!(local, IpAddr::V4(address) if !address.is_unspecified() && !address.is_multicast() && !address.is_broadcast()),
            "the invitation requires an explicit IPv4 address"
        );
        self.mint_for(InvitationRoute::Direct(local))
    }

    pub fn mint_tunnel_invitation(&self) -> Result<Zeroizing<[u8; 32]>> {
        self.mint_for(InvitationRoute::Tunnel)
    }

    fn mint_for(&self, route: InvitationRoute) -> Result<Zeroizing<[u8; 32]>> {
        let mut state = self.state.lock().unwrap();
        ensure!(state.settings.enabled, "device access is disabled");
        let mut secret = Zeroizing::new([0; 32]);
        OsRng.fill_bytes(&mut *secret);
        state.close_invitation();
        state.invitation = Some(Invitation {
            digest: Sha256::digest(&*secret).into(),
            route,
            expires: Instant::now() + INVITATION_LIFETIME,
        });
        Ok(secret)
    }

    pub fn close_invitation(&self) {
        self.state.lock().unwrap().close_invitation();
    }

    pub fn tunnel_active(&self) -> bool {
        self.state.lock().unwrap().tunnel_active(Instant::now())
    }

    pub fn renew_tunnel_invitation(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if !state.tunnel_active(now) {
            return false;
        }
        state.invitation.as_mut().unwrap().expires = now + INVITATION_LIFETIME;
        true
    }

    pub fn route_enabled(&self, channel: Channel) -> bool {
        self.state
            .lock()
            .unwrap()
            .route_enabled(channel, Instant::now())
    }

    pub fn invitation_active(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.settings.enabled
            && state
                .invitation
                .as_ref()
                .is_some_and(|invite| invite.expires > Instant::now())
    }

    #[cfg(test)]
    fn clear_pending(&self) {
        self.state.lock().unwrap().clear_pending();
    }

    pub fn trusted_devices(&self) -> Vec<TrustedDevice> {
        let state = self.state.lock().unwrap();
        let mut devices: Vec<_> = state
            .settings
            .devices
            .iter()
            .filter(|device| device.trusted)
            .map(|device| TrustedDevice {
                fingerprint: device.key.clone(),
                name: device.name.clone(),
            })
            .collect();
        devices.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.fingerprint.cmp(&right.fingerprint))
        });
        devices
    }

    /// Revokes future passwordless grants without changing the stream certificate binding.
    pub fn revoke_trust(&self, fingerprint: &str) -> Result<[u8; 32]> {
        ensure!(is_token(fingerprint), "Invalid trusted device fingerprint");
        let mut state = self.state.lock().unwrap();
        let mut next = state.settings.clone();
        let device = next
            .devices
            .iter_mut()
            .find(|device| device.key == fingerprint && device.trusted)
            .context("Device trust is no longer active")?;
        device.trusted = false;
        let owner = device.certificate;
        self.save_settings(&next)?;
        state.settings = next;
        state.clear_owner_grants(owner);
        Ok(owner)
    }

    pub fn revoke(&self, owner: [u8; 32]) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if state
            .settings
            .devices
            .iter()
            .any(|device| device.certificate == owner)
        {
            let mut settings = state.settings.clone();
            settings
                .devices
                .retain(|device| device.certificate != owner);
            self.save_settings(&settings)?;
            state.settings = settings;
        }
        state.clear_owner_grants(owner);
        Ok(())
    }

    pub fn revoke_all(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.clear_pending();
        state.close_invitation();
        if !state.settings.devices.is_empty() {
            let mut settings = state.settings.clone();
            settings.devices.clear();
            self.save_settings(&settings)?;
            state.settings = settings;
        }
        Ok(())
    }

    pub fn approval_pending(&self, approval: &Approval) -> bool {
        let mut state = self.state.lock().unwrap();
        state.purge(Instant::now());
        state
            .entries
            .get(&approval.id)
            .is_some_and(|entry| matches!(entry.stage, Stage::Approval(_)))
    }

    pub fn begin(&self, channel: Channel, allow_approval: bool) -> Option<Challenge> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.purge(now);
        let allow_approval = allow_approval && channel.route == ChannelRoute::Lan;
        if !state.settings.enabled
            || !state.route_enabled(channel, now)
            || state.entries.len() >= MAX_PENDING
            || (channel.route == ChannelRoute::Lan
                && !allow_approval
                && state.settings.password.is_none())
        {
            return None;
        }
        let id = Uuid::new_v4();
        let nonce = random_token();
        state.entries.insert(
            id,
            Entry {
                channel,
                nonce: nonce.clone(),
                expires: now + CHALLENGE_LIFETIME,
                allow_approval,
                invitation: None,
                stage: Stage::Challenge,
            },
        );
        Some(Challenge { id, nonce })
    }

    pub fn end(&self, id: Uuid) {
        self.state.lock().unwrap().entries.remove(&id);
    }

    pub fn evaluate(&self, challenge: &Challenge, proof: Proof) -> Result<Outcome> {
        let mut state = self.state.lock().unwrap();
        state.purge(Instant::now());
        if !state.settings.enabled {
            return Ok(Outcome::reject("Unavailable"));
        }
        let Some(entry) = state.entries.get(&challenge.id) else {
            return Ok(Outcome::reject("ProofRejected"));
        };
        if !matches!(entry.stage, Stage::Challenge) || entry.nonce != challenge.nonce {
            return Ok(Outcome::reject("ProofRejected"));
        }
        let mut entry = state.entries.remove(&challenge.id).unwrap();
        let Some(key) = verified_key(&proof, &self.host_pin, &entry.nonce, &entry.channel.owner)
        else {
            return Ok(Outcome::reject("ProofRejected"));
        };
        let by_key = state.settings.devices.iter().find(|item| item.key == key);
        let by_cert = state
            .settings
            .devices
            .iter()
            .find(|item| item.certificate == entry.channel.owner);
        let key_cert_mismatch = by_key.is_some_and(|item| item.certificate != entry.channel.owner);
        let cert_taken_by_other_key = by_key.is_none() && by_cert.is_some();
        let is_new = by_key.is_none() && by_cert.is_none();
        let device = Device {
            key,
            certificate: entry.channel.owner,
            name: by_key
                .or(by_cert)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| device_name(proof.name.as_deref())),
            trusted: by_key
                .is_some_and(|item| !key_cert_mismatch && !cert_taken_by_other_key && item.trusted),
        };
        let allow_rebind = (key_cert_mismatch
            && (proof.password.is_some() || (proof.request_approval && entry.allow_approval)))
            || (cert_taken_by_other_key && proof.request_approval && entry.allow_approval);
        if let Some(status) = state.binding_status(&device, allow_rebind) {
            return Ok(Outcome::reject(status));
        }
        if is_new
            && (entry.channel.route != ChannelRoute::Lan
                || !proof.direct_address
                || proof.invitation.is_some())
        {
            let Some(digest) =
                state.verify_invitation(proof.invitation.as_deref(), entry.channel, Instant::now())
            else {
                return Ok(Outcome::reject("InviteRequired"));
            };
            entry.invitation = Some(digest);
        }
        if device.trusted {
            return Ok(ready(&mut state, challenge.id, entry, device, "trusted"));
        }
        if proof.request_approval
            && (entry.allow_approval || (proof.password.is_none() && entry.invitation.is_some()))
        {
            entry.expires = entry.expires.min(Instant::now() + APPROVAL_LIFETIME);
            let approval = Approval {
                id: challenge.id,
                name: device.name.clone(),
                fingerprint: device.key.clone(),
                can_trust: true,
            };
            entry.stage = Stage::Approval(device);
            state.entries.insert(challenge.id, entry);
            return Ok(Outcome::Approval(approval));
        }

        let (Some(password), Some(verifier)) = (&proof.password, state.settings.password.clone())
        else {
            return Ok(Outcome::reject("PasswordRequired"));
        };
        if state.failed_passwords.len() + state.verifying_passwords >= ATTEMPTS_PER_WINDOW
            || state.verifying_passwords >= MAX_CONCURRENT_PASSWORDS
        {
            return Ok(Outcome::reject("RateLimited"));
        }
        entry.stage = Stage::VerifyPassword;
        state.entries.insert(challenge.id, entry);
        state.verifying_passwords += 1;
        drop(state);

        let verified = verifier.matches(password);
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.verifying_passwords -= 1;
        state.purge(now);
        let Some(entry) = state.entries.remove(&challenge.id) else {
            return Ok(Outcome::reject("Unavailable"));
        };
        if !state.settings.enabled {
            return Ok(Outcome::reject("Unavailable"));
        }
        if !verified {
            state.failed_passwords.push_back(now);
            return Ok(Outcome::reject("PasswordRejected"));
        }
        Ok(ready(&mut state, challenge.id, entry, device, "password"))
    }

    pub fn decide(&self, approval: Approval, decision: Decision) -> Result<Outcome> {
        let mut state = self.state.lock().unwrap();
        state.purge(Instant::now());
        let Some(entry) = state.entries.get(&approval.id) else {
            return Ok(Outcome::reject("ApprovalTimedOut"));
        };
        let Stage::Approval(device) = &entry.stage else {
            return Ok(Outcome::reject("ApprovalInterrupted"));
        };
        let mut device = device.clone();
        let entry = state.entries.remove(&approval.id).unwrap();
        let method = match decision {
            Decision::Once => "once",
            Decision::Trust => {
                device.trusted = true;
                "trusted"
            }
            Decision::Deny => return Ok(Outcome::reject("Declined")),
        };
        Ok(ready(&mut state, approval.id, entry, device, method))
    }

    pub fn enroll(
        &self,
        enrollment: Enrollment,
        register: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Reply> {
        let id = enrollment.id;
        let (device, method) = {
            let mut state = self.state.lock().unwrap();
            let now = Instant::now();
            state.purge(now);
            let Some(entry) = state.entries.get(&id) else {
                return Ok(Reply::new("Unavailable"));
            };
            let Stage::Enrollment(device, method) = &entry.stage else {
                return Ok(Reply::new("Unavailable"));
            };
            if !state.entry_invitation_valid(entry, now) {
                state.entries.remove(&id);
                return Ok(Reply::new("InviteRequired"));
            }
            let (device, method) = (device.clone(), *method);
            state.entries.get_mut(&id).unwrap().stage = Stage::Enrolling(device.clone());
            (device, method)
        };
        if let Err(error) = register(&device.name) {
            self.end(id);
            return Err(error.context("register streaming certificate"));
        }

        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.purge(now);
        let Some(entry) = state.entries.remove(&id) else {
            return Ok(Reply::new("Unavailable"));
        };
        if !state.settings.enabled
            || !matches!(entry.stage, Stage::Enrolling(_))
            || state.permits.len() >= MAX_PENDING
        {
            return Ok(Reply::new("Unavailable"));
        }
        if !state.entry_invitation_valid(&entry, now) {
            return Ok(Reply::new("InviteRequired"));
        }
        let replaced_owners: Vec<[u8; 32]> = state
            .settings
            .devices
            .iter()
            .filter(|item| item.key == device.key || item.certificate == device.certificate)
            .map(|item| item.certificate)
            .collect();
        let mut settings = state.settings.clone();
        settings
            .devices
            .retain(|item| item.key != device.key && item.certificate != device.certificate);
        settings.devices.push(device);
        self.save_settings(&settings)?;
        state.settings = settings;
        for owner in replaced_owners {
            state
                .permits
                .retain(|_, permit| permit.channel.owner != owner);
        }
        let token = random_token();
        state.permits.insert(
            token.clone(),
            Permit {
                channel: entry.channel,
                expires: now + PERMIT_LIFETIME,
                request: None,
            },
        );
        Ok(Reply {
            status: "Authorized",
            launch_permit: Some(token),
            method: Some(method),
        })
    }

    pub fn reserve(&self, token: &str, channel: Channel, request: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        state.purge(Instant::now());
        if !state.settings.enabled
            || !state.route_enabled(channel, Instant::now())
            || request.is_nil()
            || !is_token(token)
        {
            return false;
        }
        let Some(permit) = state.permits.get_mut(token) else {
            return false;
        };
        if permit.channel != channel || permit.request.is_some_and(|id| id != request) {
            return false;
        }
        permit.request = Some(request);
        true
    }

    pub fn consume(&self, token: &str, channel: Channel, request: Uuid) -> bool {
        let mut state = self.state.lock().unwrap();
        state.purge(Instant::now());
        if !state.settings.enabled
            || !state.route_enabled(channel, Instant::now())
            || !is_token(token)
            || !state
                .permits
                .get(token)
                .is_some_and(|permit| permit.channel == channel && permit.request == Some(request))
        {
            return false;
        }
        state.permits.remove(token);
        true
    }

    fn save_settings(&self, settings: &Settings) -> Result<()> {
        crate::identity::save(&self.path, &serde_json::to_value(settings)?)
            .context("save device access settings")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedPassword {
    version: u32,
    host_pin: String,
    password: String,
}

fn load_saved_password(
    path: &Path,
    host_pin: &str,
    verifier: Option<&Password>,
) -> Option<Zeroizing<String>> {
    let verifier = verifier?;
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 || metadata.len() > 2048 {
        return None;
    }
    let bytes = Zeroizing::new(fs::read(path).ok()?);
    let parsed: SavedPassword = serde_json::from_slice(&bytes).ok()?;
    let candidate = Zeroizing::new(parsed.password);
    if parsed.version != 1 || parsed.host_pin != host_pin || !verifier.matches(&candidate) {
        return None;
    }
    Some(candidate)
}

fn save_saved_password(path: &Path, host_pin: &str, password: &str) -> Result<()> {
    let payload = serde_json::json!({
        "version": 1,
        "hostPin": host_pin,
        "password": password,
    });
    crate::identity::save(path, &payload).context("save local connection password")
}

fn ready(
    state: &mut State,
    id: Uuid,
    mut entry: Entry,
    device: Device,
    method: &'static str,
) -> Outcome {
    if !state.entry_invitation_valid(&entry, Instant::now()) {
        return Outcome::reject("InviteRequired");
    }
    if let Some(status) = state.binding_status(&device, true) {
        return Outcome::reject(status);
    }
    if state.permits.len() >= MAX_PENDING {
        return Outcome::reject("RateLimited");
    }
    entry.stage = Stage::Enrollment(device, method);
    state.entries.insert(id, entry);
    Outcome::Enrollment(Enrollment { id })
}

fn fingerprint(bytes: &[u8]) -> String {
    hex::encode_upper(Sha256::digest(bytes))
}

fn random_token() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode_upper(bytes)
}

fn is_token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F'))
}

fn device_name(name: Option<&str>) -> String {
    name.map(str::trim)
        .filter(|name| {
            (1..=80).contains(&name.encode_utf16().count()) && !name.chars().any(char::is_control)
        })
        .unwrap_or("PiuLink")
        .to_owned()
}

fn verified_key(proof: &Proof, host_pin: &str, nonce: &str, owner: &[u8; 32]) -> Option<String> {
    let key = STANDARD.decode(proof.key.as_deref()?).ok()?;
    let signature = STANDARD.decode(proof.signature.as_deref()?).ok()?;
    let public = key.strip_prefix(P256_SPKI)?;
    if public.len() != 65 || public[0] != 4 || !(8..=72).contains(&signature.len()) {
        return None;
    }
    let transcript = format!(
        "piulink-device-access-v1\n{host_pin}\n{nonce}\n{}",
        hex::encode_upper(owner)
    );
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, public)
        .verify(transcript.as_bytes(), &signature)
        .ok()?;
    Some(fingerprint(&key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
    };
    use serde_json::{json, Value};

    struct Signer(EcdsaKeyPair);

    impl Signer {
        fn new() -> Self {
            let random = SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
            Self(
                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &random)
                    .unwrap(),
            )
        }

        fn proof(
            &self,
            host: &Authority,
            challenge: &Challenge,
            channel: Channel,
            password: Option<&str>,
            approve: bool,
        ) -> Proof {
            let mut spki = P256_SPKI.to_vec();
            spki.extend_from_slice(self.0.public_key().as_ref());
            let transcript = format!(
                "piulink-device-access-v1\n{}\n{}\n{}",
                host.host_pin(),
                challenge.nonce,
                hex::encode_upper(channel.owner)
            );
            let signature = self
                .0
                .sign(&SystemRandom::new(), transcript.as_bytes())
                .unwrap();
            Proof {
                key: Some(STANDARD.encode(spki)),
                signature: Some(STANDARD.encode(signature.as_ref())),
                name: Some(" Mac 客户端 ".to_owned()),
                password: password.map(str::to_owned),
                invitation: None,
                request_approval: approve,
                direct_address: true,
            }
        }
    }

    fn channel(owner: u8, remote: &str) -> Channel {
        Channel {
            owner: [owner; 32],
            local: "127.0.0.1".parse().unwrap(),
            remote: remote.parse().unwrap(),
            route: ChannelRoute::Lan,
        }
    }

    fn rejected(outcome: Outcome, expected: &str) {
        let Outcome::Reply(reply) = outcome else {
            panic!("unexpected authorization")
        };
        assert_eq!(reply.status, expected);
        assert!(reply.launch_permit.is_none());
    }

    fn enrollment(outcome: Outcome) -> Enrollment {
        let Outcome::Enrollment(grant) = outcome else {
            panic!("expected enrollment")
        };
        grant
    }

    fn approval(outcome: Outcome) -> Approval {
        let Outcome::Approval(request) = outcome else {
            panic!("expected owner approval")
        };
        request
    }

    fn invitation_proof(
        host: &Authority,
        signer: &Signer,
        client: Channel,
        secret: &[u8],
        request_approval: bool,
    ) -> (Challenge, Proof) {
        let challenge = host.begin(client, true).unwrap();
        let mut proof = signer.proof(host, &challenge, client, None, request_approval);
        proof.direct_address = false;
        proof.invitation = Some(STANDARD.encode(secret));
        (challenge, proof)
    }

    #[test]
    fn frame_matches_windows_fields_and_rejects_oversize_or_excess_depth() {
        let nonce = "EF".repeat(32);
        let mut bytes = Vec::new();
        write_frame(
            &mut bytes,
            &ChallengeResponse {
                nonce: Some(&nonce),
            },
        )
        .unwrap();
        assert_eq!(
            u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize,
            bytes.len() - 4
        );
        assert_eq!(
            read_frame::<Value>(&mut bytes.as_slice()).unwrap(),
            json!({"nonce":nonce})
        );

        bytes.clear();
        write_frame(
            &mut bytes,
            &json!({
                "key": "AA==",
                "signature": "AA==",
                "name": r#"test {} ""#,
                "requestApproval": true,
                "directAddress": true
            }),
        )
        .unwrap();
        let proof: Proof = read_frame(&mut bytes.as_slice()).unwrap();
        assert!(proof.request_approval && proof.direct_address);
        assert_eq!(proof.name.as_deref(), Some(r#"test {} ""#));

        assert!(read_frame::<Proof>(&mut &(4097u32.to_be_bytes())[..]).is_err());
        assert!(read_frame::<Proof>(&mut &b"\0\0\0\x02{"[..]).is_err());
        bytes.clear();
        write_frame(&mut bytes, &json!({"nested": [[[[[]]]]]})).unwrap();
        assert!(read_frame::<Proof>(&mut bytes.as_slice()).is_err());
        bytes.clear();
        write_frame(
            &mut bytes,
            &Reply {
                status: "Authorized",
                launch_permit: Some("AB".repeat(32)),
                method: Some("once"),
            },
        )
        .unwrap();
        assert_eq!(
            read_frame::<Value>(&mut bytes.as_slice()).unwrap(),
            json!({
                "status":"Authorized","launchPermit":"AB".repeat(32),"method":"once"
            })
        );
    }

    #[test]
    fn password_enrollment_uses_private_storage_and_one_observed_route() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"host spki").unwrap();
        let client = channel(1, "127.0.0.1");
        let signer = Signer::new();
        assert!(host.enabled());
        assert!(!host.has_password());
        assert!(host.begin(client, false).is_none());
        assert!(host.begin(client, true).is_some());
        assert!(host.configure(false, None).is_err());
        host.configure(true, Some("Long password 你好")).unwrap();
        let mut external = client;
        external.route = ChannelRoute::Unavailable;
        assert!(host.begin(external, true).is_none());

        let challenge = host.begin(client, false).unwrap();
        rejected(
            host.evaluate(
                &challenge,
                signer.proof(&host, &challenge, client, None, false),
            )
            .unwrap(),
            "PasswordRequired",
        );
        let challenge = host.begin(client, false).unwrap();
        let wrong = signer.proof(&host, &challenge, client, Some("incorrect password"), false);
        rejected(
            host.evaluate(&challenge, wrong).unwrap(),
            "PasswordRejected",
        );

        let challenge = host.begin(client, false).unwrap();
        let proof = signer.proof(&host, &challenge, client, Some("Long password 你好"), false);
        let grant = enrollment(host.evaluate(&challenge, proof).unwrap());
        rejected(
            host.evaluate(
                &challenge,
                signer.proof(&host, &challenge, client, None, false),
            )
            .unwrap(),
            "ProofRejected",
        );
        let reply = host
            .enroll(grant, |label| {
                assert_eq!(label, "Mac 客户端");
                // A caller may safely recheck server settings in this callback.
                assert!(host.enabled());
                Ok(())
            })
            .unwrap();
        assert_eq!(reply.method, Some("password"));
        let token = reply.launch_permit.unwrap();
        assert!(is_token(&token));

        let request = Uuid::new_v4();
        let different = Uuid::new_v4();
        assert!(!host.consume(&token, client, request));
        assert!(!host.reserve(&token, channel(2, "127.0.0.1"), request));
        assert!(!host.reserve(&token, channel(1, "127.0.0.2"), request));
        let mut other_local = client;
        other_local.local = "127.0.0.2".parse().unwrap();
        assert!(!host.reserve(&token, other_local, request));
        assert!(host.reserve(&token, client, request));
        assert!(host.reserve(&token, client, request));
        assert!(!host.reserve(&token, client, different));
        assert!(!host.consume(&token, client, different));
        assert!(host.consume(&token, client, request));
        assert!(!host.consume(&token, client, request));

        let path = profile.path().join("device-access.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("Long password"));
        drop(host);
        let host = Authority::open(profile.path(), b"host spki").unwrap();
        assert!(host.enabled() && host.has_password());
        assert!(!host.reserve(&token, client, request));
        assert!(Authority::open(profile.path(), b"different host").is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Authority::open(profile.path(), b"host spki").is_err());
    }

    #[test]
    fn password_matches_the_independent_windows_parameter_vector() {
        let verifier = Password {
            salt: std::array::from_fn(|index| index as u8),
            hash: hex::decode("6722fa83997f8c74c1e701a2339b9198dc48ec036310c8ca3cf3d532f2240973")
                .unwrap()
                .try_into()
                .unwrap(),
        };
        assert!(verifier.matches("互操作 Password 7"));
        assert!(!verifier.matches("互操作 Password 8"));
    }

    #[test]
    fn owner_approval_once_trust_timeout_and_revoke_are_distinct() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"owner host").unwrap();
        host.configure(true, None).unwrap();
        let client = channel(6, "192.168.1.10");
        let key = Signer::new();
        assert!(host.begin(client, false).is_none());
        let request = || {
            let challenge = host.begin(client, true).unwrap();
            let proof = key.proof(&host, &challenge, client, None, true);
            approval(host.evaluate(&challenge, proof).unwrap())
        };

        let pending = request();
        assert!(pending.can_trust);
        assert_eq!(pending.name, "Mac 客户端");
        assert!(is_token(&pending.fingerprint));
        let grant = enrollment(host.decide(pending, Decision::Once).unwrap());
        let once = host.enroll(grant, |_| Ok(())).unwrap();
        assert_eq!(once.method, Some("once"));

        rejected(host.decide(request(), Decision::Deny).unwrap(), "Declined");
        let expired = request();
        host.state
            .lock()
            .unwrap()
            .entries
            .get_mut(&expired.id)
            .unwrap()
            .expires = Instant::now();
        rejected(
            host.decide(expired, Decision::Trust).unwrap(),
            "ApprovalTimedOut",
        );

        let grant = enrollment(host.decide(request(), Decision::Trust).unwrap());
        let trusted = host.enroll(grant, |_| Ok(())).unwrap();
        assert_eq!(trusted.method, Some("trusted"));
        let reloaded = Authority::open(profile.path(), b"owner host").unwrap();
        let challenge = reloaded.begin(client, true).unwrap();
        let proof = key.proof(&reloaded, &challenge, client, None, false);
        let grant = enrollment(reloaded.evaluate(&challenge, proof).unwrap());
        assert_eq!(
            reloaded.enroll(grant, |_| Ok(())).unwrap().method,
            Some("trusted")
        );
        drop(reloaded);

        host.revoke(client.owner).unwrap();
        assert!(!host.reserve(&trusted.launch_permit.unwrap(), client, Uuid::new_v4()));
        drop(host);
        let host = Authority::open(profile.path(), b"owner host").unwrap();
        let challenge = host.begin(client, true).unwrap();
        rejected(
            host.evaluate(
                &challenge,
                key.proof(&host, &challenge, client, None, false),
            )
            .unwrap(),
            "PasswordRequired",
        );
    }

    #[test]
    fn revoking_remembered_trust_clears_grants_without_erasing_the_certificate_binding() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"trust fixture").unwrap();
        host.configure(true, None).unwrap();
        let client = channel(6, "192.168.1.10");
        let other = channel(7, "192.168.1.11");
        let key = Signer::new();
        let other_key = Signer::new();
        let remember = |channel, signer: &Signer| {
            let request = host.begin(channel, true).unwrap();
            let proof = signer.proof(&host, &request, channel, None, true);
            let allow = approval(host.evaluate(&request, proof).unwrap());
            let fingerprint = allow.fingerprint.clone();
            let enrolled = enrollment(host.decide(allow, Decision::Trust).unwrap());
            let reply = host.enroll(enrolled, |_| Ok(())).unwrap();
            assert_eq!(reply.method, Some("trusted"));
            (fingerprint, reply.launch_permit.unwrap())
        };
        let (fingerprint, permit) = remember(client, &key);
        let (other_fingerprint, other_permit) = remember(other, &other_key);
        assert_eq!(host.trusted_devices().len(), 2);
        let request = Uuid::new_v4();
        assert!(host.reserve(&permit, client, request));
        let challenge = host.begin(client, true).unwrap();
        let proof = key.proof(&host, &challenge, client, None, false);
        let stale_grant = enrollment(host.evaluate(&challenge, proof).unwrap());
        let waiting = host.begin(client, true).unwrap();

        assert!(host.revoke_trust("not a fingerprint").is_err());
        assert_eq!(host.revoke_trust(&fingerprint).unwrap(), client.owner);
        assert!(host.revoke_trust(&fingerprint).is_err());
        assert!(!host.consume(&permit, client, request));
        assert!(host.reserve(&other_permit, other, Uuid::new_v4()));
        assert_eq!(
            host.enroll(stale_grant, |_| panic!("revoked grant re-enrolled"))
                .unwrap()
                .status,
            "Unavailable",
        );
        rejected(
            host.evaluate(&waiting, key.proof(&host, &waiting, client, None, true))
                .unwrap(),
            "ProofRejected",
        );
        drop(host);

        let reloaded = Authority::open(profile.path(), b"trust fixture").unwrap();
        assert_eq!(
            reloaded.trusted_devices(),
            [TrustedDevice {
                fingerprint: other_fingerprint,
                name: "Mac 客户端".into(),
            }]
        );
        let challenge = reloaded.begin(client, true).unwrap();
        rejected(
            reloaded
                .evaluate(
                    &challenge,
                    key.proof(&reloaded, &challenge, client, None, false),
                )
                .unwrap(),
            "PasswordRequired",
        );
        let mismatched = reloaded.begin(other, true).unwrap();
        rejected(
            reloaded
                .evaluate(
                    &mismatched,
                    key.proof(&reloaded, &mismatched, other, None, false),
                )
                .unwrap(),
            "ProofRejected",
        );
    }

    #[test]
    fn revoke_all_drops_pending_grants_and_previously_trusted_keys_after_restart() {
        let profile = tempfile::tempdir().unwrap();
        let spki = b"bulk revocation host";
        let host = Authority::open(profile.path(), spki).unwrap();
        host.configure(true, Some("Fixture password")).unwrap();
        let client = channel(6, "127.0.0.1");
        let other = channel(7, "127.0.0.1");
        let key = Signer::new();
        let other_key = Signer::new();
        let request = |client, key: &Signer| {
            let challenge = host.begin(client, true).unwrap();
            let proof = key.proof(&host, &challenge, client, None, true);
            approval(host.evaluate(&challenge, proof).unwrap())
        };

        let grant = enrollment(host.decide(request(client, &key), Decision::Trust).unwrap());
        let enrolled = host.enroll(grant, |_| Ok(())).unwrap();
        let permit = enrolled.launch_permit.unwrap();
        let lease = Uuid::new_v4();
        assert!(host.reserve(&permit, client, lease));
        let pending = request(other, &other_key);
        assert!(host.approval_pending(&pending));
        let trusted_challenge = host.begin(client, true).unwrap();
        let trusted_proof = key.proof(&host, &trusted_challenge, client, None, false);
        let old_grant = enrollment(host.evaluate(&trusted_challenge, trusted_proof).unwrap());

        host.revoke_all().unwrap();
        assert!(!host.approval_pending(&pending));
        assert!(!host.consume(&permit, client, lease));
        assert_eq!(
            host.enroll(old_grant, |_| panic!("revoked grant reached enrollment"))
                .unwrap()
                .status,
            "Unavailable"
        );
        drop(host);

        let host = Authority::open(profile.path(), spki).unwrap();
        assert!(host.enabled() && host.has_password());
        let challenge = host.begin(client, true).unwrap();
        let proof = key.proof(&host, &challenge, client, None, false);
        rejected(
            host.evaluate(&challenge, proof).unwrap(),
            "PasswordRequired",
        );
    }

    #[test]
    fn proof_binds_nonce_host_certificate_key_and_direct_route() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"verify host").unwrap();
        host.configure(true, None).unwrap();
        let client = channel(9, "192.168.0.2");
        let other = channel(10, "192.168.0.2");
        let signer = Signer::new();

        let earlier = host.begin(client, true).unwrap();
        let later = host.begin(client, true).unwrap();
        rejected(
            host.evaluate(&later, signer.proof(&host, &earlier, client, None, true))
                .unwrap(),
            "ProofRejected",
        );
        let challenge = host.begin(client, true).unwrap();
        rejected(
            host.evaluate(
                &challenge,
                signer.proof(&host, &challenge, other, None, true),
            )
            .unwrap(),
            "ProofRejected",
        );
        let challenge = host.begin(client, true).unwrap();
        let mut proof = signer.proof(&host, &challenge, client, None, true);
        proof.direct_address = false;
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");

        let challenge = host.begin(client, true).unwrap();
        let grant = enrollment(
            host.decide(
                approval(
                    host.evaluate(
                        &challenge,
                        signer.proof(&host, &challenge, client, None, true),
                    )
                    .unwrap(),
                ),
                Decision::Trust,
            )
            .unwrap(),
        );
        host.enroll(grant, |_| Ok(())).unwrap();
        let changed = host.begin(other, true).unwrap();
        rejected(
            host.evaluate(&changed, signer.proof(&host, &changed, other, None, false))
                .unwrap(),
            "ProofRejected",
        );
        let other_signer = Signer::new();
        let changed = host.begin(client, true).unwrap();
        rejected(
            host.evaluate(
                &changed,
                other_signer.proof(&host, &changed, client, None, false),
            )
            .unwrap(),
            "ProofRejected",
        );
    }

    #[test]
    fn rotation_and_disabled_state_invalidate_pending_work_and_throttle_passwords() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"rotate host").unwrap();
        let client = channel(15, "192.168.0.5");
        let key = Signer::new();
        host.configure(true, Some("first-pass")).unwrap();
        let challenge = host.begin(client, true).unwrap();
        let request = approval(
            host.evaluate(&challenge, key.proof(&host, &challenge, client, None, true))
                .unwrap(),
        );
        host.configure(true, Some("second-pass")).unwrap();
        rejected(
            host.decide(request, Decision::Once).unwrap(),
            "ApprovalTimedOut",
        );

        let now = Instant::now();
        host.state
            .lock()
            .unwrap()
            .failed_passwords
            .extend([now; ATTEMPTS_PER_WINDOW]);
        let challenge = host.begin(client, false).unwrap();
        rejected(
            host.evaluate(
                &challenge,
                key.proof(&host, &challenge, client, Some("second-pass"), false),
            )
            .unwrap(),
            "RateLimited",
        );
        assert!(host.configure(false, None).is_err());
        assert!(host.enabled() && host.has_password());
        assert!(host.begin(client, true).is_some());
        host.clear_pending();
    }

    #[test]
    fn failed_certificate_registration_never_returns_a_permit() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"failed registration").unwrap();
        host.configure(true, None).unwrap();
        let client = channel(5, "127.0.0.1");
        let key = Signer::new();
        let challenge = host.begin(client, true).unwrap();
        let request = approval(
            host.evaluate(&challenge, key.proof(&host, &challenge, client, None, true))
                .unwrap(),
        );
        let grant = enrollment(host.decide(request, Decision::Trust).unwrap());
        assert!(host
            .enroll(grant, |_| anyhow::bail!("fixture registration failed"))
            .is_err());
        let state = host.state.lock().unwrap();
        assert!(state.settings.devices.is_empty());
        assert!(state.permits.is_empty());
    }

    #[test]
    fn local_invitation_is_reusable_but_each_guest_still_needs_authorization() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"invitation host").unwrap();
        let client = channel(10, "127.0.0.1");
        let signer = Signer::new();
        assert!(host.enabled());
        assert!(host.mint_invitation("0.0.0.0".parse().unwrap()).is_err());
        let secret = host.mint_invitation(client.local.ip()).unwrap();
        assert!(host.invitation_active());

        let mut different = client;
        different.local = "127.0.0.2".parse().unwrap();
        let (challenge, proof) = invitation_proof(&host, &signer, different, &*secret, true);
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");
        different.route = ChannelRoute::Unavailable;
        assert!(host.begin(different, true).is_none());

        let (challenge, proof) = invitation_proof(&host, &signer, client, &[1; 31], true);
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");
        let mut wrong = *secret;
        wrong[0] ^= 1;
        let (challenge, proof) = invitation_proof(&host, &signer, client, &wrong, true);
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");
        let (challenge, proof) = invitation_proof(&host, &signer, client, &*secret, false);
        rejected(
            host.evaluate(&challenge, proof).unwrap(),
            "PasswordRequired",
        );

        let (challenge, proof) = invitation_proof(&host, &signer, client, &*secret, true);
        let request = approval(host.evaluate(&challenge, proof).unwrap());
        let grant = enrollment(host.decide(request, Decision::Once).unwrap());
        let first = host.enroll(grant, |_| Ok(())).unwrap();
        assert_eq!(first.method, Some("once"));

        let guest = channel(11, "127.0.0.1");
        let (challenge, proof) = invitation_proof(&host, &Signer::new(), guest, &*secret, true);
        let request = approval(host.evaluate(&challenge, proof).unwrap());
        let grant = enrollment(host.decide(request, Decision::Once).unwrap());
        assert_eq!(host.enroll(grant, |_| Ok(())).unwrap().method, Some("once"));

        host.close_invitation();
        assert!(!host.invitation_active());
        let permit = first.launch_permit.unwrap();
        let request = Uuid::new_v4();
        assert!(host.reserve(&permit, client, request));
        assert!(host.consume(&permit, client, request));
    }

    #[test]
    fn expiration_rotation_and_revocation_block_pending_invite_enrollment() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"rotating invitation host").unwrap();
        host.configure(true, None).unwrap();
        let client = channel(12, "127.0.0.1");
        let signer = Signer::new();
        let expired = host.mint_invitation(client.local.ip()).unwrap();
        host.state
            .lock()
            .unwrap()
            .invitation
            .as_mut()
            .unwrap()
            .expires = Instant::now();
        assert!(!host.invitation_active());
        let (challenge, proof) = invitation_proof(&host, &signer, client, &*expired, true);
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");

        let invitation = host.mint_invitation(client.local.ip()).unwrap();
        let (challenge, proof) = invitation_proof(&host, &signer, client, &*invitation, true);
        let request = approval(host.evaluate(&challenge, proof).unwrap());
        let replacement = host.mint_invitation(client.local.ip()).unwrap();
        rejected(
            host.decide(request, Decision::Once).unwrap(),
            "InviteRequired",
        );
        let (challenge, proof) = invitation_proof(&host, &signer, client, &*replacement, true);
        let request = approval(host.evaluate(&challenge, proof).unwrap());
        let grant = enrollment(host.decide(request, Decision::Once).unwrap());
        host.close_invitation();
        let reply = host
            .enroll(grant, |_| {
                panic!("revoked invitation registered a certificate")
            })
            .unwrap();
        assert_eq!(reply.status, "InviteRequired");
        assert!(reply.launch_permit.is_none());

        let _secret = host.mint_invitation(client.local.ip()).unwrap();
        assert!(
            !Authority::open(profile.path(), b"rotating invitation host")
                .unwrap()
                .invitation_active()
        );
        assert!(host.configure(false, None).is_err());
        assert!(host.invitation_active());
        host.configure(true, Some("New password 9")).unwrap();
        assert!(!host.invitation_active());
    }

    #[test]
    fn tunnel_requires_its_own_invitation_and_never_prompts_the_lan_owner() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"tunnel invitation Host").unwrap();
        host.configure(true, Some("TemporaryPass7")).unwrap();
        let lan = channel(13, "127.0.0.1");
        let tunnel = Channel {
            route: ChannelRoute::Tunnel,
            ..lan
        };
        let signer = Signer::new();
        assert!(host.begin(tunnel, true).is_none());
        let secret = host.mint_tunnel_invitation().unwrap();

        let ordinary = host.begin(tunnel, true).unwrap();
        let proof = signer.proof(&host, &ordinary, tunnel, Some("TemporaryPass7"), true);
        rejected(host.evaluate(&ordinary, proof).unwrap(), "InviteRequired");
        let (challenge, proof) = invitation_proof(&host, &signer, lan, &*secret, true);
        rejected(host.evaluate(&challenge, proof).unwrap(), "InviteRequired");
        let (challenge, proof) = invitation_proof(&host, &signer, tunnel, &*secret, true);
        let pending = approval(host.evaluate(&challenge, proof).unwrap());
        host.decide(pending, Decision::Deny).unwrap();

        assert!(host.renew_tunnel_invitation());
        let (challenge, mut proof) = invitation_proof(&host, &signer, tunnel, &*secret, true);
        proof.password = Some("TemporaryPass7".into());
        let grant = enrollment(host.evaluate(&challenge, proof).unwrap());
        let reply = host.enroll(grant, |_| Ok(())).unwrap();
        assert_eq!(reply.method, Some("password"));
        let permit = reply.launch_permit.unwrap();
        let request = Uuid::new_v4();
        assert!(!host.reserve(&permit, lan, request));
        assert!(host.reserve(&permit, tunnel, request));

        host.close_invitation();
        assert!(host.begin(tunnel, true).is_none());
        assert!(!host.renew_tunnel_invitation());
        assert!(!host.consume(&permit, tunnel, request));
        host.mint_tunnel_invitation().unwrap();
        assert!(!host.consume(&permit, tunnel, request));
        let now = Instant::now();
        host.state
            .lock()
            .unwrap()
            .invitation
            .as_mut()
            .unwrap()
            .expires = now;
        assert!(host.begin(tunnel, true).is_none());
        assert!(!host.renew_tunnel_invitation());
    }

    #[test]
    fn password_rotation_preserves_verified_secret_across_staging_failures() {
        let profile = tempfile::tempdir().unwrap();
        let open = || Authority::open(profile.path(), b"rotation-fixture").unwrap();
        let host = open();
        host.configure(true, Some("FixtureOld-1")).unwrap();
        let staging = profile.path().join("device-access.secret.next");
        fs::create_dir(&staging).unwrap();
        assert!(host.configure(true, Some("FixtureNew-2")).is_err());
        assert_eq!(open().current_password().as_deref(), Some("FixtureOld-1"));
        fs::remove_dir(&staging).unwrap();
        let primary = profile.path().join("device-access.secret");
        fs::remove_file(&primary).unwrap();
        fs::create_dir(&primary).unwrap();
        host.configure(true, Some("FixtureNew-2")).unwrap();
        assert!(host.verify_local_password("FixtureNew-2").is_ok());
        assert_eq!(open().current_password().as_deref(), Some("FixtureNew-2"));
    }

    #[test]
    fn current_password_local_verification_and_identity_rebind() {
        let profile = tempfile::tempdir().unwrap();
        let host = Authority::open(profile.path(), b"rebind host").unwrap();
        assert_eq!(host.current_password(), None);
        host.configure(true, None).unwrap();
        assert!(profile.path().join("device-access.json").is_file());

        host.configure(true, Some("UnifiedPass-1")).unwrap();
        assert_eq!(host.current_password().as_deref(), Some("UnifiedPass-1"));
        assert!(host.verify_local_password("UnifiedPass-1").is_ok());
        assert!(host.verify_local_password("wrong-pass").is_err());

        let reopened = Authority::open(profile.path(), b"rebind host").unwrap();
        assert_eq!(reopened.current_password().as_deref(), Some("UnifiedPass-1"));
        reopened.configure(true, Some("ResetWithoutOld-2")).unwrap();
        assert_eq!(
            reopened.current_password().as_deref(),
            Some("ResetWithoutOld-2")
        );

        let first = channel(11, "127.0.0.1");
        let second = channel(12, "127.0.0.1");
        let signer = Signer::new();
        let challenge = reopened.begin(first, true).unwrap();
        let allow = approval(
            reopened
                .evaluate(
                    &challenge,
                    signer.proof(&reopened, &challenge, first, None, true),
                )
                .unwrap(),
        );
        let grant = enrollment(reopened.decide(allow, Decision::Trust).unwrap());
        assert_eq!(reopened.enroll(grant, |_| Ok(())).unwrap().method, Some("trusted"));

        // Same key with rotated TLS cert must reject passwordless connect, then rebind with password.
        let drift = reopened.begin(second, true).unwrap();
        rejected(
            reopened
                .evaluate(&drift, signer.proof(&reopened, &drift, second, None, false))
                .unwrap(),
            "ProofRejected",
        );
        let drift_pwd = reopened.begin(second, true).unwrap();
        let grant = enrollment(
            reopened
                .evaluate(
                    &drift_pwd,
                    signer.proof(
                        &reopened,
                        &drift_pwd,
                        second,
                        Some("ResetWithoutOld-2"),
                        false,
                    ),
                )
                .unwrap(),
        );
        assert_eq!(
            reopened.enroll(grant, |_| Ok(())).unwrap().method,
            Some("password")
        );

        // New key claiming the bound certificate rejects password-only, then rebinds on owner approval.
        let replacement = Signer::new();
        let take_pwd = reopened.begin(second, true).unwrap();
        rejected(
            reopened
                .evaluate(
                    &take_pwd,
                    replacement.proof(
                        &reopened,
                        &take_pwd,
                        second,
                        Some("ResetWithoutOld-2"),
                        false,
                    ),
                )
                .unwrap(),
            "ProofRejected",
        );
        let take_owner = reopened.begin(second, true).unwrap();
        let allow = approval(
            reopened
                .evaluate(
                    &take_owner,
                    replacement.proof(&reopened, &take_owner, second, None, true),
                )
                .unwrap(),
        );
        let grant = enrollment(reopened.decide(allow, Decision::Once).unwrap());
        assert_eq!(reopened.enroll(grant, |_| Ok(())).unwrap().method, Some("once"));
    }
}
