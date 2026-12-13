use crate::{
    commands::{Application, StreamSettings},
    native_session::{HttpResponse, PairedHost},
};
use rand::{rngs::OsRng, RngCore};
use roxmltree::{Document, Node};
use serde::Serialize;
use std::{
    net::{IpAddr, SocketAddr},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

use super::{
    cancelled,
    display::{check_status, Lease, Mode},
    wait, PromptBridge,
};

#[path = "../../../../../engines/rust/integration/portable/client_auto_bitrate.rs"]
mod bitrate_policy;

const APPLICATION_CHANGED: &str = "远端应用在重新连接前发生变化。请从应用列表重新选择。";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NegotiatedLaunch<'a> {
    #[serde(skip)]
    pub(super) application: Application,
    pub endpoint: &'a str,
    pub peer_address: String,
    pub rtsp_url: String,
    pub ri_key: [u8; 16],
    pub ri_key_id: i32,
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub codec: &'a str,
    pub bitrate_kbps: u32,
    pub bitrate_ceiling_kbps: u32,
    pub audio_channels: u8,
    pub display_mode: &'a str,
    pub desktop_mouse_mode: bool,
    pub hdr: bool,
    pub enable_vsync: bool,
    pub auto_bitrate: bool,
    pub auto_bitrate_preference: &'a str,
    #[serde(flatten)]
    pub extras: &'a crate::profile_settings::StreamExtras,
    pub app_version: Option<String>,
    pub gfe_version: Option<String>,
    pub server_codec_modes: Option<u32>,
    pub lease_id: &'a str,
    pub display_id: &'a str,
    pub exclusive_display: bool,
}

impl Drop for NegotiatedLaunch<'_> {
    fn drop(&mut self) {
        self.ri_key.zeroize();
        self.ri_key_id.zeroize();
        self.rtsp_url.zeroize();
    }
}

pub(super) fn negotiate<'a>(
    lease: &'a Lease<'_>,
    endpoint: &'a str,
    app: &str,
    settings: &'a StreamSettings,
    mode: Mode,
    label: &str,
    bridge: &PromptBridge<'_>,
    cancel: &AtomicBool,
    expected_app: Option<u32>,
    selected_app: Option<u32>,
) -> Result<NegotiatedLaunch<'a>, String> {
    let host = lease.host;
    let application = published_application(host, app, selected_app.or(expected_app), cancel)?;
    let app_id = application.id.ok_or("Host 未返回所选应用的 ID。")?;
    if expected_app.is_some_and(|expected| expected != app_id) {
        return Err(APPLICATION_CHANGED.into());
    }
    let mut status = server_info(host, cancel)?;
    if status.current != 0 && status.current != app_id {
        if expected_app.is_some() {
            return Err(APPLICATION_CHANGED.into());
        }
        let answer = bridge.ask("streamReplace", label, "", "", None, None, cancel, None)?;
        if answer.decision != "approve" {
            return Err("已取消启动。远端应用仍保留。".into());
        }
        // The Host may go idle on its own while the confirmation is on screen.
        let before = status.current;
        status = server_info(host, cancel)?;
        if status.current != 0 && status.current != app_id {
            if status.current != before {
                return Err("远端应用在等待确认期间发生变化。请重新连接。".into());
            }
            end_other_app(host, cancel)?;
            status = server_info(host, cancel)?;
            if status.current != 0 && status.current != app_id {
                return Err("远端应用状态发生变化。请重新连接。".into());
            }
        }
    }
    cancelled(cancel)?;
    let mut key = Zeroizing::new([0u8; 16]);
    let mut key_id = Zeroizing::new([0u8; 4]);
    OsRng.fill_bytes(key.as_mut());
    OsRng.fill_bytes(key_id.as_mut());
    let key_id = Zeroizing::new(i32::from_be_bytes(*key_id));
    let (channels, mask) = audio(&settings.audio_configuration)?;
    let resume = status.current == app_id;
    let verb = if resume { "resume" } else { "launch" };
    let result = if resume { "resume" } else { "gamesession" };
    let hdr = if settings.enable_hdr {
        "&hdrMode=1&clientHdrCapVersion=0&clientHdrCapSupportedFlagsInUint32=0&clientHdrCapMetaDataId=NV_STATIC_METADATA_TYPE_1&clientHdrCapDisplayData=0x0x0x0x0x0x0x0x0x0x0"
    } else {
        ""
    };
    let audio_mode = u8::from(settings.play_audio_on_host);
    let surround = (mask << 16) | u32::from(channels);
    let key_hex = Zeroizing::new(
        key.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
    );
    let display_query = if !lease.id.is_empty() {
        format!("&piulinkPrepared={}", lease.id)
    } else if lease.exclusive {
        if !status.foundation_physical_modes || status.vdd_version == 0 {
            return Err("Sunshine 主机当前无法使用虚拟隐私屏。".into());
        }
        "&physicalScreenMode=off".into()
    } else {
        String::new()
    };
    let requested_gamepad = settings.extras.host_gamepad.as_str();
    let gamepad_query = if status.gamepad_modes.contains(&requested_gamepad) {
        format!("&gamepad={requested_gamepad}")
    } else {
        String::new()
    };
    let request = Zeroizing::new(format!(
        "{verb}?appid={app_id}&mode={}x{}x{}&additionalStates=1&sops=1&rikey={}&rikeyid={}{}&localAudioPlayMode={audio_mode}&continuousAudio=1&surroundAudioInfo={surround}&remoteControllersBitmap=1&gcmap=1&gcpersist=1{gamepad_query}{display_query}&corever=1",
        mode.width, mode.height, mode.fps, *key_hex, *key_id, hdr,
    ));
    let response = host.game_request_cancellable(
        &request,
        Instant::now() + Duration::from_secs(20),
        Some(cancel),
    )?;
    let xml = successful_xml(&response)?;
    let root = xml.root_element();
    if node(root, result) != Some("1") {
        return Err("Host 未确认启动所选应用。".into());
    }
    let peer = host.peer_addr();
    let rtsp_url = session_url(
        node(root, "sessionUrl0"),
        status.app_version.as_deref(),
        peer,
    )
    .ok_or("Host 没有返回有效的 RTSP 会话地址。")?;
    Ok(NegotiatedLaunch {
        application,
        endpoint,
        peer_address: match peer {
            std::net::SocketAddr::V6(addr) if addr.scope_id() != 0 => addr.to_string(),
            address => address.ip().to_string(),
        },
        rtsp_url,
        ri_key: *key,
        ri_key_id: *key_id,
        width: mode.width,
        height: mode.height,
        fps: mode.fps,
        codec: &settings.video_codec,
        bitrate_kbps: startup_bitrate(settings, mode, peer.ip()),
        bitrate_ceiling_kbps: settings.bitrate_kbps.min(150_000),
        audio_channels: channels,
        display_mode: &settings.display_mode,
        desktop_mouse_mode: settings.desktop_mouse_mode,
        hdr: settings.enable_hdr,
        enable_vsync: settings.enable_vsync,
        auto_bitrate: settings.auto_bitrate,
        auto_bitrate_preference: &settings.auto_bitrate_preference,
        extras: &settings.extras,
        app_version: status.app_version,
        gfe_version: status.gfe_version,
        server_codec_modes: status.codec_modes,
        lease_id: &lease.id,
        display_id: &lease.display_id,
        exclusive_display: lease.exclusive,
    })
}

pub(super) fn release_retained_app(
    host: &PairedHost,
    expected_app: u32,
    label: &str,
    bridge: &PromptBridge<'_>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let confirm_app = || -> Result<bool, String> {
        match server_info(host, cancel)?.current {
            0 => Ok(false),
            id if id == expected_app => Ok(true),
            _ => Err(APPLICATION_CHANGED.into()),
        }
    };
    if !confirm_app()? {
        return Ok(());
    }
    let answer = bridge.ask("streamReconfigure", label, "", "", None, None, cancel, None)?;
    if answer.decision != "approve" {
        return Err("已保留原应用。选择之前的屏幕后可以恢复串流。".into());
    }
    if confirm_app()? {
        end_other_app(host, cancel)?;
    }
    Ok(())
}

fn startup_bitrate(settings: &StreamSettings, mode: Mode, peer: IpAddr) -> u32 {
    if !settings.auto_bitrate {
        return settings.bitrate_kbps;
    }
    let route = match peer.to_canonical() {
        IpAddr::V4(address) => match address.octets() {
            [100, 64..=127, ..] => 2,
            _ if address.is_private() => 1,
            _ => 0,
        },
        IpAddr::V6(address) if address.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0] => 2,
        IpAddr::V6(address) if address.is_unicast_link_local() => 1,
        _ => 0,
    };
    let preference = match settings.auto_bitrate_preference.as_str() {
        "stable" => 1,
        "quality" => 2,
        _ => 0,
    };
    match bitrate_policy::pl_client_auto_bitrate_startup(
        mode.width,
        mode.height,
        u32::from(mode.fps),
        route,
        preference,
        settings.bitrate_kbps,
    ) {
        0 => settings.bitrate_kbps,
        budget => budget,
    }
}

struct ServerInfo {
    current: u32,
    foundation_physical_modes: bool,
    gamepad_modes: Vec<&'static str>,
    vdd_version: u32,
    app_version: Option<String>,
    gfe_version: Option<String>,
    codec_modes: Option<u32>,
}

fn server_info(host: &PairedHost, cancel: &AtomicBool) -> Result<ServerInfo, String> {
    server_info_until(host, Instant::now() + Duration::from_secs(8), cancel)
}

pub(crate) fn gamepad_modes(host: &PairedHost, cancel: &AtomicBool) -> Result<Vec<&'static str>, String> {
    Ok(server_info(host, cancel)?.gamepad_modes)
}

pub(super) fn foundation_display_support(host: &PairedHost, cancel: &AtomicBool) -> Result<Option<bool>, String> {
    let status = server_info(host, cancel)?;
    Ok(status.foundation_physical_modes.then_some(status.vdd_version > 0))
}

fn server_info_until(
    host: &PairedHost,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<ServerInfo, String> {
    let response = host.game_request_cancellable("serverinfo", deadline, Some(cancel))?;
    let xml = successful_xml(&response)?;
    let root = xml.root_element();
    if node(root, "PairStatus") != Some("1")
        || !node(root, "uniqueid").is_some_and(|id| id.eq_ignore_ascii_case(host.host_id()))
    {
        return Err("Host 没有确认当前配对身份。".into());
    }
    let state = node(root, "state").ok_or("主机未提供远端应用状态。")?;
    let reported = node(root, "currentgame")
        .and_then(|value| value.parse().ok())
        .ok_or("主机未提供有效的应用 ID。")?;
    let current = if state.ends_with("_SERVER_BUSY") {
        reported
    } else if state.ends_with("_SERVER_FREE") {
        0
    } else {
        return Err("主机返回了无法识别的远端应用状态。".into());
    };
    Ok(ServerInfo {
        current,
        gamepad_modes: ["auto", "x360", "ds4", "ds5"].into_iter().filter(|mode| {
            node(root, "PiuLinkGamepadModes").is_some_and(|list| list.split(',').any(|item| item.trim() == *mode))
        }).collect(),
        foundation_physical_modes: node(root, "FoundationPhysicalScreenModes") == Some("1"),
        vdd_version: node(root, "VddCapabilityVersion").and_then(|value| value.parse().ok()).unwrap_or(0),
        app_version: node(root, "appversion").map(str::to_owned),
        gfe_version: node(root, "GfeVersion").map(str::to_owned),
        codec_modes: node(root, "ServerCodecModeSupport").and_then(|modes| modes.parse().ok()),
    })
}

fn published_application(
    host: &PairedHost,
    requested: &str,
    selected: Option<u32>,
    cancel: &AtomicBool,
) -> Result<Application, String> {
    let response = host.game_request_cancellable(
        "applist",
        Instant::now() + Duration::from_secs(8),
        Some(cancel),
    )?;
    let xml = successful_xml(&response)?;
    select_application(xml.root_element(), requested, selected)
}

fn select_application(
    root: Node<'_, '_>,
    requested: &str,
    selected: Option<u32>,
) -> Result<Application, String> {
    let published = crate::native_session::parse_app_list(root)?;
    let apps = published.into_iter().filter(|app| app.id.is_some());
    if let Some(id) = selected {
        let mut matches = apps.filter(|app| app.id == Some(id));
        let app = matches
            .next()
            .ok_or("Host 没有发布所选应用。请刷新应用列表。")?;
        if matches.next().is_some() {
            return Err("Host 为多个应用返回了同一个 ID。请在远端调整应用后重新连接。".into());
        }
        return Ok(app);
    }
    let mut exact = apps
        .clone()
        .filter(|app| app.name.eq_ignore_ascii_case(requested));
    if let Some(app) = exact.next() {
        if exact.next().is_some() {
            return Err("Host 上有多个同名应用。请在远端调整名称后重新连接。".into());
        }
        return Ok(app);
    }
    if requested.eq_ignore_ascii_case("Desktop") {
        let mut localized = apps.filter(|app| matches!(app.name.as_str(), "桌面" | "远程桌面"));
        if let Some(app) = localized.next() {
            if localized.next().is_some() {
                return Err("Host 发布了多个桌面入口。请从应用列表选择要打开的桌面。".into());
            }
            return Ok(app);
        }
    }
    Err("Host 没有发布所选应用。请刷新应用列表。".into())
}

fn end_other_app(host: &PairedHost, cancel: &AtomicBool) -> Result<(), String> {
    cancelled(cancel)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let response = host.game_request_cancellable("cancel", deadline, Some(cancel))?;
    let xml = read_xml(&response.body)?;
    let root = xml.root_element();
    let pending = response.status == 503 || root.attribute("status_code") == Some("503");
    let accepted = if pending {
        node(root, "cancel") == Some("0") && node(root, "cancelpending") == Some("1")
    } else {
        check_status(response.status)?;
        root.attribute("status_code")
            .is_none_or(|code| code == "200")
            && node(root, "cancel") == Some("1")
    };
    if !accepted {
        return Err("Host 未接受结束当前应用的请求。".into());
    }
    loop {
        cancelled(cancel)?;
        if Instant::now() >= deadline {
            return Err("等待 Host 结束应用超时。".into());
        }
        if server_info_until(host, deadline, cancel)?.current == 0 {
            return Ok(());
        }
        wait(cancel, Duration::from_millis(60))?;
    }
}

fn audio(config: &str) -> Result<(u8, u32), String> {
    match config {
        "stereo" => Ok((2, 0x3)),
        "5.1-surround" => Ok((6, 0x3f)),
        "7.1-surround" => Ok((8, 0x63f)),
        _ => Err("请选择有效的声音声道设置。".into()),
    }
}

fn valid_rtsp(url: &str) -> bool {
    let Some((scheme, authority)) = url.split_once("://") else {
        return false;
    };
    matches!(scheme, "rtsp" | "rtspenc" | "rtspru")
        && !authority.is_empty()
        && authority.len() <= 4096
        && !authority
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
}

fn session_url(
    advertised: Option<&str>,
    version: Option<&str>,
    mut peer: SocketAddr,
) -> Option<String> {
    if let Some(advertised) = advertised {
        return valid_rtsp(advertised).then(|| advertised.to_owned());
    }
    let mut version = version?.split('.');
    let major = version.next()?.parse::<u8>().ok()?;
    version.next()?.parse::<u16>().ok()?;
    let build = version.next()?.parse::<u16>().ok()?;
    let platform = version
        .next()
        .map_or(Some(0), |value| value.parse::<i32>().ok())?;
    if !(5..=7).contains(&major) || build >= 404 || platform < 0 {
        return None;
    }
    peer.set_port(48010);
    Some(format!("rtspru://{peer}"))
}

fn successful_xml(response: &HttpResponse) -> Result<Document<'_>, String> {
    check_status(response.status)?;
    let doc = read_xml(&response.body)?;
    let root = doc.root_element();
    if let Some(code) = root.attribute("status_code").filter(|code| *code != "200") {
        let msg = root.attribute("status_message").unwrap_or("").trim();
        if msg.is_empty() {
            return Err(format!("Host 拒绝了应用控制请求（状态码 {code}）。"));
        }
        return Err(format!("Host 拒绝了应用控制请求（状态码 {code}：{msg}）。"));
    }
    Ok(doc)
}

fn read_xml(input: &[u8]) -> Result<Document<'_>, String> {
    let doc = std::str::from_utf8(input)
        .ok()
        .and_then(|input| Document::parse(input).ok())
        .ok_or("Host 返回了格式无效的应用数据。")?;
    if doc.root_element().has_tag_name("root") {
        Ok(doc)
    } else {
        Err("Host 返回了格式无效的应用数据。".into())
    }
}

fn node<'a>(root: Node<'a, '_>, tag: &str) -> Option<&'a str> {
    root.children()
        .find(|item| item.has_tag_name(tag))
        .and_then(|item| item.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_legacy_game_stream_synthesizes_a_missing_rtsp_address() {
        let peer = "[fe80::1%4]:47984".parse().unwrap();
        assert_eq!(
            session_url(None, Some("7.1.403.0"), peer).as_deref(),
            Some("rtspru://[fe80::1%4]:48010")
        );
        for version in [
            Some("7.1.404.0"),
            Some("7.1.403.-1"),
            Some("7.unknown"),
            None,
        ] {
            assert!(session_url(None, version, peer).is_none());
        }
        assert!(session_url(Some("HTTPS://127.0.0.1"), Some("7.1.403.0"), peer).is_none());
        assert_eq!(
            session_url(Some("rtspru://127.0.0.1:48010"), Some("7.1.403.0"), peer).as_deref(),
            Some("rtspru://127.0.0.1:48010")
        );
    }

    #[test]
    fn verified_peer_route_selects_the_shared_startup_budget_and_preserves_manual_mode() {
        let mut settings = StreamSettings {
            bitrate_kbps: 30_000,
            auto_bitrate: true,
            auto_bitrate_preference: "quality".into(),
            ..StreamSettings::default()
        };
        let mode = Mode {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        assert_eq!(
            startup_bitrate(&settings, mode, "192.168.0.2".parse().unwrap()),
            18_000
        );
        assert_eq!(
            startup_bitrate(&settings, mode, "::ffff:100.64.0.2".parse().unwrap()),
            20_000
        );
        assert_eq!(
            startup_bitrate(&settings, mode, "2001:db8::2".parse().unwrap()),
            18_000
        );
        settings.bitrate_kbps = 6_000;
        assert_eq!(
            startup_bitrate(&settings, mode, "fd7a:115c:a1e0::3".parse().unwrap()),
            6_000
        );
        settings.auto_bitrate = false;
        settings.bitrate_kbps = 26_000;
        assert_eq!(
            startup_bitrate(&settings, mode, "192.168.0.2".parse().unwrap()),
            26_000
        );
    }

    #[test]
    fn default_desktop_accepts_one_known_alias_and_never_launches_an_unrelated_app() {
        let xml = |apps: &str| format!("<root>{apps}</root>");
        let root = xml("<App><AppTitle>游戏</AppTitle><ID>1</ID></App><App><AppTitle>桌面</AppTitle><ID>2</ID></App>");
        let document = Document::parse(&root).unwrap();
        assert_eq!(
            select_application(document.root_element(), "Desktop", None)
                .unwrap()
                .id,
            Some(2)
        );
        assert!(select_application(document.root_element(), "Not Desktop", None).is_err());
        let root = xml("<App><AppTitle>游戏</AppTitle><ID>1</ID></App>");
        let document = Document::parse(&root).unwrap();
        assert!(select_application(document.root_element(), "Desktop", None).is_err());
    }

    #[test]
    fn explicit_catalog_id_keeps_same_named_and_renamed_applications_distinct() {
        let root = Document::parse(concat!(
            "<root><App><AppTitle>Game</AppTitle><ID>10</ID></App>",
            "<App><AppTitle>Game</AppTitle><ID>20</ID></App></root>"
        ))
        .unwrap();
        assert!(select_application(root.root_element(), "Game", None).is_err());
        assert_eq!(
            select_application(root.root_element(), "Previous name", Some(20))
                .unwrap()
                .id,
            Some(20)
        );
        assert!(select_application(root.root_element(), "Game", Some(30)).is_err());
    }
}
