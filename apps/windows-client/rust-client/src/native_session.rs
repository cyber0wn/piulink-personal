use rand::RngCore;
use roxmltree::{Document, Node};
use serde::Deserialize;
use std::{
    collections::HashSet,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[path = "native_session/identity.rs"]
pub(crate) mod identity;
#[path = "native_session/wire.rs"]
mod wire;

use identity::Identity;
use wire::Endpoint;
use zeroize::Zeroizing;

pub(crate) use wire::DeadlineSocket;
pub(crate) use wire::HttpResponse;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const TLS_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(25);
const QUIT_TIMEOUT: Duration = Duration::from_secs(10);
const XML_LIMIT: usize = 32 * 1024;
pub(crate) const COMPANION_PORT: u16 = 48011;

pub(crate) fn probe_port(address: &str, timeout: Duration) -> Result<Duration, String> {
    let endpoint = Endpoint::parse(address)?;
    let start = Instant::now();
    let _connection = endpoint.connect(start + timeout)?;
    Ok(start.elapsed())
}

struct HostStatus {
    id: String,
    https_port: Option<u16>,
    companion_port: u16,
    device_access: bool,
    server_codec_modes: Option<u32>,
}

pub(crate) struct StreamAdvertisement {
    pub(crate) host_id: String,
    pub(crate) host: String,
    pub(crate) peer: SocketAddr,
    pub(crate) endpoint_port: u16,
    pub(crate) device_access: bool,
    pub(crate) https_port: Option<u16>,
    pub(crate) companion_port: u16,
    pub(crate) server_codec_modes: Option<u32>,
}

pub(crate) fn stream_advertisement_cancellable(
    address: &str,
    cancel: Option<&AtomicBool>,
) -> Result<StreamAdvertisement, String> {
    let (endpoint, peer, status) = discover_endpoint(address, cancel)?;
    Ok(StreamAdvertisement {
        host_id: status.id,
        host: endpoint.host,
        peer,
        endpoint_port: endpoint.port,
        device_access: status.device_access,
        https_port: status.https_port,
        companion_port: status.companion_port,
        server_codec_modes: status.server_codec_modes,
    })
}

pub(crate) struct NativeDisplay {
    pub id: String,
    pub name: String,
}

pub(crate) struct PairedHost {
    endpoint: Endpoint,
    peer: SocketAddr,
    status: HostStatus,
    identity: Identity,
    config: Arc<rustls::ClientConfig>,
}

impl PairedHost {
    pub(crate) fn advertisement(&self) -> StreamAdvertisement {
        StreamAdvertisement {
            host_id: self.status.id.clone(),
            host: self.endpoint.host.clone(),
            peer: self.peer,
            endpoint_port: self.endpoint.port,
            device_access: self.status.device_access,
            https_port: self.status.https_port,
            companion_port: self.status.companion_port,
            server_codec_modes: self.status.server_codec_modes,
        }
    }

    pub(crate) fn discover(address: &str) -> Result<Self, String> {
        Self::discover_cancellable(address, None)
    }

    pub(crate) fn discover_cancellable(
        address: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, String> {
        Self::discover_expected_cancellable(address, None, cancel, "")
    }

    pub(crate) fn discover_expected_cancellable(
        address: &str,
        expected: Option<uuid::Uuid>,
        cancel: Option<&AtomicBool>,
        wrong_host: &str,
    ) -> Result<Self, String> {
        let (endpoint, peer, status) = discover_endpoint(address, cancel)?;
        if expected.is_some_and(|id| status.id.parse::<uuid::Uuid>().ok() != Some(id)) {
            return Err(wrong_host.to_owned());
        }
        let identity = Identity::read(&status.id)?;
        let config = identity.client_config();
        Ok(Self {
            endpoint,
            peer,
            status,
            identity,
            config,
        })
    }

    pub(crate) fn from_advertisement(advertisement: &StreamAdvertisement) -> Result<Self, String> {
        let identity = Identity::read(&advertisement.host_id)?;
        let config = identity.client_config();
        Ok(Self {
            endpoint: Endpoint {
                host: advertisement.host.clone(),
                port: advertisement.endpoint_port,
            },
            peer: advertisement.peer,
            status: HostStatus {
                id: advertisement.host_id.clone(),
                https_port: advertisement.https_port,
                companion_port: advertisement.companion_port,
                device_access: advertisement.device_access,
                server_codec_modes: advertisement.server_codec_modes,
            },
            identity,
            config,
        })
    }

    pub(crate) fn companion_port(&self) -> u16 {
        self.status.companion_port
    }

    pub(crate) fn host(&self) -> &str {
        &self.endpoint.host
    }

    pub(crate) fn host_id(&self) -> &str {
        &self.status.id
    }

    pub(crate) fn pinned_host_fingerprint(&self) -> [u8; 32] {
        self.identity.pinned_host_fingerprint()
    }

    pub(crate) fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    pub(crate) fn endpoint_port(&self) -> u16 {
        self.endpoint.port
    }

    pub(crate) fn client_cert(&self) -> &[u8] {
        self.identity.client_cert()
    }

    pub(crate) fn server_config(&self) -> Result<Arc<rustls::ServerConfig>, String> {
        Ok(self.identity.server_config())
    }

    pub(crate) fn connect_tls<'a>(
        &self,
        port: u16,
        deadline: Instant,
        cancel: Option<&'a AtomicBool>,
    ) -> Result<rustls::StreamOwned<rustls::ClientConnection, DeadlineSocket<'a>>, String> {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Err("串流操作已取消。".into());
        }
        let mut addr = self.peer;
        addr.set_port(port);
        let mut socket = DeadlineSocket::connect(addr, deadline)?.with_cancel(cancel);
        let hostname = self.endpoint.server_name()?;
        let mut connection = rustls::ClientConnection::new(self.config.clone(), hostname)
            .map_err(|_| "无法初始化安全连接。".to_owned())?;
        while connection.is_handshaking() {
            connection.complete_io(&mut socket).map_err(tls_error)?;
        }
        Ok(rustls::StreamOwned::new(connection, socket))
    }

    pub(crate) fn request(
        &self,
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_body: usize,
    ) -> Result<HttpResponse, String> {
        self.request_until(
            port,
            method,
            path,
            headers,
            body,
            max_body,
            Instant::now() + HTTP_TIMEOUT,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_until(
        &self,
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_body: usize,
        deadline: Instant,
    ) -> Result<HttpResponse, String> {
        self.request_cancellable(port, method, path, headers, body, max_body, deadline, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_cancellable(
        &self,
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        max_body: usize,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<HttpResponse, String> {
        let mut stream =
            self.connect_tls(port, deadline.min(Instant::now() + TLS_TIMEOUT), cancel)?;
        stream.sock.set_deadline(deadline);
        wire::request(
            &mut stream,
            &self.endpoint.authority(port),
            method,
            path,
            headers,
            body,
            max_body,
        )
    }

    pub(crate) fn game_request_cancellable(
        &self,
        action: &str,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<HttpResponse, String> {
        let port = self
            .status
            .https_port
            .ok_or("Host 未公布有效的 HTTPS 控制端口。")?;
        let path = Zeroizing::new(game_path(action));
        self.request_cancellable(port, "GET", &path, &[], &[], XML_LIMIT, deadline, cancel)
    }

    pub(crate) fn read_wake_mac(&self, cancel: Option<&AtomicBool>) -> Option<String> {
        let response = self
            .game_request_cancellable(
                "serverinfo",
                Instant::now() + Duration::from_secs(2),
                cancel,
            )
            .ok()?;
        let xml = parse_xml(&response.body).ok()?;
        let root = success_root(&xml).ok()?;
        let raw = child_text(root, "mac")?.trim();
        crate::devices::magic_packet(raw)?;
        let hex: String = raw.chars().filter(|ch| ch.is_ascii_hexdigit()).collect();
        let pairs: Vec<_> = (0..12)
            .step_by(2)
            .map(|i| hex[i..i + 2].to_ascii_uppercase())
            .collect();
        Some(pairs.join(":"))
    }

    pub(crate) fn trigger_auto_unlock(&self, credential: &str, cancel: Option<&AtomicBool>) {
        if credential.is_empty() {
            return;
        }
        let Some(port) = self.status.https_port else {
            return;
        };
        let Ok(payload) = serde_json::to_vec(&serde_json::json!({ "credential": credential })) else {
            return;
        };
        let payload = Zeroizing::new(payload);
        let deadline = Instant::now() + Duration::from_millis(1500);
        let response = self.request_cancellable(
            port,
            "POST",
            "/piulink/auto-unlock",
            &[("Content-Type", "application/json")],
            &payload,
            XML_LIMIT,
            deadline,
            cancel,
        );
        if let Ok(resp) = response {
            if resp.status == 404 && port != 48011 {
                let _ = self.request_cancellable(
                    48011,
                    "POST",
                    "/piulink/auto-unlock",
                    &[("Content-Type", "application/json")],
                    &payload,
                    XML_LIMIT,
                    Instant::now() + Duration::from_millis(1500),
                    cancel,
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn paired_fixture(
    peer: SocketAddr,
    id: &str,
) -> (PairedHost, Arc<rustls::ServerConfig>) {
    let (host, identity) = paired_fixture_identities(peer, id);
    (host, identity.server_config())
}

#[cfg(test)]
pub(crate) fn paired_fixture_bidirectional(
    peer: SocketAddr,
    id: &str,
) -> (
    PairedHost,
    Arc<rustls::ServerConfig>,
    [Arc<rustls::ClientConfig>; 2],
) {
    let (host, identity) = paired_fixture_identities(peer, id);
    let unrelated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let wrong_identity = Identity::from_pem(
        rustls::pki_types::CertificateDer::from(host.client_cert().to_vec()),
        unrelated.cert.pem().as_bytes(),
        unrelated.signing_key.serialize_pem().as_bytes(),
    )
    .unwrap();
    (
        host,
        identity.server_config(),
        [identity.client_config(), wrong_identity.client_config()],
    )
}

#[cfg(test)]
fn paired_fixture_identities(peer: SocketAddr, id: &str) -> (PairedHost, Identity) {
    let make_key = || rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let server = make_key();
    let client = make_key();
    let client_identity = Identity::from_pem(
        server.cert.der().clone(),
        client.cert.pem().as_bytes(),
        client.signing_key.serialize_pem().as_bytes(),
    )
    .unwrap();
    let server_identity = Identity::from_pem(
        client.cert.der().clone(),
        server.cert.pem().as_bytes(),
        server.signing_key.serialize_pem().as_bytes(),
    )
    .unwrap();
    let config = client_identity.client_config();
    (
        PairedHost {
            endpoint: Endpoint {
                host: "localhost".to_owned(),
                port: peer.port(),
            },
            peer,
            status: HostStatus {
                id: id.to_owned(),
                https_port: Some(peer.port()),
                companion_port: peer.port(),
                device_access: true,
                server_codec_modes: None,
            },
            identity: client_identity,
            config,
        },
        server_identity,
    )
}

pub(crate) fn apps(
    address: &str,
    cancel: &AtomicBool,
) -> Result<Vec<crate::commands::Application>, String> {
    let host = PairedHost::discover_cancellable(address, Some(cancel))?;
    paired_apps(&host, cancel)
}

pub(crate) fn paired_apps(
    host: &PairedHost,
    cancel: &AtomicBool,
) -> Result<Vec<crate::commands::Application>, String> {
    let response =
        host.game_request_cancellable("applist", Instant::now() + HTTP_TIMEOUT, Some(cancel))?;
    require_success(&response)?;
    let xml = parse_xml(&response.body)?;
    parse_app_list(success_root(&xml)?)
}

pub(crate) fn parse_app_list(
    root: roxmltree::Node<'_, '_>,
) -> Result<Vec<crate::commands::Application>, String> {
    root.children()
        .filter(|node| node.has_tag_name("App"))
        .map(|app| {
            let name = child_text(app, "AppTitle")
                .filter(|name| !name.trim().is_empty())
                .ok_or("Host 返回了无效的应用列表。")?;
            let id = child_text(app, "ID")
                .and_then(|id| id.parse::<u32>().ok())
                .filter(|id| *id != 0);
            Ok(crate::commands::Application {
                id,
                name: name.to_owned(),
            })
        })
        .collect()
}

pub(crate) fn displays(address: &str, forwarded_port: Option<u16>) -> Result<Vec<NativeDisplay>, String> {
    let host = PairedHost::discover(address)?;
    let response = host.request(forwarded_port.unwrap_or(host.companion_port()), "GET", "/v1/displays", &[], &[], 128 * 1024)?;
    require_success(&response)?;
    parse_displays(&response.body)
}

pub(crate) fn quit(address: &str, cancel: &AtomicBool) -> Result<(), String> {
    let host = PairedHost::discover_cancellable(address, Some(cancel))?;
    let deadline = Instant::now() + QUIT_TIMEOUT;
    // A lost response still allows the Host to have received the request.
    let response = host.game_request_cancellable("cancel", deadline, Some(cancel))?;
    let xml = parse_xml(&response.body)?;
    let root = xml.root_element();
    let pending = matches!(response.status, 200 | 503)
        && root.has_tag_name("root")
        && root.attribute("status_code") == Some("503")
        && child_text(root, "cancel") == Some("0")
        && child_text(root, "cancelpending") == Some("1");
    if !pending {
        require_success(&response)?;
        let root = success_root(&xml)?;
        if child_text(root, "cancel") != Some("1") {
            return Err("Host 未接受结束串流的请求。".into());
        }
    }
    loop {
        let response = host.game_request_cancellable("serverinfo", deadline, Some(cancel))?;
        require_success(&response)?;
        let xml = parse_xml(&response.body)?;
        let root = success_root(&xml)?;
        if idle(root, host.host_id())? {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("等待 Host 结束串流超时。".into());
        }
        thread::sleep(remaining.min(Duration::from_millis(150)));
    }
}

fn discover_endpoint(
    address: &str,
    cancel: Option<&AtomicBool>,
) -> Result<(Endpoint, SocketAddr, HostStatus), String> {
    if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
        return Err("操作已取消。".into());
    }
    let endpoint = Endpoint::parse(address)?;
    let mut stream = endpoint
        .connect(Instant::now() + PROBE_TIMEOUT)?
        .with_cancel(cancel);
    let peer = stream.peer_addr()?;
    let response = wire::request(
        &mut stream,
        &endpoint.authority(endpoint.port),
        "GET",
        "/serverinfo",
        &[],
        &[],
        XML_LIMIT,
    )?;
    require_success(&response)?;
    let xml = parse_xml(&response.body)?;
    let root = success_root(&xml)?;
    let status = HostStatus {
        id: child_text(root, "uniqueid")
            .filter(|id| !id.trim().is_empty() && id.len() <= 128)
            .ok_or("Host 未公布有效的设备标识。")?
            .to_owned(),
        https_port: child_text(root, "HttpsPort")
            .and_then(|port| port.parse().ok())
            .filter(|port| *port != 0),
        companion_port: child_text(root, "PiuLinkCompanionPort")
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .unwrap_or(COMPANION_PORT),
        device_access: child_text(root, "PiuLinkDeviceAccess") == Some("1"),
        server_codec_modes: child_text(root, "ServerCodecModeSupport")
            .and_then(|modes| modes.parse().ok()),
    };
    Ok((endpoint, peer, status))
}

fn tls_error(error: io::Error) -> String {
    if let Some(rustls::Error::InvalidCertificate(_)) =
        error.get_ref().and_then(|err| err.downcast_ref())
    {
        return "Host 的证书与已配对记录不符，请检查地址并重新配对。".into();
    }
    wire::io_error(error)
}

fn game_path(action: &str) -> String {
    let (route, query) = action.split_once('?').unwrap_or((action, ""));
    let mut request_id = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut request_id);
    request_id[6] = (request_id[6] & 0x0f) | 0x40;
    request_id[8] = (request_id[8] & 0x3f) | 0x80;
    let suffix: String = request_id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if query.is_empty() {
        format!("/{route}?uniqueid=0123456789ABCDEF&uuid={suffix}")
    } else {
        format!("/{route}?uniqueid=0123456789ABCDEF&uuid={suffix}&{query}")
    }
}

fn require_success(response: &HttpResponse) -> Result<(), String> {
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(format!("Host 请求失败（HTTP {}）。", response.status))
    }
}

fn parse_xml(bytes: &[u8]) -> Result<Document<'_>, String> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|xml| Document::parse(xml).ok())
        .ok_or_else(|| "Host 返回的数据格式无效。".into())
}

fn success_root<'a, 'input>(xml: &'a Document<'input>) -> Result<Node<'a, 'input>, String> {
    let root = xml.root_element();
    match (root.has_tag_name("root"), root.attribute("status_code")) {
        (true, None | Some("200")) => Ok(root),
        (true, Some(code)) => match code.parse::<u16>() {
            Ok(code) => Err(format!("Host 拒绝了请求（{code}）。")),
            Err(_) => Err("Host 返回的状态无效。".into()),
        },
        _ => Err("Host 返回的数据格式无效。".into()),
    }
}

fn child_text<'a, 'input>(root: Node<'a, 'input>, tag: &str) -> Option<&'a str> {
    root.children()
        .find(|node| node.has_tag_name(tag))
        .and_then(|node| node.text())
}

fn idle(root: Node<'_, '_>, host_id: &str) -> Result<bool, String> {
    let paired = child_text(root, "PairStatus") == Some("1");
    let known = child_text(root, "uniqueid").is_some_and(|id| id.eq_ignore_ascii_case(host_id));
    if !paired || !known {
        return Err("Host 没有确认当前配对身份。".into());
    }
    let game = child_text(root, "currentgame").and_then(|game| game.parse::<u32>().ok());
    let state = child_text(root, "state");
    match (game, state) {
        (Some(game), Some(state)) if state.ends_with("_SERVER_FREE") => Ok(game == 0),
        (Some(_), Some(state)) if state.ends_with("_SERVER_BUSY") => Ok(false),
        _ => Err("Host 未返回有效的串流状态。".into()),
    }
}

fn parse_displays(bytes: &[u8]) -> Result<Vec<NativeDisplay>, String> {
    #[derive(Deserialize)]
    struct Inventory {
        displays: Vec<Display>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Display {
        capture_index: u32,
        device_id: String,
        #[serde(default)]
        name: Option<String>,
    }
    let inventory: Inventory =
        serde_json::from_slice(bytes).map_err(|_| "Host 返回的屏幕数据无效。")?;
    if inventory.displays.is_empty() {
        return Err("Host 没有返回可用的屏幕。".into());
    }
    let mut ids = HashSet::new();
    inventory
        .displays
        .into_iter()
        .map(|display| {
            if display.device_id.trim().is_empty() || !ids.insert(display.device_id.to_lowercase())
            {
                return Err("Host 返回的屏幕标识无效。".into());
            }
            let name = display
                .name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| format!("Display {}", u64::from(display.capture_index) + 1));
            Ok(NativeDisplay {
                id: display.device_id,
                name,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_the_companion_port_with_legacy_fallback() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        for (field, expected) in [
            ("<PiuLinkCompanionPort>45711</PiuLinkCompanionPort>", 45711),
            ("", COMPANION_PORT),
            ("<PiuLinkCompanionPort>0</PiuLinkCompanionPort>", COMPANION_PORT),
        ] {
            let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = server.local_addr().unwrap();
            let fixture = thread::spawn(move || {
                let (mut tcp, _) = server.accept().unwrap();
                let mut request = BufReader::new(&tcp);
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /serverinfo "));
                loop {
                    line.clear();
                    if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let xml = format!("<root><uniqueid>fixture</uniqueid>{field}</root>");
                write!(tcp, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}", xml.len()).unwrap();
            });
            let advertisement = stream_advertisement_cancellable(&address.to_string(), None).unwrap();
            assert_eq!(advertisement.companion_port, expected);
            fixture.join().unwrap();
        }
    }

    #[test]
    fn waits_only_for_confirmed_free_status() {
        let body = |state: &str, game| {
            format!(
            "<root><PairStatus>1</PairStatus><uniqueid>abc</uniqueid><currentgame>{game}</currentgame><state>{state}</state></root>"
        )
        };
        let free = body("SUNSHINE_SERVER_FREE", 0);
        let xml = parse_xml(free.as_bytes()).unwrap();
        assert!(idle(xml.root_element(), "ABC").unwrap());
        assert!(idle(xml.root_element(), "unrelated").is_err());
        let busy = body("SUNSHINE_SERVER_BUSY", 4);
        let xml = parse_xml(busy.as_bytes()).unwrap();
        assert!(!idle(xml.root_element(), "abc").unwrap());
    }

    #[test]
    fn rejects_duplicate_display_ids_and_names_unnamed_displays() {
        let displays =
            parse_displays(br#"{"displays":[{"captureIndex":2,"deviceId":"screenA"}]}"#).unwrap();
        assert_eq!(displays[0].name, "Display 3");
        let duplicate = br#"{"displays":[{"captureIndex":0,"deviceId":"A"},{"captureIndex":1,"deviceId":"a","name":"Screen"}]}"#;
        assert!(parse_displays(duplicate).is_err());
    }
}
