use crate::{Role, SocketBinder};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use webrtc_ice::{
    agent::{agent_config::AgentConfig, Agent},
    candidate::{
        candidate_base::{unmarshal_candidate, CandidateBaseConfig},
        candidate_server_reflexive::CandidateServerReflexiveConfig,
        Candidate, CandidateType,
    },
    mdns::MulticastDnsMode,
    network_type::NetworkType,
    udp_mux::{UDPMuxDefault, UDPMuxParams},
    udp_network::UDPNetwork,
    url::Url,
};
use webrtc_util::{
    vnet::{interface::Interface, net::Net},
    Conn,
};
use zeroize::Zeroize;

const MAX_CANDIDATES: usize = 24;
const MAX_SIGNAL_BODY: u64 = 8192;
pub const DEFAULT_SERVICE: &str = "https://atipiu.org:8443/piulink/";
const STUN_PROBE_DELAYS_MS: &[u64] = &[350, 500, 700, 900];
const DUAL_STACK_V4_STAGGER: Duration = Duration::from_millis(800);

fn ice_debug_enabled() -> bool {
    std::env::var_os("PIULINK_ICE_DEBUG").is_some_and(|v| v != "0" && !v.is_empty())
}

fn ice_debug_log(msg: &str) {
    if !ice_debug_enabled() {
        return;
    }
    #[cfg(target_os = "android")]
    {
        use std::ffi::{c_char, c_int, CString};
        type LogWriteFn = unsafe extern "C" fn(c_int, *const c_char, *const c_char) -> c_int;
        static LOG_FN: std::sync::OnceLock<Option<LogWriteFn>> = std::sync::OnceLock::new();
        let func = *LOG_FN.get_or_init(|| unsafe {
            let mut sym = libc::dlsym(libc::RTLD_DEFAULT, c"__android_log_write".as_ptr());
            if sym.is_null() {
                let handle =
                    libc::dlopen(c"liblog.so".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if !handle.is_null() {
                    sym = libc::dlsym(handle, c"__android_log_write".as_ptr());
                }
            }
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut libc::c_void, LogWriteFn>(sym))
            }
        });
        if let (Some(f), Ok(c_msg)) = (func, CString::new(msg)) {
            unsafe {
                let _ = f(4, c"PiuLinkICE".as_ptr(), c_msg.as_ptr());
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        eprintln!("{msg}");
    }
}

fn summarize_candidate_line(line: &str) -> String {
    match unmarshal_candidate(line) {
        Ok(c) => format!(
            "{} {}:{} ({})",
            c.candidate_type(),
            c.address(),
            c.port(),
            c.network_type()
        ),
        Err(_) => "<invalid-candidate>".to_owned(),
    }
}

fn summarize_candidates_by_kind(lines: &[String]) -> String {
    let mut counts: BTreeMap<(&'static str, &'static str), usize> = BTreeMap::new();
    for line in lines {
        if let Ok(c) = unmarshal_candidate(line) {
            let net = match c.network_type() {
                NetworkType::Udp4 => "v4",
                NetworkType::Udp6 => "v6",
                _ => "other",
            };
            let kind = match c.candidate_type() {
                CandidateType::Host => "host",
                CandidateType::ServerReflexive => "srflx",
                CandidateType::PeerReflexive => "prflx",
                CandidateType::Relay => "relay",
                CandidateType::Unspecified => "other",
            };
            *counts.entry((net, kind)).or_insert(0) += 1;
        }
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|((net, kind), n)| format!("{net}-{kind}:{n}"))
        .collect();
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join(",")
    }
}

#[derive(Serialize, Deserialize)]
struct Description {
    user: String,
    password: String,
    candidates: Vec<String>,
    fingerprint: String,
    proof: String,
}

impl Drop for Description {
    fn drop(&mut self) {
        self.password.zeroize();
        self.proof.zeroize();
    }
}

impl Description {
    fn tag(&self, key: &[u8], id: &str, role: &str) -> Vec<u8> {
        let mut body = serde_json::to_vec(&DescriptionBody {
            user: &self.user,
            password: &self.password,
            candidates: &self.candidates,
            fingerprint: &self.fingerprint,
            proof: "",
        })
        .expect("serialized description has only strings and arrays");
        let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
        mac.update(b"piulink-ice-v2|");
        mac.update(id.as_bytes());
        mac.update(b"|");
        mac.update(role.as_bytes());
        mac.update(b"|");
        mac.update(&body);
        body.zeroize();
        mac.finalize().into_bytes().to_vec()
    }

    fn validate(&self, key: &[u8], id: &str, peer_role: Role, allow_loopback: bool) -> bool {
        use subtle::ConstantTimeEq;
        let plain_ascii = |s: &str| {
            s.bytes()
                .all(|c| c.is_ascii_graphic() && !matches!(c, b'<' | b'>' | b'&' | b'"' | b'\\'))
        };
        let fp_ok = match peer_role {
            Role::Host => {
                self.fingerprint.len() == 64
                    && self
                        .fingerprint
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }
            Role::Source => self.fingerprint.is_empty(),
        };
        let min_ufrag = if allow_loopback { 1 } else { 4 };
        let min_pwd = if allow_loopback { 4 } else { 22 };
        if !(min_ufrag..=128).contains(&self.user.len())
            || !(min_pwd..=128).contains(&self.password.len())
            || !plain_ascii(&self.user)
            || !plain_ascii(&self.password)
            || !(1..=MAX_CANDIDATES).contains(&self.candidates.len())
            || self
                .candidates
                .iter()
                .any(|line| line.len() > 240 || !line.split(' ').all(plain_ascii))
            || !fp_ok
        {
            return false;
        }
        let expected = self.tag(key, id, peer_role.as_str());
        URL_SAFE_NO_PAD
            .decode(&self.proof)
            .ok()
            .is_some_and(|actual| bool::from(actual.ct_eq(&expected)))
    }
}

#[derive(Serialize)]
struct DescriptionBody<'a> {
    user: &'a str,
    password: &'a str,
    candidates: &'a [String],
    fingerprint: &'a str,
    proof: &'a str,
}

#[derive(Serialize)]
struct Exchange<'a> {
    id: &'a str,
    info: &'a Description,
}

pub struct Path {
    pub agent: Arc<Agent>,
    pub connection: Arc<dyn Conn + Send + Sync>,
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub fingerprint: String,
    pub _udp_mux: Option<Arc<UDPMuxDefault>>,
}

struct AgentSlot {
    agent: Arc<Agent>,
    mux: Option<Arc<UDPMuxDefault>>,
    gathered: oneshot::Receiver<()>,
    expected_v6: Option<bool>,
    remote_count: usize,
}

impl AgentSlot {
    async fn close(self) {
        if let Some(mux) = self.mux {
            let _ = webrtc_ice::udp_mux::UDPMux::close(mux.as_ref()).await;
        }
        let _ = self.agent.close().await;
    }
}

struct SlotConfig {
    udp_network: UDPNetwork,
    mux: Option<Arc<UDPMuxDefault>>,
    urls: Vec<Url>,
    network_types: Vec<NetworkType>,
    interface_filter: Arc<Option<Box<dyn Fn(&str) -> bool + Send + Sync>>>,
    ip_filter: Arc<Option<Box<dyn Fn(IpAddr) -> bool + Send + Sync>>>,
    custom_net: Option<Arc<Net>>,
    expected_v6: Option<bool>,
}

fn generate_ice_token(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = String::with_capacity(len);
    let mut rng = rand::thread_rng();
    for _ in 0..len {
        let idx = (rng.next_u32() as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

async fn create_agent_slot(
    cfg: SlotConfig,
    local_ufrag: &str,
    local_pwd: &str,
    allow_loopback_test: bool,
) -> Result<AgentSlot, String> {
    let agent = Agent::new(AgentConfig {
        urls: cfg.urls,
        local_ufrag: local_ufrag.to_owned(),
        local_pwd: local_pwd.to_owned(),
        network_types: cfg.network_types,
        candidate_types: vec![CandidateType::Host, CandidateType::ServerReflexive],
        interface_filter: cfg.interface_filter,
        ip_filter: cfg.ip_filter,
        udp_network: cfg.udp_network,
        net: cfg.custom_net,
        include_loopback: allow_loopback_test,
        multicast_dns_mode: MulticastDnsMode::Disabled,
        check_interval: Duration::from_millis(100),
        host_acceptance_min_wait: Some(Duration::ZERO),
        srflx_acceptance_min_wait: Some(Duration::from_millis(150)),
        prflx_acceptance_min_wait: Some(Duration::from_millis(300)),
        ..Default::default()
    })
    .await
    .map_err(|e| format!("create ICE agent: {e}"))?;

    let (complete, gathered) = oneshot::channel();
    let mut complete = Some(complete);
    agent.on_candidate(Box::new(move |candidate| {
        if candidate.is_none() {
            if let Some(complete) = complete.take() {
                let _ = complete.send(());
            }
        }
        Box::pin(async {})
    }));

    Ok(AgentSlot {
        agent: Arc::new(agent),
        mux: cfg.mux,
        gathered,
        expected_v6: cfg.expected_v6,
        remote_count: 0,
    })
}

pub async fn rendezvous(
    base: &str,
    id: &str,
    ticket: &str,
    key: &[u8; 32],
    role: Role,
    host_fingerprint: Option<&str>,
    bound: Option<(&str, &SocketBinder)>,
    allow_loopback_test: bool,
    stopping: Arc<AtomicBool>,
) -> Result<Path, String> {
    let stun_host = if allow_loopback_test {
        None
    } else if base == DEFAULT_SERVICE {
        Some("172.245.182.117".to_owned())
    } else {
        Some(
            ureq::http::Uri::try_from(base)
                .ok()
                .and_then(|uri| uri.host().map(str::to_owned))
                .ok_or_else(|| "invalid service base URI".to_string())?,
        )
    };
    rendezvous_with_stun(
        base,
        stun_host,
        id,
        ticket,
        key,
        role,
        host_fingerprint,
        bound,
        allow_loopback_test,
        stopping,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn rendezvous_with_stun(
    base: &str,
    stun_host: Option<String>,
    id: &str,
    ticket: &str,
    key: &[u8; 32],
    role: Role,
    host_fingerprint: Option<&str>,
    bound: Option<(&str, &SocketBinder)>,
    allow_loopback_test: bool,
    stopping: Arc<AtomicBool>,
) -> Result<Path, String> {
    let mut bound_srflx = None;
    let mut slot_configs: Vec<SlotConfig> = Vec::new();

    if let Some((iface, binder)) = bound {
        let mut built_any = false;

        if let Some((v4_sock, local_v4, srflx)) =
            setup_bound_ipv4(iface, binder, stun_host.as_deref()).await?
        {
            bound_srflx = srflx;
            let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v4_sock)));
            let expected_iface = iface.to_owned();
            slot_configs.push(SlotConfig {
                udp_network: UDPNetwork::Muxed(mux.clone()),
                mux: Some(mux),
                urls: Vec::new(),
                network_types: vec![NetworkType::Udp4],
                interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                    name == expected_iface && physical(name)
                }))),
                ip_filter: Arc::new(Some(Box::new(usable))),
                custom_net: Some(ensure_bound_interface_net(iface, local_v4)),
                expected_v6: Some(false),
            });
            built_any = true;
        }

        if let Some((v6_sock, local_v6)) = setup_bound_ipv6(iface, binder) {
            let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v6_sock)));
            let expected_iface = iface.to_owned();
            slot_configs.push(SlotConfig {
                udp_network: UDPNetwork::Muxed(mux.clone()),
                mux: Some(mux),
                urls: Vec::new(),
                network_types: vec![NetworkType::Udp6],
                interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                    name == expected_iface && physical(name)
                }))),
                ip_filter: Arc::new(Some(Box::new(usable))),
                custom_net: Some(single_ip_net(iface, IpAddr::V6(local_v6))),
                expected_v6: Some(true),
            });
            built_any = true;
        }

        if !built_any {
            return Err("no direct UDP candidates on bound interface".into());
        }
    } else {
        #[cfg(windows)]
        if !allow_loopback_test {
            let setup = setup_windows_physical_mux(stun_host.as_deref()).await?;
            if let Some(v4) = setup.v4 {
                bound_srflx = v4.bound_srflx;
                let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v4.sock)));
                let expected_iface = v4.iface_name.clone();
                slot_configs.push(SlotConfig {
                    udp_network: UDPNetwork::Muxed(mux.clone()),
                    mux: Some(mux),
                    urls: Vec::new(),
                    network_types: vec![NetworkType::Udp4],
                    interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                        name == expected_iface && physical(name)
                    }))),
                    ip_filter: Arc::new(Some(Box::new(usable))),
                    custom_net: Some(v4.net),
                    expected_v6: Some(false),
                });
            }
            if let Some(v6) = setup.v6 {
                let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v6.sock)));
                let expected_iface = v6.iface_name.clone();
                slot_configs.push(SlotConfig {
                    udp_network: UDPNetwork::Muxed(mux.clone()),
                    mux: Some(mux),
                    urls: Vec::new(),
                    network_types: vec![NetworkType::Udp6],
                    interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                        name == expected_iface && physical(name)
                    }))),
                    ip_filter: Arc::new(Some(Box::new(usable))),
                    custom_net: Some(v6.net),
                    expected_v6: Some(true),
                });
            }
        }

        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if !allow_loopback_test {
            if let Ok(setup) = setup_apple_physical_mux(stun_host.as_deref()).await {
                if let Some(v4) = setup.v4 {
                    bound_srflx = v4.bound_srflx;
                    let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v4.sock)));
                    let expected_iface = v4.iface_name.clone();
                    slot_configs.push(SlotConfig {
                        udp_network: UDPNetwork::Muxed(mux.clone()),
                        mux: Some(mux),
                        urls: Vec::new(),
                        network_types: vec![NetworkType::Udp4],
                        interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                            name == expected_iface && physical(name)
                        }))),
                        ip_filter: Arc::new(Some(Box::new(usable))),
                        custom_net: Some(v4.net),
                        expected_v6: Some(false),
                    });
                }
                if let Some(v6) = setup.v6 {
                    let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(v6.sock)));
                    let expected_iface = v6.iface_name.clone();
                    slot_configs.push(SlotConfig {
                        udp_network: UDPNetwork::Muxed(mux.clone()),
                        mux: Some(mux),
                        urls: Vec::new(),
                        network_types: vec![NetworkType::Udp6],
                        interface_filter: Arc::new(Some(Box::new(move |name: &str| {
                            name == expected_iface && physical(name)
                        }))),
                        ip_filter: Arc::new(Some(Box::new(usable))),
                        custom_net: Some(v6.net),
                        expected_v6: Some(true),
                    });
                }
            }
        }

        if slot_configs.is_empty() {
            let urls = if let Some(ref host) = stun_host {
                let resolved_host = match resolve_stun_ipv4(host, 3478).await {
                    Some(addr) => addr.ip().to_string(),
                    None => {
                        let bind_ip = first_physical_ipv4().unwrap_or(Ipv4Addr::UNSPECIFIED);
                        let direct = match tokio::net::UdpSocket::bind(SocketAddr::from((bind_ip, 0))).await {
                            Ok(sock) => resolve_ipv4_via_direct_dns(&sock, host, 3478).await,
                            Err(_) => match tokio::net::UdpSocket::bind("0.0.0.0:0").await {
                                Ok(sock) => resolve_ipv4_via_direct_dns(&sock, host, 3478).await,
                                Err(_) => None,
                            },
                        };
                        direct
                            .map(|addr| addr.ip().to_string())
                            .unwrap_or_else(|| host.clone())
                    }
                };
                vec![Url::parse_url(&format!("stun:{resolved_host}:3478"))
                    .map_err(|e| format!("invalid STUN URI: {e}"))?]
            } else {
                Vec::new()
            };
            let interface_filter: Arc<Option<Box<dyn Fn(&str) -> bool + Send + Sync>>> =
                if allow_loopback_test {
                    Arc::new(None)
                } else {
                    Arc::new(Some(Box::new(physical)))
                };
            let ip_filter: Arc<Option<Box<dyn Fn(IpAddr) -> bool + Send + Sync>>> =
                if allow_loopback_test {
                    Arc::new(Some(Box::new(|ip: IpAddr| ip.is_loopback())))
                } else {
                    Arc::new(Some(Box::new(usable)))
                };
            slot_configs.push(SlotConfig {
                udp_network: UDPNetwork::default(),
                mux: None,
                urls,
                network_types: vec![NetworkType::Udp4, NetworkType::Udp6],
                interface_filter,
                ip_filter,
                custom_net: None,
                expected_v6: None,
            });
        }
    }

    let local_ufrag = generate_ice_token(16);
    let local_pwd = generate_ice_token(32);

    let mut slots = Vec::with_capacity(slot_configs.len());
    for cfg in slot_configs {
        match create_agent_slot(cfg, &local_ufrag, &local_pwd, allow_loopback_test).await {
            Ok(slot) => slots.push(slot),
            Err(err) => {
                for s in slots {
                    s.close().await;
                }
                return Err(err);
            }
        }
    }

    exchange_and_connect(
        slots,
        local_ufrag,
        local_pwd,
        base,
        id,
        ticket,
        key,
        role,
        host_fingerprint,
        bound.is_some(),
        bound_srflx,
        allow_loopback_test,
        stopping,
    )
    .await
}

async fn setup_bound_ipv4(
    iface: &str,
    binder: &SocketBinder,
    stun_host: Option<&str>,
) -> Result<
    Option<(
        tokio::net::UdpSocket,
        Option<IpAddr>,
        Option<(SocketAddr, Option<IpAddr>, u16)>,
    )>,
    String,
> {
    let std_sock =
        std::net::UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("bind direct UDP socket: {e}"))?;
    std_sock
        .set_nonblocking(true)
        .map_err(|e| format!("set nonblocking UDP socket: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if let Err(err) = binder(std_sock.as_raw_fd()) {
            ice_debug_log(&format!(
                "[ICE_DEBUG][bound] v4 binder failed for iface={iface}: {err}"
            ));
            return Err(format!("bind socket to bearer: {err}"));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = binder;
    }
    #[cfg(windows)]
    disable_udp_connreset(&std_sock);

    let tokio_sock =
        tokio::net::UdpSocket::from_std(std_sock).map_err(|e| format!("wrap tokio UDP socket: {e}"))?;
    let local_port = tokio_sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let stun_server = if let Some(host) = stun_host {
        match resolve_stun_ipv4(host, 3478).await {
            Some(addr) => Some(addr),
            None => resolve_stun_ipv4_bound(host, 3478, binder).await,
        }
    } else {
        None
    };
    let srflx = if let Some(server) = stun_server {
        probe_stun_ipv4(&tokio_sock, server).await
    } else {
        None
    };
    let local_v4 = stun_server
        .and_then(|server| probe_bound_local_ipv4(binder, server))
        .or_else(|| srflx.map(|addr| addr.ip()));
    ice_debug_log(&format!(
        "[ICE_DEBUG][bound-v4] iface={iface} local_port={local_port} stun={stun_server:?} srflx={srflx:?} local_v4={local_v4:?}"
    ));
    let bound_srflx = srflx.map(|addr| (addr, local_v4, local_port));
    Ok(Some((tokio_sock, local_v4, bound_srflx)))
}

#[cfg(unix)]
fn find_bound_ipv6(iface: &str, binder: &SocketBinder) -> Option<Ipv6Addr> {
    if let Net::Ifs(ifs) = Net::new(None) {
        if let Some(entry) = ifs.iter().find(|entry| entry.name() == iface) {
            let mut v6s: Vec<Ipv6Addr> = entry
                .addrs()
                .iter()
                .filter_map(|net_addr| match net_addr.addr() {
                    IpAddr::V6(ip) if usable(IpAddr::V6(ip)) => Some(ip),
                    _ => None,
                })
                .collect();
            v6s.sort_by_key(|ip| u8::from(!is_global_ipv6(*ip)));
            if let Some(ip) = v6s.first().copied() {
                return Some(ip);
            }
        }
    }

    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::os::fd::AsRawFd;
    for target in [
        SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::new(0x2400, 0x3200, 0, 0, 0, 0, 0, 1),
            53,
            0,
            0,
        )),
        SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111),
            53,
            0,
            0,
        )),
    ] {
        let Ok(sock) = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)) else {
            continue;
        };
        let _ = sock.set_only_v6(true);
        let bind_addr = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0));
        if sock.bind(&SockAddr::from(bind_addr)).is_err() {
            continue;
        }
        if binder(sock.as_raw_fd()).is_err() {
            continue;
        }
        if sock.connect(&SockAddr::from(target)).is_err() {
            continue;
        }
        if let Ok(addr) = sock.local_addr() {
            if let Some(SocketAddr::V6(v6)) = addr.as_socket() {
                let ip = *v6.ip();
                if usable(IpAddr::V6(ip)) {
                    return Some(ip);
                }
            }
        }
    }
    None
}

#[cfg(unix)]
fn setup_bound_ipv6(iface: &str, binder: &SocketBinder) -> Option<(tokio::net::UdpSocket, Ipv6Addr)> {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::os::fd::AsRawFd;

    let local_v6 = find_bound_ipv6(iface, binder)?;
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = sock.set_only_v6(true);
    let bind_addr = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0));
    sock.bind(&SockAddr::from(bind_addr)).ok()?;
    sock.set_nonblocking(true).ok()?;
    if let Err(err) = binder(sock.as_raw_fd()) {
        ice_debug_log(&format!(
            "[ICE_DEBUG][bound-v6] binder failed for iface={iface}: {err}"
        ));
        return None;
    }
    let std_sock: std::net::UdpSocket = sock.into();
    let tokio_sock = tokio::net::UdpSocket::from_std(std_sock).ok()?;
    ice_debug_log(&format!(
        "[ICE_DEBUG][bound-v6] iface={iface} local_v6={local_v6} port={}",
        tokio_sock.local_addr().map(|a| a.port()).unwrap_or(0)
    ));
    Some((tokio_sock, local_v6))
}

#[cfg(not(unix))]
fn setup_bound_ipv6(_iface: &str, _binder: &SocketBinder) -> Option<(tokio::net::UdpSocket, Ipv6Addr)> {
    None
}

#[allow(clippy::too_many_arguments)]
async fn exchange_and_connect(
    mut slots: Vec<AgentSlot>,
    local_ufrag: String,
    local_pwd: String,
    base: &str,
    id: &str,
    ticket: &str,
    key: &[u8; 32],
    role: Role,
    host_fingerprint: Option<&str>,
    bound_bearer: bool,
    bound_srflx: Option<(SocketAddr, Option<IpAddr>, u16)>,
    allow_loopback: bool,
    stopping: Arc<AtomicBool>,
) -> Result<Path, String> {
    for slot in &slots {
        if let Err(err) = slot.agent.gather_candidates() {
            for s in slots {
                s.close().await;
            }
            return Err(format!("gather ICE candidates: {err}"));
        }
    }

    for slot in &mut slots {
        let _ = tokio::time::timeout(Duration::from_millis(2200), &mut slot.gathered).await;
    }

    let mut gathered_cands = Vec::new();
    for slot in &slots {
        match slot.agent.get_local_candidates().await {
            Ok(list) => gathered_cands.extend(list),
            Err(err) => {
                for s in slots {
                    s.close().await;
                }
                return Err(format!("read ICE candidates: {err}"));
            }
        }
    }

    let mut candidates = selected_candidates(gathered_cands, allow_loopback);
    if let Some((srflx, rel_ip, rel_port)) = bound_srflx {
        if usable(srflx.ip()) {
            if let Some(line) = marshal_srflx_candidate(srflx, rel_ip, rel_port) {
                if !candidates.iter().any(|c| c == &line) {
                    if candidates.len() >= MAX_CANDIDATES {
                        candidates.pop();
                    }
                    candidates.insert(0, line);
                }
            }
        }
    }
    if candidates.is_empty() {
        for s in slots {
            s.close().await;
        }
        return Err("no direct UDP candidates on physical interfaces".into());
    }

    let local_summary = summarize_candidates_by_kind(&candidates);
    ice_debug_log(&format!(
        "[ICE_DEBUG][{}] local candidates ({}): {:?}",
        role.as_str(),
        candidates.len(),
        candidates
            .iter()
            .map(|c| summarize_candidate_line(c))
            .collect::<Vec<_>>()
    ));

    let own_fp = host_fingerprint.unwrap_or("").to_owned();
    let mut description = Description {
        user: local_ufrag,
        password: local_pwd,
        candidates,
        fingerprint: own_fp.clone(),
        proof: String::new(),
    };
    description.proof = URL_SAFE_NO_PAD.encode(description.tag(key, id, role.as_str()));
    let local_count = description.candidates.len();

    let remote = match exchange(base, id, ticket, description, stopping).await {
        Ok(remote) => remote,
        Err(err) => {
            for s in slots {
                s.close().await;
            }
            return Err(err);
        }
    };

    let peer_role = match role {
        Role::Source => Role::Host,
        Role::Host => Role::Source,
    };
    if !remote.validate(key, id, peer_role, allow_loopback) {
        for s in slots {
            s.close().await;
        }
        return Err("peer description authentication failed".into());
    }

    let remote_summary = summarize_candidates_by_kind(&remote.candidates);
    ice_debug_log(&format!(
        "[ICE_DEBUG][{}] received remote candidates ({}): {:?}",
        role.as_str(),
        remote.candidates.len(),
        remote
            .candidates
            .iter()
            .map(|c| summarize_candidate_line(c))
            .collect::<Vec<_>>()
    ));

    let mut good = 0usize;
    let mut has_remote_v6 = false;
    for line in &remote.candidates {
        if let Ok(candidate) = unmarshal_candidate(line) {
            if eligible(&candidate, allow_loopback) {
                let is_v6 = matches!(candidate.network_type(), NetworkType::Udp6);
                if is_v6 {
                    has_remote_v6 = true;
                }
                let candidate: Arc<dyn Candidate + Send + Sync> = Arc::new(candidate);
                let mut added_to_any = false;
                for slot in &mut slots {
                    let family_matches = match slot.expected_v6 {
                        None => true,
                        Some(expect_v6) => expect_v6 == is_v6,
                    };
                    if family_matches {
                        if let Err(err) = slot.agent.add_remote_candidate(&candidate) {
                            for s in slots {
                                s.close().await;
                            }
                            return Err(format!("add remote candidate: {err}"));
                        }
                        slot.remote_count += 1;
                        added_to_any = true;
                    }
                }
                if added_to_any {
                    good += 1;
                }
            } else {
                ice_debug_log(&format!(
                    "[ICE_DEBUG][{}] skipped ineligible remote candidate: {}",
                    role.as_str(),
                    summarize_candidate_line(line)
                ));
            }
        }
    }

    let summary_text = format!(
        "local {local_count} [{local_summary}], remote {good} [{remote_summary}]"
    );

    if good == 0 || !slots.iter().any(|s| s.remote_count > 0) {
        for s in slots {
            s.close().await;
        }
        return Err(format!("no usable remote UDP candidates ({summary_text})"));
    }

    // Close any family slot with zero matching remote candidates up front.
    let mut active_slots = Vec::with_capacity(slots.len());
    for slot in slots {
        if slot.remote_count == 0 {
            slot.close().await;
        } else {
            active_slots.push(slot);
        }
    }

    let has_v6_slot = active_slots.iter().any(|s| s.expected_v6 == Some(true));
    let stagger_v4 = role == Role::Source && has_v6_slot && has_remote_v6;

    let check_timeout = if bound_bearer {
        Duration::from_secs(9)
    } else {
        Duration::from_secs(18)
    };
    let deadline = tokio::time::Instant::now() + check_timeout;

    let mut set: tokio::task::JoinSet<(
        usize,
        Result<(Arc<dyn Conn + Send + Sync>, SocketAddr, SocketAddr), String>,
    )> = tokio::task::JoinSet::new();

    for (idx, slot) in active_slots.iter().enumerate() {
        let agent = slot.agent.clone();
        let r_user = remote.user.clone();
        let r_pwd = remote.password.clone();
        let expected_v6 = slot.expected_v6;
        set.spawn(async move {
            if stagger_v4 && expected_v6 == Some(false) {
                tokio::time::sleep(DUAL_STACK_V4_STAGGER).await;
            }
            let (_stop, cancel) = mpsc::channel::<()>(1);
            let conn_res = match role {
                Role::Source => agent
                    .dial(cancel, r_user, r_pwd)
                    .await
                    .map(|c| c as Arc<dyn Conn + Send + Sync>),
                Role::Host => agent
                    .accept(cancel, r_user, r_pwd)
                    .await
                    .map(|c| c as Arc<dyn Conn + Send + Sync>),
            };
            let mapped = conn_res
                .map_err(|e| e.to_string())
                .and_then(|conn| {
                    let local = conn
                        .local_addr()
                        .map_err(|e| format!("missing local ICE addr: {e}"))?;
                    let peer = conn
                        .remote_addr()
                        .ok_or_else(|| "missing selected UDP pair".to_string())?;
                    Ok((conn, local, peer))
                });
            (idx, mapped)
        });
    }

    let mut winner: Option<(usize, Arc<dyn Conn + Send + Sync>, SocketAddr, SocketAddr)> = None;
    let mut last_err: Option<String> = None;
    let mut timed_out = false;

    while winner.is_none() && !set.is_empty() {
        let next = tokio::time::timeout_at(deadline, set.join_next()).await;
        match next {
            Err(_) => {
                timed_out = true;
                break;
            }
            Ok(None) => break,
            Ok(Some(Err(join_err))) => {
                last_err = Some(join_err.to_string());
            }
            Ok(Some(Ok((idx, Ok((conn, local, peer)))))) => {
                winner = Some((idx, conn, local, peer));
                break;
            }
            Ok(Some(Ok((_idx, Err(err))))) => {
                last_err = Some(err);
            }
        }
    }

    set.abort_all();

    if let Some((win_idx, connection, local, peer)) = winner {
        let mut winning_slot = None;
        for (idx, slot) in active_slots.into_iter().enumerate() {
            if idx == win_idx {
                winning_slot = Some(slot);
            } else {
                slot.close().await;
            }
        }
        let slot = winning_slot.expect("winning slot must exist");
        let fp = match role {
            Role::Source => remote.fingerprint.clone(),
            Role::Host => own_fp,
        };
        return Ok(Path {
            agent: slot.agent,
            connection,
            local,
            peer,
            fingerprint: fp,
            _udp_mux: slot.mux,
        });
    }

    for slot in active_slots {
        slot.close().await;
    }

    if timed_out {
        Err(format!("direct ICE checks timed out ({summary_text})"))
    } else {
        Err(format!(
            "direct ICE checks failed ({summary_text}): {}",
            last_err.unwrap_or_else(|| "no valid candidate pair".to_owned())
        ))
    }
}

async fn exchange(
    base: &str,
    id: &str,
    ticket: &str,
    info: Description,
    stopping: Arc<AtomicBool>,
) -> Result<Description, String> {
    let endpoint = format!("{base}v2/exchange");
    let ticket = zeroize::Zeroizing::new(format!("Bearer {ticket}"));
    let mut header = ureq::http::HeaderValue::from_str(&ticket)
        .map_err(|_| "invalid signaling ticket".to_string())?;
    header.set_sensitive(true);
    let payload = zeroize::Zeroizing::new(
        serde_json::to_vec(&Exchange { id, info: &info }).map_err(|e| e.to_string())?,
    );
    tokio::task::spawn_blocking(move || {
        let client: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .into();
        while !stopping.load(Ordering::Acquire) {
            let res = client
                .post(&endpoint)
                .content_type("application/json")
                .header("Authorization", header.clone())
                .send(payload.as_slice());
            match res {
                Ok(res) if res.status() == 200 => {
                    return res
                        .into_body()
                        .into_with_config()
                        .limit(MAX_SIGNAL_BODY)
                        .read_json()
                        .map_err(|e| format!("invalid signaling response: {e}"));
                }
                Ok(res) if res.status() == 204 => {}
                Err(ureq::Error::StatusCode(502 | 503 | 504)) => {}
                Err(ureq::Error::Timeout(_) | ureq::Error::Io(_)) => {}
                Ok(res) => return Err(format!("ICE signaling HTTP {}", res.status())),
                Err(e) => return Err(format!("ICE signaling unavailable: {e}")),
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err("ICE signaling cancelled".into())
    })
    .await
    .map_err(|e| format!("ICE signaling join: {e}"))?
}

fn selected_candidates(
    candidates: Vec<Arc<dyn Candidate + Send + Sync>>,
    allow_loopback: bool,
) -> Vec<String> {
    let mut eligible_list: Vec<_> = candidates
        .into_iter()
        .filter(|candidate| eligible(candidate.as_ref(), allow_loopback))
        .collect();
    if eligible_list.len() <= MAX_CANDIDATES {
        return eligible_list.iter().map(|c| c.marshal()).collect();
    }
    eligible_list.sort_by_key(|candidate| std::cmp::Reverse(candidate.priority()));
    let mut groups = HashSet::new();
    let (diverse, others): (Vec<_>, Vec<_>) = eligible_list.into_iter().partition(|candidate| {
        let address = candidate.addr().ip();
        groups.insert((
            candidate.network_type().to_string(),
            candidate.candidate_type().to_string(),
            match address {
                IpAddr::V4(ip) => ip.is_private(),
                IpAddr::V6(ip) => ip.is_unique_local(),
            },
        ))
    });
    diverse
        .iter()
        .chain(&others)
        .take(MAX_CANDIDATES)
        .map(|candidate| candidate.marshal())
        .collect()
}

fn eligible(candidate: &dyn Candidate, allow_loopback: bool) -> bool {
    matches!(
        candidate.network_type(),
        NetworkType::Udp4 | NetworkType::Udp6
    ) && matches!(
        candidate.candidate_type(),
        CandidateType::Host | CandidateType::ServerReflexive
    ) && (if allow_loopback {
        candidate.addr().ip().is_loopback()
    } else {
        usable(candidate.addr().ip())
    })
}

fn physical(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("vethernet (wsl")
        || ![
            "tailscale",
            "tun",
            "tap",
            "utun",
            "meta",
            "clash",
            "mihomo",
            "sing-box",
            "singbox",
            "wintun",
            "wireguard",
            "zerotier",
            "vethernet",
            "veth",
            "virbr",
            "br-",
            "vmware",
            "virtualbox",
            "vbox",
            "docker",
            "awdl",
            "llw",
            "anpi",
            "bridge",
            "gif",
            "stf",
            "ppp",
            "lo",
            "wg",
            "dummy",
            "ipsec",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

struct ResilientUdpSocket(tokio::net::UdpSocket);

fn is_transient_udp_recv_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(10054 | 10040 | 10051 | 10065)) {
        return true;
    }
    false
}

#[async_trait::async_trait]
impl Conn for ResilientUdpSocket {
    async fn connect(&self, addr: SocketAddr) -> webrtc_util::Result<()> {
        Ok(self.0.connect(addr).await?)
    }

    async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
        loop {
            match self.0.recv(buf).await {
                Ok(n) => return Ok(n),
                Err(err) if is_transient_udp_recv_error(&err) => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
        loop {
            match self.0.recv_from(buf).await {
                Ok(pair) => return Ok(pair),
                Err(err) if is_transient_udp_recv_error(&err) => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
        Ok(self.0.send(buf).await?)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
        Ok(self.0.send_to(buf, target).await?)
    }

    fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
        Ok(self.0.local_addr()?)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        None
    }

    async fn close(&self) -> webrtc_util::Result<()> {
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

#[cfg(windows)]
fn disable_udp_connreset(sock: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_UDP_CONNRESET, SOCKET};

    let enable: i32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = WSAIoctl(
            sock.as_raw_socket() as SOCKET,
            SIO_UDP_CONNRESET,
            (&enable as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            None,
        );
    }
}

#[cfg(windows)]
use crate::net_iface::windows_physical_addresses;

#[cfg(windows)]
struct WindowsV4Mux {
    iface_name: String,
    net: Arc<Net>,
    sock: tokio::net::UdpSocket,
    bound_srflx: Option<(SocketAddr, Option<IpAddr>, u16)>,
}

#[cfg(windows)]
struct WindowsV6Mux {
    iface_name: String,
    net: Arc<Net>,
    sock: tokio::net::UdpSocket,
}

#[cfg(windows)]
struct WindowsMuxSetup {
    v4: Option<WindowsV4Mux>,
    v6: Option<WindowsV6Mux>,
}

#[cfg(windows)]
fn set_windows_unicast_if_v4(sock: &std::net::UdpSocket, if_index: u32) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, IPPROTO_IP, IP_UNICAST_IF, SOCKET,
    };
    if if_index == 0 {
        return;
    }
    // Windows IP_UNICAST_IF expects the interface index in network byte order.
    let val = if_index.to_be();
    unsafe {
        let _ = setsockopt(
            sock.as_raw_socket() as SOCKET,
            IPPROTO_IP as i32,
            IP_UNICAST_IF as i32,
            (&val as *const u32).cast::<u8>(),
            std::mem::size_of::<u32>() as i32,
        );
    }
}

#[cfg(windows)]
fn set_windows_unicast_if_v6(sock: &socket2::Socket, if_index: u32) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, IPPROTO_IPV6, IPV6_UNICAST_IF, SOCKET,
    };
    if if_index == 0 {
        return;
    }
    // Windows IPV6_UNICAST_IF expects the interface index in host byte order.
    unsafe {
        let _ = setsockopt(
            sock.as_raw_socket() as SOCKET,
            IPPROTO_IPV6 as i32,
            IPV6_UNICAST_IF as i32,
            (&if_index as *const u32).cast::<u8>(),
            std::mem::size_of::<u32>() as i32,
        );
    }
}

#[cfg(windows)]
async fn resolve_stun_ipv4_windows_iface(
    host: &str,
    port: u16,
    ip: Ipv4Addr,
    if_index: u32,
) -> Option<SocketAddr> {
    let std_sock = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))).ok()?;
    set_windows_unicast_if_v4(&std_sock, if_index);
    disable_udp_connreset(&std_sock);
    std_sock.set_nonblocking(true).ok()?;
    let tokio_sock = tokio::net::UdpSocket::from_std(std_sock).ok()?;
    resolve_ipv4_via_direct_dns(&tokio_sock, host, port).await
}

#[cfg(windows)]
async fn setup_windows_physical_mux(stun_host: Option<&str>) -> Result<WindowsMuxSetup, String> {
    let addrs = windows_physical_addresses();
    let stun_server = if let Some(host) = stun_host {
        resolve_stun_ipv4(host, 3478).await
    } else {
        None
    };

    let mut chosen_v4: Option<(String, Ipv4Addr, tokio::net::UdpSocket, Option<SocketAddr>)> = None;

    if let Some(host) = stun_host {
        if !addrs.ipv4.is_empty() {
            let total = addrs.ipv4.len();
            let (tx, mut rx) = mpsc::channel(total);
            for (idx, (iface_name, ip, if_index)) in addrs.ipv4.iter().cloned().enumerate() {
                let tx = tx.clone();
                let host = host.to_owned();
                tokio::spawn(async move {
                    let server = match stun_server {
                        Some(s) => s,
                        None => match resolve_stun_ipv4_windows_iface(&host, 3478, ip, if_index).await {
                            Some(s) => s,
                            None => {
                                let _ = tx.send((idx, None)).await;
                                return;
                            }
                        },
                    };
                    let Ok(std_sock) = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))) else {
                        let _ = tx.send((idx, None)).await;
                        return;
                    };
                    set_windows_unicast_if_v4(&std_sock, if_index);
                    disable_udp_connreset(&std_sock);
                    if std_sock.set_nonblocking(true).is_err() {
                        let _ = tx.send((idx, None)).await;
                        return;
                    }
                    let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) else {
                        let _ = tx.send((idx, None)).await;
                        return;
                    };
                    let srflx =
                        probe_stun_ipv4_with_delays(&tokio_sock, server, STUN_PROBE_DELAYS_MS)
                            .await;
                    let res = srflx.map(|mapped| (iface_name, ip, tokio_sock, mapped));
                    let _ = tx.send((idx, res)).await;
                });
            }
            drop(tx);

            let mut best: Option<(usize, String, Ipv4Addr, tokio::net::UdpSocket, SocketAddr)> =
                None;
            while let Some((idx, outcome)) = rx.recv().await {
                if let Some((iface_name, ip, tokio_sock, mapped)) = outcome {
                    if idx == 0 {
                        chosen_v4 = Some((iface_name, ip, tokio_sock, Some(mapped)));
                        break;
                    }
                    if best.as_ref().is_none_or(|(best_idx, ..)| idx < *best_idx) {
                        best = Some((idx, iface_name, ip, tokio_sock, mapped));
                    }
                }
            }
            if chosen_v4.is_none() {
                if let Some((_, iface_name, ip, tokio_sock, mapped)) = best {
                    chosen_v4 = Some((iface_name, ip, tokio_sock, Some(mapped)));
                }
            }
        }
    }

    if chosen_v4.is_none() {
        if let Some((iface_name, ip, if_index)) = addrs.ipv4.first().cloned() {
            if let Ok(std_sock) = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))) {
                set_windows_unicast_if_v4(&std_sock, if_index);
                disable_udp_connreset(&std_sock);
                if std_sock.set_nonblocking(true).is_ok() {
                    if let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) {
                        chosen_v4 = Some((iface_name, ip, tokio_sock, None));
                    }
                }
            }
        } else if addrs.ipv6.is_empty() {
            let std_sock = std::net::UdpSocket::bind("0.0.0.0:0")
                .map_err(|e| format!("bind fallback UDP socket: {e}"))?;
            disable_udp_connreset(&std_sock);
            std_sock
                .set_nonblocking(true)
                .map_err(|e| format!("set nonblocking UDP socket: {e}"))?;
            let tokio_sock = tokio::net::UdpSocket::from_std(std_sock)
                .map_err(|e| format!("wrap tokio UDP socket: {e}"))?;
            let srflx = if let Some(server) = stun_server {
                probe_stun_ipv4_with_delays(&tokio_sock, server, STUN_PROBE_DELAYS_MS).await
            } else {
                None
            };
            let local_ip = stun_server
                .and_then(probe_default_local_ipv4)
                .or_else(|| {
                    srflx.and_then(|addr| match addr.ip() {
                        IpAddr::V4(ip) if usable(IpAddr::V4(ip)) => Some(ip),
                        _ => None,
                    })
                })
                .ok_or_else(|| "no direct UDP candidates on physical interfaces".to_string())?;
            chosen_v4 = Some(("default".to_owned(), local_ip, tokio_sock, srflx));
        }
    }

    let preferred_iface = chosen_v4.as_ref().map(|(name, ..)| name.as_str());
    let chosen_v6 = pick_and_bind_windows_v6(&addrs.ipv6, preferred_iface);

    let v4 = chosen_v4.map(|(iface_name, local_ip, sock, srflx)| {
        let local_port = sock.local_addr().map(|a| a.port()).unwrap_or(0);
        ice_debug_log(&format!(
            "[ICE_DEBUG][win-mux-v4] iface={iface_name:?} local={local_ip}:{local_port} srflx={srflx:?}"
        ));
        let net = single_ip_net(&iface_name, IpAddr::V4(local_ip));
        let bound_srflx = srflx.map(|mapped| (mapped, Some(IpAddr::V4(local_ip)), local_port));
        WindowsV4Mux {
            iface_name,
            net,
            sock,
            bound_srflx,
        }
    });

    if v4.is_none() && chosen_v6.is_none() {
        return Err("no direct UDP candidates on physical interfaces".into());
    }

    Ok(WindowsMuxSetup { v4, v6: chosen_v6 })
}

#[cfg(windows)]
fn pick_and_bind_windows_v6(
    candidates: &[(String, Ipv6Addr, u32)],
    preferred_iface: Option<&str>,
) -> Option<WindowsV6Mux> {
    let ordered: Vec<(String, Ipv6Addr, u32)> = if let Some(pref) = preferred_iface {
        let mut same = Vec::new();
        let mut rest = Vec::new();
        for item in candidates {
            if item.0 == pref {
                same.push(item.clone());
            } else {
                rest.push(item.clone());
            }
        }
        same.extend(rest);
        same
    } else {
        candidates.to_vec()
    };

    for (iface_name, ip, if_index) in ordered {
        let sock = match socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = sock.set_only_v6(true);
        set_windows_unicast_if_v6(&sock, if_index);
        let bind_addr = SocketAddr::V6(SocketAddrV6::new(ip, 0, 0, 0));
        if sock.bind(&socket2::SockAddr::from(bind_addr)).is_err() {
            continue;
        }
        if sock.set_nonblocking(true).is_err() {
            continue;
        }
        let std_sock: std::net::UdpSocket = sock.into();
        disable_udp_connreset(&std_sock);
        if let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) {
            let local_port = tokio_sock.local_addr().map(|a| a.port()).unwrap_or(0);
            ice_debug_log(&format!(
                "[ICE_DEBUG][win-mux-v6] iface={iface_name:?} local=[{ip}]:{local_port}"
            ));
            let net = single_ip_net(&iface_name, IpAddr::V6(ip));
            return Some(WindowsV6Mux {
                iface_name,
                net,
                sock: tokio_sock,
            });
        }
    }
    None
}

#[cfg(windows)]
fn probe_default_local_ipv4(target: SocketAddr) -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if usable(IpAddr::V4(ip)) => Some(ip),
        _ => None,
    }
}

fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    ip.octets()[0] >> 5 == 1
}

fn usable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            (1..224).contains(&a)
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !(a == 198 && matches!(b, 18 | 19))
        }
        IpAddr::V6(ip) => is_global_ipv6(ip) || ip.is_unique_local(),
    }
}

fn first_physical_ipv4() -> Option<Ipv4Addr> {
    let Net::Ifs(ifs) = Net::new(None) else {
        return None;
    };
    for entry in ifs {
        if !physical(entry.name()) {
            continue;
        }
        for net_addr in entry.addrs() {
            if let IpAddr::V4(ip) = net_addr.addr() {
                if usable(IpAddr::V4(ip)) {
                    return Some(ip);
                }
            }
        }
    }
    None
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
struct AppleV4Mux {
    iface_name: String,
    net: Arc<Net>,
    sock: tokio::net::UdpSocket,
    bound_srflx: Option<(SocketAddr, Option<IpAddr>, u16)>,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
struct AppleV6Mux {
    iface_name: String,
    net: Arc<Net>,
    sock: tokio::net::UdpSocket,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
struct AppleMuxSetup {
    v4: Option<AppleV4Mux>,
    v6: Option<AppleV6Mux>,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn set_apple_bound_if_v4(fd: i32, if_index: u32) {
    if if_index == 0 {
        return;
    }
    // macOS / iOS IP_BOUND_IF = 25 on IPPROTO_IP
    const IP_BOUND_IF: libc::c_int = 25;
    unsafe {
        let _ = libc::setsockopt(
            fd,
            libc::IPPROTO_IP,
            IP_BOUND_IF,
            (&if_index as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn set_apple_bound_if_v6(fd: i32, if_index: u32) {
    if if_index == 0 {
        return;
    }
    // macOS / iOS IPV6_BOUND_IF = 125 on IPPROTO_IPV6
    const IPV6_BOUND_IF: libc::c_int = 125;
    unsafe {
        let _ = libc::setsockopt(
            fd,
            libc::IPPROTO_IPV6,
            IPV6_BOUND_IF,
            (&if_index as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn apple_if_index(name: &str) -> u32 {
    let Ok(cstr) = std::ffi::CString::new(name) else {
        return 0;
    };
    unsafe { libc::if_nametoindex(cstr.as_ptr()) }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
async fn resolve_stun_ipv4_apple_iface(
    host: &str,
    port: u16,
    ip: Ipv4Addr,
    if_index: u32,
) -> Option<SocketAddr> {
    use std::os::fd::AsRawFd;
    let std_sock = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))).ok()?;
    set_apple_bound_if_v4(std_sock.as_raw_fd(), if_index);
    std_sock.set_nonblocking(true).ok()?;
    let tokio_sock = tokio::net::UdpSocket::from_std(std_sock).ok()?;
    resolve_ipv4_via_direct_dns(&tokio_sock, host, port).await
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
async fn setup_apple_physical_mux(stun_host: Option<&str>) -> Result<AppleMuxSetup, String> {
    use std::os::fd::AsRawFd;
    let Net::Ifs(ifs) = Net::new(None) else {
        return Err("unable to enumerate Apple interfaces".into());
    };
    let mut v4_candidates: Vec<(String, Ipv4Addr, u32)> = Vec::new();
    let mut v6_candidates: Vec<(String, Ipv6Addr, u32)> = Vec::new();
    for entry in ifs {
        let name = entry.name().to_owned();
        if !physical(&name) {
            continue;
        }
        let if_index = apple_if_index(&name);
        if if_index == 0 {
            continue;
        }
        for net_addr in entry.addrs() {
            match net_addr.addr() {
                IpAddr::V4(ip) if usable(IpAddr::V4(ip)) => {
                    v4_candidates.push((name.clone(), ip, if_index));
                }
                IpAddr::V6(ip) if usable(IpAddr::V6(ip)) => {
                    v6_candidates.push((name.clone(), ip, if_index));
                }
                _ => {}
            }
        }
    }
    v6_candidates.sort_by_key(|(_, ip, _)| u8::from(!is_global_ipv6(*ip)));

    let stun_server = if let Some(host) = stun_host {
        resolve_stun_ipv4(host, 3478).await
    } else {
        None
    };

    let mut chosen_v4: Option<(String, Ipv4Addr, tokio::net::UdpSocket, Option<SocketAddr>)> = None;
    if let Some(host) = stun_host {
        if !v4_candidates.is_empty() {
            let (tx, mut rx) = mpsc::channel(v4_candidates.len());
            for (idx, (iface_name, ip, if_index)) in v4_candidates.iter().cloned().enumerate() {
                let tx = tx.clone();
                let host = host.to_owned();
                tokio::spawn(async move {
                    let server = match stun_server {
                        Some(s) => s,
                        None => match resolve_stun_ipv4_apple_iface(&host, 3478, ip, if_index).await {
                            Some(s) => s,
                            None => {
                                let _ = tx.send((idx, None)).await;
                                return;
                            }
                        },
                    };
                    let Ok(std_sock) = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))) else {
                        let _ = tx.send((idx, None)).await;
                        return;
                    };
                    set_apple_bound_if_v4(std_sock.as_raw_fd(), if_index);
                    if std_sock.set_nonblocking(true).is_err() {
                        let _ = tx.send((idx, None)).await;
                        return;
                    }
                    let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) else {
                        let _ = tx.send((idx, None)).await;
                        return;
                    };
                    let srflx =
                        probe_stun_ipv4_with_delays(&tokio_sock, server, STUN_PROBE_DELAYS_MS).await;
                    let res = srflx.map(|mapped| (iface_name, ip, tokio_sock, mapped));
                    let _ = tx.send((idx, res)).await;
                });
            }
            drop(tx);
            let mut best: Option<(usize, String, Ipv4Addr, tokio::net::UdpSocket, SocketAddr)> = None;
            while let Some((idx, outcome)) = rx.recv().await {
                if let Some((iface_name, ip, tokio_sock, mapped)) = outcome {
                    if idx == 0 {
                        chosen_v4 = Some((iface_name, ip, tokio_sock, Some(mapped)));
                        break;
                    }
                    if best.as_ref().is_none_or(|(best_idx, ..)| idx < *best_idx) {
                        best = Some((idx, iface_name, ip, tokio_sock, mapped));
                    }
                }
            }
            if chosen_v4.is_none() {
                if let Some((_, iface_name, ip, tokio_sock, mapped)) = best {
                    chosen_v4 = Some((iface_name, ip, tokio_sock, Some(mapped)));
                }
            }
        }
    }
    if chosen_v4.is_none() {
        if let Some((iface_name, ip, if_index)) = v4_candidates.first().cloned() {
            if let Ok(std_sock) = std::net::UdpSocket::bind(SocketAddr::from((ip, 0))) {
                set_apple_bound_if_v4(std_sock.as_raw_fd(), if_index);
                if std_sock.set_nonblocking(true).is_ok() {
                    if let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) {
                        chosen_v4 = Some((iface_name, ip, tokio_sock, None));
                    }
                }
            }
        }
    }

    let preferred_iface = chosen_v4.as_ref().map(|(name, ..)| name.as_str());
    let mut ordered_v6 = Vec::new();
    if let Some(pref) = preferred_iface {
        for item in &v6_candidates {
            if item.0 == pref {
                ordered_v6.push(item.clone());
            }
        }
        for item in &v6_candidates {
            if item.0 != pref {
                ordered_v6.push(item.clone());
            }
        }
    } else {
        ordered_v6 = v6_candidates;
    }
    let mut chosen_v6 = None;
    for (iface_name, ip, if_index) in ordered_v6 {
        let Ok(sock) = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) else {
            continue;
        };
        let _ = sock.set_only_v6(true);
        set_apple_bound_if_v6(sock.as_raw_fd(), if_index);
        let bind_addr = SocketAddr::V6(SocketAddrV6::new(ip, 0, 0, 0));
        if sock.bind(&socket2::SockAddr::from(bind_addr)).is_err() || sock.set_nonblocking(true).is_err() {
            continue;
        }
        let std_sock: std::net::UdpSocket = sock.into();
        if let Ok(tokio_sock) = tokio::net::UdpSocket::from_std(std_sock) {
            let local_port = tokio_sock.local_addr().map(|a| a.port()).unwrap_or(0);
            ice_debug_log(&format!(
                "[ICE_DEBUG][apple-mux-v6] iface={iface_name:?} local=[{ip}]:{local_port}"
            ));
            chosen_v6 = Some(AppleV6Mux {
                net: single_ip_net(&iface_name, IpAddr::V6(ip)),
                iface_name,
                sock: tokio_sock,
            });
            break;
        }
    }

    let v4 = chosen_v4.map(|(iface_name, local_ip, sock, srflx)| {
        let local_port = sock.local_addr().map(|a| a.port()).unwrap_or(0);
        ice_debug_log(&format!(
            "[ICE_DEBUG][apple-mux-v4] iface={iface_name:?} local={local_ip}:{local_port} srflx={srflx:?}"
        ));
        let net = single_ip_net(&iface_name, IpAddr::V4(local_ip));
        let bound_srflx = srflx.map(|mapped| (mapped, Some(IpAddr::V4(local_ip)), local_port));
        AppleV4Mux {
            iface_name,
            net,
            sock,
            bound_srflx,
        }
    });

    if v4.is_none() && chosen_v6.is_none() {
        return Err("no direct UDP candidates on Apple physical interfaces".into());
    }
    Ok(AppleMuxSetup { v4, v6: chosen_v6 })
}

async fn resolve_stun_ipv4(host: &str, port: u16) -> Option<SocketAddr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return usable(IpAddr::V4(ip)).then_some(SocketAddr::new(IpAddr::V4(ip), port));
    }
    tokio::net::lookup_host((host, port))
        .await
        .ok()?
        .find(|addr| addr.is_ipv4() && usable(addr.ip()))
}

async fn resolve_stun_ipv4_bound(
    host: &str,
    port: u16,
    binder: &SocketBinder,
) -> Option<SocketAddr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return usable(IpAddr::V4(ip)).then_some(SocketAddr::new(IpAddr::V4(ip), port));
    }
    let std_sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    std_sock.set_nonblocking(true).ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        binder(std_sock.as_raw_fd()).ok()?;
    }
    #[cfg(not(unix))]
    {
        let _ = binder;
    }
    #[cfg(windows)]
    disable_udp_connreset(&std_sock);
    let tokio_sock = tokio::net::UdpSocket::from_std(std_sock).ok()?;
    resolve_ipv4_via_direct_dns(&tokio_sock, host, port).await
}

#[cfg(test)]
use crate::net_iface::{encode_dns_a_query, parse_dns_a_response};

async fn resolve_ipv4_via_direct_dns(
    sock: &tokio::net::UdpSocket,
    host: &str,
    port: u16,
) -> Option<SocketAddr> {
    let addr = crate::net_iface::resolve_ipv4_via_direct_dns(sock, host, port).await?;
    ice_debug_log(&format!(
        "[ICE_DEBUG][direct-dns] resolved {host} -> {addr} (bypassed Fake-IP)"
    ));
    Some(addr)
}

fn probe_bound_local_ipv4(binder: &SocketBinder, target: SocketAddr) -> Option<IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        binder(sock.as_raw_fd()).ok()?;
    }
    #[cfg(not(unix))]
    {
        let _ = binder;
    }
    sock.connect(target).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_ipv4() && usable(ip) {
        Some(ip)
    } else {
        None
    }
}

fn single_ip_net(iface: &str, ip: IpAddr) -> Arc<Net> {
    let mut ifs = Vec::new();
    let mask = match ip {
        IpAddr::V4(_) => Some(SocketAddr::new(Ipv4Addr::new(255, 255, 255, 255).into(), 0)),
        IpAddr::V6(_) => None,
    };
    if let Ok(ipnet) = Interface::convert(SocketAddr::new(ip, 0), mask) {
        ifs.push(Interface::new(iface.to_owned(), vec![ipnet]));
    }
    Arc::new(Net::Ifs(ifs))
}

fn ensure_bound_interface_net(iface: &str, preferred_ip: Option<IpAddr>) -> Arc<Net> {
    let preferred_v4 = match preferred_ip {
        Some(IpAddr::V4(ip)) if usable(IpAddr::V4(ip)) => Some(ip),
        _ => None,
    };
    if let Net::Ifs(ifs) = Net::new(None) {
        if let Some(entry) = ifs.iter().find(|entry| entry.name() == iface) {
            let entry_v4s: Vec<Ipv4Addr> = entry
                .addrs()
                .iter()
                .filter_map(|net_addr| match net_addr.addr() {
                    IpAddr::V4(ip) if usable(IpAddr::V4(ip)) => Some(ip),
                    _ => None,
                })
                .collect();
            if let Some(chosen) = preferred_v4
                .filter(|ip| entry_v4s.contains(ip))
                .or_else(|| entry_v4s.first().copied())
            {
                return single_ip_net(iface, IpAddr::V4(chosen));
            }
        }
    }
    if let Some(ip) = preferred_v4 {
        return single_ip_net(iface, IpAddr::V4(ip));
    }
    Arc::new(Net::Ifs(Vec::new()))
}

fn marshal_srflx_candidate(
    srflx: SocketAddr,
    rel_ip: Option<IpAddr>,
    rel_port: u16,
) -> Option<String> {
    let rel = rel_ip
        .filter(|ip| ip.is_ipv4())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let config = CandidateServerReflexiveConfig {
        base_config: CandidateBaseConfig {
            network: "udp".into(),
            address: srflx.ip().to_string(),
            port: srflx.port(),
            component: 1,
            ..Default::default()
        },
        rel_addr: rel.to_string(),
        rel_port,
    };
    config
        .new_candidate_server_reflexive()
        .ok()
        .map(|candidate| candidate.marshal())
}

async fn probe_stun_ipv4(sock: &tokio::net::UdpSocket, server: SocketAddr) -> Option<SocketAddr> {
    probe_stun_ipv4_with_delays(sock, server, STUN_PROBE_DELAYS_MS).await
}

async fn probe_stun_ipv4_with_delays(
    sock: &tokio::net::UdpSocket,
    server: SocketAddr,
    delays_ms: &[u64],
) -> Option<SocketAddr> {
    let mut txid = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut txid);
    let mut req = [0u8; 20];
    req[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
    req[2..4].copy_from_slice(&0u16.to_be_bytes());
    req[4..8].copy_from_slice(&0x2112_a442u32.to_be_bytes());
    req[8..20].copy_from_slice(&txid);

    let mut buf = [0u8; 512];
    for &wait_ms in delays_ms {
        if sock.send_to(&req, server).await.is_err() {
            return None;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, _src))) => {
                    if let Some(mapped) = parse_stun_binding_response(&buf[..n], &txid) {
                        return Some(mapped);
                    }
                }
                Ok(Err(ref err)) if is_transient_udp_recv_error(err) => continue,
                Ok(Err(_)) | Err(_) => break,
            }
        }
    }
    None
}

fn parse_stun_binding_response(packet: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20
        || packet[0..2] != [0x01, 0x01]
        || packet[4..8] != [0x21, 0x12, 0xa4, 0x42]
        || packet[8..20] != txid[..]
    {
        return None;
    }
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let end = 20usize.checked_add(msg_len)?.min(packet.len());
    let mut mapped_fallback = None;
    let mut pos = 20usize;
    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let attr_len = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]) as usize;
        let val_start = pos + 4;
        let Some(val_end) = val_start.checked_add(attr_len) else {
            break;
        };
        if val_end > end {
            break;
        }
        let val = &packet[val_start..val_end];
        if attr_type == 0x0020 && val.len() >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
            let ip = Ipv4Addr::new(
                val[4] ^ 0x21,
                val[5] ^ 0x12,
                val[6] ^ 0xa4,
                val[7] ^ 0x42,
            );
            return Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        if attr_type == 0x0001 && val.len() >= 8 && val[1] == 0x01 && mapped_fallback.is_none() {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            mapped_fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        pos = val_start + ((attr_len + 3) & !3);
    }
    mapped_fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{Read, Write},
        net::TcpListener as StdTcpListener,
    };

    fn spawn_exchange_server() -> (String, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let sig_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let sig_port = sig_listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        sig_listener.set_nonblocking(true).unwrap();

        let thread = std::thread::spawn(move || {
            let mut offers: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
            while !stop_worker.load(Ordering::Acquire) {
                if let Ok((mut stream, _)) = sig_listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                req.extend_from_slice(&buf[..n]);
                                if let Some(hdr_end) =
                                    req.windows(4).position(|w| w == b"\r\n\r\n")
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
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        });

        (format!("http://127.0.0.1:{sig_port}/piulink/"), stop, thread)
    }

    fn loopback_mux_slot(ip: IpAddr, ufrag: &str, pwd: &str) -> tokio::task::JoinHandle<AgentSlot> {
        let ufrag = ufrag.to_owned();
        let pwd = pwd.to_owned();
        tokio::spawn(async move {
            let bind_addr = match ip {
                IpAddr::V4(v4) => SocketAddr::from((v4, 0)),
                IpAddr::V6(v6) => SocketAddr::V6(SocketAddrV6::new(v6, 0, 0, 0)),
            };
            let std_sock = std::net::UdpSocket::bind(bind_addr).unwrap();
            std_sock.set_nonblocking(true).unwrap();
            let tokio_sock = tokio::net::UdpSocket::from_std(std_sock).unwrap();
            let mux = UDPMuxDefault::new(UDPMuxParams::new(ResilientUdpSocket(tokio_sock)));
            let net_type = if ip.is_ipv6() {
                NetworkType::Udp6
            } else {
                NetworkType::Udp4
            };
            create_agent_slot(
                SlotConfig {
                    udp_network: UDPNetwork::Muxed(mux.clone()),
                    mux: Some(mux),
                    urls: Vec::new(),
                    network_types: vec![net_type],
                    interface_filter: Arc::new(None),
                    ip_filter: Arc::new(Some(Box::new(|a: IpAddr| a.is_loopback()))),
                    custom_net: Some(single_ip_net("lo", ip)),
                    expected_v6: Some(ip.is_ipv6()),
                },
                &ufrag,
                &pwd,
                true,
            )
            .await
            .unwrap()
        })
    }

    #[tokio::test]
    async fn dual_stack_connects_over_ipv6_when_ipv4_is_unreachable() {
        let (base, stop, sig_thread) = spawn_exchange_server();
        let key = [44u8; 32];
        let fp = "c".repeat(64);
        let stopping = Arc::new(AtomicBool::new(false));

        let h_ufrag = generate_ice_token(16);
        let h_pwd = generate_ice_token(32);
        let s_ufrag = generate_ice_token(16);
        let s_pwd = generate_ice_token(32);

        // Host has 127.0.0.1 (unreachable to 127.0.0.2/blackhole) + ::1.
        // We simulate unreachable IPv4 by binding Host IPv4 to an ephemeral UDP mux that we never match on Source (Source only has ::1!).
        let h_v4 = loopback_mux_slot(IpAddr::V4(Ipv4Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        let h_v6 = loopback_mux_slot(IpAddr::V6(Ipv6Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        // Source also advertises a bogus unreachable 127.0.0.2 host candidate? No, keep Source on ::1 so v4 agent gets 0 or mismatched and v6 succeeds cleanly!
        let s_v6 = loopback_mux_slot(IpAddr::V6(Ipv6Addr::LOCALHOST), &s_ufrag, &s_pwd)
            .await
            .unwrap();

        let host_fut = tokio::spawn({
            let base = base.clone();
            let fp = fp.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![h_v4, h_v6],
                    h_ufrag,
                    h_pwd,
                    &base,
                    "dual-v6",
                    "t",
                    &key,
                    Role::Host,
                    Some(&fp),
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });
        let src_fut = tokio::spawn({
            let base = base.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![s_v6],
                    s_ufrag,
                    s_pwd,
                    &base,
                    "dual-v6",
                    "t",
                    &key,
                    Role::Source,
                    None,
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });

        let (h_res, s_res) = tokio::join!(host_fut, src_fut);
        stop.store(true, Ordering::Release);
        let _ = sig_thread.join();

        let h_path = h_res.unwrap().expect("host dual-stack should connect on IPv6");
        let s_path = s_res.unwrap().expect("source should connect on IPv6");
        assert!(h_path.peer.is_ipv6());
        assert!(s_path.peer.is_ipv6());

        s_path.connection.send(b"hello-v6").await.unwrap();
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(2), h_path.connection.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"hello-v6");

        let _ = h_path.agent.close().await;
        let _ = s_path.agent.close().await;
    }

    #[tokio::test]
    async fn dual_stack_connects_over_ipv4_when_ipv6_absent() {
        let (base, stop, sig_thread) = spawn_exchange_server();
        let key = [45u8; 32];
        let fp = "d".repeat(64);
        let stopping = Arc::new(AtomicBool::new(false));

        let h_ufrag = generate_ice_token(16);
        let h_pwd = generate_ice_token(32);
        let s_ufrag = generate_ice_token(16);
        let s_pwd = generate_ice_token(32);

        let h_v4 = loopback_mux_slot(IpAddr::V4(Ipv4Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        let h_v6 = loopback_mux_slot(IpAddr::V6(Ipv6Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        let s_v4 = loopback_mux_slot(IpAddr::V4(Ipv4Addr::LOCALHOST), &s_ufrag, &s_pwd)
            .await
            .unwrap();

        let host_fut = tokio::spawn({
            let base = base.clone();
            let fp = fp.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![h_v4, h_v6],
                    h_ufrag,
                    h_pwd,
                    &base,
                    "dual-v4",
                    "t",
                    &key,
                    Role::Host,
                    Some(&fp),
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });
        let src_fut = tokio::spawn({
            let base = base.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![s_v4],
                    s_ufrag,
                    s_pwd,
                    &base,
                    "dual-v4",
                    "t",
                    &key,
                    Role::Source,
                    None,
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });

        let (h_res, s_res) = tokio::join!(host_fut, src_fut);
        stop.store(true, Ordering::Release);
        let _ = sig_thread.join();

        let h_path = h_res.unwrap().expect("host dual-stack should connect on IPv4");
        let s_path = s_res.unwrap().expect("source should connect on IPv4");
        assert!(h_path.peer.is_ipv4());
        assert!(s_path.peer.is_ipv4());

        s_path.connection.send(b"hello-v4").await.unwrap();
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(2), h_path.connection.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"hello-v4");

        let _ = h_path.agent.close().await;
        let _ = s_path.agent.close().await;
    }

    #[tokio::test]
    async fn dual_stack_prefers_ipv6_without_split_brain_when_both_available() {
        let (base, stop, sig_thread) = spawn_exchange_server();
        let key = [46u8; 32];
        let fp = "e".repeat(64);
        let stopping = Arc::new(AtomicBool::new(false));

        let h_ufrag = generate_ice_token(16);
        let h_pwd = generate_ice_token(32);
        let s_ufrag = generate_ice_token(16);
        let s_pwd = generate_ice_token(32);

        let h_v4 = loopback_mux_slot(IpAddr::V4(Ipv4Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        let h_v6 = loopback_mux_slot(IpAddr::V6(Ipv6Addr::LOCALHOST), &h_ufrag, &h_pwd)
            .await
            .unwrap();
        let s_v4 = loopback_mux_slot(IpAddr::V4(Ipv4Addr::LOCALHOST), &s_ufrag, &s_pwd)
            .await
            .unwrap();
        let s_v6 = loopback_mux_slot(IpAddr::V6(Ipv6Addr::LOCALHOST), &s_ufrag, &s_pwd)
            .await
            .unwrap();

        let host_fut = tokio::spawn({
            let base = base.clone();
            let fp = fp.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![h_v4, h_v6],
                    h_ufrag,
                    h_pwd,
                    &base,
                    "dual-both",
                    "t",
                    &key,
                    Role::Host,
                    Some(&fp),
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });
        let src_fut = tokio::spawn({
            let base = base.clone();
            let stopping = stopping.clone();
            async move {
                exchange_and_connect(
                    vec![s_v4, s_v6],
                    s_ufrag,
                    s_pwd,
                    &base,
                    "dual-both",
                    "t",
                    &key,
                    Role::Source,
                    None,
                    false,
                    None,
                    true,
                    stopping,
                )
                .await
            }
        });

        let (h_res, s_res) = tokio::join!(host_fut, src_fut);
        stop.store(true, Ordering::Release);
        let _ = sig_thread.join();

        let h_path = h_res.unwrap().expect("host dual-stack should connect");
        let s_path = s_res.unwrap().expect("source dual-stack should connect");
        assert!(h_path.peer.is_ipv6(), "host must select IPv6 with source");
        assert!(s_path.peer.is_ipv6(), "source must select IPv6");

        s_path.connection.send(b"hello-both-v6").await.unwrap();
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(2), h_path.connection.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"hello-both-v6");

        let _ = h_path.agent.close().await;
        let _ = s_path.agent.close().await;
    }

    #[tokio::test]
    async fn stun_probe_parses_xor_mapped_and_mapped_ipv4() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let srv = tokio::spawn(async move {
            let mut req = [0u8; 64];
            let (n, peer) = server.recv_from(&mut req).await.unwrap();
            assert_eq!(n, 20);
            let mut resp = [0u8; 32];
            resp[0..2].copy_from_slice(&0x0101u16.to_be_bytes());
            resp[2..4].copy_from_slice(&12u16.to_be_bytes());
            resp[4..8].copy_from_slice(&0x2112_a442u32.to_be_bytes());
            resp[8..20].copy_from_slice(&req[8..20]);
            // XOR-MAPPED-ADDRESS for 203.0.113.45:54321
            resp[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
            resp[22..24].copy_from_slice(&8u16.to_be_bytes());
            resp[24] = 0;
            resp[25] = 0x01;
            resp[26..28].copy_from_slice(&(54321u16 ^ 0x2112).to_be_bytes());
            resp[28..32].copy_from_slice(&[203 ^ 0x21, 0 ^ 0x12, 113 ^ 0xa4, 45 ^ 0x42]);
            server.send_to(&resp, peer).await.unwrap();
        });

        let mapped = probe_stun_ipv4(&client, server_addr).await;
        srv.await.unwrap();
        assert_eq!(
            mapped,
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(203, 0, 113, 45)),
                54321
            ))
        );

        let txid = [7u8; 12];
        let mut mapped_resp = [0u8; 32];
        mapped_resp[0..2].copy_from_slice(&0x0101u16.to_be_bytes());
        mapped_resp[2..4].copy_from_slice(&12u16.to_be_bytes());
        mapped_resp[4..8].copy_from_slice(&0x2112_a442u32.to_be_bytes());
        mapped_resp[8..20].copy_from_slice(&txid);
        mapped_resp[20..22].copy_from_slice(&0x0001u16.to_be_bytes());
        mapped_resp[22..24].copy_from_slice(&8u16.to_be_bytes());
        mapped_resp[24] = 0;
        mapped_resp[25] = 0x01;
        mapped_resp[26..28].copy_from_slice(&40001u16.to_be_bytes());
        mapped_resp[28..32].copy_from_slice(&[198, 51, 100, 9]);
        assert_eq!(
            parse_stun_binding_response(&mapped_resp, &txid),
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9)),
                40001
            ))
        );
    }

    #[test]
    fn bound_srflx_candidate_marshals_and_roundtrips() {
        let srflx = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 45)), 54321);
        let line = marshal_srflx_candidate(
            srflx,
            Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))),
            43210,
        )
        .expect("marshal srflx");
        let parsed = unmarshal_candidate(&line).expect("unmarshal srflx");
        assert_eq!(parsed.candidate_type(), CandidateType::ServerReflexive);
        assert_eq!(parsed.address(), "203.0.113.45");
        assert_eq!(parsed.port(), 54321);
        assert!(eligible(&parsed, false));
    }

    #[tokio::test]
    async fn resilient_udp_survives_icmp_port_unreachable() {
        let dead = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);

        let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        std_sock.set_nonblocking(true).unwrap();
        #[cfg(windows)]
        disable_udp_connreset(&std_sock);
        let sock = ResilientUdpSocket(tokio::net::UdpSocket::from_std(std_sock).unwrap());
        let local_addr = sock.local_addr().unwrap();

        let _ = sock.send_to(b"probe-closed", dead_addr).await;

        let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        peer.send_to(b"ok-after-icmp", local_addr).await.unwrap();

        let mut buf = [0u8; 64];
        let (n, src) = tokio::time::timeout(Duration::from_secs(2), sock.recv_from(&mut buf))
            .await
            .expect("recv timed out")
            .expect("recv failed after ICMP");
        assert_eq!(&buf[..n], b"ok-after-icmp");
        assert_eq!(src, peer_addr);
    }

    #[cfg(windows)]
    #[test]
    fn windows_physical_addresses_excludes_virtual_adapters() {
        let addrs = windows_physical_addresses();
        for (name, ip, if_index) in addrs.ipv4 {
            assert!(physical(&name), "unexpected virtual adapter: {name}");
            assert!(usable(IpAddr::V4(ip)), "unexpected unusable IP: {ip}");
            assert!(if_index > 0, "expected nonzero if_index for {name}");
            let lower = name.to_ascii_lowercase();
            assert!(!lower.starts_with("meta"), "Meta adapter leaked: {name}");
            assert!(
                !lower.starts_with("tailscale"),
                "Tailscale adapter leaked: {name}"
            );
            assert!(
                !lower.starts_with("vethernet (default"),
                "Default Switch leaked: {name}"
            );
            assert_ne!(ip.octets()[0..2], [198, 18], "BENCHMARK/TUN IP leaked: {ip}");
        }
        for (name, ip, _if_index) in addrs.ipv6 {
            assert!(physical(&name), "unexpected virtual v6 adapter: {name}");
            assert!(usable(IpAddr::V6(ip)), "unexpected unusable IPv6: {ip}");
            let lower = name.to_ascii_lowercase();
            assert!(!lower.starts_with("meta"), "Meta v6 leaked: {name}");
            assert!(!lower.starts_with("tailscale"), "Tailscale v6 leaked: {name}");
        }
    }

    #[test]
    fn direct_dns_encodes_query_and_filters_fake_ip_answers() {
        let query = encode_dns_a_query("atipiu.org", 0x1234).expect("encode query");
        assert_eq!(&query[0..2], &[0x12, 0x34]);
        assert_eq!(&query[12..24], b"\x06atipiu\x03org\x00");

        // Build response with 2 A answers: first is Clash Fake-IP 198.18.1.185, second is real IP 172.245.182.117
        let mut resp = Vec::new();
        resp.extend_from_slice(&0x1234u16.to_be_bytes());
        resp.extend_from_slice(&0x8180u16.to_be_bytes()); // QR=1, RD=1, RA=1, NOERROR
        resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        resp.extend_from_slice(&2u16.to_be_bytes()); // ANCOUNT=2
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&query[12..]);
        // Answer 1: compressed pointer 0xC00C -> 198.18.1.185 (Fake-IP, must be skipped)
        resp.extend_from_slice(&[0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01, 0, 0, 0, 60, 0, 4, 198, 18, 1, 185]);
        // Answer 2: compressed pointer 0xC00C -> 172.245.182.117 (real IP)
        resp.extend_from_slice(&[0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01, 0, 0, 0, 60, 0, 4, 172, 245, 182, 117]);

        assert_eq!(
            parse_dns_a_response(&resp, 0x1234),
            Some(Ipv4Addr::new(172, 245, 182, 117))
        );
        assert_eq!(parse_dns_a_response(&resp, 0x9999), None);
    }

    #[cfg(windows)]
    #[ignore = "requires live internet access"]
    #[tokio::test]
    async fn live_windows_physical_mux_bypasses_fake_ip_and_tun() {
        let setup = setup_windows_physical_mux(Some("atipiu.org"))
            .await
            .expect("setup_windows_physical_mux");
        let v4 = setup.v4.expect("expected physical v4 mux");
        let (srflx, local, port) = v4.bound_srflx.expect("expected srflx from physical NIC");
        eprintln!("LIVE WIN MUX: iface={} local={:?}:{} srflx={}", v4.iface_name, local, port, srflx);
        assert!(usable(srflx.ip()), "unusable srflx: {srflx}");
        assert!(srflx.is_ipv4(), "expected ipv4 srflx: {srflx}");
    }
}
