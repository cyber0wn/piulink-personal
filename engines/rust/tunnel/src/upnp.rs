use crate::transport::UdpSocketFactory;
use rand::RngCore;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::net::UdpSocket;

#[derive(Clone, Debug)]
pub struct UpnpLease {
    pub external: SocketAddr,
    pub protocol: &'static str,
}

pub async fn try_map_port(
    factory: &dyn UdpSocketFactory,
    local_ip: Ipv4Addr,
    internal_port: u16,
) -> Option<UpnpLease> {
    if factory.is_simulated() {
        return factory
            .try_sim_upnp_map(local_ip, internal_port)
            .map(|external| UpnpLease {
                external,
                protocol: "sim-upnp",
            });
    }

    let gw = factory.default_gateway_v4();
    let timeout = Duration::from_millis(700);

    tokio::time::timeout(timeout, async move {
        let pcp_fut = async {
            if let Some(gw_ip) = gw {
                try_pcp(gw_ip, local_ip, internal_port).await
            } else {
                None
            }
        };
        let pmp_fut = async {
            if let Some(gw_ip) = gw {
                try_nat_pmp(gw_ip, internal_port).await
            } else {
                None
            }
        };
        let upnp_fut = tokio::task::spawn_blocking(move || try_upnp_igd(local_ip, internal_port));

        tokio::pin!(pcp_fut, pmp_fut, upnp_fut);

        // Race all three standard port mapping protocols concurrently.
        let mut pcp_done = false;
        let mut pmp_done = false;
        let mut upnp_done = false;

        loop {
            if pcp_done && pmp_done && upnp_done {
                return None;
            }
            tokio::select! {
                res = &mut pcp_fut, if !pcp_done => {
                    pcp_done = true;
                    if let Some(lease) = res { return Some(lease); }
                }
                res = &mut pmp_fut, if !pmp_done => {
                    pmp_done = true;
                    if let Some(lease) = res { return Some(lease); }
                }
                res = &mut upnp_fut, if !upnp_done => {
                    upnp_done = true;
                    if let Ok(Some(lease)) = res { return Some(lease); }
                }
            }
        }
    })
    .await
    .ok()
    .flatten()
}

async fn try_nat_pmp(gw: Ipv4Addr, internal_port: u16) -> Option<UpnpLease> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    let target = SocketAddr::new(IpAddr::V4(gw), 5351);

    let ext_req = [0u8, 0u8];
    sock.send_to(&ext_req, target).await.ok()?;
    let mut buf = [0u8; 64];
    let (n, _) = tokio::time::timeout(Duration::from_millis(250), sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if n < 12 || buf[0] != 0 || buf[1] != 128 || u16::from_be_bytes([buf[2], buf[3]]) != 0 {
        return None;
    }
    let ext_ip = Ipv4Addr::new(buf[8], buf[9], buf[10], buf[11]);
    if ext_ip.is_private() || ext_ip.is_loopback() || ext_ip.is_unspecified() {
        return None;
    }

    let mut map_req = [0u8; 12];
    map_req[0] = 0; // version
    map_req[1] = 1; // UDP MAP
    map_req[4..6].copy_from_slice(&internal_port.to_be_bytes());
    map_req[6..8].copy_from_slice(&internal_port.to_be_bytes());
    map_req[8..12].copy_from_slice(&300u32.to_be_bytes());
    sock.send_to(&map_req, target).await.ok()?;

    let (n, _) = tokio::time::timeout(Duration::from_millis(250), sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if n < 16 || buf[0] != 0 || buf[1] != 129 || u16::from_be_bytes([buf[2], buf[3]]) != 0 {
        return None;
    }
    let ext_port = u16::from_be_bytes([buf[10], buf[11]]);
    if ext_port == 0 {
        return None;
    }
    Some(UpnpLease {
        external: SocketAddr::new(IpAddr::V4(ext_ip), ext_port),
        protocol: "nat-pmp",
    })
}

async fn try_pcp(gw: Ipv4Addr, local_ip: Ipv4Addr, internal_port: u16) -> Option<UpnpLease> {
    let sock = UdpSocket::bind(SocketAddr::from((local_ip, 0))).await.ok()?;
    let target = SocketAddr::new(IpAddr::V4(gw), 5351);

    let mut req = [0u8; 60];
    req[0] = 2; // PCP version 2
    req[1] = 1; // MAP opcode
    req[4..8].copy_from_slice(&300u32.to_be_bytes());
    // Client IPv4-mapped IPv6 ::ffff:a.b.c.d at [8..24]
    req[18] = 0xff;
    req[19] = 0xff;
    req[20..24].copy_from_slice(&local_ip.octets());
    // Mapping nonce [24..36]
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    req[24..36].copy_from_slice(&nonce);
    req[36] = 17; // UDP
    req[40..42].copy_from_slice(&internal_port.to_be_bytes());
    req[42..44].copy_from_slice(&internal_port.to_be_bytes());
    // Suggested external IPv4-mapped ::ffff:0.0.0.0 [44..60]
    req[54] = 0xff;
    req[55] = 0xff;

    sock.send_to(&req, target).await.ok()?;
    let mut resp = [0u8; 96];
    let (n, _) = tokio::time::timeout(Duration::from_millis(300), sock.recv_from(&mut resp))
        .await
        .ok()?
        .ok()?;
    if n < 60 || resp[0] != 2 || resp[1] != 0x81 || resp[3] != 0 || resp[24..36] != nonce {
        return None;
    }
    let ext_port = u16::from_be_bytes([resp[42], resp[43]]);
    let ext_ip = Ipv4Addr::new(resp[56], resp[57], resp[58], resp[59]);
    if ext_port == 0 || ext_ip.is_private() || ext_ip.is_unspecified() || ext_ip.is_loopback() {
        return None;
    }
    Some(UpnpLease {
        external: SocketAddr::new(IpAddr::V4(ext_ip), ext_port),
        protocol: "pcp",
    })
}

fn try_upnp_igd(local_ip: Ipv4Addr, internal_port: u16) -> Option<UpnpLease> {
    let sock = std::net::UdpSocket::bind(SocketAddr::from((local_ip, 0))).ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(300))).ok()?;
    let ssdp_targets = [
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
    ];
    for st in ssdp_targets {
        let msg = format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\n\r\n"
        );
        let _ = sock.send_to(msg.as_bytes(), "239.255.255.250:1900");
    }

    let mut buf = [0u8; 2048];
    let mut location = None;
    for _ in 0..4 {
        let Ok((n, _)) = sock.recv_from(&mut buf) else {
            break;
        };
        let text = String::from_utf8_lossy(&buf[..n]);
        for line in text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("location") {
                    let url = v.trim().to_owned();
                    if url.starts_with("http://") {
                        location = Some(url);
                        break;
                    }
                }
            }
        }
        if location.is_some() {
            break;
        }
    }
    let location = location?;

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(400)))
        .build()
        .into();
    let desc_xml = agent
        .get(&location)
        .call()
        .ok()?
        .into_body()
        .into_with_config()
        .limit(64 * 1024)
        .read_to_string()
        .ok()?;

    let (service_type, control_path) = find_igd_control_url(&desc_xml)?;
    let base = extract_xml_tag(&desc_xml, "URLBase");
    let control_url = resolve_relative_url(base.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&location), &control_path)?;

    let add_soap = format!(
        r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:AddPortMapping xmlns:u="{service_type}"><NewRemoteHost></NewRemoteHost><NewExternalPort>{internal_port}</NewExternalPort><NewProtocol>UDP</NewProtocol><NewInternalPort>{internal_port}</NewInternalPort><NewInternalClient>{local_ip}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>PiuLink</NewPortMappingDescription><NewLeaseDuration>300</NewLeaseDuration></u:AddPortMapping></s:Body></s:Envelope>"#
    );
    let add_res = agent
        .post(&control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header(
            "SOAPAction",
            &format!("\"{service_type}#AddPortMapping\""),
        )
        .send(add_soap.as_bytes())
        .ok()?;
    if add_res.status() != 200 {
        return None;
    }

    let ip_soap = format!(
        r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:GetExternalIPAddress xmlns:u="{service_type}"></u:GetExternalIPAddress></s:Body></s:Envelope>"#
    );
    let ip_xml = agent
        .post(&control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header(
            "SOAPAction",
            &format!("\"{service_type}#GetExternalIPAddress\""),
        )
        .send(ip_soap.as_bytes())
        .ok()?
        .into_body()
        .into_with_config()
        .limit(16 * 1024)
        .read_to_string()
        .ok()?;

    let ext_ip: Ipv4Addr = extract_xml_tag(&ip_xml, "NewExternalIPAddress")?
        .trim()
        .parse()
        .ok()?;
    if ext_ip.is_private() || ext_ip.is_unspecified() || ext_ip.is_loopback() {
        return None;
    }
    Some(UpnpLease {
        external: SocketAddr::new(IpAddr::V4(ext_ip), internal_port),
        protocol: "upnp-igd",
    })
}

fn find_igd_control_url(xml: &str) -> Option<(String, String)> {
    let mut pos = 0usize;
    while let Some(rel_start) = xml[pos..].find("<service>") {
        let block_start = pos + rel_start;
        let Some(rel_end) = xml[block_start..].find("</service>") else {
            break;
        };
        let block = &xml[block_start..block_start + rel_end];
        if let (Some(st), Some(ctrl)) = (
            extract_xml_tag(block, "serviceType"),
            extract_xml_tag(block, "controlURL"),
        ) {
            if st.contains("WANIPConnection") || st.contains("WANPPPConnection") {
                return Some((st.trim().to_owned(), ctrl.trim().to_owned()));
            }
        }
        pos = block_start + rel_end;
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].to_owned())
}

fn resolve_relative_url(base: &str, rel: &str) -> Option<String> {
    let target = url::Url::parse(base).ok()?.join(rel).ok()?;
    matches!(target.scheme(), "http" | "https").then(|| target.to_string())
}

#[cfg(test)]
mod tests {
    use super::resolve_relative_url;

    #[test]
    fn control_endpoint_is_relative_to_its_description_or_base() {
        for (base, path, expected) in [
            ("http://192.0.2.1/igd/device.xml", "control", "http://192.0.2.1/igd/control"),
            ("http://192.0.2.1/igd/device.xml", "/control", "http://192.0.2.1/control"),
            ("http://192.0.2.1/igd/", "../wan/control", "http://192.0.2.1/wan/control"),
        ] {
            assert_eq!(resolve_relative_url(base, path).as_deref(), Some(expected));
        }
    }
}
