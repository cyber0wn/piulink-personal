use crate::{
    upnp_gateway::{self, Endpoint, DISCOVERY_TIMEOUT, IGD},
    upnp_policy::{self, Mapping},
    upnp_v6_http,
};
use anyhow::{bail, ensure, Result};
use roxmltree::Document;
use socket2::SockRef;
use std::{
    io::ErrorKind,
    net::{Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinSock::{
    IpDadStatePreferred, IpSuffixOriginRandom, AF_INET6,
};

const FIREWALL: &str = "urn:schemas-upnp-org:service:WANIPv6FirewallControl:1";
const MULTICAST: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0x000c);

pub fn is_global(address: Ipv6Addr) -> bool {
    // One public global address per eligible Windows interface. Do not open a
    // WAN pinhole for an IPv4-mapped, link-local, ULA or loopback listener.
    address.segments()[0] & 0xe000 == 0x2000
}

#[derive(Clone, Copy)]
struct Interface {
    source: SocketAddrV6,
    target: SocketAddrV6,
}

fn interfaces(bind: SocketAddrV6) -> Result<Vec<Interface>> {
    let mut addresses = Vec::new();
    for row in crate::windows_addresses::unicast_rows(AF_INET6)? {
        // The queried table only includes IPv6 rows. Check the union tag anyway.
        let ip = unsafe {
            if row.Address.si_family != AF_INET6 {
                continue;
            }
            Ipv6Addr::from(row.Address.Ipv6.sin6_addr.u.Byte)
        };
        if !is_global(ip)
            || row.InterfaceIndex == 0
            || row.SkipAsSource
            || row.DadState != IpDadStatePreferred
            || (!bind.ip().is_unspecified() && *bind.ip() != ip)
            || (bind.scope_id() != 0 && row.InterfaceIndex != bind.scope_id())
        {
            continue;
        }
        addresses.push((
            row.InterfaceIndex,
            row.SuffixOrigin == IpSuffixOriginRandom,
            ip,
        ));
    }
    // Prefer a stable address over an ephemeral privacy address on each interface.
    addresses.sort_unstable();
    addresses.dedup_by_key(|entry| entry.0);
    Ok(addresses
        .into_iter()
        .map(|(index, _, address)| Interface {
            source: SocketAddrV6::new(address, 0, 0, 0),
            target: SocketAddrV6::new(MULTICAST, 1900, 0, index),
        })
        .collect())
}

impl Interface {
    fn search(self) -> Result<UdpSocket> {
        let scoped = self.target.ip().is_multicast();
        let socket = UdpSocket::bind(if scoped {
            "[::]:0".parse::<SocketAddrV6>()?
        } else {
            self.source
        })?;
        socket.set_nonblocking(true)?;
        if scoped {
            let socket = SockRef::from(&socket);
            socket.set_multicast_if_v6(self.target.scope_id())?;
            socket.set_multicast_hops_v6(2)?;
        }
        for search in [FIREWALL.to_owned(), format!("{IGD}2")] {
            let request = format!("M-SEARCH * HTTP/1.1\r\nHOST: [{}]:{}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {search}\r\n\r\n", self.target.ip(), self.target.port());
            socket.send_to(request.as_bytes(), self.target)?;
        }
        Ok(socket)
    }

    fn responder(self, received: SocketAddr) -> Option<SocketAddrV6> {
        let SocketAddr::V6(mut peer) = received else {
            return None;
        };
        let ip = *peer.ip();
        if ip.is_unspecified()
            || ip.is_multicast()
            || ip.to_ipv4_mapped().is_some()
            || ip.is_loopback() != self.source.ip().is_loopback()
        {
            return None;
        }
        if ip.is_unicast_link_local() {
            let scope = self.target.scope_id();
            if scope == 0 || (peer.scope_id() != 0 && peer.scope_id() != scope) {
                return None;
            }
            peer.set_scope_id(scope);
        }
        Some(peer)
    }
}

struct Firewall {
    control: Endpoint,
    destination: Ipv6Addr,
}

fn discover(interfaces: Vec<Interface>, stop: &AtomicBool) -> Result<Firewall> {
    let sockets: Vec<_> = interfaces
        .into_iter()
        .take_while(|_| !stop.load(Ordering::Acquire))
        .filter_map(|interface| interface.search().ok().map(|socket| (interface, socket)))
        .collect();
    ensure!(
        !sockets.is_empty(),
        "no IPv6 UPnP discovery socket for the Host listener"
    );
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let mut packet = [0; 8192];
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        for (interface, socket) in &sockets {
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                break;
            }
            let (read, from) = match socket.recv_from(&mut packet) {
                Ok(result) => result,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                {
                    continue
                }
                Err(_) => continue,
            };
            let Some(peer) = interface.responder(from) else {
                continue;
            };
            let Ok(location) = upnp_gateway::description_url(&packet[..read], (*peer.ip()).into())
            else {
                continue;
            };
            let agent = upnp_v6_http::agent(interface.source, peer);
            if let Ok(control) =
                Endpoint::discover(&agent, &location, (*peer.ip()).into(), &[FIREWALL])
            {
                return Ok(Firewall {
                    control,
                    destination: *interface.source.ip(),
                });
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    bail!("IPv6 firewall discovery found no accessible IGD")
}

fn status(value: &str) -> Option<bool> {
    match value {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

impl Firewall {
    fn status(&self) -> Option<(bool, bool)> {
        let (ok, body) = self.control.request("GetFirewallStatus", "").ok()?;
        if !ok {
            return None;
        }
        let document = Document::parse(&body).ok()?;
        let response = document
            .descendants()
            .find(|node| node.has_tag_name("GetFirewallStatusResponse"))?;
        use upnp_gateway::field;
        Some((
            status(field(response, "FirewallEnabled")?)?,
            status(field(response, "InboundPinholeAllowed")?)?,
        ))
    }

    fn add(&self, mapping: Mapping, duration: u32) -> bool {
        let protocol = match mapping.protocol {
            "TCP" => 6,
            "UDP" => 17,
            _ => unreachable!("GameStream uses only TCP and UDP"),
        };
        let args = format!(
            "<RemoteHost></RemoteHost><RemotePort>0</RemotePort>\
            <InternalClient>{}</InternalClient><InternalPort>{}</InternalPort>\
            <Protocol>{protocol}</Protocol><LeaseTime>{duration}</LeaseTime>",
            self.destination, mapping.port
        );
        let Ok((true, body)) = self.control.request("AddPinhole", &args) else {
            return false;
        };
        Document::parse(&body).is_ok_and(|document| {
            document
                .descendants()
                .find(|node| node.has_tag_name("AddPinholeResponse"))
                .and_then(|node| upnp_gateway::field(node, "UniqueID"))
                .is_some_and(|id| id.parse::<u16>().is_ok())
        })
    }
}

fn refresh_with(
    interfaces: Vec<Interface>,
    mappings: &[Mapping; 6],
    stop: &AtomicBool,
) -> Result<usize> {
    let firewall = discover(interfaces, stop)?;
    if stop.load(Ordering::Acquire) {
        return Ok(0);
    }
    Ok(upnp_policy::refresh_pinholes(
        firewall.status(),
        mappings,
        || stop.load(Ordering::Acquire),
        |mapping, duration| firewall.add(mapping, duration),
    ))
}

pub fn refresh(bind: SocketAddrV6, mappings: &[Mapping; 6], stop: &AtomicBool) -> Result<usize> {
    refresh_with(interfaces(bind)?, mappings, stop)
}

#[cfg(test)]
#[path = "tests/upnp_loopback_v6.rs"]
mod tests;
