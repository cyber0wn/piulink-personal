use crate::{
    net_iface::{first_physical_ipv4, resolve_ipv4_via_direct_dns, usable},
    transport::UdpSocketLike,
};
use rand::RngCore;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

pub const STUN_PRIMARY_PORT: u16 = 3478;
pub const STUN_ALT_PORT: u16 = 3479;
pub const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
pub const DEFAULT_STUN_DELAYS_MS: &[u64] = &[150, 250, 350];

const DOMESTIC_STUN_FALLBACKS: &[(&str, u16)] = &[
    ("stun.miwifi.com", 3478),
    ("stun.chat.bilibili.com", 3478),
];

const IPV6_STUN_FALLBACKS: &[(&str, u16)] = &[
    ("stun.cloudflare.com", 3478),
    ("stun.l.google.com", 19302),
    ("stun.miwifi.com", 3478),
    ("stun.chat.bilibili.com", 3478),
];

pub fn build_binding_request(txid: [u8; 12]) -> [u8; 20] {
    let mut req = [0u8; 20];
    req[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
    req[2..4].copy_from_slice(&0u16.to_be_bytes());
    req[4..8].copy_from_slice(&STUN_MAGIC_COOKIE);
    req[8..20].copy_from_slice(&txid);
    req
}

pub fn parse_binding_response(packet: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20
        || packet[0..2] != [0x01, 0x01]
        || packet[4..8] != STUN_MAGIC_COOKIE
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
        if attr_type == 0x0020 && val.len() >= 8 {
            if val[1] == 0x01 {
                let port = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
                let ip = Ipv4Addr::new(
                    val[4] ^ STUN_MAGIC_COOKIE[0],
                    val[5] ^ STUN_MAGIC_COOKIE[1],
                    val[6] ^ STUN_MAGIC_COOKIE[2],
                    val[7] ^ STUN_MAGIC_COOKIE[3],
                );
                return Some(SocketAddr::new(IpAddr::V4(ip), port));
            } else if val[1] == 0x02 && val.len() >= 20 {
                let port = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
                let mut octets = [0u8; 16];
                for i in 0..4 {
                    octets[i] = val[4 + i] ^ STUN_MAGIC_COOKIE[i];
                }
                for i in 0..12 {
                    octets[4 + i] = val[8 + i] ^ txid[i];
                }
                return Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port));
            }
        }
        if attr_type == 0x0001 && mapped_fallback.is_none() && val.len() >= 8 {
            if val[1] == 0x01 {
                let port = u16::from_be_bytes([val[2], val[3]]);
                let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
                mapped_fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
            } else if val[1] == 0x02 && val.len() >= 20 {
                let port = u16::from_be_bytes([val[2], val[3]]);
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&val[4..20]);
                mapped_fallback = Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port));
            }
        }
        pos = val_start + ((attr_len + 3) & !3);
    }
    mapped_fallback
}

pub async fn probe_binding(
    sock: &dyn UdpSocketLike,
    server: SocketAddr,
    delays_ms: &[u64],
) -> Option<SocketAddr> {
    probe_stun_batch(sock, &[server], delays_ms)
        .await
        .into_iter()
        .next()
        .flatten()
}

pub async fn probe_stun_batch(
    sock: &dyn UdpSocketLike,
    targets: &[SocketAddr],
    delays_ms: &[u64],
) -> Vec<Option<SocketAddr>> {
    if targets.is_empty() {
        return Vec::new();
    }
    let mut txids = vec![[0u8; 12]; targets.len()];
    {
        let mut rng = rand::thread_rng();
        for txid in &mut txids {
            rng.fill_bytes(txid);
        }
    }
    let mut results: Vec<Option<SocketAddr>> = vec![None; targets.len()];
    let mut buf = [0u8; 512];

    for (attempt_idx, &wait_ms) in delays_ms.iter().enumerate() {
        let mut sent_any = false;
        for (idx, &target) in targets.iter().enumerate() {
            if results[idx].is_some() {
                continue;
            }
            let req = build_binding_request(txids[idx]);
            if sock.send_to(&req, target).await.is_ok() {
                sent_any = true;
            }
        }
        if !sent_any {
            break;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        while results.iter().any(Option::is_none) {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, _src))) => {
                    for (idx, txid) in txids.iter().enumerate() {
                        if results[idx].is_none() {
                            if let Some(mapped) = parse_binding_response(&buf[..n], txid) {
                                results[idx] = Some(mapped);
                                break;
                            }
                        }
                    }
                }
                Ok(Err(_)) | Err(_) => break,
            }
        }
        if results.iter().all(Option::is_some)
            || (targets.len() >= 2 && results[0].is_some() && results[1..].iter().any(Option::is_some))
            || (attempt_idx >= 1 && results.iter().any(Option::is_some))
        {
            break;
        }
    }
    results
}

pub async fn resolve_ipv4_addr(host: &str, port: u16) -> Option<SocketAddr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return usable(IpAddr::V4(ip)).then_some(SocketAddr::new(IpAddr::V4(ip), port));
    }
    if let Ok(mut list) = tokio::net::lookup_host((host, port)).await {
        if let Some(addr) = list.find(|a| a.is_ipv4() && usable(a.ip())) {
            return Some(addr);
        }
    }
    let bind_ip = first_physical_ipv4().unwrap_or(Ipv4Addr::UNSPECIFIED);
    let sock = match tokio::net::UdpSocket::bind(SocketAddr::from((bind_ip, 0))).await {
        Ok(s) => s,
        Err(_) => tokio::net::UdpSocket::bind("0.0.0.0:0").await.ok()?,
    };
    resolve_ipv4_via_direct_dns(&sock, host, port).await
}

pub async fn resolve_ipv6_addr(host: &str, port: u16) -> Option<SocketAddr> {
    if let Ok(ip) = host.parse::<Ipv6Addr>() {
        return usable(IpAddr::V6(ip)).then_some(SocketAddr::new(IpAddr::V6(ip), port));
    }
    if let Ok(mut list) = tokio::net::lookup_host((host, port)).await {
        if let Some(addr) = list.find(|a| a.is_ipv6() && usable(a.ip())) {
            return Some(addr);
        }
    }
    None
}

pub(crate) async fn resolve_extra_stun_v4(extra_stun: &[String], primary_ip: IpAddr) -> Option<SocketAddr> {
    for entry in extra_stun.iter().take(8) {
        if let Ok(addr) = entry.parse::<SocketAddr>() {
            if addr.port() != 0 && addr.is_ipv4() && addr.ip() != primary_ip && usable(addr.ip()) {
                return Some(addr);
            }
        } else if let Some((h, p_str)) = entry.rsplit_once(':') {
            if let Some(port) = p_str.parse::<u16>().ok().filter(|port| *port != 0) {
                if let Some(addr) = resolve_ipv4_addr(h, port).await {
                    if addr.ip() != primary_ip {
                        return Some(addr);
                    }
                }
            }
        }
    }
    None
}

pub async fn resolve_secondary_stun_v4(extra_stun: &[String], primary_ip: IpAddr) -> Option<SocketAddr> {
    if let Some(candidate) = resolve_extra_stun_v4(extra_stun, primary_ip).await {
        return Some(candidate);
    }
    let mut set = tokio::task::JoinSet::new();
    for &(host, port) in DOMESTIC_STUN_FALLBACKS {
        set.spawn(async move { resolve_ipv4_addr(host, port).await });
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, set.join_next()).await {
            Ok(Some(Ok(Some(addr)))) if addr.ip() != primary_ip => {
                set.abort_all();
                return Some(addr);
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    set.abort_all();
    None
}

async fn resolve_extra_stun_v6(extra_stun: &[String]) -> Option<SocketAddr> {
    for entry in extra_stun.iter().take(8) {
        if let Ok(addr) = entry.parse::<SocketAddr>() {
            if addr.port() != 0 && addr.is_ipv6() && usable(addr.ip()) {
                return Some(addr);
            }
        } else if let Some((h, p_str)) = entry.rsplit_once(':') {
            if let Some(port) = p_str.parse::<u16>().ok().filter(|port| *port != 0) {
                if let Some(addr) = resolve_ipv6_addr(h.trim_matches(['[', ']']), port).await {
                    return Some(addr);
                }
            }
        }
    }
    None
}

pub async fn resolve_fallback_stun_v6(extra_stun: &[String]) -> Option<SocketAddr> {
    if let Some(candidate) = resolve_extra_stun_v6(extra_stun).await {
        return Some(candidate);
    }
    let mut set = tokio::task::JoinSet::new();
    for &(host, port) in IPV6_STUN_FALLBACKS {
        set.spawn(async move { resolve_ipv6_addr(host, port).await });
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, set.join_next()).await {
            Ok(Some(Ok(Some(addr)))) => {
                set.abort_all();
                return Some(addr);
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    set.abort_all();
    None
}
