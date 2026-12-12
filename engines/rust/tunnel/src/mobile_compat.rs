//! Cross-platform device-access, invite discovery, and desktop preparation (replacing Go `mobile/*.go`).

use crate::{service_base, Config, InputConfig, Lease, Role, TunnelSession};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use rand::{rngs::OsRng, RngCore};
use rsa::{
    pkcs1::DecodeRsaPrivateKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey},
    traits::PublicKeyParts,
    Oaep, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        ring::default_provider, verify_tls12_signature, verify_tls13_signature,
        WebPkiSupportedAlgorithms,
    },
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    CertificateError, ClientConnection, DigitallySignedStruct, Error, SignatureScheme, StreamOwned,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{BufReader, ErrorKind, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use x509_parser::parse_x509_certificate;
use zeroize::Zeroizing;

mod file_send;
pub(crate) use file_send::{send as send_file, FileSend, FileSendError};

const OWNER_APPROVAL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(70);
const LEGACY_APPROVAL_CLOSE_THRESHOLD: Duration = Duration::from_secs(24);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessInvite {
    pub host_id: String,
    pub host_key: String,
    pub secret: String,
    pub hints: String,
    #[serde(default)]
    pub lan_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessGrant {
    pub status: String,
    pub method: String,
    #[serde(with = "b64_bytes")]
    pub certificate: Vec<u8>,
    pub permit: String,
}

mod b64_bytes {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let txt = String::deserialize(d)?;
        if txt.is_empty() {
            return Ok(Vec::new());
        }
        STANDARD.decode(txt).map_err(serde::de::Error::custom)
    }
}

pub fn hex_upper(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02X}");
    }
    s
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn valid_pin(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

pub fn certificate_pin(der: &[u8]) -> Result<String, String> {
    let (_, cert) = parse_x509_certificate(der)
        .map_err(|_| "invalid saved Host certificate".to_string())?;
    Ok(hex_upper(&Sha256::digest(cert.public_key().raw)))
}

fn parse_local_hint(hint: &str) -> Option<bool> {
    if hint.contains('%') {
        return None;
    }
    let (ip, explicit_port) = match hint.parse::<IpAddr>() {
        Ok(ip) => (ip, false),
        Err(_) => {
            let address: SocketAddr = hint.parse().ok()?;
            if !(1024..=65514).contains(&address.port()) {
                return None;
            }
            (address.ip(), true)
        }
    };
    let local = match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_none() && v6.is_unique_local(),
    };
    local.then_some(explicit_port)
}

pub fn parse_access_invite(link: &str) -> Result<AccessInvite, String> {
    let (prefix, fragment) = link
        .split_once("join#")
        .ok_or_else(|| "invalid Host invitation".to_string())?;
    if prefix.is_empty() {
        return Err("invalid Host invitation".into());
    }
    service_base(prefix, false).map_err(|_| "invalid Host invitation".to_string())?;
    let parts: Vec<&str> = fragment.splitn(5, '.').collect();
    if parts.len() != 2 && parts.len() != 5 {
        return Err("invalid invitation format".into());
    }
    let room = parts[0];
    if room.len() != 64 || !room.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("invalid invitation format".into());
    }
    let host_uuid = Uuid::parse_str(parts[1]).map_err(|_| "invalid invitation format".to_string())?;
    if parts.len() == 2 {
        return Ok(AccessInvite {
            host_id: host_uuid.to_string(),
            host_key: String::new(),
            secret: String::new(),
            hints: String::new(),
            lan_only: false,
        });
    }
    if !valid_pin(parts[2]) || !valid_pin(parts[3]) || parts[4].len() > 192 {
        return Err("invalid device invitation".into());
    }
    let mut lan_only = false;
    if !parts[4].is_empty() {
        for (index, hint) in parts[4].split('~').enumerate() {
            if index >= 4 {
                return Err("invalid device invitation".into());
            }
            lan_only |= parse_local_hint(hint).ok_or("invalid local address hint")?;
        }
    }
    Ok(AccessInvite {
        host_id: parts[1].to_owned(),
        host_key: parts[2].to_owned(),
        secret: parts[3].to_owned(),
        hints: parts[4].to_owned(),
        lan_only,
    })
}

pub const DEFAULT_COMPANION_PORT: u16 = 48011;

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    if port == 0 {
        return Err("invalid Host port".into());
    }
    let addr_text = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let addrs: Vec<SocketAddr> = addr_text
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .collect();
    connect_resolved(&addrs, timeout)
}

fn connect_resolved(addrs: &[SocketAddr], timeout: Duration) -> Result<TcpStream, String> {
    let started = Instant::now();
    let mut error = "cannot resolve host".to_owned();
    for (index, addr) in addrs.iter().enumerate() {
        let remaining = timeout.saturating_sub(started.elapsed());
        let share = remaining / (addrs.len() - index) as u32;
        if share.is_zero() {
            return Err("Host connection timed out".into());
        }
        match TcpStream::connect_timeout(addr, share) {
            Ok(socket) => return Ok(socket),
            Err(err) => error = err.to_string(),
        }
    }
    Err(error)
}

pub fn read_access_pin(host: &str) -> Result<String, String> {
    read_access_pin_at(host, DEFAULT_COMPANION_PORT)
}

pub fn read_access_pin_at(host: &str, companion_port: u16) -> Result<String, String> {
    let port = if companion_port == 0 {
        DEFAULT_COMPANION_PORT
    } else {
        companion_port
    };
    let mut sock = connect_tcp(host, port, Duration::from_secs(3))?;
    let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = sock.set_write_timeout(Some(Duration::from_secs(3)));
    sock.write_all(&[2]).map_err(|e| e.to_string())?;
    let mut pin = [0u8; 64];
    sock.read_exact(&mut pin).map_err(|e| e.to_string())?;
    let s = std::str::from_utf8(&pin).map_err(|_| "invalid Host key".to_string())?;
    if !valid_pin(s) {
        return Err("invalid Host key".into());
    }
    Ok(s.to_owned())
}

#[derive(Debug)]
struct SpkiPinVerifier {
    expected_spki_upper: String,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for SpkiPinVerifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        _chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let Ok((_, parsed)) = parse_x509_certificate(leaf.as_ref()) else {
            return Err(Error::InvalidCertificate(CertificateError::BadEncoding));
        };
        let actual = hex_upper(&Sha256::digest(parsed.public_key().raw));
        if bool::from(actual.as_bytes().ct_eq(self.expected_spki_upper.as_bytes())) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, signed, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn load_pem_identity(
    cert_pem: &[u8],
    key_pem: &[u8],
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    let mut cert_reader = BufReader::new(cert_pem);
    let cert = rustls_pemfile::certs(&mut cert_reader)
        .next()
        .transpose()
        .map_err(|_| "invalid streaming identity".to_string())?
        .ok_or_else(|| "invalid streaming identity".to_string())?;
    let mut key_reader = BufReader::new(key_pem);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|_| "invalid streaming identity".to_string())?
        .ok_or_else(|| "invalid streaming identity".to_string())?;
    Ok((cert, key))
}

fn pinned_tls_config(
    pin: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
) -> Result<(Arc<rustls::ClientConfig>, Vec<u8>), String> {
    if !valid_pin(pin) {
        return Err("missing verified Host key".into());
    }
    let (cert, key) = load_pem_identity(cert_pem, key_pem)?;
    let cert_der = cert.as_ref().to_vec();
    let provider = Arc::new(default_provider());
    let verifier = SpkiPinVerifier {
        expected_spki_upper: pin.to_owned(),
        algorithms: provider.signature_verification_algorithms,
    };
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|_| "invalid TLS configuration".to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![cert], key)
        .map_err(|_| "invalid streaming identity".to_string())?;
    Ok((Arc::new(cfg), cert_der))
}

fn read_access_msg<T: DeserializeOwned, R: Read>(r: &mut R) -> Result<T, std::io::Error> {
    let mut len_bytes = [0u8; 4];
    r.read_exact(&mut len_bytes)?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len == 0 || len > 4096 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid access message length",
        ));
    }
    let mut data = Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut data)?;
    serde_json::from_slice(&data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AccessReply {
    #[serde(alias = "status", default)]
    status: String,
    #[serde(alias = "method")]
    method: Option<String>,
    #[serde(alias = "launchPermit")]
    launch_permit: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn authorize_device(
    host: &str,
    pin: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
    pub_key: &[u8],
    sign_fn: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
    name: &str,
    password: &str,
    secret: &str,
    once: bool,
) -> Result<AccessGrant, String> {
    authorize_device_at(
        host,
        DEFAULT_COMPANION_PORT,
        pin,
        cert_pem,
        key_pem,
        pub_key,
        sign_fn,
        name,
        password,
        secret,
        once,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn authorize_device_at(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
    pub_key: &[u8],
    sign_fn: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
    name: &str,
    password: &str,
    secret: &str,
    mut once: bool,
) -> Result<AccessGrant, String> {
    let (tls_cfg, client_cert_der) = pinned_tls_config(pin, cert_pem, key_pem)?;
    let invite_bytes = if !secret.is_empty() {
        if !valid_pin(secret) {
            return Err("invalid device invitation".into());
        }
        Zeroizing::new(decode_hex(secret).ok_or_else(|| "invalid device invitation".to_string())?)
    } else {
        Zeroizing::new(Vec::new())
    };
    // Stable error carried by the mobile C ABI before any authorization exchange.
    let mut sock = connect_tcp(host, companion_port, Duration::from_secs(5))
        .map_err(|_| "device_access_unreachable".to_owned())?;
    if password.is_empty() {
        if let (Ok(SocketAddr::V4(l)), Ok(SocketAddr::V4(p))) =
            (sock.local_addr(), sock.peer_addr())
        {
            let lo = l.ip().octets();
            let po = p.ip().octets();
            if lo[0] == 192 && lo[1] == 168 && po[0] == 192 && po[1] == 168 && lo[2] == po[2] {
                once = true;
            }
        }
    }
    let timeout = if once {
        Duration::from_secs(32)
    } else {
        Duration::from_secs(8)
    };
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));
    sock.write_all(&[1]).map_err(|e| e.to_string())?;

    let server_name = ServerName::try_from("piulink").unwrap();
    let conn = ClientConnection::new(tls_cfg, server_name).map_err(|e| e.to_string())?;
    let mut tls = StreamOwned::new(conn, sock);

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Challenge {
        #[serde(alias = "nonce")]
        nonce: String,
    }
    let challenge: Challenge = read_access_msg(&mut tls).map_err(|e| e.to_string())?;
    if !valid_pin(&challenge.nonce) {
        return Err("Host has no active device challenge".into());
    }
    let transcript = format!(
        "piulink-device-access-v1\n{pin}\n{}\n{}",
        challenge.nonce,
        hex_upper(&Sha256::digest(&client_cert_der))
    );
    let sig = sign_fn(transcript.as_bytes())?;
    let mut proof = serde_json::json!({
        "key": STANDARD.encode(pub_key),
        "signature": STANDARD.encode(&sig),
        "name": name,
        "invitation": if invite_bytes.is_empty() { serde_json::Value::Null } else { serde_json::Value::String(STANDARD.encode(&*invite_bytes)) },
        "requestApproval": once,
        "directAddress": invite_bytes.is_empty(),
    });
    if !password.is_empty() {
        proof["password"] = serde_json::Value::String(password.to_owned());
    }
    let payload = Zeroizing::new(serde_json::to_vec(&proof).map_err(|e| e.to_string())?);
    if payload.len() > 4096 {
        return Err("device proof is too large".into());
    }
    tls.write_all(&(payload.len() as u32).to_be_bytes())
        .map_err(|e| e.to_string())?;
    tls.write_all(&payload).map_err(|e| e.to_string())?;
    tls.flush().map_err(|e| e.to_string())?;

    if once {
        tls.sock
            .set_read_timeout(Some(OWNER_APPROVAL_RESPONSE_TIMEOUT))
            .map_err(|err| err.to_string())?;
    }
    let wait_start = Instant::now();
    match read_access_msg::<AccessReply, _>(&mut tls) {
        Ok(reply) => {
            let permit = reply.launch_permit.unwrap_or_default();
            let mut grant = AccessGrant {
                status: reply.status,
                method: reply.method.unwrap_or_default(),
                certificate: Vec::new(),
                permit: String::new(),
            };
            if grant.status == "Authorized" {
                if !valid_pin(&permit) {
                    return Err("invalid Host permit".into());
                }
                let peer_certs = tls
                    .conn
                    .peer_certificates()
                    .ok_or_else(|| "missing Host certificate".to_string())?;
                grant.permit = permit;
                grant.certificate = peer_certs[0].as_ref().to_vec();
            } else if !permit.is_empty() {
                return Err("unexpected Host permit".into());
            }
            Ok(grant)
        }
        Err(err) => {
            if once {
                if let Some(status) = owner_approval_wait_failure(err.kind(), wait_start.elapsed())
                {
                    return Ok(AccessGrant {
                        status: status.into(),
                        method: String::new(),
                        certificate: Vec::new(),
                        permit: String::new(),
                    });
                }
            }
            Err(err.to_string())
        }
    }
}

fn owner_approval_wait_failure(kind: ErrorKind, elapsed: Duration) -> Option<&'static str> {
    match kind {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => Some("ApprovalTimedOut"),
        // Older hosts may close TLS without writing an explicit result.
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset => {
            Some(if elapsed >= LEGACY_APPROVAL_CLOSE_THRESHOLD {
                "ApprovalTimedOut"
            } else {
                "ApprovalInterrupted"
            })
        }
        _ => None,
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDisplay {
    pub device_id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: f64,
    pub is_primary: bool,
    pub is_virtual: bool,
    pub managed_virtual: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInventory {
    pub selected_device_id: String,
    pub exclusive: bool,
    pub displays: Vec<HostDisplay>,
}

fn desktop_id(id: &str) -> bool {
    let canonical = id
        .strip_prefix('{')
        .and_then(|id| id.strip_suffix('}'))
        .unwrap_or(id);
    (canonical.len() == 36 && Uuid::parse_str(canonical).is_ok())
        || id.strip_prefix("macos:").is_some_and(|number| {
            number
                .parse::<u32>()
                .is_ok_and(|value| value != 0 && value.to_string() == number)
        })
}

fn decode_display_inventory(body: &[u8]) -> Result<DisplayInventory, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Inventory {
        exclusive_display: bool,
        displays: Vec<Display>,
        managed_virtual_display: Option<ManagedDisplay>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ManagedDisplay {
        device_id: String,
        enabled: bool,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Display {
        device_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        windows_name: String,
        #[serde(default)]
        width: Option<u32>,
        height: Option<u32>,
        refresh_rate: Option<f64>,
        #[serde(default)]
        is_primary: bool,
        #[serde(default)]
        is_virtual: bool,
        #[serde(default)]
        is_selected: bool,
        bounds: Option<Bounds>,
    }
    #[derive(Deserialize)]
    struct Bounds {
        width: i32,
        height: i32,
    }
    let invalid = || "invalid Host display inventory".to_string();
    let value: Inventory = serde_json::from_slice(body).map_err(|_| invalid())?;
    if value.displays.len() > 128 {
        return Err(invalid());
    }
    let managed_virtual = value
        .managed_virtual_display
        .filter(|display| display.enabled && desktop_id(&display.device_id.to_ascii_lowercase()))
        .map(|display| display.device_id.to_ascii_lowercase());
    let mut seen = std::collections::HashSet::new();
    let mut selected_device_id = String::new();
    let mut displays = Vec::new();
    let label = |text: String| {
        text.chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
            .collect::<String>()
            .trim()
            .chars()
            .take(80)
            .collect::<String>()
    };
    for (index, row) in value.displays.into_iter().enumerate() {
        let id = row.device_id.to_ascii_lowercase();
        if !desktop_id(&id) || !seen.insert(id.trim_matches(['{', '}']).to_owned()) {
            return Err(invalid());
        }
        if row.is_selected {
            if !selected_device_id.is_empty() {
                return Err(invalid());
            }
            selected_device_id = id.clone();
        }
        let managed_virtual = row.is_virtual && managed_virtual.as_deref() == Some(&id);
        let width = row.width.unwrap_or(0);
        let height = row.height.unwrap_or(0);
        let active = id.starts_with("macos:")
            || row
                .bounds
                .is_some_and(|area| area.width > 0 && area.height > 0);
        if !managed_virtual && (!active || width == 0 || height == 0) {
            continue;
        }
        let mut name = label(row.name);
        if name.is_empty() {
            name = label(row.windows_name);
        }
        if name.is_empty() {
            name = format!("Display {}", index + 1);
        }
        displays.push(HostDisplay {
            device_id: id,
            name,
            width,
            height,
            refresh_rate: row.refresh_rate.unwrap_or(0.0).max(0.0),
            is_primary: row.is_primary,
            is_virtual: row.is_virtual,
            managed_virtual,
        });
    }
    Ok(DisplayInventory {
        selected_device_id,
        exclusive: value.exclusive_display,
        displays,
    })
}

fn pinned_http_call(
    host: &str,
    port: u16,
    pin: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
    path: &str,
    accept: &str,
    payload: Option<&[u8]>,
    timeout: Duration,
    response_limit: usize,
) -> Result<(u16, Vec<u8>), String> {
    if host.is_empty()
        || !host.is_ascii()
        || host.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err("invalid Host route".into());
    }
    let (config, _) = pinned_tls_config(pin, cert_pem, key_pem)?;
    let sock = connect_tcp(host, port, timeout)?;
    sock.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    sock.set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    let conn = ClientConnection::new(config, ServerName::try_from("piulink").unwrap())
        .map_err(|e| e.to_string())?;
    let mut tls = StreamOwned::new(conn, sock);
    let host_hdr = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let method = if payload.is_some() { "POST" } else { "GET" };
    let content = payload.map_or_else(String::new, |body| {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    });
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nAccept: {accept}\r\n{content}Connection: close\r\n\r\n"
    );
    tls.write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    if let Some(body) = payload {
        tls.write_all(body).map_err(|e| e.to_string())?;
    }
    tls.flush().map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let parsed = Read::by_ref(&mut tls)
        .take((response_limit + 8193) as u64)
        .read_to_end(&mut raw);
    // Windows and Rust Host use explicit lengths. Some servers close the socket before sending TLS close_notify.
    if let Err(err) = parsed {
        if err.kind() != std::io::ErrorKind::UnexpectedEof {
            return Err(err.to_string());
        }
    }
    decode_desktop_response(&raw, response_limit)
}

fn decode_desktop_response(raw: &[u8], response_limit: usize) -> Result<(u16, Vec<u8>), String> {
    let invalid = || "invalid desktop response".to_string();
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    let header_len = match response.parse(raw) {
        Ok(httparse::Status::Complete(size)) if size <= 8192 => size,
        _ => return Err(invalid()),
    };
    let body = &raw[header_len..];
    let mut content_length = None;
    for header in response.headers {
        if header.name.eq_ignore_ascii_case("Content-Length") {
            let length = std::str::from_utf8(header.value)
                .ok()
                .and_then(|value| value.trim().parse::<usize>().ok())
                .ok_or_else(invalid)?;
            if content_length.replace(length).is_some() {
                return Err(invalid());
            }
        } else if header.name.eq_ignore_ascii_case("Transfer-Encoding") {
            return Err(invalid());
        }
    }
    if Some(body.len()) != content_length || body.len() > response_limit {
        return Err(invalid());
    }
    Ok((response.code.ok_or_else(invalid)?, body.to_vec()))
}

pub fn read_pinned_server_info(
    host: &str,
    https_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
) -> Result<String, String> {
    let (status, body) = pinned_http_call(
        host,
        https_port,
        pin,
        cert,
        key,
        "/serverinfo?uniqueid=0123456789ABCDEF",
        "application/xml",
        None,
        Duration::from_secs(4),
        64 * 1024,
    )?;
    if status != 200 {
        return Err(format!("Host could not confirm its route ({status})"));
    }
    String::from_utf8(body).map_err(|_| "invalid Host server information".to_string())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MacLiveOutput {
    pub key: String,
    pub name: String,
    active: bool,
    pub capture: bool,
    capture_allowed: Option<bool>,
}

impl MacLiveOutput {
    fn selectable(&self) -> bool {
        self.active && self.capture_allowed == Some(true)
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct MacEncodedMode {
    width: u32,
    height: u32,
    fps: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MacLiveDisplayState {
    outputs: Vec<MacLiveOutput>,
    encoded_video: MacEncodedMode,
}

fn output_key_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl MacLiveDisplayState {
    fn decode(body: &[u8]) -> Result<Self, String> {
        let mut state: Self =
            serde_json::from_slice(body).map_err(|_| "invalid Host session display response")?;
        if state.outputs.len() > 32
            || !(320..=8192).contains(&state.encoded_video.width)
            || !(240..=8192).contains(&state.encoded_video.height)
            || !(15..=240).contains(&state.encoded_video.fps)
        {
            return Err("invalid Host session display response".into());
        }
        let mut keys = std::collections::HashSet::new();
        for row in &mut state.outputs {
            row.key.make_ascii_lowercase();
            if !output_key_valid(&row.key)
                || !keys.insert(row.key.clone())
                || row.name.trim().is_empty()
                || row.name.chars().count() > 128
                || row.name.chars().any(char::is_control)
                || row.capture_allowed.is_none()
            {
                return Err("unsupported Host session display response".into());
            }
        }
        if state.outputs.iter().filter(|row| row.capture).count() != 1
            || !state.outputs.iter().any(|row| row.capture && row.active)
        {
            return Err("invalid Host session capture".into());
        }
        Ok(state)
    }

    fn current(&self) -> &str {
        &self.outputs.iter().find(|row| row.capture).unwrap().key
    }
}

fn mac_session_display_operation(
    mut call: impl FnMut(Option<&str>) -> Result<MacLiveDisplayState, String>,
    selection: Option<(&str, &str)>,
) -> Result<Vec<MacLiveOutput>, String> {
    let before = call(None)?;
    let after = if let Some((expected, target)) = selection {
        if !expected.eq_ignore_ascii_case(before.current())
            || target.eq_ignore_ascii_case(before.current())
            || !before
                .outputs
                .iter()
                .any(|row| row.selectable() && row.key.eq_ignore_ascii_case(target))
        {
            return Err("Host session display selection changed".into());
        }
        let after = call(Some(target))?;
        if !after.current().eq_ignore_ascii_case(target)
            || after.encoded_video != before.encoded_video
        {
            return Err(
                "Host did not confirm the selected capture with the same video mode".into(),
            );
        }
        after
    } else {
        before
    };
    Ok(after
        .outputs
        .into_iter()
        .filter(|row| row.capture || row.selectable())
        .collect())
}

#[allow(clippy::too_many_arguments)]
pub fn mac_session_displays(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    session: &str,
    expected: &str,
    target: &str,
) -> Result<Vec<MacLiveOutput>, String> {
    if !host
        .parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_private() || ip.is_loopback())
        || companion_port == 0
        || session.len() != 36
        || !Uuid::parse_str(session).is_ok_and(|id| !id.is_nil())
        || !((expected.is_empty() && target.is_empty())
            || (output_key_valid(expected) && output_key_valid(target)))
    {
        return Err("invalid Mac Host session route or selection".into());
    }
    mac_session_display_operation(
        |target| {
            let request = match target {
                Some(target) => {
                    serde_json::json!({"sessionId": session, "action": "capture", "key": target})
                }
                None => serde_json::json!({"sessionId": session, "action": "list"}),
            };
            let payload = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
            let (status, body) = pinned_http_call(
                host,
                companion_port,
                pin,
                cert,
                key,
                "/v1/displays/session",
                "application/json",
                Some(&payload),
                Duration::from_secs(if target.is_some() { 12 } else { 5 }),
                128 * 1024,
            )?;
            if status != 200 {
                return Err(format!("Host session display request rejected ({status})"));
            }
            MacLiveDisplayState::decode(&body)
        },
        (!target.is_empty()).then_some((expected, target)),
    )
}

const WINDOWS_MANAGED_DISPLAY: &str = "2be77985-808d-4ab4-8d1a-4428aa45642c";
const WINDOWS_CAPTURE_UNIDENTIFIED: &str = "windows_capture_unidentified";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSuperScreenState {
    enabled: bool,
    super_screen_available: bool,
    display_name: String,
    output_key: String,
    video: MacEncodedMode,
    #[serde(skip)]
    virtual_capture: bool,
    #[serde(skip)]
    video_reported: bool,
    #[serde(skip)]
    uses_virtual_resize: bool,
    physical_desktop: Option<WindowsPhysicalDesktop>,
}

#[derive(Deserialize, Serialize)]
struct WindowsPhysicalDesktop {
    key: String,
    current: WindowsDesktopMode,
    modes: Vec<WindowsDesktopMode>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
pub struct WindowsDesktopMode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl WindowsSuperScreenState {
    fn confirms_video_size(&self, mode: WindowsDesktopMode) -> bool {
        self.video_reported && self.video.width == mode.width && self.video.height == mode.height
    }
}

impl WindowsDesktopMode {
    fn valid(self) -> bool {
        (320..=8192).contains(&self.width) && self.width % 2 == 0
            && (240..=8192).contains(&self.height) && self.height % 2 == 0
            && (self.fps == 0 || (15..=480).contains(&self.fps))
    }
}

fn windows_display_capabilities(body: &[u8]) -> Result<(bool, bool), String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Inventory {
        exclusive_display: bool,
        supports_session_displays: bool,
        supports_session_output_keys: Option<bool>,
        managed_virtual_display: Option<ManagedDisplay>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ManagedDisplay {
        device_id: String,
    }
    let unavailable = || "Windows Host Super Screen is unavailable".to_string();
    let inventory: Inventory = serde_json::from_slice(body).map_err(|_| unavailable())?;
    if !inventory.supports_session_displays {
        return Err(unavailable());
    }
    let managed = inventory.managed_virtual_display.is_some_and(|display| {
        display.device_id.eq_ignore_ascii_case(WINDOWS_MANAGED_DISPLAY)
    });
    Ok((inventory.exclusive_display, managed))
}

fn decode_windows_super_screen(body: &[u8], exclusive: bool, managed: bool) -> Result<WindowsSuperScreenState, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply {
        create_status: Option<String>,
        outputs: Vec<Output>,
        encoded_video: Option<MacEncodedMode>,
        capture_desktop: Option<WindowsPhysicalDesktop>,
        virtual_desktop: Option<WindowsPhysicalDesktop>,
    }
    #[derive(Deserialize)]
    struct Output {
        key: Option<String>,
        name: Option<String>,
        active: bool,
        capture: bool,
        #[serde(rename = "virtual")]
        virtual_display: bool,
    }

    let invalid = || "Windows Host did not confirm the Super Screen state".to_string();
    let reply: Reply = serde_json::from_slice(body).map_err(|e| format!("Windows Host session display JSON invalid: {e}"))?;
    if let Some(ref video) = reply.encoded_video {
        if !(320..=8192).contains(&video.width)
            || !(240..=8192).contains(&video.height)
            || video.width % 2 != 0
            || video.height % 2 != 0
            || !(15..=480).contains(&video.fps)
        {
            return Err(invalid());
        }
    }
    if reply.outputs.len() > 32 {
        return Err(invalid());
    }
    let mut captures = reply.outputs.iter().filter(|row| row.capture);
    let capture = captures
        .next()
        .ok_or_else(|| WINDOWS_CAPTURE_UNIDENTIFIED.to_string())?;
    let capture_key = capture.key.as_deref().unwrap_or("");
    let capture_name = capture.name.as_deref().unwrap_or("");
    let physical_active = reply.outputs.iter().any(|row| row.active && !row.virtual_display);
    if captures.next().is_some()
        || !capture.active
        || !output_key_valid(capture_key)
        || capture_name.trim().is_empty()
        || capture_name.chars().count() > 128
        || capture_name.chars().any(char::is_control)
        || (exclusive && (!capture.virtual_display || physical_active))
    {
        return Err(invalid());
    }
    let (desktop_source, uses_virtual_resize) = match reply.capture_desktop {
        Some(desktop) => (Some(desktop), false),
        None if capture.virtual_display => (reply.virtual_desktop, true),
        None => (None, false),
    };
    let physical_desktop = desktop_source
        .filter(|desktop| {
            desktop.key == capture_key && desktop.current.valid() && desktop.modes.len() <= 2048
        })
        .map(|mut desktop| {
            desktop.modes.retain(|mode| mode.valid());
            desktop.modes.sort_unstable_by_key(|mode| (mode.width, mode.height, mode.fps));
            desktop.modes.dedup();
            desktop
        });
    let video_reported = reply.encoded_video.is_some();
    let video = reply.encoded_video.unwrap_or_else(|| {
        physical_desktop.as_ref().map(|d| MacEncodedMode {
            width: d.current.width,
            height: d.current.height,
            fps: d.current.fps,
        }).unwrap_or(MacEncodedMode { width: 0, height: 0, fps: 0 })
    });
    Ok(WindowsSuperScreenState {
        enabled: exclusive,
        super_screen_available: managed && reply.create_status.as_deref() == Some("managed"),
        display_name: capture_name.to_owned(),
        output_key: capture_key.to_owned(),
        video,
        virtual_capture: capture.virtual_display,
        video_reported,
        uses_virtual_resize,
        physical_desktop,
    })
}

pub enum WindowsDisplayChange<'a> {
    SuperScreen(bool),
    PhysicalMode { key: &'a str, mode: WindowsDesktopMode },
    StreamMode { key: &'a str, fps: u32 },
}

pub fn windows_super_screen(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    session: &str,
    change: Option<WindowsDisplayChange<'_>>,
) -> Result<WindowsSuperScreenState, String> {
    if !host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_private() || ip.is_loopback())
        || companion_port == 0
        || session.len() != 36
        || !Uuid::parse_str(session).is_ok_and(|id| !id.is_nil())
    {
        return Err("invalid Windows Host session route".into());
    }
    windows_super_screen_on_route(host, companion_port, pin, cert, key, session, change)
}

fn windows_super_screen_on_route(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    session: &str,
    change: Option<WindowsDisplayChange<'_>>,
) -> Result<WindowsSuperScreenState, String> {
    let read_inventory = || {
        let (status, reply) = pinned_http_call(host, companion_port, pin, cert, key,
            "/v1/displays", "application/json", None, Duration::from_secs(5), 128 * 1024)?;
        if status != 200 {
            return Err(format!("Windows Host display inventory request rejected ({status})"));
        }
        windows_display_capabilities(&reply)
    };
    let request = |action: &str, target: Option<&str>, mode: Option<WindowsDesktopMode>, timeout| {
        let mut payload = serde_json::json!({"sessionId": session, "action": action});
        if let Some(target) = target {
            payload["key"] = serde_json::Value::String(target.into());
        }
        if let Some(mode) = mode {
            payload["width"] = mode.width.into();
            payload["height"] = mode.height.into();
            if mode.fps > 0 {
                payload["fps"] = mode.fps.into();
            }
        }
        let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        let (status, reply) = pinned_http_call(host, companion_port, pin, cert, key,
            "/v1/displays/session", "application/json", Some(&body), timeout, 128 * 1024)?;
        if status != 200 {
            return Err(format!("Windows Host session display request rejected ({status})"));
        }
        Ok(reply)
    };
    let (exclusive, managed) = read_inventory()?;
    let current = request("list", None, None, Duration::from_secs(5))?;
    let before = decode_windows_super_screen(&current, exclusive, managed)?;
    let enabled = match change {
        Some(WindowsDisplayChange::PhysicalMode { key, mode }) => {
            let desktop = before.physical_desktop.as_ref().ok_or("Display mode is unavailable")?;
            if desktop.key != key || !desktop.modes.contains(&mode) {
                return Err("The selected display mode is no longer available".into());
            }
            if desktop.current == mode && before.confirms_video_size(mode) {
                return Ok(before);
            }
            let action = if before.uses_virtual_resize { "resize-stream" } else { "resize-display-stream" };
            let reply = request(action, Some(key), Some(mode), Duration::from_secs(15))?;
            let after = decode_windows_super_screen(&reply, exclusive, managed)?;
            let confirmed = after.physical_desktop.as_ref()
                .is_some_and(|desktop| {
                    desktop.key == key
                        && desktop.current.width == mode.width
                        && desktop.current.height == mode.height
                });
            if !confirmed || !after.confirms_video_size(mode) {
                return Err("Host did not confirm the desktop and encoded resolution".into());
            }
            return Ok(after);
        }
        Some(WindowsDisplayChange::StreamMode { key, fps }) => {
            if !(15..=240).contains(&fps) || before.output_key != key || !before.video_reported {
                return Err("The selected frame rate is unavailable".into());
            }
            if before.video.fps == fps {
                return Ok(before);
            }
            let mode = WindowsDesktopMode {
                width: before.video.width,
                height: before.video.height,
                fps,
            };
            let reply = request("stream-mode", Some(key), Some(mode), Duration::from_secs(15))?;
            let after = decode_windows_super_screen(&reply, exclusive, managed)?;
            if after.output_key != key || after.video.fps != fps || !after.confirms_video_size(mode) {
                return Err("Windows Host did not confirm the requested frame rate".into());
            }
            return Ok(after);
        }
        Some(WindowsDisplayChange::SuperScreen(enabled)) if enabled != before.enabled => {
            if !before.super_screen_available {
                return Err("Windows Host Super Screen is unavailable".into());
            }
            enabled
        }
        _ => return Ok(before),
    };
    let reply = if enabled {
        request("enter-super-screen", Some(WINDOWS_MANAGED_DISPLAY), None, Duration::from_secs(30))?
    } else {
        request("exit-super-screen", None, None, Duration::from_secs(30))?
    };
    let (confirmed, managed) = read_inventory()?;
    let after = decode_windows_super_screen(&reply, confirmed, managed)?;
    if confirmed != enabled || after.virtual_capture != enabled {
        return Err("Windows Host did not confirm the requested desktop topology".into());
    }
    Ok(after)
}

pub fn query_text_input_focus(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    session: &str,
) -> Result<bool, String> {
    if companion_port == 0
        || session.len() != 36
        || !Uuid::parse_str(session).is_ok_and(|id| !id.is_nil())
    {
        return Err("invalid session route".into());
    }
    let payload = serde_json::json!({"sessionId": session, "action": "textFocus"});
    let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let (status, reply) = pinned_http_call(
        host,
        companion_port,
        pin,
        cert,
        key,
        "/v1/displays/input-status",
        "application/json",
        Some(&body),
        Duration::from_secs(2),
        4096,
    )?;
    if status != 200 {
        return Err(format!("input status rejected ({status})"));
    }
    #[derive(Deserialize)]
    struct InputStatus {
        active: bool,
    }
    let parsed: InputStatus = serde_json::from_slice(&reply).map_err(|e| e.to_string())?;
    Ok(parsed.active)
}

pub fn read_display_inventory(
    host: &str,
    pin: &str,
    cert: &[u8],
    key: &[u8],
) -> Result<DisplayInventory, String> {
    read_display_inventory_at(host, DEFAULT_COMPANION_PORT, pin, cert, key)
}

pub fn read_display_inventory_at(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
) -> Result<DisplayInventory, String> {
    let (status, body) = pinned_http_call(
        host,
        companion_port,
        pin,
        cert,
        key,
        "/v1/displays",
        "application/json",
        None,
        Duration::from_secs(5),
        128 * 1024,
    )?;
    if status != 200 {
        return Err(format!("Host could not list its displays ({status})"));
    }
    decode_display_inventory(&body)
}

pub fn prepare_desktop(
    host: &str,
    pin: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
    permit: &str,
    request_id: &str,
) -> Result<(), String> {
    prepare_desktop_on_display_at(
        host,
        DEFAULT_COMPANION_PORT,
        pin,
        cert_pem,
        key_pem,
        permit,
        request_id,
        "",
        false,
    )
}

pub fn prepare_desktop_on_display(
    host: &str,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    permit: &str,
    request_id: &str,
    device_id: &str,
    exclusive: bool,
) -> Result<(), String> {
    prepare_desktop_on_display_at(
        host,
        DEFAULT_COMPANION_PORT,
        pin,
        cert,
        key,
        permit,
        request_id,
        device_id,
        exclusive,
    )
}

// The Windows and macOS Hosts can retain a disconnected session for 12 seconds.
const DESKTOP_PREPARE_RETRY_LIMIT: Duration = Duration::from_secs(16);
const DESKTOP_PREPARE_REQUEST_LIMIT: Duration = Duration::from_secs(19);
const DESKTOP_PREPARE_POLL_INTERVAL: Duration = Duration::from_millis(350);

fn desktop_prepare_conflict(status: u16, error: &str) -> Option<&'static str> {
    match (status, error) {
        (409, "display_recovering") => Some("display_recovering"),
        (409, "stream_active") => Some("stream_active"),
        (409, "display_preparing") => Some("display_preparing"),
        _ => None,
    }
}

fn retry_prepared_desktop(
    elapsed: Duration,
    conflict: Option<&'static str>,
    retry_same_permit: bool,
) -> bool {
    conflict.is_some()
        && retry_same_permit
        && elapsed.saturating_add(DESKTOP_PREPARE_POLL_INTERVAL) < DESKTOP_PREPARE_RETRY_LIMIT
}

pub fn prepare_desktop_on_display_at(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    permit: &str,
    request_id: &str,
    device_id: &str,
    exclusive: bool,
) -> Result<(), String> {
    if !valid_pin(permit)
        || request_id.len() != 36
        || Uuid::parse_str(request_id).is_err()
        || (!device_id.is_empty() && !desktop_id(device_id))
        || (exclusive && device_id.is_empty())
    {
        return Err("invalid desktop selection".into());
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Selection<'a> {
        exclusive: bool,
        request_id: &'a str,
        access_permit: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        device_id: &'a str,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply {
        #[serde(default)]
        status: String,
        #[serde(default)]
        request_id: String,
        #[serde(default)]
        error: String,
        #[serde(default)]
        retry_same_permit: bool,
    }
    let body = Zeroizing::new(
        serde_json::to_vec(&Selection {
            exclusive,
            request_id,
            access_permit: permit,
            device_id,
        })
        .map_err(|e| e.to_string())?,
    );
    let start = std::time::Instant::now();
    loop {
        let timeout = DESKTOP_PREPARE_REQUEST_LIMIT.saturating_sub(start.elapsed());
        if timeout.is_zero() {
            return Err("Host did not confirm this desktop request".into());
        }
        let (status, response) = pinned_http_call(
            host,
            companion_port,
            pin,
            cert,
            key,
            "/v1/displays/select",
            "application/json",
            Some(&body),
            timeout,
            4096,
        )?;
        let reply = serde_json::from_slice::<Reply>(&response).ok();
        if let Some(reply) = &reply {
            let conflict = desktop_prepare_conflict(status, &reply.error);
            if retry_prepared_desktop(start.elapsed(), conflict, reply.retry_same_permit) {
                std::thread::sleep(DESKTOP_PREPARE_POLL_INTERVAL);
                continue;
            }
            if let Some(reason) = conflict {
                return Err(format!("Host could not prepare the desktop ({status}: {reason})"));
            }
        }
        if status != 200 {
            return Err(format!("Host could not prepare the desktop ({status})"));
        }
        return match reply {
            Some(reply)
                if reply.status == "ready" && reply.request_id.eq_ignore_ascii_case(request_id) =>
            {
                Ok(())
            }
            _ => Err("Host did not confirm this desktop request".into()),
        };
    }
}

pub fn abort_desktop(
    host: &str,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    request_id: &str,
) -> Result<(), String> {
    abort_desktop_at(host, DEFAULT_COMPANION_PORT, pin, cert, key, request_id)
}

pub fn abort_desktop_at(
    host: &str,
    companion_port: u16,
    pin: &str,
    cert: &[u8],
    key: &[u8],
    request_id: &str,
) -> Result<(), String> {
    if request_id.len() != 36 || Uuid::parse_str(request_id).is_err() {
        return Err("invalid desktop lease ID".into());
    }
    let payload =
        serde_json::to_vec(&serde_json::json!({"requestId": request_id, "action": "abort"}))
            .map_err(|e| e.to_string())?;
    let (status, body) = pinned_http_call(
        host,
        companion_port,
        pin,
        cert,
        key,
        "/v1/displays/lease",
        "application/json",
        Some(&payload),
        Duration::from_secs(5),
        4096,
    )?;
    if status != 200 {
        return Err(format!(
            "Host could not release the desktop lease ({status})"
        ));
    }
    let reply: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| "invalid desktop lease reply")?;
    if reply["status"].as_str() != Some("accepted") {
        return Err("Host did not confirm desktop lease release".into());
    }
    Ok(())
}

pub fn start_invite(
    link: &str,
    cert_pem: &[u8],
    key_pem: &[u8],
    pinned_der: &[u8],
) -> Result<TunnelSession, String> {
    let (prefix, fragment) = link
        .split_once("join#")
        .ok_or_else(|| "invalid PiuLink invitation".to_string())?;
    let base = service_base(prefix, false).map_err(|_| "invalid PiuLink invitation".to_string())?;
    let details = parse_access_invite(link).map_err(|_| "invalid PiuLink invitation".to_string())?;
    if details.lan_only {
        return Err("This invitation is for a direct local connection only".into());
    }
    let room = fragment
        .split('.')
        .next()
        .ok_or_else(|| "invalid PiuLink invitation".to_string())?;

    let (client_cert_der, _) = load_pem_identity(cert_pem, key_pem)?;
    let key_str = std::str::from_utf8(key_pem).map_err(|_| "invalid Moonlight identity".to_string())?;
    let signer = RsaPrivateKey::from_pkcs8_pem(key_str)
        .or_else(|_| RsaPrivateKey::from_pkcs1_pem(key_str))
        .map_err(|_| "Moonlight identity must use RSA".to_string())?;

    let client: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let auth_hdr = format!("Bearer {room}");

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PeerIdentity {
        #[serde(with = "b64_bytes")]
        cert: Vec<u8>,
        #[serde(default)]
        public_direct: String,
    }
    let peer: PeerIdentity = client
        .post(&format!("{base}v2/identity"))
        .header("Authorization", &auth_hdr)
        .send_empty()
        .map_err(|_| "could not contact the invitation service".to_string())?
        .into_body()
        .into_with_config()
        .limit(8192)
        .read_json()
        .map_err(|_| "invalid invitation response".to_string())?;

    if !pinned_der.is_empty() && pinned_der != peer.cert.as_slice() {
        return Err("Host certificate differs from the saved pairing".into());
    }
    let (_, parsed_cert) =
        parse_x509_certificate(&peer.cert).map_err(|_| "invalid Host certificate".to_string())?;
    if !details.host_key.is_empty()
        && hex_upper(&Sha256::digest(parsed_cert.public_key().raw)) != details.host_key
    {
        return Err("Host certificate differs from the invitation".into());
    }
    if !details.host_key.is_empty() && peer.public_direct == "disabled" {
        return Err("主机的公网入口未开启。请在被控电脑开启「允许公网直连」，也可以连接到同一局域网后重试".into());
    }
    let host_pub = RsaPublicKey::from_public_key_der(parsed_cert.public_key().raw)
        .map_err(|_| "invalid Host public key".to_string())?;
    if host_pub.size() < 256 {
        return Err("invalid Host public key".into());
    }

    let mut key = Zeroizing::new([0u8; 32]);
    let mut id_bytes = [0u8; 16];
    OsRng.fill_bytes(key.as_mut());
    OsRng.fill_bytes(&mut id_bytes);
    let wrapped = host_pub
        .encrypt(&mut OsRng, Oaep::new::<Sha256>(), key.as_ref())
        .map_err(|_| "encrypt session key failed".to_string())?;
    let request_id = hex_lower(&id_bytes);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock error".to_string())?
        .as_secs();
    let wrapped_b64 = STANDARD.encode(&wrapped);
    let digest = Sha256::digest(
        format!("piulink-punch-v2\n{room}\n{request_id}\n{now}\n{wrapped_b64}").as_bytes(),
    );
    let sig = signer
        .sign(Pkcs1v15Sign::new::<Sha256>(), &digest)
        .map_err(|_| "sign punch request failed".to_string())?;

    let offer = serde_json::to_vec(&serde_json::json!({
        "id": request_id,
        "time": now,
        "wrapped": wrapped_b64,
        "cert": STANDARD.encode(client_cert_der.as_ref()),
        "signature": STANDARD.encode(&sig),
    }))
    .map_err(|e| e.to_string())?;

    #[derive(Deserialize)]
    struct OpenReply {
        ticket: String,
    }
    let reply: OpenReply = client
        .post(&format!("{base}v2/open"))
        .header("Authorization", &auth_hdr)
        .content_type("application/json")
        .send(offer.as_slice())
        .map_err(|err| match err {
            ureq::Error::StatusCode(403) => {
                "主机的公网入口未开启。请在被控电脑开启「允许公网直连」，也可以连接到同一局域网后重试".to_string()
            }
            ureq::Error::StatusCode(404) => {
                "邀请已关闭、已过期或主机离线。请在被控电脑检查邀请状态".to_string()
            }
            ureq::Error::StatusCode(429) => {
                "主机正在建立其他直连，请稍后重试".to_string()
            }
            _ => "could not contact the invitation service".to_string(),
        })?
        .into_body()
        .into_with_config()
        .limit(8192)
        .read_json()
        .map_err(|_| "invalid invitation response".to_string())?;

    let cfg = Config::from_input(
        InputConfig {
            lease: Lease {
                service_base: base,
                lease_id: request_id,
                ticket: reply.ticket,
                transport_key: URL_SAFE_NO_PAD.encode(key.as_ref()),
                source_client_id: "source".into(),
                host_client_id: "host".into(),
                expires_at: None,
            },
            client_id: "source".into(),
            role: Role::Source,
            listen_host: "127.0.0.1".into(),
            forward_host: "127.0.0.1".into(),
            private_companion: false,
            private_file_transfer_port: 0,
            ephemeral_file_port: false,
            reverse_file_target_port: 0,
            tcp_ports: Vec::new(),
            udp_ports: Vec::new(),
            reverse_file_transfer: false,
        },
        true,
        0,
    );

    TunnelSession::start(cfg, None).map_err(|_| {
        if !details.host_key.is_empty() && peer.public_direct == "enabled" {
            "主机报告公网入口已开启，但本次 P2P 打洞未成功。请尝试切换网络，并检查当前网络是否允许 UDP".into()
        } else {
            "本次 P2P 打洞未成功，暂时无法确认主机公网入口状态。请在被控电脑检查「允许公网直连」".into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_legacy_owner_approval_disconnects() {
        for kind in [ErrorKind::UnexpectedEof, ErrorKind::ConnectionReset] {
            assert_eq!(
                owner_approval_wait_failure(kind, Duration::from_millis(23_999)),
                Some("ApprovalInterrupted")
            );
            assert_eq!(
                owner_approval_wait_failure(kind, Duration::from_secs(24)),
                Some("ApprovalTimedOut")
            );
        }
        assert_eq!(
            owner_approval_wait_failure(ErrorKind::TimedOut, OWNER_APPROVAL_RESPONSE_TIMEOUT),
            Some("ApprovalTimedOut")
        );
        assert_eq!(
            owner_approval_wait_failure(ErrorKind::InvalidData, Duration::from_secs(60)),
            None
        );
    }

    fn windows_super_inventory(exclusive: bool) -> serde_json::Value {
        serde_json::json!({"exclusiveDisplay": exclusive, "supportsSessionDisplays": true, "supportsSessionOutputKeys": true,
            "managedVirtualDisplay": {"deviceId": WINDOWS_MANAGED_DISPLAY, "enabled": exclusive}})
    }

    fn windows_super_reply(exclusive: bool) -> serde_json::Value {
        let mut value = serde_json::json!({"createStatus": "managed", "encodedVideo": {"width": 1920, "height": 1200, "fps": 60},
            "outputs": [
                {"key": "a".repeat(64), "name": "Physical", "active": !exclusive, "capture": !exclusive, "virtual": false},
                {"key": "b".repeat(64), "name": "Super Screen", "active": exclusive, "capture": exclusive, "virtual": true},
            ]});
        if !exclusive {
            value["captureDesktop"] = serde_json::json!({"key": "a".repeat(64),
                "current": {"width": 1920,"height": 1200,"fps": 60},
                "modes": [{"width": 1920,"height": 1200,"fps": 60},{"width": 1600,"height": 900,"fps": 60}]});
        }
        value
    }

    #[test]
    fn windows_super_screen_requires_a_managed_target_and_confirmed_topology() {
        assert_eq!(windows_display_capabilities(windows_super_inventory(false).to_string().as_bytes()).unwrap(), (false, true));
        assert!(windows_display_capabilities(br#"{"exclusiveDisplay":false}"#).is_err());
        assert_eq!(windows_display_capabilities(br#"{"exclusiveDisplay":false,"supportsSessionDisplays":true,"supportsSessionOutputKeys":true}"#).unwrap(), (false, false));
        let mut reply = windows_super_reply(true);
        assert!(decode_windows_super_screen(reply.to_string().as_bytes(), true, true).unwrap().enabled);
        reply["outputs"][0]["active"] = serde_json::json!(true);
        assert!(decode_windows_super_screen(reply.to_string().as_bytes(), true, true).is_err());
        let mut reply = windows_super_reply(false);
        reply["encodedVideo"]["width"] = serde_json::json!(1919);
        assert!(decode_windows_super_screen(reply.to_string().as_bytes(), false, false).is_err());
    }

    #[test]
    fn paired_host_uses_reachable_address_after_a_refused_address() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let available = listener.local_addr().unwrap();
        let inactive = SocketAddr::from(([127, 0, 0, 2], available.port()));
        let client = connect_resolved(&[inactive, available], Duration::from_secs(3)).unwrap();
        assert_eq!(client.peer_addr().unwrap(), available);
    }

    #[test]
    fn matching_desktop_alone_does_not_confirm_video_resize() {
        let mode = WindowsDesktopMode { width: 1920, height: 1200, fps: 60 };
        let mut reply = windows_super_reply(false);
        let read = |body: &serde_json::Value| {
            decode_windows_super_screen(body.to_string().as_bytes(), false, false).unwrap()
        };
        assert!(read(&reply).confirms_video_size(mode));
        reply["encodedVideo"]["height"] = 1080.into();
        assert!(!read(&reply).confirms_video_size(mode));
        reply.as_object_mut().unwrap().remove("encodedVideo");
        let legacy = read(&reply);
        assert_eq!(legacy.video.height, 1200);
        assert!(!legacy.confirms_video_size(mode));
    }

    #[test]
    fn windows_automatic_capture_does_not_infer_an_output_from_the_active_topology() {
        let mut reply = windows_super_reply(false);
        reply["outputs"][0]["capture"] = serde_json::json!(false);
        assert_eq!(
            decode_windows_super_screen(reply.to_string().as_bytes(), false, true).err().as_deref(),
            Some(WINDOWS_CAPTURE_UNIDENTIFIED)
        );
    }

    #[test]
    fn desktop_preparation_waits_past_session_grace_only_for_host_approved_conflicts() {
        let at_grace = Duration::from_secs(12);
        for reason in ["stream_active", "display_recovering", "display_preparing"] {
            let conflict = desktop_prepare_conflict(409, reason);
            assert_eq!(conflict, Some(reason));
            assert!(retry_prepared_desktop(at_grace, conflict, true));
            assert!(!retry_prepared_desktop(at_grace, conflict, false));
            assert!(!retry_prepared_desktop(
                DESKTOP_PREPARE_RETRY_LIMIT,
                conflict,
                true,
            ));
        }
        for (status, reason) in [(409, "retained_application"), (403, "stream_active"), (200, "")] {
            assert!(!retry_prepared_desktop(
                at_grace,
                desktop_prepare_conflict(status, reason),
                true,
            ));
        }
    }

    fn mac_live_display_fixture(second: bool, capture_allowed: bool) -> serde_json::Value {
        serde_json::json!({
            "outputs":[
                {"key": "A".repeat(64), "name":"主显示器", "active":true, "virtual":false,
                    "capture":!second, "captureAllowed":true, "removeAllowed":false},
                {"key": "b".repeat(64), "name":"显示器 2", "active":true, "virtual":false,
                    "capture":second, "captureAllowed":capture_allowed, "removeAllowed":false}
            ],
            "virtualCount":null, "createStatus":"unsupported", "virtualDesktop":null, "captureDesktop":null,
            "encodedVideo":{"width":1280,"height":720,"fps":30},
        })
    }

    fn decode_mac_live_fixture(value: &serde_json::Value) -> Result<MacLiveDisplayState, String> {
        MacLiveDisplayState::decode(&serde_json::to_vec(value).unwrap())
    }

    #[test]
    fn mac_capture_response_requires_explicit_capability_unique_keys_and_one_capture() {
        let fixture = mac_live_display_fixture(false, true);
        assert_eq!(decode_mac_live_fixture(&fixture).unwrap().current(), "a".repeat(64));
        let mut windows_like = fixture.clone();
        windows_like["outputs"][0].as_object_mut().unwrap().remove("captureAllowed");
        assert!(decode_mac_live_fixture(&windows_like).is_err());
        let mut duplicate_key = fixture.clone();
        duplicate_key["outputs"][1]["key"] = serde_json::json!("a".repeat(64));
        assert!(decode_mac_live_fixture(&duplicate_key).is_err());
        let mut duplicate_capture = fixture.clone();
        duplicate_capture["outputs"][1]["capture"] = serde_json::json!(true);
        assert!(decode_mac_live_fixture(&duplicate_capture).is_err());
        let mut inactive_capture = fixture;
        inactive_capture["outputs"][0]["active"] = serde_json::json!(false);
        assert!(decode_mac_live_fixture(&inactive_capture).is_err());
    }

    #[test]
    fn mac_capture_checks_selection_and_same_encoded_mode_before_confirming() {
        let before = mac_live_display_fixture(false, true);
        let after = mac_live_display_fixture(true, true);
        let (current, target, unknown) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let reject_capture = |key: Option<&str>| match key {
            None => decode_mac_live_fixture(&before),
            Some(_) => panic!("Unexpected capture mutation for a stale or invalid selection"),
        };
        for selection in [
            (unknown.as_str(), target.as_str()),
            (current.as_str(), current.as_str()),
            (current.as_str(), unknown.as_str()),
        ] {
            assert!(mac_session_display_operation(reject_capture, Some(selection)).is_err());
        }
        assert!(mac_session_display_operation(
            |key| if key.is_none() {
                decode_mac_live_fixture(&mac_live_display_fixture(false, false))
            } else {
                panic!("Attempted disabled capture")
            },
            Some((&current, &target)),
        ).is_err());
        let mut resized = after.clone();
        resized["encodedVideo"]["width"] = serde_json::json!(1920);
        for incorrect in [&before, &resized] {
            assert!(mac_session_display_operation(
                |key| decode_mac_live_fixture(if key.is_some() { incorrect } else { &before }),
                Some((&current, &target)),
            ).is_err());
        }
        let switched = mac_session_display_operation(
            |key| match key {
                None => decode_mac_live_fixture(&before),
                Some(key) => {
                    assert_eq!(key, target);
                    decode_mac_live_fixture(&after)
                }
            },
            Some((&current, &target)),
        ).unwrap();
        assert!(switched.iter().any(|row| row.capture && row.key == target));
    }

    #[test]
    fn mac_capture_rejects_invalid_session_or_address_before_transport() {
        let session = "12345678-1234-1234-1234-123456789abc";
        for (address, id) in [
            ("8.8.8.8", session),
            ("192.168.1.2:48011", session),
            ("public.example", session),
            ("192.168.1.2", "00000000-0000-0000-0000-000000000000"),
            ("192.168.1.2", "12345678123412341234123456789abc"),
        ] {
            let failed = mac_session_displays(address, 48011, "invalid pin", &[], &[], id, "", "");
            assert_eq!(failed.unwrap_err(), "invalid Mac Host session route or selection");
        }
        let failed = mac_session_displays("192.168.1.2", 48011, "invalid pin", &[], &[], session, "", "macos:2");
        assert_eq!(failed.unwrap_err(), "invalid Mac Host session route or selection");
    }

    #[test]
    fn macos_rejections_keep_the_host_status_when_grant_fields_are_null() {
        for status in ["PasswordRequired", "Declined", "InviteRequired"] {
            let body = serde_json::json!({"status": status, "method": null, "launchPermit": null});
            let reply: AccessReply = serde_json::from_value(body).unwrap();
            assert_eq!(reply.status, status);
            assert_eq!(reply.method, None);
            assert_eq!(reply.launch_permit, None);
        }
    }

    #[test]
    fn windows_authorization_accepts_pascal_case_and_omitted_rejection_fields() {
        let permit = "A".repeat(64);
        let body = serde_json::json!({"Status": "Authorized", "Method": "owner", "LaunchPermit": permit});
        let reply: AccessReply = serde_json::from_value(body).unwrap();
        assert_eq!(reply.status, "Authorized");
        assert_eq!(reply.method.as_deref(), Some("owner"));
        assert_eq!(reply.launch_permit.as_deref(), Some(permit.as_str()));

        let reply: AccessReply = serde_json::from_str(r#"{"Status":"PasswordRequired"}"#).unwrap();
        assert_eq!(reply.status, "PasswordRequired");
        assert_eq!(reply.method, None);
        assert_eq!(reply.launch_permit, None);
    }

    #[test]
    fn parses_active_windows_and_mac_outputs_and_inactive_super_screen() {
        let inventory = decode_display_inventory(br#"{
            "exclusiveDisplay": false,
            "managedVirtualDisplay": {"deviceId":"2be77985-808d-4ab4-8d1a-4428aa45642c","enabled":true},
            "displays":[
                {"deviceId":"2be77985-808d-4ab4-8d1a-4428aa45642c","name":"Super Screen","isVirtual":true,"width":null,"height":null,"refreshRate":null,"bounds":null},
                {"deviceId":"{12345678-1234-1234-1234-123456789abc}","name":"Main","width":1600,"height":900,"refreshRate":60.0,"bounds":{"width":1600,"height":900}},
                {"deviceId":"macos:12","width":1440,"height":900,"isSelected":true},
                {"deviceId":"a2345678-1234-1234-1234-123456789abc","width":null,"height":null,"refreshRate":null,"bounds":null}
            ]
        }"#).unwrap();
        assert_eq!(inventory.selected_device_id, "macos:12");
        assert_eq!(inventory.displays.len(), 3);
        assert!(inventory.displays[0].managed_virtual);
        assert_eq!(inventory.displays[0].width, 0);
        assert_eq!(inventory.displays[1].refresh_rate, 60.0);
        assert_eq!(inventory.displays[2].width, 1440);
    }

    #[test]
    fn pinned_requests_use_the_exact_custom_port_and_preserve_lease_id() {
        use std::io::BufRead;

        let host = rcgen::generate_simple_self_signed(vec!["piulink".into()]).unwrap();
        let client = rcgen::generate_simple_self_signed(vec!["client".into()]).unwrap();
        let pin = certificate_pin(host.cert.der().as_ref()).unwrap();
        let mut client_roots = rustls::RootCertStore::empty();
        client_roots.add(client.cert.der().clone()).unwrap();
        let authenticator = rustls::server::WebPkiClientVerifier::builder(Arc::new(client_roots))
            .build()
            .unwrap();
        let server_config = rustls::ServerConfig::builder()
            .with_client_cert_verifier(authenticator)
            .with_single_cert(
                vec![host.cert.der().clone()],
                PrivateKeyDer::try_from(host.signing_key.serialize_der()).unwrap(),
            )
            .unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(server_config);
        let request_id = "12345678-1234-1234-1234-123456789abc";
        let peer = std::thread::spawn(move || {
            let inventory = r#"{"exclusiveDisplay":false,"displays":[{"deviceId":"macos:12","width":1920,"height":1080}]}"#.to_string();
            let ready = format!(r#"{{"status":"ready","requestId":"{request_id}"}}"#);
            let info = format!(
                r#"<root status_code="200"><uniqueid>{request_id}</uniqueid><PiuLinkCompanionPort>{port}</PiuLinkCompanionPort></root>"#
            );
            let mut resized = windows_super_reply(false);
            resized["captureDesktop"]["current"] = serde_json::json!({"width": 1600, "height": 900, "fps": 60});
            resized["encodedVideo"] = resized["captureDesktop"]["current"].clone();
            let replies = [
                ("GET /serverinfo?uniqueid=0123456789ABCDEF HTTP/1.1", "200 OK", info),
                ("GET /v1/displays HTTP/1.1", "200 OK", inventory),
                (
                    "POST /v1/displays/select HTTP/1.1",
                    "409 Conflict",
                    r#"{"error":"stream_active","retrySamePermit":true}"#.to_string(),
                ),
                ("POST /v1/displays/select HTTP/1.1", "200 OK", ready),
                (
                    "POST /v1/displays/lease HTTP/1.1",
                    "200 OK",
                    r#"{"status":"accepted"}"#.to_string(),
                ),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(false).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", windows_super_reply(false).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", windows_super_reply(true).to_string()),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(true).to_string()),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(true).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", windows_super_reply(true).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", windows_super_reply(false).to_string()),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(false).to_string()),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(false).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", windows_super_reply(false).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", resized.to_string()),
                ("GET /v1/displays HTTP/1.1", "200 OK", windows_super_inventory(false).to_string()),
                ("POST /v1/displays/session HTTP/1.1", "200 OK", resized.to_string()),
            ];
            let mut windows_actions = ["list", "enter-super-screen", "list", "exit-super-screen", "list", "resize-display-stream", "list"].into_iter();
            for (expected, status, reply) in replies {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let tls = StreamOwned::new(
                    rustls::ServerConnection::new(config.clone()).unwrap(),
                    socket,
                );
                let mut input = BufReader::new(tls);
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), expected);
                let mut host_header = false;
                let mut len = 0;
                loop {
                    line.clear();
                    assert!(input.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Host: ") {
                        assert_eq!(value.trim_end(), format!("127.0.0.1:{port}"));
                        host_header = true;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        len = value.trim().parse::<usize>().unwrap();
                    }
                }
                assert!(host_header);
                if len != 0 {
                    let mut body = vec![0; len];
                    input.read_exact(&mut body).unwrap();
                    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    if expected.contains("/session ") {
                        assert_eq!(json["sessionId"], request_id);
                        let action = windows_actions.next().unwrap();
                        assert_eq!(json["action"], action);
                        if action == "enter-super-screen" {
                            assert_eq!(json["key"], WINDOWS_MANAGED_DISPLAY);
                        } else if action == "resize-display-stream" {
                            assert_eq!(json["key"], "a".repeat(64));
                            assert_eq!(json["width"], 1600);
                            assert_eq!(json["height"], 900);
                            assert_eq!(json["fps"], 60);
                        } else {
                            assert!(json.get("key").is_none());
                        }
                    } else if expected.contains("select") {
                        assert_eq!(json["requestId"], request_id);
                        assert_eq!(json["deviceId"], "macos:12");
                        assert_eq!(json["accessPermit"], "A".repeat(64));
                    } else {
                        assert_eq!(json["requestId"], request_id);
                        assert_eq!(json["action"], "abort");
                    }
                }
                write!(
                    input.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
                input.get_mut().conn.send_close_notify();
                input.get_mut().flush().unwrap();
            }

            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut opcode = [0u8; 1];
            socket.read_exact(&mut opcode).unwrap();
            assert_eq!(opcode, [1]);
            let mut tls = StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), socket);
            let challenge = serde_json::to_vec(&serde_json::json!({"Nonce": "B".repeat(64)})).unwrap();
            tls.write_all(&(challenge.len() as u32).to_be_bytes()).unwrap();
            tls.write_all(&challenge).unwrap();
            tls.flush().unwrap();
            let proof: serde_json::Value = read_access_msg(&mut tls).unwrap();
            assert_eq!(proof["directAddress"], false);
            assert_eq!(proof["invitation"], STANDARD.encode([0xCC; 32]));
            let reply = serde_json::to_vec(&serde_json::json!({
                "Status": "Authorized", "Method": "once", "LaunchPermit": "A".repeat(64),
            })).unwrap();
            tls.write_all(&(reply.len() as u32).to_be_bytes()).unwrap();
            tls.write_all(&reply).unwrap();
            tls.flush().unwrap();

            // A pinned client rejects a mismatch during TLS before sending serverinfo.
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut tls = rustls::ServerConnection::new(config).unwrap();
            assert!(tls.complete_io(&mut socket).is_err());
        });
        let cert = client.cert.pem();
        let key = client.signing_key.serialize_pem();
        let (cert, key) = (cert.as_bytes(), key.as_bytes());
        let info = read_pinned_server_info("127.0.0.1", port, &pin, cert, key).unwrap();
        assert!(info.contains(&format!(
            "<PiuLinkCompanionPort>{port}</PiuLinkCompanionPort>"
        )));
        assert_eq!(
            read_display_inventory_at("127.0.0.1", port, &pin, cert, key)
                .unwrap()
                .displays[0]
                .device_id,
            "macos:12"
        );
        prepare_desktop_on_display_at(
            "127.0.0.1",
            port,
            &pin,
            cert,
            key,
            &"A".repeat(64),
            request_id,
            "macos:12",
            false,
        )
        .unwrap();
        abort_desktop_at("127.0.0.1", port, &pin, cert, key, request_id).unwrap();
        // Production restricts mutation to a private LAN or local P2P tunnel loopback.
        let enter = || Some(WindowsDisplayChange::SuperScreen(true));
        assert!(windows_super_screen("8.8.8.8", port, &pin, cert, key, request_id, enter()).is_err());
        let switched = windows_super_screen("127.0.0.1", port, &pin, cert, key, request_id, enter()).unwrap();
        assert!(switched.enabled && switched.virtual_capture);
        assert_eq!(switched.video.width, 1920);
        let restored = windows_super_screen_on_route("127.0.0.1", port, &pin, cert, key, request_id,
            Some(WindowsDisplayChange::SuperScreen(false))).unwrap();
        assert!(!restored.enabled && !restored.virtual_capture);
        let mode = WindowsDesktopMode { width: 1600, height: 900, fps: 60 };
        let resized = windows_super_screen_on_route("127.0.0.1", port, &pin, cert, key, request_id,
            Some(WindowsDisplayChange::PhysicalMode { key: &"a".repeat(64), mode })).unwrap();
        assert_eq!(resized.video.width, 1600);
        let stale = windows_super_screen_on_route("127.0.0.1", port, &pin, cert, key, request_id,
            Some(WindowsDisplayChange::PhysicalMode { key: &"c".repeat(64), mode }));
        assert_eq!(stale.err().as_deref(), Some("The selected display mode is no longer available"));
        let grant = authorize_device_at(
            "127.0.0.1", port, &pin, cert, key, &[1, 2, 3],
            |transcript| {
                assert!(transcript.starts_with(format!("piulink-device-access-v1\n{pin}\n").as_bytes()));
                Ok(vec![4, 5, 6])
            },
            "PiuLink test", "", &"C".repeat(64), true,
        ).unwrap();
        assert_eq!(grant.permit, "A".repeat(64));
        assert_eq!(grant.certificate, host.cert.der().as_ref());
        assert!(read_pinned_server_info("127.0.0.1", port, &"0".repeat(64), cert, key).is_err());
        peer.join().unwrap();
        let unavailable = authorize_device_at(
            "127.0.0.1", port, &pin, cert, key, &[1, 2, 3],
            |_| panic!("a closed authorization port must not request a signature"),
            "PiuLink test", "", "", false,
        );
        assert_eq!(unavailable.err().as_deref(), Some("device_access_unreachable"));
        assert!(connect_tcp("127.0.0.1", 0, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn validates_desktop_framing_and_rejects_ambiguous_routes() {
        assert_eq!(
            decode_desktop_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", 2).unwrap(),
            (200, b"{}".to_vec())
        );
        assert!(
            decode_desktop_response(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}", 4).is_err()
        );
        assert!(decode_desktop_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            4
        )
        .is_err());
        assert!(decode_display_inventory(br#"{"exclusiveDisplay":false,"displays":[{"deviceId":"macos:12"},{"deviceId":"macos:12"}]}"#).is_err());
        assert!(!desktop_id("macos:012"));
    }

    #[test]
    fn parses_legacy_and_extended_access_invites() {
        let room = "a".repeat(64);
        let id = "12345678-1234-1234-1234-123456789abc";
        let short = format!("https://atipiu.org:8443/piulink/join#{room}.{id}");
        let parsed = parse_access_invite(&short).unwrap();
        assert_eq!(parsed.host_id, id);
        assert!(parsed.host_key.is_empty());
        assert!(!parsed.lan_only);

        let key = "B".repeat(64);
        let secret = "C".repeat(64);
        let full = format!("https://atipiu.org:8443/piulink/join#{room}.{id}.{key}.{secret}.192.168.1.8~100.70.102.126");
        let parsed2 = parse_access_invite(&full).unwrap();
        assert_eq!(parsed2.host_key, key);
        assert_eq!(parsed2.secret, secret);
        assert_eq!(parsed2.hints, "192.168.1.8~100.70.102.126");
        assert!(!parsed2.lan_only);
    }

    #[test]
    fn extended_invite_addresses_keep_exact_ports_and_require_lan() {
        let room = "a".repeat(64);
        let key = "B".repeat(64);
        let secret = "C".repeat(64);
        let prefix = format!("https://atipiu.org:8443/piulink/join#{room}.12345678-1234-1234-1234-123456789abc.{key}.{secret}.");
        let hints = "192.168.1.8:45691~[fd00::8]:65514~100.70.102.126:1024~fd00::14";
        let invite = format!("{prefix}{hints}");
        let parsed = parse_access_invite(&invite).unwrap();
        assert_eq!(parsed.hints, hints);
        assert!(parsed.lan_only);
        assert_eq!(
            start_invite(&invite, b"", b"", b"").err().as_deref(),
            Some("This invitation is for a direct local connection only")
        );

        for hint in [
            "127.0.0.1:45691",
            "8.8.8.8:45691",
            "192.168.1.8:1023",
            "192.168.1.8:65515",
            "192.168.1.8:+45691",
            "192.168.1.8:45691/other",
            "192.168.1.8:45691~",
            "[fc00::8%0]:45691",
            "[2001:db8::8]:45691",
            "[::ffff:192.168.1.8]:45691",
            "[fd00::8]",
            "192.168.1.8~192.168.1.9~192.168.1.10~[fd00::8]:45691~192.168.1.12",
        ] {
            assert!(parse_access_invite(&format!("{prefix}{hint}")).is_err(), "{hint}");
        }
    }

    #[test]
    fn read_access_pin_at_uses_supplied_companion_port() {
        use std::{io::Read as _, net::TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected = "A".repeat(64);
        let reply = expected.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut op = [0u8; 1];
            stream.read_exact(&mut op).unwrap();
            assert_eq!(op[0], 2);
            stream.write_all(reply.as_bytes()).unwrap();
        });
        assert_eq!(read_access_pin_at("127.0.0.1", port).unwrap(), expected);
        server.join().unwrap();
    }
}
