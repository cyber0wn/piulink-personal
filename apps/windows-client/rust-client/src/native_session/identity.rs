use piulink_client_core::{certificates_from_pem as certificates, generate_client_identity, PinVerifier};
use rustls::{
    crypto::{ring::default_provider, CryptoProvider},
    pki_types::CertificateDer,
    sign::{CertifiedKey, SingleCertAndKey},
    ClientConfig, ServerConfig,
};
use std::sync::Arc;
use zeroize::Zeroizing;

#[cfg_attr(test, derive(Clone))]
pub(super) struct Identity {
    pin: CertificateDer<'static>,
    key: Arc<CertifiedKey>,
    provider: Arc<CryptoProvider>,
}

impl Identity {
    pub fn read(host_id: &str) -> Result<Self, String> {
        #[cfg(test)]
        if let Some(result) = route_socket_fixture::read(host_id) {
            return result;
        }
        let (pin, certificate, secret) = registry::read(host_id)?;
        Self::from_pem(pin, &certificate, &secret)
    }

    pub(super) fn from_pem(
        pin: CertificateDer<'static>,
        certificate: &[u8],
        secret: &[u8],
    ) -> Result<Self, String> {
        let chain = certificates(certificate).map_err(|_| "已配对的客户端证书无效。")?;
        let private_key = rustls_pemfile::private_key(&mut &secret[..])
            .map_err(|_| "已配对的客户端身份密钥无效。")?
            .ok_or("未找到可用的已配对客户端身份密钥。")?;
        let provider = Arc::new(default_provider());
        let key = CertifiedKey::from_der(chain, private_key, &provider)
            .map_err(|_| "已配对的客户端证书与身份密钥无法使用。")?;
        Ok(Self {
            pin,
            key: Arc::new(key),
            provider,
        })
    }

    pub fn client_cert(&self) -> &[u8] {
        self.key.cert[0].as_ref()
    }

    pub fn pinned_host_fingerprint(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(self.pin.as_ref()).into()
    }

    pub fn client_config(&self) -> Arc<ClientConfig> {
        let verifier = Arc::new(self.verifier());
        let resolver = Arc::new(SingleCertAndKey::from(self.key.clone()));
        let mut config = ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports default TLS versions")
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(resolver);
        config.resumption = rustls::client::Resumption::disabled();
        Arc::new(config)
    }

    pub fn server_config(&self) -> Arc<ServerConfig> {
        let resolver = Arc::new(SingleCertAndKey::from(self.key.clone()));
        let mut config = ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports default TLS versions")
            .with_client_cert_verifier(Arc::new(self.verifier()))
            .with_cert_resolver(resolver);
        config.send_tls13_tickets = 0;
        Arc::new(config)
    }

    fn verifier(&self) -> PinVerifier {
        PinVerifier::new(
            self.pin.clone(),
            self.provider.signature_verification_algorithms,
        )
    }
}

#[cfg(test)]
pub(crate) mod route_socket_fixture {
    use super::*;
    use std::sync::OnceLock;

    static PAIRING: OnceLock<(uuid::Uuid, Identity)> = OnceLock::new();

    pub(super) fn read(host_id: &str) -> Option<Result<Identity, String>> {
        let (id, identity) = PAIRING.get()?;
        Some(if host_id.parse().ok().as_ref() == Some(id) {
            Ok(identity.clone())
        } else {
            Err("The isolated fixture has no pairing for this UUID.".into())
        })
    }

    /// The caller runs in a dedicated test process. All reads for that process
    /// return this one in-memory pairing and never open the user's registry.
    pub(crate) fn install(host_id: uuid::Uuid) -> (Arc<ServerConfig>, Arc<ServerConfig>, [u8; 32]) {
        let cert = || rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let client = cert();
        let owner = cert();
        let other = cert();
        let identity = |pin: &rcgen::CertifiedKey<rcgen::KeyPair>,
                        key: &rcgen::CertifiedKey<rcgen::KeyPair>| {
            let private = Zeroizing::new(key.signing_key.serialize_pem());
            Identity::from_pem(
                pin.cert.der().clone(),
                key.cert.pem().as_bytes(),
                private.as_bytes(),
            )
            .unwrap()
        };
        let saved = identity(&owner, &client);
        let fingerprint = saved.pinned_host_fingerprint();
        assert!(PAIRING.set((host_id, saved)).is_ok());
        let valid = identity(&client, &owner).server_config();
        let wrong = identity(&client, &other).server_config();
        (valid, wrong, fingerprint)
    }
}

type StoredIdentity = (CertificateDer<'static>, Vec<u8>, Zeroizing<Vec<u8>>);

#[cfg(windows)]
pub(crate) const SETTINGS_PATH: &str = r"Software\Moonlight Game Streaming Project\Moonlight";

#[cfg(windows)]
pub(crate) fn remembered_paired_host(
    address: &crate::devices::Endpoint,
) -> Result<Option<uuid::Uuid>, String> {
    registry::remembered_paired_host(address)
}

#[cfg(windows)]
pub(crate) fn paired_host_fingerprint(host_id: &str) -> Result<[u8; 32], String> {
    Identity::read(host_id).map(|identity| identity.pinned_host_fingerprint())
}

#[cfg(windows)]
pub(crate) struct InviteCredentials {
    pub pin: Option<CertificateDer<'static>>,
    pub certificate: Vec<u8>,
    pub private_key: Zeroizing<Vec<u8>>,
}

#[cfg(windows)]
pub(crate) fn invite_credentials(
    host_id: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<InviteCredentials, String> {
    registry::read_invite(host_id, cancelled)
}

#[cfg(all(windows, test))]
pub(crate) fn synthetic_credentials() -> Result<InviteCredentials, String> {
    registry::generate_identity()
}

#[cfg(windows)]
mod registry {
    use super::*;
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        ptr,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_KEY_DELETED, ERROR_NO_MORE_ITEMS,
            ERROR_SUCCESS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
        },
        System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW,
            RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE,
            REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ,
        },
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    };

    const MAX_VALUE_BYTES: u32 = 128 * 1024;
    const UNPAIRED: RegistryError =
        RegistryError::Data("本机尚未完成该主机的设备授权，请先连接并完成设备授权后重试。");

    pub(super) fn remembered_paired_host(
        address: &crate::devices::Endpoint,
    ) -> Result<Option<uuid::Uuid>, String> {
        let host = address.host.split('%').next().unwrap_or(&address.host);
        // The local aliases used by P2P leases can be allocated to other Hosts later.
        if host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback() || ip.is_unspecified())
        {
            return Ok(None);
        }
        for attempt in 0..3 {
            match read_remembered_endpoint(address) {
                Err(RegistryError::Status(ERROR_KEY_DELETED)) if attempt < 2 => {
                    thread::sleep(Duration::from_millis(20));
                }
                result => return result.map_err(RegistryError::message),
            }
        }
        unreachable!()
    }

    fn read_remembered_endpoint(
        address: &crate::devices::Endpoint,
    ) -> Result<Option<uuid::Uuid>, RegistryError> {
        let Some(settings) = Key::open(HKEY_CURRENT_USER, &wide(SETTINGS_PATH))? else {
            return Ok(None);
        };
        let Some(hosts) = paired_hosts(&settings)? else {
            return Ok(None);
        };
        let mut matching = Vec::new();
        for index in 0.. {
            let Some(name) = hosts.child_name(index)? else {
                break;
            };
            let row = Key::open(hosts.0, &name)?.ok_or(RegistryError::Status(ERROR_KEY_DELETED))?;
            let Some(name) = row.get("manualaddress")? else {
                continue;
            };
            if !name.eq_ignore_ascii_case(address.host.as_bytes()) {
                continue;
            }
            let port = row.port("manualport")?;
            if port.is_some_and(|port| port != address.port) {
                continue;
            }
            let id = row
                .get("uuid")?
                .as_ref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|id| id.parse::<uuid::Uuid>().ok())
                .filter(|id| !id.is_nil());
            let has_pin = row
                .get("srvcert")?
                .is_some_and(|pem| certificates(unwrap_pem(&pem)).is_ok());
            matching.push((port, id.filter(|_| has_pin)));
        }
        Ok(unique_endpoint_binding(address.port, matching))
    }

    fn unique_endpoint_binding(
        expected_port: u16,
        rows: impl IntoIterator<Item = (Option<u16>, Option<uuid::Uuid>)>,
    ) -> Option<uuid::Uuid> {
        let mut found = None;
        for (port, stored) in rows {
            if port? != expected_port {
                continue;
            }
            let id = stored?;
            if found.replace(id).is_some() {
                return None;
            }
        }
        found
    }

    fn paired_hosts(settings: &Key) -> Result<Option<Key>, RegistryError> {
        match settings.subkey("hostsbackup")? {
            Some(backup) => Ok(Some(backup)),
            None => settings.subkey("hosts"),
        }
    }

    pub(super) fn read(host_id: &str) -> Result<StoredIdentity, String> {
        for attempt in 0..3 {
            match read_once(host_id, true) {
                Err(RegistryError::Status(ERROR_KEY_DELETED)) if attempt < 2 => {
                    thread::sleep(Duration::from_millis(20))
                }
                result => {
                    let identity = result
                        .map_err(RegistryError::message)?
                        .ok_or_else(|| UNPAIRED.message())?;
                    return Ok((
                        identity.pin.ok_or_else(|| UNPAIRED.message())?,
                        identity.certificate,
                        identity.private_key,
                    ));
                }
            }
        }
        unreachable!()
    }

    pub(super) fn read_invite(
        host_id: &str,
        cancelled: &AtomicBool,
    ) -> Result<InviteCredentials, String> {
        for attempt in 0..3 {
            match read_once(host_id, false) {
                Ok(Some(identity)) => return Ok(identity),
                Ok(None) => break,
                Err(RegistryError::Status(ERROR_KEY_DELETED)) if attempt < 2 => {
                    thread::sleep(Duration::from_millis(20))
                }
                Err(error) => return Err(error.message()),
            }
        }
        let _guard = IdentityMutex::lock(cancelled)?;
        if let Some(identity) = read_once(host_id, false).map_err(RegistryError::message)? {
            return Ok(identity);
        }
        let identity = generate_identity()?;
        if cancelled.load(Ordering::Acquire) {
            return Err("操作已取消。".into());
        }
        Key::create(HKEY_CURRENT_USER, &wide(SETTINGS_PATH))
            .and_then(|settings| settings.write_identity(&identity))
            .map_err(RegistryError::message)?;
        Ok(identity)
    }

    struct IdentityMutex(HANDLE);

    impl IdentityMutex {
        fn lock(cancelled: &AtomicBool) -> Result<Self, String> {
            let name = wide(r"Local\ATIPiuLabs.PiuLink.GameStreamIdentity");
            let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err("无法锁定本地串流身份。".into());
            }
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline && !cancelled.load(Ordering::Acquire) {
                match unsafe { WaitForSingleObject(handle, 50) } {
                    WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Self(handle)),
                    WAIT_TIMEOUT => {}
                    _ => break,
                }
            }
            unsafe { CloseHandle(handle) };
            Err("未能取得本地串流身份锁，请重试。".into())
        }
    }

    impl Drop for IdentityMutex {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0);
                CloseHandle(self.0);
            }
        }
    }

    pub(super) fn generate_identity() -> Result<InviteCredentials, String> {
        let generated = generate_client_identity(None, None)?;
        Ok(InviteCredentials {
            pin: None,
            certificate: generated.cert_pem,
            private_key: generated.pkcs8_pem,
        })
    }

    #[derive(Debug)]
    enum RegistryError {
        Status(WIN32_ERROR),
        Data(&'static str),
    }

    impl RegistryError {
        fn message(self) -> String {
            match self {
                Self::Data(message) => message.into(),
                Self::Status(ERROR_KEY_DELETED) => "本地配对记录正在更新，请重试。".into(),
                Self::Status(code) => format!("读取本地配对记录失败（{code}）。"),
            }
        }
    }

    fn read_once(
        host_id: &str,
        require_pin: bool,
    ) -> Result<Option<InviteCredentials>, RegistryError> {
        let Some(settings) = Key::open(HKEY_CURRENT_USER, &wide(SETTINGS_PATH))? else {
            return Ok(None);
        };
        let hosts = paired_hosts(&settings)?;
        let mut pin = None;
        if let Some(hosts) = hosts {
            for index in 0.. {
                let Some(name) = hosts.child_name(index)? else {
                    break;
                };
                let host =
                    Key::open(hosts.0, &name)?.ok_or(RegistryError::Status(ERROR_KEY_DELETED))?;
                let Some(uuid) = host.get("uuid")? else {
                    continue;
                };
                if !uuid.eq_ignore_ascii_case(host_id.as_bytes()) {
                    continue;
                }
                let Some(pem) = host.get("srvcert")? else {
                    continue;
                };
                let pem = unwrap_pem(&pem);
                if pem.is_empty() {
                    continue;
                }
                let certificate = certificates(pem)
                    .map_err(|_| RegistryError::Data("已配对的 Host 证书无效，请重新配对。"))?
                    .remove(0);
                if pin
                    .as_ref()
                    .is_some_and(|previous| previous != &certificate)
                {
                    return Err(RegistryError::Data(
                        "该 Host 存在冲突的证书记录，请清理并重新配对。",
                    ));
                }
                pin = Some(certificate);
            }
        }
        if require_pin && pin.is_none() {
            return Err(UNPAIRED);
        }
        let certificate = settings.get("certificate")?;
        let secret = settings.get("key")?;
        match (certificate, secret) {
            (Some(certificate), Some(secret)) => Ok(Some(InviteCredentials {
                pin,
                certificate: unwrap_pem(&certificate).to_vec(),
                private_key: Zeroizing::new(unwrap_pem(&secret).to_vec()),
            })),
            (None, None) if pin.is_none() => Ok(None),
            _ => Err(RegistryError::Data(
                "本地串流身份不完整。请检查已有配对记录。",
            )),
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn unwrap_pem(bytes: &[u8]) -> &[u8] {
        bytes
            .strip_prefix(b"@ByteArray(")
            .and_then(|bytes| bytes.strip_suffix(b")"))
            .unwrap_or(bytes)
    }

    struct Key(HKEY);

    impl Key {
        fn create(root: HKEY, path: &[u16]) -> Result<Self, RegistryError> {
            let mut handle = ptr::null_mut();
            let result = unsafe {
                RegCreateKeyExW(
                    root,
                    path.as_ptr(),
                    0,
                    ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    ptr::null(),
                    &mut handle,
                    ptr::null_mut(),
                )
            };
            if result == ERROR_SUCCESS {
                Ok(Self(handle))
            } else {
                Err(RegistryError::Status(result))
            }
        }

        fn write_identity(&self, identity: &InviteCredentials) -> Result<(), RegistryError> {
            if self.get("certificate")?.is_some() || self.get("key")?.is_some() {
                return Err(RegistryError::Data("本地串流身份正在更新，请重试。"));
            }
            let serialize = |pem: &[u8]| -> Result<Zeroizing<Vec<u8>>, RegistryError> {
                let pem = std::str::from_utf8(pem)
                    .map_err(|_| RegistryError::Data("本机串流证书编码无效。"))?;
                // QSettings stores a printable QByteArray as a Windows string.
                let value = Zeroizing::new(format!("@ByteArray({pem})"));
                Ok(Zeroizing::new(
                    value
                        .encode_utf16()
                        .chain([0])
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<_>>(),
                ))
            };
            let private_data = serialize(&identity.private_key)?;
            let certificate_data = serialize(&identity.certificate)?;
            let write = |name: &[u16], data: &[u8]| unsafe {
                RegSetValueExW(
                    self.0,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr(),
                    data.len() as u32,
                )
            };
            let private = wide("key");
            let result = write(&private, &private_data);
            if result != ERROR_SUCCESS {
                return Err(RegistryError::Status(result));
            }
            let result = write(&wide("certificate"), &certificate_data);
            if result != ERROR_SUCCESS {
                unsafe { RegDeleteValueW(self.0, private.as_ptr()) };
                return Err(RegistryError::Status(result));
            }
            Ok(())
        }

        fn open(root: HKEY, path: &[u16]) -> Result<Option<Self>, RegistryError> {
            let mut handle = ptr::null_mut();
            let result = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut handle) };
            match result {
                ERROR_SUCCESS => Ok(Some(Self(handle))),
                ERROR_FILE_NOT_FOUND => Ok(None),
                code => Err(RegistryError::Status(code)),
            }
        }

        fn subkey(&self, name: &str) -> Result<Option<Self>, RegistryError> {
            Self::open(self.0, &wide(name))
        }

        fn child_name(&self, index: u32) -> Result<Option<Vec<u16>>, RegistryError> {
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            let result = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &mut length,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            match result {
                ERROR_SUCCESS => Ok(Some(name[..=length as usize].to_vec())),
                ERROR_NO_MORE_ITEMS => Ok(None),
                code => Err(RegistryError::Status(code)),
            }
        }

        fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, RegistryError> {
            let Some((kind, mut bytes)) = self.raw(name)? else {
                return Ok(None);
            };
            match kind {
                REG_BINARY => {
                    while bytes.last() == Some(&0) {
                        bytes.pop();
                    }
                    Ok(Some(bytes))
                }
                REG_SZ => decode_registry_text(&bytes)
                    .map(|text| Some(Zeroizing::new(text.into_bytes())))
                    .ok_or(RegistryError::Data("本地配对记录的文本编码无效。")),
                _ => Err(RegistryError::Data("本地配对记录的格式不受支持。")),
            }
        }

        fn port(&self, name: &str) -> Result<Option<u16>, RegistryError> {
            Ok(self.raw(name)?.and_then(|(kind, bytes)| {
                let value = match kind {
                    REG_DWORD => bytes
                        .as_slice()
                        .try_into()
                        .ok()
                        .map(u32::from_le_bytes)
                        .map(u64::from),
                    REG_QWORD => bytes.as_slice().try_into().ok().map(u64::from_le_bytes),
                    REG_SZ => decode_registry_text(&bytes).and_then(|text| text.parse().ok()),
                    _ => None,
                };
                value
                    .and_then(|port| u16::try_from(port).ok())
                    .filter(|port| *port != 0)
            }))
        }

        fn raw(&self, name: &str) -> Result<Option<(u32, Zeroizing<Vec<u8>>)>, RegistryError> {
            let name = wide(name);
            let mut length = 0;
            let mut kind = 0;
            let result = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    ptr::null_mut(),
                    &mut length,
                )
            };
            match result {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_SUCCESS => {}
                code => return Err(RegistryError::Status(code)),
            }
            if length > MAX_VALUE_BYTES {
                return Err(RegistryError::Data("本地配对记录的格式不受支持。"));
            }
            let mut bytes = Zeroizing::new(vec![0u8; length as usize]);
            let result = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    bytes.as_mut_ptr(),
                    &mut length,
                )
            };
            if result != ERROR_SUCCESS {
                return Err(RegistryError::Status(result));
            }
            bytes.truncate(length as usize);
            Ok(Some((kind, bytes)))
        }
    }

    fn decode_registry_text(bytes: &[u8]) -> Option<String> {
        if bytes.len() % 2 != 0 {
            return None;
        }
        char::decode_utf16(
            bytes
                .chunks_exact(2)
                .map(|byte| u16::from_le_bytes([byte[0], byte[1]]))
                .take_while(|code| *code != 0),
        )
        .collect::<Result<_, _>>()
        .ok()
    }

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    #[cfg(test)]
    mod endpoint_tests {
        use super::*;

        #[test]
        fn permits_only_one_paired_record_for_the_exact_known_port() {
            let first = uuid::Uuid::new_v4();
            let second = uuid::Uuid::new_v4();
            assert_eq!(
                unique_endpoint_binding(
                    48000,
                    [(Some(47989), Some(first)), (Some(48000), Some(second))]
                ),
                Some(second)
            );
            assert_eq!(
                unique_endpoint_binding(
                    48000,
                    [(Some(48000), Some(first)), (Some(48000), Some(second))]
                ),
                None
            );
            assert_eq!(
                unique_endpoint_binding(48000, [(None, Some(first)), (Some(48000), Some(second))]),
                None
            );
            assert_eq!(unique_endpoint_binding(48000, [(Some(48000), None)]), None);
        }
    }
}

#[cfg(not(windows))]
mod registry {
    use super::*;

    pub(super) fn read(_host_id: &str) -> Result<StoredIdentity, String> {
        Err("本地配对证书读取需要 Windows。".into())
    }
}
