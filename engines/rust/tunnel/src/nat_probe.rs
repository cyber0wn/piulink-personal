use crate::{
    net_iface::{V4IfaceAddr, V6IfaceAddr},
    stun::{
        probe_binding, probe_stun_batch, resolve_fallback_stun_v6, resolve_ipv4_addr,
        resolve_ipv6_addr, resolve_secondary_stun_v4, DEFAULT_STUN_DELAYS_MS, STUN_ALT_PORT,
        STUN_PRIMARY_PORT,
    },
    transport::{UdpSocketFactory, UdpSocketLike},
    upnp::{try_map_port, UpnpLease},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NatKind {
    Open,
    Cone,
    SymPortPreserve,
    SymEasyInc,
    SymEasyDec,
    SymHard,
    MultiWan,
    Unknown,
}

impl NatKind {
    pub fn is_symmetric(self) -> bool {
        matches!(
            self,
            Self::SymPortPreserve | Self::SymEasyInc | Self::SymEasyDec | Self::SymHard
        )
    }

    pub fn is_easy_sym(self) -> bool {
        matches!(
            self,
            Self::SymPortPreserve | Self::SymEasyInc | Self::SymEasyDec
        )
    }

    pub fn is_hard_sym(self) -> bool {
        matches!(self, Self::SymHard)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortPoolHint {
    Iana49k,
    High32k,
    Full,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NatProfile {
    pub v4_kind: NatKind,
    pub v4_delta: i16,
    pub v4_port_hint: PortPoolHint,
    pub v6_reachable: bool,
    pub upnp_mapped: bool,
    #[serde(default)]
    pub v4_anchor: Option<SocketAddr>,
}

pub struct ProbeResult {
    pub profile: NatProfile,
    pub v4_sock: Option<Arc<dyn UdpSocketLike>>,
    pub v4_iface: Option<V4IfaceAddr>,
    pub v4_local: Option<SocketAddr>,
    pub v4_srflx: Vec<SocketAddr>,
    pub v4_upnp: Option<UpnpLease>,
    pub pending_upnp: Option<oneshot::Receiver<Option<UpnpLease>>>,
    pub v6_sock: Option<Arc<dyn UdpSocketLike>>,
    pub v6_iface: Option<V6IfaceAddr>,
    pub v6_local: Option<SocketAddr>,
    pub v6_srflx: Option<SocketAddr>,
    pub lan_v4: Vec<SocketAddr>,
    pub primary_stun_v4: Option<SocketAddr>,
}

async fn resolve_stun_v6_target(host: &str, extra_stun: &[String]) -> Option<SocketAddr> {
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return resolve_fallback_stun_v6(extra_stun).await;
    }
    if let Some(addr) = resolve_ipv6_addr(host, STUN_PRIMARY_PORT).await {
        return Some(addr);
    }
    resolve_fallback_stun_v6(extra_stun).await
}

pub async fn probe_nat_profile(
    factory: Arc<dyn UdpSocketFactory>,
    stun_host: Option<&str>,
    stun_override: Option<Vec<SocketAddr>>,
    stun_v6_override: Option<SocketAddr>,
    extra_stun: &[String],
) -> ProbeResult {
    let v4_ifaces = factory.local_v4_ifaces();
    let v6_ifaces = factory.local_v6_ifaces();

    // Resolve primary IPv4, secondary IPv4, and IPv6 STUN endpoints concurrently.
    let no_primary = IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
    let (resolved_v4_p1, stun_v6_target, resolved_v4_sec) =
        if stun_override.is_some() || stun_v6_override.is_some() {
            let v4_fut = async {
                if stun_override.is_some() {
                    None
                } else if let Some(host) = stun_host {
                    resolve_ipv4_addr(host, STUN_PRIMARY_PORT).await
                } else {
                    None
                }
            };
            let v6_fut = async {
                if let Some(ov) = stun_v6_override {
                    Some(ov)
                } else if let Some(host) = stun_host {
                    resolve_stun_v6_target(host, extra_stun).await
                } else {
                    None
                }
            };
            let sec_fut = async {
                if stun_override.is_some() || stun_host.is_none() {
                    None
                } else {
                    resolve_secondary_stun_v4(extra_stun, no_primary).await
                }
            };
            tokio::join!(v4_fut, v6_fut, sec_fut)
        } else if let Some(host) = stun_host {
            tokio::join!(
                resolve_ipv4_addr(host, STUN_PRIMARY_PORT),
                resolve_stun_v6_target(host, extra_stun),
                resolve_secondary_stun_v4(extra_stun, no_primary)
            )
        } else {
            (None, None, None)
        };

    let mut stun_targets: Vec<SocketAddr> = Vec::new();
    if let Some(ov) = stun_override {
        stun_targets = ov;
    } else if let Some(p1) = resolved_v4_p1 {
        stun_targets.push(p1);
        stun_targets.push(SocketAddr::new(p1.ip(), STUN_ALT_PORT));
        if let Some(sec) = resolved_v4_sec.filter(|sec| sec.ip() != p1.ip()) {
            stun_targets.push(sec);
        }
    }

    // Bind primary v4 socket early so UPnP discovery can race concurrently with STUN probing.
    let mut prebound_first_v4: Option<(Arc<dyn UdpSocketLike>, V4IfaceAddr, SocketAddr)> = None;
    let mut mapped_local = None;
    let mut upnp_rx: Option<oneshot::Receiver<Option<UpnpLease>>> = None;
    if let Some(first_iface) = v4_ifaces.first().cloned() {
        if let Ok(s1) = factory.bind_v4(first_iface.ip, 0, first_iface.if_index) {
            if let Ok(local) = s1.local_addr() {
                if !first_iface.ip.is_unspecified() && local.port() != 0 {
                    let (tx, rx) = oneshot::channel();
                    let f_clone = factory.clone();
                    let lip = first_iface.ip;
                    let lport = local.port();
                    tokio::spawn(async move {
                        let _ = tx.send(try_map_port(f_clone.as_ref(), lip, lport).await);
                    });
                    mapped_local = Some(local);
                    upnp_rx = Some(rx);
                }
                prebound_first_v4 = Some((s1, first_iface, local));
            }
        }
    }

    let v4_probe_fut = async {
        let mut chosen_v4: Option<(
            Arc<dyn UdpSocketLike>,
            V4IfaceAddr,
            SocketAddr,
            Vec<Option<SocketAddr>>,
            Option<SocketAddr>,
        )> = None;
        let mut bound_ifaces = Vec::new();

        for (idx, iface) in v4_ifaces.iter().enumerate() {
            let bound_pair = if idx == 0 {
                prebound_first_v4
                    .take()
                    .map(|(s, _, l)| (s, l))
            } else {
                factory
                    .bind_v4(iface.ip, 0, iface.if_index)
                    .ok()
                    .and_then(|s| s.local_addr().ok().map(|l| (s, l)))
            };
            let Some((s1, local)) = bound_pair else {
                continue;
            };
            if stun_targets.is_empty() {
                chosen_v4 = Some((s1, iface.clone(), local, Vec::new(), None));
                break;
            }
            if bound_ifaces.len() < 3 {
                bound_ifaces.push((s1, iface.clone(), local));
            }
        }

        if chosen_v4.is_none() && !bound_ifaces.is_empty() {
            let mut set = tokio::task::JoinSet::new();
            for (idx, (s1, iface, local)) in bound_ifaces.into_iter().enumerate() {
                let s2 = factory.bind_v4(iface.ip, 0, iface.if_index).ok();
                let targets = stun_targets.clone();
                let primary_target = targets[0];
                set.spawn(async move {
                    let (batch_res, s2_res) = tokio::join!(
                        probe_stun_batch(s1.as_ref(), &targets, DEFAULT_STUN_DELAYS_MS),
                        async {
                            if let Some(ref sock2) = s2 {
                                probe_binding(sock2.as_ref(), primary_target, DEFAULT_STUN_DELAYS_MS)
                                    .await
                            } else {
                                None
                            }
                        }
                    );
                    (idx, s1, iface, local, batch_res, s2_res)
                });
            }
            let mut fallback: Option<(
                usize,
                Arc<dyn UdpSocketLike>,
                V4IfaceAddr,
                SocketAddr,
                Vec<Option<SocketAddr>>,
                Option<SocketAddr>,
            )> = None;
            while let Some(res) = set.join_next().await {
                if let Ok((idx, s1, iface, local, batch_res, s2_res)) = res {
                    if batch_res.iter().any(Option::is_some) {
                        chosen_v4 = Some((s1, iface, local, batch_res, s2_res));
                        set.abort_all();
                        break;
                    }
                    if fallback.as_ref().is_none_or(|(best_idx, ..)| idx < *best_idx) {
                        fallback = Some((idx, s1, iface, local, batch_res, s2_res));
                    }
                }
            }
            if chosen_v4.is_none() {
                if let Some((_, s1, iface, local, batch_res, s2_res)) = fallback {
                    chosen_v4 = Some((s1, iface, local, batch_res, s2_res));
                }
            }
        }
        chosen_v4
    };

    // Concurrent fan-out IPv6 STUN reachability probing across candidate IPv6 addresses.
    let v6_probe_fut = async {
        let mut chosen_v6: Option<(
            Arc<dyn UdpSocketLike>,
            V6IfaceAddr,
            SocketAddr,
            Option<SocketAddr>,
        )> = None;
        if let Some(stun6) = stun_v6_target {
            let mut set = tokio::task::JoinSet::new();
            for (idx, v6_iface) in v6_ifaces.iter().enumerate() {
                if let Ok(sock) = factory.bind_v6(v6_iface.ip, 0, v6_iface.if_index) {
                    if let Ok(local) = sock.local_addr() {
                        let iface_c = v6_iface.clone();
                        set.spawn(async move {
                            let mapped = probe_binding(sock.as_ref(), stun6, &[200, 350]).await;
                            (idx, sock, iface_c, local, mapped)
                        });
                    }
                }
            }
            let mut best_index = usize::MAX;
            while let Some(res) = set.join_next().await {
                if let Ok((idx, sock, iface, local, mapped)) = res {
                    if mapped.is_some() {
                        chosen_v6 = Some((sock, iface, local, mapped));
                        set.abort_all();
                        break;
                    }
                    if idx < best_index && matches!(local.ip(), IpAddr::V6(ip) if crate::net_iface::is_global_ipv6(ip)) {
                        best_index = idx;
                        chosen_v6 = Some((sock, iface, local, None));
                    }
                }
            }
        } else {
            for v6_iface in &v6_ifaces {
                if let Ok(sock) = factory.bind_v6(v6_iface.ip, 0, v6_iface.if_index) {
                    if let Ok(local) = sock.local_addr() {
                        if matches!(local.ip(), IpAddr::V6(ip) if crate::net_iface::is_global_ipv6(ip))
                        {
                            chosen_v6 = Some((sock, v6_iface.clone(), local, None));
                            break;
                        }
                    }
                }
            }
        }
        chosen_v6
    };

    let (chosen_v4, chosen_v6) = tokio::join!(v4_probe_fut, v6_probe_fut);
    let selected_local = chosen_v4.as_ref().map(|(_, _, local, _, _)| *local);
    let lan_v4 = selected_local.filter(|addr| !addr.ip().is_unspecified()).into_iter().collect();
    if mapped_local != selected_local {
        upnp_rx = None;
    }

    // Give UPnP a short 60ms inline budget; if still pending, let punch loop trickle it asynchronously.
    let mut v4_upnp: Option<UpnpLease> = None;
    let mut pending_upnp: Option<oneshot::Receiver<Option<UpnpLease>>> = None;
    if let Some(mut rx) = upnp_rx {
        match rx.try_recv() {
            Ok(lease) => v4_upnp = lease,
            Err(oneshot::error::TryRecvError::Empty) => {
                match tokio::time::timeout(Duration::from_millis(60), &mut rx).await {
                    Ok(Ok(lease)) => v4_upnp = lease,
                    Ok(Err(_)) => {}
                    Err(_) => pending_upnp = Some(rx),
                }
            }
            Err(oneshot::error::TryRecvError::Closed) => {}
        }
    }

    let (v4_sock, v4_iface, v4_local, v4_srflx, v4_kind, v4_delta, v4_port_hint, v4_anchor) =
        if let Some((sock, iface, local, batch, s2_mapped)) = chosen_v4 {
            let observed: Vec<SocketAddr> = batch.into_iter().flatten().collect();
            let (kind, delta, hint) =
                classify_v4_nat(local, &observed, s2_mapped, v4_upnp.as_ref());
            let anchor = compute_v4_anchor(kind, &observed, s2_mapped, v4_upnp.as_ref());
            let mut unique_srflx = Vec::new();
            let mut seen = HashSet::new();
            if let Some(ref u) = v4_upnp {
                if seen.insert(u.external) {
                    unique_srflx.push(u.external);
                }
            }
            for addr in observed {
                if seen.insert(addr) {
                    unique_srflx.push(addr);
                }
            }
            (
                Some(sock),
                Some(iface),
                Some(local),
                unique_srflx,
                kind,
                delta,
                hint,
                anchor,
            )
        } else {
            (
                None,
                None,
                None,
                Vec::new(),
                NatKind::Unknown,
                0,
                PortPoolHint::Full,
                None,
            )
        };

    let (v6_sock, v6_iface, v6_local, v6_srflx) = match chosen_v6 {
        Some((s, iface, local, srflx)) => (Some(s), Some(iface), Some(local), srflx),
        None => (None, None, None, None),
    };

    let v6_reachable = v6_srflx.is_some();
    let upnp_mapped = v4_upnp.is_some();

    ProbeResult {
        profile: NatProfile {
            v4_kind,
            v4_delta: delta_or_zero(v4_kind, v4_delta),
            v4_port_hint,
            v6_reachable,
            upnp_mapped,
            v4_anchor,
        },
        v4_sock,
        v4_iface,
        v4_local,
        v4_srflx,
        v4_upnp,
        pending_upnp,
        v6_sock,
        v6_iface,
        v6_local,
        v6_srflx,
        lan_v4,
        primary_stun_v4: stun_targets.first().copied(),
    }
}

fn compute_v4_anchor(
    kind: NatKind,
    observed: &[SocketAddr],
    s2_mapped: Option<SocketAddr>,
    upnp: Option<&UpnpLease>,
) -> Option<SocketAddr> {
    if let Some(u) = upnp {
        return Some(u.external);
    }
    match kind {
        NatKind::SymPortPreserve => observed
            .iter()
            .skip(1)
            .copied()
            .chain(s2_mapped)
            .max_by_key(|a| a.port())
            .or_else(|| observed.first().copied()),
        NatKind::SymEasyInc => observed
            .iter()
            .copied()
            .chain(s2_mapped)
            .max_by_key(|a| a.port()),
        NatKind::SymEasyDec => observed
            .iter()
            .copied()
            .chain(s2_mapped)
            .min_by_key(|a| a.port()),
        _ => observed.first().copied(),
    }
}

fn delta_or_zero(kind: NatKind, delta: i16) -> i16 {
    if kind.is_easy_sym() {
        delta
    } else {
        0
    }
}

pub fn classify_v4_nat(
    local: SocketAddr,
    observed: &[SocketAddr],
    s2_mapped: Option<SocketAddr>,
    upnp: Option<&UpnpLease>,
) -> (NatKind, i16, PortPoolHint) {
    let mut all_samples = observed.to_vec();
    if let Some(s2) = s2_mapped {
        all_samples.push(s2);
    }
    let hint = infer_port_pool(&all_samples);

    if upnp.is_some() {
        return (NatKind::Open, 0, hint);
    }
    let Some(&p1) = observed.first() else {
        return (NatKind::Unknown, 0, hint);
    };
    if p1.ip() == local.ip() {
        return (NatKind::Open, 0, hint);
    }

    let unique_ips: HashSet<IpAddr> = observed.iter().map(SocketAddr::ip).collect();
    if unique_ips.len() > 1 {
        return (NatKind::MultiWan, 0, hint);
    }

    if observed.len() >= 2 && observed.iter().all(|a| a.port() == p1.port()) {
        return (NatKind::Cone, 0, hint);
    }
    if observed.len() < 2 {
        return (NatKind::Unknown, 0, hint);
    }

    let p2 = observed[1];
    let p3 = observed.get(2).copied();

    // Port-preserving symmetric NAT: first destination preserves local port, subsequent vary.
    if p1.port() == local.port() && p2.port() != p1.port() {
        let step = p3
            .map(|x| signed_port_diff(p2.port(), x.port()))
            .filter(|&d| (1..=16).contains(&d))
            .unwrap_or(1);
        return (NatKind::SymPortPreserve, step as i16, hint);
    }

    let d12 = signed_port_diff(p1.port(), p2.port());
    let d23 = p3.map(|x| signed_port_diff(p2.port(), x.port()));
    let dsock = s2_mapped.map(|x| signed_port_diff(p1.port(), x.port()));

    if (1..=16).contains(&d12) && d23.is_none_or(|d| (1..=32).contains(&d)) {
        return (NatKind::SymEasyInc, d12 as i16, hint);
    }
    if (-16..=-1).contains(&d12) && d23.is_none_or(|d| (-32..=-1).contains(&d)) {
        return (NatKind::SymEasyDec, d12 as i16, hint);
    }
    if let (Some(d2), Some(ds)) = (d23, dsock) {
        if (1..=16).contains(&d2) && (1..=16).contains(&ds) {
            return (NatKind::SymEasyInc, d2.min(ds) as i16, hint);
        }
        if (-16..=-1).contains(&d2) && (-16..=-1).contains(&ds) {
            return (NatKind::SymEasyDec, d2.max(ds) as i16, hint);
        }
    }

    (NatKind::SymHard, 0, hint)
}

fn signed_port_diff(a: u16, b: u16) -> i32 {
    b as i32 - a as i32
}

fn infer_port_pool(samples: &[SocketAddr]) -> PortPoolHint {
    if samples.is_empty() {
        return PortPoolHint::Full;
    }
    if samples.iter().all(|s| s.port() >= 49152) {
        PortPoolHint::Iana49k
    } else if samples.iter().all(|s| s.port() >= 32768) {
        PortPoolHint::High32k
    } else {
        PortPoolHint::Full
    }
}

pub async fn refresh_anchor_port(
    sock: &dyn UdpSocketLike,
    stun_server: SocketAddr,
) -> Option<SocketAddr> {
    probe_binding(sock, stun_server, &[220, 350]).await
}
