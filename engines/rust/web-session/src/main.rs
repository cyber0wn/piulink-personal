// The tray starts this process in the interactive Windows user's session. Closing
// its stdin ends capture, releases held input, and closes the peer connection.
mod desktop;
mod presentation;

use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, watch};
use url::Url;
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::udp_network::{EphemeralUDP, UDPNetwork};
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;

use crate::desktop::{DesktopInput, InputSink};
use crate::presentation::{presentation_api, PresentationSession};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Description {
    #[serde(default)]
    sdp: String,
    #[serde(default)]
    mac: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Signal {
    #[serde(default)]
    action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(default)]
    description: Description,
}

#[derive(Clone, Default, Deserialize)]
pub struct Decision {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub allow: bool,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone)]
struct DirectoryClient {
    base: String,
    owner: String,
    agent: ureq::Agent,
}

impl DirectoryClient {
    fn new(base: String, owner: String, timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Self {
            base,
            owner,
            agent: config.into(),
        }
    }

    async fn post(&self, q: Signal) -> Result<Signal, String> {
        let url = format!("{}web/v1/host", self.base);
        let owner = self.owner.clone();
        let agent = self.agent.clone();
        tokio::task::spawn_blocking(move || {
            let body = serde_json::to_vec(&q).map_err(|e| e.to_string())?;
            let resp = agent
                .post(&url)
                .header("Authorization", &format!("Bearer {owner}"))
                .header("Content-Type", "application/json")
                .send(&body[..])
                .map_err(|_| "无法连接打洞服务".to_string())?;
            let code = resp.status().as_u16();
            if code == 204 {
                return Ok(Signal::default());
            }
            if code != 200 {
                return Err(format!("打洞服务 HTTP {code}，请确认服务已支持网页访问"));
            }
            let mut limited = Vec::new();
            resp.into_body()
                .into_reader()
                .take(32_768)
                .read_to_end(&mut limited)
                .map_err(|e| e.to_string())?;
            serde_json::from_slice(&limited).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn check_presentation(&self) -> Result<(), String> {
        let url = format!("{}web", self.base);
        let agent = self.agent.clone();
        tokio::task::spawn_blocking(move || {
            let resp = agent
                .head(&url)
                .call()
                .map_err(|_| "无法连接网页演示服务".to_string())?;
            let ok_header = resp
                .headers()
                .get("X-PiuLink-Presentation")
                .and_then(|v| v.to_str().ok())
                == Some("1");
            if resp.status().as_u16() != 200 || !ok_header {
                return Err("当前网页服务还未支持远程演示".to_string());
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    if s.len() % 2 != 0 {
        return Err(());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16).ok_or(())?;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or(())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

fn proof(key: &[u8], role: &str, id: &str, sdp: &str) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC key");
    mac.update(format!("piulink-web-1\n{role}\n{id}\n{sdp}").as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub fn notify(kind: &str, value: &str) {
    let msg = serde_json::json!({ "type": kind, "value": value });
    println!("{msg}");
}

async fn run_session(
    mut cancel_rx: watch::Receiver<bool>,
    base: String,
    presentation: bool,
    mut decisions: mpsc::Receiver<Decision>,
) -> Result<(), String> {
    let parsed = Url::parse(&base).map_err(|_| "打洞服务地址无效".to_string())?;
    if parsed.scheme() != "https"
        || parsed.host_str().unwrap_or("").is_empty()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/piulink/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("打洞服务地址无效".to_string());
    }

    let mut owner = [0u8; 32];
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut owner);
    rand::thread_rng().fill_bytes(&mut key);

    let owner_hex = hex_encode(&owner);
    let dir = DirectoryClient::new(base.clone(), owner_hex.clone(), Duration::from_secs(6));
    if presentation {
        dir.check_presentation().await?;
    }

    let room = Sha256::digest(format!("piulink-web-room\n{owner_hex}").as_bytes());
    let until = Instant::now() + Duration::from_secs(600);
    let mut first = true;
    let suffix = if presentation { ".present" } else { "" };
    let mut rejected = false;

    let res = async {
        while Instant::now() < until {
            match dir
                .post(Signal {
                    action: "poll".into(),
                    ..Default::default()
                })
                .await
            {
                Err(e) => {
                    if first {
                        return Err(e);
                    }
                }
                Ok(reply) => {
                    if first {
                        notify(
                            "ready",
                            &format!(
                                "{base}web#{}.{}{suffix}",
                                hex_encode(&room),
                                hex_encode(&key)
                            ),
                        );
                        first = false;
                    }
                    if reply.action == "offer" {
                        let expected = proof(
                            &key,
                            &format!("offer{suffix}"),
                            &reply.id,
                            &reply.description.sdp,
                        );
                        let valid_mac = hex_decode(&reply.description.mac)
                            .map(|m| m.len() == expected.len() && bool::from(m.ct_eq(&expected)))
                            .unwrap_or(false);
                        if reply.id.len() != 64 || reply.description.sdp.len() > 24_000 || !valid_mac {
                            rejected = dir
                                .post(Signal {
                                    action: "reject".into(),
                                    id: reply.id.clone(),
                                    ..Default::default()
                                })
                                .await
                                .is_ok();
                            return Err("网页邀请校验失败，已关闭此次访问".to_string());
                        }
                        notify("approval", &reply.id);
                        let approval_deadline = tokio::time::Instant::now() + Duration::from_secs(40);
                        let mut poll_tick = tokio::time::interval(Duration::from_secs(1));
                        poll_tick.tick().await;
                        loop {
                            tokio::select! {
                                _ = cancel_rx.changed() => {
                                    if *cancel_rx.borrow() {
                                        return Ok(());
                                    }
                                }
                                _ = tokio::time::sleep_until(approval_deadline) => {
                                    rejected = dir.post(Signal {
                                        action: "reject".into(),
                                        id: reply.id.clone(),
                                        ..Default::default()
                                    }).await.is_ok();
                                    return Err("等待本机确认超时".to_string());
                                }
                                _ = poll_tick.tick() => {
                                    if let Ok(check) = dir.post(Signal { action: "poll".into(), ..Default::default() }).await {
                                        if check.action == "cancelled" && check.id == reply.id {
                                            return Err("浏览器已取消连接".to_string());
                                        }
                                    }
                                }
                                maybe_dec = decisions.recv() => {
                                    let Some(v) = maybe_dec else {
                                        return Ok(());
                                    };
                                    if v.id != reply.id || !v.allow {
                                        rejected = dir.post(Signal {
                                            action: "reject".into(),
                                            id: reply.id.clone(),
                                            ..Default::default()
                                        }).await.is_ok();
                                        return Ok(());
                                    }
                                    break;
                                }
                            }
                        }
                        return serve_peer(
                            cancel_rx.clone(),
                            &parsed,
                            &dir,
                            &key,
                            reply,
                            suffix,
                            decisions,
                        )
                        .await;
                    }
                }
            }
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        return Ok(());
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
        Err("网页邀请已过期".to_string())
    }
    .await;

    if !rejected {
        let close_dir = DirectoryClient::new(base, owner_hex, Duration::from_secs(2));
        let _ = close_dir
            .post(Signal {
                action: "close".into(),
                ..Default::default()
            })
            .await;
    }
    res
}

async fn serve_peer(
    mut parent_cancel: watch::Receiver<bool>,
    parsed: &Url,
    dir: &DirectoryClient,
    key: &[u8],
    offer: Signal,
    suffix: &str,
    mut decisions: mpsc::Receiver<Decision>,
) -> Result<(), String> {
    let (peer_cancel_tx, mut peer_cancel_rx) = watch::channel(false);
    let mut watch_parent = parent_cancel.clone();
    let parent_forward = peer_cancel_tx.clone();
    tokio::spawn(async move {
        while watch_parent.changed().await.is_ok() {
            if *watch_parent.borrow() {
                let _ = parent_forward.send(true);
                break;
            }
        }
    });

    let mut host = parsed.host_str().unwrap_or("").to_string();
    if dir.base == "https://atipiu.org:8443/piulink/" {
        host = "172.245.182.117".to_string();
    }
    let stun_addr = format!("stun:{host}:3478");

    let mut settings = SettingEngine::default();
    let ephemeral = EphemeralUDP::new(52620, 52635).map_err(|e| e.to_string())?;
    settings.set_udp_network(UDPNetwork::Ephemeral(ephemeral));

    let api = if !suffix.is_empty() {
        presentation_api(settings)?
    } else {
        APIBuilder::new().with_setting_engine(settings).build()
    };

    let pc = Arc::new(
        api.new_peer_connection(RTCConfiguration {
            ice_servers: vec![RTCIceServer {
                urls: vec![stun_addr],
                ..Default::default()
            }],
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?,
    );

    let input = Arc::new(DesktopInput::new());
    let stage = if !suffix.is_empty() {
        Some(
            PresentationSession::attach(
                peer_cancel_rx.clone(),
                &pc,
                Arc::clone(&input) as Arc<dyn InputSink>,
            )
            .await?,
        )
    } else {
        None
    };

    let (opened_tx, mut opened_rx) = mpsc::channel::<()>(1);
    let claimed = Arc::new(AtomicBool::new(false));

    {
        let cancel_state = peer_cancel_tx.clone();
        let stage_state = stage.clone();
        let input_state = Arc::clone(&input);
        let pc_weak = Arc::downgrade(&pc);
        pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
            let cancel_state = cancel_state.clone();
            let stage_state = stage_state.clone();
            let input_state = Arc::clone(&input_state);
            let pc_weak = pc_weak.clone();
            Box::pin(async move {
                match s {
                    RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                        let _ = cancel_state.send(true);
                    }
                    RTCPeerConnectionState::Disconnected => {
                        if let Some(ref st) = stage_state {
                            st.disconnected();
                        } else {
                            input_state.release();
                        }
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(10)).await;
                            if let Some(pc_now) = pc_weak.upgrade() {
                                if pc_now.connection_state() == RTCPeerConnectionState::Disconnected {
                                    let _ = cancel_state.send(true);
                                }
                            }
                        });
                    }
                    _ => {}
                }
            })
        }));
    }

    {
        let claimed = Arc::clone(&claimed);
        let opened_tx = opened_tx.clone();
        let stage_dc = stage.clone();
        let input_dc = Arc::clone(&input);
        let cancel_dc = peer_cancel_tx.clone();
        let cancel_rx_dc = peer_cancel_rx.clone();
        pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
            let claimed = Arc::clone(&claimed);
            let opened_tx = opened_tx.clone();
            let stage_dc = stage_dc.clone();
            let input_dc = Arc::clone(&input_dc);
            let cancel_dc = cancel_dc.clone();
            let cancel_rx_dc = cancel_rx_dc.clone();
            Box::pin(async move {
                if dc.label() != "desktop"
                    || !dc.ordered()
                    || claimed
                        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                        .is_err()
                {
                    let _ = dc.close().await;
                    return;
                }
                let dc_open = Arc::clone(&dc);
                let stage_open = stage_dc.clone();
                let cancel_open = cancel_dc.clone();
                let cancel_rx_frames = cancel_rx_dc.clone();
                dc.on_open(Box::new(move || {
                    let dc_open = Arc::clone(&dc_open);
                    let stage_open = stage_open.clone();
                    let cancel_open = cancel_open.clone();
                    let cancel_rx_frames = cancel_rx_frames.clone();
                    let opened_tx = opened_tx.clone();
                    Box::pin(async move {
                        if opened_tx.try_send(()).is_err() {
                            let _ = dc_open.close().await;
                            return;
                        }
                        if let Some(ref st) = stage_open {
                            st.open(Arc::clone(&dc_open));
                        }
                        notify("connected", "");
                        tokio::spawn(async move {
                            if let Err(_e) =
                                desktop::stream_frames(cancel_rx_frames.clone(), dc_open).await
                            {
                                if !*cancel_rx_frames.borrow() {
                                    notify("error", "无法读取当前桌面");
                                    let _ = cancel_open.send(true);
                                }
                            }
                        });
                    })
                }));

                let cancel_close = cancel_dc.clone();
                dc.on_close(Box::new(move || {
                    let cancel_close = cancel_close.clone();
                    Box::pin(async move {
                        let _ = cancel_close.send(true);
                    })
                }));

                let cancel_rx_msg = cancel_rx_dc.clone();
                dc.on_message(Box::new(move |m: DataChannelMessage| {
                    let stage_msg = stage_dc.clone();
                    let input_msg = Arc::clone(&input_dc);
                    let cancel_rx_msg = cancel_rx_msg.clone();
                    Box::pin(async move {
                        if m.is_string && m.data.len() <= 2048 && !*cancel_rx_msg.borrow() {
                            if let Some(ref st) = stage_msg {
                                st.receive(&m.data);
                            } else {
                                input_msg.handle(&m.data);
                            }
                        }
                    })
                }));
            })
        }));
    }

    let remote_desc = RTCSessionDescription::offer(offer.description.sdp)
        .map_err(|_| "浏览器协商信息无效".to_string())?;
    pc.set_remote_description(remote_desc)
        .await
        .map_err(|_| "浏览器协商信息无效".to_string())?;

    let ans = pc.create_answer(None).await.map_err(|e| e.to_string())?;
    let mut gather_done = pc.gathering_complete_promise().await;
    pc.set_local_description(ans)
        .await
        .map_err(|e| e.to_string())?;

    tokio::select! {
        _ = peer_cancel_rx.changed() => {
            if *peer_cancel_rx.borrow() {
                input.stop();
                let _ = pc.close().await;
                return Ok(());
            }
        }
        _ = gather_done.recv() => {}
        _ = tokio::time::sleep(Duration::from_secs(6)) => {}
    }

    let sdp = pc
        .local_description()
        .await
        .map(|d| d.sdp)
        .unwrap_or_default();
    let answer = Signal {
        action: "answer".into(),
        id: offer.id.clone(),
        description: Description {
            mac: hex_encode(&proof(key, &format!("answer{suffix}"), &offer.id, &sdp)),
            sdp,
        },
    };
    if dir.post(answer.clone()).await.is_err() {
        dir.post(answer).await?;
    }

    tokio::select! {
        _ = peer_cancel_rx.changed() => {
            if *peer_cancel_rx.borrow() {
                input.stop();
                let _ = pc.close().await;
                return Ok(());
            }
        }
        _ = opened_rx.recv() => {}
        _ = tokio::time::sleep(Duration::from_secs(25)) => {
            input.stop();
            let _ = pc.close().await;
            return Err("两端未建立可用的直连路径".to_string());
        }
    }

    let _ = dir
        .post(Signal {
            action: "close".into(),
            ..Default::default()
        })
        .await;

    loop {
        tokio::select! {
            _ = parent_cancel.changed() => {
                if *parent_cancel.borrow() {
                    break;
                }
            }
            _ = peer_cancel_rx.changed() => {
                if *peer_cancel_rx.borrow() {
                    break;
                }
            }
            maybe_cmd = decisions.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                let Some(ref st) = stage else {
                    continue;
                };
                if cmd.kind == "voice" {
                    if let Ok(audio) = BASE64.decode(cmd.text.as_bytes()) {
                        st.voice(&audio).await;
                    }
                } else {
                    st.command(cmd);
                }
            }
        }
    }

    input.stop();
    let _ = pc.close().await;
    Ok(())
}

#[derive(Deserialize)]
struct StartupConfig {
    #[serde(default)]
    service: String,
    #[serde(default)]
    presentation: bool,
}

#[tokio::main]
async fn main() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).unwrap_or(0) == 0 {
        return;
    }
    let Ok(cfg) = serde_json::from_str::<StartupConfig>(&first_line) else {
        notify("error", "打洞服务地址无效");
        return;
    };
    if cfg.service.trim().is_empty() {
        notify("error", "打洞服务地址无效");
        return;
    }

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (dec_tx, dec_rx) = mpsc::channel::<Decision>(4);

    let stdin_cancel = cancel_tx.clone();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(d) = serde_json::from_str::<Decision>(&line) {
                        if dec_tx.blocking_send(d).is_err() {
                            break;
                        }
                    }
                }
            }
        }
        let _ = stdin_cancel.send(true);
    });

    if let Err(err) = run_session(cancel_rx.clone(), cfg.service, cfg.presentation, dec_rx).await {
        if !*cancel_rx.borrow() {
            notify("error", &err);
        }
    }
}
