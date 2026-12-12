use crate::{listener::HostAddress, network::address_text};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};
use subtle::ConstantTimeEq;
use tempfile::NamedTempFile;
use zeroize::{Zeroize, Zeroizing};

pub(super) const PAIR_PATH: &str = "/v1/transfer/pair";
pub(super) const TRANSPORT: &str = "tls-v2";
const MAX_ADDRESSES: usize = 8;
const MAX_PEERS: usize = 256;
const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;
const DESKTOP_RECEIVER_PORT: u16 = 48013;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PairRequest {
    device_id: Option<String>,
    device_name: Option<String>,
    pub(super) transport: Option<String>,
    #[serde(rename = "refreshOnly")]
    _refresh_only: Option<bool>,
    pub(super) receiver_port: Option<u16>,
    #[serde(default)]
    pub(super) directory_v1: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Peer {
    certificate: String,
    pub(super) device_id: String,
    name: String,
    pub(super) token: String,
    addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver_port: Option<u16>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    directory_v1: bool,
}

impl Peer {
    pub(super) fn directory_ready(&self) -> bool {
        self.directory_v1 && !self.addresses.is_empty()
    }

    pub(super) fn lan_addresses(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        let port = self.receiver_port.unwrap_or(crate::transfer::PORT);
        self.addresses
            .iter()
            .filter_map(|address| address.parse::<HostAddress>().ok())
            .map(move |address| address.with_port(port))
    }

    pub(super) fn certificate(&self) -> Result<Vec<u8>> {
        BASE64
            .decode(&self.certificate)
            .context("Invalid file-transfer certificate")
    }

    pub(super) fn summary(
        &self,
        id: String,
        tunneled: bool,
        tunnel_directory: bool,
    ) -> PeerSummary<'_> {
        PeerSummary {
            id,
            name: &self.name,
            transfer_ready: tunneled || !self.addresses.is_empty(),
            directory_v1: self.directory_ready() || tunnel_directory,
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PeerSummary<'a> {
    id: String,
    name: &'a str,
    transfer_ready: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    directory_v1: bool,
}

pub(super) struct TransferPeers {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, Peer>>,
}

impl TransferPeers {
    pub(super) fn open(profile: &Path) -> Result<Self> {
        let path = profile.join("file-transfer-peers.json");
        let entries = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(file) => {
                let metadata = file.metadata()?;
                ensure!(
                    metadata.is_file()
                        && metadata.permissions().mode() & 0o077 == 0
                        && metadata.len() <= MAX_STATE_BYTES,
                    "File-transfer peer registry must be a private regular file"
                );
                let mut bytes = Zeroizing::new(Vec::new());
                file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
                ensure!(
                    bytes.len() as u64 <= MAX_STATE_BYTES,
                    "File-transfer peer registry too large"
                );
                let entries: BTreeMap<String, Peer> = serde_json::from_slice(&bytes)
                    .context("Invalid file-transfer peer registry")?;
                ensure!(
                    entries.len() <= MAX_PEERS
                        && entries.iter().all(|(id, peer)| {
                            peer.certificate().is_ok_and(|cert| *id == peer_id(&cert))
                                && valid_device_id(&peer.device_id)
                                && valid_name(&peer.name)
                                && valid_receiver_port(peer.receiver_port)
                                && BASE64
                                    .decode(&peer.token)
                                    .is_ok_and(|bytes| Zeroizing::new(bytes).len() == 32)
                                && peer.addresses.len() <= MAX_ADDRESSES
                                && peer.addresses.iter().all(|address| {
                                    address.parse::<HostAddress>().is_ok_and(|parsed| {
                                        receiver_address(parsed).as_deref()
                                            == Some(address.as_str())
                                    })
                                })
                        }),
                    "Invalid file-transfer peer registry entry"
                );
                entries
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error).context("Cannot open file-transfer peer registry"),
        };
        Ok(Self {
            path,
            entries: Mutex::new(entries),
        })
    }

    pub(super) fn bind(
        &self,
        certificate: &[u8],
        request: PairRequest,
        observed_address: Option<HostAddress>,
    ) -> Result<Option<Zeroizing<String>>> {
        let Some(device_id) = request.device_id else {
            return Ok(None);
        };
        let name = request
            .device_name
            .unwrap_or_else(|| "Android device".into());
        if !valid_device_id(&device_id)
            || !valid_name(&name)
            || !valid_receiver_port(request.receiver_port)
        {
            return Ok(None);
        }
        let id = peer_id(certificate);
        let mut entries = self.entries.lock().unwrap();
        let previous = entries.get(&id);
        // An invitation uses its separately negotiated reverse tunnel, so it
        // must not replace the receiver port associated with LAN addresses.
        let receiver_port = observed_address
            .and(request.receiver_port)
            .or_else(|| previous.and_then(|peer| peer.receiver_port));
        let directory_v1 = if observed_address.is_some() && request.receiver_port.is_some() {
            request.directory_v1
        } else {
            previous.is_some_and(|peer| peer.directory_v1)
        };
        ensure!(
            previous.is_some() || entries.len() < MAX_PEERS,
            "File-transfer peer registry full"
        );
        let addresses = observed_address
            .and_then(receiver_address)
            .into_iter()
            .chain(
                previous
                    .into_iter()
                    .flat_map(|peer| peer.addresses.iter().cloned()),
            )
            .fold(Vec::new(), |mut addresses, address| {
                if addresses.len() < MAX_ADDRESSES && !addresses.contains(&address) {
                    addresses.push(address);
                }
                addresses
            });
        if let Some(peer) = previous.filter(|peer| {
            peer.device_id == device_id
                && peer.name == name
                && peer.addresses == addresses
                && peer.receiver_port == receiver_port
                && peer.directory_v1 == directory_v1
        }) {
            return Ok(Some(Zeroizing::new(peer.token.clone())));
        }
        let token = Zeroizing::new(previous.map_or_else(new_token, |peer| peer.token.clone()));
        let mut next = entries.clone();
        next.insert(
            id,
            Peer {
                certificate: BASE64.encode(certificate),
                device_id,
                name,
                token: token.to_string(),
                addresses,
                receiver_port,
                directory_v1,
            },
        );
        self.save(&next)?;
        *entries = next;
        Ok(Some(token))
    }

    pub(super) fn validate(&self, certificate: &[u8], device_id: &str, token: &str) -> bool {
        self.entries
            .lock()
            .unwrap()
            .get(&peer_id(certificate))
            .is_some_and(|peer| {
                peer.device_id == device_id
                    && bool::from(
                        Sha256::digest(peer.token.as_bytes()).ct_eq(&Sha256::digest(token)),
                    )
            })
    }

    pub(super) fn list(&self) -> Vec<(String, Peer)> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .map(|(id, peer)| (id.clone(), peer.clone()))
            .collect()
    }

    pub(super) fn get(&self, id: &str) -> Option<Peer> {
        self.entries.lock().unwrap().get(id).cloned()
    }

    pub(super) fn remove(&self, certificate: &[u8]) -> Result<()> {
        let id = peer_id(certificate);
        let mut entries = self.entries.lock().unwrap();
        if entries.contains_key(&id) {
            let mut next = entries.clone();
            next.remove(&id);
            self.save(&next)?;
            *entries = next;
        }
        Ok(())
    }

    pub(super) fn remove_all(&self) -> Result<()> {
        let mut entries = self.entries.lock().unwrap();
        if !entries.is_empty() {
            let empty = BTreeMap::new();
            self.save(&empty)?;
            *entries = empty;
        }
        Ok(())
    }

    fn save(&self, entries: &BTreeMap<String, Peer>) -> Result<()> {
        let contents = Zeroizing::new(serde_json::to_vec(entries)?);
        ensure!(
            contents.len() as u64 <= MAX_STATE_BYTES,
            "File-transfer peer registry too large"
        );
        let mut candidate =
            NamedTempFile::new_in(self.path.parent().context("Missing transfer profile")?)?;
        candidate.write_all(&contents)?;
        candidate.as_file().sync_all()?;
        candidate.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, name: &str) -> PairRequest {
        serde_json::from_value(serde_json::json!({
            "deviceId": id,
            "deviceName": name,
            "transport": TRANSPORT,
            "token": "older token never imported",
            "refreshOnly": true,
        }))
        .unwrap()
    }

    #[test]
    fn binds_stable_private_token_and_revokes_by_exact_certificate() {
        let profile = tempfile::tempdir().unwrap();
        let peers = TransferPeers::open(profile.path()).unwrap();
        let address = "192.168.18.2".parse().unwrap();
        let cert = b"current pairing";
        let another_cert = b"independently paired";
        let id = "android-12345678";
        let token = peers
            .bind(cert, request(id, "Android"), Some(address))
            .unwrap()
            .unwrap();
        assert_eq!(BASE64.decode(token.as_bytes()).unwrap().len(), 32);
        assert!(peers.validate(cert, id, &token));
        assert!(!peers.validate(cert, "different-id", &token));
        assert!(!peers.validate(cert, id, "older token never imported"));
        assert!(!peers.validate(another_cert, id, &token));
        let another_token = peers
            .bind(another_cert, request(id, "Other"), Some(address))
            .unwrap()
            .unwrap();
        assert_ne!(another_token.as_str(), token.as_str());
        drop(peers);
        let peers = TransferPeers::open(profile.path()).unwrap();
        assert_eq!(
            fs::metadata(&peers.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let retry = peers
            .bind(cert, request(id, "New name"), Some(address))
            .unwrap()
            .unwrap();
        assert_eq!(retry.as_str(), token.as_str());
        assert_eq!(peers.list().len(), 2);
        let peer = peers.get(&peer_id(cert)).unwrap();
        assert_eq!(peer.certificate().unwrap(), cert);
        assert_eq!(
            serde_json::to_value(peer.summary(peer_id(cert), false, false)).unwrap(),
            serde_json::json!({
                "id": peer_id(cert), "name": "New name", "transferReady": true,
            })
        );
        peers.remove(cert).unwrap();
        assert!(!peers.validate(cert, id, &token));
        assert!(peers.validate(another_cert, id, &another_token));
        assert!(!TransferPeers::open(profile.path())
            .unwrap()
            .validate(cert, id, &token));
    }

    #[test]
    fn receiver_port_preserves_legacy_profiles_and_only_changes_for_the_paired_lan_peer() {
        let profile = tempfile::tempdir().unwrap();
        let peers = TransferPeers::open(profile.path()).unwrap();
        let own = b"paired Windows controller";
        let other = b"another certificate";
        let lan = "192.168.18.2".parse().unwrap();
        let id = "windows-12345678";
        let incoming = |port| {
            let mut request = request(id, "Test Windows controller");
            request.receiver_port = port;
            request
        };
        let routed = |peers: &TransferPeers, cert: &[u8]| {
            peers
                .get(&peer_id(cert))
                .unwrap()
                .lan_addresses()
                .next()
                .unwrap()
                .port()
        };

        let token = peers.bind(own, incoming(None), Some(lan)).unwrap().unwrap();
        let old = fs::read_to_string(&peers.path).unwrap();
        assert!(!old.contains("receiver_port"));
        assert_eq!(routed(&peers, own), crate::transfer::PORT);
        drop(peers);

        let peers = TransferPeers::open(profile.path()).unwrap();
        assert_eq!(routed(&peers, own), crate::transfer::PORT);
        assert!(peers
            .bind(own, incoming(Some(22)), Some(lan))
            .unwrap()
            .is_none());
        assert_eq!(fs::read_to_string(&peers.path).unwrap(), old);
        assert_eq!(
            peers
                .bind(own, incoming(Some(DESKTOP_RECEIVER_PORT)), Some(lan))
                .unwrap()
                .unwrap()
                .as_str(),
            token.as_str()
        );
        peers.bind(own, incoming(None), Some(lan)).unwrap().unwrap();
        peers
            .bind(own, incoming(Some(crate::transfer::PORT)), None)
            .unwrap()
            .unwrap();
        peers
            .bind(other, incoming(Some(crate::transfer::PORT)), Some(lan))
            .unwrap()
            .unwrap();
        drop(peers);

        let peers = TransferPeers::open(profile.path()).unwrap();
        assert_eq!(routed(&peers, own), DESKTOP_RECEIVER_PORT);
        assert_eq!(routed(&peers, other), crate::transfer::PORT);
        assert!(peers.validate(own, id, &token));
        assert!(!peers.validate(other, id, &token));
        peers
            .bind(own, incoming(Some(crate::transfer::PORT)), Some(lan))
            .unwrap()
            .unwrap();
        assert_eq!(routed(&peers, own), crate::transfer::PORT);
    }

    #[test]
    fn folder_capability_is_scoped_to_the_explicit_lan_receiver() {
        let profile = tempfile::tempdir().unwrap();
        let peers = TransferPeers::open(profile.path()).unwrap();
        let certificate = b"paired directory receiver";
        let lan = "192.168.18.3".parse().unwrap();
        let bind = |port, directory_v1, address| {
            let mut handshake = request("directory-fixture", "Folder receiver");
            handshake.receiver_port = port;
            handshake.directory_v1 = directory_v1;
            peers
                .bind(certificate, handshake, address)
                .unwrap()
                .unwrap();
        };
        let ready = || peers.get(&peer_id(certificate)).unwrap().directory_ready();
        bind(None, true, Some(lan));
        assert!(!ready());
        bind(Some(DESKTOP_RECEIVER_PORT), true, None);
        assert!(!ready());
        bind(Some(DESKTOP_RECEIVER_PORT), true, Some(lan));
        assert!(ready());
        bind(None, false, Some(lan));
        bind(Some(DESKTOP_RECEIVER_PORT), false, None);
        assert!(ready());
        let stored = TransferPeers::open(profile.path()).unwrap();
        assert!(stored.get(&peer_id(certificate)).unwrap().directory_ready());
        bind(Some(DESKTOP_RECEIVER_PORT), false, Some(lan));
        assert!(!ready());
    }

    #[test]
    fn persists_scoped_ipv6_alongside_existing_ipv4_peer_routes() {
        let profile = tempfile::tempdir().unwrap();
        let cert = b"current pairing";
        let peers = TransferPeers::open(profile.path()).unwrap();
        for address in ["192.168.18.2", "fe80::1%7", "fe80::1%8"] {
            peers
                .bind(
                    cert,
                    request("paired-client", "Client"),
                    Some(address.parse().unwrap()),
                )
                .unwrap();
        }
        drop(peers);
        let peers = TransferPeers::open(profile.path()).unwrap();
        let peer = peers.get(&peer_id(cert)).unwrap();
        assert_eq!(peer.addresses, ["fe80::1%8", "fe80::1%7", "192.168.18.2"]);
    }

    #[test]
    fn coalesces_observed_lan_addresses_and_excludes_loopback() {
        let profile = tempfile::tempdir().unwrap();
        let peers = TransferPeers::open(profile.path()).unwrap();
        let cert = b"current pairing";
        for last in 1..=10 {
            peers
                .bind(
                    cert,
                    request("android-12345678", "Phone"),
                    Some(format!("192.168.18.{last}").parse().unwrap()),
                )
                .unwrap();
        }
        for address in ["127.0.0.1", "::1", "0.0.0.0", "::ffff:192.168.18.10"] {
            peers
                .bind(
                    cert,
                    request("android-12345678", "Phone"),
                    Some(address.parse().unwrap()),
                )
                .unwrap();
        }
        assert_eq!(
            peers.get(&peer_id(cert)).unwrap().addresses,
            (3..=10)
                .rev()
                .map(|last| format!("192.168.18.{last}"))
                .collect::<Vec<_>>()
        );
        assert!(peers
            .bind(
                cert,
                request("invalid!", "Phone"),
                Some("192.168.18.20".parse().unwrap())
            )
            .unwrap()
            .is_none());
        assert!(peers
            .bind(
                cert,
                request("android-12345678", "Phone\n"),
                Some("192.168.18.20".parse().unwrap())
            )
            .unwrap()
            .is_none());
    }
}

fn peer_id(certificate: &[u8]) -> String {
    hex::encode(Sha256::digest(certificate))
}

fn new_token() -> String {
    let mut bytes = Zeroizing::new([0; 32]);
    OsRng.fill_bytes(bytes.as_mut());
    BASE64.encode(bytes.as_ref())
}

fn valid_device_id(id: &str) -> bool {
    (8..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_name(name: &str) -> bool {
    (1..=80).contains(&name.encode_utf16().count()) && !name.chars().any(char::is_control)
}

fn valid_receiver_port(port: Option<u16>) -> bool {
    matches!(
        port,
        None | Some(crate::transfer::PORT | DESKTOP_RECEIVER_PORT)
    )
}

fn receiver_address(address: HostAddress) -> Option<String> {
    (!address.ip().is_loopback() && !address.ip().is_unspecified()).then(|| address_text(address))
}
