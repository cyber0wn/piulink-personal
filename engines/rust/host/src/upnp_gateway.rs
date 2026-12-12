use crate::upnp_policy::{Control, Entry, Mapping};
use anyhow::{ensure, Context, Result};
use roxmltree::{Document, Node};
use std::{
    fmt::Write,
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::{Duration, Instant},
};
use ureq::{config::Config, http::Uri, Agent};

pub const SSDP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(650);
const XML_LIMIT: u64 = 128 * 1024;
pub const IGD: &str = "urn:schemas-upnp-org:device:InternetGatewayDevice:";
const SERVICES: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];

pub struct Gateway {
    endpoint: Endpoint,
    pub local: Ipv4Addr,
}

pub struct Endpoint {
    agent: Agent,
    control: Uri,
    service: &'static str,
}

pub fn config() -> Config {
    Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build()
}

pub fn agent() -> Agent {
    Agent::new_with_config(config())
}

fn validated_uri(value: &str, responder: IpAddr) -> Result<Uri> {
    // The scope string in a router's URL belongs to that router. The IPv6
    // connector always dials the local scope from the SSDP receive socket.
    if let IpAddr::V6(address) = responder {
        let (literal, remainder) = value
            .strip_prefix("http://[")
            .and_then(|tail| tail.split_once(']'))
            .context("UPnP requires a numeric IPv6 HTTP endpoint")?;
        let ip = literal.split('%').next().unwrap().parse::<Ipv6Addr>()?;
        ensure!(ip == address, "UPnP URL targets a different IPv6 host");
        let canonical = format!("http://[{address}]{remainder}").parse::<Uri>()?;
        ensure!(
            canonical.host() == Some(format!("[{address}]").as_str())
                && canonical
                    .authority()
                    .is_some_and(|authority| !authority.as_str().contains('@')),
            "invalid IPv6 UPnP authority"
        );
        return Ok(canonical);
    }
    let uri = value.parse::<Uri>()?;
    ensure!(
        uri.scheme_str() == Some("http")
            && uri.host().and_then(|host| host.parse().ok()) == Some(responder)
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@')),
        "UPnP URL must target the numeric address of its SSDP responder"
    );
    Ok(uri)
}

fn control_uri(value: &str, base: &Uri, responder: IpAddr) -> Result<Uri> {
    ensure!(
        !value.starts_with("//") && !value.is_empty(),
        "invalid UPnP control URL"
    );
    if value.contains("://") {
        return validated_uri(value, responder);
    }
    let path = if value.starts_with('/') {
        value.to_owned()
    } else {
        let directory = base
            .path()
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        format!("{directory}/{value}")
    };
    let authority = base.authority().context("missing UPnP URL authority")?;
    validated_uri(&format!("http://{authority}{path}"), responder)
}

pub fn field<'a, 'input>(parent: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    Some(
        parent
            .children()
            .find(|node| node.has_tag_name(name))?
            .text()
            .unwrap_or("")
            .trim(),
    )
}

fn service(
    document: &str,
    description: &Uri,
    responder: IpAddr,
    services: &[&'static str],
) -> Result<(&'static str, Uri)> {
    let xml = Document::parse(document)?;
    let igd = xml
        .descendants()
        .find(|node| {
            node.has_tag_name("device")
                && field(*node, "deviceType")
                    .and_then(|value| value.strip_prefix(IGD))
                    .is_some_and(|version| matches!(version, "1" | "2"))
        })
        .context("device does not advertise an Internet Gateway Device")?;
    let supplied_base = field(xml.root_element(), "URLBase")
        .filter(|base| !base.is_empty())
        .map(|base| validated_uri(base, responder))
        .transpose()?;
    for &kind in services {
        if let Some(control) = igd
            .descendants()
            .find(|node| node.has_tag_name("service") && field(*node, "serviceType") == Some(kind))
            .and_then(|node| field(node, "controlURL"))
        {
            return Ok((
                kind,
                control_uri(
                    control,
                    supplied_base.as_ref().unwrap_or(description),
                    responder,
                )?,
            ));
        }
    }
    anyhow::bail!("gateway has no WAN port mapping service")
}

pub fn description_url(packet: &[u8], responder: IpAddr) -> Result<Uri> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    ensure!(
        response.parse(packet)?.is_complete() && response.code == Some(200),
        "invalid SSDP response"
    );
    let mut locations = response
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("location"));
    let location = locations.next().context("missing SSDP Location")?;
    ensure!(locations.next().is_none(), "duplicate SSDP Location");
    validated_uri(std::str::from_utf8(location.value)?.trim(), responder)
}

impl Gateway {
    pub fn discover(agent: &Agent, source: Ipv4Addr, target: SocketAddrV4) -> Result<Self> {
        let socket = UdpSocket::bind((source, 0))?;
        socket.set_multicast_ttl_v4(2)?;
        if target.ip().is_multicast() && !source.is_unspecified() {
            socket2::SockRef::from(&socket).set_multicast_if_v4(&source)?;
        }
        for version in [1, 2] {
            let search = format!("M-SEARCH * HTTP/1.1\r\nHOST: {target}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {IGD}{version}\r\n\r\n");
            socket.send_to(search.as_bytes(), target)?;
        }
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        let mut packet = [0u8; 8192];
        loop {
            let timeout = deadline.saturating_duration_since(Instant::now());
            ensure!(!timeout.is_zero(), "UPnP gateway discovery timed out");
            socket.set_read_timeout(Some(timeout))?;
            let (read, responder) = match socket.recv_from(&mut packet) {
                Ok(response) => response,
                Err(error) if matches!(error.kind(), ErrorKind::Interrupted) => continue,
                Err(error) => return Err(error).context("UPnP gateway discovery"),
            };
            let SocketAddr::V4(responder) = responder else {
                continue;
            };
            let ip = *responder.ip();
            if ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.is_loopback() != source.is_loopback()
            {
                continue;
            }
            let Ok(description) = description_url(&packet[..read], ip.into()) else {
                continue;
            };
            let Ok(endpoint) = Endpoint::discover(agent, &description, ip.into(), &SERVICES) else {
                continue;
            };
            socket.connect(responder)?;
            let SocketAddr::V4(local) = socket.local_addr()? else {
                unreachable!("IPv4 UDP socket")
            };
            ensure!(
                !local.ip().is_unspecified(),
                "missing gateway-facing local IPv4 address"
            );
            return Ok(Self {
                endpoint,
                local: *local.ip(),
            });
        }
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.local == other.local
            && self.endpoint.control == other.endpoint.control
            && self.endpoint.service == other.endpoint.service
    }
}

impl Endpoint {
    pub fn discover(
        agent: &Agent,
        description: &Uri,
        responder: IpAddr,
        services: &[&'static str],
    ) -> Result<Self> {
        let mut response = agent.get(description).call()?;
        ensure!(
            response.status().is_success(),
            "UPnP description request failed"
        );
        let document = response
            .body_mut()
            .with_config()
            .limit(XML_LIMIT)
            .read_to_string()?;
        let (service, control) = service(&document, description, responder, services)?;
        Ok(Self {
            agent: agent.clone(),
            control,
            service,
        })
    }

    pub fn request(&self, name: &str, args: &str) -> Result<(bool, String)> {
        let service = self.service;
        let body = format!("<?xml version=\"1.0\"?>\
            <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
            <s:Body><u:{name} xmlns:u=\"{service}\">{args}</u:{name}></s:Body></s:Envelope>");
        let mut response = self
            .agent
            .post(&self.control)
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header("SOAPAction", format!("\"{service}#{name}\""))
            .send(body)?;
        let success = response.status().is_success();
        Ok((
            success,
            response
                .body_mut()
                .with_config()
                .limit(XML_LIMIT)
                .read_to_string()?,
        ))
    }

    fn mutate(&self, action: &str, args: &str) -> bool {
        self.request(action, args).is_ok_and(|(ok, xml)| {
            ok && Document::parse(&xml).is_ok_and(|document| {
                let expected = format!("{action}Response");
                document
                    .descendants()
                    .any(|node| node.has_tag_name(expected.as_str()))
            })
        })
    }
}

fn key(mapping: Mapping) -> String {
    format!("<NewRemoteHost></NewRemoteHost><NewExternalPort>{}</NewExternalPort><NewProtocol>{}</NewProtocol>", mapping.port, mapping.protocol)
}

impl Control for Gateway {
    fn lookup(&self, mapping: Mapping) -> Result<Option<Entry>, ()> {
        let (success, xml) = self
            .endpoint
            .request("GetSpecificPortMappingEntry", &key(mapping))
            .map_err(|_| ())?;
        let document = Document::parse(&xml).map_err(|_| ())?;
        if !success {
            let missing = document.descendants().any(|node| {
                node.has_tag_name("UPnPError") && field(node, "errorCode") == Some("714")
            });
            return if missing { Ok(None) } else { Err(()) };
        }
        let response = document
            .descendants()
            .find(|node| node.has_tag_name("GetSpecificPortMappingEntryResponse"))
            .ok_or(())?;
        let ip = field(response, "NewInternalClient")
            .ok_or(())?
            .parse()
            .map_err(|_| ())?;
        let port = field(response, "NewInternalPort")
            .ok_or(())?
            .parse()
            .map_err(|_| ())?;
        let duration = field(response, "NewLeaseDuration")
            .ok_or(())?
            .parse()
            .map_err(|_| ())?;
        let enabled = match field(response, "NewEnabled") {
            Some("1" | "true" | "yes") => true,
            Some("0" | "false" | "no") => false,
            _ => return Err(()),
        };
        Ok(Some(Entry {
            destination: SocketAddrV4::new(ip, port),
            description: field(response, "NewPortMappingDescription")
                .unwrap_or_default()
                .to_owned(),
            enabled,
            duration,
        }))
    }

    fn add(&self, mapping: Mapping, destination: Ipv4Addr, duration: u32) -> bool {
        let mut args = key(mapping);
        write!(args, "<NewInternalPort>{}</NewInternalPort><NewInternalClient>{destination}</NewInternalClient>\
            <NewEnabled>1</NewEnabled><NewPortMappingDescription>{}</NewPortMappingDescription>\
            <NewLeaseDuration>{duration}</NewLeaseDuration>", mapping.port, mapping.description).expect("write to string");
        self.endpoint.mutate("AddPortMapping", &args)
    }

    fn remove(&self, mapping: Mapping) -> bool {
        self.endpoint.mutate("DeletePortMapping", &key(mapping))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upnp_description_and_control_must_stay_on_the_advertising_address() {
        let responder = Ipv4Addr::new(192, 0, 2, 2).into();
        let base = validated_uri("http://192.0.2.2:123/service/desc.xml", responder).unwrap();
        assert_eq!(
            control_uri("rpc", &base, responder).unwrap().to_string(),
            "http://192.0.2.2:123/service/rpc"
        );
        for url in [
            "http://192.0.2.3/rpc",
            "https://192.0.2.2/rpc",
            "http://user@192.0.2.2/rpc",
            "//192.0.2.3/rpc",
        ] {
            assert!(control_uri(url, &base, responder).is_err());
        }
        let duplicate = b"HTTP/1.1 200 OK\r\nLocation: http://192.0.2.2/x\r\nlocation: http://192.0.2.2/y\r\n\r\n";
        assert!(description_url(duplicate, responder).is_err());
        let different = b"HTTP/1.1 200 OK\r\nLocation: http://192.0.2.3/x\r\n\r\n";
        assert!(description_url(different, responder).is_err());
    }
}
