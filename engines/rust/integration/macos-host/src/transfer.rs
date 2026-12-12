//! The paired TLS-v2 file transport shared with the Windows and mobile endpoints.
use crate::{enrollment_transport::local_route, listener::HostAddress, network};
use anyhow::{anyhow, bail, ensure, Context, Result};
use piulink_file_transfer::{
    pack_directory, unpack_directory_with_commit, validate_directory_name, MAX_DIRECTORY_BYTES,
};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    server::{
        danger::{ClientCertVerified, ClientCertVerifier},
        NoServerSessionStorage,
    },
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, ServerConnection, SignatureScheme, StreamOwned,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::{Builder as TempBuilder, NamedTempFile};
use zeroize::Zeroizing;

pub(crate) const PORT: u16 = 48012;
const MAGIC: &[u8; 8] = b"PIULINK1";
const DIRECTORY_MAGIC: &[u8; 8] = b"PIUDIR01";
const MAX_BYTES: u64 = 2_147_483_648;
const BUFFER: usize = 65_536;
const CONNECT: Duration = Duration::from_secs(4);
const HANDSHAKE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(120);
const ACK: Duration = Duration::from_secs(180);
const DIRECTORY_ACK: Duration = Duration::from_secs(15 * 60);
const TOTAL: Duration = Duration::from_secs(3600);
const POLL: Duration = Duration::from_millis(200);

pub(crate) struct TransferIdentity {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl TransferIdentity {
    pub(crate) fn load(profile: &Path) -> Result<Self> {
        Self::load_files(&profile.join("host.pem"), &profile.join("host-key.pem"))
    }

    pub(crate) fn load_files(certificate: &Path, key: &Path) -> Result<Self> {
        let certificate = crate::identity::certificate(&fs::read(certificate)?)?;
        let pem = Zeroizing::new(fs::read(key)?);
        let key =
            rustls_pemfile::private_key(&mut pem.as_slice())?.context("missing transfer key")?;
        Ok(Self { certificate, key })
    }

    fn client_config(&self, fingerprint: [u8; 32]) -> Result<Arc<ClientConfig>> {
        let provider = Arc::new(ring::default_provider());
        let verifier = Arc::new(PinnedPeer {
            fingerprint,
            algorithms: provider.signature_verification_algorithms,
        });
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![self.certificate.clone()], self.key.clone_key())?;
        config.resumption = rustls::client::Resumption::disabled();
        Ok(Arc::new(config))
    }
}

#[derive(Debug)]
struct PinnedPeer {
    fingerprint: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedPeer {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _chain: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if <[u8; 32]>::from(Sha256::digest(cert.as_ref())) != self.fingerprint {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signed, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[derive(Debug)]
struct PairedFilePeers {
    certificates: Vec<CertificateDer<'static>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for PairedFilePeers {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _chain: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        if !self
            .certificates
            .iter()
            .any(|paired| paired.as_ref() == cert.as_ref())
        {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, signed, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

struct TransferSocket<'a> {
    stream: TcpStream,
    canceled: &'a AtomicBool,
    route_closed: Option<&'a AtomicBool>,
    total: Instant,
    operation: Instant,
}

impl<'a> TransferSocket<'a> {
    fn new(
        stream: TcpStream,
        canceled: &'a AtomicBool,
        route_closed: Option<&'a AtomicBool>,
        total: Instant,
    ) -> Result<Self> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        let _ = socket2::SockRef::from(&stream).set_keepalive(true);
        Ok(Self {
            stream,
            canceled,
            route_closed,
            total,
            operation: Instant::now() + HANDSHAKE,
        })
    }

    fn deadline(&mut self, duration: Duration) {
        self.operation = Instant::now() + duration;
    }

    fn timeout(&self) -> io::Result<Duration> {
        check_active(self.canceled, self.total.min(self.operation))?;
        if self
            .route_closed
            .is_some_and(|closed| closed.load(Ordering::Acquire))
        {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "file tunnel closed",
            ));
        }
        Ok(self
            .total
            .min(self.operation)
            .saturating_duration_since(Instant::now())
            .min(POLL)
            .max(Duration::from_millis(1)))
    }

    fn retry(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        )
    }
}

impl Read for TransferSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.stream.set_read_timeout(Some(self.timeout()?))?;
            match self.stream.read(bytes) {
                Err(error) if Self::retry(&error) => (),
                result => return result,
            }
        }
    }
}

impl Write for TransferSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.stream.set_write_timeout(Some(self.timeout()?))?;
            match self.stream.write(bytes) {
                Err(error) if Self::retry(&error) => (),
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn check_active(canceled: &AtomicBool, deadline: Instant) -> io::Result<()> {
    if canceled.load(Ordering::Acquire) {
        return Err(io::Error::other("file transfer canceled"));
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "file transfer timed out",
        ));
    }
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum PayloadKind {
    File,
    Directory,
}

impl PayloadKind {
    fn magic(self) -> &'static [u8; 8] {
        match self {
            Self::File => MAGIC,
            Self::Directory => DIRECTORY_MAGIC,
        }
    }

    fn valid_length(self, size: u64) -> bool {
        match self {
            Self::File => size <= MAX_BYTES,
            Self::Directory => (9..=MAX_DIRECTORY_BYTES).contains(&size),
        }
    }
}

#[derive(Debug, Copy, Clone)]
struct Header {
    kind: PayloadKind,
    device: usize,
    token: usize,
    name: usize,
    size: u64,
}

impl Header {
    fn from_lengths(
        kind: PayloadKind,
        device: usize,
        token: usize,
        name: usize,
        size: u64,
    ) -> Result<Self> {
        ensure!(
            (8..=128).contains(&device)
                && (32..=128).contains(&token)
                && (1..=512).contains(&name)
                && kind.valid_length(size),
            "invalid file transfer header"
        );
        Ok(Self {
            kind,
            device,
            token,
            name,
            size,
        })
    }

    fn read(reader: &mut impl Read) -> Result<Self> {
        let mut wire = [0; 22];
        reader.read_exact(&mut wire)?;
        let kind = match &wire[..8] {
            magic if magic == MAGIC => PayloadKind::File,
            magic if magic == DIRECTORY_MAGIC => PayloadKind::Directory,
            _ => bail!("invalid file transfer protocol"),
        };
        let length =
            |offset: usize| usize::from(u16::from_be_bytes([wire[offset], wire[offset + 1]]));
        Self::from_lengths(
            kind,
            length(8),
            length(10),
            length(12),
            u64::from_be_bytes(wire[14..].try_into()?),
        )
    }

    fn encode(self) -> [u8; 22] {
        let mut wire = [0; 22];
        wire[..8].copy_from_slice(self.kind.magic());
        wire[8..10].copy_from_slice(&(self.device as u16).to_be_bytes());
        wire[10..12].copy_from_slice(&(self.token as u16).to_be_bytes());
        wire[12..14].copy_from_slice(&(self.name as u16).to_be_bytes());
        wire[14..22].copy_from_slice(&self.size.to_be_bytes());
        wire
    }
}

pub(crate) struct SendEndpoint {
    address: SocketAddr,
    route_closed: Option<Arc<AtomicBool>>,
}

impl SendEndpoint {
    pub(crate) fn lan(address: SocketAddr) -> Self {
        Self {
            address,
            route_closed: None,
        }
    }

    pub(crate) fn tunnel(port: u16, route_closed: Arc<AtomicBool>) -> Self {
        Self {
            address: SocketAddr::from(([127, 0, 0, 1], port)),
            route_closed: Some(route_closed),
        }
    }
}

pub(crate) struct SendTarget<'a> {
    pub endpoints: &'a [SendEndpoint],
    pub fingerprint: [u8; 32],
    pub device_id: &'a str,
    pub token: &'a str,
}

pub(crate) fn send_file(
    path: &Path,
    target: SendTarget<'_>,
    identity: &TransferIdentity,
    is_still_paired: impl Fn(&[u8]) -> bool,
    canceled: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> Result<()> {
    let total = Instant::now() + TOTAL;
    check_active(canceled, total)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .context("cannot open selected file")?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "select a regular file");
    let name = path
        .file_name()
        .and_then(|part| part.to_str())
        .context("invalid file name")?;
    send_payload(
        file,
        name,
        PayloadKind::File,
        target,
        identity,
        is_still_paired,
        canceled,
        total,
        progress,
    )
}

#[derive(Debug)]
pub(crate) struct FolderPreparationFailed;

impl std::fmt::Display for FolderPreparationFailed {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("cannot prepare selected folder")
    }
}

impl std::error::Error for FolderPreparationFailed {}

pub(crate) fn send_directory(
    path: &Path,
    target: SendTarget<'_>,
    identity: &TransferIdentity,
    is_still_paired: impl Fn(&[u8]) -> bool,
    canceled: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> Result<()> {
    let total = Instant::now() + TOTAL;
    check_active(canceled, total)?;
    let name = path
        .file_name()
        .and_then(|part| part.to_str())
        .context(FolderPreparationFailed)?;
    validate_directory_name(name).context(FolderPreparationFailed)?;
    let scratch = TempBuilder::new()
        .prefix("piulink-folder-")
        .tempdir()
        .context(FolderPreparationFailed)?;
    let archive = scratch.path().join("directory.bin");
    pack_directory(path, &archive, || check_active(canceled, total).is_ok())
        .context(FolderPreparationFailed)?;
    let file = File::open(archive).context(FolderPreparationFailed)?;
    send_payload(
        file,
        name,
        PayloadKind::Directory,
        target,
        identity,
        is_still_paired,
        canceled,
        total,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn send_payload(
    mut file: File,
    name: &str,
    kind: PayloadKind,
    target: SendTarget<'_>,
    identity: &TransferIdentity,
    is_still_paired: impl Fn(&[u8]) -> bool,
    canceled: &AtomicBool,
    total: Instant,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let header = Header::from_lengths(
        kind,
        target.device_id.len(),
        target.token.len(),
        name.len(),
        file.metadata()?.len(),
    )?;
    let config = identity.client_config(target.fingerprint)?;
    let mut authenticated = None;
    let mut last_error = None;
    for endpoint in target.endpoints {
        check_active(canceled, total)?;
        match connect_peer(endpoint, config.clone(), canceled, total).and_then(|stream| {
            let certificate = peer_certificate(stream.conn.peer_certificates())?;
            ensure!(
                is_still_paired(certificate),
                "file transfer device is no longer paired"
            );
            Ok(stream)
        }) {
            Ok(stream) => {
                authenticated = Some(stream);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    check_active(canceled, total)?;
    let mut stream = authenticated
        .ok_or_else(|| {
            last_error.unwrap_or_else(|| anyhow!("paired device has no eligible address"))
        })
        .context("could not connect to the paired file transfer receiver")?;
    let certificate = peer_certificate(stream.conn.peer_certificates())?.to_vec();
    stream.sock.deadline(IDLE);
    stream.write_all(&header.encode())?;
    stream.write_all(target.device_id.as_bytes())?;
    stream.write_all(target.token.as_bytes())?;
    stream.write_all(name.as_bytes())?;

    let mut buffer = vec![0; BUFFER];
    let mut sent = 0;
    let mut notified = Instant::now();
    progress(0, header.size);
    while sent < header.size {
        check_active(canceled, total)?;
        let length = (header.size - sent).min(BUFFER as u64) as usize;
        let count = file.read(&mut buffer[..length])?;
        ensure!(count != 0, "selected file was truncated during transfer");
        stream.sock.deadline(IDLE);
        stream.write_all(&buffer[..count])?;
        sent += count as u64;
        if sent == header.size || notified.elapsed() >= POLL {
            ensure!(
                is_still_paired(&certificate),
                "file transfer device is no longer paired"
            );
            progress(sent, header.size);
            notified = Instant::now();
        }
    }
    stream.flush()?;
    stream.sock.deadline(if kind == PayloadKind::Directory {
        DIRECTORY_ACK
    } else {
        ACK
    });
    let mut ack = [0];
    stream
        .read_exact(&mut ack)
        .context("no save confirmation received from the paired device")?;
    ensure!(ack == [1], "the paired device could not save the file");
    Ok(())
}

fn connect_peer<'a>(
    endpoint: &'a SendEndpoint,
    config: Arc<ClientConfig>,
    canceled: &'a AtomicBool,
    total: Instant,
) -> Result<StreamOwned<ClientConnection, TransferSocket<'a>>> {
    let address = endpoint.address;
    let route_closed = endpoint.route_closed.as_deref();
    if let Some(closed) = route_closed {
        check_active(closed, total)?;
    }
    let socket = TcpStream::connect_timeout(&address, CONNECT)?;
    let local = HostAddress::from(socket.local_addr()?);
    let eligible = if route_closed.is_some() {
        local.ip().is_loopback() && address.ip().is_loopback()
    } else {
        local_route(local, HostAddress::from(address))
    };
    ensure!(eligible, "file transfer requires an authorized route");
    let mut socket = TransferSocket::new(socket, canceled, route_closed, total)?;
    let mut connection = ClientConnection::new(config, ServerName::IpAddress(address.ip().into()))?;
    while connection.is_handshaking() {
        connection.complete_io(&mut socket)?;
    }
    Ok(StreamOwned::new(connection, socket))
}

fn peer_certificate<'a>(certs: Option<&'a [CertificateDer<'static>]>) -> Result<&'a [u8]> {
    Ok(certs
        .and_then(|certs| certs.first())
        .context("missing peer certificate")?
        .as_ref())
}

type ServerTls = (Arc<ServerConfig>, Vec<CertificateDer<'static>>);

pub(crate) struct Receiver {
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    local: SocketAddr,
}

impl Receiver {
    pub(crate) fn start(
        bind: SocketAddr,
        inbox: PathBuf,
        tls: impl Fn() -> Result<ServerTls> + Send + Sync + 'static,
        authorize: impl Fn(&[u8], &str, &str) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let listener = network::listen(bind, 128).context("file transfer listener")?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = stopped.clone();
        let callbacks = Arc::new((inbox, tls, authorize));
        let worker = thread::Builder::new()
            .name("piulink-files".into())
            .spawn(move || {
                let mut clients: Vec<(HostAddress, JoinHandle<()>)> = Vec::new();
                while !worker_stopped.load(Ordering::Acquire) {
                    let mut index = 0;
                    while index < clients.len() {
                        if clients[index].1.is_finished() {
                            let _ = clients.swap_remove(index).1.join();
                        } else {
                            index += 1;
                        }
                    }
                    if let Ok((socket, peer)) = listener.accept() {
                        let peer = HostAddress::from(peer);
                        let allowed = socket
                            .local_addr()
                            .is_ok_and(|local| local_route(HostAddress::from(local), peer));
                        if allowed
                            && clients.len() < 8
                            && clients
                                .iter()
                                .filter(|(address, _)| *address == peer)
                                .count()
                                < 2
                        {
                            let callbacks = callbacks.clone();
                            let stopped = worker_stopped.clone();
                            if let Ok(worker) = thread::Builder::new()
                                .name("piulink-file-receive".into())
                                .spawn(move || {
                                    let (inbox, tls, authorize) = &*callbacks;
                                    let _ = handle_receive(socket, inbox, tls, authorize, &stopped);
                                })
                            {
                                clients.push((peer, worker));
                            }
                        }
                    } else {
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                for (_, client) in clients {
                    let _ = client.join();
                }
            })?;
        Ok(Self {
            stopped,
            worker: Some(worker),
            local,
        })
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local
    }

    pub(crate) fn stop_token(&self) -> Arc<AtomicBool> {
        self.stopped.clone()
    }

    pub(crate) fn request_stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn handle_receive(
    socket: TcpStream,
    inbox: &Path,
    tls: impl Fn() -> Result<ServerTls>,
    authorize: impl Fn(&[u8], &str, &str) -> bool,
    stopped: &AtomicBool,
) -> Result<()> {
    let total = Instant::now() + TOTAL;
    let (tls, paired) = tls()?;
    // Transfer uses both halves of the existing paired identities. The Host
    // certificate may have serverAuth EKU only, so verify the exact paired DER
    // and TLS CertificateVerify signature as Windows does for TLS-v2 transfer.
    let provider = Arc::new(ring::default_provider());
    let verifier = PairedFilePeers {
        certificates: paired,
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_cert_resolver(tls.cert_resolver.clone());
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    let mut socket = TransferSocket::new(socket, stopped, None, total)?;
    let mut connection = ServerConnection::new(Arc::new(config))?;
    while connection.is_handshaking() {
        connection.complete_io(&mut socket)?;
    }
    let certificate = peer_certificate(connection.peer_certificates())?.to_vec();
    let mut stream = StreamOwned::new(connection, socket);
    stream.sock.deadline(HANDSHAKE);
    let result = receive_file(&mut stream, inbox, &certificate, authorize, stopped, total);
    stream.sock.deadline(Duration::from_secs(5));
    if result.is_err() {
        let _ = stream.write_all(&[0]);
        let _ = stream.flush();
    } else {
        stream.write_all(&[1])?;
        stream.flush()?;
    }
    result
}

fn receive_file(
    stream: &mut StreamOwned<ServerConnection, TransferSocket<'_>>,
    inbox: &Path,
    cert: &[u8],
    authorize: impl Fn(&[u8], &str, &str) -> bool,
    stopped: &AtomicBool,
    total: Instant,
) -> Result<()> {
    let header = Header::read(stream)?;
    let mut fields = Zeroizing::new(vec![0; header.device + header.token + header.name]);
    stream.read_exact(&mut fields)?;
    let (device, fields) = fields.split_at(header.device);
    let (token, name) = fields.split_at(header.token);
    let (device, token) = (std::str::from_utf8(device)?, std::str::from_utf8(token)?);
    ensure!(
        authorize(cert, device, token),
        "file transfer authorization rejected"
    );
    let name = std::str::from_utf8(name)?;
    check_active(stopped, total)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(inbox)
        .context("cannot create file inbox")?;
    ensure!(fs::symlink_metadata(inbox)?.is_dir(), "invalid file inbox");
    let mut temporary = TempBuilder::new()
        .prefix(".piulink-")
        .suffix(".tmp")
        .tempfile_in(inbox)?;
    let mut hash = Sha256::new();
    let mut remaining = header.size;
    let mut buffer = vec![0; BUFFER];
    while remaining > 0 {
        stream.sock.deadline(IDLE);
        let length = remaining.min(BUFFER as u64) as usize;
        let count = stream.read(&mut buffer[..length])?;
        ensure!(count != 0, "file transfer interrupted");
        temporary.write_all(&buffer[..count])?;
        if header.kind == PayloadKind::File {
            hash.update(&buffer[..count]);
        }
        remaining -= count as u64;
    }
    temporary.as_file().sync_all()?;
    check_active(stopped, total)?;
    ensure!(
        authorize(cert, device, token),
        "file transfer authorization revoked"
    );
    if header.kind == PayloadKind::Directory {
        unpack_directory_with_commit(
            temporary.path(),
            inbox,
            name,
            || check_active(stopped, total).is_ok(),
            || authorize(cert, device, token),
        )?;
        return Ok(());
    }
    commit_unique(
        temporary,
        inbox,
        &safe_name(name),
        header.size,
        hash.finalize().into(),
        stopped,
        total,
        || authorize(cert, device, token),
    )
}

fn safe_name(name: &str) -> String {
    let mut clean: String = name
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    let start =
        clean.trim_start_matches(|character: char| character.is_whitespace() || character == '.');
    if start.len() != clean.len() {
        clean.drain(..clean.len() - start.len());
    }
    let mut budget = 220;
    let mut length = 0;
    for character in clean.chars() {
        if character.len_utf8() > budget {
            break;
        }
        budget -= character.len_utf8();
        length += character.len_utf8();
    }
    clean.truncate(length);
    clean.truncate(
        clean
            .trim_end_matches(|character: char| character.is_whitespace() || character == '.')
            .len(),
    );
    if clean.is_empty() {
        "shared-file".into()
    } else {
        clean
    }
}

fn commit_unique(
    mut temporary: NamedTempFile,
    inbox: &Path,
    name: &str,
    size: u64,
    digest: [u8; 32],
    canceled: &AtomicBool,
    deadline: Instant,
    authorized: impl Fn() -> bool,
) -> Result<()> {
    let (stem, ext) = name.rsplit_once('.').map_or((name, ""), |(stem, ext)| {
        (stem, &name[stem.len()..stem.len() + 1 + ext.len()])
    });
    for index in 1..10_000 {
        check_active(canceled, deadline)?;
        let target = if index == 1 {
            inbox.join(name)
        } else {
            inbox.join(format!("{stem} ({index}){ext}"))
        };
        ensure!(authorized(), "file transfer authorization revoked");
        match temporary.persist_noclobber(&target) {
            Ok(_) => return Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
        // After a lost acknowledgement a sender may retry identical bytes.
        // A symlink or another existing file is never opened as our commit target.
        if same_file(&target, size, digest, canceled, deadline).unwrap_or(false) {
            ensure!(authorized(), "file transfer authorization revoked");
            return Ok(());
        }
    }
    bail!("too many files with the same name")
}

fn same_file(
    path: &Path,
    size: u64,
    digest: [u8; 32],
    canceled: &AtomicBool,
    deadline: Instant,
) -> Result<bool> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != size {
        return Ok(false);
    }
    let mut file = file.take(size + 1);
    let mut hash = Sha256::new();
    let mut buffer = vec![0; BUFFER];
    let mut examined = 0;
    loop {
        check_active(canceled, deadline)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        examined += count as u64;
        hash.update(&buffer[..count]);
    }
    Ok(examined == size && <[u8; 32]>::from(hash.finalize()) == digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;
    use std::{
        os::unix::fs::symlink,
        process::{Command, Stdio},
    };

    fn profile(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        let config = path.join("identity.cnf");
        fs::write(&config, "[req]\ndistinguished_name=name\nx509_extensions=peer\n[name]\n[peer]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n").unwrap();
        let result = Command::new("/usr/bin/openssl")
            .args([
                "req", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1", "-subj",
            ])
            .arg(format!("/CN={name}"))
            .arg("-config")
            .arg(config)
            .arg("-out")
            .arg(path.join("host.pem"))
            .arg("-keyout")
            .arg(path.join("host-key.pem"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(result.success());
        path
    }

    #[test]
    fn header_codec_and_file_sanitization_preserve_the_windows_wire_contract() {
        let header = Header::from_lengths(PayloadKind::File, 8, 32, 1, MAX_BYTES)
            .unwrap()
            .encode();
        let expected = b"PIULINK1\0\x08\0\x20\0\x01\0\0\0\0\x80\0\0\0";
        assert_eq!(&header, expected);
        assert_eq!(Header::read(&mut &header[..]).unwrap().size, MAX_BYTES);
        let mut invalid = header;
        invalid[14] = 0xFF;
        assert!(Header::read(&mut &invalid[..]).is_err());
        assert!(Header::from_lengths(PayloadKind::File, 8, 31, 1, 1).is_err());
        let folder = Header::from_lengths(PayloadKind::Directory, 8, 32, 1, MAX_DIRECTORY_BYTES)
            .unwrap()
            .encode();
        assert_eq!(&folder[..8], b"PIUDIR01");
        assert_eq!(
            Header::read(&mut folder.as_slice()).unwrap().kind,
            PayloadKind::Directory
        );
        assert!(
            Header::from_lengths(PayloadKind::Directory, 8, 32, 1, MAX_DIRECTORY_BYTES + 1)
                .is_err()
        );
        assert_eq!(safe_name("../../folder\\name"), "_.._folder_name");
        assert_eq!(safe_name(".  "), "shared-file");
        let unicode = safe_name(&"界".repeat(200));
        assert!(unicode.len() <= 220 && unicode.chars().all(|value| value == '界'));
    }

    #[test]
    fn folder_transfer_uses_paired_tls_and_checks_authorization_before_atomic_commit() {
        use std::sync::atomic::AtomicUsize;
        let fixture = tempfile::tempdir().unwrap();
        let host = profile(fixture.path(), "folder-sender");
        let peer = profile(fixture.path(), "folder-receiver");
        let identity = TransferIdentity::load(&host).unwrap();
        let receiver = Identity::open(&peer).unwrap();
        receiver
            .authorize_named(
                &fs::read_to_string(host.join("host.pem")).unwrap(),
                "Folder fixture",
            )
            .unwrap();
        let receiver_cert = crate::identity::certificate(&receiver.public_pem).unwrap();
        let sender_cert = identity.certificate.clone();
        let inbox = fixture.path().join("inbox");
        let folder = fixture.path().join("Shared folder");
        fs::create_dir_all(folder.join("Empty directory")).unwrap();
        fs::write(folder.join("notes.txt"), b"subtree transport").unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let block_commit = Arc::new(AtomicBool::new(true));
        let checked = attempts.clone();
        let block = block_commit.clone();
        let device = "paired-folder-device";
        let secret = "A".repeat(44);
        let accepted_secret = secret.clone();
        let listener = Receiver::start(
            "127.0.0.1:0".parse().unwrap(),
            inbox.clone(),
            move || receiver.tls(),
            move |cert, id, token| {
                let check = checked.fetch_add(1, Ordering::AcqRel);
                cert == sender_cert.as_ref()
                    && id == device
                    && token == accepted_secret
                    && (check < 2 || !block.load(Ordering::Acquire))
            },
        )
        .unwrap();
        let endpoints = [SendEndpoint::lan(listener.local_addr())];
        let send = || {
            send_directory(
                &folder,
                SendTarget {
                    endpoints: &endpoints,
                    fingerprint: Sha256::digest(receiver_cert.as_ref()).into(),
                    device_id: device,
                    token: &secret,
                },
                &identity,
                |cert| cert == receiver_cert.as_ref(),
                &AtomicBool::new(false),
                |_, _| {},
            )
        };
        assert!(
            send().is_err(),
            "the receiver acknowledged a revoked folder"
        );
        assert!(attempts.load(Ordering::Acquire) >= 3);
        assert!(!inbox.join("Shared folder").exists());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);

        block_commit.store(false, Ordering::Release);
        send().unwrap();
        send().unwrap();
        for name in ["Shared folder", "Shared folder (2)"] {
            assert_eq!(
                fs::read(inbox.join(name).join("notes.txt")).unwrap(),
                b"subtree transport"
            );
            assert!(inbox.join(name).join("Empty directory").is_dir());
        }
    }

    #[test]
    fn pinned_mutual_tls_commits_without_overwriting_and_rejects_unpaired_or_partial_files() {
        pinned_transfer("127.0.0.1:0", "127.0.0.1");
    }

    #[test]
    fn dual_stack_receiver_negotiates_pinned_mutual_tls_on_ipv6() {
        pinned_transfer("[::]:0", "::1");
    }

    fn pinned_transfer(bind: &str, client_target: &str) {
        let fixtures = tempfile::tempdir().unwrap();
        let root = fixtures.path();
        let receiver_profile = profile(root, "receiver");
        let sender_profile = profile(root, "sender");
        let identity = TransferIdentity::load(&sender_profile).unwrap();
        let receiver = Arc::new(Identity::open(&receiver_profile).unwrap());
        let sender_pem = fs::read_to_string(sender_profile.join("host.pem")).unwrap();
        receiver
            .authorize_named(&sender_pem, "Transfer fixture")
            .unwrap();
        let inbox = root.join("inbox");
        fs::create_dir(&inbox).unwrap();
        let file = root.join("notes.txt");
        let unrelated = root.join("keep.txt");
        fs::write(&unrelated, b"keep").unwrap();
        symlink(&unrelated, inbox.join("notes.txt")).unwrap();
        let peer = crate::identity::certificate(&receiver.public_pem).unwrap();
        let fingerprint = Sha256::digest(peer.as_ref()).into();
        let sender = identity.certificate.clone();
        let device_id = "device-fixture";
        let token = "T".repeat(44);
        let peer_token = token.clone();
        let valid = Arc::new(AtomicBool::new(true));
        let receiver_valid = valid.clone();
        let listener = Receiver::start(
            bind.parse().unwrap(),
            inbox.clone(),
            move || receiver.tls(),
            move |cert, id, secret| {
                receiver_valid.load(Ordering::Acquire)
                    && cert == sender.as_ref()
                    && id == device_id
                    && secret == peer_token
            },
        )
        .unwrap();
        let address = SocketAddr::new(client_target.parse().unwrap(), listener.local_addr().port());
        let endpoints = [SendEndpoint::lan(address)];
        let stopped = AtomicBool::new(false);
        let send = |fingerprint, token: &str, canceled: &AtomicBool| {
            send_file(
                &file,
                SendTarget {
                    endpoints: &endpoints,
                    fingerprint,
                    device_id,
                    token,
                },
                &identity,
                |cert| cert == peer.as_ref(),
                canceled,
                |_, _| {},
            )
        };
        fs::write(&file, b"first").unwrap();
        assert!(send([0; 32], &token, &stopped).is_err());
        assert!(send(fingerprint, &"X".repeat(44), &stopped).is_err());
        let unpaired = TransferIdentity::load(&receiver_profile).unwrap();
        assert!(send_file(
            &file,
            SendTarget {
                endpoints: &endpoints,
                fingerprint,
                device_id,
                token: &token
            },
            &unpaired,
            |cert| cert == peer.as_ref(),
            &stopped,
            |_, _| {},
        )
        .is_err());
        send(fingerprint, &token, &stopped).unwrap();
        send(fingerprint, &token, &stopped).unwrap();
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
        assert_eq!(fs::read(inbox.join("notes (2).txt")).unwrap(), b"first");
        assert!(!inbox.join("notes (3).txt").exists());
        fs::write(&file, b"second").unwrap();
        send(fingerprint, &token, &stopped).unwrap();
        assert_eq!(fs::read(inbox.join("notes (3).txt")).unwrap(), b"second");
        let canceled = AtomicBool::new(true);
        assert!(send(fingerprint, &token, &canceled).is_err());

        let mut wire = connect_peer(
            &endpoints[0],
            identity.client_config(fingerprint).unwrap(),
            &stopped,
            Instant::now() + HANDSHAKE,
        )
        .unwrap();
        let partial = b"cut.txt";
        wire.write_all(
            &Header::from_lengths(
                PayloadKind::File,
                device_id.len(),
                token.len(),
                partial.len(),
                10,
            )
            .unwrap()
            .encode(),
        )
        .unwrap();
        wire.write_all(device_id.as_bytes()).unwrap();
        wire.write_all(token.as_bytes()).unwrap();
        wire.write_all(partial).unwrap();
        wire.write_all(b"one").unwrap();
        wire.conn.send_close_notify();
        wire.flush().unwrap();
        let mut ack = [1];
        wire.read_exact(&mut ack).unwrap();
        assert_eq!(ack, [0]);

        let mut wire = connect_peer(
            &endpoints[0],
            identity.client_config(fingerprint).unwrap(),
            &stopped,
            Instant::now() + HANDSHAKE,
        )
        .unwrap();
        let revoked = b"revoked.txt";
        wire.write_all(
            &Header::from_lengths(
                PayloadKind::File,
                device_id.len(),
                token.len(),
                revoked.len(),
                5,
            )
            .unwrap()
            .encode(),
        )
        .unwrap();
        wire.write_all(device_id.as_bytes()).unwrap();
        wire.write_all(token.as_bytes()).unwrap();
        wire.write_all(revoked).unwrap();
        wire.flush().unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !fs::read_dir(&inbox).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".piulink-")
        }) {
            assert!(Instant::now() < until, "file transfer was not admitted");
            thread::sleep(Duration::from_millis(5));
        }
        valid.store(false, Ordering::Release);
        wire.write_all(b"first").unwrap();
        wire.flush().unwrap();
        wire.read_exact(&mut ack).unwrap();
        assert_eq!(ack, [0]);
        assert!(send(fingerprint, &token, &stopped).is_err());
        drop(listener);
        assert!(!inbox.join("cut.txt").exists());
        assert!(!inbox.join("revoked.txt").exists());
        assert!(fs::read_dir(&inbox).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".piulink-")));
    }
}
