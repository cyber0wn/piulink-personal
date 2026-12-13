use crate::commands::{Action, Device, Reply, StreamSettings};
use std::{
    fs,
    net::{IpAddr, Ipv6Addr},
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU16, Ordering},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) mod cli;
mod network;
mod repository;
pub(crate) mod routes;
pub(crate) mod unlock_store;

pub(crate) use network::{is_local_approval_route, magic_packet, DirectInviteError, Invite};
use repository::Repository;

pub(crate) const DEFAULT_PORT: u16 = 48_989;
pub(crate) const MIN_CUSTOM_PORT: u16 = 1024;
pub(crate) const MAX_CUSTOM_PORT: u16 = 65_514;
const CANCELLED: &str = "操作已取消。";
pub(crate) const DUPLICATE_ADDRESS: &str = "这个地址已在设备列表中。";

// 0 = unset/unloaded (check disk once), u16::MAX = explicitly disabled (use DEFAULT_PORT)
static CUSTOM_PORT_CACHE: AtomicU16 = AtomicU16::new(0);

fn custom_port_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("PiuLink").join("Client").join("custom-port.txt"))
}

fn default_stream_settings_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|base| {
            base.join("PiuLink")
                .join("Client")
                .join("default-stream-settings.json")
        })
}

pub(crate) fn load_default_stream_settings() -> StreamSettings {
    default_stream_settings_file()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<StreamSettings>(&text).ok())
        .filter(|settings| validate_settings(settings).is_ok())
        .unwrap_or_default()
}

pub(crate) fn save_default_stream_settings(settings: &StreamSettings) -> Result<(), String> {
    validate_settings(settings)?;
    let Some(path) = default_stream_settings_file() else {
        return Err("无法定位本地配置目录。".into());
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    let body = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("无法序列化默认串流设置：{e}"))?;
    fs::write(&path, body).map_err(|e| format!("无法保存默认串流设置：{e}"))
}

fn parse_valid_custom_port(text: &str) -> Option<u16> {
    let port = text.trim().parse::<u16>().ok()?;
    (MIN_CUSTOM_PORT..=MAX_CUSTOM_PORT).contains(&port).then_some(port)
}

pub(crate) fn custom_port() -> Option<u16> {
    let cached = CUSTOM_PORT_CACHE.load(Ordering::Acquire);
    if cached == u16::MAX {
        return None;
    }
    if (MIN_CUSTOM_PORT..=MAX_CUSTOM_PORT).contains(&cached) {
        return Some(cached);
    }
    let loaded = custom_port_file()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| parse_valid_custom_port(&text));
    CUSTOM_PORT_CACHE.store(loaded.unwrap_or(u16::MAX), Ordering::Release);
    loaded
}

pub(crate) fn configured_default_port() -> u16 {
    custom_port().unwrap_or(DEFAULT_PORT)
}

pub(crate) fn set_custom_port(port: Option<u16>) -> Result<(), String> {
    if let Some(p) = port {
        if !(MIN_CUSTOM_PORT..=MAX_CUSTOM_PORT).contains(&p) {
            return Err(format!("自定义端口须在 {MIN_CUSTOM_PORT} 到 {MAX_CUSTOM_PORT} 之间。"));
        }
    }
    let path = custom_port_file().ok_or_else(|| "无法定位本地配置目录。".to_owned())?;
    if let Some(p) = port {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|_| "无法创建配置目录。".to_owned())?;
        }
        fs::write(&path, format!("{p}\n")).map_err(|_| "无法保存自定义端口。".to_owned())?;
        CUSTOM_PORT_CACHE.store(p, Ordering::Release);
    } else {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        CUSTOM_PORT_CACHE.store(u16::MAX, Ordering::Release);
    }
    Ok(())
}

pub(crate) struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub(crate) fn parse(input: &str) -> Result<Self, String> {
        Self::parse_with_default(input, configured_default_port())
    }

    pub(crate) fn parse_persisted(input: &str) -> Result<Self, String> {
        Self::parse_with_default(input, DEFAULT_PORT)
    }

    pub(crate) fn parse_with_default(input: &str, default_port: u16) -> Result<Self, String> {
        let input = input.trim();
        let invalid = || "请输入有效的 IP 地址、主机名或 PiuLink 邀请链接。".to_owned();
        let parse_port = |value: &str| {
            value
                .parse::<u16>()
                .ok()
                .filter(|&port| port != 0)
                .ok_or_else(|| "请输入 1–65535 之间的端口。".to_owned())
        };
        let (host, port) = if let Some(input) = input.strip_prefix('[') {
            let (host, suffix) = input.split_once(']').ok_or_else(invalid)?;
            if !is_ipv6(host) {
                return Err(invalid());
            }
            let port = if suffix.is_empty() {
                default_port
            } else {
                parse_port(suffix.strip_prefix(':').ok_or_else(invalid)?)?
            };
            (host, port)
        } else if is_ipv6(input) {
            (input, default_port)
        } else if let Some((host, port)) = input.split_once(':') {
            (host, parse_port(port)?)
        } else {
            (input, default_port)
        };
        if !is_ipv6(host) && host.parse::<IpAddr>().is_err() && !is_hostname(host) {
            return Err(invalid());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
        })
    }

    pub(crate) fn moonlight_target(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == DEFAULT_PORT && custom_port().is_none() {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

fn is_ipv6(value: &str) -> bool {
    match value.split_once('%') {
        Some((address, scope)) => {
            address.parse::<Ipv6Addr>().is_ok() && scope.parse::<u32>().is_ok()
        }
        None => value.parse::<Ipv6Addr>().is_ok(),
    }
}

fn is_hostname(host: &str) -> bool {
    host.len() <= 253
        && host.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && label
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
        })
        && !host.ends_with("..")
}

pub(crate) struct TargetMetadata {
    pub raw_address: String,
    pub invite_link: Option<Zeroizing<String>>,
    expected_host: Option<Uuid>,
}

#[derive(Debug)]
pub(crate) enum SaveError {
    InviteRouteUnavailable,
    Other(String),
}

impl SaveError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::InviteRouteUnavailable => {
                "主机已登记，当前网络无法直连。请尝试同一局域网或已可达的组网地址。".into()
            }
            Self::Other(message) => message,
        }
    }
}

impl From<String> for SaveError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for SaveError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

pub(crate) fn target_metadata(target: &str) -> Result<TargetMetadata, String> {
    if target.trim().contains("://") {
        // Validate before the caller handles the invitation or selects a transport.
        network::Invite::parse(target)?;
        return Ok(TargetMetadata {
            raw_address: String::new(),
            invite_link: Some(Zeroizing::new(target.trim().to_owned())),
            expected_host: None,
        });
    }
    let repository = Repository::local()?;
    let profiles = repository.load()?;
    if let Some(profile) = repository::find(&profiles, target)? {
        return profile.target_metadata();
    }
    Ok(TargetMetadata {
        raw_address: target.to_owned(),
        invite_link: None,
        expected_host: None,
    })
}

pub(crate) fn resolve_metadata(
    metadata: TargetMetadata,
    cancelled: &AtomicBool,
) -> Result<(String, Option<crate::invite::Route>), String> {
    let (address, route) = match metadata.invite_link {
        Some(link) => {
            if let Some(expected) = metadata.expected_host {
                if Invite::parse(&link)?.host_id != expected {
                    return Err(routes::WRONG_HOST.into());
                }
            }
            let route = crate::invite::resolve(&link, &metadata.raw_address, cancelled)?;
            (route.address().to_owned(), Some(route))
        }
        None => (
            Endpoint::parse_persisted(&metadata.raw_address)?.moonlight_target(),
            None,
        ),
    };
    if let Some(expected) = metadata.expected_host {
        routes::verify_paired_host(&address, Some(expected), cancelled)?;
    }
    Ok((address, route))
}

pub(crate) fn record_activity(
    profile_id: Uuid,
    route_id: Option<Uuid>,
    host_id: Uuid,
    app: crate::commands::Application,
    cancel: &AtomicBool,
) -> Result<Device, String> {
    Repository::local()?.mutate(cancel, |profiles| {
        let stamp = repository::now()?;
        let profile = profiles
            .iter_mut()
            .find(|profile| profile.id() == Some(profile_id))
            .ok_or(repository::MISSING)?;
        if profile
            .target_metadata()?
            .expected_host
            .is_some_and(|expected| host_id != expected)
        {
            return Err(routes::WRONG_HOST.into());
        }
        if let Some(route_id) = route_id {
            routes::record_used(profile, route_id, host_id, &stamp)?;
        }
        profile.record_activity(app, &stamp);
        profile.device()
    })
}

pub(crate) fn handle(action: Action, cancelled: &AtomicBool) -> Result<Reply, String> {
    let result = handle_device_action(action, cancelled);
    match result {
        Err(ref error) if error == CANCELLED => Ok(Reply::Cancelled),
        result => result,
    }
}

fn handle_device_action(action: Action, cancelled: &AtomicBool) -> Result<Reply, String> {
    check_cancelled(cancelled)?;
    match action {
        Action::Discover => network::discover(cancelled).map(Reply::Discovered),
        Action::LoadDevices => {
            let devices = Repository::local()?
                .load()?
                .iter()
                .map(repository::Profile::device)
                .collect::<Result<Vec<_>, _>>()?;
            check_cancelled(cancelled)?;
            Ok(Reply::Devices(devices))
        }
        Action::Save(name, input) => {
            let input = Zeroizing::new(input);
            save(&name, &input, cancelled).map_err(SaveError::message)
        }
        Action::Configure(id, settings, display) => {
            validate_settings(&settings)?;
            if display
                .as_deref()
                .is_some_and(|v| v.trim().is_empty() || v.starts_with('-'))
            {
                return Err("请选择有效的远程显示器。".into());
            }
            let id = id
                .parse::<Uuid>()
                .map_err(|_| repository::MISSING.to_owned())?;
            Repository::local()?.mutate(cancelled, |profiles| {
                let profile = profiles
                    .iter_mut()
                    .find(|profile| profile.id() == Some(id))
                    .ok_or(repository::MISSING)?;
                profile.configure(&settings);
                profile.set_display(display);
                profile.device().map(Reply::Configured)
            })
        }
        Action::SetAppFavorite {
            profile,
            host_id,
            app_id,
            favorite,
        } => Repository::local()?
            .set_app_favorite(profile, &host_id, app_id, favorite, cancelled)
            .map(|device| Reply::AppFavoriteSaved { device, favorite }),
        Action::Remove(id) => {
            let id = id
                .parse::<Uuid>()
                .map_err(|_| repository::MISSING.to_owned())?;
            let mut removed_host: Option<(Option<Uuid>, Option<String>)> = None;
            let mut still_referenced = false;
            let reply = Repository::local()?.mutate(cancelled, |profiles| {
                let index = profiles
                    .iter()
                    .position(|profile| profile.id() == Some(id))
                    .ok_or(repository::MISSING)?;
                let removed = profiles.remove(index);
                let meta = removed.target_metadata().ok();
                let host_id = meta.as_ref().and_then(|m| m.expected_host);
                let address = meta.map(|m| m.raw_address);
                still_referenced = host_id.is_some_and(|expected| {
                    profiles.iter().any(|other| {
                        other
                            .target_metadata()
                            .ok()
                            .and_then(|m| m.expected_host)
                            == Some(expected)
                    })
                });
                removed_host = Some((host_id, address));
                Ok(Reply::Removed)
            })?;
            if !still_referenced {
                if let Some((host_id, address)) = removed_host {
                    let _ = crate::stream::access::forget_host(host_id, address.as_deref());
                }
            }
            let _ = unlock_store::remove(id);
            Ok(reply)
        }
        Action::Wake(target) => {
            let profiles = Repository::local()?.load()?;
            let profile = repository::find(&profiles, &target)?.ok_or(repository::MISSING)?;
            let mac = profile
                .string("macAddress")
                .ok_or("设备没有可用于唤醒的 MAC 地址。请在设备在线时重新连接一次。")?;
            // Use the saved address even when the Host is offline and its invite cannot resolve.
            let endpoint = Endpoint::parse(&profile.device()?.address)?;
            network::wake(&endpoint, mac, cancelled)?;
            Ok(Reply::Woken)
        }
        _ => Err("此操作不属于设备管理。".into()),
    }
}

pub(crate) fn has_mac(target: &str) -> bool {
    let Ok(repo) = Repository::local() else {
        return false;
    };
    let Ok(profiles) = repo.load() else {
        return false;
    };
    repository::find(&profiles, target)
        .ok()
        .flatten()
        .and_then(|p| p.string("macAddress"))
        .is_some()
}

pub(crate) fn remember_mac(target: &str, mac: &str, cancelled: &AtomicBool) {
    let Ok(repo) = Repository::local() else {
        return;
    };
    let _ = repo.mutate(cancelled, |profiles| {
        if let Some(id) = repository::find(profiles, target)?.and_then(|profile| profile.id()) {
            if let Some(profile) = profiles.iter_mut().find(|profile| profile.id() == Some(id)) {
                if profile.string("macAddress").is_none() {
                    profile.set_mac(mac);
                }
            }
        }
        Ok(())
    });
}

pub(crate) fn save(name: &str, input: &str, cancelled: &AtomicBool) -> Result<Reply, SaveError> {
    let result = save_device(name, input, cancelled);
    match result {
        Err(SaveError::Other(ref error)) if error == CANCELLED => Ok(Reply::Cancelled),
        result => result,
    }
}

/// 规范化自建信令服务地址，允许直接填写 IP:端口（默认补 http:// 与 /piulink/）
/// 参数：raw - 用户输入的原始服务地址
/// 返回：规范化后的服务基础 URL
fn normalize_personal_service_base(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return piulink_tunnel::ice::DEFAULT_SERVICE.to_owned();
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let without_slash = with_scheme.trim_end_matches('/');
    if without_slash.ends_with("/piulink") {
        format!("{without_slash}/")
    } else {
        format!("{without_slash}/piulink/")
    }
}

fn save_device(name: &str, input: &str, cancelled: &AtomicBool) -> Result<Reply, SaveError> {
    check_cancelled(cancelled)?;
    let name = validate_name(name)?;
    // 1. 优先识别 RustDesk 风格的 9 位设备 ID + 密码格式，向自建服务端鉴权换取房间信息
    let resolved_owned: Option<String> =
        if let Some((device_id, password, svc)) = crate::invite::parse_device_id_input(input) {
            let env_base = std::env::var("PIULINK_SERVICE_BASE").ok();
            let raw_base = svc
                .as_deref()
                .or(env_base.as_deref())
                .unwrap_or(piulink_tunnel::ice::DEFAULT_SERVICE);
            let base = normalize_personal_service_base(raw_base);
            let resolved = piulink_tunnel::device_id::resolve_device(&base, &device_id, &password)
                .map_err(SaveError::Other)?;
            Some(format!("{base}join#{}.{}", resolved.room, resolved.host_id))
        } else {
            None
        };
    let effective = resolved_owned.as_deref().unwrap_or(input.trim());
    let link = effective.contains("://").then_some(effective);
    let endpoint = if let Some(link) = link {
        network::Invite::parse(link)?.resolve(cancelled)?
    } else {
        Endpoint::parse(effective)?
    };
    store_device(name, &endpoint, link, cancelled).map_err(Into::into)
}

pub(crate) fn save_invite_route(
    name: &str,
    link: &str,
    route: &crate::invite::Route,
    cancelled: &AtomicBool,
) -> Result<Reply, String> {
    let result: Result<Reply, String> = (|| {
        check_cancelled(cancelled)?;
        let invite = Invite::parse(link)?;
        if invite.host_id != route.host_id() {
            return Err("该连接与邀请中的主机不符。".into());
        }
        let endpoint = Endpoint::parse_persisted(route.address())?;
        store_device(
            validate_name(name)?,
            &endpoint,
            Some(link.trim()),
            cancelled,
        )
    })();
    match result {
        Err(ref error) if error == CANCELLED => Ok(Reply::Cancelled),
        result => result,
    }
}

fn store_device(
    name: &str,
    endpoint: &Endpoint,
    link: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<Reply, String> {
    let address = endpoint.moonlight_target();
    let mac = network::read_mac(endpoint, cancelled);
    let host_id = if let Some(link) = link {
        Some(Invite::parse(link)?.host_id)
    } else {
        crate::native_session::identity::remembered_paired_host(endpoint)
            .ok()
            .flatten()
            .or_else(|| network::read_host_id(endpoint, cancelled))
    };
    Repository::local()?.mutate(cancelled, |profiles| {
        save_or_merge_profile(profiles, name, &address, link, mac.as_deref(), host_id)
    })
}

fn save_or_merge_profile(
    profiles: &mut Vec<repository::Profile>,
    name: &str,
    address: &str,
    link: Option<&str>,
    mac: Option<&str>,
    host_id: Option<Uuid>,
) -> Result<Reply, String> {
    ensure_address_available(profiles, address, None)?;
    if let Some(hid) = host_id {
        if let Some(existing) = profiles
            .iter_mut()
            .find(|profile| routes::profile_host_id(profile) == Some(hid))
        {
            routes::merge_route(existing, address, link, hid)?;
            return existing.device().map(Reply::Saved);
        }
    }
    let mut profile = repository::Profile::new(name, address, link, mac)?;
    if let Some(hid) = host_id {
        routes::merge_route(&mut profile, address, link, hid)?;
    }
    let device = profile.device()?;
    profiles.push(profile);
    Ok(Reply::Saved(device))
}

pub(crate) fn edit(
    id: &str,
    name: &str,
    address: &str,
    cancelled: &AtomicBool,
) -> Result<Reply, String> {
    let edit = || {
        check_cancelled(cancelled)?;
        let id = id
            .parse::<Uuid>()
            .map_err(|_| repository::MISSING.to_owned())?;
        let name = validate_name(name)?;
        let endpoint = Endpoint::parse(address)?;
        let address = endpoint.moonlight_target();
        Repository::local()?.mutate(cancelled, |profiles| {
            edit_profile(profiles, id, name, &endpoint, &address).map(Reply::Saved)
        })
    };
    match edit() {
        Err(ref error) if error == CANCELLED => Ok(Reply::Cancelled),
        result => result,
    }
}

fn edit_profile(
    profiles: &mut [repository::Profile],
    id: Uuid,
    name: &str,
    endpoint: &Endpoint,
    address: &str,
) -> Result<Device, String> {
    let index = profiles
        .iter()
        .position(|profile| profile.id() == Some(id))
        .ok_or(repository::MISSING)?;
    let previous = profiles[index].device()?;
    let previous_address = Endpoint::parse_persisted(&previous.address)?;
    let address_changed = !previous_address
        .moonlight_target()
        .eq_ignore_ascii_case(address);
    if address_changed {
        if profiles[index]
            .string("inviteLink")
            .is_some_and(|value| !value.trim().is_empty())
        {
            return Err("邀请设备的地址由 PiuLink 更新。可在此修改设备名称。".into());
        }
        ensure_address_available(profiles, address, Some(id))?;
        routes::record_address_edit(&mut profiles[index], address)?;
    }
    profiles[index].edit(
        name,
        address,
        !previous_address.host.eq_ignore_ascii_case(&endpoint.host),
    );
    profiles[index].device()
}

pub(crate) fn set_unlock_credential(
    id: &str,
    credential: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<Reply, String> {
    check_cancelled(cancelled)?;
    let uuid = id
        .parse::<Uuid>()
        .map_err(|_| repository::MISSING.to_owned())?;
    let profiles = Repository::local()?.load()?;
    let profile = profiles
        .iter()
        .find(|profile| profile.id() == Some(uuid))
        .ok_or(repository::MISSING)?;
    match credential {
        Some(value) => {
            let host = profile.target_metadata()?.expected_host.ok_or("请先成功串流一次，再保存这台电脑的解锁密码。")?;
            let pin = crate::native_session::identity::paired_host_fingerprint(&host.to_string())?;
            unlock_store::save(uuid, host, pin, value)?;
        }
        None => unlock_store::remove(uuid)?,
    }
    profile.device().map(Reply::Saved)
}

fn ensure_address_available(
    profiles: &[repository::Profile],
    address: &str,
    except: Option<Uuid>,
) -> Result<(), String> {
    if profiles.iter().any(|profile| {
        profile.id() != except
            && profile.string("address").is_some_and(|value| {
                Endpoint::parse_persisted(value)
                    .is_ok_and(|endpoint| endpoint.moonlight_target().eq_ignore_ascii_case(address))
            })
    }) {
        Err(DUPLICATE_ADDRESS.into())
    } else {
        Ok(())
    }
}

pub(crate) fn validate_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.encode_utf16().count() > 128 {
        Err("设备名称须为 1–128 个字符。".into())
    } else {
        Ok(name)
    }
}

pub(crate) fn validate_settings(settings: &StreamSettings) -> Result<(), String> {
    let valid_dimension = |value: &str| {
        matches!(value.parse::<u32>(), Ok(100..=99_999))
            && value.bytes().all(|b| b.is_ascii_digit())
            && !value.starts_with('0')
    };
    if !settings
        .resolution
        .split_once('x')
        .is_some_and(|(width, height)| valid_dimension(width) && valid_dimension(height))
    {
        return Err("分辨率请使用 WIDTHxHEIGHT 格式，例如 1920x1080。".into());
    }
    if !(10..=480).contains(&settings.frames_per_second)
        || !(500..=500_000).contains(&settings.bitrate_kbps)
    {
        return Err("帧率须为 10–480，码率须为 500–500000 Kbps。".into());
    }
    if !matches!(
        settings.auto_bitrate_preference.as_str(),
        "balanced" | "stable" | "quality"
    ) || !matches!(
        settings.video_codec.as_str(),
        "auto" | "H.264" | "HEVC" | "AV1"
    ) || !matches!(
        settings.display_mode.as_str(),
        "fullscreen" | "windowed" | "borderless"
    ) || !matches!(
        settings.audio_configuration.as_str(),
        "stereo" | "5.1-surround" | "7.1-surround"
    ) {
        return Err("请检查串流编码、显示、声音和自动码率设置。".into());
    }
    Ok(())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_endpoint_format_with_default_and_custom_ports() {
        for (input, canonical) in [
            (" PC.local:48989 ", "PC.local"),
            ("192.168.1.42:48001", "192.168.1.42:48001"),
            ("2001:db8::7", "[2001:db8::7]"),
            ("[fd00::1234]:48003", "[fd00::1234]:48003"),
            ("[fe80::5%4]", "[fe80::5%4]"),
        ] {
            assert_eq!(
                Endpoint::parse_with_default(input, DEFAULT_PORT)
                    .unwrap()
                    .moonlight_target(),
                canonical
            );
        }
        assert_eq!(
            Endpoint::parse_with_default("192.168.1.42", 49100)
                .unwrap()
                .moonlight_target(),
            "192.168.1.42:49100"
        );
        assert_eq!(
            Endpoint::parse_with_default("192.168.1.42:47989", 49100)
                .unwrap()
                .moonlight_target(),
            "192.168.1.42:47989"
        );
        for input in [
            "https://desk.local",
            "desk.local:0",
            "[desk.local]",
            "-command",
            "PC /path",
        ] {
            assert!(Endpoint::parse_with_default(input, DEFAULT_PORT).is_err(), "{input}");
        }
    }

    #[test]
    fn active_job_returns_cancellation_before_opening_the_store() {
        let cancelled = AtomicBool::new(true);
        assert!(matches!(
            handle(Action::LoadDevices, &cancelled),
            Ok(Reply::Cancelled)
        ));
    }

    #[test]
    fn profile_edit_can_rename_an_invite_and_update_only_direct_addresses() {
        let invited =
            repository::Profile::new("Invited", "192.168.10.2", Some("fixture-invite"), None)
                .unwrap();
        let invited_id = invited.id().unwrap();
        let direct =
            repository::Profile::new("Desk", "192.168.10.3", None, Some("00:11:22:33:44:55"))
                .unwrap();
        let direct_id = direct.id().unwrap();
        let mut profiles = vec![invited, direct];
        let edit = |profiles: &mut [_], id, name, address| {
            let endpoint = Endpoint::parse(address).unwrap();
            edit_profile(profiles, id, name, &endpoint, &endpoint.moonlight_target())
        };
        assert_eq!(
            edit(&mut profiles, invited_id, "Renamed invite", "192.168.10.2")
                .unwrap()
                .name,
            "Renamed invite"
        );
        assert!(edit(&mut profiles, invited_id, "Invalid", "192.168.10.6").is_err());
        assert_eq!(profiles[0].string("inviteLink"), Some("fixture-invite"));
        assert!(edit(&mut profiles, direct_id, "Duplicate", "192.168.10.2:48989").is_err());
        assert_eq!(
            edit(&mut profiles, direct_id, "New port", "192.168.10.3:48000")
                .unwrap()
                .address,
            "192.168.10.3:48000"
        );
        assert_eq!(profiles[1].string("macAddress"), Some("00:11:22:33:44:55"));
        assert_eq!(
            edit(&mut profiles, direct_id, "New address", "192.168.10.6")
                .unwrap()
                .address,
            "192.168.10.6"
        );
        assert_eq!(profiles[1].string("macAddress"), None);
        assert_eq!(profiles[1].id(), Some(direct_id));
    }

    #[test]
    fn custom_default_port_preserves_persisted_and_explicit_48989_targets() {
        // This setting is process-wide. Other harness threads must keep their own default.
        const CHILD: &str = "PIULINK_TEST_CUSTOM_PORT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let test = std::thread::current();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test.name().unwrap()])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
            return;
        }
        CUSTOM_PORT_CACHE.store(50000, Ordering::Release);

        assert_eq!(configured_default_port(), 50000);
        // Bare user input adopts configured custom port.
        let manual = Endpoint::parse("192.168.1.42").unwrap();
        assert_eq!(manual.port, 50000);
        assert_eq!(manual.moonlight_target(), "192.168.1.42:50000");

        // Persisted bare host keeps DEFAULT_PORT (48989) and retains explicit :48989.
        let saved = Endpoint::parse_persisted("192.168.1.42").unwrap();
        assert_eq!(saved.port, DEFAULT_PORT);
        assert_eq!(saved.moonlight_target(), "192.168.1.42:48989");

        // Explicit :48989 survives round-trip when custom port is active.
        let explicit = Endpoint::parse("192.168.1.42:48989").unwrap();
        assert_eq!(explicit.port, DEFAULT_PORT);
        assert_eq!(explicit.moonlight_target(), "192.168.1.42:48989");
        assert_eq!(
            Endpoint::parse_persisted(&explicit.moonlight_target()).unwrap().port,
            DEFAULT_PORT
        );
    }

    #[test]
    fn save_or_merge_deduplicates_same_host_across_lan_tailscale_and_invite() {
        let host_id = Uuid::new_v4();
        let link = format!("https://router.test/piulink/join#{}.{host_id}.", "a".repeat(64));
        let mut profiles = Vec::new();

        let first = save_or_merge_profile(
            &mut profiles,
            "Workstation",
            "192.168.1.10:48989",
            None,
            None,
            Some(host_id),
        )
        .unwrap();
        assert_eq!(profiles.len(), 1);
        let Reply::Saved(first_dev) = first else {
            panic!("expected Saved");
        };

        // Saving the same host via Tailscale IP merges into the existing profile.
        let second = save_or_merge_profile(
            &mut profiles,
            "Workstation TS",
            "100.80.1.20:48989",
            None,
            None,
            Some(host_id),
        )
        .unwrap();
        assert_eq!(profiles.len(), 1);
        let Reply::Saved(second_dev) = second else {
            panic!("expected Saved");
        };
        assert_eq!(second_dev.id, first_dev.id);

        // Saving the same host via Invite link also merges into the existing profile.
        let third = save_or_merge_profile(
            &mut profiles,
            "Workstation Invite",
            "100.80.1.21:48989",
            Some(&link),
            None,
            Some(host_id),
        )
        .unwrap();
        assert_eq!(profiles.len(), 1);
        let Reply::Saved(third_dev) = third else {
            panic!("expected Saved");
        };
        assert_eq!(third_dev.id, first_dev.id);

        let history = routes::History::load(&profiles[0]).unwrap();
        assert_eq!(history.route_count(), 3);
    }
}
