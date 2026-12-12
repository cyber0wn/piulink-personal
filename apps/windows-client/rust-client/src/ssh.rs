//! Explicit, authenticated SSH sessions and SFTP channels for saved devices.

use russh::{
    client,
    keys::{
        key::PrivateKeyWithHashAlg, Algorithm, HashAlg, PrivateKey, PublicKey,
        PublicKeyOrCertificate,
    },
    Channel, ChannelMsg, Disconnect, Preferred,
};
use russh_sftp::{
    client::{fs::File as RemoteFile, SftpSession},
    protocol::OpenFlags,
};
use std::{
    fmt,
    future::Future,
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[cfg(windows)]
#[path = "ssh/browser.rs"]
mod browser;
#[cfg(windows)]
#[path = "ssh/store.rs"]
mod store;
#[cfg(windows)]
pub use browser::{Directory, Entry, EntryKind};
#[cfg(windows)]
pub use store::Store;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_KEY_SIZE: usize = 16 * 1024;
const MAX_PATH_SIZE: usize = 4 * 1024;
const MAX_INPUT_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Profile {
    host: String,
    port: u16,
    user: String,
}

impl Profile {
    pub fn new(host: &str, port: u16, user: &str) -> Result<Self, Error> {
        let user = user.trim();
        if port == 0 || user.is_empty() || user.len() > 256 || user.chars().any(unsafe_label) {
            return Err(Error::InvalidProfile);
        }
        let host = normalize_host(host.trim()).ok_or(Error::InvalidProfile)?;
        Ok(Self {
            host,
            port,
            user: user.to_owned(),
        })
    }

    pub fn endpoint(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn user(&self) -> &str {
        &self.user
    }
}

fn unsafe_label(value: char) -> bool {
    value.is_control()
        || matches!(value, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn normalize_host(host: &str) -> Option<String> {
    let host = match (host.strip_prefix('['), host.ends_with(']')) {
        (Some(bracketed), true) => bracketed.strip_suffix(']')?,
        (None, false) => host,
        _ => return None,
    };
    if let Ok(address) = host.parse::<IpAddr>() {
        return Some(address.to_canonical().to_string());
    }
    let (name, root) = host
        .strip_suffix('.')
        .map_or((host, ""), |host| (host, "."));
    if name.is_empty()
        || name.len() > 253
        || name.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|part| part.is_ascii_alphanumeric() || part == b'-')
        })
    {
        return None;
    }
    Some(format!("{}{root}", name.to_ascii_lowercase()))
}

/// The exact public key for a single hostname and port. The pin contains no credentials.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostKeyPin {
    endpoint: String,
    key: Vec<u8>,
    fingerprint: String,
}

impl HostKeyPin {
    pub fn from_saved(profile: &Profile, key: &[u8]) -> Result<Self, Error> {
        if key.is_empty() || key.len() > MAX_KEY_SIZE {
            return Err(Error::InvalidPin);
        }
        let decoded = PublicKey::from_bytes(key).map_err(|_| Error::InvalidPin)?;
        let pin = Self::from_key(profile.endpoint(), &decoded).ok_or(Error::InvalidPin)?;
        if pin.key != key {
            return Err(Error::InvalidPin);
        }
        Ok(pin)
    }

    fn from_key(endpoint: String, key: &PublicKey) -> Option<Self> {
        let bytes = key.to_bytes().ok()?;
        (bytes.len() <= MAX_KEY_SIZE).then(|| Self {
            endpoint,
            key: bytes,
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn public_key_bytes(&self) -> &[u8] {
        &self.key
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    InvalidProfile,
    InvalidIdentity,
    InvalidPin,
    InvalidPath,
    DirectoryLimit,
    Storage,
    TrustRequired(HostKeyPin),
    HostKeyChanged { expected: String, presented: String },
    UnsupportedHostKey,
    AuthenticationRejected,
    Cancelled,
    TimedOut,
    Connection,
    ChannelRejected,
    Sftp,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidProfile => "请输入有效的 SSH 地址、端口和用户名。",
            Self::InvalidIdentity => "无法读取 SSH 设备密钥。",
            Self::InvalidPin => "保存的 SSH 主机密钥无效。",
            Self::InvalidPath => "SFTP 路径无效。",
            Self::DirectoryLimit => "目录项目过多。请输入更具体的远端目录。",
            Self::Storage => "无法读取或保存本机 SSH 设置。",
            Self::TrustRequired(_) => "请先核对 SSH 主机密钥指纹。",
            Self::HostKeyChanged { .. } => "SSH 主机密钥已改变。请通过可信渠道核对后重新设置。",
            Self::UnsupportedHostKey => "主机采用的 SSH 密钥类型暂不支持。",
            Self::AuthenticationRejected => "SSH 主机拒绝了设备密钥登录。",
            Self::Cancelled => "已取消 SSH 操作。",
            Self::TimedOut => "等待 SSH 主机响应超时。",
            Self::Connection => "无法建立 SSH 连接。",
            Self::ChannelRejected => "SSH 主机没有打开请求的通道。",
            Self::Sftp => "SFTP 操作失败。",
        })
    }
}

impl std::error::Error for Error {}

/// A device key supplied by the caller. Private material is never exposed in diagnostics.
pub struct Identity(Arc<PrivateKey>);

impl Identity {
    pub fn from_openssh(private_key: &str, passphrase: Option<&str>) -> Result<Self, Error> {
        if private_key.is_empty() || private_key.len() > 64 * 1024 {
            return Err(Error::InvalidIdentity);
        }
        let key = russh::keys::decode_secret_key(private_key, passphrase)
            .map_err(|_| Error::InvalidIdentity)?;
        Self::from_key(key)
    }

    fn from_key(key: PrivateKey) -> Result<Self, Error> {
        if !matches!(
            key.algorithm(),
            Algorithm::Ed25519 | Algorithm::Rsa { .. } | Algorithm::Ecdsa { .. }
        ) || key.is_encrypted()
        {
            return Err(Error::InvalidIdentity);
        }
        Ok(Self(Arc::new(key)))
    }

    pub fn public_key(&self) -> Result<String, Error> {
        self.0
            .public_key()
            .to_openssh()
            .map_err(|_| Error::InvalidIdentity)
    }
}

struct TrustCheck {
    endpoint: String,
    pin: Option<HostKeyPin>,
    denied: Arc<Mutex<Option<Error>>>,
}

impl client::Handler for TrustCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        candidate: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let observed = if let PublicKeyOrCertificate::PublicKey { key, hash_alg } = candidate {
            match key.algorithm() {
                Algorithm::Ed25519 | Algorithm::Ecdsa { .. } => {
                    HostKeyPin::from_key(self.endpoint.clone(), key)
                }
                Algorithm::Rsa { .. } if hash_alg.is_some() => {
                    HostKeyPin::from_key(self.endpoint.clone(), key)
                }
                _ => None,
            }
        } else {
            None
        };
        let denied = match (observed, &self.pin) {
            (Some(observed), Some(trusted)) if observed == *trusted => return Ok(true),
            (Some(observed), Some(trusted)) => Error::HostKeyChanged {
                expected: trusted.fingerprint.clone(),
                presented: observed.fingerprint,
            },
            (Some(observed), None) => Error::TrustRequired(observed),
            (None, _) => Error::UnsupportedHostKey,
        };
        if let Ok(mut failure) = self.denied.lock() {
            *failure = Some(denied);
        }
        Ok(false)
    }
}

pub struct Session(client::Handle<TrustCheck>);

impl Session {
    /// With no pin, observe the key and deliberately stop before sending credentials.
    pub async fn connect(
        profile: &Profile,
        pin: Option<&HostKeyPin>,
        identity: &Identity,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        let endpoint = profile.endpoint();
        if pin.is_some_and(|value| value.endpoint != endpoint) {
            return Err(Error::InvalidPin);
        }
        let mut preferred = Preferred::default();
        preferred
            .key
            .to_mut()
            .retain(|key| !matches!(key, Algorithm::Rsa { hash: None } | Algorithm::Dsa));
        let config = client::Config {
            preferred,
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 3,
            nodelay: true,
            ..Default::default()
        };
        let denied = Arc::new(Mutex::new(None));
        let check = TrustCheck {
            endpoint,
            pin: pin.cloned(),
            denied: denied.clone(),
        };
        let result = wait(
            cancel,
            Some(CONNECT_TIMEOUT),
            client::connect(
                Arc::new(config),
                (profile.host.as_str(), profile.port),
                check,
            ),
        )
        .await?;
        let mut session = result.map_err(|_| {
            denied
                .lock()
                .ok()
                .and_then(|mut error| error.take())
                .unwrap_or(Error::Connection)
        })?;
        let authenticated = wait(cancel, Some(CONNECT_TIMEOUT), async {
            let hash = if matches!(identity.0.algorithm(), Algorithm::Rsa { .. }) {
                session
                    .best_supported_rsa_hash()
                    .await?
                    .flatten()
                    .or(Some(HashAlg::Sha256))
            } else {
                None
            };
            session
                .authenticate_publickey(
                    profile.user.clone(),
                    PrivateKeyWithHashAlg::new(identity.0.clone(), hash),
                )
                .await
        })
        .await?
        .map_err(|_| Error::Connection)?;
        if !authenticated.success() {
            return Err(Error::AuthenticationRejected);
        }
        Ok(Self(session))
    }

    pub async fn open_terminal(
        &self,
        columns: u32,
        rows: u32,
        cancel: &AtomicBool,
    ) -> Result<Terminal, Error> {
        let mut channel = self.channel(cancel).await?;
        let (columns, rows) = terminal_size(columns, rows);
        request(
            cancel,
            channel.request_pty(true, "xterm-256color", columns, rows, 0, 0, &[]),
        )
        .await?;
        channel_ready(cancel, &mut channel).await?;
        request(cancel, channel.request_shell(true)).await?;
        channel_ready(cancel, &mut channel).await?;
        Ok(Terminal(channel))
    }

    pub async fn open_sftp(&self, cancel: &AtomicBool) -> Result<Sftp, Error> {
        let channel = self.sftp_channel(cancel).await?;
        let sftp = wait(
            cancel,
            Some(REQUEST_TIMEOUT),
            SftpSession::new(channel.into_stream()),
        )
        .await?
        .map_err(|_| Error::Sftp)?;
        Ok(Sftp(sftp))
    }

    async fn sftp_channel(&self, cancel: &AtomicBool) -> Result<Channel<client::Msg>, Error> {
        let mut channel = self.channel(cancel).await?;
        request(cancel, channel.request_subsystem(true, "sftp")).await?;
        channel_ready(cancel, &mut channel).await?;
        Ok(channel)
    }

    pub async fn close(self, cancel: &AtomicBool) -> Result<(), Error> {
        request(cancel, self.0.disconnect(Disconnect::ByApplication, "", "")).await
    }

    async fn channel(&self, cancel: &AtomicBool) -> Result<Channel<client::Msg>, Error> {
        request(cancel, self.0.channel_open_session()).await
    }
}

pub struct Terminal(Channel<client::Msg>);

#[derive(Debug, Eq, PartialEq)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    ErrorOutput(Vec<u8>),
    Exit(u32),
    Closed,
}

impl Terminal {
    pub async fn send(&self, input: &[u8], cancel: &AtomicBool) -> Result<(), Error> {
        for chunk in input.chunks(MAX_INPUT_SIZE) {
            request(cancel, self.0.data_bytes(chunk.to_vec())).await?;
        }
        Ok(())
    }

    pub async fn read(&mut self, cancel: &AtomicBool) -> Result<TerminalEvent, Error> {
        loop {
            match wait(cancel, None, self.0.wait()).await? {
                Some(ChannelMsg::Data { data }) => return Ok(TerminalEvent::Output(data.to_vec())),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                    return Ok(TerminalEvent::ErrorOutput(data.to_vec()))
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    return Ok(TerminalEvent::Exit(exit_status))
                }
                None | Some(ChannelMsg::Close) => return Ok(TerminalEvent::Closed),
                _ => {}
            }
        }
    }

    pub async fn resize(&self, columns: u32, rows: u32, cancel: &AtomicBool) -> Result<(), Error> {
        let (columns, rows) = terminal_size(columns, rows);
        request(cancel, self.0.window_change(columns, rows, 0, 0)).await
    }

    pub async fn close(self, cancel: &AtomicBool) -> Result<(), Error> {
        request(cancel, self.0.close()).await
    }
}

fn terminal_size(columns: u32, rows: u32) -> (u32, u32) {
    (columns.clamp(2, 500), rows.clamp(2, 300))
}

/// Binary-safe files on the authenticated session. Callers own local file selection.
pub struct Sftp(SftpSession);

impl Sftp {
    pub async fn open_read(&self, path: &str, cancel: &AtomicBool) -> Result<RemoteFile, Error> {
        path_for_sftp(path)?;
        wait(cancel, Some(REQUEST_TIMEOUT), self.0.open(path))
            .await?
            .map_err(|_| Error::Sftp)
    }

    pub async fn create_new(&self, path: &str, cancel: &AtomicBool) -> Result<RemoteFile, Error> {
        path_for_sftp(path)?;
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        wait(
            cancel,
            Some(REQUEST_TIMEOUT),
            self.0.open_with_flags(path, flags),
        )
        .await?
        .map_err(|_| Error::Sftp)
    }

    pub async fn close(self, cancel: &AtomicBool) -> Result<(), Error> {
        wait(cancel, Some(REQUEST_TIMEOUT), self.0.close())
            .await?
            .map_err(|_| Error::Sftp)
    }
}

fn path_for_sftp(path: &str) -> Result<(), Error> {
    if path.is_empty() || path.len() > MAX_PATH_SIZE || path.contains('\0') {
        return Err(Error::InvalidPath);
    }
    Ok(())
}

async fn channel_ready(
    cancel: &AtomicBool,
    channel: &mut Channel<client::Msg>,
) -> Result<(), Error> {
    wait(cancel, Some(REQUEST_TIMEOUT), async {
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Success => return Ok(()),
                ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::Eof => break,
                _ => {}
            }
        }
        Err(Error::ChannelRejected)
    })
    .await?
}

async fn request<T>(
    cancel: &AtomicBool,
    future: impl Future<Output = Result<T, russh::Error>>,
) -> Result<T, Error> {
    wait(cancel, Some(REQUEST_TIMEOUT), future)
        .await?
        .map_err(|_| Error::ChannelRejected)
}

async fn wait<F: Future>(
    cancel: &AtomicBool,
    deadline: Option<Duration>,
    future: F,
) -> Result<F::Output, Error> {
    tokio::select! {
        biased;
        _ = async {
            while !cancel.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        } => Err(Error::Cancelled),
        result = async {
            match deadline {
                Some(time) => tokio::time::timeout(time, future).await.map_err(|_| Error::TimedOut),
                None => Ok(future.await),
            }
        } => result,
    }
}

#[cfg(test)]
#[path = "ssh/tests.rs"]
mod tests;
