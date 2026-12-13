use super::{check_cancelled, configured_default_port, Endpoint, SaveError};
use crate::commands::Device;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, Ipv4Addr, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use ureq::Agent;
use uuid::Uuid;
use zeroize::Zeroizing;

const SERVER_INFO_LIMIT: u64 = 32_768;

#[derive(Clone, Copy)]
struct Interface {
    address: Ipv4Addr,
    prefix: u8,
    active: bool,
}

pub(super) fn discover(cancelled: &AtomicBool) -> Result<Vec<Device>, String> {
    let interfaces =
        ipv4_interfaces().map_err(|error| format!("无法读取本机网络接口（{error}）。"))?;
    let addresses = candidates(&interfaces);
    let scan_port = configured_default_port();
    let agent = direct_http(Duration::from_millis(450));
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..addresses.len().min(48) {
            let (next, addresses, agent, tx) = (&next, &addresses, &agent, tx.clone());
            scope.spawn(move || {
                while !cancelled.load(Ordering::Acquire) {
                    let Some(address) = addresses.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let ip = address.to_string();
                    let endpoint = Endpoint {
                        host: ip.clone(),
                        port: scan_port,
                    };
                    let info = server_info(agent, &endpoint, parse_discovery_info);
                    if let Some(info) = info {
                        let name = info.name.unwrap_or_else(|| ip.clone());
                        let saved_address = endpoint.moonlight_target();
                        if tx
                            .send((
                                info.unique_id,
                                Device {
                                    name,
                                    address: saved_address,
                                    ..Device::default()
                                },
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
    });
    check_cancelled(cancelled)?;
    drop(tx);
    let mut entries: Vec<_> = rx.into_iter().collect();
    entries.sort_by_cached_key(|(_, device)| (device.name.to_lowercase(), device.address.clone()));
    let mut seen_hosts = std::collections::HashSet::new();
    let mut devices = Vec::with_capacity(entries.len());
    for (unique_id, device) in entries {
        if let Some(id) = unique_id.map(|id| id.to_ascii_lowercase()) {
            if !seen_hosts.insert(id) {
                continue;
            }
        }
        devices.push(device);
    }
    Ok(devices)
}

fn candidates(interfaces: &[Interface]) -> Vec<Ipv4Addr> {
    let local: BTreeSet<_> = interfaces
        .iter()
        .map(|interface| u32::from(interface.address))
        .collect();
    let mut addresses = BTreeSet::new();
    for interface in interfaces {
        if !interface.active
            || !interface.address.is_private()
            || !(24..=30).contains(&interface.prefix)
        {
            continue;
        }
        let mask = subnet_mask(interface.prefix);
        let network = u32::from(interface.address) & mask;
        let broadcast = network | !mask;
        addresses.extend((network + 1..broadcast).filter(|candidate| !local.contains(candidate)));
    }
    addresses.into_iter().map(Ipv4Addr::from).collect()
}

fn subnet_mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
}

pub(super) fn on_link_ipv4(endpoint: &Endpoint) -> bool {
    let Ok(target) = endpoint.host.parse::<Ipv4Addr>() else {
        return false;
    };
    if target.is_loopback() || target.is_unspecified() {
        return false;
    }
    ipv4_interfaces().is_ok_and(|interfaces| {
        interfaces.iter().any(|interface| {
            interface.active
                && (1..=32).contains(&interface.prefix)
                && interface.address != target
                && (u32::from(target) ^ u32::from(interface.address))
                    & subnet_mask(interface.prefix)
                    == 0
        })
    })
}

pub(crate) fn is_local_approval_route(source: IpAddr, target: IpAddr) -> bool {
    let (IpAddr::V4(source), IpAddr::V4(target)) = (source.to_canonical(), target.to_canonical())
    else {
        return false;
    };
    if source.octets()[..2] != [192, 168] || target.octets()[..2] != [192, 168] {
        return false;
    }
    ipv4_interfaces().is_ok_and(|interfaces| {
        interfaces.iter().any(|interface| {
            if !interface.active || interface.address != source || interface.prefix == 0 {
                return false;
            }
            let mask = subnet_mask(interface.prefix);
            u32::from(source) & mask == u32::from(target) & mask
        })
    })
}

fn direct_http(timeout: Duration) -> Agent {
    Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .proxy(None)
        .build()
        .into()
}

fn server_info<T>(
    agent: &Agent,
    endpoint: &Endpoint,
    parse: fn(&roxmltree::Document<'_>) -> Option<T>,
) -> Option<T> {
    let host = if endpoint.host.contains(':') {
        format!("[{}]", endpoint.host)
    } else {
        endpoint.host.clone()
    };
    let response = agent
        .get(format!("http://{host}:{}/serverinfo", endpoint.port))
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let xml = response
        .into_body()
        .into_with_config()
        .limit(SERVER_INFO_LIMIT)
        .read_to_string()
        .ok()?;
    parse(&roxmltree::Document::parse(&xml).ok()?)
}

struct DiscoveryInfo {
    name: Option<String>,
    unique_id: Option<String>,
}

#[cfg(test)]
fn parse_discovery(xml: &roxmltree::Document<'_>) -> Option<Option<String>> {
    parse_discovery_info(xml).map(|info| info.name)
}

fn parse_discovery_info(xml: &roxmltree::Document<'_>) -> Option<DiscoveryInfo> {
    let value = |tag| {
        xml.descendants()
            .find(|node| node.has_tag_name(tag))
            .and_then(|node| node.text())
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    value("appversion")?;
    Some(DiscoveryInfo {
        name: value("hostname").map(str::to_owned),
        unique_id: value("uniqueid").map(str::to_owned),
    })
}

pub(super) fn read_host_id(endpoint: &Endpoint, cancelled: &AtomicBool) -> Option<Uuid> {
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    server_info(
        &direct_http(Duration::from_millis(800)),
        endpoint,
        parse_host_id,
    )
}

fn parse_host_id(xml: &roxmltree::Document<'_>) -> Option<Uuid> {
    let root = xml.root_element();
    if root.attribute("status_code")? != "200" {
        return None;
    }
    root.children()
        .find(|node| node.has_tag_name("uniqueid"))?
        .text()?
        .trim()
        .parse()
        .ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct HintEndpoint {
    address: IpAddr,
    port: Option<u16>,
}

fn parse_hint(hint: &str) -> Option<HintEndpoint> {
    let (address, port) = if let Some(rest) = hint.strip_prefix('[') {
        let (addr, port_str) = rest.split_once("]:")?;
        let ip = IpAddr::V6(addr.parse().ok()?);
        let port: u16 = port_str.parse().ok()?;
        if !(1024..=65514).contains(&port) {
            return None;
        }
        (ip, Some(port))
    } else if let Some((addr, port_str)) = hint.split_once(':') {
        if port_str.contains(':') {
            // Bare IPv6 address without port.
            (hint.parse::<IpAddr>().ok()?, None)
        } else {
            let ip = IpAddr::V4(addr.parse().ok()?);
            let port: u16 = port_str.parse().ok()?;
            if !(1024..=65514).contains(&port) {
                return None;
            }
            (ip, Some(port))
        }
    } else {
        (hint.parse::<IpAddr>().ok()?, None)
    };
    is_local_hint(address).then_some(HintEndpoint { address, port })
}

pub(crate) struct Invite<'a> {
    scheme: &'a str,
    authority: &'a str,
    pub(crate) room: &'a str,
    pub(crate) host_id: Uuid,
    pub(crate) host_key: Option<&'a str>,
    pub(crate) access_secret: Option<&'a str>,
    hints: Vec<HintEndpoint>,
}

pub(crate) enum DirectInviteError {
    Unavailable,
    Invalid(String),
}

impl<'a> Invite<'a> {
    pub(crate) fn parse(input: &'a str) -> Result<Self, String> {
        let invalid = || "请输入从 PiuLink Host 复制的完整邀请链接。".to_owned();
        let (service, fragment) = input
            .trim()
            .split_once("/piulink/join#")
            .ok_or_else(invalid)?;
        let (scheme, authority) = service.split_once("://").ok_or_else(invalid)?;
        if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            || !authority.is_ascii()
            || authority.bytes().any(|byte| byte.is_ascii_whitespace())
            || authority.contains(['/', '?', '#', '\\', '@', '%'])
        {
            return Err(invalid());
        }
        let address = Endpoint::parse(authority).map_err(|_| invalid())?;
        // Explicit brackets prevent the directory URL from reinterpreting an IPv6 host as a port.
        if address.host.contains(':') && !authority.starts_with('[') {
            return Err(invalid());
        }
        let parts: Vec<_> = fragment.splitn(5, '.').collect();
        let is_lower_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        let is_upper_hex = |byte: u8| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte);
        let (room, id, host_key, access_secret, hints) = match parts.as_slice() {
            [room, id] => (*room, *id, None, None, ""),
            [room, id, key, secret, hints]
                if key.len() == 64
                    && key.bytes().all(is_upper_hex)
                    && secret.len() == 64
                    && secret.bytes().all(is_upper_hex) =>
            {
                (*room, *id, Some(*key), Some(*secret), *hints)
            }
            _ => return Err(invalid()),
        };
        if room.len() != 64
            || !room.bytes().all(is_lower_hex)
            || id.len() != 36
            || hints.len() > 192
        {
            return Err(invalid());
        }
        let host_id: Uuid = id.parse().map_err(|_| invalid())?;
        let hints: Vec<HintEndpoint> = if hints.is_empty() {
            Vec::new()
        } else {
            hints
                .split('~')
                .map(|hint| parse_hint(hint).ok_or_else(invalid))
                .collect::<Result<_, _>>()?
        };
        if hints.len() > 4 {
            return Err(invalid());
        }
        Ok(Self {
            scheme,
            authority,
            room,
            host_id,
            host_key,
            access_secret,
            hints,
        })
    }

    pub(super) fn resolve(&self, cancelled: &AtomicBool) -> Result<Endpoint, SaveError> {
        self.resolve_direct("", cancelled)
            .map_err(|error| match error {
                DirectInviteError::Unavailable => SaveError::InviteRouteUnavailable,
                DirectInviteError::Invalid(message) => SaveError::Other(message),
            })
    }

    pub(crate) fn service_base(&self) -> String {
        format!(
            "{}://{}/piulink/",
            self.scheme.to_ascii_lowercase(),
            self.authority.to_ascii_lowercase()
        )
    }

    pub(crate) fn verify_route(&self, endpoint: &Endpoint) -> bool {
        server_info(
            &direct_http(Duration::from_secs(3)),
            endpoint,
            parse_host_id,
        ) == Some(self.host_id)
    }

    pub(crate) fn resolve_direct(
        &self,
        cached: &str,
        cancelled: &AtomicBool,
    ) -> Result<Endpoint, DirectInviteError> {
        use DirectInviteError::{Invalid, Unavailable};
        let direct = direct_http(Duration::from_secs(3));
        check_cancelled(cancelled).map_err(Invalid)?;
        let hint_port = self.hints.iter().find_map(|hint| hint.port);
        if let Some(cached) = cached
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .ok()
            .filter(|ip| is_candidate(*ip))
        {
            if let Some(endpoint) = self
                .probe(
                    &direct,
                    [HintEndpoint {
                        address: cached,
                        port: hint_port,
                    }],
                    cancelled,
                )
                .map_err(Invalid)?
            {
                return Ok(endpoint);
            }
        }
        if let Some(endpoint) = self
            .probe(&direct, self.hints.iter().copied(), cancelled)
            .map_err(Invalid)?
        {
            return Ok(endpoint);
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Presence {
            host_id: String,
            addresses: Vec<String>,
        }

        let directory: Agent = Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(6)))
            .build()
            .into();
        let service = format!("{}v1/resolve", self.service_base());
        let authorization = Zeroizing::new(format!("Bearer {}", self.room));
        let mut header = ureq::http::HeaderValue::from_str(&authorization)
            .map_err(|_| Invalid("邀请凭据无效。".into()))?;
        header.set_sensitive(true);
        let response = directory
            .post(service)
            .header("Authorization", header)
            .send_empty();
        check_cancelled(cancelled).map_err(Invalid)?;
        let response = match response {
            Err(ureq::Error::StatusCode(404)) => {
                return Err(Invalid(
                    "邀请已关闭或主机离线。请在被控端检查邀请状态。".into(),
                ))
            }
            Err(ureq::Error::StatusCode(408 | 502 | 503 | 504)) => return Err(Unavailable),
            Err(error) if !matches!(error, ureq::Error::StatusCode(_)) => return Err(Unavailable),
            Ok(response) if response.status().is_success() => response,
            _ => return Err(Invalid("暂时无法访问邀请服务。请检查网络连接。".into())),
        };
        let presence: Presence = response
            .into_body()
            .into_with_config()
            .limit(4096)
            .read_json()
            .map_err(|_| Invalid("邀请服务返回了无效的主机信息。".into()))?;
        if presence.host_id.parse::<Uuid>().ok() != Some(self.host_id)
            || !(1..=13).contains(&presence.addresses.len())
        {
            return Err(Invalid("邀请与服务返回的主机信息不符。".into()));
        }
        let addresses = presence.addresses.iter().filter_map(|address| {
            address
                .parse::<IpAddr>()
                .ok()
                .map(|ip| HintEndpoint {
                    address: ip,
                    port: hint_port,
                })
        });
        self.probe(&direct, addresses, cancelled)
            .map_err(Invalid)?
            .ok_or(Unavailable)
    }

    fn probe(
        &self,
        agent: &Agent,
        addresses: impl IntoIterator<Item = HintEndpoint>,
        cancelled: &AtomicBool,
    ) -> Result<Option<Endpoint>, String> {
        let addresses: BTreeSet<_> = addresses
            .into_iter()
            .map(|hint| HintEndpoint {
                address: hint.address.to_canonical(),
                port: hint.port,
            })
            .filter(|hint| is_candidate(hint.address))
            .collect();
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            for hint in addresses {
                let tx = tx.clone();
                scope.spawn(move || {
                    if !cancelled.load(Ordering::Acquire) {
                        let endpoint = Endpoint {
                            host: hint.address.to_string(),
                            port: hint.port.unwrap_or_else(configured_default_port),
                        };
                        if server_info(agent, &endpoint, parse_host_id) == Some(self.host_id) {
                            let _ = tx.send(endpoint);
                        }
                    }
                });
            }
        });
        check_cancelled(cancelled)?;
        Ok(rx.try_recv().ok())
    }
}

fn is_candidate(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, _, _, _] = address.octets();
            !address.is_loopback() && !address.is_link_local() && (1..224).contains(&first)
        }
        IpAddr::V6(address) => address.octets()[0] >> 5 == 1 || address.is_unique_local(),
    }
}

fn is_local_hint(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, _, _] = address.octets();
            address.is_private() || first == 100 && (64..=127).contains(&second)
        }
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

fn wake_ports(port: u16) -> BTreeSet<u16> {
    [7, 9, 47_009]
        .into_iter()
        .chain(
            [9, 10, 11, 13, 21]
                .into_iter()
                .filter_map(|offset| port.checked_add(offset)),
        )
        .collect()
}

fn subnet_broadcast(address: Ipv4Addr, prefix: u8) -> Option<Ipv4Addr> {
    if !(1..=30).contains(&prefix) {
        return None;
    }
    let mask = subnet_mask(prefix);
    Some(Ipv4Addr::from((u32::from(address) & mask) | !mask))
}

pub(super) fn wake(endpoint: &Endpoint, mac: &str, cancelled: &AtomicBool) -> Result<(), String> {
    let packet = magic_packet(mac).ok_or("此设备保存的 MAC 地址无效。")?;
    let ports = wake_ports(endpoint.port);
    let mut sent = false;

    // Bind per active LAN interface so VPN/TUN or virtual adapters (Clash, WSL, Hyper-V)
    // do not swallow subnet or limited broadcasts before they reach the physical NIC.
    if let Ok(interfaces) = ipv4_interfaces() {
        for iface in interfaces.into_iter().filter(|i| i.active) {
            check_cancelled(cancelled)?;
            let Ok(sock) = UdpSocket::bind((iface.address, 0)) else {
                continue;
            };
            if sock.set_broadcast(true).is_err() {
                continue;
            }
            let _ = sock.set_write_timeout(Some(Duration::from_millis(200)));
            let mut targets = BTreeSet::from([Ipv4Addr::BROADCAST]);
            if let Some(bcast) = subnet_broadcast(iface.address, iface.prefix) {
                targets.insert(bcast);
            }
            for target in targets {
                for &port in &ports {
                    check_cancelled(cancelled)?;
                    sent |= sock.send_to(&packet, (target, port)).is_ok();
                }
            }
        }
    }

    if let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        if socket.set_broadcast(true).is_ok() {
            let _ = socket.set_write_timeout(Some(Duration::from_millis(200)));
            let mut destinations = BTreeSet::new();
            if !sent {
                destinations.insert(Ipv4Addr::BROADCAST);
            }
            destinations.extend(
                host_ipv4(endpoint)
                    .filter(|ip| !ip.is_loopback() && !ip.is_unspecified()),
            );
            for address in destinations {
                for &port in &ports {
                    check_cancelled(cancelled)?;
                    sent |= socket.send_to(&packet, (address, port)).is_ok();
                }
            }
        }
    } else if !sent {
        return Err(wake_error(io::Error::other("socket unavailable")));
    }

    if sent {
        Ok(())
    } else {
        Err("无法发送网络唤醒数据包。".into())
    }
}

fn wake_error(error: io::Error) -> String {
    format!("无法打开网络唤醒套接字（{error}）。")
}

pub(crate) fn magic_packet(mac: &str) -> Option<[u8; 102]> {
    let compact: String = mac.chars().filter(|ch| ch.is_ascii_hexdigit()).collect();
    if compact.len() != 12
        || mac
            .chars()
            .any(|ch| !ch.is_ascii_hexdigit() && !matches!(ch, ':' | '-' | '.' | ' '))
    {
        return None;
    }
    let mut bytes = [0; 6];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&compact[index * 2..index * 2 + 2], 16).ok()?;
    }
    if bytes == [0; 6] || bytes[0] & 1 != 0 {
        return None;
    }
    let mut packet = [0xff; 102];
    for repeat in packet[6..].chunks_exact_mut(6) {
        repeat.copy_from_slice(&bytes);
    }
    Some(packet)
}

fn host_ipv4(endpoint: &Endpoint) -> impl Iterator<Item = Ipv4Addr> {
    (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .into_iter()
        .flatten()
        .filter_map(|address| match address.ip() {
            IpAddr::V4(ip) => Some(ip),
            _ => None,
        })
}

pub(super) fn read_mac(endpoint: &Endpoint, cancelled: &AtomicBool) -> Option<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::SendARP;

    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let interfaces = ipv4_interfaces().ok()?;
    for destination in host_ipv4(endpoint) {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let dst = u32::from(destination);
        let on_link = interfaces.iter().find(|iface| {
            iface.active
                && (1..=32).contains(&iface.prefix)
                && (dst ^ u32::from(iface.address)) & subnet_mask(iface.prefix) == 0
                && iface.address != destination
        });
        if let Some(source) = on_link {
            // SendARP consumes IPv4 bytes in network order and writes at most two ULONGs.
            let mut mac = [0_u32; 2];
            let mut bytes = std::mem::size_of_val(&mac) as u32;
            let status = unsafe {
                SendARP(
                    u32::from_ne_bytes(destination.octets()),
                    u32::from_ne_bytes(source.address.octets()),
                    mac.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status == 0 && bytes == 6 {
                let [first, second] = mac.map(u32::to_ne_bytes);
                let bytes = [first[0], first[1], first[2], first[3], second[0], second[1]];
                if bytes != [0; 6] && bytes[0] & 1 == 0 {
                    return Some(bytes.map(|byte| format!("{byte:02X}")).join(":"));
                }
            }
        }
    }
    None
}

fn ipv4_interfaces() -> io::Result<Vec<Interface>> {
    use std::{mem::size_of, ptr::null};
    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA},
        NetworkManagement::{
            IpHelper::{
                GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
                GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
                IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };

    // The returned linked structures live inside this suitably aligned allocation.
    let mut size = 15 * 1024;
    for _ in 0..3 {
        let unit = size_of::<IP_ADAPTER_ADDRESSES_LH>();
        let mut buffer = vec![IP_ADAPTER_ADDRESSES_LH::default(); (size as usize).div_ceil(unit)];
        let flags = GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_DNS_SERVER
            | GAA_FLAG_SKIP_FRIENDLY_NAME
            | GAA_FLAG_SKIP_MULTICAST;
        let mut adapter = buffer.as_mut_ptr();
        let status =
            unsafe { GetAdaptersAddresses(u32::from(AF_INET), flags, null(), adapter, &mut size) };
        match status {
            ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Ok(Vec::new()),
            0 => (),
            status => return Err(io::Error::from_raw_os_error(status as i32)),
        }
        let mut interfaces = Vec::new();
        unsafe {
            while let Some(current) = adapter.as_ref() {
                let active = current.OperStatus == IfOperStatusUp
                    && current.IfType != IF_TYPE_SOFTWARE_LOOPBACK;
                let mut unicast = current.FirstUnicastAddress;
                while let Some(current) = unicast.as_ref() {
                    let socket = current.Address;
                    if socket.iSockaddrLength >= size_of::<SOCKADDR_IN>() as i32 {
                        if let Some(ip) = socket.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() {
                            if ip.sin_family == AF_INET {
                                interfaces.push(Interface {
                                    address: Ipv4Addr::from(ip.sin_addr.S_un.S_addr.to_ne_bytes()),
                                    prefix: current.OnLinkPrefixLength,
                                    active,
                                });
                            }
                        }
                    }
                    unicast = current.Next;
                }
                adapter = current.Next;
            }
        }
        return Ok(interfaces);
    }
    Err(io::Error::from_raw_os_error(ERROR_BUFFER_OVERFLOW as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    #[test]
    fn discovery_keeps_only_eligible_subnets_and_excludes_every_local_address() {
        let interface = |address: &str, prefix, active| Interface {
            address: address.parse().unwrap(),
            prefix,
            active,
        };
        let addresses = candidates(&[
            interface("192.168.10.1", 29, true),
            interface("192.168.10.2", 29, true),
            interface("192.168.10.3", 29, false),
            interface("192.168.20.1", 23, true),
            interface("192.168.40.1", 31, true),
            interface("100.64.24.1", 24, true),
        ]);
        assert_eq!(
            addresses,
            [4, 5, 6].map(|last| Ipv4Addr::new(192, 168, 10, last))
        );
    }

    #[test]
    fn wake_packet_matches_the_sunshine_ports_and_packet_format() {
        let packet = magic_packet("32-44-55:66:77:88").unwrap();
        assert_eq!(&packet[..6], &[0xff; 6]);
        assert!(packet[6..]
            .chunks_exact(6)
            .all(|bytes| bytes == [0x32, 0x44, 0x55, 0x66, 0x77, 0x88]));
        assert!(magic_packet("different data 32-44-55:66:77:88").is_none());
        assert!(magic_packet("00:00:00:00:00:00").is_none());
        assert!(magic_packet("01:11:22:33:44:55").is_none());
        assert_eq!(
            subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(subnet_broadcast(Ipv4Addr::new(192, 168, 1, 42), 32), None);
        assert_eq!(
            wake_ports(crate::devices::DEFAULT_PORT),
            BTreeSet::from([7, 9, 47_009, 48_998, 48_999, 49_000, 49_002, 49_010])
        );
        assert_eq!(
            wake_ports(47_989),
            BTreeSet::from([7, 9, 47_009, 47_998, 47_999, 48_000, 48_002, 48_010])
        );
        assert_eq!(wake_ports(65_530), BTreeSet::from([7, 9, 47_009]));
    }

    #[test]
    fn parses_sunshine_status_without_accepting_an_unverified_host_id() {
        let xml = roxmltree::Document::parse(r#"<root status_code="200"><uniqueid>2ada6f80-d8de-4aa3-9dda-6d586923f155</uniqueid><appversion>7.1</appversion><hostname> One &amp; Two </hostname></root>"#).unwrap();
        assert_eq!(parse_discovery(&xml), Some(Some("One & Two".into())));
        assert_eq!(
            parse_host_id(&xml),
            "2ada6f80-d8de-4aa3-9dda-6d586923f155".parse().ok()
        );
        let unauthorized = roxmltree::Document::parse(r#"<root status_code="403"><uniqueid>2ada6f80-d8de-4aa3-9dda-6d586923f155</uniqueid></root>"#).unwrap();
        assert_eq!(parse_discovery(&unauthorized), None);
        assert_eq!(parse_host_id(&unauthorized), None);
    }

    #[test]
    fn reads_sunshine_http_without_following_a_redirect() {
        fn request(response: &str) -> Option<Option<String>> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let endpoint = Endpoint {
                host: Ipv4Addr::LOCALHOST.to_string(),
                port: listener.local_addr().unwrap().port(),
            };
            thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        socket.read_exact(&mut byte).unwrap();
                        request.push(byte[0]);
                    }
                    assert!(request.starts_with(b"GET /serverinfo HTTP/1.1\r\n"));
                    socket.write_all(response.as_bytes()).unwrap();
                });
                server_info(
                    &direct_http(Duration::from_secs(2)),
                    &endpoint,
                    parse_discovery,
                )
            })
        }

        let xml = "<root><appversion>7.1</appversion><hostname>Desk</hostname></root>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{xml}\r\n0\r\n\r\n",
            xml.len()
        );
        assert_eq!(request(&response), Some(Some("Desk".into())));
        assert_eq!(
            request("HTTP/1.1 302 Found\r\nLocation: /alternate\r\nContent-Length: 0\r\n\r\n"),
            None
        );
    }

    #[test]
    fn enumerates_windows_adapters_without_invalid_prefixes() {
        assert!(ipv4_interfaces()
            .unwrap()
            .iter()
            .all(|interface| interface.prefix <= 32));
    }

    #[test]
    fn rejects_insecure_authorities_and_nonlocal_invite_hints() {
        let room = "b".repeat(64);
        let key = "A".repeat(64);
        let id = "2ada6f80-d8de-4aa3-9dda-6d586923f155";
        let invite = format!(
            "https://example.org:8443/piulink/join#{room}.{id}.{key}.{key}.192.168.1.2~fd00::7"
        );
        let parsed = Invite::parse(&invite).unwrap();
        assert_eq!(parsed.authority, "example.org:8443");
        assert_eq!(parsed.hints.len(), 2);
        let custom_port_invite = format!(
            "https://example.org:8443/piulink/join#{room}.{id}.{key}.{key}.192.168.1.4:8046~100.105.52.18:8046~[fd00::7]:8046"
        );
        let parsed_custom = Invite::parse(&custom_port_invite).unwrap();
        assert_eq!(parsed_custom.hints.len(), 3);
        assert_eq!(parsed_custom.hints[0].port, Some(8046));
        assert_eq!(parsed_custom.hints[1].port, Some(8046));
        assert_eq!(parsed_custom.hints[2].port, Some(8046));
        for bad in [
            invite.replace("https://", "http://"),
            invite.replace("example.org:", "example.org@elsewhere.org:"),
            invite.replace("example.org:", "example.org/path:"),
            invite.replace("192.168.1.2", "127.0.0.1"),
            invite.replace("192.168.1.2", "8.8.8.8"),
            invite.replace("192.168.1.2", "::ffff:192.168.1.2"),
            invite.replace("192.168.1.2", "192.168.1.2:80"),
            invite.replace("192.168.1.2", "192.168.1.2:99999"),
        ] {
            assert!(Invite::parse(&bad).is_err());
        }
    }
}
