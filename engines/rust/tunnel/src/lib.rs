pub mod c_abi;
pub mod device_id;
pub mod forward;
pub mod ice;
pub mod mobile_compat;
pub mod nat_probe;
pub mod net_iface;
pub mod punch;
pub mod quic;
pub mod raw;
pub mod relay;
pub mod signal_v3;
pub mod stun;
pub mod transport;
pub mod updates;
pub mod upnp;

#[cfg(target_os = "android")]
pub mod android_jni;

#[cfg(test)]
pub mod sim_nat;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use tokio::sync::{mpsc as asynchronous, oneshot};
use webrtc_util::Conn;
use zeroize::Zeroizing;

pub const FILE_TRANSFER_PORT: u16 = 48012;
pub const DESKTOP_FILE_RECEIVE_PORT: u16 = 48013;
const COMPANION_PORT: u16 = 48011;
pub const DEFAULT_TCP_PORTS: [u16; 4] = [48984, 48989, 49010, 48011];
pub const DEFAULT_UDP_PORTS: [u16; 4] = [48998, 48999, 49000, 49010];

const QUIC_QUEUE: usize = 512;
const MEDIA_QUEUE: usize = 2048;

pub type SocketBinder = dyn Fn(i32) -> io::Result<()> + Send + Sync;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Source,
    Host,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Source => "source",
            Role::Host => "host",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    #[serde(default)]
    pub service_base: String,
    pub lease_id: String,
    pub ticket: String,
    pub transport_key: String,
    pub source_client_id: String,
    pub host_client_id: String,
    #[serde(default, with = "optional_rfc3339")]
    pub expires_at: Option<OffsetDateTime>,
}

mod optional_rfc3339 {
    use serde::{self, Deserialize, Deserializer, Serializer};
    use time::{format_description::well_known::Rfc3339, OffsetDateTime};

    pub fn serialize<S>(value: &Option<OffsetDateTime>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(dt) => {
                let s = dt.format(&Rfc3339).map_err(serde::ser::Error::custom)?;
                serializer.serialize_some(&s)
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<OffsetDateTime>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<String>::deserialize(deserializer)?;
        match opt {
            None => Ok(None),
            Some(ref s) if s.is_empty() || s.starts_with("0001-01-01") => Ok(None),
            Some(s) => OffsetDateTime::parse(&s, &Rfc3339)
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    #[serde(rename = "TCPStreams")]
    pub tcp_streams: u64,
    #[serde(rename = "UDPPacketsSent")]
    pub udp_packets_sent: u64,
    #[serde(rename = "UDPPacketsRecv")]
    pub udp_packets_recv: u64,
    #[serde(rename = "UDPBytesSent")]
    pub udp_bytes_sent: u64,
    #[serde(rename = "UDPBytesRecv")]
    pub udp_bytes_recv: u64,
    #[serde(rename = "DroppedDatagrams")]
    pub dropped_datagrams: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputConfig {
    pub lease: Lease,
    pub client_id: String,
    pub role: Role,
    #[serde(default)]
    pub listen_host: String,
    #[serde(default)]
    pub forward_host: String,
    #[serde(default)]
    pub private_companion: bool,
    #[serde(default)]
    pub private_file_transfer_port: u16,
    #[serde(default)]
    pub ephemeral_file_port: bool,
    #[serde(default)]
    pub reverse_file_target_port: u16,
    #[serde(default)]
    pub tcp_ports: Vec<u16>,
    #[serde(default)]
    pub udp_ports: Vec<u16>,
    #[serde(default)]
    pub reverse_file_transfer: bool,
}

#[derive(Clone)]
pub struct Config {
    pub lease: Lease,
    pub client_id: String,
    pub role: Role,
    pub listen_host: String,
    pub forward_host: String,
    pub private_companion: bool,
    pub private_file_transfer_port: u16,
    pub ephemeral_file_port: bool,
    pub reverse_file_transfer: bool,
    pub reverse_file_target_port: u16,
    pub tcp_ports: Vec<u16>,
    pub udp_ports: Vec<u16>,
    pub startup_timeout: Duration,
    pub idle_timeout: Duration,
    pub allow_loopback_test: bool,
}

impl Config {
    pub fn from_input(input: InputConfig, ephemeral_file_port: bool, reverse_target: u16) -> Self {
        Self {
            lease: input.lease,
            client_id: input.client_id,
            role: input.role,
            listen_host: input.listen_host,
            forward_host: input.forward_host,
            private_companion: input.private_companion,
            private_file_transfer_port: input.private_file_transfer_port,
            ephemeral_file_port: ephemeral_file_port || input.ephemeral_file_port,
            reverse_file_transfer: input.reverse_file_transfer,
            reverse_file_target_port: if reverse_target == 0 {
                input.reverse_file_target_port
            } else {
                reverse_target
            },
            tcp_ports: input.tcp_ports,
            udp_ports: input.udp_ports,
            startup_timeout: Duration::ZERO,
            idle_timeout: Duration::ZERO,
            allow_loopback_test: false,
        }
    }

    pub fn normalize(
        &mut self,
        bound_bearer: bool,
    ) -> Result<(String, Zeroizing<[u8; 32]>), String> {
        if self.listen_host.is_empty() {
            self.listen_host = "127.0.0.1".into();
        }
        if self.forward_host.is_empty() {
            self.forward_host = "127.0.0.1".into();
        }
        if self.tcp_ports.is_empty() {
            self.tcp_ports.extend_from_slice(&DEFAULT_TCP_PORTS);
            if self.role == Role::Host || self.ephemeral_file_port {
                self.tcp_ports.push(FILE_TRANSFER_PORT);
            }
        }
        if self.udp_ports.is_empty() {
            self.udp_ports.extend_from_slice(&DEFAULT_UDP_PORTS);
        }
        if self.startup_timeout.is_zero() {
            self.startup_timeout = if bound_bearer {
                Duration::from_secs(28)
            } else {
                Duration::from_secs(30)
            };
        }
        if self.idle_timeout.is_zero() {
            self.idle_timeout = Duration::from_secs(45);
        }
        if self.reverse_file_target_port != 0
            && (self.role != Role::Source
                || !self.reverse_file_transfer
                || self.reverse_file_target_port != DESKTOP_FILE_RECEIVE_PORT)
        {
            return Err("invalid desktop file receive port".into());
        }
        if self.lease.lease_id.is_empty()
            || self.lease.ticket.is_empty()
            || self.client_id.is_empty()
        {
            return Err("lease ID, ticket, and client ID are required".into());
        }
        if let Some(exp) = self.lease.expires_at {
            if exp <= OffsetDateTime::now_utc() {
                return Err("connection lease has expired".into());
            }
        }
        let expected_id = match self.role {
            Role::Source => &self.lease.source_client_id,
            Role::Host => &self.lease.host_client_id,
        };
        if &self.client_id != expected_id {
            return Err("client ID does not match the lease role".into());
        }
        let raw_key = URL_SAFE_NO_PAD
            .decode(&self.lease.transport_key)
            .map_err(|_| "transport key must be a 32-byte base64url value".to_string())?;
        if raw_key.len() != 32 {
            return Err("transport key must be a 32-byte base64url value".into());
        }
        let mut secret = Zeroizing::new([0u8; 32]);
        secret.copy_from_slice(&raw_key);

        let listen_ip: IpAddr = self
            .listen_host
            .parse()
            .map_err(|_| "endpoint adapters must bind to loopback".to_string())?;
        let forward_ip: IpAddr = self
            .forward_host
            .parse()
            .map_err(|_| "endpoint adapters must bind to loopback".to_string())?;
        if !listen_ip.is_loopback() || !forward_ip.is_loopback() {
            return Err("endpoint adapters must bind to loopback".into());
        }
        validate_ports(&self.tcp_ports).map_err(|e| format!("TCP ports: {e}"))?;
        validate_ports(&self.udp_ports).map_err(|e| format!("UDP ports: {e}"))?;
        if self.ephemeral_file_port
            && (self.role != Role::Source || !self.tcp_ports.contains(&FILE_TRANSFER_PORT))
        {
            return Err(
                "ephemeral file forwarding requires virtual TCP port 48012 on the source".into(),
            );
        }
        if (self.private_companion || self.private_file_transfer_port != 0)
            && (self.role != Role::Host || forward_ip != IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        {
            return Err("private forwarding requires the local IPv4 Host".into());
        }
        if self.private_companion
            && (!self.tcp_ports.contains(&COMPANION_PORT)
                || self.tcp_ports.contains(&DESKTOP_FILE_RECEIVE_PORT))
        {
            return Err(
                "private companion forwarding requires virtual TCP port 48011 and excludes 48013"
                    .into(),
            );
        }
        let file_port = self.private_file_transfer_port;
        if file_port != 0
            && (!self.tcp_ports.contains(&FILE_TRANSFER_PORT)
                || file_port < 1024
                || file_port == DESKTOP_FILE_RECEIVE_PORT
                || self.tcp_ports.contains(&file_port)
                || DEFAULT_TCP_PORTS.contains(&file_port))
        {
            return Err("private file forwarding requires virtual TCP port 48012 and a distinct local endpoint".into());
        }
        let base = service_base(&self.lease.service_base, self.allow_loopback_test)?;
        Ok((base, secret))
    }

    fn host_tcp_mappings(&self) -> impl Iterator<Item = (u16, u16)> {
        [
            self.private_companion
                .then_some((COMPANION_PORT, DESKTOP_FILE_RECEIVE_PORT)),
            (self.private_file_transfer_port != 0)
                .then_some((FILE_TRANSFER_PORT, self.private_file_transfer_port)),
        ]
        .into_iter()
        .flatten()
    }

    pub fn peer_client_id(&self) -> &str {
        match self.role {
            Role::Source => &self.lease.host_client_id,
            Role::Host => &self.lease.source_client_id,
        }
    }
}

pub fn service_base(value: &str, _allow_http_loopback: bool) -> Result<String, String> {
    if value.is_empty() {
        return Ok(ice::DEFAULT_SERVICE.to_owned());
    }
    if value.contains(['\\', '#', '?']) {
        return Err("invalid invitation service URL".into());
    }
    let uri = ureq::http::Uri::try_from(value)
        .map_err(|_| "invalid invitation service URL".to_string())?;
    let scheme = uri.scheme_str().unwrap_or("");
    let host = uri.host().unwrap_or("");
    let ok_scheme = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
    if !ok_scheme || host.is_empty() || uri.path() != "/piulink/" {
        return Err("invalid invitation service URL".into());
    }
    Ok(value.to_owned())
}

fn validate_ports(ports: &[u16]) -> Result<(), String> {
    let mut seen = HashSet::with_capacity(ports.len());
    for &p in ports {
        if p == 0 {
            return Err("port 0 is not allowed".into());
        }
        if !seen.insert(p) {
            return Err(format!("duplicate port {p}"));
        }
    }
    Ok(())
}

pub struct TunnelSession {
    peer: String,
    file_transfer_port: u16,
    reverse_file_transfer: bool,
    counters: Arc<raw::Counters>,
    tcp_streams: Arc<AtomicU64>,
    ice_overflow: Arc<AtomicU64>,
    ended: Arc<AtomicBool>,
    err: Arc<Mutex<Option<String>>>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct ReadyInfo {
    peer: String,
    file_transfer_port: u16,
    reverse_file_transfer: bool,
    counters: Arc<raw::Counters>,
    tcp_streams: Arc<AtomicU64>,
    ice_overflow: Arc<AtomicU64>,
}

impl TunnelSession {
    pub fn start(cfg: Config, cancelled: Option<&AtomicBool>) -> Result<Self, String> {
        Self::start_inner(cfg, None, cancelled)
    }

    pub fn start_on_network(
        cfg: Config,
        iface: &str,
        binder: Arc<SocketBinder>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Self, String> {
        if iface.is_empty() {
            return Err("missing direct network".into());
        }
        Self::start_inner(cfg, Some((iface.to_owned(), binder)), cancelled)
    }

    fn start_inner(
        mut cfg: Config,
        bound: Option<(String, Arc<SocketBinder>)>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Self, String> {
        let (base, secret) = cfg.normalize(bound.is_some())?;
        let startup_timeout = cfg.startup_timeout;
        let (ready_tx, ready_rx) = mpsc::channel::<Result<ReadyInfo, String>>();
        let (stop_tx, stop_rx) = oneshot::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let err_slot = Arc::new(Mutex::new(None));
        let worker_ended = ended.clone();
        let worker_err = err_slot.clone();

        let thread = thread::Builder::new()
            .name("piulink-tunnel".into())
            .spawn(move || {
                run_worker(
                    cfg,
                    base,
                    secret,
                    bound,
                    ready_tx,
                    stop_rx,
                    worker_ended,
                    worker_err,
                );
            })
            .map_err(|e| format!("spawn tunnel worker: {e}"))?;

        let deadline = Instant::now() + startup_timeout + Duration::from_secs(2);
        let info = loop {
            if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
                let _ = stop_tx.send(());
                let _ = thread.join();
                return Err("cancelled".into());
            }
            if Instant::now() >= deadline {
                let _ = stop_tx.send(());
                let _ = thread.join();
                return Err("connection startup timed out".into());
            }
            match ready_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(info)) => break info,
                Ok(Err(err)) => {
                    let _ = thread.join();
                    return Err(err);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = thread.join();
                    return Err("tunnel worker exited unexpectedly".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };

        Ok(Self {
            peer: info.peer,
            file_transfer_port: info.file_transfer_port,
            reverse_file_transfer: info.reverse_file_transfer,
            counters: info.counters,
            tcp_streams: info.tcp_streams,
            ice_overflow: info.ice_overflow,
            ended,
            err: err_slot,
            stop: Mutex::new(Some(stop_tx)),
            worker: Mutex::new(Some(thread)),
        })
    }

    pub fn peer_address(&self) -> &str {
        &self.peer
    }

    pub fn file_transfer_local_port(&self) -> u16 {
        if self.alive() {
            self.file_transfer_port
        } else {
            0
        }
    }

    pub fn supports_reverse_file_transfer(&self) -> bool {
        self.reverse_file_transfer
    }

    pub fn alive(&self) -> bool {
        !self.ended.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> Stats {
        let mut s = self
            .counters
            .snapshot(self.tcp_streams.load(Ordering::Relaxed));
        s.dropped_datagrams += self.ice_overflow.load(Ordering::Relaxed);
        s
    }

    pub fn stop(&self) {
        if let Ok(mut stop) = self.stop.lock() {
            if let Some(tx) = stop.take() {
                let _ = tx.send(());
            }
        }
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn wait(&self) -> Result<(), String> {
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
        if let Ok(guard) = self.err.lock() {
            if let Some(e) = guard.clone() {
                return Err(e);
            }
        }
        Ok(())
    }
}

impl Drop for TunnelSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    cfg: Config,
    base: String,
    secret: Zeroizing<[u8; 32]>,
    bound: Option<(String, Arc<SocketBinder>)>,
    ready_tx: mpsc::Sender<Result<ReadyInfo, String>>,
    mut stop_rx: oneshot::Receiver<()>,
    ended: Arc<AtomicBool>,
    err_slot: Arc<Mutex<Option<String>>>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        let _ = ready_tx.send(Err("create tokio runtime failed".into()));
        ended.store(true, Ordering::Release);
        return;
    };

    runtime.block_on(async move {
        let stopping = Arc::new(AtomicBool::new(false));
        let startup = cfg.startup_timeout;
        let established = tokio::select! {
            _ = &mut stop_rx => Err("cancelled".into()),
            res = tokio::time::timeout(startup, establish(&cfg, &base, &secret, bound.as_ref(), stopping.clone())) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err("tunnel establishment timed out".into()),
                }
            }
        };
        stopping.store(true, Ordering::Release);

        match established {
            Ok((active, info)) => {
                let _ = ready_tx.send(Ok(info));
                let terminal_err = tokio::select! {
                    _ = &mut stop_rx => None,
                    reason = active.connection.closed() => {
                        match reason {
                            quinn::ConnectionError::LocallyClosed
                            | quinn::ConnectionError::ApplicationClosed(_) => None,
                            other => Some(other.to_string()),
                        }
                    }
                    _ = active.from_ice => None,
                    _ = active.to_ice => None,
                };
                if let Some(msg) = terminal_err {
                    if let Ok(mut guard) = err_slot.lock() {
                        *guard = Some(msg);
                    }
                }
                active.connection.close(0u32.into(), b"closed");
                active.path.close().await;
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }
        ended.store(true, Ordering::Release);
    });
    runtime.shutdown_timeout(Duration::from_millis(200));
}

enum TransportPath {
    V3(punch::Path),
    Relay(relay::Path),
    LegacyV2(ice::Path),
}

impl TransportPath {
    fn connection(&self) -> &Arc<dyn Conn + Send + Sync> {
        match self {
            Self::V3(p) => &p.connection,
            Self::Relay(p) => &p.connection,
            Self::LegacyV2(p) => &p.connection,
        }
    }

    fn local(&self) -> SocketAddr {
        match self {
            Self::V3(p) => p.local,
            Self::Relay(p) => p.local,
            Self::LegacyV2(p) => p.local,
        }
    }

    fn peer(&self) -> SocketAddr {
        match self {
            Self::V3(p) => p.peer,
            Self::Relay(p) => p.peer,
            Self::LegacyV2(p) => p.peer,
        }
    }

    fn fingerprint(&self) -> &str {
        match self {
            Self::V3(p) => &p.fingerprint,
            Self::Relay(p) => &p.fingerprint,
            Self::LegacyV2(p) => &p.fingerprint,
        }
    }

    async fn close(self) {
        match self {
            Self::Relay(path) => {
                let _ = path.connection.close().await;
            }
            Self::LegacyV2(path) => {
                if let Some(mux) = path._udp_mux {
                    let _ = webrtc_ice::udp_mux::UDPMux::close(mux.as_ref()).await;
                }
                let _ = tokio::time::timeout(Duration::from_millis(300), path.agent.close()).await;
            }
            Self::V3(_) => {}
        }
    }
}

struct ActiveSession {
    path: TransportPath,
    _endpoint: quinn::Endpoint,
    connection: quinn::Connection,
    from_ice: tokio::task::JoinHandle<()>,
    to_ice: tokio::task::JoinHandle<()>,
}

async fn establish_path(
    cfg: &Config,
    base: &str,
    secret: &[u8; 32],
    bound: Option<&(String, Arc<SocketBinder>)>,
    host_fp_ref: Option<&str>,
    stopping: Arc<AtomicBool>,
) -> Result<TransportPath, String> {
    // 1. 优先尝试 v3 P2P 直连打洞，失败时自动降级到云端令牌中继
    if !cfg.allow_loopback_test {
        let mut fallback_v2 = false;
        let punch_err = match punch::rendezvous_v3(
            base,
            &cfg.lease.lease_id,
            &cfg.lease.ticket,
            secret,
            cfg.role,
            host_fp_ref,
            bound.map(|(iface, binder)| (iface.as_str(), binder)),
            stopping.clone(),
        )
        .await
        {
            Ok(punch::RendezvousOutcome::Connected(path)) => return Ok(TransportPath::V3(path)),
            Ok(punch::RendezvousOutcome::FallbackToV2) => {
                fallback_v2 = true;
                None
            }
            Err(err) => Some(err),
        };

        // 2. 直连打洞失败且未取消时，尝试方案三令牌中继降级
        if !fallback_v2 && !stopping.load(Ordering::Acquire) {
            match relay::connect(
                base,
                &cfg.lease.lease_id,
                &cfg.lease.ticket,
                cfg.role,
                host_fp_ref,
                stopping.clone(),
            )
            .await
            {
                Ok(path) => return Ok(TransportPath::Relay(path)),
                Err(relay_err) => {
                    if let Some(p_err) = punch_err {
                        return Err(format!("direct punch failed ({p_err}); relay failed ({relay_err})"));
                    }
                    return Err(relay_err);
                }
            }
        }
    }

    // 3. 兼容旧版 v2 ICE 路径或本地回环测试
    let bound_ref = bound.map(|(iface, binder)| (iface.as_str(), binder.as_ref()));
    ice::rendezvous(
        base,
        &cfg.lease.lease_id,
        &cfg.lease.ticket,
        secret,
        cfg.role,
        host_fp_ref,
        bound_ref,
        cfg.allow_loopback_test,
        stopping,
    )
    .await
    .map(TransportPath::LegacyV2)
}

async fn establish(
    cfg: &Config,
    base: &str,
    secret: &[u8; 32],
    bound: Option<&(String, Arc<SocketBinder>)>,
    stopping: Arc<AtomicBool>,
) -> Result<(ActiveSession, ReadyInfo), String> {
    let host_cert = if cfg.role == Role::Host {
        Some(quic::generate_ephemeral_cert()?)
    } else {
        None
    };
    let host_fp_ref = host_cert.as_ref().map(|c| c.fingerprint.as_str());

    let path = establish_path(cfg, base, secret, bound, host_fp_ref, stopping).await?;

    let (quic_in, quic_recv) = asynchronous::channel(QUIC_QUEUE);
    let (quic_send, quic_out) = asynchronous::channel(QUIC_QUEUE);
    let (raw_in, raw_recv) = asynchronous::channel(MEDIA_QUEUE);
    let (raw_send, raw_out) = asynchronous::channel(MEDIA_QUEUE);
    let ice_overflow = Arc::new(AtomicU64::new(0));

    let from_ice = tokio::spawn(read_ice(
        path.connection().clone(),
        quic_in,
        raw_in,
        ice_overflow.clone(),
    ));
    let to_ice = tokio::spawn(write_ice(path.connection().clone(), quic_out, raw_out));
    let socket = quic::Socket::new(path.local(), path.peer(), quic_send, quic_recv);

    let setup = async {
        let (endpoint, connection) = tokio::time::timeout(Duration::from_secs(8), async {
            match cfg.role {
                Role::Source => quic::connect(socket, path.fingerprint(), cfg.idle_timeout).await,
                Role::Host => quic::accept(socket, host_cert.unwrap(), cfg.idle_timeout).await,
            }
        })
        .await
        .map_err(|_| "QUIC handshake timed out".to_string())??;

        let reverse = match quic::authenticate(
            &connection,
            cfg.role,
            &cfg.lease.lease_id,
            &cfg.client_id,
            cfg.peer_client_id(),
            path.fingerprint(),
            secret,
            cfg.reverse_file_transfer,
        )
        .await
        {
            Ok(rev) => rev,
            Err(err) => {
                connection.close(quic::APPLICATION_ERROR.into(), b"authentication failed");
                return Err(err);
            }
        };

        let counters = Arc::new(raw::Counters::default());
        let (sender, receiver) = raw::pair(
            secret,
            &cfg.lease.lease_id,
            cfg.role,
            &cfg.udp_ports,
            counters.clone(),
        );
        let fwd = forward::start_forwarders(
            cfg,
            &connection,
            reverse,
            sender,
            receiver,
            raw_recv,
            raw_send,
        )
        .await
        .map_err(|e| format!("start forwarders: {e}"))?;

        Ok::<_, String>((endpoint, connection, reverse, counters, fwd))
    }
    .await;

    let (endpoint, connection, reverse, counters, fwd) = match setup {
        Ok(v) => v,
        Err(err) => {
            from_ice.abort();
            to_ice.abort();
            path.close().await;
            return Err(err);
        }
    };

    let peer_str = path.peer().to_string();
    Ok((
        ActiveSession {
            path,
            _endpoint: endpoint,
            connection,
            from_ice,
            to_ice,
        },
        ReadyInfo {
            peer: peer_str,
            file_transfer_port: fwd.file_transfer_port,
            reverse_file_transfer: reverse,
            counters,
            tcp_streams: fwd.tcp_streams,
            ice_overflow,
        },
    ))
}

async fn read_ice(
    connection: Arc<dyn Conn + Send + Sync>,
    quic_in: asynchronous::Sender<Vec<u8>>,
    raw_in: asynchronous::Sender<Vec<u8>>,
    overflow: Arc<AtomicU64>,
) {
    let mut packet = vec![0u8; 65535];
    while let Ok(length) = connection.recv(&mut packet).await {
        if length == 0 {
            continue;
        }
        let payload = packet[..length].to_vec();
        if payload[0] == punch::MAGIC_BYTE {
            continue;
        }
        if payload[0] == raw::MAGIC {
            if raw_in.try_send(payload).is_err() {
                overflow.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            let _ = quic_in.try_send(payload);
        }
    }
}

async fn write_ice(
    connection: Arc<dyn Conn + Send + Sync>,
    mut quic_out: asynchronous::Receiver<Vec<u8>>,
    mut raw_out: asynchronous::Receiver<Vec<u8>>,
) {
    loop {
        let packet = tokio::select! {
            biased;
            packet = quic_out.recv() => packet,
            packet = raw_out.recv() => packet,
        };
        let Some(packet) = packet else {
            break;
        };
        if connection.send(&packet).await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{Read, Write},
        net::{
            TcpListener as StdTcpListener, TcpStream as StdTcpStream, UdpSocket as StdUdpSocket,
        },
    };

    #[test]
    fn source_and_host_tunnel_roundtrip_tcp_and_udp() {
        // Spin up a tiny in-process signaling exchange server + mock Host TCP/UDP backend
        let sig_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let sig_port = sig_listener.local_addr().unwrap().port();
        let sig_stop = Arc::new(AtomicBool::new(false));
        let sig_stop_worker = sig_stop.clone();
        sig_listener.set_nonblocking(true).unwrap();

        let sig_thread = thread::spawn(move || {
            let mut offers: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
            while !sig_stop_worker.load(Ordering::Acquire) {
                if let Ok((mut stream, _)) = sig_listener.accept() {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                req.extend_from_slice(&buf[..n]);
                                if let Some(hdr_end) = req.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    let hdr = String::from_utf8_lossy(&req[..hdr_end]);
                                    let clen = hdr
                                        .lines()
                                        .find_map(|l| {
                                            let (k, v) = l.split_once(':')?;
                                            k.eq_ignore_ascii_case("content-length")
                                                .then(|| v.trim().parse::<usize>().ok())?
                                        })
                                        .unwrap_or(0);
                                    if req.len() >= hdr_end + 4 + clen {
                                        let body = &req[hdr_end + 4..hdr_end + 4 + clen];
                                        let parsed: serde_json::Value =
                                            serde_json::from_slice(body).unwrap();
                                        let id = parsed["id"].as_str().unwrap().to_owned();
                                        let info = parsed["info"].clone();
                                        let list = offers.entry(id).or_default();
                                        if !list.iter().any(|x| x["user"] == info["user"]) {
                                            list.push(info.clone());
                                        }
                                        if let Some(other) =
                                            list.iter().find(|x| x["user"] != info["user"])
                                        {
                                            let out = serde_json::to_vec(other).unwrap();
                                            let reply = format!(
                                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                                out.len()
                                            );
                                            let _ = stream.write_all(reply.as_bytes());
                                            let _ = stream.write_all(&out);
                                        } else {
                                            let _ = stream.write_all(
                                                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                            );
                                        }
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                } else {
                    thread::sleep(Duration::from_millis(15));
                }
            }
        });

        // Keep the private IPv4 Host services separate from the IPv6 source listeners.
        let host_tcp = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let tcp_port = host_tcp.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut s, _)) = host_tcp.accept() {
                let mut b = [0u8; 4];
                if s.read_exact(&mut b).is_ok() {
                    let _ = s.write_all(&[b[3], b[2], b[1], b[0]]);
                }
            }
        });

        let host_udp = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_port = host_udp.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut b = [0u8; 2048];
            if let Ok((n, peer)) = host_udp.recv_from(&mut b) {
                let _ = host_udp.send_to(&b[..n], peer);
            }
        });

        let key = URL_SAFE_NO_PAD.encode([42u8; 32]);
        let lease = Lease {
            service_base: format!("http://127.0.0.1:{sig_port}/piulink/"),
            lease_id: "lease-e2e-1".into(),
            ticket: "ticket-secret".into(),
            transport_key: key,
            source_client_id: "source".into(),
            host_client_id: "host".into(),
            expires_at: None,
        };

        let mut host_cfg = Config::from_input(
            InputConfig {
                lease: lease.clone(),
                client_id: "host".into(),
                role: Role::Host,
                listen_host: "127.0.0.1".into(),
                forward_host: "127.0.0.1".into(),
                private_companion: false,
                private_file_transfer_port: tcp_port,
                ephemeral_file_port: false,
                reverse_file_target_port: 0,
                tcp_ports: vec![FILE_TRANSFER_PORT],
                udp_ports: vec![udp_port],
                reverse_file_transfer: false,
            },
            false,
            0,
        );
        host_cfg.allow_loopback_test = true;

        let mut src_cfg = Config::from_input(
            InputConfig {
                lease,
                client_id: "source".into(),
                role: Role::Source,
                listen_host: "::1".into(),
                forward_host: "127.0.0.1".into(),
                private_companion: false,
                private_file_transfer_port: 0,
                ephemeral_file_port: true,
                reverse_file_target_port: 0,
                tcp_ports: vec![FILE_TRANSFER_PORT],
                udp_ports: vec![udp_port],
                reverse_file_transfer: false,
            },
            false,
            0,
        );
        src_cfg.allow_loopback_test = true;

        let host_handle = thread::spawn(move || TunnelSession::start(host_cfg, None));
        let src_session = TunnelSession::start(src_cfg, None).expect("source tunnel start");
        let host_session = host_handle.join().unwrap().expect("host tunnel start");

        assert!(src_session.alive());
        assert!(host_session.alive());

        // Verify TCP stream forwarding over QUIC
        let source_port = src_session.file_transfer_local_port();
        assert_ne!(source_port, FILE_TRANSFER_PORT);
        let mut client_tcp = StdTcpStream::connect(("::1", source_port)).unwrap();
        client_tcp.write_all(&[1, 2, 3, 4]).unwrap();
        let mut tcp_reply = [0u8; 4];
        client_tcp.read_exact(&mut tcp_reply).unwrap();
        assert_eq!(tcp_reply, [4, 3, 2, 1]);

        // Verify fragmented RawUDP AES-256-GCM forwarding over ICE
        let client_udp = StdUdpSocket::bind("[::1]:0").unwrap();
        client_udp
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let big_payload = vec![0xABu8; 1380];
        client_udp.send_to(&big_payload, ("::1", udp_port)).unwrap();
        let mut udp_reply = vec![0u8; 2048];
        let (n, _) = client_udp.recv_from(&mut udp_reply).unwrap();
        assert_eq!(&udp_reply[..n], big_payload.as_slice());

        assert!(src_session.stats().udp_bytes_sent >= 1380);
        assert!(src_session.stats().udp_bytes_recv >= 1380);

        src_session.stop();
        host_session.stop();
        sig_stop.store(true, Ordering::Release);
        let _ = sig_thread.join();
    }
}
