use crate::{
    nat_probe::{
        probe_nat_profile, refresh_anchor_port, NatKind, NatProfile, PortPoolHint, ProbeResult,
    },
    signal_v3::{
        CandidateKind, CandidatesPayload, HelloPayload, HttpSignalTransport, PeerSignalEvent,
        SignalCandidate, SignalTransport, SignalV3Client, StageSyncPayload, SyncMode,
    },
    stun::{STUN_ALT_PORT, STUN_MAGIC_COOKIE},
    transport::{OsSocketFactory, UdpSocketFactory, UdpSocketLike},
    upnp::UpnpLease,
    Role, SocketBinder,
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::{seq::SliceRandom, SeedableRng};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{mpsc, Mutex as AsyncMutex},
    task::JoinHandle,
};
use webrtc_util::Conn;

pub const MAGIC_BYTE: u8 = 0x09;
pub const PUNCH_MAGIC: [u8; 4] = [MAGIC_BYTE, b'P', b'L', b'3'];
const PUNCH_FRAME_LEN: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum FrameKind {
    Ping = 1,
    Pong = 2,
    Confirm = 3,
    ConfirmAck = 4,
}

impl FrameKind {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Ping),
            2 => Some(Self::Pong),
            3 => Some(Self::Confirm),
            4 => Some(Self::ConfirmAck),
            _ => None,
        }
    }
}

#[derive(Clone)]
struct PunchCrypto {
    session_tag: [u8; 8],
    punch_key: [u8; 32],
}

impl PunchCrypto {
    fn new(secret: &[u8; 32], lease_id: &str) -> Self {
        let hk = Hkdf::<Sha256>::new(Some(lease_id.as_bytes()), secret);
        let mut session_tag = [0u8; 8];
        hk.expand(b"piulink-punch-v3/tag", &mut session_tag)
            .expect("8B tag expand");
        let mut punch_key = [0u8; 32];
        hk.expand(b"piulink-punch-v3/mac", &mut punch_key)
            .expect("32B key expand");
        Self {
            session_tag,
            punch_key,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PunchFrame {
    kind: FrameKind,
    stage: u8,
    flags: u8,
    tx_id: u64,
    cand_id: u32,
    send_ts_ms: u32,
}

impl PunchFrame {
    fn encode(&self, crypto: &PunchCrypto) -> [u8; PUNCH_FRAME_LEN] {
        let mut out = [0u8; PUNCH_FRAME_LEN];
        out[0..4].copy_from_slice(&PUNCH_MAGIC);
        out[4] = 1; // version
        out[5] = self.kind as u8;
        out[6] = self.stage;
        out[7] = self.flags;
        out[8..16].copy_from_slice(&crypto.session_tag);
        out[16..24].copy_from_slice(&self.tx_id.to_be_bytes());
        out[24..28].copy_from_slice(&self.cand_id.to_be_bytes());
        out[28..32].copy_from_slice(&self.send_ts_ms.to_be_bytes());
        let mut mac = Hmac::<Sha256>::new_from_slice(&crypto.punch_key).unwrap();
        mac.update(&out[0..32]);
        let digest = mac.finalize().into_bytes();
        out[32..48].copy_from_slice(&digest[..16]);
        out
    }

    fn decode(buf: &[u8], crypto: &PunchCrypto) -> Option<Self> {
        if buf.len() != PUNCH_FRAME_LEN || buf[0..4] != PUNCH_MAGIC || buf[4] != 1 {
            return None;
        }
        if !bool::from(buf[8..16].ct_eq(&crypto.session_tag)) {
            return None;
        }
        let kind = FrameKind::from_u8(buf[5])?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&crypto.punch_key).unwrap();
        mac.update(&buf[0..32]);
        let expected = mac.finalize().into_bytes();
        if !bool::from(buf[32..48].ct_eq(&expected[..16])) {
            return None;
        }
        Some(Self {
            kind,
            stage: buf[6],
            flags: buf[7],
            tx_id: u64::from_be_bytes(buf[16..24].try_into().unwrap()),
            cand_id: u32::from_be_bytes(buf[24..28].try_into().unwrap()),
            send_ts_ms: u32::from_be_bytes(buf[28..32].try_into().unwrap()),
        })
    }
}

pub struct Path {
    pub connection: Arc<dyn Conn + Send + Sync>,
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub fingerprint: String,
    pub _upnp_lease: Option<UpnpLease>,
}

pub enum RendezvousOutcome {
    Connected(Path),
    FallbackToV2,
}

struct PunchedConn {
    sock: Arc<dyn UdpSocketLike>,
    local: SocketAddr,
    peer: SocketAddr,
    crypto: PunchCrypto,
    created_at: Instant,
    tx_lock: AsyncMutex<()>,
}

#[async_trait::async_trait]
impl Conn for PunchedConn {
    async fn connect(&self, _addr: SocketAddr) -> webrtc_util::Result<()> {
        Ok(())
    }

    async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
        loop {
            let (n, src) = self.sock.recv_from(buf).await?;
            if src != self.peer || n == 0 {
                continue;
            }
            if n == PUNCH_FRAME_LEN && buf[0..4] == PUNCH_MAGIC {
                if let Some(frame) = PunchFrame::decode(&buf[..PUNCH_FRAME_LEN], &self.crypto) {
                    if frame.kind == FrameKind::Confirm
                        && self.created_at.elapsed() < Duration::from_secs(3)
                    {
                        let ack = PunchFrame {
                            kind: FrameKind::ConfirmAck,
                            stage: frame.stage,
                            flags: 0,
                            tx_id: frame.tx_id,
                            cand_id: frame.cand_id,
                            send_ts_ms: frame.send_ts_ms,
                        };
                        let _ = self.sock.send_to(&ack.encode(&self.crypto), src).await;
                    }
                }
                continue;
            }
            if n >= 20 && buf[0] <= 0x03 && buf[4..8] == STUN_MAGIC_COOKIE {
                continue;
            }
            return Ok(n);
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
        let n = self.recv(buf).await?;
        Ok((n, self.peer))
    }

    async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
        let _g = self.tx_lock.lock().await;
        Ok(self.sock.send_to(buf, self.peer).await?)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
        let _g = self.tx_lock.lock().await;
        Ok(self.sock.send_to(buf, target).await?)
    }

    fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
        Ok(self.local)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        Some(self.peer)
    }

    async fn close(&self) -> webrtc_util::Result<()> {
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

enum IncomingPacket {
    Punch {
        sock_idx: usize,
        src: SocketAddr,
        frame: PunchFrame,
    },
}

struct SocketEntry {
    sock: Arc<dyn UdpSocketLike>,
    local: SocketAddr,
    reader: JoinHandle<()>,
}

struct SocketPool {
    entries: Vec<SocketEntry>,
    crypto: PunchCrypto,
    tx: mpsc::UnboundedSender<IncomingPacket>,
}

impl SocketPool {
    fn new(crypto: PunchCrypto, tx: mpsc::UnboundedSender<IncomingPacket>) -> Self {
        Self {
            entries: Vec::new(),
            crypto,
            tx,
        }
    }

    fn add(&mut self, sock: Arc<dyn UdpSocketLike>, local: SocketAddr) -> usize {
        let idx = self.entries.len();
        let reader_sock = sock.clone();
        let tx = self.tx.clone();
        let crypto = self.crypto.clone();
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                match reader_sock.recv_from(&mut buf).await {
                    Ok((n, src)) => {
                        if n == PUNCH_FRAME_LEN && buf[0..4] == PUNCH_MAGIC {
                            if let Some(frame) = PunchFrame::decode(&buf[..n], &crypto) {
                                if tx
                                    .send(IncomingPacket::Punch {
                                        sock_idx: idx,
                                        src,
                                        frame,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        self.entries.push(SocketEntry {
            sock,
            local,
            reader,
        });
        idx
    }

    async fn close_all_except(&mut self, winner_idx: Option<usize>) -> Option<(Arc<dyn UdpSocketLike>, SocketAddr)> {
        let mut winner = None;
        for (idx, entry) in self.entries.drain(..).enumerate() {
            entry.reader.abort();
            let _ = entry.reader.await;
            if winner_idx == Some(idx) {
                winner = Some((entry.sock, entry.local));
            }
        }
        winner
    }
}

#[derive(Clone, Debug)]
pub struct PunchOptions {
    pub stun_override: Option<Vec<SocketAddr>>,
    pub stun_v6_override: Option<SocketAddr>,
    pub disable_sym_birthday: bool,
    pub total_timeout: Duration,
}

impl Default for PunchOptions {
    fn default() -> Self {
        let disable_sym_birthday = std::env::var_os("PIULINK_DISABLE_SYM_BIRTHDAY")
            .is_some_and(|v| v != "0" && !v.is_empty());
        Self {
            stun_override: None,
            stun_v6_override: None,
            disable_sym_birthday,
            total_timeout: Duration::from_secs(16),
        }
    }
}

pub async fn rendezvous_v3(
    base: &str,
    id: &str,
    ticket: &str,
    key: &[u8; 32],
    role: Role,
    host_fingerprint: Option<&str>,
    bound: Option<(&str, &Arc<SocketBinder>)>,
    stopping: Arc<AtomicBool>,
) -> Result<RendezvousOutcome, String> {
    let stun_host = if base == crate::ice::DEFAULT_SERVICE {
        Some("172.245.182.117".to_owned())
    } else {
        ureq::http::Uri::try_from(base)
            .ok()
            .and_then(|uri| uri.host().map(str::to_owned))
    };
    let factory: Arc<dyn UdpSocketFactory> = Arc::new(OsSocketFactory::new(
        bound.map(|(iface, b)| (iface.to_owned(), b.clone())),
    ));
    let signal_transport: Arc<dyn SignalTransport> = Arc::new(HttpSignalTransport::new(base));
    rendezvous_v3_with_deps(
        factory,
        signal_transport,
        stun_host.as_deref(),
        id,
        ticket,
        key,
        role,
        host_fingerprint,
        PunchOptions::default(),
        stopping,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn rendezvous_v3_with_deps(
    factory: Arc<dyn UdpSocketFactory>,
    signal_transport: Arc<dyn SignalTransport>,
    stun_host: Option<&str>,
    id: &str,
    ticket: &str,
    key: &[u8; 32],
    role: Role,
    host_fingerprint: Option<&str>,
    opts: PunchOptions,
    stopping: Arc<AtomicBool>,
) -> Result<RendezvousOutcome, String> {
    let started = Instant::now();
    let crypto = PunchCrypto::new(key, id);

    let mut probe: ProbeResult = probe_nat_profile(
        factory.clone(),
        stun_host,
        opts.stun_override.clone(),
        opts.stun_v6_override,
        &[],
    )
    .await;

    let mut local_cands = build_initial_candidates(&probe);
    if local_cands.is_empty() {
        return Err("no direct UDP candidates on physical interfaces".into());
    }
    let pending_upnp = probe.pending_upnp.take();
    let mut active_upnp_lease = probe.v4_upnp.take();

    let sig = SignalV3Client::new(
        signal_transport,
        id.to_owned(),
        ticket.to_owned(),
        *key,
        role,
        stopping.clone(),
    );

    let (sig_tx, mut sig_rx) = mpsc::unbounded_channel::<PeerSignalEvent>();
    let poll_handle = sig.spawn_poll_loop(sig_tx);

    let hello = HelloPayload {
        fingerprint: host_fingerprint.unwrap_or("").to_owned(),
        nat: probe.profile.clone(),
        signal_rtt_ms: 40,
        candidates: local_cands.clone(),
    };
    let ack = match sig.send_hello(&hello).await {
        Ok(ack) => ack,
        Err(crate::signal_v3::SignalError::V3Unsupported) => {
            poll_handle.abort();
            let _ = poll_handle.await;
            return Ok(RendezvousOutcome::FallbackToV2);
        }
        Err(crate::signal_v3::SignalError::Cancelled) => {
            poll_handle.abort();
            let _ = poll_handle.await;
            return Err("cancelled".into());
        }
        Err(crate::signal_v3::SignalError::Fatal(msg)) => {
            poll_handle.abort();
            let _ = poll_handle.await;
            return Err(msg);
        }
    };

    if ack.peer_mode == crate::signal_v3::PeerMode::V2 {
        poll_handle.abort();
        let _ = poll_handle.await;
        return Ok(RendezvousOutcome::FallbackToV2);
    }

    // The server's alternate list arrives after the initial hello. Probe before handing
    // this socket to the packet reader so they cannot consume each other's replies.
    if probe.v4_srflx.is_empty() && !ack.extra_stun.is_empty() {
        if let Some(sock) = probe.v4_sock.as_deref() {
            let primary = probe.primary_stun_v4.map(|addr| addr.ip())
                .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
            let extra = async {
                let server = crate::stun::resolve_extra_stun_v4(&ack.extra_stun, primary).await?;
                crate::stun::probe_binding(sock, server, &[150, 250]).await
            };
            if let Ok(Some(addr)) = tokio::time::timeout(Duration::from_millis(800), extra).await {
                let candidate = SignalCandidate {
                    id: local_cands.iter().map(|candidate| candidate.id).max().unwrap_or(0) + 1,
                    kind: CandidateKind::SrflxV4,
                    addr,
                    pri: 120,
                };
                local_cands.push(candidate.clone());
                probe.v4_srflx.push(addr);
                let signal = sig.clone();
                tokio::spawn(async move {
                    let _ = signal.send_candidates(&CandidatesPayload { candidates: vec![candidate] }).await;
                });
            }
        }
    }
    let (pkt_tx, mut pkt_rx) = mpsc::unbounded_channel::<IncomingPacket>();
    let mut pool = SocketPool::new(crypto.clone(), pkt_tx);

    let v4_sock_idx = match (probe.v4_sock.clone(), probe.v4_local) {
        (Some(sock), Some(local)) => Some(pool.add(sock, local)),
        _ => None,
    };
    let v6_sock_idx = match (probe.v6_sock.clone(), probe.v6_local) {
        (Some(sock), Some(local)) => Some(pool.add(sock, local)),
        _ => None,
    };

    let outcome = run_punch_loop(
        role,
        factory,
        &probe,
        &mut local_cands,
        pending_upnp,
        &mut active_upnp_lease,
        v4_sock_idx,
        v6_sock_idx,
        ack.rtt_ms,
        &sig,
        &mut sig_rx,
        &mut pkt_rx,
        &mut pool,
        &crypto,
        &opts,
        started,
        stopping,
    )
    .await;

    poll_handle.abort();
    let _ = poll_handle.await;

    match outcome {
        Ok(WinResult::FallbackToV2) => {
            pool.close_all_except(None).await;
            Ok(RendezvousOutcome::FallbackToV2)
        }
        Ok(WinResult::Won {
            sock_idx,
            peer,
            fingerprint,
        }) => {
            let (sock, local) = pool
                .close_all_except(Some(sock_idx))
                .await
                .ok_or_else(|| "missing winning socket".to_string())?;
            // A nomination can finish during a low-TTL discovery wave. All probing
            // tasks have stopped, so subsequent traffic must use the data-plane TTL.
            if local.is_ipv4() {
                sock.set_ttl_v4(64).map_err(|e| format!("restore data socket TTL: {e}"))?;
            }
            let conn = Arc::new(PunchedConn {
                sock,
                local,
                peer,
                crypto,
                created_at: Instant::now(),
                tx_lock: AsyncMutex::new(()),
            });
            let resolved_fp = match role {
                Role::Source => fingerprint,
                Role::Host => host_fingerprint.unwrap_or("").to_owned(),
            };
            Ok(RendezvousOutcome::Connected(Path {
                connection: conn,
                local,
                peer,
                fingerprint: resolved_fp,
                _upnp_lease: active_upnp_lease,
            }))
        }
        Err(err) => {
            pool.close_all_except(None).await;
            Err(err)
        }
    }
}

enum WinResult {
    FallbackToV2,
    Won {
        sock_idx: usize,
        peer: SocketAddr,
        fingerprint: String,
    },
}

fn build_initial_candidates(probe: &ProbeResult) -> Vec<SignalCandidate> {
    let mut cands = Vec::new();
    let mut id = 1u32;

    for &lan in &probe.lan_v4 {
        cands.push(SignalCandidate {
            id,
            kind: CandidateKind::LanV4,
            addr: lan,
            pri: 1000,
        });
        id += 1;
    }

    if let Some(srflx6) = probe.v6_srflx {
        cands.push(SignalCandidate {
            id,
            kind: CandidateKind::SrflxV6,
            addr: srflx6,
            pri: 310,
        });
        id += 1;
    }
    if let Some(local6) = probe.v6_local {
        if Some(local6) != probe.v6_srflx {
            cands.push(SignalCandidate {
                id,
                kind: CandidateKind::HostV6,
                addr: local6,
                pri: 300,
            });
            id += 1;
        }
    }

    if let Some(ref upnp) = probe.v4_upnp {
        cands.push(SignalCandidate {
            id,
            kind: CandidateKind::UpnpV4,
            addr: upnp.external,
            pri: 220,
        });
        id += 1;
    }

    for (idx, &srflx) in probe.v4_srflx.iter().enumerate() {
        if probe.v4_upnp.as_ref().is_some_and(|u| u.external == srflx) {
            continue;
        }
        cands.push(SignalCandidate {
            id,
            kind: CandidateKind::SrflxV4,
            addr: srflx,
            pri: 120u32.saturating_sub(idx as u32),
        });
        id += 1;
        if probe.profile.v4_kind != NatKind::MultiWan {
            break;
        }
    }

    cands
}

#[derive(Clone, Debug)]
struct WonCandidate {
    sock_idx: usize,
    peer: SocketAddr,
    score: i32,
}

fn path_bonus(kind: Option<CandidateKind>, peer: SocketAddr) -> i32 {
    match kind {
        Some(CandidateKind::LanV4) => 1000,
        Some(CandidateKind::SrflxV6 | CandidateKind::HostV6) => 310,
        Some(CandidateKind::UpnpV4) => 220,
        Some(CandidateKind::SrflxV4) => 100,
        None => {
            if peer.is_ipv6() {
                300
            } else {
                100
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_punch_loop(
    role: Role,
    factory: Arc<dyn UdpSocketFactory>,
    probe: &ProbeResult,
    local_cands: &mut Vec<SignalCandidate>,
    mut pending_upnp: Option<tokio::sync::oneshot::Receiver<Option<UpnpLease>>>,
    active_upnp_lease: &mut Option<UpnpLease>,
    v4_sock_idx: Option<usize>,
    v6_sock_idx: Option<usize>,
    local_sig_rtt: u32,
    sig: &Arc<SignalV3Client>,
    sig_rx: &mut mpsc::UnboundedReceiver<PeerSignalEvent>,
    pkt_rx: &mut mpsc::UnboundedReceiver<IncomingPacket>,
    pool: &mut SocketPool,
    crypto: &PunchCrypto,
    opts: &PunchOptions,
    started: Instant,
    stopping: Arc<AtomicBool>,
) -> Result<WinResult, String> {
    let deadline = tokio::time::Instant::now() + opts.total_timeout;
    let mut remote_hello: Option<HelloPayload> = None;
    let mut remote_cands: Vec<SignalCandidate> = Vec::new();
    let mut remote_cand_kinds: HashMap<SocketAddr, CandidateKind> = HashMap::new();
    let mut stage0_tasks: Vec<JoinHandle<()>> = Vec::new();
    let mut spray_tasks: Vec<JoinHandle<()>> = Vec::new();
    let mut triggered_last: HashMap<(usize, SocketAddr), Instant> = HashMap::new();

    let mut stage: u8 = 0;
    let mut stage_timer = deadline;
    let mut signal_open = true;
    let mut stage1_done = false;
    let mut stage2_done = false;

    let mut best_win: Option<WonCandidate> = None;
    let mut converge_at: Option<tokio::time::Instant> = None;
    let mut confirming: Option<(usize, SocketAddr, tokio::time::Instant, u8)> = None;
    let mut host_acked: Option<(usize, SocketAddr)> = None;
    let mut tx_seq: u64 = 1;

    let spawn_stage0_for_cand = |cand: &SignalCandidate,
                                 pool: &SocketPool,
                                 tasks: &mut Vec<JoinHandle<()>>,
                                 started: Instant,
                                 crypto: &PunchCrypto,
                                 tx_seq: &mut u64| {
        let target = cand.addr;
        let cand_id = cand.id;
        let is_v6 = target.is_ipv6();
        let sock_idx = if is_v6 { v6_sock_idx } else { v4_sock_idx };
        let Some(sidx) = sock_idx else { return };
        let sock = pool.entries[sidx].sock.clone();
        let is_wan_v4 = matches!(cand.kind, CandidateKind::SrflxV4 | CandidateKind::UpnpV4);
        let crypto = crypto.clone();
        let base_tx = *tx_seq;
        *tx_seq += 16;

        tasks.push(tokio::spawn(async move {
            if is_wan_v4 {
                let _ = sock.set_ttl_v4(3);
                let frame = PunchFrame {
                    kind: FrameKind::Ping,
                    stage: 0,
                    flags: 1,
                    tx_id: base_tx,
                    cand_id,
                    send_ts_ms: started.elapsed().as_millis() as u32,
                };
                let _ = sock.send_to(&frame.encode(&crypto), target).await;
                tokio::time::sleep(Duration::from_millis(6)).await;
                let _ = sock.set_ttl_v4(64);
            }
            let schedule_ms = if is_wan_v4 {
                &[0u64, 100, 260, 520, 900, 1400, 2200, 3400, 4800][..]
            } else {
                &[0u64, 60, 160, 340, 680, 1100, 2000, 3200][..]
            };
            for (idx, &wait) in schedule_ms.iter().enumerate() {
                if idx > 0 {
                    let prev = schedule_ms[idx - 1];
                    tokio::time::sleep(Duration::from_millis(wait - prev)).await;
                }
                let frame = PunchFrame {
                    kind: FrameKind::Ping,
                    stage: 0,
                    flags: 0,
                    tx_id: base_tx + 1 + idx as u64,
                    cand_id,
                    send_ts_ms: started.elapsed().as_millis() as u32,
                };
                let _ = sock.send_to(&frame.encode(&crypto), target).await;
            }
        }));
    };

    loop {
        if stopping.load(Ordering::Acquire) {
            abort_all(&mut stage0_tasks).await;
            abort_all(&mut spray_tasks).await;
            return Err("cancelled".into());
        }
        if tokio::time::Instant::now() >= deadline {
            abort_all(&mut stage0_tasks).await;
            abort_all(&mut spray_tasks).await;
            return Err(format!(
                "direct punch v3 timed out (local={:?}, remote={:?})",
                probe.profile.v4_kind,
                remote_hello.as_ref().map(|h| h.nat.v4_kind)
            ));
        }

        // Source confirms winning candidate once convergence window elapses
        if role == Role::Source {
            if let (Some(win), Some(conv_t)) = (best_win.as_ref(), converge_at) {
                if confirming.is_none() && tokio::time::Instant::now() >= conv_t {
                    confirming = Some((
                        win.sock_idx,
                        win.peer,
                        tokio::time::Instant::now(),
                        0,
                    ));
                }
            }
            if let Some((sidx, peer, ref mut next_send, ref mut count)) = confirming {
                if tokio::time::Instant::now() >= *next_send {
                    if *count >= 12 {
                        // Timed out confirming, clear and allow other path
                        confirming = None;
                        best_win = None;
                        converge_at = None;
                    } else {
                        let frame = PunchFrame {
                            kind: FrameKind::Confirm,
                            stage,
                            flags: 0,
                            tx_id: tx_seq,
                            cand_id: 0,
                            send_ts_ms: started.elapsed().as_millis() as u32,
                        };
                        tx_seq += 1;
                        let sock = pool.entries[sidx].sock.clone();
                        let _ = sock.send_to(&frame.encode(crypto), peer).await;
                        *count += 1;
                        *next_send = tokio::time::Instant::now() + Duration::from_millis(40);
                    }
                }
            }
        }

        // Source stage progression scheduler
        if role == Role::Source && confirming.is_none() && best_win.is_none() {
            if let Some(ref r_hello) = remote_hello {
                let now = tokio::time::Instant::now();
                if stage == 0 && now >= stage_timer {
                    stage_timer = deadline;
                    let local_kind = probe.profile.v4_kind;
                    let remote_kind = r_hello.nat.v4_kind;
                    let any_easy_sym = local_kind.is_easy_sym() || remote_kind.is_easy_sym();
                    let any_sym = local_kind.is_symmetric() || remote_kind.is_symmetric();

                    if any_easy_sym && !stage1_done {
                        stage = 1;
                        stage1_done = true;
                        let mode = if local_kind.is_easy_sym() && remote_kind.is_easy_sym() {
                            SyncMode::DualPredict
                        } else {
                            SyncMode::PredictDelta
                        };
                        let peer_srflx = best_v4_srflx(&remote_cands);
                        let local_srflx = probe.v4_srflx.first().copied();
                        let fresh_enough = started.elapsed() < Duration::from_millis(1500);

                        if mode == SyncMode::PredictDelta {
                            if !local_kind.is_easy_sym()
                                && remote_kind.is_easy_sym()
                                && fresh_enough
                                && r_hello.nat.v4_anchor.is_some()
                            {
                                // Zero-extra-RTT PredictDelta: Source is Cone, Host is SymEasy; use Host's Hello anchor immediately.
                                let host_anchor = r_hello.nat.v4_anchor.unwrap();
                                let start_after =
                                    compute_start_after(local_sig_rtt, r_hello.signal_rtt_ms);
                                let sync = StageSyncPayload {
                                    stage: 1,
                                    mode: SyncMode::PredictDelta,
                                    start_after_ms: start_after,
                                    anchor_addr: Some(host_anchor),
                                    delta: r_hello.nat.v4_delta,
                                    spray_sockets: 8,
                                    probe_count: 192, // signals fast zero-RTT mode to Host
                                    port_pool: r_hello.nat.v4_port_hint,
                                };
                                let _ = sig.send_stage_sync(&sync).await;
                                if let Some(sidx) = v4_sock_idx {
                                    launch_cone_predict_sweep(
                                        pool.entries[sidx].sock.clone(),
                                        host_anchor,
                                        r_hello.nat.v4_delta,
                                        start_after,
                                        96,
                                        factory.is_simulated(),
                                        started,
                                        crypto,
                                        &mut spray_tasks,
                                    );
                                }
                            } else {
                                let anchor = if local_kind.is_easy_sym() {
                                    if fresh_enough && probe.profile.v4_anchor.is_some() {
                                        probe.profile.v4_anchor
                                    } else {
                                        refresh_for_kind(factory.as_ref(), probe)
                                            .await
                                            .or(local_srflx)
                                    }
                                } else {
                                    None
                                };
                                let start_after =
                                    compute_start_after(local_sig_rtt, r_hello.signal_rtt_ms);
                                let sync = StageSyncPayload {
                                    stage: 1,
                                    mode: SyncMode::PredictDelta,
                                    start_after_ms: start_after,
                                    anchor_addr: anchor,
                                    delta: probe.profile.v4_delta,
                                    spray_sockets: 8,
                                    probe_count: 96,
                                    port_pool: probe.profile.v4_port_hint,
                                };
                                let _ = sig.send_stage_sync(&sync).await;

                                if local_kind.is_easy_sym() && !remote_kind.is_easy_sym() {
                                    if let Some(dst) = peer_srflx {
                                        launch_sym_easy_side(
                                            factory.as_ref(),
                                            probe,
                                            pool,
                                            &mut spray_tasks,
                                            dst,
                                            start_after,
                                            8,
                                            started,
                                            crypto,
                                        );
                                    }
                                }
                            }
                        } else if fresh_enough
                            && probe.profile.v4_anchor.is_some()
                            && r_hello.nat.v4_anchor.is_some()
                        {
                            // Zero-extra-RTT DualPredict: both anchors are fresh from Hello.
                            let src_anchor = probe.profile.v4_anchor.unwrap();
                            let host_anchor = r_hello.nat.v4_anchor.unwrap();
                            let host_residual_wait = 15u64;
                            let src_wait = host_residual_wait;
                            let sync = StageSyncPayload {
                                stage: 1,
                                mode: SyncMode::DualPredict,
                                start_after_ms: host_residual_wait,
                                anchor_addr: Some(src_anchor),
                                delta: probe.profile.v4_delta,
                                spray_sockets: 1,
                                probe_count: 256, // signals zero-RTT DualPredict to Host
                                port_pool: probe.profile.v4_port_hint,
                            };
                            let _ = sig.send_stage_sync(&sync).await;
                            launch_dual_predict_side(
                                v4_sock_idx.map(|i| pool.entries[i].sock.clone()),
                                host_anchor,
                                r_hello.nat.v4_delta,
                                src_wait,
                                factory.is_simulated(),
                                started,
                                crypto,
                                &mut spray_tasks,
                            );
                        } else {
                            let anchor = refresh_for_kind(factory.as_ref(), probe)
                                .await
                                .or(local_srflx);
                            let start_after =
                                compute_start_after(local_sig_rtt, r_hello.signal_rtt_ms);
                            let sync = StageSyncPayload {
                                stage: 1,
                                mode: SyncMode::DualPredict,
                                start_after_ms: start_after,
                                anchor_addr: anchor,
                                delta: probe.profile.v4_delta,
                                spray_sockets: 1,
                                probe_count: 128,
                                port_pool: probe.profile.v4_port_hint,
                            };
                            let _ = sig.send_stage_sync(&sync).await;
                        }
                        let stage1_wait_ms = if local_kind.is_easy_sym() && remote_kind.is_easy_sym() {
                            650
                        } else {
                            1400
                        };
                        stage_timer = tokio::time::Instant::now() + Duration::from_millis(stage1_wait_ms);
                    } else if any_sym && !opts.disable_sym_birthday && !stage2_done {
                        stage = 2;
                        stage2_done = true;
                        let start_after = 15u64;
                        let (spray_sockets, probe_count) = birthday_params(factory.as_ref());
                        let sync = StageSyncPayload {
                            stage: 2,
                            mode: SyncMode::BirthdaySpray,
                            start_after_ms: start_after,
                            anchor_addr: None,
                            delta: 0,
                            spray_sockets,
                            probe_count,
                            port_pool: probe.profile.v4_port_hint,
                        };
                        let _ = sig.send_stage_sync(&sync).await;
                        launch_birthday_side(
                            role,
                            factory.as_ref(),
                            probe,
                            &r_hello.nat,
                            best_v4_srflx(&remote_cands),
                            start_after,
                            spray_sockets,
                            probe_count,
                            pool,
                            &mut spray_tasks,
                            started,
                            crypto,
                        );
                        stage_timer = tokio::time::Instant::now() + opts.total_timeout;
                    }
                } else if stage == 1 && now >= stage_timer && !opts.disable_sym_birthday && !stage2_done {
                    stage = 2;
                    stage2_done = true;
                    abort_all(&mut spray_tasks).await;
                    if probe.profile.v4_kind.is_easy_sym() && r_hello.nat.v4_kind.is_easy_sym() {
                        let anchor = refresh_for_kind(factory.as_ref(), probe)
                            .await
                            .or_else(|| probe.v4_srflx.first().copied());
                        let sync = StageSyncPayload {
                            stage: 2,
                            mode: SyncMode::DualPredict,
                            start_after_ms: 40,
                            anchor_addr: anchor,
                            delta: probe.profile.v4_delta,
                            spray_sockets: 1,
                            probe_count: 128,
                            port_pool: probe.profile.v4_port_hint,
                        };
                        let _ = sig.send_stage_sync(&sync).await;
                    } else {
                        let start_after = 15u64;
                        let (spray_sockets, probe_count) = birthday_params(factory.as_ref());
                        let sync = StageSyncPayload {
                            stage: 2,
                            mode: SyncMode::BirthdaySpray,
                            start_after_ms: start_after,
                            anchor_addr: None,
                            delta: 0,
                            spray_sockets,
                            probe_count,
                            port_pool: probe.profile.v4_port_hint,
                        };
                        let _ = sig.send_stage_sync(&sync).await;
                        launch_birthday_side(
                            role,
                            factory.as_ref(),
                            probe,
                            &r_hello.nat,
                            best_v4_srflx(&remote_cands),
                            start_after,
                            spray_sockets,
                            probe_count,
                            pool,
                            &mut spray_tasks,
                            started,
                            crypto,
                        );
                    }
                    stage_timer = tokio::time::Instant::now() + opts.total_timeout;
                }
            }
        }

        let next_tick = [
            Some(deadline),
            if role == Role::Source && remote_hello.is_some() && confirming.is_none() && best_win.is_none()
                && (stage == 0 || (stage == 1 && !opts.disable_sym_birthday && !stage2_done)) {
                Some(stage_timer)
            } else {
                None
            },
            converge_at.filter(|_| confirming.is_none()),
            confirming.map(|(_, _, t, _)| t),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(deadline);

        tokio::select! {
            _ = tokio::time::sleep_until(next_tick) => {}

            upnp_res = async {
                if let Some(rx) = pending_upnp.as_mut() {
                    rx.await.ok().flatten()
                } else {
                    std::future::pending().await
                }
            }, if pending_upnp.is_some() => {
                pending_upnp = None;
                if let Some(lease) = upnp_res {
                    let ext = lease.external;
                    *active_upnp_lease = Some(lease);
                    let next_id = local_cands.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                    let cand = SignalCandidate {
                        id: next_id,
                        kind: CandidateKind::UpnpV4,
                        addr: ext,
                        pri: 220,
                    };
                    local_cands.push(cand.clone());
                    let sig_c = sig.clone();
                    tokio::spawn(async move {
                        let _ = sig_c.send_candidates(&CandidatesPayload { candidates: vec![cand] }).await;
                    });
                }
            }

            ev = sig_rx.recv(), if signal_open => {
                match ev {
                    Some(PeerSignalEvent::PeerFallbackV2) | Some(PeerSignalEvent::V3Unsupported) => {
                        abort_all(&mut stage0_tasks).await;
                        abort_all(&mut spray_tasks).await;
                        return Ok(WinResult::FallbackToV2);
                    }
                    Some(PeerSignalEvent::Closed(msg)) => {
                        if remote_hello.is_none() {
                            abort_all(&mut stage0_tasks).await;
                            abort_all(&mut spray_tasks).await;
                            return Err(msg);
                        }
                    }
                    Some(PeerSignalEvent::Hello(h)) => {
                        let first_hello = remote_hello.is_none();
                        for c in &h.candidates {
                            remote_cand_kinds.insert(c.addr, c.kind);
                            remote_cands.push(c.clone());
                            if c.kind != CandidateKind::LanV4
                                || has_plausible_lan(&probe.lan_v4, std::slice::from_ref(c))
                            {
                                spawn_stage0_for_cand(
                                    c,
                                    pool,
                                    &mut stage0_tasks,
                                    started,
                                    crypto,
                                    &mut tx_seq,
                                );
                            }
                        }
                        if first_hello {
                            let plausible_lan = has_plausible_lan(&probe.lan_v4, &remote_cands);
                            let both_v6 = probe.profile.v6_reachable && h.nat.v6_reachable;
                            let has_open_or_upnp = probe.profile.upnp_mapped
                                || h.nat.upnp_mapped
                                || probe.profile.v4_kind == NatKind::Open
                                || h.nat.v4_kind == NatKind::Open;
                            let has_fast_path = plausible_lan || both_v6 || has_open_or_upnp;
                            let local_kind = probe.profile.v4_kind;
                            let remote_kind = h.nat.v4_kind;
                            let stage0_ms = if !has_fast_path
                                && (local_kind.is_symmetric() || remote_kind.is_symmetric())
                            {
                                40
                            } else if plausible_lan
                                && (local_kind.is_symmetric() || remote_kind.is_symmetric())
                            {
                                200
                            } else if both_v6
                                && !plausible_lan
                                && !has_open_or_upnp
                                && (local_kind.is_symmetric() || remote_kind.is_symmetric())
                            {
                                350
                            } else {
                                1200
                            };
                            stage_timer = tokio::time::Instant::now() + Duration::from_millis(stage0_ms);
                            remote_hello = Some(h);
                        }
                    }
                    Some(PeerSignalEvent::Candidates(cands)) => {
                        for c in cands.candidates {
                            remote_cand_kinds.insert(c.addr, c.kind);
                            remote_cands.push(c.clone());
                            if c.kind != CandidateKind::LanV4
                                || has_plausible_lan(&probe.lan_v4, std::slice::from_ref(&c))
                            {
                                spawn_stage0_for_cand(
                                    &c,
                                    pool,
                                    &mut stage0_tasks,
                                    started,
                                    crypto,
                                    &mut tx_seq,
                                );
                            }
                        }
                    }
                    Some(PeerSignalEvent::StageSync(sync)) => {
                        match sync.mode {
                            SyncMode::PredictDelta => {
                                if role == Role::Host {
                                    if probe.profile.v4_kind.is_easy_sym() {
                                        if sync.probe_count == 192 && sync.anchor_addr.is_some() {
                                            // Fast zero-RTT PredictDelta: Source already used Host's Hello anchor.
                                            if let Some(dst) = best_v4_srflx(&remote_cands) {
                                                launch_sym_easy_side(
                                                    factory.as_ref(),
                                                    probe,
                                                    pool,
                                                    &mut spray_tasks,
                                                    dst,
                                                    0,
                                                    8,
                                                    started,
                                                    crypto,
                                                );
                                            }
                                        } else {
                                            let anchor = refresh_for_kind(factory.as_ref(), probe)
                                                .await
                                                .or_else(|| probe.v4_srflx.first().copied());
                                            let reply = StageSyncPayload {
                                                stage: 1,
                                                mode: SyncMode::PredictDelta,
                                                start_after_ms: 40,
                                                anchor_addr: anchor,
                                                delta: probe.profile.v4_delta,
                                                spray_sockets: 8,
                                                probe_count: 96,
                                                port_pool: probe.profile.v4_port_hint,
                                            };
                                            let _ = sig.send_stage_sync(&reply).await;
                                            if let Some(dst) = best_v4_srflx(&remote_cands) {
                                                launch_sym_easy_side(
                                                    factory.as_ref(),
                                                    probe,
                                                    pool,
                                                    &mut spray_tasks,
                                                    dst,
                                                    40,
                                                    8,
                                                    started,
                                                    crypto,
                                                );
                                            }
                                        }
                                    } else if let Some(anchor) = sync.anchor_addr {
                                        // Host is Cone, Source is SymEasy: open cone filter immediately.
                                        if let Some(sidx) = v4_sock_idx {
                                            launch_cone_predict_sweep(
                                                pool.entries[sidx].sock.clone(),
                                                anchor,
                                                sync.delta,
                                                0,
                                                sync.probe_count.max(96),
                                                factory.is_simulated(),
                                                started,
                                                crypto,
                                                &mut spray_tasks,
                                            );
                                        }
                                    }
                                } else if role == Role::Source {
                                    if let (Some(anchor), Some(sidx)) = (sync.anchor_addr, v4_sock_idx) {
                                        launch_cone_predict_sweep(
                                            pool.entries[sidx].sock.clone(),
                                            anchor,
                                            sync.delta,
                                            sync.start_after_ms,
                                            sync.probe_count.max(96),
                                            factory.is_simulated(),
                                            started,
                                            crypto,
                                            &mut spray_tasks,
                                        );
                                    }
                                }
                            }
                            SyncMode::DualPredict => {
                                if role == Role::Host {
                                    if sync.probe_count == 256 {
                                        // Fast zero-RTT DualPredict: both sides already have Hello anchors.
                                        if let Some(peer_anchor) = sync.anchor_addr {
                                            launch_dual_predict_side(
                                                v4_sock_idx.map(|i| pool.entries[i].sock.clone()),
                                                peer_anchor,
                                                sync.delta,
                                                sync.start_after_ms,
                                                factory.is_simulated(),
                                                started,
                                                crypto,
                                                &mut spray_tasks,
                                            );
                                        }
                                    } else {
                                        let anchor = refresh_for_kind(factory.as_ref(), probe)
                                            .await
                                            .or_else(|| probe.v4_srflx.first().copied());
                                        let reply = StageSyncPayload {
                                            stage: 1,
                                            mode: SyncMode::DualPredict,
                                            start_after_ms: 40,
                                            anchor_addr: anchor,
                                            delta: probe.profile.v4_delta,
                                            spray_sockets: 1,
                                            probe_count: 128,
                                            port_pool: probe.profile.v4_port_hint,
                                        };
                                        let _ = sig.send_stage_sync(&reply).await;
                                        if let Some(peer_anchor) = sync.anchor_addr {
                                            let host_wait = 40u64;
                                            launch_dual_predict_side(
                                                v4_sock_idx.map(|i| pool.entries[i].sock.clone()),
                                                peer_anchor,
                                                sync.delta,
                                                host_wait,
                                                factory.is_simulated(),
                                                started,
                                                crypto,
                                                &mut spray_tasks,
                                            );
                                        }
                                    }
                                } else if role == Role::Source {
                                    if let Some(peer_anchor) = sync.anchor_addr {
                                        launch_dual_predict_side(
                                            v4_sock_idx.map(|i| pool.entries[i].sock.clone()),
                                            peer_anchor,
                                            sync.delta,
                                            sync.start_after_ms,
                                            factory.is_simulated(),
                                            started,
                                            crypto,
                                            &mut spray_tasks,
                                        );
                                    }
                                }
                            }
                            SyncMode::BirthdaySpray => {
                                if role == Role::Host && !opts.disable_sym_birthday && !stage2_done {
                                    stage = 2;
                                    stage2_done = true;
                                    if let Some(ref r_hello) = remote_hello {
                                        launch_birthday_side(
                                            role,
                                            factory.as_ref(),
                                            probe,
                                            &r_hello.nat,
                                            best_v4_srflx(&remote_cands),
                                            sync.start_after_ms,
                                            sync.spray_sockets,
                                            sync.probe_count,
                                            pool,
                                            &mut spray_tasks,
                                            started,
                                            crypto,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Some(PeerSignalEvent::PunchWin(_)) => {}
                    None => signal_open = false,
                }
            }

            pkt = pkt_rx.recv() => {
                let Some(IncomingPacket::Punch { sock_idx, src, frame }) = pkt else {
                    continue;
                };
                match frame.kind {
                    FrameKind::Ping => {
                        let pong = PunchFrame {
                            kind: FrameKind::Pong,
                            stage: frame.stage,
                            flags: 0,
                            tx_id: frame.tx_id,
                            cand_id: frame.cand_id,
                            send_ts_ms: frame.send_ts_ms,
                        };
                        let sock = pool.entries[sock_idx].sock.clone();
                        let _ = sock.send_to(&pong.encode(crypto), src).await;
                        // Triggered reverse Ping so the peer also sees bidirectional confirmation
                        let now = Instant::now();
                        let should_trigger = triggered_last
                            .get(&(sock_idx, src))
                            .is_none_or(|last| now.duration_since(*last) >= Duration::from_millis(180));
                        if should_trigger {
                            triggered_last.insert((sock_idx, src), now);
                            let ping = PunchFrame {
                                kind: FrameKind::Ping,
                                stage,
                                flags: 0,
                                tx_id: tx_seq,
                                cand_id: 0,
                                send_ts_ms: started.elapsed().as_millis() as u32,
                            };
                            tx_seq += 1;
                            let _ = sock.send_to(&ping.encode(crypto), src).await;
                        }
                    }
                    FrameKind::Pong => {
                        if role == Role::Source {
                            let rtt = (started.elapsed().as_millis() as u32)
                                .saturating_sub(frame.send_ts_ms)
                                .min(5000);
                            let kind = remote_cand_kinds.get(&src).copied();
                            let score = path_bonus(kind, src) - rtt as i32;
                            let replace = best_win
                                .as_ref()
                                .is_none_or(|cur| score > cur.score);
                            if replace {
                                best_win = Some(WonCandidate {
                                    sock_idx,
                                    peer: src,
                                    score,
                                });
                                let wait_ms = if stage >= 1 {
                                    0
                                } else {
                                    let plausible_lan =
                                        has_plausible_lan(&probe.lan_v4, &remote_cands);
                                    let both_v6 = probe.profile.v6_reachable
                                        && remote_hello
                                            .as_ref()
                                            .is_some_and(|h| h.nat.v6_reachable);
                                    if (plausible_lan && score < 900)
                                        || (both_v6 && score < 250)
                                    {
                                        35
                                    } else {
                                        0
                                    }
                                };
                                converge_at = Some(
                                    tokio::time::Instant::now() + Duration::from_millis(wait_ms),
                                );
                            }
                        }
                    }
                    FrameKind::Confirm => {
                        if role == Role::Host {
                            let ack = PunchFrame {
                                kind: FrameKind::ConfirmAck,
                                stage: frame.stage,
                                flags: 0,
                                tx_id: frame.tx_id,
                                cand_id: frame.cand_id,
                                send_ts_ms: frame.send_ts_ms,
                            };
                            let sock = pool.entries[sock_idx].sock.clone();
                            let encoded = ack.encode(crypto);
                            let _ = sock.send_to(&encoded, src).await;
                            let _ = sock.send_to(&encoded, src).await;
                            tokio::time::sleep(Duration::from_millis(15)).await;
                            let _ = sock.send_to(&encoded, src).await;
                            host_acked = Some((sock_idx, src));
                        }
                    }
                    FrameKind::ConfirmAck => {
                        if role == Role::Source {
                            if let Some((win_idx, win_peer, _, _)) = confirming {
                                if sock_idx == win_idx && src == win_peer {
                                    abort_all(&mut stage0_tasks).await;
                                    abort_all(&mut spray_tasks).await;
                                    let fp = remote_hello
                                        .as_ref()
                                        .map(|h| h.fingerprint.clone())
                                        .unwrap_or_default();
                                    return Ok(WinResult::Won {
                                        sock_idx: win_idx,
                                        peer: win_peer,
                                        fingerprint: fp,
                                    });
                                }
                            }
                        }
                    }
                }

                if role == Role::Host {
                    if let Some((win_idx, win_peer)) = host_acked {
                        abort_all(&mut stage0_tasks).await;
                        abort_all(&mut spray_tasks).await;
                        return Ok(WinResult::Won {
                            sock_idx: win_idx,
                            peer: win_peer,
                            fingerprint: String::new(),
                        });
                    }
                }
            }
        }
    }
}

async fn abort_all(tasks: &mut Vec<JoinHandle<()>>) {
    for task in tasks.iter() {
        task.abort();
    }
    for task in tasks.drain(..) {
        let _ = task.await;
    }
}

fn has_plausible_lan(local_lans: &[SocketAddr], remote_cands: &[SignalCandidate]) -> bool {
    for l in local_lans {
        if let IpAddr::V4(lip) = l.ip() {
            let lo = lip.octets();
            for r in remote_cands {
                if r.kind == CandidateKind::LanV4 {
                    if let IpAddr::V4(rip) = r.addr.ip() {
                        let ro = rip.octets();
                        if lo[0] == ro[0] && lo[1] == ro[1] && lo[2] == ro[2] {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn best_v4_srflx(cands: &[SignalCandidate]) -> Option<SocketAddr> {
    cands
        .iter()
        .filter(|c| matches!(c.kind, CandidateKind::UpnpV4 | CandidateKind::SrflxV4))
        .max_by_key(|c| c.pri)
        .map(|c| c.addr)
}

fn compute_start_after(local_rtt: u32, peer_rtt: u32) -> u64 {
    let half = (local_rtt + peer_rtt) / 2;
    (half as u64 + 15).clamp(15, 160)
}

fn birthday_params(factory: &dyn UdpSocketFactory) -> (usize, usize) {
    if factory.is_simulated() {
        return (256, 512);
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        (128, 512)
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        (256, 512)
    }
}

async fn refresh_for_kind(
    factory: &dyn UdpSocketFactory,
    probe: &ProbeResult,
) -> Option<SocketAddr> {
    let iface = probe.v4_iface.as_ref()?;
    let primary = probe.primary_stun_v4?;
    let target = if probe.profile.v4_kind == NatKind::SymPortPreserve {
        SocketAddr::new(primary.ip(), STUN_ALT_PORT)
    } else {
        primary
    };
    let tmp_sock = factory.bind_v4(iface.ip, 0, iface.if_index).ok()?;
    refresh_anchor_port(tmp_sock.as_ref(), target).await
}

#[allow(clippy::too_many_arguments)]
fn launch_sym_easy_side(
    factory: &dyn UdpSocketFactory,
    probe: &ProbeResult,
    pool: &mut SocketPool,
    tasks: &mut Vec<JoinHandle<()>>,
    target: SocketAddr,
    start_after_ms: u64,
    extra_sockets: usize,
    started: Instant,
    crypto: &PunchCrypto,
) {
    let Some(ref iface) = probe.v4_iface else {
        return;
    };
    let extras = factory.bind_ephemeral_v4_many(iface.ip, extra_sockets, iface.if_index);
    let mut sock_handles = Vec::new();
    for s in extras {
        if let Ok(local) = s.local_addr() {
            let idx = pool.add(s.clone(), local);
            sock_handles.push((idx, s));
        }
    }
    if let Some(ref s1) = probe.v4_sock {
        sock_handles.push((0, s1.clone()));
    }
    let crypto = crypto.clone();
    tasks.push(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(start_after_ms)).await;
        for wave in 0..3u64 {
            for (i, (_, sock)) in sock_handles.iter().enumerate() {
                if wave == 0 {
                    let _ = sock.set_ttl_v4(3);
                } else {
                    let _ = sock.set_ttl_v4(64);
                }
                let frame = PunchFrame {
                    kind: FrameKind::Ping,
                    stage: 1,
                    flags: u8::from(wave == 0),
                    tx_id: 10_000 + wave * 100 + i as u64,
                    cand_id: 0,
                    send_ts_ms: started.elapsed().as_millis() as u32,
                };
                let _ = sock.send_to(&frame.encode(&crypto), target).await;
            }
            tokio::time::sleep(Duration::from_millis(if wave == 0 { 25 } else { 180 })).await;
        }
    }));
}

#[allow(clippy::too_many_arguments)]
fn launch_cone_predict_sweep(
    sock: Arc<dyn UdpSocketLike>,
    anchor: SocketAddr,
    delta: i16,
    start_after_ms: u64,
    probe_count: usize,
    is_sim: bool,
    started: Instant,
    crypto: &PunchCrypto,
    tasks: &mut Vec<JoinHandle<()>>,
) {
    let ports = build_predict_ports(anchor.port(), delta, probe_count);
    let ip = anchor.ip();
    let crypto = crypto.clone();
    let batch_size = if is_sim { 8 } else { 4 };
    let pacing_ms = if is_sim { 2 } else { 8 };
    tasks.push(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(start_after_ms)).await;
        for (i, chunk) in ports.chunks(batch_size).enumerate() {
            for (j, &port) in chunk.iter().enumerate() {
                let frame = PunchFrame {
                    kind: FrameKind::Ping,
                    stage: 1,
                    flags: 0,
                    tx_id: 20_000 + (i * batch_size + j) as u64,
                    cand_id: 0,
                    send_ts_ms: started.elapsed().as_millis() as u32,
                };
                let _ = sock
                    .send_to(&frame.encode(&crypto), SocketAddr::new(ip, port))
                    .await;
            }
            tokio::time::sleep(Duration::from_millis(pacing_ms)).await;
        }
    }));
}

fn build_predict_ports(anchor: u16, delta: i16, limit: usize) -> Vec<u16> {
    let sign: i32 = if delta < 0 { -1 } else { 1 };
    let step = delta.unsigned_abs().max(1) as i32;
    let mut ports = Vec::with_capacity(limit);
    let mut seen = HashSet::new();

    // Exact step multiples first
    for k in 1..=32i32 {
        let p = anchor as i32 + sign * step * k;
        if (1024..=65535).contains(&p) && seen.insert(p as u16) {
            ports.push(p as u16);
        }
    }
    // Dense forward window to tolerate background port steals (N+k drift)
    for offset in 1..=80i32 {
        let p = anchor as i32 + sign * offset;
        if (1024..=65535).contains(&p) && seen.insert(p as u16) {
            ports.push(p as u16);
        }
    }
    // Small backward window in case of slight reorder
    for offset in 1..=12i32 {
        let p = anchor as i32 - sign * offset;
        if (1024..=65535).contains(&p) && seen.insert(p as u16) {
            ports.push(p as u16);
        }
    }
    ports.truncate(limit);
    ports
}

fn build_dual_predict_ports(anchor: u16, delta: i16) -> Vec<u16> {
    let sign: i32 = if delta < 0 { -1 } else { 1 };
    let step = delta.unsigned_abs().max(1) as i32;
    let base = anchor as i32;
    let mut rng = rand::rngs::StdRng::from_entropy();
    let mut out = Vec::with_capacity(320);
    let mut seen = HashSet::new();

    // Strictly unique, drift-compensated shuffled blocks so NAT allocation advances 1:1 with index
    // while tracking ~10-15% concurrent background port-steal jitter (slope ~1.12..1.15).
    // (start_off, block_len, block_stride, num_blocks)
    let phases: &[(i32, usize, usize, usize)] = &[
        (1, 12, 12, 5),   // Phase A: offsets 1..=60 (zero gap for 0..8% drift)
        (64, 14, 16, 8),  // Phase B: slope 1.14 across offsets 64..=190
        (194, 20, 23, 6), // Phase C: slope 1.15 across offsets 194..=328
    ];

    for &(start_off, block_len, block_stride, num_blocks) in phases {
        for b in 0..num_blocks {
            let b_start = start_off + (b * block_stride) as i32;
            let mut block: Vec<i32> = (b_start..b_start + block_len as i32).collect();
            block.shuffle(&mut rng);
            for off in block {
                let p = base + sign * (off * step);
                if (1024..=65535).contains(&p) && seen.insert(p as u16) {
                    out.push(p as u16);
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn launch_dual_predict_side(
    sock: Option<Arc<dyn UdpSocketLike>>,
    peer_anchor: SocketAddr,
    peer_delta: i16,
    start_after_ms: u64,
    is_sim: bool,
    started: Instant,
    crypto: &PunchCrypto,
    tasks: &mut Vec<JoinHandle<()>>,
) {
    let Some(sock) = sock else { return };
    let ip = peer_anchor.ip();
    let ports = build_dual_predict_ports(peer_anchor.port(), peer_delta);
    let crypto = crypto.clone();
    let chunk_size = if is_sim { 2 } else { 1 };
    let pacing_ms = if is_sim { 2 } else { 4 };
    tasks.push(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(start_after_ms)).await;
        let mut prev_window: Vec<u16> = Vec::new();
        let mut cur_window: Vec<u16> = Vec::with_capacity(12);
        let mut tx = 30_000u64;
        for chunk in ports.chunks(chunk_size) {
            for &target_port in chunk {
                let frame = PunchFrame {
                    kind: FrameKind::Ping,
                    stage: 1,
                    flags: 0,
                    tx_id: tx,
                    cand_id: 0,
                    send_ts_ms: started.elapsed().as_millis() as u32,
                };
                tx += 1;
                let _ = sock
                    .send_to(&frame.encode(&crypto), SocketAddr::new(ip, target_port))
                    .await;
                cur_window.push(target_port);
            }
            tokio::time::sleep(Duration::from_millis(pacing_ms)).await;

            // Re-ping already-allocated ports from the previous window to survive packet loss
            // and timing skew without consuming any new symmetric NAT ports.
            if cur_window.len() >= 12 {
                for rp_chunk in prev_window.chunks(4) {
                    for &rp in rp_chunk {
                        let frame = PunchFrame {
                            kind: FrameKind::Ping,
                            stage: 1,
                            flags: 0,
                            tx_id: tx,
                            cand_id: 0,
                            send_ts_ms: started.elapsed().as_millis() as u32,
                        };
                        tx += 1;
                        let _ = sock
                            .send_to(&frame.encode(&crypto), SocketAddr::new(ip, rp))
                            .await;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                prev_window = std::mem::take(&mut cur_window);
            }
        }
        // Final re-ping pass over tail windows
        prev_window.extend(cur_window);
        if !prev_window.is_empty() {
            tokio::time::sleep(Duration::from_millis(15)).await;
            for rp_chunk in prev_window.chunks(4) {
                for &rp in rp_chunk {
                    let frame = PunchFrame {
                        kind: FrameKind::Ping,
                        stage: 1,
                        flags: 0,
                        tx_id: tx,
                        cand_id: 0,
                        send_ts_ms: started.elapsed().as_millis() as u32,
                    };
                    tx += 1;
                    let _ = sock
                        .send_to(&frame.encode(&crypto), SocketAddr::new(ip, rp))
                        .await;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }));
}

#[allow(clippy::too_many_arguments)]
fn launch_birthday_side(
    role: Role,
    factory: &dyn UdpSocketFactory,
    probe: &ProbeResult,
    remote_nat: &NatProfile,
    peer_srflx: Option<SocketAddr>,
    start_after_ms: u64,
    spray_sockets: usize,
    probe_count: usize,
    pool: &mut SocketPool,
    tasks: &mut Vec<JoinHandle<()>>,
    started: Instant,
    crypto: &PunchCrypto,
) {
    let Some(target) = peer_srflx else { return };
    let local_sym = probe.profile.v4_kind.is_symmetric();
    let remote_sym = remote_nat.v4_kind.is_symmetric();

    // Determine role in birthday attack:
    // - Hard (symmetric) opens N sockets and fires to Easy's stable port.
    // - Easy opens 1 socket and sprays M stratified random ports on Hard.
    // - If both are Hard (or neither classified clearly), Source takes spray or both open N/2 sockets.
    let act_as_hard = if local_sym && !remote_sym {
        true
    } else if !local_sym && remote_sym {
        false
    } else {
        role == Role::Host
    };

    if act_as_hard {
        let Some(ref iface) = probe.v4_iface else {
            return;
        };
        let n = if local_sym && remote_sym {
            (spray_sockets / 2).max(64)
        } else {
            spray_sockets
        };
        let sockets = factory.bind_ephemeral_v4_many(iface.ip, n, iface.if_index);
        let mut hard_entries = Vec::with_capacity(sockets.len());
        for s in sockets {
            if let Ok(local) = s.local_addr() {
                let idx = pool.add(s.clone(), local);
                hard_entries.push((idx, s));
            }
        }
        let crypto = crypto.clone();
        let is_sim = factory.is_simulated();
        let wave_gap_ms = if is_sim { 10 } else { 20 };
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(start_after_ms)).await;
            let wave_size = (hard_entries.len() / 4).max(16);
            // Wave 1: TTL=3 warmup then normal TTL
            for (w_idx, chunk) in hard_entries.chunks(wave_size).enumerate() {
                for (i, (_, sock)) in chunk.iter().enumerate() {
                    let _ = sock.set_ttl_v4(3);
                    let warm = PunchFrame {
                        kind: FrameKind::Ping,
                        stage: 2,
                        flags: 1,
                        tx_id: 40_000 + (w_idx * wave_size + i) as u64,
                        cand_id: 0,
                        send_ts_ms: started.elapsed().as_millis() as u32,
                    };
                    let _ = sock.send_to(&warm.encode(&crypto), target).await;
                    let _ = sock.set_ttl_v4(64);
                    let real = PunchFrame {
                        kind: FrameKind::Ping,
                        stage: 2,
                        flags: 0,
                        tx_id: 45_000 + (w_idx * wave_size + i) as u64,
                        cand_id: 0,
                        send_ts_ms: started.elapsed().as_millis() as u32,
                    };
                    let _ = sock.send_to(&real.encode(&crypto), target).await;
                }
                tokio::time::sleep(Duration::from_millis(wave_gap_ms)).await;
            }
            // Staggered keepalive re-ping passes overlapping Easy's scan window
            let re_ping_waits_ms: &[u64] = if is_sim { &[110, 150, 220] } else { &[160, 260, 480] };
            let batch_pause_ms = if is_sim { 5 } else { 10 };
            for (pass_idx, &wait_ms) in re_ping_waits_ms.iter().enumerate() {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                for (i, (_, sock)) in hard_entries.iter().enumerate() {
                    let frame = PunchFrame {
                        kind: FrameKind::Ping,
                        stage: 2,
                        flags: 0,
                        tx_id: 50_000 + (pass_idx as u64) * 1000 + i as u64,
                        cand_id: 0,
                        send_ts_ms: started.elapsed().as_millis() as u32,
                    };
                    let _ = sock.send_to(&frame.encode(&crypto), target).await;
                    if i % 64 == 63 {
                        tokio::time::sleep(Duration::from_millis(batch_pause_ms)).await;
                    }
                }
            }
        }));
    } else {
        let Some(ref sock) = probe.v4_sock else {
            return;
        };
        let sock = sock.clone();
        let ports = stratified_random_ports(remote_nat.v4_port_hint, probe_count + 256);
        let ip = target.ip();
        let crypto = crypto.clone();
        let batch_size = if factory.is_simulated() { 8 } else { 4 };
        let pacing_ms = if factory.is_simulated() { 3 } else { 10 };
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(start_after_ms)).await;
            for (i, chunk) in ports.chunks(batch_size).enumerate() {
                for (j, &port) in chunk.iter().enumerate() {
                    let frame = PunchFrame {
                        kind: FrameKind::Ping,
                        stage: 2,
                        flags: 0,
                        tx_id: 60_000 + (i * batch_size + j) as u64,
                        cand_id: 0,
                        send_ts_ms: started.elapsed().as_millis() as u32,
                    };
                    let _ = sock
                        .send_to(&frame.encode(&crypto), SocketAddr::new(ip, port))
                        .await;
                }
                tokio::time::sleep(Duration::from_millis(pacing_ms)).await;
            }
        }));
    }
}

pub fn stratified_random_ports(hint: PortPoolHint, count: usize) -> Vec<u16> {
    let mut rng = rand::rngs::StdRng::from_entropy();
    let (primary_start, primary_end, primary_ratio): (u16, u16, usize) = match hint {
        PortPoolHint::Iana49k => (49152, 65535, (count * 80) / 100),
        PortPoolHint::High32k => (32768, 65535, (count * 80) / 100),
        PortPoolHint::Full => (32768, 65535, (count * 60) / 100),
    };

    let mut primary_pool: Vec<u16> = (primary_start..=primary_end).collect();
    primary_pool.shuffle(&mut rng);
    let mut chosen: Vec<u16> = primary_pool.into_iter().take(primary_ratio).collect();
    let mut seen: HashSet<u16> = chosen.iter().copied().collect();

    if chosen.len() < count {
        let mut rest: Vec<u16> = (1024..primary_start).collect();
        rest.shuffle(&mut rng);
        for p in rest {
            if chosen.len() >= count {
                break;
            }
            if seen.insert(p) {
                chosen.push(p);
            }
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        quic, raw,
        signal_v3::test_support::{InMemorySignalEndpoint, InMemorySignalHub},
        sim_nat::{
            next_sim_wan_ip, sim_stun_endpoints, EndpointSpec, NatBehavior, SimConfig, SimInternet,
            SIM_STUN_V6,
        },
        Stats,
    };
    use std::net::{Ipv4Addr, Ipv6Addr};
    use tokio::sync::mpsc as asynchronous;

    fn make_spec(
        lan_last: u8,
        nat: Option<NatBehavior>,
        v6: Option<Ipv6Addr>,
        v6_firewall: bool,
        upnp_enabled: bool,
    ) -> EndpointSpec {
        let wan = nat.as_ref().map(|_| next_sim_wan_ip());
        let lan = match nat {
            Some(NatBehavior::Open) => wan,
            Some(_) => Some(Ipv4Addr::new(192, 168, lan_last, 10)),
            None => None,
        };
        EndpointSpec {
            lan_v4: lan,
            wan_v4: wan,
            nat_v4: nat,
            v6,
            v6_firewall,
            upnp_enabled,
        }
    }

    #[tokio::test]
    async fn nat_probe_classifies_all_nat_behaviors() {
        let inet = SimInternet::new(SimConfig {
            latency_ms: 2,
            jitter_ms: 0,
            loss_rate: 0.0,
            seed: 101,
        });
        let cases = vec![
            ("open", make_spec(1, Some(NatBehavior::Open), None, false, false), NatKind::Open),
            ("full_cone", make_spec(2, Some(NatBehavior::FullCone), None, false, false), NatKind::Cone),
            ("port_restricted", make_spec(3, Some(NatBehavior::PortRestrictedCone), None, false, false), NatKind::Cone),
            ("sym_preserve", make_spec(4, Some(NatBehavior::SymPortPreserve { delta: 2 }), None, false, false), NatKind::SymPortPreserve),
            ("sym_inc", make_spec(5, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 42000, jitter_prob: 0.0 }), None, false, false), NatKind::SymEasyInc),
            ("sym_dec", make_spec(6, Some(NatBehavior::SymEasyDec { delta: 1, base_port: 52000 }), None, false, false), NatKind::SymEasyDec),
            ("sym_hard_32k", make_spec(7, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), None, false, false), NatKind::SymHard),
            ("double_nat", make_spec(8, Some(NatBehavior::DoubleNat {
                inner: Box::new(NatBehavior::PortRestrictedCone),
                outer: Box::new(NatBehavior::SymEasyInc { delta: 2, base_port: 44000, jitter_prob: 0.0 }),
            }), None, false, false), NatKind::SymEasyInc),
        ];

        for (label, spec, expected) in cases {
            let ep = inet.add_endpoint(spec);
            let res = probe_nat_profile(
                ep,
                None,
                Some(sim_stun_endpoints()),
                None,
                &[],
            )
            .await;
            assert_eq!(
                res.profile.v4_kind, expected,
                "case {label}: got {:?}, expected {:?}",
                res.profile.v4_kind, expected
            );
        }

        let ep_v6 = inet.add_endpoint(make_spec(
            9,
            Some(NatBehavior::PortRestrictedCone),
            Some(Ipv6Addr::new(0x2001, 0x0db8, 0x10, 0, 0, 0, 0, 2)),
            true,
            false,
        ));
        let res_v6 = probe_nat_profile(
            ep_v6,
            None,
            Some(sim_stun_endpoints()),
            Some(SIM_STUN_V6),
            &[],
        )
        .await;
        assert!(res_v6.profile.v6_reachable, "expected IPv6 reachable through SPI firewall");
    }

    async fn run_single_sim_punch(
        inet: &Arc<SimInternet>,
        hub: &Arc<InMemorySignalHub>,
        id: &str,
        src_spec: EndpointSpec,
        host_spec: EndpointSpec,
        timeout: Duration,
    ) -> Result<(Path, Path, u128), String> {
        let src_ep = inet.add_endpoint(src_spec);
        let host_ep = inet.add_endpoint(host_spec);
        let key = [77u8; 32];
        let fp = "a".repeat(64);
        let stopping = Arc::new(AtomicBool::new(false));
        let started = Instant::now();

        let opts = PunchOptions {
            stun_override: Some(sim_stun_endpoints()),
            stun_v6_override: Some(SIM_STUN_V6),
            disable_sym_birthday: false,
            total_timeout: timeout,
        };

        let src_sig = Arc::new(InMemorySignalEndpoint {
            hub: hub.clone(),
            role: Role::Source,
            extra_stun: Vec::new(),
        });
        let host_sig = Arc::new(InMemorySignalEndpoint {
            hub: hub.clone(),
            role: Role::Host,
            extra_stun: Vec::new(),
        });

        let id_s = id.to_owned();
        let id_h = id.to_owned();
        let fp_h = fp.clone();
        let stop_s = stopping.clone();
        let stop_h = stopping.clone();
        let opts_s = opts.clone();
        let opts_h = opts;

        let (s_res, h_res) = tokio::join!(
            rendezvous_v3_with_deps(
                src_ep,
                src_sig,
                None,
                &id_s,
                "src-ticket",
                &key,
                Role::Source,
                None,
                opts_s,
                stop_s,
            ),
            rendezvous_v3_with_deps(
                host_ep,
                host_sig,
                None,
                &id_h,
                "host-ticket",
                &key,
                Role::Host,
                Some(&fp_h),
                opts_h,
                stop_h,
            )
        );

        let elapsed = started.elapsed().as_millis();
        match (s_res?, h_res?) {
            (RendezvousOutcome::Connected(sp), RendezvousOutcome::Connected(hp)) => {
                let mut buf = [0u8; 64];
                let mut got_ping = false;
                for _ in 0..4 {
                    sp.connection
                        .send(b"ping-data-plane")
                        .await
                        .map_err(|e| format!("send data: {e}"))?;
                    if let Ok(Ok(n)) = tokio::time::timeout(
                        Duration::from_millis(300),
                        hp.connection.recv(&mut buf),
                    )
                    .await
                    {
                        if &buf[..n] == b"ping-data-plane" {
                            got_ping = true;
                            break;
                        }
                    }
                }
                if !got_ping {
                    return Err("data plane ping timeout/mismatch".into());
                }

                let mut got_pong = false;
                for _ in 0..4 {
                    hp.connection
                        .send(b"pong-data-plane")
                        .await
                        .map_err(|e| format!("host send: {e}"))?;
                    if let Ok(Ok(n2)) = tokio::time::timeout(
                        Duration::from_millis(300),
                        sp.connection.recv(&mut buf),
                    )
                    .await
                    {
                        if &buf[..n2] == b"pong-data-plane" {
                            got_pong = true;
                            break;
                        }
                    }
                }
                if !got_pong {
                    return Err("data plane pong timeout/mismatch".into());
                }
                Ok((sp, hp, elapsed))
            }
            _ => Err("unexpected v2 fallback in v3 sim".into()),
        }
    }

    #[tokio::test]
    async fn punch_v3_nat_matrix_benchmark() {
        struct Cell {
            name: &'static str,
            trials: usize,
            min_pass: usize,
            make_pair: Box<dyn Fn(usize) -> (EndpointSpec, EndpointSpec)>,
        }

        let cells = vec![
            Cell {
                name: "UPnP/Open <-> SymHard(32k..65k)",
                trials: 3,
                min_pass: 3,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, true),
                )),
            },
            Cell {
                name: "PortRestricted <-> PortRestricted",
                trials: 3,
                min_pass: 3,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "IPv6-SPI <-> IPv6-SPI (even w/ SymHard v4)",
                trials: 3,
                min_pass: 3,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), Some(Ipv6Addr::new(0x2001, 0xdb8, 1, i as u16, 0, 0, 0, 1)), true, false),
                    make_spec(2, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), Some(Ipv6Addr::new(0x2001, 0xdb8, 2, i as u16, 0, 0, 0, 2)), true, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymPortPreserve",
                trials: 5,
                min_pass: 5,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::SymPortPreserve { delta: 1 }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymEasyInc(+1, jitter=15%)",
                trials: 10,
                min_pass: 9,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 41000 + (i as u16) * 200, jitter_prob: 0.15 }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymEasyInc(+2, jitter=15%)",
                trials: 10,
                min_pass: 9,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::SymEasyInc { delta: 2, base_port: 42000 + (i as u16) * 200, jitter_prob: 0.15 }), None, false, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymEasyDec(-1)",
                trials: 5,
                min_pass: 4,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymEasyDec { delta: 1, base_port: 55000 - (i as u16) * 200 }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "SymEasyInc(+1) <-> SymEasyInc(+1) (jitter=10%)",
                trials: 10,
                min_pass: 8,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 40000 + (i as u16) * 300, jitter_prob: 0.10 }), None, false, false),
                    make_spec(2, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 46000 + (i as u16) * 300, jitter_prob: 0.10 }), None, false, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymHard(49k..65k)",
                trials: 10,
                min_pass: 9,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::SymHardRandom { pool_start: 49152, pool_end: 65535 }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "PortRestricted <-> SymHard(32k..65k)",
                trials: 10,
                min_pass: 9,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), None, false, false),
                )),
            },
            Cell {
                name: "DoubleNat(PortRest+SymEasy) <-> PortRestricted",
                trials: 10,
                min_pass: 8,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::DoubleNat {
                        inner: Box::new(NatBehavior::PortRestrictedCone),
                        outer: Box::new(NatBehavior::SymEasyInc { delta: 1, base_port: 43000 + (i as u16) * 200, jitter_prob: 0.10 }),
                    }), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
        ];

        eprintln!("\n=== PiuLink Punch v3 NAT Matrix Benchmark ===");
        for (c_idx, cell) in cells.iter().enumerate() {
            let mut passed = 0usize;
            let mut total_ms = 0u128;
            for t in 0..cell.trials {
                let inet = SimInternet::new(SimConfig {
                    latency_ms: 8,
                    jitter_ms: 2,
                    loss_rate: 0.0,
                    seed: (c_idx as u64 + 1) * 1000 + t as u64,
                });
                let hub = InMemorySignalHub::new(20);
                let (s_spec, h_spec) = (cell.make_pair)(t);
                let id = format!("{:032x}", c_idx * 100 + t + 1);
                if let Ok((_, _, ms)) =
                    run_single_sim_punch(&inet, &hub, &id, s_spec, h_spec, Duration::from_secs(10))
                        .await
                {
                    passed += 1;
                    total_ms += ms;
                }
            }
            let avg_ms = if passed > 0 { total_ms / passed as u128 } else { 0 };
            let pct = (passed * 100) / cell.trials;
            eprintln!(
                "{:<48} | {}/{} ({:>3}%) | avg {}ms",
                cell.name, passed, cell.trials, pct, avg_ms
            );
            assert!(
                passed >= cell.min_pass,
                "cell '{}' passed {}/{}, required >= {}",
                cell.name,
                passed,
                cell.trials,
                cell.min_pass
            );
        }
    }

    #[tokio::test]
    async fn punch_v3_weak_network_loss_and_latency() {
        struct Cell {
            name: &'static str,
            trials: usize,
            min_pass: usize,
            make_pair: Box<dyn Fn(usize) -> (EndpointSpec, EndpointSpec)>,
        }

        let cells = vec![
            Cell {
                name: "WeakNet(35ms,3%loss) PortRestricted <-> PortRestricted",
                trials: 5,
                min_pass: 5,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::PortRestrictedCone), None, false, false),
                )),
            },
            Cell {
                name: "WeakNet(35ms,3%loss) IPv6-SPI <-> IPv6-SPI",
                trials: 5,
                min_pass: 5,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), Some(Ipv6Addr::new(0x2001, 0xdb8, 11, i as u16, 0, 0, 0, 1)), true, false),
                    make_spec(2, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), Some(Ipv6Addr::new(0x2001, 0xdb8, 22, i as u16, 0, 0, 0, 2)), true, false),
                )),
            },
            Cell {
                name: "WeakNet(35ms,3%loss) PortRest <-> SymEasyInc(+1,j=15%)",
                trials: 10,
                min_pass: 9,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 41000 + (i as u16) * 200, jitter_prob: 0.15 }), None, false, false),
                )),
            },
            Cell {
                name: "WeakNet(35ms,3%loss) SymEasyInc(+1) <-> SymEasyInc(+1)",
                trials: 10,
                min_pass: 8,
                make_pair: Box::new(|i| (
                    make_spec(1, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 40000 + (i as u16) * 300, jitter_prob: 0.10 }), None, false, false),
                    make_spec(2, Some(NatBehavior::SymEasyInc { delta: 1, base_port: 46000 + (i as u16) * 300, jitter_prob: 0.10 }), None, false, false),
                )),
            },
            Cell {
                name: "WeakNet(35ms,3%loss) PortRest <-> SymHard(32k..65k)",
                trials: 10,
                min_pass: 8,
                make_pair: Box::new(|_| (
                    make_spec(1, Some(NatBehavior::PortRestrictedCone), None, false, false),
                    make_spec(2, Some(NatBehavior::SymHardRandom { pool_start: 32768, pool_end: 65535 }), None, false, false),
                )),
            },
        ];

        eprintln!("\n=== PiuLink Punch v3 Weak-Network (35ms RTT/way, 3% loss) Benchmark ===");
        for (c_idx, cell) in cells.iter().enumerate() {
            let mut passed = 0usize;
            let mut total_ms = 0u128;
            for t in 0..cell.trials {
                let inet = SimInternet::new(SimConfig {
                    latency_ms: 35,
                    jitter_ms: 8,
                    loss_rate: 0.03,
                    seed: (c_idx as u64 + 50) * 1000 + t as u64,
                });
                let hub = InMemorySignalHub::new(60);
                let (s_spec, h_spec) = (cell.make_pair)(t);
                let id = format!("{:032x}", 5000 + c_idx * 100 + t + 1);
                match run_single_sim_punch(&inet, &hub, &id, s_spec, h_spec, Duration::from_secs(12)).await {
                    Ok((_, _, ms)) => {
                        passed += 1;
                        total_ms += ms;
                    }
                    Err(error) => eprintln!("{} trial {} failed: {}", cell.name, t + 1, error),
                }
            }
            let avg_ms = if passed > 0 { total_ms / passed as u128 } else { 0 };
            let pct = (passed * 100) / cell.trials;
            eprintln!(
                "{:<56} | {}/{} ({:>3}%) | avg {}ms",
                cell.name, passed, cell.trials, pct, avg_ms
            );
            assert!(
                passed >= cell.min_pass,
                "weak-net cell '{}' passed {}/{}, required >= {}",
                cell.name,
                passed,
                cell.trials,
                cell.min_pass
            );
        }
    }

    #[tokio::test]
    async fn punch_v3_falls_back_when_peer_uses_v2() {
        let inet = SimInternet::new(SimConfig::default());
        let hub = InMemorySignalHub::new(10);
        let id = "000000000000000000000000000000aa";
        hub.mark_v2_peer(id, Role::Host).await;

        let src_ep = inet.add_endpoint(make_spec(
            1,
            Some(NatBehavior::PortRestrictedCone),
            None,
            false,
            false,
        ));
        let src_sig = Arc::new(InMemorySignalEndpoint {
            hub,
            role: Role::Source,
            extra_stun: Vec::new(),
        });
        let outcome = rendezvous_v3_with_deps(
            src_ep,
            src_sig,
            None,
            id,
            "ticket",
            &[11u8; 32],
            Role::Source,
            None,
            PunchOptions {
                stun_override: Some(sim_stun_endpoints()),
                stun_v6_override: None,
                disable_sym_birthday: false,
                total_timeout: Duration::from_secs(3),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .expect("v3 outcome");

        assert!(matches!(outcome, RendezvousOutcome::FallbackToV2));
    }

    #[tokio::test]
    async fn punch_v3_quic_and_raw_end_to_end_over_sym_hard() {
        let inet = SimInternet::new(SimConfig {
            latency_ms: 8,
            jitter_ms: 2,
            loss_rate: 0.0,
            seed: 9999,
        });
        let hub = InMemorySignalHub::new(20);
        let id = "11111111222222223333333344444444";
        let (sp, hp, _) = run_single_sim_punch(
            &inet,
            &hub,
            id,
            make_spec(
                1,
                Some(NatBehavior::PortRestrictedCone),
                None,
                false,
                false,
            ),
            make_spec(
                2,
                Some(NatBehavior::SymHardRandom {
                    pool_start: 32768,
                    pool_end: 65535,
                }),
                None,
                false,
                false,
            ),
            Duration::from_secs(10),
        )
        .await
        .expect("punch over SymHard");

        let secret = [55u8; 32];
        let cert = quic::generate_ephemeral_cert().unwrap();
        let fp = cert.fingerprint.clone();

        let (s_qin, s_qrecv) = asynchronous::channel(64);
        let (s_qsend, s_qout) = asynchronous::channel(64);
        let (s_rin, _s_rrecv) = asynchronous::channel(64);
        let (_s_rsend, s_rout) = asynchronous::channel(64);

        let (h_qin, h_qrecv) = asynchronous::channel(64);
        let (h_qsend, h_qout) = asynchronous::channel(64);
        let (h_rin, _h_rrecv) = asynchronous::channel(64);
        let (_h_rsend, h_rout) = asynchronous::channel(64);

        let ov = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let s_r = tokio::spawn(crate::read_ice(sp.connection.clone(), s_qin, s_rin, ov.clone()));
        let s_w = tokio::spawn(crate::write_ice(sp.connection.clone(), s_qout, s_rout));
        let h_r = tokio::spawn(crate::read_ice(hp.connection.clone(), h_qin, h_rin, ov));
        let h_w = tokio::spawn(crate::write_ice(hp.connection.clone(), h_qout, h_rout));

        let s_sock = quic::Socket::new(sp.local, sp.peer, s_qsend, s_qrecv);
        let h_sock = quic::Socket::new(hp.local, hp.peer, h_qsend, h_qrecv);

        let (c_res, a_res) = tokio::time::timeout(
            Duration::from_secs(5),
            async {
                tokio::join!(
                    quic::connect(s_sock, &fp, Duration::from_secs(10)),
                    quic::accept(h_sock, cert, Duration::from_secs(10))
                )
            },
        )
        .await
        .expect("quic handshake timeout");
        let (_c_ep, c_conn) = c_res.expect("quic connect");
        let (_h_ep, h_conn) = a_res.expect("quic accept");

        let (auth_s, auth_h) = tokio::join!(
            quic::authenticate(&c_conn, Role::Source, id, "src", "host", &fp, &secret, false),
            quic::authenticate(&h_conn, Role::Host, id, "host", "src", &fp, &secret, false)
        );
        assert!(!auth_s.unwrap());
        assert!(!auth_h.unwrap());

        let (sender, _) = raw::pair(&secret, id, Role::Source, &raw::DEFAULT_PORTS, Arc::new(raw::Counters::default()));
        let (_, mut receiver) = raw::pair(&secret, id, Role::Host, &raw::DEFAULT_PORTS, Arc::new(raw::Counters::default()));
        let frames = sender.encode(48998, b"video-frame").unwrap();
        let decoded = receiver.decode(&frames[0]);
        assert_eq!(decoded, Some((48998, b"video-frame".to_vec())));
        let _: Stats = raw::Counters::default().snapshot(0);

        s_r.abort();
        s_w.abort();
        h_r.abort();
        h_w.abort();
    }
}
