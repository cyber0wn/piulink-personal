use roxmltree::{Document, Node, ParsingOptions};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HostServerInfo {
    pub unique_id: String,
    pub hostname: String,
    pub app_version: String,
    pub gfe_version: Option<String>,
    pub https_port: Option<u16>,
    pub external_port: Option<u16>,
    pub pair_status: bool,
    pub current_game: u32,
    pub server_codec_mode_support: u32,
    pub device_access: bool,
    pub auto_pair_ticket: Option<String>,
}

pub fn child_text<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == tag)
        .and_then(|n| n.text())
        .map(str::trim)
}

pub fn parse_server_info(xml_body: &str) -> Result<HostServerInfo, String> {
    let doc = Document::parse_with_options(
        xml_body,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 2048,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| "Host 返回了无效的 XML 响应。".to_string())?;
    let root = doc.root_element();
    if root.attribute("status_code") != Some("200") {
        let msg = root
            .attribute("status_message")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Host 请求失败");
        return Err(msg.to_string());
    }
    let unique_id = child_text(root, "uniqueid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Host 未公布唯一标识。".to_string())?
        .to_string();
    let hostname = child_text(root, "hostname").unwrap_or("").to_string();
    let app_version = child_text(root, "appversion")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Host 未公布串流版本。".to_string())?
        .to_string();
    let gfe_version = child_text(root, "GfeVersion")
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let https_port = child_text(root, "HttpsPort")
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&p| p != 0);
    let external_port = child_text(root, "ExternalPort")
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&p| p != 0);
    let pair_status = child_text(root, "PairStatus") == Some("1");
    let current_game = child_text(root, "currentgame")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let server_codec_mode_support = child_text(root, "ServerCodecModeSupport")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let device_access = child_text(root, "PiuLinkDeviceAccess") == Some("1");
    let auto_pair_ticket = if child_text(root, "PiuLinkAutoPair") == Some("1") {
        child_text(root, "PiuLinkAutoPairTicket")
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(str::to_string)
    } else {
        None
    };

    Ok(HostServerInfo {
        unique_id,
        hostname,
        app_version,
        gfe_version,
        https_port,
        external_port,
        pair_status,
        current_game,
        server_codec_mode_support,
        device_access,
        auto_pair_ticket,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{generate_client_identity_asn1_utc, Endpoint};
    use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
    use rsa::{RsaPrivateKey, RsaPublicKey};
    use x509_parser::parse_x509_certificate;

    #[test]
    fn generates_valid_self_signed_gamestream_identity_without_openssl() {
        let id = generate_client_identity_asn1_utc("20261203000000Z", "20461203000000Z")
            .expect("generate identity");
        let certs = crate::certificates_from_pem(&id.cert_pem).expect("pem certs");
        assert_eq!(certs.len(), 1);
        let (_, x509) = parse_x509_certificate(certs[0].as_ref()).expect("parse x509");
        let cn = x509
            .subject()
            .iter_common_name()
            .next()
            .and_then(|a| a.as_str().ok());
        assert_eq!(cn, Some("NVIDIA GameStream Client"));

        let priv_key = RsaPrivateKey::from_pkcs8_der(&id.pkcs8_der).expect("pkcs8 der");
        let pub_from_cert =
            RsaPublicKey::from_public_key_der(x509.public_key().raw).expect("spki");
        assert_eq!(RsaPublicKey::from(&priv_key), pub_from_cert);
    }

    #[test]
    fn parses_endpoints_and_serverinfo_xml() {
        let ep = Endpoint::parse("[fe80::1%12]:49789").expect("ipv6 endpoint");
        assert_eq!(ep.authority(47984), "[fe80::1]:47984");

        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>ATIPIU-5090</hostname>
  <appversion>7.1.431.-1</appversion>
  <uniqueid>01234567-89ab-cdef-0123-456789abcdef</uniqueid>
  <HttpsPort>47984</HttpsPort>
  <PairStatus>1</PairStatus>
  <ServerCodecModeSupport>259</ServerCodecModeSupport>
  <PiuLinkDeviceAccess>1</PiuLinkDeviceAccess>
</root>"#;
        let info = parse_server_info(xml).expect("serverinfo");
        assert_eq!(info.hostname, "ATIPIU-5090");
        assert_eq!(info.https_port, Some(47984));
        assert!(info.pair_status);
        assert!(info.device_access);
        assert_eq!(info.server_codec_mode_support, 259);
    }
}
