use crate::{
    nat_probe::{NatProfile, PortPoolHint},
    Role,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;

const MAX_SIGNAL_RESP: u64 = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    LanV4,
    UpnpV4,
    SrflxV4,
    HostV6,
    SrflxV6,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalCandidate {
    pub id: u32,
    pub kind: CandidateKind,
    pub addr: SocketAddr,
    pub pri: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    PredictDelta,
    DualPredict,
    BirthdaySpray,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloPayload {
    pub fingerprint: String,
    pub nat: NatProfile,
    pub signal_rtt_ms: u32,
    pub candidates: Vec<SignalCandidate>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidatesPayload {
    pub candidates: Vec<SignalCandidate>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageSyncPayload {
    pub stage: u8,
    pub mode: SyncMode,
    pub start_after_ms: u64,
    #[serde(default)]
    pub anchor_addr: Option<SocketAddr>,
    #[serde(default)]
    pub delta: i16,
    #[serde(default)]
    pub spray_sockets: usize,
    #[serde(default)]
    pub probe_count: usize,
    pub port_pool: PortPoolHint,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PunchWinPayload {
    pub cand_addr: SocketAddr,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalEnvelope {
    pub v: u8,
    #[serde(rename = "type")]
    pub kind: String,
    pub seq: u32,
    pub body: String,
    pub proof: String,
}

impl SignalEnvelope {
    pub fn sign(
        key: &[u8; 32],
        id: &str,
        role: Role,
        seq: u32,
        kind: &str,
        body: String,
    ) -> Self {
        let tag = compute_tag(key, id, role, seq, kind, &body);
        Self {
            v: 3,
            kind: kind.to_owned(),
            seq,
            body,
            proof: URL_SAFE_NO_PAD.encode(tag),
        }
    }

    pub fn verify(&self, key: &[u8; 32], id: &str, peer_role: Role) -> bool {
        if self.v != 3 || self.seq == 0 || self.body.len() > 3800 {
            return false;
        }
        let expected = compute_tag(key, id, peer_role, self.seq, &self.kind, &self.body);
        URL_SAFE_NO_PAD
            .decode(&self.proof)
            .ok()
            .is_some_and(|actual| bool::from(actual.ct_eq(&expected)))
    }
}

fn compute_tag(
    key: &[u8; 32],
    id: &str,
    role: Role,
    seq: u32,
    kind: &str,
    body: &str,
) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(b"piulink-v3|");
    mac.update(id.as_bytes());
    mac.update(b"|");
    mac.update(role.as_str().as_bytes());
    mac.update(b"|");
    mac.update(seq.to_string().as_bytes());
    mac.update(b"|");
    mac.update(kind.as_bytes());
    mac.update(b"|");
    mac.update(body.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerMode {
    Unknown,
    V2,
    V3,
}

impl PeerMode {
    fn parse(s: &str) -> Self {
        match s {
            "v3" => Self::V3,
            "v2" => Self::V2,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SignalAck {
    pub ack_seq: u32,
    pub peer_mode: PeerMode,
    pub extra_stun: Vec<String>,
    pub rtt_ms: u32,
}

#[derive(Clone, Debug)]
pub struct PollBatch {
    pub peer_mode: PeerMode,
    pub events: Vec<(u32, SignalEnvelope)>,
}

#[derive(Clone, Debug)]
pub enum SignalError {
    V3Unsupported,
    Cancelled,
    Fatal(String),
}

#[derive(Clone, Debug)]
pub enum PeerSignalEvent {
    Hello(HelloPayload),
    Candidates(CandidatesPayload),
    StageSync(StageSyncPayload),
    PunchWin(PunchWinPayload),
    PeerFallbackV2,
    V3Unsupported,
    Closed(String),
}

#[async_trait::async_trait]
pub trait SignalTransport: Send + Sync + 'static {
    async fn send_signal(
        &self,
        id: &str,
        ticket: &str,
        envelope: SignalEnvelope,
    ) -> Result<SignalAck, SignalError>;

    async fn poll_signals(
        &self,
        id: &str,
        ticket: &str,
        after_seq: u32,
        wait_ms: u32,
    ) -> Result<PollBatch, SignalError>;
}

pub struct HttpSignalTransport {
    signal_url: String,
    poll_url: String,
    send_agent: ureq::Agent,
    poll_agent: ureq::Agent,
}

impl HttpSignalTransport {
    pub fn new(base: &str) -> Self {
        let send_agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .into();
        let poll_agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(7)))
            .build()
            .into();
        Self {
            signal_url: format!("{base}v3/signal"),
            poll_url: format!("{base}v3/poll"),
            send_agent,
            poll_agent,
        }
    }
}

#[derive(Serialize)]
struct SignalPostReq<'a> {
    id: &'a str,
    payload: &'a SignalEnvelope,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignalPostResp {
    ack_seq: u32,
    peer_mode: String,
    #[serde(default)]
    extra_stun: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PollPostReq<'a> {
    id: &'a str,
    after_seq: u32,
    wait_ms: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollEventRaw {
    seq: u32,
    payload: SignalEnvelope,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollPostResp {
    peer_mode: String,
    #[serde(default)]
    events: Vec<PollEventRaw>,
}

#[async_trait::async_trait]
impl SignalTransport for HttpSignalTransport {
    async fn send_signal(
        &self,
        id: &str,
        ticket: &str,
        envelope: SignalEnvelope,
    ) -> Result<SignalAck, SignalError> {
        let url = self.signal_url.clone();
        let agent = self.send_agent.clone();
        let auth = format!("Bearer {ticket}");
        let body = serde_json::to_vec(&SignalPostReq {
            id,
            payload: &envelope,
        })
        .map_err(|e| SignalError::Fatal(e.to_string()))?;

        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            for attempt in 0..4 {
                let res = agent
                    .post(&url)
                    .content_type("application/json")
                    .header("Authorization", &auth)
                    .send(body.as_slice());
                match res {
                    Ok(resp) if resp.status() == 200 => {
                        let rtt_ms = started.elapsed().as_millis().min(5000) as u32;
                        let parsed: SignalPostResp = resp
                            .into_body()
                            .into_with_config()
                            .limit(MAX_SIGNAL_RESP)
                            .read_json()
                            .map_err(|e| SignalError::Fatal(format!("invalid v3 signal resp: {e}")))?;
                        return Ok(SignalAck {
                            ack_seq: parsed.ack_seq,
                            peer_mode: PeerMode::parse(&parsed.peer_mode),
                            extra_stun: parsed.extra_stun,
                            rtt_ms,
                        });
                    }
                    Ok(resp) if resp.status() == 404 => return Err(SignalError::V3Unsupported),
                    Ok(resp) => {
                        return Err(SignalError::Fatal(format!("v3 signal HTTP {}", resp.status())))
                    }
                    Err(ureq::Error::StatusCode(404)) => return Err(SignalError::V3Unsupported),
                    Err(ureq::Error::StatusCode(502 | 503 | 504))
                    | Err(ureq::Error::Timeout(_))
                    | Err(ureq::Error::Io(_))
                        if attempt < 3 =>
                    {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    Err(e) => return Err(SignalError::Fatal(format!("v3 signal failed: {e}"))),
                }
            }
            Err(SignalError::Fatal("v3 signal retries exhausted".into()))
        })
        .await
        .map_err(|e| SignalError::Fatal(format!("v3 signal join: {e}")))?
    }

    async fn poll_signals(
        &self,
        id: &str,
        ticket: &str,
        after_seq: u32,
        wait_ms: u32,
    ) -> Result<PollBatch, SignalError> {
        let url = self.poll_url.clone();
        let agent = self.poll_agent.clone();
        let auth = format!("Bearer {ticket}");
        let body = serde_json::to_vec(&PollPostReq {
            id,
            after_seq,
            wait_ms,
        })
        .map_err(|e| SignalError::Fatal(e.to_string()))?;

        let batch = tokio::task::spawn_blocking(move || {
            let res = agent
                .post(&url)
                .content_type("application/json")
                .header("Authorization", &auth)
                .send(body.as_slice());
            match res {
                Ok(resp) if resp.status() == 200 => {
                    let parsed: PollPostResp = resp
                        .into_body()
                        .into_with_config()
                        .limit(MAX_SIGNAL_RESP)
                        .read_json()
                        .map_err(|e| SignalError::Fatal(format!("invalid v3 poll resp: {e}")))?;
                    Ok(Some(PollBatch {
                        peer_mode: PeerMode::parse(&parsed.peer_mode),
                        events: parsed
                            .events
                            .into_iter()
                            .map(|ev| (ev.seq, ev.payload))
                            .collect(),
                    }))
                }
                Ok(resp) if resp.status() == 404 => Err(SignalError::V3Unsupported),
                Ok(resp) => Err(SignalError::Fatal(format!("v3 poll HTTP {}", resp.status()))),
                Err(ureq::Error::StatusCode(404)) => Err(SignalError::V3Unsupported),
                Err(ureq::Error::StatusCode(502 | 503 | 504))
                | Err(ureq::Error::Timeout(_))
                | Err(ureq::Error::Io(_)) => Ok(None),
                Err(e) => Err(SignalError::Fatal(format!("v3 poll failed: {e}"))),
            }
        })
        .await
        .map_err(|e| SignalError::Fatal(format!("v3 poll join: {e}")))??;
        if let Some(batch) = batch {
            return Ok(batch);
        }
        // A gateway can fail immediately, even for a long poll.
        tokio::time::sleep(Duration::from_millis(200)).await;
        Ok(PollBatch { peer_mode: PeerMode::Unknown, events: Vec::new() })
    }
}

pub struct SignalV3Client {
    transport: Arc<dyn SignalTransport>,
    id: String,
    ticket: String,
    key: [u8; 32],
    role: Role,
    seq: AtomicU32,
    stopping: Arc<AtomicBool>,
}

impl SignalV3Client {
    pub fn new(
        transport: Arc<dyn SignalTransport>,
        id: String,
        ticket: String,
        key: [u8; 32],
        role: Role,
        stopping: Arc<AtomicBool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            transport,
            id,
            ticket,
            key,
            role,
            seq: AtomicU32::new(0),
            stopping,
        })
    }

    pub async fn send_hello(&self, payload: &HelloPayload) -> Result<SignalAck, SignalError> {
        self.send_typed("hello", payload).await
    }

    pub async fn send_candidates(
        &self,
        payload: &CandidatesPayload,
    ) -> Result<SignalAck, SignalError> {
        self.send_typed("candidates", payload).await
    }

    pub async fn send_stage_sync(
        &self,
        payload: &StageSyncPayload,
    ) -> Result<SignalAck, SignalError> {
        self.send_typed("stage_sync", payload).await
    }

    pub async fn send_punch_win(&self, payload: &PunchWinPayload) -> Result<SignalAck, SignalError> {
        self.send_typed("punch_win", payload).await
    }

    async fn send_typed<T: Serialize>(
        &self,
        kind: &str,
        body_val: &T,
    ) -> Result<SignalAck, SignalError> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(SignalError::Cancelled);
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let body = serde_json::to_string(body_val).map_err(|e| SignalError::Fatal(e.to_string()))?;
        let env = SignalEnvelope::sign(&self.key, &self.id, self.role, seq, kind, body);
        self.transport
            .send_signal(&self.id, &self.ticket, env)
            .await
    }

    pub fn spawn_poll_loop(
        self: &Arc<Self>,
        tx: mpsc::UnboundedSender<PeerSignalEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        let peer_role = match self.role {
            Role::Source => Role::Host,
            Role::Host => Role::Source,
        };
        tokio::spawn(async move {
            let mut after_seq = 0u32;
            let mut seen_any_v3 = false;
            while !this.stopping.load(Ordering::Acquire) {
                match this
                    .transport
                    .poll_signals(&this.id, &this.ticket, after_seq, 3000)
                    .await
                {
                    Ok(batch) => {
                        if batch.peer_mode == PeerMode::V2 {
                            let _ = tx.send(PeerSignalEvent::PeerFallbackV2);
                            break;
                        }
                        if batch.peer_mode == PeerMode::V3 {
                            seen_any_v3 = true;
                        }
                        for (seq, env) in batch.events {
                            if seq > after_seq {
                                after_seq = seq;
                            }
                            if !env.verify(&this.key, &this.id, peer_role) {
                                continue;
                            }
                            seen_any_v3 = true;
                            let parsed = match env.kind.as_str() {
                                "hello" => serde_json::from_str::<HelloPayload>(&env.body)
                                    .ok()
                                    .map(PeerSignalEvent::Hello),
                                "candidates" => {
                                    serde_json::from_str::<CandidatesPayload>(&env.body)
                                        .ok()
                                        .map(PeerSignalEvent::Candidates)
                                }
                                "stage_sync" => serde_json::from_str::<StageSyncPayload>(&env.body)
                                    .ok()
                                    .map(PeerSignalEvent::StageSync),
                                "punch_win" => serde_json::from_str::<PunchWinPayload>(&env.body)
                                    .ok()
                                    .map(PeerSignalEvent::PunchWin),
                                _ => None,
                            };
                            if let Some(ev) = parsed {
                                if tx.send(ev).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Err(SignalError::V3Unsupported) => {
                        if !seen_any_v3 {
                            let _ = tx.send(PeerSignalEvent::V3Unsupported);
                        } else {
                            let _ = tx.send(PeerSignalEvent::Closed("signaling call expired".into()));
                        }
                        break;
                    }
                    Err(SignalError::Cancelled) => break,
                    Err(SignalError::Fatal(msg)) => {
                        let _ = tx.send(PeerSignalEvent::Closed(msg));
                        break;
                    }
                }
            }
        })
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use std::collections::HashMap;
    use tokio::sync::{Mutex as AsyncMutex, Notify};

    #[tokio::test]
    async fn fast_empty_poll_waits_before_retrying() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let gateway = std::thread::spawn(move || {
            let mut received = Vec::new();
            for status in ["503 Service Unavailable", "404 Not Found"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut request = [0; 1024];
                assert!(socket.read(&mut request).unwrap() > 0);
                received.push(Instant::now());
                write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
            received[1].duration_since(received[0])
        });
        let client = SignalV3Client::new(
            Arc::new(HttpSignalTransport::new(&format!("http://{address}/"))),
            "test".into(), "test".into(), [0; 32], Role::Source,
            Arc::new(AtomicBool::new(false)),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        let task = client.spawn_poll_loop(tx);
        let event = tokio::time::timeout(Duration::from_secs(8), rx.recv()).await.unwrap();
        assert!(matches!(event, Some(PeerSignalEvent::V3Unsupported)));
        task.await.unwrap();
        assert!(gateway.join().unwrap() >= Duration::from_millis(150));
    }

    struct CallBox {
        events: [Vec<(u32, SignalEnvelope)>; 2],
        seen_v3: [bool; 2],
        peer_v2: [bool; 2],
        notify: [Arc<Notify>; 2],
    }

    pub struct InMemorySignalHub {
        rtt_ms: u64,
        calls: AsyncMutex<HashMap<String, CallBox>>,
    }

    impl InMemorySignalHub {
        pub fn new(rtt_ms: u64) -> Arc<Self> {
            Arc::new(Self {
                rtt_ms,
                calls: AsyncMutex::new(HashMap::new()),
            })
        }

        pub async fn mark_v2_peer(&self, id: &str, role: Role) {
            let mut calls = self.calls.lock().await;
            let entry = calls.entry(id.to_owned()).or_insert_with(|| CallBox {
                events: [Vec::new(), Vec::new()],
                seen_v3: [false, false],
                peer_v2: [false, false],
                notify: [Arc::new(Notify::new()), Arc::new(Notify::new())],
            });
            let idx = match role {
                Role::Source => 0,
                Role::Host => 1,
            };
            entry.peer_v2[idx] = true;
            entry.notify[1 - idx].notify_waiters();
        }
    }

    pub struct InMemorySignalEndpoint {
        pub hub: Arc<InMemorySignalHub>,
        pub role: Role,
        pub extra_stun: Vec<String>,
    }

    #[async_trait::async_trait]
    impl SignalTransport for InMemorySignalEndpoint {
        async fn send_signal(
            &self,
            id: &str,
            _ticket: &str,
            envelope: SignalEnvelope,
        ) -> Result<SignalAck, SignalError> {
            if self.hub.rtt_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.hub.rtt_ms / 2)).await;
            }
            let idx = match self.role {
                Role::Source => 0,
                Role::Host => 1,
            };
            let peer = 1 - idx;
            let mut calls = self.hub.calls.lock().await;
            let entry = calls.entry(id.to_owned()).or_insert_with(|| CallBox {
                events: [Vec::new(), Vec::new()],
                seen_v3: [false, false],
                peer_v2: [false, false],
                notify: [Arc::new(Notify::new()), Arc::new(Notify::new())],
            });
            let seq = (entry.events[idx].len() + 1) as u32;
            entry.events[idx].push((seq, envelope));
            entry.seen_v3[idx] = true;
            entry.notify[peer].notify_waiters();
            let peer_mode = if entry.seen_v3[peer] {
                PeerMode::V3
            } else if entry.peer_v2[peer] {
                PeerMode::V2
            } else {
                PeerMode::Unknown
            };
            Ok(SignalAck {
                ack_seq: seq,
                peer_mode,
                extra_stun: self.extra_stun.clone(),
                rtt_ms: self.hub.rtt_ms as u32,
            })
        }

        async fn poll_signals(
            &self,
            id: &str,
            _ticket: &str,
            after_seq: u32,
            wait_ms: u32,
        ) -> Result<PollBatch, SignalError> {
            let idx = match self.role {
                Role::Source => 0,
                Role::Host => 1,
            };
            let peer = 1 - idx;
            let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms as u64);
            loop {
                let notify = {
                    let mut calls = self.hub.calls.lock().await;
                    let entry = calls.entry(id.to_owned()).or_insert_with(|| CallBox {
                        events: [Vec::new(), Vec::new()],
                        seen_v3: [false, false],
                        peer_v2: [false, false],
                        notify: [Arc::new(Notify::new()), Arc::new(Notify::new())],
                    });
                    let events: Vec<_> = entry.events[peer]
                        .iter()
                        .filter(|(seq, _)| *seq > after_seq)
                        .cloned()
                        .collect();
                    let peer_mode = if entry.seen_v3[peer] {
                        PeerMode::V3
                    } else if entry.peer_v2[peer] {
                        PeerMode::V2
                    } else {
                        PeerMode::Unknown
                    };
                    if !events.is_empty()
                        || peer_mode == PeerMode::V2
                        || wait_ms == 0
                        || tokio::time::Instant::now() >= deadline
                    {
                        return Ok(PollBatch { peer_mode, events });
                    }
                    entry.notify[idx].clone()
                };
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let _ = tokio::time::timeout(remaining, notify.notified()).await;
            }
        }
    }
}
