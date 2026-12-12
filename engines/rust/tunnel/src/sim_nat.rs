use crate::{
    net_iface::{V4IfaceAddr, V6IfaceAddr},
    transport::{UdpSocketFactory, UdpSocketLike},
};
use rand::{Rng, SeedableRng};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        atomic::{AtomicU16, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

pub const SIM_STUN_1_PRIMARY: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 3478);
pub const SIM_STUN_1_ALT: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 3479);
pub const SIM_STUN_2_PRIMARY: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)), 3478);
pub const SIM_STUN_V6: SocketAddr = SocketAddr::new(
    IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1)),
    3478,
);

#[derive(Clone, Debug)]
pub enum NatBehavior {
    Open,
    FullCone,
    RestrictedCone,
    PortRestrictedCone,
    SymPortPreserve {
        delta: u16,
    },
    SymEasyInc {
        delta: u16,
        base_port: u16,
        jitter_prob: f64,
    },
    SymEasyDec {
        delta: u16,
        base_port: u16,
    },
    SymHardRandom {
        pool_start: u16,
        pool_end: u16,
    },
    DoubleNat {
        inner: Box<NatBehavior>,
        outer: Box<NatBehavior>,
    },
    Ipv6StatefulFirewall,
}

#[derive(Clone, Debug)]
pub struct EndpointSpec {
    pub lan_v4: Option<Ipv4Addr>,
    pub wan_v4: Option<Ipv4Addr>,
    pub nat_v4: Option<NatBehavior>,
    pub v6: Option<Ipv6Addr>,
    pub v6_firewall: bool,
    pub upnp_enabled: bool,
}

#[derive(Clone, Debug)]
pub struct SimConfig {
    pub latency_ms: u64,
    pub jitter_ms: u64,
    pub loss_rate: f64,
    pub seed: u64,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            latency_ms: 8,
            jitter_ms: 2,
            loss_rate: 0.0,
            seed: 42,
        }
    }
}

struct Gateway {
    wan_ip: Ipv4Addr,
    behavior: NatBehavior,
    eim_in_to_ext: HashMap<SocketAddr, u16>,
    eim_ext_to_in: HashMap<u16, SocketAddr>,
    sym_in_dst_to_ext: HashMap<(SocketAddr, SocketAddr), u16>,
    sym_ext_dst_to_in: HashMap<(u16, SocketAddr), SocketAddr>,
    sym_used_ports: HashSet<u16>,
    sym_preserve_used: HashSet<SocketAddr>,
    allowed_ips: HashMap<u16, HashSet<Ipv4Addr>>,
    allowed_peers: HashMap<u16, HashSet<SocketAddr>>,
    upnp_in_to_ext: HashMap<SocketAddr, u16>,
    upnp_ext_to_in: HashMap<u16, SocketAddr>,
    next_port: u16,
    rng: rand::rngs::StdRng,
}

impl Gateway {
    fn new(wan_ip: Ipv4Addr, behavior: NatBehavior, seed: u64) -> Self {
        let next_port = match &behavior {
            NatBehavior::SymEasyInc { base_port, .. } => *base_port,
            NatBehavior::SymEasyDec { base_port, .. } => *base_port,
            NatBehavior::SymPortPreserve { .. } => 41000,
            _ => 40000,
        };
        Self {
            wan_ip,
            behavior,
            eim_in_to_ext: HashMap::new(),
            eim_ext_to_in: HashMap::new(),
            sym_in_dst_to_ext: HashMap::new(),
            sym_ext_dst_to_in: HashMap::new(),
            sym_used_ports: HashSet::new(),
            sym_preserve_used: HashSet::new(),
            allowed_ips: HashMap::new(),
            allowed_peers: HashMap::new(),
            upnp_in_to_ext: HashMap::new(),
            upnp_ext_to_in: HashMap::new(),
            next_port,
            rng: rand::rngs::StdRng::seed_from_u64(seed),
        }
    }

    fn alloc_eim_port(&mut self, internal: SocketAddr) -> u16 {
        if let Some(&p) = self.upnp_in_to_ext.get(&internal) {
            return p;
        }
        if let Some(&p) = self.eim_in_to_ext.get(&internal) {
            return p;
        }
        loop {
            let candidate = self.next_port;
            self.next_port = if self.next_port >= 65000 {
                32768
            } else {
                self.next_port + 1
            };
            if !self.eim_ext_to_in.contains_key(&candidate)
                && !self.upnp_ext_to_in.contains_key(&candidate)
            {
                self.eim_in_to_ext.insert(internal, candidate);
                self.eim_ext_to_in.insert(candidate, internal);
                return candidate;
            }
        }
    }

    fn alloc_sym_port(&mut self, internal: SocketAddr, remote: SocketAddr) -> u16 {
        if let Some(&p) = self.upnp_in_to_ext.get(&internal) {
            return p;
        }
        if let Some(&p) = self.sym_in_dst_to_ext.get(&(internal, remote)) {
            return p;
        }
        let port = match self.behavior {
            NatBehavior::SymPortPreserve { delta } => {
                if self.sym_preserve_used.insert(internal)
                    && !self.sym_used_ports.contains(&internal.port())
                {
                    internal.port()
                } else {
                    loop {
                        let p = self.next_port;
                        self.next_port = self.next_port.wrapping_add(delta.max(1));
                        if self.next_port < 1024 {
                            self.next_port = 32768;
                        }
                        if !self.sym_used_ports.contains(&p) {
                            break p;
                        }
                    }
                }
            }
            NatBehavior::SymEasyInc {
                delta, jitter_prob, ..
            } => {
                if jitter_prob > 0.0 && self.rng.gen_bool(jitter_prob.clamp(0.0, 0.9)) {
                    self.next_port = self.next_port.wrapping_add(delta.max(1));
                    if self.next_port < 1024 {
                        self.next_port = 32768;
                    }
                }
                loop {
                    let p = self.next_port;
                    self.next_port = self.next_port.wrapping_add(delta.max(1));
                    if self.next_port < 1024 {
                        self.next_port = 32768;
                    }
                    if !self.sym_used_ports.contains(&p) {
                        break p;
                    }
                }
            }
            NatBehavior::SymEasyDec { delta, .. } => loop {
                let p = self.next_port;
                self.next_port = self.next_port.wrapping_sub(delta.max(1));
                if self.next_port < 1024 {
                    self.next_port = 65000;
                }
                if !self.sym_used_ports.contains(&p) {
                    break p;
                }
            },
            NatBehavior::SymHardRandom {
                pool_start,
                pool_end,
            } => {
                let start = pool_start.max(1024);
                let end = pool_end.max(start);
                loop {
                    let p = self.rng.gen_range(start..=end);
                    if !self.sym_used_ports.contains(&p) {
                        break p;
                    }
                }
            }
            _ => self.alloc_eim_port(internal),
        };
        self.sym_used_ports.insert(port);
        self.sym_in_dst_to_ext.insert((internal, remote), port);
        self.sym_ext_dst_to_in.insert((port, remote), internal);
        port
    }

    fn translate_outbound(&mut self, internal: SocketAddr, dst: SocketAddr) -> SocketAddr {
        let SocketAddr::V4(dst_v4) = dst else {
            return internal;
        };
        let ext_port = match self.behavior {
            NatBehavior::Open => return SocketAddr::new(IpAddr::V4(self.wan_ip), internal.port()),
            NatBehavior::FullCone => self.alloc_eim_port(internal),
            NatBehavior::RestrictedCone => {
                let p = self.alloc_eim_port(internal);
                self.allowed_ips
                    .entry(p)
                    .or_default()
                    .insert(*dst_v4.ip());
                p
            }
            NatBehavior::PortRestrictedCone => {
                let p = self.alloc_eim_port(internal);
                self.allowed_peers.entry(p).or_default().insert(dst);
                p
            }
            NatBehavior::SymPortPreserve { .. }
            | NatBehavior::SymEasyInc { .. }
            | NatBehavior::SymEasyDec { .. }
            | NatBehavior::SymHardRandom { .. } => {
                let p = self.alloc_sym_port(internal, dst);
                self.allowed_peers.entry(p).or_default().insert(dst);
                p
            }
            NatBehavior::DoubleNat { .. } | NatBehavior::Ipv6StatefulFirewall => {
                unreachable!("flattened in endpoint gateways")
            }
        };
        SocketAddr::new(IpAddr::V4(self.wan_ip), ext_port)
    }

    fn translate_inbound(&self, src: SocketAddr, ext_dst: SocketAddr) -> Option<SocketAddr> {
        let SocketAddr::V4(src_v4) = src else {
            return None;
        };
        let ext_port = ext_dst.port();
        if let Some(&internal) = self.upnp_ext_to_in.get(&ext_port) {
            return Some(internal);
        }
        match self.behavior {
            NatBehavior::Open => Some(ext_dst),
            NatBehavior::FullCone => self.eim_ext_to_in.get(&ext_port).copied(),
            NatBehavior::RestrictedCone => {
                let internal = self.eim_ext_to_in.get(&ext_port).copied()?;
                self.allowed_ips
                    .get(&ext_port)
                    .is_some_and(|set| set.contains(src_v4.ip()))
                    .then_some(internal)
            }
            NatBehavior::PortRestrictedCone => {
                let internal = self.eim_ext_to_in.get(&ext_port).copied()?;
                self.allowed_peers
                    .get(&ext_port)
                    .is_some_and(|set| set.contains(&src))
                    .then_some(internal)
            }
            NatBehavior::SymPortPreserve { .. }
            | NatBehavior::SymEasyInc { .. }
            | NatBehavior::SymEasyDec { .. }
            | NatBehavior::SymHardRandom { .. } => self
                .sym_ext_dst_to_in
                .get(&(ext_port, src))
                .copied()
                .filter(|_| {
                    self.allowed_peers
                        .get(&ext_port)
                        .is_some_and(|set| set.contains(&src))
                }),
            NatBehavior::DoubleNat { .. } | NatBehavior::Ipv6StatefulFirewall => None,
        }
    }

    fn register_upnp(&mut self, internal: SocketAddr) -> SocketAddr {
        if let Some(&p) = self.upnp_in_to_ext.get(&internal) {
            return SocketAddr::new(IpAddr::V4(self.wan_ip), p);
        }
        let port = if let Some(&existing) = self.eim_in_to_ext.get(&internal) {
            existing
        } else {
            loop {
                let p = self.next_port;
                self.next_port = if self.next_port >= 65000 {
                    32768
                } else {
                    self.next_port + 1
                };
                if !self.upnp_ext_to_in.contains_key(&p) && !self.eim_ext_to_in.contains_key(&p) {
                    break p;
                }
            }
        };
        self.upnp_in_to_ext.insert(internal, port);
        self.upnp_ext_to_in.insert(port, internal);
        SocketAddr::new(IpAddr::V4(self.wan_ip), port)
    }
}

struct EndpointState {
    spec: EndpointSpec,
    gateways: Vec<Gateway>,
    v4_sockets: HashMap<SocketAddr, mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>>,
    v6_sockets: HashMap<SocketAddr, mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>>,
    v6_allowed: HashSet<(SocketAddr, SocketAddr)>,
    next_ephemeral: u16,
}

impl EndpointState {
    fn new(spec: EndpointSpec, seed: u64) -> Self {
        let mut gateways = Vec::new();
        if let (Some(wan_ip), Some(nat)) = (spec.wan_v4, spec.nat_v4.clone()) {
            match nat {
                NatBehavior::DoubleNat { inner, outer } => {
                    // Inner home router sits behind CGNAT 100.64.x.x; outer CGNAT holds public WAN IP.
                    let cgnat_ip = Ipv4Addr::new(100, 64, wan_ip.octets()[2], wan_ip.octets()[3]);
                    gateways.push(Gateway::new(cgnat_ip, *inner, seed ^ 0x1111));
                    gateways.push(Gateway::new(wan_ip, *outer, seed ^ 0x2222));
                }
                NatBehavior::Ipv6StatefulFirewall => {}
                other => {
                    gateways.push(Gateway::new(wan_ip, other, seed ^ 0x3333));
                }
            }
        }
        Self {
            spec,
            gateways,
            v4_sockets: HashMap::new(),
            v6_sockets: HashMap::new(),
            v6_allowed: HashSet::new(),
            next_ephemeral: 50000,
        }
    }

    fn alloc_local_port(&mut self, is_v6: bool, ip: IpAddr) -> u16 {
        for _ in 0..16000 {
            let p = self.next_ephemeral;
            self.next_ephemeral = if self.next_ephemeral >= 64000 {
                49152
            } else {
                self.next_ephemeral + 1
            };
            let addr = SocketAddr::new(ip, p);
            let exists = if is_v6 {
                self.v6_sockets.contains_key(&addr)
            } else {
                self.v4_sockets.contains_key(&addr)
            };
            if !exists {
                return p;
            }
        }
        59999
    }
}

struct World {
    config: SimConfig,
    endpoints: Vec<EndpointState>,
    rng: rand::rngs::StdRng,
    next_ep_id: usize,
}

pub struct SimInternet {
    world: Arc<Mutex<World>>,
}

impl SimInternet {
    pub fn new(config: SimConfig) -> Arc<Self> {
        let rng = rand::rngs::StdRng::seed_from_u64(config.seed);
        Arc::new(Self {
            world: Arc::new(Mutex::new(World {
                config,
                endpoints: Vec::new(),
                rng,
                next_ep_id: 0,
            })),
        })
    }

    pub fn add_endpoint(self: &Arc<Self>, spec: EndpointSpec) -> Arc<SimEndpoint> {
        let mut world = self.world.lock().unwrap();
        let id = world.next_ep_id;
        world.next_ep_id += 1;
        let seed = world.config.seed ^ ((id as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        world.endpoints.push(EndpointState::new(spec, seed));
        Arc::new(SimEndpoint {
            id,
            internet: self.clone(),
        })
    }

    fn deliver_packet(
        &self,
        sender_id: usize,
        local_src: SocketAddr,
        dst: SocketAddr,
        ttl_v4: u32,
        payload: Vec<u8>,
    ) {
        enum Delivery {
            Drop,
            Socket {
                tx: mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>,
                src: SocketAddr,
                data: Vec<u8>,
                delay_ms: u64,
            },
        }

        let action = {
            let mut world = self.world.lock().unwrap();
            let cfg = world.config.clone();
            if cfg.loss_rate > 0.0 && world.rng.gen_bool(cfg.loss_rate.clamp(0.0, 0.99)) {
                return;
            }
            let jitter = if cfg.jitter_ms > 0 {
                world.rng.gen_range(0..=cfg.jitter_ms)
            } else {
                0
            };
            let delay_ms = cfg.latency_ms + jitter;

            match (local_src, dst) {
                (SocketAddr::V4(_), SocketAddr::V4(dst_v4)) => {
                    let mut wan_src = local_src;
                    {
                        let sender = &mut world.endpoints[sender_id];
                        for gw in &mut sender.gateways {
                            wan_src = gw.translate_outbound(wan_src, dst);
                        }
                    }
                    // Low-TTL warmup creates outbound NAT state on sender's gateway(s), then dies in transit.
                    if ttl_v4 <= 3 {
                        return;
                    }
                    if dst == SIM_STUN_1_PRIMARY
                        || dst == SIM_STUN_1_ALT
                        || dst == SIM_STUN_2_PRIMARY
                    {
                        if let Some(resp) = build_stun_binding_response(&payload, wan_src) {
                            let mut cur_dst = wan_src;
                            let sender = &mut world.endpoints[sender_id];
                            let mut ok = true;
                            for gw in sender.gateways.iter().rev() {
                                if let Some(inner) = gw.translate_inbound(dst, cur_dst) {
                                    cur_dst = inner;
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok {
                                if let Some(tx) = sender.v4_sockets.get(&cur_dst).cloned() {
                                    Delivery::Socket {
                                        tx,
                                        src: dst,
                                        data: resp,
                                        delay_ms,
                                    }
                                } else {
                                    Delivery::Drop
                                }
                            } else {
                                Delivery::Drop
                            }
                        } else {
                            Delivery::Drop
                        }
                    } else {
                        let target_idx = world
                            .endpoints
                            .iter()
                            .position(|ep| ep.spec.wan_v4 == Some(*dst_v4.ip()));
                        if let Some(idx) = target_idx {
                            let target = &world.endpoints[idx];
                            let mut cur_dst = dst;
                            let mut accepted = true;
                            if target.spec.wan_v4 == Some(*dst_v4.ip()) {
                                for gw in target.gateways.iter().rev() {
                                    if let Some(inner) = gw.translate_inbound(wan_src, cur_dst) {
                                        cur_dst = inner;
                                    } else {
                                        accepted = false;
                                        break;
                                    }
                                }
                            }
                            if accepted {
                                if let Some(tx) = target.v4_sockets.get(&cur_dst).cloned() {
                                    Delivery::Socket {
                                        tx,
                                        src: wan_src,
                                        data: payload,
                                        delay_ms,
                                    }
                                } else {
                                    Delivery::Drop
                                }
                            } else {
                                Delivery::Drop
                            }
                        } else {
                            Delivery::Drop
                        }
                    }
                }
                (SocketAddr::V6(_), SocketAddr::V6(dst_v6)) => {
                    {
                        let sender = &mut world.endpoints[sender_id];
                        if sender.spec.v6_firewall {
                            sender.v6_allowed.insert((local_src, dst));
                        }
                    }
                    if dst == SIM_STUN_V6 {
                        if let Some(resp) = build_stun_binding_response(&payload, local_src) {
                            let sender = &world.endpoints[sender_id];
                            let allowed = !sender.spec.v6_firewall
                                || sender.v6_allowed.contains(&(local_src, dst));
                            if allowed {
                                if let Some(tx) = sender.v6_sockets.get(&local_src).cloned() {
                                    Delivery::Socket {
                                        tx,
                                        src: dst,
                                        data: resp,
                                        delay_ms,
                                    }
                                } else {
                                    Delivery::Drop
                                }
                            } else {
                                Delivery::Drop
                            }
                        } else {
                            Delivery::Drop
                        }
                    } else {
                        let target_idx = world
                            .endpoints
                            .iter()
                            .position(|ep| ep.spec.v6 == Some(*dst_v6.ip()));
                        if let Some(idx) = target_idx {
                            let target = &world.endpoints[idx];
                            let allowed = !target.spec.v6_firewall
                                || target.v6_allowed.contains(&(dst, local_src));
                            if allowed {
                                if let Some(tx) = target.v6_sockets.get(&dst).cloned() {
                                    Delivery::Socket {
                                        tx,
                                        src: local_src,
                                        data: payload,
                                        delay_ms,
                                    }
                                } else {
                                    Delivery::Drop
                                }
                            } else {
                                Delivery::Drop
                            }
                        } else {
                            Delivery::Drop
                        }
                    }
                }
                _ => Delivery::Drop,
            }
        };

        if let Delivery::Socket {
            tx,
            src,
            data,
            delay_ms,
        } = action
        {
            if delay_ms == 0 {
                let _ = tx.send((data, src));
            } else {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    let _ = tx.send((data, src));
                });
            }
        }
    }
}

pub struct SimEndpoint {
    id: usize,
    internet: Arc<SimInternet>,
}

struct SimSocket {
    endpoint_id: usize,
    internet: Arc<SimInternet>,
    local: SocketAddr,
    ttl_v4: AtomicU32,
    rx: AsyncMutex<mpsc::UnboundedReceiver<(Vec<u8>, SocketAddr)>>,
}

impl Drop for SimSocket {
    fn drop(&mut self) {
        if let Ok(mut world) = self.internet.world.lock() {
            if let Some(ep) = world.endpoints.get_mut(self.endpoint_id) {
                if self.local.is_ipv6() {
                    ep.v6_sockets.remove(&self.local);
                } else {
                    ep.v4_sockets.remove(&self.local);
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl UdpSocketLike for SimSocket {
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> io::Result<usize> {
        let ttl = self.ttl_v4.load(Ordering::Relaxed);
        self.internet
            .deliver_packet(self.endpoint_id, self.local, target, ttl, buf.to_vec());
        Ok(buf.len())
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let mut rx = self.rx.lock().await;
        let (pkt, src) = rx
            .recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "sim socket closed"))?;
        let n = pkt.len().min(buf.len());
        buf[..n].copy_from_slice(&pkt[..n]);
        Ok((n, src))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    fn set_ttl_v4(&self, ttl: u32) -> io::Result<()> {
        self.ttl_v4.store(ttl, Ordering::Relaxed);
        Ok(())
    }
}

impl UdpSocketFactory for SimEndpoint {
    fn bind_v4(
        &self,
        ip: Ipv4Addr,
        port: u16,
        _if_index: u32,
    ) -> io::Result<Arc<dyn UdpSocketLike>> {
        let mut world = self.internet.world.lock().unwrap();
        let ep = &mut world.endpoints[self.id];
        let bind_ip = if ip.is_unspecified() {
            ep.spec.lan_v4.ok_or_else(|| {
                io::Error::new(io::ErrorKind::AddrNotAvailable, "no IPv4 on sim endpoint")
            })?
        } else {
            ip
        };
        let actual_port = if port == 0 {
            ep.alloc_local_port(false, IpAddr::V4(bind_ip))
        } else {
            port
        };
        let local = SocketAddr::new(IpAddr::V4(bind_ip), actual_port);
        if ep.v4_sockets.contains_key(&local) {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, "port in use"));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        ep.v4_sockets.insert(local, tx);
        Ok(Arc::new(SimSocket {
            endpoint_id: self.id,
            internet: self.internet.clone(),
            local,
            ttl_v4: AtomicU32::new(64),
            rx: AsyncMutex::new(rx),
        }))
    }

    fn bind_v6(
        &self,
        ip: Ipv6Addr,
        port: u16,
        _if_index: u32,
    ) -> io::Result<Arc<dyn UdpSocketLike>> {
        let mut world = self.internet.world.lock().unwrap();
        let ep = &mut world.endpoints[self.id];
        let bind_ip = if ip.is_unspecified() {
            ep.spec.v6.ok_or_else(|| {
                io::Error::new(io::ErrorKind::AddrNotAvailable, "no IPv6 on sim endpoint")
            })?
        } else {
            ip
        };
        let actual_port = if port == 0 {
            ep.alloc_local_port(true, IpAddr::V6(bind_ip))
        } else {
            port
        };
        let local = SocketAddr::new(IpAddr::V6(bind_ip), actual_port);
        if ep.v6_sockets.contains_key(&local) {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, "port in use"));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        ep.v6_sockets.insert(local, tx);
        Ok(Arc::new(SimSocket {
            endpoint_id: self.id,
            internet: self.internet.clone(),
            local,
            ttl_v4: AtomicU32::new(64),
            rx: AsyncMutex::new(rx),
        }))
    }

    fn bind_ephemeral_v4_many(
        &self,
        ip: Ipv4Addr,
        count: usize,
        if_index: u32,
    ) -> Vec<Arc<dyn UdpSocketLike>> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            match self.bind_v4(ip, 0, if_index) {
                Ok(s) => out.push(s),
                Err(_) => break,
            }
        }
        out
    }

    fn local_v4_ifaces(&self) -> Vec<V4IfaceAddr> {
        let world = self.internet.world.lock().unwrap();
        let ep = &world.endpoints[self.id];
        match ep.spec.lan_v4 {
            Some(ip) => vec![V4IfaceAddr {
                name: "sim-eth0".into(),
                ip,
                if_index: 1,
            }],
            None => Vec::new(),
        }
    }

    fn local_v6_ifaces(&self) -> Vec<V6IfaceAddr> {
        let world = self.internet.world.lock().unwrap();
        let ep = &world.endpoints[self.id];
        match ep.spec.v6 {
            Some(ip) => vec![V6IfaceAddr {
                name: "sim-eth0".into(),
                ip,
                if_index: 1,
            }],
            None => Vec::new(),
        }
    }

    fn default_gateway_v4(&self) -> Option<Ipv4Addr> {
        None
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn try_sim_upnp_map(&self, local_ip: Ipv4Addr, local_port: u16) -> Option<SocketAddr> {
        let mut world = self.internet.world.lock().unwrap();
        let ep = &mut world.endpoints[self.id];
        if !ep.spec.upnp_enabled || ep.gateways.len() != 1 {
            return None;
        }
        let internal = SocketAddr::new(IpAddr::V4(local_ip), local_port);
        Some(ep.gateways[0].register_upnp(internal))
    }
}

fn build_stun_binding_response(req: &[u8], peer: SocketAddr) -> Option<Vec<u8>> {
    let cookie = [0x21u8, 0x12, 0xa4, 0x42];
    if req.len() < 20
        || req[0..2] != [0x00, 0x01]
        || req[4..8] != cookie
        || u16::from_be_bytes([req[2], req[3]]) as usize != req.len() - 20
    {
        return None;
    }
    let txid = &req[8..20];
    match peer {
        SocketAddr::V4(v4) => {
            let mut out = vec![0u8; 32];
            out[0..2].copy_from_slice(&0x0101u16.to_be_bytes());
            out[2..4].copy_from_slice(&12u16.to_be_bytes());
            out[4..8].copy_from_slice(&cookie);
            out[8..20].copy_from_slice(txid);
            out[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
            out[22..24].copy_from_slice(&8u16.to_be_bytes());
            out[25] = 0x01;
            out[26..28].copy_from_slice(&(v4.port() ^ 0x2112).to_be_bytes());
            let octets = v4.ip().octets();
            for i in 0..4 {
                out[28 + i] = octets[i] ^ cookie[i];
            }
            Some(out)
        }
        SocketAddr::V6(v6) => {
            let mut out = vec![0u8; 44];
            out[0..2].copy_from_slice(&0x0101u16.to_be_bytes());
            out[2..4].copy_from_slice(&24u16.to_be_bytes());
            out[4..8].copy_from_slice(&cookie);
            out[8..20].copy_from_slice(txid);
            out[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
            out[22..24].copy_from_slice(&20u16.to_be_bytes());
            out[25] = 0x02;
            out[26..28].copy_from_slice(&(v6.port() ^ 0x2112).to_be_bytes());
            let octets = v6.ip().octets();
            for i in 0..4 {
                out[28 + i] = octets[i] ^ cookie[i];
            }
            for i in 0..12 {
                out[32 + i] = octets[4 + i] ^ txid[i];
            }
            Some(out)
        }
    }
}

pub fn sim_stun_endpoints() -> Vec<SocketAddr> {
    vec![SIM_STUN_1_PRIMARY, SIM_STUN_1_ALT, SIM_STUN_2_PRIMARY]
}

static NEXT_SIM_WAN_HOST: AtomicU16 = AtomicU16::new(10);

pub fn next_sim_wan_ip() -> Ipv4Addr {
    let n = NEXT_SIM_WAN_HOST.fetch_add(1, Ordering::Relaxed);
    Ipv4Addr::new(203, 0, 113, (n % 240 + 10) as u8)
}
