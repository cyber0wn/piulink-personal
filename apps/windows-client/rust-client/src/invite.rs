use crate::{
    devices::{DirectInviteError, Endpoint, Invite},
    native_files::FileRoute,
    native_session::identity::{invite_credentials, InviteCredentials},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rand::{rngs::OsRng, RngCore};
use rsa::{
    pkcs1::DecodeRsaPrivateKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey},
    traits::PublicKeyParts,
    Oaep, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, TryLockError, Weak,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

mod native;

const CANCELLED: &str = "操作已取消。";
const DIRECTORY_TIMEOUT: Duration = Duration::from_secs(6);
const DIRECTORY_LIMIT: u64 = 4096;

pub(crate) struct Route {
    address: String,
    host_id: Uuid,
    host_key: Option<String>,
    access_secret: Option<Zeroizing<String>>,
    tunnel: Option<Arc<native::Tunnel>>,
}

impl Route {
    pub(crate) fn address(&self) -> &str {
        &self.address
    }

    pub(crate) fn host_id(&self) -> Uuid {
        self.host_id
    }

    pub(crate) fn host_key(&self) -> Option<&str> {
        self.host_key.as_deref()
    }

    pub(crate) fn access_secret(&self) -> Option<&str> {
        self.access_secret.as_deref().map(String::as_str)
    }

    pub(crate) fn forwarded_companion_port(&self) -> Option<u16> {
        self.tunnel.as_ref().map(|_| crate::native_session::COMPANION_PORT)
    }

    pub(crate) fn file_route(&self) -> Option<FileRoute> {
        self.tunnel.as_ref().and_then(|tunnel| tunnel.file_route())
    }
}

struct Active {
    invite_digest: [u8; 32],
    tunnel: Weak<native::Tunnel>,
}

/// 解析 RustDesk 风格的 9 位设备 ID 与密码输入
/// 支持格式：
/// 1. "id:384912605:密码" 或 "id:384912605:密码@https://example.com/piulink/"
/// 2. "384 912 605 / 密码" 或直接粘贴 Host 复制的多行文本（"设备 ID: ...\n临时密码: ..."）
/// 参数：raw - 原始输入文本
/// 返回：解析后的 (9位ID, 密码, 可选服务地址)
pub(crate) fn parse_device_id_input(raw: &str) -> Option<(String, String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("/piulink/join#") {
        return None;
    }

    // 1. 解析协议前缀格式 id:<9位ID>:<密码>[@<serviceBase>]
    if let Some(rest) = trimmed.strip_prefix("id:") {
        let (cred_part, svc_part) = match rest.split_once('@') {
            Some((c, s)) => (c, Some(s.trim().to_owned()).filter(|v| !v.is_empty())),
            None => (rest, None),
        };
        let (id_raw, pwd_raw) = cred_part.split_once(':')?;
        let id = piulink_tunnel::device_id::normalize_device_id(id_raw).ok()?;
        let pwd = pwd_raw.trim().to_owned();
        if pwd.is_empty() {
            return None;
        }
        return Some((id, pwd, svc_part));
    }

    // 2. 解析 Host 一键复制的多行文本格式（设备 ID + 密码）
    if trimmed.contains('\n') {
        let mut found_id: Option<String> = None;
        let mut found_pwd: Option<String> = None;
        for line in trimmed.lines() {
            let l = line.trim();
            if let Some((_, val)) = l.split_once(':').or_else(|| l.split_once('：')) {
                let v = val.trim();
                if found_id.is_none() {
                    if let Ok(id) = piulink_tunnel::device_id::normalize_device_id(v) {
                        found_id = Some(id);
                        continue;
                    }
                }
                if found_pwd.is_none() && (l.contains("密码") || l.to_ascii_lowercase().contains("pass")) && !v.is_empty() {
                    found_pwd = Some(v.to_owned());
                }
            }
        }
        if let (Some(id), Some(pwd)) = (found_id, found_pwd) {
            return Some((id, pwd, None));
        }
    }

    None
}

/// 通过 9 位设备 ID 与密码向自建信令服务解析目标 Host，再自动完成局域网/P2P/云端中继建连
/// 参数：device_id - 9 位设备 ID；password - 固定或临时密码；service_base - 可选信令服务地址；cached - 缓存地址；cancelled - 取消标志
/// 返回：已就绪的连接 Route
pub(crate) fn resolve_by_device_id(
    device_id: &str,
    password: &str,
    service_base: Option<&str>,
    cached: &str,
    cancelled: &AtomicBool,
) -> Result<Route, String> {
    check(cancelled)?;
    // 1. 读取自建信令服务地址（优先使用显式参数，其次读取环境变量 PIULINK_SERVICE_BASE，最后回退默认地址）
    let env_base = std::env::var("PIULINK_SERVICE_BASE").ok();
    let base = service_base
        .or(env_base.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(piulink_tunnel::ice::DEFAULT_SERVICE);

    // 2. 向服务端提交 9 位 ID 与双模式密码摘要完成鉴权并换取 room 与 hostId
    let resolved = piulink_tunnel::device_id::resolve_device(base, device_id, password)?;
    check(cancelled)?;

    // 3. 将解析结果组装为内部标准邀请链接并复用局域网直连 -> P2P 打洞 -> 令牌中继全链路
    let synthetic_link = format!("{base}join#{}.{}", resolved.room, resolved.host_id);
    resolve(&synthetic_link, cached, cancelled)
}

pub(crate) fn resolve(link: &str, cached: &str, cancelled: &AtomicBool) -> Result<Route, String> {
    if let Some((device_id, password, service_base)) = parse_device_id_input(link) {
        return resolve_by_device_id(
            &device_id,
            &password,
            service_base.as_deref(),
            cached,
            cancelled,
        );
    }
    static ACTIVE: OnceLock<Mutex<HashMap<Uuid, Active>>> = OnceLock::new();
    let invite = Invite::parse(link)?;
    let invite_digest = Sha256::digest(link.trim().as_bytes()).into();
    let active = ACTIVE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut active = loop {
        check(cancelled)?;
        match active.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(50)),
            Err(TryLockError::Poisoned(_)) => return Err("无法读取邀请连接状态。".into()),
        }
    };
    active.retain(|_, item| item.tunnel.strong_count() != 0);
    if let Some((live, digest)) = active
        .get(&invite.host_id)
        .and_then(|entry| Some((entry.tunnel.upgrade()?, entry.invite_digest)))
        .filter(|(tunnel, _)| tunnel.is_live())
    {
        if digest != invite_digest {
            return Err("此设备的另一条邀请仍在使用。请先关闭原来的串流或文件传输。".into());
        }
        return Ok(make_route(&invite, format!("{}:{}", live.address(), crate::devices::DEFAULT_PORT), Some(live)));
    }

    match invite.resolve_direct(cached, cancelled) {
        Ok(endpoint) => return Ok(make_route(&invite, endpoint.moonlight_target(), None)),
        Err(DirectInviteError::Invalid(message)) => return Err(message),
        Err(DirectInviteError::Unavailable) => {}
    }
    let tunnel = Arc::new(connect(&invite, cancelled)?);
    let address = format!("{}:{}", tunnel.address(), crate::devices::DEFAULT_PORT);
    active.insert(
        invite.host_id,
        Active {
            invite_digest,
            tunnel: Arc::downgrade(&tunnel),
        },
    );
    Ok(make_route(&invite, address, Some(tunnel)))
}

fn make_route(invite: &Invite<'_>, address: String, tunnel: Option<Arc<native::Tunnel>>) -> Route {
    Route {
        address,
        host_id: invite.host_id,
        host_key: invite.host_key.map(str::to_owned),
        access_secret: invite
            .access_secret
            .map(|secret| Zeroizing::new(secret.to_owned())),
        tunnel,
    }
}

fn check(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeerInfo {
    cert: String,
    public_direct: Option<String>,
}

#[derive(Serialize)]
struct Offer<'a> {
    id: &'a str,
    time: i64,
    wrapped: String,
    cert: String,
    signature: String,
}

#[derive(Deserialize)]
struct Opened {
    ticket: String,
}

fn request<T: DeserializeOwned>(
    invite: &Invite<'_>,
    action: &str,
    body: Option<&Offer<'_>>,
    cancelled: &AtomicBool,
) -> Result<T, String> {
    check(cancelled)?;
    let client: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(DIRECTORY_TIMEOUT))
        .build()
        .into();
    let header = Zeroizing::new(format!("Bearer {}", invite.room));
    let mut header =
        ureq::http::HeaderValue::from_str(&header).map_err(|_| "邀请凭据无效。".to_owned())?;
    header.set_sensitive(true);
    let req = client
        .post(format!("{}v2/{action}", invite.service_base()))
        .header("Authorization", header);
    let response = if let Some(body) = body {
        req.send_json(body)
    } else {
        req.send_empty()
    };
    check(cancelled)?;
    let reply = match response {
        Ok(reply) if reply.status().is_success() => reply,
        Err(ureq::Error::StatusCode(403)) => {
            return Err(
                "主机的公网入口未开启。请在对方电脑上开启「允许公网直连」，或在同一局域网重试。"
                    .into(),
            );
        }
        Err(ureq::Error::StatusCode(404)) => {
            return Err("邀请已关闭、已过期或主机离线。请在被控电脑检查邀请状态。".into());
        }
        Err(ureq::Error::StatusCode(429)) => {
            return Err("主机正在建立其他直连，请稍后重试。".into());
        }
        Err(ureq::Error::StatusCode(_)) | Ok(_) => {
            return Err("邀请服务暂时无法处理这次跨网连接。请稍后再试。".into());
        }
        Err(_) => return Err("暂时无法访问邀请服务。请检查本机网络，然后重试。".into()),
    };
    reply
        .into_body()
        .into_with_config()
        .limit(DIRECTORY_LIMIT)
        .read_json()
        .map_err(|_| "邀请服务返回了无效的直连信息。".into())
}

fn connect(invite: &Invite<'_>, cancelled: &AtomicBool) -> Result<native::Tunnel, String> {
    let peer: PeerInfo = request(invite, "identity", None, cancelled)?;
    let public_direct = invite.host_key.and(peer.public_direct.as_deref());
    if public_direct == Some("disabled") {
        return Err(
            "主机的公网入口未开启。请在对方电脑上开启「允许公网直连」，或在同一局域网重试。".into(),
        );
    }
    let id_text = invite.host_id.to_string();
    let identity = invite_credentials(&id_text, cancelled)?;
    let peer_key = validate_peer(
        &peer.cert,
        invite.host_key,
        identity.pin.as_ref().map(AsRef::as_ref),
    )?;
    let id = Uuid::new_v4().simple().to_string();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "本机时间无效，无法建立邀请连接。".to_owned())?
        .as_secs() as i64;
    let mut secret = Zeroizing::new([0u8; 32]);
    OsRng
        .try_fill_bytes(secret.as_mut())
        .map_err(|_| "无法生成直连会话密钥。".to_owned())?;
    let offer = create_offer(invite.room, &id, timestamp, &peer_key, &identity, &secret)?;
    let reply: Opened = request(invite, "open", Some(&offer), cancelled)?;
    let ticket = Zeroizing::new(reply.ticket);
    if ticket.len() != 64 || !ticket.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("邀请服务返回了无效的直连票据。".into());
    }
    let address = loopback_for_host(invite.host_id);
    let route = native::Tunnel::start(
        &invite.service_base(),
        &id,
        &ticket,
        &secret,
        address,
        cancelled,
    )
    .map_err(|failure| -> String { match failure {
        native::Failure::Cancelled => CANCELLED.into(),
        native::Failure::Negotiation if public_direct == Some("enabled") => {
            "主机报告公网入口已开启，但本次 P2P 打洞未成功。请检查当前网络是否允许 UDP，或切换网络重试。".into()
        }
        native::Failure::Negotiation => {
            "本次 P2P 打洞未成功。请检查对方电脑的「允许公网直连」，或切换网络重试。".into()
        }
    } })?;
    check(cancelled)?;
    let endpoint = Endpoint {
        host: IpAddr::V4(address).to_string(),
        port: crate::devices::DEFAULT_PORT,
    };
    let verified = invite.verify_route(&endpoint);
    check(cancelled)?;
    if !verified || !route.is_live() {
        return Err("直连通道已建立，但未能确认通道里的主机。请使用对方电脑当前的邀请。".into());
    }
    Ok(route)
}

fn validate_peer(
    cert: &str,
    host_key: Option<&str>,
    prior_pin: Option<&[u8]>,
) -> Result<RsaPublicKey, String> {
    use x509_parser::parse_x509_certificate;
    let invalid = || "邀请服务提供的主机证书无效。".to_owned();
    let der = STANDARD.decode(cert).map_err(|_| invalid())?;
    if prior_pin.is_some_and(|previous| !bool::from(previous.ct_eq(&der))) {
        return Err("邀请服务返回的主机证书与已保存的配对不符。".into());
    }
    let (rest, certificate) = parse_x509_certificate(&der).map_err(|_| invalid())?;
    if !rest.is_empty() {
        return Err(invalid());
    }
    let spki = certificate.public_key().raw;
    let digest = Sha256::digest(spki);
    if host_key
        .is_some_and(|key| !bool::from(format!("{digest:X}").as_bytes().ct_eq(key.as_bytes())))
    {
        return Err("邀请服务返回的主机证书与邀请中的主机标识不符。".into());
    }
    let key = RsaPublicKey::from_public_key_der(spki).map_err(|_| invalid())?;
    if !(2048..=4096).contains(&key.n().bits()) {
        return Err(invalid());
    }
    Ok(key)
}

fn create_offer<'a>(
    room: &str,
    id: &'a str,
    time: i64,
    peer_key: &RsaPublicKey,
    identity: &InviteCredentials,
    secret: &[u8; 32],
) -> Result<Offer<'a>, String> {
    let invalid = || "本机串流证书无法签署邀请请求。".to_owned();
    let cert = rustls_pemfile::certs(&mut identity.certificate.as_slice())
        .next()
        .ok_or_else(invalid)?
        .map_err(|_| invalid())?;
    let key = rustls_pemfile::private_key(&mut identity.private_key.as_slice())
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let key = match key {
        rustls::pki_types::PrivateKeyDer::Pkcs1(key) => {
            RsaPrivateKey::from_pkcs1_der(key.secret_pkcs1_der()).map_err(|_| invalid())?
        }
        rustls::pki_types::PrivateKeyDer::Pkcs8(key) => {
            RsaPrivateKey::from_pkcs8_der(key.secret_pkcs8_der()).map_err(|_| invalid())?
        }
        _ => return Err(invalid()),
    };
    let wrapped = peer_key
        .encrypt(&mut OsRng, Oaep::new::<Sha256>(), secret)
        .map_err(|_| "无法用主机证书加密邀请请求。".to_owned())?;
    let wrapped = STANDARD.encode(wrapped);
    let transcript = Zeroizing::new(format!("piulink-punch-v2\n{room}\n{id}\n{time}\n{wrapped}"));
    let signature = key
        .sign(
            Pkcs1v15Sign::new::<Sha256>(),
            &Sha256::digest(transcript.as_bytes()),
        )
        .map_err(|_| invalid())?;
    Ok(Offer {
        id,
        time,
        wrapped,
        cert: STANDARD.encode(cert),
        signature: STANDARD.encode(signature),
    })
}

fn loopback_for_host(host_id: Uuid) -> Ipv4Addr {
    let tag = Sha256::digest(host_id.to_string());
    Ipv4Addr::new(127, 1 + tag[0] % 254, tag[1], 1 + tag[2] % 254)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_session::identity::synthetic_credentials;

    #[test]
    fn cert_bound_invitation_signs_and_wraps_the_lease_secret() {
        let identity = synthetic_credentials().expect("in-memory RSA identity");
        let certificate = rustls_pemfile::certs(&mut identity.certificate.as_slice())
            .next()
            .unwrap()
            .unwrap();
        let encoded = STANDARD.encode(certificate.as_ref());
        let (_, parsed) = x509_parser::parse_x509_certificate(certificate.as_ref()).unwrap();
        let fingerprint = format!("{:X}", Sha256::digest(parsed.public_key().raw));
        let peer = validate_peer(&encoded, Some(&fingerprint), Some(certificate.as_ref())).unwrap();
        assert!(validate_peer(&encoded, Some(&"F".repeat(64)), None).is_err());
        assert!(validate_peer(&encoded, Some(&fingerprint), Some(b"other host")).is_err());
        let room = "a".repeat(64);
        let id = "023e8381d2894c01ac62bf29a49351e0";
        let secret = [0x3a; 32];
        let signed = create_offer(&room, id, 123, &peer, &identity, &secret).unwrap();
        let transcript = format!("piulink-punch-v2\n{room}\n{id}\n123\n{}", signed.wrapped);
        let wrapped = STANDARD.decode(signed.wrapped).unwrap();
        let signature = STANDARD.decode(signed.signature).unwrap();
        peer.verify(
            Pkcs1v15Sign::new::<Sha256>(),
            &Sha256::digest(transcript),
            &signature,
        )
        .unwrap();
        let key = rustls_pemfile::private_key(&mut identity.private_key.as_slice())
            .unwrap()
            .unwrap();
        let rsa = RsaPrivateKey::from_pkcs8_der(key.secret_der()).unwrap();
        assert_eq!(
            rsa.decrypt(Oaep::new::<Sha256>(), &wrapped).unwrap(),
            secret
        );
    }
}
