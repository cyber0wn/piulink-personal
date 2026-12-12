use rand::RngCore;
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use webrtc_util::vnet::net::Net;

#[derive(Clone, Debug)]
pub struct V4IfaceAddr {
    pub name: String,
    pub ip: Ipv4Addr,
    pub if_index: u32,
}

#[derive(Clone, Debug)]
pub struct V6IfaceAddr {
    pub name: String,
    pub ip: Ipv6Addr,
    pub if_index: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PhysicalInterfaces {
    pub ipv4: Vec<V4IfaceAddr>,
    pub ipv6: Vec<V6IfaceAddr>,
}

pub(crate) fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    ip.octets()[0] >> 5 == 1
}

pub(crate) fn usable(ip: IpAddr) -> bool {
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

pub(crate) fn physical(name: &str) -> bool {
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

pub(crate) fn is_transient_udp_recv_error(err: &io::Error) -> bool {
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

#[cfg(windows)]
pub(crate) fn disable_udp_connreset(sock: &std::net::UdpSocket) {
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

#[cfg(not(windows))]
#[allow(dead_code)]
pub(crate) fn disable_udp_connreset(_sock: &std::net::UdpSocket) {}

#[cfg(windows)]
pub(crate) fn set_windows_unicast_if_v4(sock: &std::net::UdpSocket, if_index: u32) {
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
pub(crate) fn set_windows_unicast_if_v6(sock: &socket2::Socket, if_index: u32) {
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

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn set_apple_bound_if_v4(fd: i32, if_index: u32) {
    if if_index == 0 {
        return;
    }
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
pub(crate) fn set_apple_bound_if_v6(fd: i32, if_index: u32) {
    if if_index == 0 {
        return;
    }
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
pub(crate) fn apple_if_index(name: &str) -> u32 {
    let Ok(cstr) = std::ffi::CString::new(name) else {
        return 0;
    };
    unsafe { libc::if_nametoindex(cstr.as_ptr()) }
}

#[cfg(windows)]
pub(crate) struct WindowsPhysicalAddresses {
    pub ipv4: Vec<(String, Ipv4Addr, u32)>,
    pub ipv6: Vec<(String, Ipv6Addr, u32)>,
}

#[cfg(windows)]
unsafe fn decode_wide_cstr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

#[cfg(windows)]
type Adapter = windows_sys::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH;

#[cfg(windows)]
fn query_adapter_buffer(mut query: impl FnMut(*mut Adapter, &mut u32) -> u32) -> Option<Vec<u64>> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    const { assert!(std::mem::align_of::<Adapter>() <= std::mem::align_of::<u64>()); }
    let mut size = 32 * 1024u32;
    for _ in 0..4 {
        let capacity = size;
        let mut storage = vec![0u64; (capacity as usize).div_ceil(std::mem::size_of::<u64>())];
        match query(storage.as_mut_ptr().cast(), &mut size) {
            NO_ERROR => return Some(storage),
            ERROR_BUFFER_OVERFLOW if size > capacity => continue,
            _ => return None,
        }
    }
    None
}

#[cfg(windows)]
fn adapter_buffer(family: u32, flags: u32) -> Option<Vec<u64>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetAdaptersAddresses;
    query_adapter_buffer(|head, size| unsafe {
        GetAdaptersAddresses(family, flags, std::ptr::null_mut(), head, size)
    })
}

#[cfg(windows)]
pub(crate) fn windows_physical_addresses() -> WindowsPhysicalAddresses {
    use windows_sys::Win32::{
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
                GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
                IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{
            IpDadStatePreferred, AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
        },
    };

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let Some(buf) = adapter_buffer(AF_UNSPEC as u32, flags) else {
        return WindowsPhysicalAddresses { ipv4: Vec::new(), ipv6: Vec::new() };
    };

    let mut primary_v4 = Vec::new();
    let mut secondary_v4 = Vec::new();
    let mut seen_v4 = HashSet::new();

    let mut primary_v6 = Vec::new();
    let mut secondary_v6 = Vec::new();
    let mut seen_v6 = HashSet::new();

    let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();

    while !adapter.is_null() {
        let entry = unsafe { &*adapter };
        if entry.OperStatus == IfOperStatusUp
            && entry.IfType != IF_TYPE_SOFTWARE_LOOPBACK
            && entry.IfType != IF_TYPE_TUNNEL
        {
            let name = unsafe { decode_wide_cstr(entry.FriendlyName) };
            if !name.is_empty() && physical(&name) {
                let is_wsl = name.to_ascii_lowercase().starts_with("vethernet (wsl");
                let v4_if_index = unsafe { entry.Anonymous1.Anonymous.IfIndex };
                let v6_if_index = entry.Ipv6IfIndex;
                let mut unicast = entry.FirstUnicastAddress;
                while !unicast.is_null() {
                    let u = unsafe { &*unicast };
                    let sa = u.Address.lpSockaddr;
                    if !sa.is_null() && u.DadState == IpDadStatePreferred {
                        let family = unsafe { (*sa).sa_family };
                        if family == AF_INET
                            && (u.Address.iSockaddrLength as usize)
                                >= std::mem::size_of::<SOCKADDR_IN>()
                        {
                            let sin = unsafe { &*(sa.cast::<SOCKADDR_IN>()) };
                            let ip =
                                Ipv4Addr::from(unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes());
                            if usable(IpAddr::V4(ip)) && seen_v4.insert((name.clone(), ip)) {
                                if is_wsl {
                                    secondary_v4.push((name.clone(), ip, v4_if_index));
                                } else {
                                    primary_v4.push((name.clone(), ip, v4_if_index));
                                }
                            }
                        } else if family == AF_INET6
                            && (u.Address.iSockaddrLength as usize)
                                >= std::mem::size_of::<SOCKADDR_IN6>()
                        {
                            let sin6 = unsafe { &*(sa.cast::<SOCKADDR_IN6>()) };
                            let ip = Ipv6Addr::from(unsafe { sin6.sin6_addr.u.Byte });
                            if usable(IpAddr::V6(ip)) && seen_v6.insert((name.clone(), ip)) {
                                if is_wsl {
                                    secondary_v6.push((name.clone(), ip, v6_if_index));
                                } else {
                                    primary_v6.push((name.clone(), ip, v6_if_index));
                                }
                            }
                        }
                    }
                    unicast = u.Next;
                }
            }
        }
        adapter = entry.Next;
    }

    primary_v4.extend(secondary_v4);
    primary_v6.sort_by_key(|(_, ip, _)| u8::from(!is_global_ipv6(*ip)));
    secondary_v6.sort_by_key(|(_, ip, _)| u8::from(!is_global_ipv6(*ip)));
    primary_v6.extend(secondary_v6);

    WindowsPhysicalAddresses {
        ipv4: primary_v4,
        ipv6: primary_v6,
    }
}

pub(crate) fn enumerate_physical_interfaces() -> PhysicalInterfaces {
    #[cfg(windows)]
    {
        let addrs = windows_physical_addresses();
        PhysicalInterfaces {
            ipv4: addrs
                .ipv4
                .into_iter()
                .map(|(name, ip, if_index)| V4IfaceAddr { name, ip, if_index })
                .collect(),
            ipv6: addrs
                .ipv6
                .into_iter()
                .map(|(name, ip, if_index)| V6IfaceAddr { name, ip, if_index })
                .collect(),
        }
    }
    #[cfg(not(windows))]
    {
        let mut out = PhysicalInterfaces::default();
        let Net::Ifs(ifs) = Net::new(None) else {
            return out;
        };
        let mut seen_v4 = HashSet::new();
        let mut seen_v6 = HashSet::new();
        for entry in ifs {
            let name = entry.name().to_owned();
            if !physical(&name) {
                continue;
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let if_index = apple_if_index(&name);
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let if_index = 0u32;
            for net_addr in entry.addrs() {
                match net_addr.addr() {
                    IpAddr::V4(ip) if usable(IpAddr::V4(ip)) && seen_v4.insert((name.clone(), ip)) => {
                        out.ipv4.push(V4IfaceAddr {
                            name: name.clone(),
                            ip,
                            if_index,
                        });
                    }
                    IpAddr::V6(ip) if usable(IpAddr::V6(ip)) && seen_v6.insert((name.clone(), ip)) => {
                        out.ipv6.push(V6IfaceAddr {
                            name: name.clone(),
                            ip,
                            if_index,
                        });
                    }
                    _ => {}
                }
            }
        }
        out.ipv6.sort_by_key(|entry| u8::from(!is_global_ipv6(entry.ip)));
        out
    }
}

pub(crate) fn first_physical_ipv4() -> Option<Ipv4Addr> {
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

pub(crate) fn default_ipv4_gateway() -> Option<Ipv4Addr> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
                NetworkManagement::{
                IpHelper::{
                    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
                    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
                    IF_TYPE_TUNNEL, IP_ADAPTER_ADDRESSES_LH,
                },
                Ndis::IfOperStatusUp,
            },
            Networking::WinSock::{AF_INET, SOCKADDR_IN},
        };

        let flags = GAA_FLAG_INCLUDE_GATEWAYS
            | GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER;
        let buf = adapter_buffer(AF_INET as u32, flags)?;
        let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !adapter.is_null() {
            let entry = unsafe { &*adapter };
            if entry.OperStatus == IfOperStatusUp
                && entry.IfType != IF_TYPE_SOFTWARE_LOOPBACK
                && entry.IfType != IF_TYPE_TUNNEL
            {
                let name = unsafe { decode_wide_cstr(entry.FriendlyName) };
                if !name.is_empty() && physical(&name) {
                    let mut gw = entry.FirstGatewayAddress;
                    while !gw.is_null() {
                        let g = unsafe { &*gw };
                        let sa = g.Address.lpSockaddr;
                        if !sa.is_null()
                            && unsafe { (*sa).sa_family } == AF_INET
                            && (g.Address.iSockaddrLength as usize)
                                >= std::mem::size_of::<SOCKADDR_IN>()
                        {
                            let sin = unsafe { &*(sa.cast::<SOCKADDR_IN>()) };
                            let ip = Ipv4Addr::from(
                                unsafe { sin.sin_addr.S_un.S_addr }.to_ne_bytes(),
                            );
                            if !ip.is_unspecified() && !ip.is_loopback() {
                                return Some(ip);
                            }
                        }
                        gw = g.Next;
                    }
                }
            }
            adapter = entry.Next;
        }
        None
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if let Ok(table) = std::fs::read_to_string("/proc/net/route") {
            for line in table.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4 && cols[1] == "00000000" && physical(cols[0]) {
                    if let Ok(flags) = u32::from_str_radix(cols[3], 16) {
                        if (flags & 0x2) != 0 {
                            if let Ok(raw) = u32::from_str_radix(cols[2], 16) {
                                let ip = Ipv4Addr::from(raw.to_le_bytes());
                                if !ip.is_unspecified() {
                                    return Some(ip);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
    {
        None
    }
}

const DIRECT_DNS_WAVES: &[(&[Ipv4Addr], u64)] = &[
    (&[Ipv4Addr::new(223, 5, 5, 5), Ipv4Addr::new(119, 29, 29, 29)], 700),
    (&[Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)], 900),
];

pub(crate) fn encode_dns_a_query(host: &str, txid: u16) -> Option<Vec<u8>> {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    let mut pkt = Vec::with_capacity(12 + trimmed.len() + 6);
    pkt.extend_from_slice(&txid.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0);
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    Some(pkt)
}

fn skip_dns_name(pkt: &[u8], mut pos: usize) -> Option<usize> {
    let mut hops = 0usize;
    loop {
        if pos >= pkt.len() || hops > 64 {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            return Some(pos + 1);
        }
        if len & 0xc0 == 0xc0 {
            if pos + 2 > pkt.len() {
                return None;
            }
            return Some(pos + 2);
        }
        if len & 0xc0 != 0 {
            return None;
        }
        pos = pos.checked_add(1 + len as usize)?;
        hops += 1;
    }
}

pub(crate) fn parse_dns_a_response(pkt: &[u8], txid: u16) -> Option<Ipv4Addr> {
    if pkt.len() < 12 {
        return None;
    }
    if u16::from_be_bytes([pkt[0], pkt[1]]) != txid {
        return None;
    }
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    if (flags & 0x8000) == 0 || (flags & 0x000f) != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_dns_name(pkt, pos)?;
        pos = pos.checked_add(4)?;
        if pos > pkt.len() {
            return None;
        }
    }
    for _ in 0..ancount {
        pos = skip_dns_name(pkt, pos)?;
        if pos + 10 > pkt.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
        let rclass = u16::from_be_bytes([pkt[pos + 2], pkt[pos + 3]]);
        let rdlength = u16::from_be_bytes([pkt[pos + 8], pkt[pos + 9]]) as usize;
        pos += 10;
        let rdata_end = pos.checked_add(rdlength)?;
        if rdata_end > pkt.len() {
            return None;
        }
        if rtype == 1 && rclass == 1 && rdlength == 4 {
            let ip = Ipv4Addr::new(pkt[pos], pkt[pos + 1], pkt[pos + 2], pkt[pos + 3]);
            if usable(IpAddr::V4(ip)) {
                return Some(ip);
            }
        }
        pos = rdata_end;
    }
    None
}

fn matches_dns_request(packet: &[u8], query: &[u8], peer: SocketAddr, servers: &[Ipv4Addr]) -> bool {
    let SocketAddr::V4(peer) = peer else { return false };
    peer.port() == 53 && servers.contains(peer.ip()) &&
        packet.get(4..6) == Some(&[0, 1]) &&
        packet.get(12..query.len()).is_some_and(|question| question.eq_ignore_ascii_case(&query[12..]))
}

pub(crate) async fn resolve_ipv4_via_direct_dns(
    sock: &tokio::net::UdpSocket,
    host: &str,
    port: u16,
) -> Option<SocketAddr> {
    let mut txid_bytes = [0u8; 2];
    rand::thread_rng().fill_bytes(&mut txid_bytes);
    let txid = u16::from_be_bytes(txid_bytes);
    let query = encode_dns_a_query(host, txid)?;
    let mut buf = [0u8; 512];
    for &(servers, wait_ms) in DIRECT_DNS_WAVES {
        let mut sent_any = false;
        for &dns_ip in servers {
            if sock.send_to(&query, SocketAddr::from((dns_ip, 53))).await.is_ok() {
                sent_any = true;
            }
        }
        if !sent_any {
            continue;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, peer))) => {
                    if !matches_dns_request(&buf[..n], &query, peer, servers) { continue; }
                    if let Some(ip) = parse_dns_a_response(&buf[..n], txid) {
                        return Some(SocketAddr::new(IpAddr::V4(ip), port));
                    }
                }
                Ok(Err(ref err)) if is_transient_udp_recv_error(err) => continue,
                Ok(Err(_)) | Err(_) => break,
            }
        }
    }
    None
}

#[cfg(all(test, windows))]
mod adapter_tests {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};

    #[test]
    fn reads_only_a_complete_adapter_snapshot() {
        let mut attempts = 0;
        assert!(query_adapter_buffer(|_, size| {
            attempts += 1;
            *size += 1024;
            ERROR_BUFFER_OVERFLOW
        }).is_none());
        assert_eq!(attempts, 4);

        let mut attempts = 0;
        let storage = query_adapter_buffer(|head, size| {
            attempts += 1;
            assert!(head.is_aligned());
            if attempts == 1 {
                *size += 1024;
                return ERROR_BUFFER_OVERFLOW;
            }
            NO_ERROR
        });
        assert!(storage.is_some());
        assert_eq!(attempts, 2);
    }
}

#[cfg(test)]
mod dns_request_tests {
    use super::*;

    #[test]
    fn selected_server_and_question_match_the_outstanding_lookup() {
        let servers = [Ipv4Addr::LOCALHOST];
        let peer = SocketAddr::from((servers[0], 53));
        let query = encode_dns_a_query("local.example", 1).unwrap();
        let answer = encode_dns_a_query("LOCAL.example", 1).unwrap();
        assert!(matches_dns_request(&answer, &query, peer, &servers));
        assert!(!matches_dns_request(&answer, &query, SocketAddr::from((servers[0], 54)), &servers));
        assert!(!matches_dns_request(&answer, &query, peer, &[]));
        let other = encode_dns_a_query("other.example", 1).unwrap();
        assert!(!matches_dns_request(&other, &query, peer, &servers));
    }
}
