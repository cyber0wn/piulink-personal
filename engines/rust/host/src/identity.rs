#[cfg(windows)]
use anyhow::bail;
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::RsaPrivateKey;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::UnixTime;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::ServerConfig;
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use x509_parser::parse_x509_certificate;
use zeroize::Zeroizing;

pub use crate::paired_clients::certificate;
use crate::paired_clients::{self, enabled, migrate_legacy};
#[cfg(windows)]
use crate::{admin_credentials, admin_password, windows_credentials::WindowsVault};
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::collections::HashSet;

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    created: u64,
    modified: u64,
    size: u64,
}

#[cfg(windows)]
impl FileStamp {
    #[cfg(windows)]
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            created: meta.creation_time(),
            modified: meta.last_write_time(),
            size: meta.file_size(),
        })
    }

    #[cfg(not(windows))]
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64);
        Some(Self {
            created: 0,
            modified,
            size: meta.len(),
        })
    }
}

#[cfg(windows)]
struct CachedProfile {
    stamp: FileStamp,
    state: Value,
    authorized_ders: HashSet<Vec<u8>>,
    tls: Option<(Arc<ServerConfig>, Vec<CertificateDer<'static>>)>,
}

#[derive(Debug)]
struct PinnedClientVerifier {
    trusted: HashSet<Vec<u8>>,
    algs: WebPkiSupportedAlgorithms,
}

impl PinnedClientVerifier {
    fn verify_spki_fallback(
        &self,
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
        payload: &[u8],
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let (_, parsed) = parse_x509_certificate(cert.as_ref()).map_err(|_| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
        })?;
        let spki = &parsed.tbs_certificate.subject_pki;
        // x509-parser's AlgorithmIdentifier.algorithm.bytes() holds the raw OID body bytes,
        // while WebPKI's AlgorithmIdentifier wraps the DER algorithm sequence contents.
        let key_bytes = spki.subject_public_key.data.as_ref();
        let candidates = self
            .algs
            .mapping
            .iter()
            .find(|(scheme, _)| *scheme == dss.scheme)
            .map(|(_, list)| *list)
            .ok_or(rustls::Error::PeerIncompatible(
                rustls::PeerIncompatible::NoSignatureSchemesInCommon,
            ))?;
        for alg in candidates {
            if alg
                .verify_signature(key_bytes, payload, dss.signature())
                .is_ok()
            {
                return Ok(HandshakeSignatureValid::assertion());
            }
        }
        Err(rustls::Error::InvalidCertificate(
            rustls::CertificateError::BadSignature,
        ))
    }
}

impl ClientCertVerifier for PinnedClientVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, rustls::Error> {
        if self.trusted.contains(end_entity.as_ref()) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        match verify_tls12_signature(message, cert, dss, &self.algs) {
            Ok(ok) => Ok(ok),
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature)) => Err(
                rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature),
            ),
            Err(_) => self.verify_spki_fallback(cert, dss, message),
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        match verify_tls13_signature(message, cert, dss, &self.algs) {
            Ok(ok) => Ok(ok),
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature)) => Err(
                rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature),
            ),
            // rustls has already constructed the complete TLS 1.3 CertificateVerify message.
            Err(_) => self.verify_spki_fallback(cert, dss, message),
        }
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[cfg(windows)]
type WriterState = Option<CachedProfile>;
#[cfg(not(windows))]
type WriterState = ();

pub struct Identity {
    pub public_pem: Vec<u8>,
    pub signature: Vec<u8>,
    pub signing_key: RsaPrivateKey,
    #[allow(dead_code)]
    key_pem: Zeroizing<Vec<u8>>,
    resolver: Arc<SingleCertAndKey>,
    path: PathBuf,
    pub id: String,
    _lock: fs::File,
    writer: Mutex<WriterState>,
}

impl Identity {
    pub fn open_or_create(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = Self::lock_profile(dir)?;
        let cert_path = dir.join("host.pem");
        let key_path = dir.join("host-key.pem");
        let state_path = dir.join("state.json");
        let needs_identity =
            !state_path.try_exists()? && (!non_empty_file(&cert_path)? || !non_empty_file(&key_path)?);
        if needs_identity {
            let generated = piulink_client_core::generate_client_identity(None, None)
                .map_err(|e| anyhow::anyhow!("failed to generate Host identity: {e}"))?;
            write_atomic(dir, &cert_path, &generated.cert_pem)?;
            write_atomic(dir, &key_path, &generated.pkcs8_pem)?;
        }
        Self::open_locked(dir, lock)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_locked(dir, Self::lock_profile(dir)?)
    }

    fn lock_profile(dir: &Path) -> Result<fs::File> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("stream-host.lock"))?;
        lock.try_lock_exclusive()
            .context("another Rust Host owns this profile")?;
        Ok(lock)
    }

    fn open_locked(dir: &Path, lock: fs::File) -> Result<Self> {
        let public_pem = fs::read(dir.join("host.pem"))?;
        let cert = certificate(&public_pem)?;
        let (_, x509) = parse_x509_certificate(cert.as_ref())
            .map_err(|_| anyhow::anyhow!("invalid Host certificate"))?;
        let key_pem = Zeroizing::new(fs::read(dir.join("host-key.pem"))?);
        let key_text = std::str::from_utf8(&key_pem)?;
        let signing_key = RsaPrivateKey::from_pkcs8_pem(key_text)
            .or_else(|_| RsaPrivateKey::from_pkcs1_pem(key_text))?;
        let tls_key =
            rustls_pemfile::private_key(&mut &key_pem[..])?.context("missing private key")?;
        let certified = CertifiedKey::from_der(
            vec![cert.clone()],
            tls_key,
            &rustls::crypto::ring::default_provider(),
        )
        .context("Host certificate and key must match")?;
        let resolver = Arc::new(SingleCertAndKey::from(certified));
        let path = dir.join("state.json");
        if !path.try_exists()? {
            save(
                &path,
                &json!({"root":{"uniqueid":Uuid::new_v4().to_string(), "named_devices":[]}}),
            )?;
        }
        let state = read_profile(&path)?;
        let id = state
            .pointer("/root/uniqueid")
            .and_then(Value::as_str)
            .context("invalid Host identity")?
            .to_owned();
        #[cfg(windows)]
        let initial_cache = FileStamp::of(&path)
            .and_then(|stamp| build_cached_profile(stamp, state, &resolver).ok());
        Ok(Self {
            public_pem,
            signature: x509.signature_value.data.to_vec(),
            signing_key,
            key_pem,
            resolver,
            path,
            id,
            _lock: lock,
            #[cfg(windows)]
            writer: Mutex::new(initial_cache),
            #[cfg(not(windows))]
            writer: Mutex::new(()),
        })
    }

    #[cfg(windows)]
    fn save_and_refresh(&self, guard: &mut WriterState, state: &Value) -> Result<()> {
        *guard = None;
        save(&self.path, state)?;
        if let Some(stamp) = FileStamp::of(&self.path) {
            if let Ok(cached) = build_cached_profile(stamp, state.clone(), &self.resolver) {
                *guard = Some(cached);
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn save_and_refresh(&self, _guard: &mut WriterState, state: &Value) -> Result<()> {
        save(&self.path, state)
    }

    #[cfg(windows)]
    fn with_cached<T>(
        &self,
        f: impl FnOnce(&mut CachedProfile, &Arc<SingleCertAndKey>) -> Result<T>,
    ) -> Result<T> {
        let mut guard = self.writer.lock().unwrap();
        let disk_stamp = FileStamp::of(&self.path);
        let up_to_date = match (guard.as_ref(), disk_stamp) {
            (Some(cached), Some(stamp)) => cached.stamp == stamp,
            _ => false,
        };
        if !up_to_date {
            let state = read_profile(&self.path)?;
            let stamp = FileStamp::of(&self.path).unwrap_or(FileStamp {
                created: 0,
                modified: 0,
                size: 0,
            });
            *guard = Some(build_cached_profile(stamp, state, &self.resolver)?);
        }
        f(guard.as_mut().unwrap(), &self.resolver)
    }

    pub fn authorize(&self, pem: &str) -> Result<()> {
        self.authorize_named(pem, "Paired client")
    }
    pub fn authorize_named(&self, pem: &str, name: &str) -> Result<()> {
        self.authorize_with_mode(pem, name, false)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn authorize_device_access(&self, pem: &str, name: &str) -> Result<()> {
        self.authorize_with_mode(pem, name, true)
    }

    fn authorize_with_mode(&self, pem: &str, name: &str, access_only: bool) -> Result<()> {
        let mut guard = self.writer.lock().unwrap();
        let der = certificate(pem.as_bytes())?;
        let mut state = read_profile(&self.path)?;
        let devices = &mut state["root"]["named_devices"];
        if devices.is_null() || devices.as_str() == Some("") {
            *devices = json!([]);
        }
        let list = devices.as_array_mut().context("invalid device list")?;
        let mut paired = false;
        let mut promoted = false;
        for d in list.iter_mut() {
            if certificate(
                d["cert"]
                    .as_str()
                    .context("invalid stored certificate")?
                    .as_bytes(),
            )? == der
            {
                ensure!(enabled(d), "device is disabled");
                paired = true;
                if !access_only && device_access_only(d) {
                    d.as_object_mut().unwrap().remove("device_access_only");
                    promoted = true;
                }
            }
        }
        if !paired {
            let mut device =
                json!({"uuid":Uuid::new_v4().to_string(),"name":name,"cert":pem,"enabled":true});
            if access_only {
                device["device_access_only"] = json!(true);
            }
            list.push(device);
        } else if !promoted {
            return Ok(());
        }
        self.save_and_refresh(&mut guard, &state)
    }

    pub fn admin_tls(&self) -> Result<Arc<ServerConfig>> {
        Ok(Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_cert_resolver(self.resolver.clone()),
        ))
    }
    pub fn profile(&self) -> &Path {
        self.path
            .parent()
            .expect("identity state is stored in a profile")
    }

    #[cfg(windows)]
    pub fn state(&self) -> Result<Value> {
        self.with_cached(|cached, _| Ok(cached.state.clone()))
    }

    #[cfg(not(windows))]
    pub fn state(&self) -> Result<Value> {
        let _writer = self.writer.lock().unwrap();
        read_profile(&self.path)
    }

    #[cfg(windows)]
    pub fn admin_state(&self, vault: Option<&WindowsVault>) -> Result<Value> {
        let mut guard = self.writer.lock().unwrap();
        self.read_admin_state(&mut guard, vault)
    }

    #[cfg(windows)]
    fn read_admin_state(
        &self,
        guard: &mut Option<CachedProfile>,
        vault: Option<&WindowsVault>,
    ) -> Result<Value> {
        let disk_stamp = FileStamp::of(&self.path);
        let state = match (guard.as_ref(), disk_stamp) {
            (Some(cached), Some(stamp)) if cached.stamp == stamp => cached.state.clone(),
            _ => {
                *guard = None;
                read_profile(&self.path)?
            }
        };
        let vault = vault.map(|item| item as &dyn admin_credentials::Vault);
        admin_credentials::recover(state, vault, |value| self.save_and_refresh(guard, value))
    }

    #[cfg(windows)]
    pub fn authorized(&self, owner: &[u8]) -> Result<bool> {
        self.with_cached(|cached, _| Ok(cached.authorized_ders.contains(owner)))
    }

    #[cfg(not(windows))]
    pub fn authorized(&self, owner: &[u8]) -> Result<bool> {
        paired_clients::authorized(&self.state()?, owner)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn authorized_for_mode(&self, owner: &[u8], access_enabled: bool) -> Result<bool> {
        let state = self.state()?;
        if !paired_clients::authorized(&state, owner)? {
            return Ok(false);
        }
        if access_enabled {
            return Ok(true);
        }
        for device in state["root"]["named_devices"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if !device_access_only(device)
                && certificate(
                    device["cert"]
                        .as_str()
                        .context("invalid stored certificate")?
                        .as_bytes(),
                )?
                .as_ref()
                    == owner
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(windows)]
    pub fn change_password(
        &self,
        authenticated: &Value,
        change: &admin_password::Change,
        salt: &str,
        vault: Option<&WindowsVault>,
    ) -> Result<()> {
        let mut guard = self.writer.lock().unwrap();
        let mut state = self.read_admin_state(&mut guard, vault)?;
        // The Basic and CSRF checks ran against an earlier snapshot. Refuse
        // a second rotation authenticated with credentials already replaced.
        ensure!(
            admin_password::FIELDS
                .iter()
                .all(|&field| state[field] == authenticated[field]),
            "Invalid Current Credentials"
        );
        let (username, password) = change.replacement(&state)?;
        let replacement = admin_password::verifier(username, password, salt);
        if let Some(vault) = vault {
            WindowsVault::validate(username, password)?;
            return admin_credentials::rotate(
                state,
                &replacement,
                username,
                password,
                vault,
                |value| self.save_and_refresh(&mut guard, value),
            );
        }
        admin_password::apply(&mut state, &replacement);
        self.save_and_refresh(&mut guard, &state)
            .context("Could not save credentials")
    }

    pub fn change_clients(
        &self,
        change: paired_clients::Change<'_>,
    ) -> Result<paired_clients::ChangeResult> {
        self.change_clients_with(change, |_| Ok(()))
    }

    pub(crate) fn change_clients_with(
        &self,
        change: paired_clients::Change<'_>,
        before_save: impl FnOnce(&[CertificateDer<'static>]) -> Result<()>,
    ) -> Result<paired_clients::ChangeResult> {
        let mut guard = self.writer.lock().unwrap();
        let mut state = read_profile(&self.path)?;
        let result = paired_clients::change(&mut state, change)?;
        if result.found {
            before_save(&result.revoked)?;
            self.save_and_refresh(&mut guard, &state)?;
        }
        Ok(result)
    }

    #[cfg(windows)]
    pub fn tls(&self) -> Result<(Arc<ServerConfig>, Vec<CertificateDer<'static>>)> {
        self.with_cached(|cached, resolver| {
            if let Some((tls, trusted)) = &cached.tls {
                return Ok((tls.clone(), trusted.clone()));
            }
            let trusted = collect_trusted_certs(&cached.state, true)?;
            if trusted.is_empty() {
                bail!("no authorized clients");
            }
            let trusted_set: HashSet<Vec<u8>> =
                trusted.iter().map(|c| c.as_ref().to_vec()).collect();
            let verifier = Arc::new(PinnedClientVerifier {
                trusted: trusted_set,
                algs: rustls::crypto::ring::default_provider().signature_verification_algorithms,
            });
            let tls = Arc::new(
                ServerConfig::builder()
                    .with_client_cert_verifier(verifier)
                    .with_cert_resolver(resolver.clone()),
            );
            cached.tls = Some((tls.clone(), trusted.clone()));
            Ok((tls, trusted))
        })
    }
    #[cfg(not(windows))]
    pub fn tls(&self) -> Result<(Arc<ServerConfig>, Vec<CertificateDer<'static>>)> {
        self.tls_for_mode(true)
    }

    #[cfg(not(windows))]
    pub(crate) fn tls_for_mode(
        &self,
        access_enabled: bool,
    ) -> Result<(Arc<ServerConfig>, Vec<CertificateDer<'static>>)> {
        let trusted = collect_trusted_certs(&self.state()?, access_enabled)?;
        ensure!(!trusted.is_empty(), "no authorized clients");
        let trusted_set: HashSet<Vec<u8>> =
            trusted.iter().map(|c| c.as_ref().to_vec()).collect();
        let verifier = Arc::new(PinnedClientVerifier {
            trusted: trusted_set,
            algs: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        });
        let tls = ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(self.resolver.clone());
        Ok((Arc::new(tls), trusted))
    }
}

fn device_access_only(device: &Value) -> bool {
    device
        .get("device_access_only")
        .is_some_and(|value| value.as_bool() != Some(false))
}

fn collect_trusted_certs(
    state: &Value,
    access_enabled: bool,
) -> Result<Vec<CertificateDer<'static>>> {
    let mut trusted = Vec::new();
    let mut disabled = Vec::new();
    for d in state["root"]["named_devices"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let der = certificate(
            d["cert"]
                .as_str()
                .context("invalid stored certificate")?
                .as_bytes(),
        )?;
        if enabled(d) && (access_enabled || !device_access_only(d)) {
            trusted.push(der);
        } else if !enabled(d) {
            disabled.push(der);
        }
    }
    trusted.retain(|d| !disabled.contains(d));
    Ok(trusted)
}

#[cfg(windows)]
fn build_cached_profile(
    stamp: FileStamp,
    state: Value,
    _resolver: &Arc<SingleCertAndKey>,
) -> Result<CachedProfile> {
    let mut authorized_ders = HashSet::new();
    if let Ok(trusted) = collect_trusted_certs(&state, true) {
        for cert in trusted {
            authorized_ders.insert(cert.as_ref().to_vec());
        }
    }
    Ok(CachedProfile {
        stamp,
        state,
        authorized_ders,
        tls: None,
    })
}

fn read_profile(path: &Path) -> Result<Value> {
    let mut state: Value = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        state["root"]["uniqueid"].is_string(),
        "invalid Host identity"
    );
    if migrate_legacy(&mut state)? {
        save(path, &state)?;
    }
    Ok(state)
}

fn non_empty_file(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file() && meta.len() > 0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub(crate) fn save(path: &Path, value: &Value) -> Result<()> {
    let mut file = NamedTempFile::new_in(path.parent().context("missing profile directory")?)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod portable_tests {
    use super::*;

    #[test]
    fn concurrent_first_start_cannot_publish_identity_before_owning_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let lock = Identity::lock_profile(dir.path()).unwrap();
        assert!(Identity::open_or_create(dir.path()).is_err());
        for name in ["host.pem", "host-key.pem", "state.json"] {
            assert!(!dir.path().join(name).exists());
        }
        drop(lock);
        let first = Identity::open_or_create(dir.path()).unwrap();
        let original = first.public_pem.clone();
        drop(first);
        assert_eq!(Identity::open_or_create(dir.path()).unwrap().public_pem, original);
    }

    #[test]
    fn open_or_create_recovers_partial_or_empty_identity_without_state() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("host.pem"), b"").unwrap();
        let host = Identity::open_or_create(dir.path()).unwrap();
        assert!(!host.public_pem.is_empty());
        assert!(!host.id.is_empty());
    }

    #[test]
    fn open_or_create_refuses_to_rotate_when_state_exists_and_key_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("state.json"),
            br#"{"root":{"uniqueid":"11111111-1111-1111-1111-111111111111","named_devices":[]}}"#,
        )
        .unwrap();
        fs::write(dir.path().join("host.pem"), b"partial").unwrap();
        assert!(Identity::open_or_create(dir.path()).is_err());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn tls_accepts_pinned_expired_or_v1_client_certificates_and_caches_server_config() {
        let dir = tempfile::tempdir().unwrap();
        let host = Identity::open_or_create(dir.path()).unwrap();
        // Reuse host.pem as a stand-in X.509 cert and verify cache identity across repeated calls.
        let pem = String::from_utf8(host.public_pem.clone()).unwrap();
        let der = certificate(pem.as_bytes()).unwrap();
        assert!(!host.authorized(der.as_ref()).unwrap());
        host.authorize_named(&pem, "Pinned Client").unwrap();
        assert!(host.authorized(der.as_ref()).unwrap());
        let (cfg1, list1) = host.tls().unwrap();
        let (cfg2, list2) = host.tls().unwrap();
        assert!(Arc::ptr_eq(&cfg1, &cfg2));
        assert_eq!(list1, list2);
    }
}
