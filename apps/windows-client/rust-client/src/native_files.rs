use crate::native_session::PairedHost;
use piulink_file_transfer::{
    unpack_directory, Header, Inbox, HEADER_BYTES, MAXIMUM_BYTES, MAXIMUM_CHUNK,
};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    cell::Cell,
    env,
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

mod directory;
use directory::{is_directory_header, Kind, TemporaryArchive};

const STANDARD_PORT: u16 = 48012;
const DESKTOP_PORT: u16 = 48013;
const GAMESTREAM_PORT: u16 = 48989;
const TRANSFER_MODE: &str = "tls-v2";
const MAX_RECEIVERS: usize = 4;
const POLL_INTERVAL: Duration = Duration::from_millis(400);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(25);
const TRANSFER_IDLE: Duration = Duration::from_secs(120);
const DIRECTORY_COMMIT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const TRANSFER_LIMIT: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy)]
pub(crate) struct FileRoute {
    pub port: u16,
    pub can_receive: bool,
}

pub(crate) struct FileSession {
    host: PairedHost,
    device_id: Arc<str>,
    tunnel: Option<FileRoute>,
    prepare: Mutex<()>,
}

pub(crate) struct FileSendProgress {
    pub number: usize,
    pub total_files: usize,
    pub name: String,
    pub is_directory: bool,
    pub bytes_sent: u64,
    pub size: u64,
    pub saved: bool,
}

pub(crate) struct FileReceiver {
    port: u16,
    stopping: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl FileReceiver {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for FileReceiver {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BindRequest<'a> {
    device_id: &'a str,
    device_name: &'a str,
    refresh_only: bool,
    transport: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    receiver_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory_v1: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BindReply {
    token: String,
    port: u16,
    transport: String,
    receiver_port: Option<u16>,
    #[serde(default)]
    directory_v1: bool,
}

struct Authorization {
    token: Zeroizing<String>,
    port: u16,
    receiver_port: Option<u16>,
    directory_v1: bool,
}

impl Authorization {
    fn from_reply(bytes: &[u8]) -> Result<Self, String> {
        let invalid = || "主机未返回有效的加密文件传输授权。".to_owned();
        let reply: BindReply = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let token = Zeroizing::new(reply.token);
        if reply.transport != TRANSFER_MODE
            || reply.port == 0
            || !(32..=128).contains(&token.len())
            || !matches!(
                reply.receiver_port,
                None | Some(STANDARD_PORT | DESKTOP_PORT)
            )
        {
            return Err(invalid());
        }
        Ok(Self {
            token,
            port: reply.port,
            receiver_port: reply.receiver_port,
            directory_v1: reply.directory_v1,
        })
    }
}

impl FileSession {
    pub(crate) fn open(
        endpoint: &str,
        tunnel: Option<FileRoute>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let host = PairedHost::discover_cancellable(endpoint, Some(cancelled))?;
        Self::from_paired(host, tunnel)
    }

    fn companion_port(&self) -> u16 {
        if self.tunnel.is_some() {
            crate::native_session::COMPANION_PORT
        } else {
            self.host.companion_port()
        }
    }

    pub(crate) fn from_paired(host: PairedHost, tunnel: Option<FileRoute>) -> Result<Self, String> {
        let loopback = host
            .host()
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
        match (loopback, tunnel) {
            (true, Some(route))
                if host.endpoint_port() == GAMESTREAM_PORT
                    && route.port >= 1024
                    && !matches!(route.port, STANDARD_PORT | DESKTOP_PORT) => {}
            (false, None) => {}
            _ => {
                return Err(
                    "当前 P2P 通道未提供文件接口，请重新打开邀请或使用主机的局域网地址。".into(),
                )
            }
        }
        let fingerprint = Sha256::digest(host.client_cert());
        let mut device_id = String::with_capacity(72);
        device_id.push_str("windows-");
        for byte in fingerprint {
            write!(device_id, "{byte:02X}").expect("writing to String cannot fail");
        }
        Ok(Self {
            host,
            device_id: device_id.into(),
            tunnel,
            prepare: Mutex::new(()),
        })
    }

    fn bind(
        &self,
        companion_port: u16,
        receiver_port: Option<u16>,
        cancelled: &AtomicBool,
    ) -> Result<Authorization, String> {
        check_cancelled(cancelled)?;
        let machine_name = env::var("COMPUTERNAME").unwrap_or_else(|_| "PiuLink Windows".into());
        let payload = serde_json::to_vec(&BindRequest {
            device_id: &self.device_id,
            device_name: &machine_name,
            refresh_only: true,
            transport: TRANSFER_MODE,
            receiver_port,
            directory_v1: receiver_port.map(|_| true),
        })
        .map_err(|error| error.to_string())?;
        let response = self.host.request_cancellable(
            companion_port,
            "POST",
            "/v1/transfer/pair",
            &[("Content-Type", "application/json")],
            &payload,
            8192,
            Instant::now() + AUTHORIZATION_TIMEOUT,
            Some(cancelled),
        );
        check_cancelled(cancelled)?;
        let response = response?;
        let body = Zeroizing::new(response.body);
        match response.status {
            200..=299 => Authorization::from_reply(&body),
            403 => Err("主机拒绝文件传输，请确认此电脑的串流配对仍有效。".into()),
            status => Err(format!("主机文件传输服务不可用（HTTP {status}）。")),
        }
    }

    pub(crate) fn send(
        &self,
        paths: &[PathBuf],
        cancelled: &AtomicBool,
        progress: impl FnMut(FileSendProgress),
    ) -> Result<(), String> {
        self.send_via(self.companion_port(), paths, cancelled, progress)
    }

    fn send_via(
        &self,
        companion_port: u16,
        paths: &[PathBuf],
        cancelled: &AtomicBool,
        mut progress: impl FnMut(FileSendProgress),
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let _preparing = self.prepare.lock().map_err(|_| "文件传输会话已关闭。")?;
        check_cancelled(cancelled)?;
        let peer = self.bind(companion_port, None, cancelled)?;
        let port = match self.tunnel {
            Some(route) if peer.port == STANDARD_PORT => route.port,
            Some(_) => return Err("主机的文件传输端口与当前邀请通道不兼容。".into()),
            None => peer.port,
        };
        let kinds = paths
            .iter()
            .map(|path| {
                Kind::selected(path).map_err(|error| format!("无法读取所选项目（{error}）。"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !peer.directory_v1 && kinds.contains(&Kind::Directory) {
            return Err("此主机尚不支持整目录传输。可更新主机，或将文件夹压缩后再发送。".into());
        }
        for (index, (path, kind)) in paths.iter().zip(kinds).enumerate() {
            check_cancelled(cancelled)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("文件名无效。")?;
            let is_directory = kind == Kind::Directory;
            let archive = if is_directory {
                progress(FileSendProgress {
                    number: index + 1,
                    total_files: paths.len(),
                    name: name.to_owned(),
                    is_directory,
                    bytes_sent: 0,
                    size: 0,
                    saved: false,
                });
                Some(TemporaryArchive::pack(path, cancelled)?)
            } else {
                None
            };
            let payload = archive
                .as_ref()
                .map_or(path.as_path(), |archive| &archive.path);
            let (mut input, size) = open_selected_file(payload)
                .map_err(|error| format!("无法读取 {name}（{error}）。"))?;
            let header = encode_payload_header(&self.device_id, &peer.token, name, size, kind)?;
            let tls =
                self.host
                    .connect_tls(port, Instant::now() + HANDSHAKE_TIMEOUT, Some(cancelled));
            check_cancelled(cancelled)?;
            let tls = tls?;
            let socket = tls.sock.into_inner();
            configure_socket(&socket).map_err(|error| error.to_string())?;
            let timing = TransferTiming::new(cancelled, TRANSFER_IDLE, None);
            let tls = StreamOwned::new(tls.conn, timing.wrap(socket));
            send_file(
                tls,
                &mut input,
                &header,
                size,
                &timing,
                |bytes_sent, saved| {
                    progress(FileSendProgress {
                        number: index + 1,
                        total_files: paths.len(),
                        name: name.to_owned(),
                        is_directory,
                        bytes_sent,
                        size,
                        saved,
                    });
                },
            )?;
        }
        Ok(())
    }

    pub(crate) fn start_receiver(
        self,
        inbox: &Path,
        cancelled: &AtomicBool,
        saved: impl Fn(PathBuf) + Send + Sync + 'static,
    ) -> Result<FileReceiver, String> {
        if self.tunnel.is_some_and(|tunnel| !tunnel.can_receive) {
            return Err(
                "当前 P2P 通道支持向主机发送文件。要接收文件，请更新主机或使用局域网地址。".into(),
            );
        }
        check_cancelled(cancelled)?;
        fs::create_dir_all(inbox).map_err(|error| format!("无法创建接收文件夹（{error}）。"))?;
        let inbox =
            fs::canonicalize(inbox).map_err(|error| format!("无法打开接收文件夹（{error}）。"))?;
        let tls = self.host.server_config()?;
        let listener = listen_receiver(self.tunnel.is_some())
            .map_err(|error| format!("无法开启文件接收（{error}）。"))?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let companion_port = self.companion_port();
        let token = self.bind_receiver(companion_port, port, cancelled)?;
        check_cancelled(cancelled)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let worker = ReceiverWorker {
            tls,
            stopping: Arc::clone(&stopping),
            inbox,
            session: self,
            companion_port,
            port,
            token: Mutex::new(token),
            saved,
        };
        let listener = thread::Builder::new()
            .name("piulink-file-listener".into())
            .spawn(move || worker.listen(listener))
            .map_err(|error| format!("无法开启文件接收（{error}）。"))?;
        Ok(FileReceiver {
            port,
            stopping,
            listener: Some(listener),
        })
    }

    fn bind_receiver(
        &self,
        companion_port: u16,
        port: u16,
        cancelled: &AtomicBool,
    ) -> Result<Zeroizing<String>, String> {
        let peer = self.bind(companion_port, Some(port), cancelled)?;
        if self.tunnel.is_none() && peer.receiver_port.unwrap_or(STANDARD_PORT) != port {
            return Err(
                "标准接收端口正在使用，请更新对方的 PiuLink Host 以启用 Windows 文件接收。".into(),
            );
        }
        Ok(peer.token)
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        Err("文件传输已取消。".into())
    } else {
        Ok(())
    }
}

fn open_selected_file(path: &Path) -> io::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let input = options.open(path)?;
    let metadata = input.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok((input, metadata.len()))
}

#[cfg(test)]
fn encode_header(
    device: &str,
    token: &str,
    name: &str,
    size: u64,
) -> Result<Zeroizing<Vec<u8>>, String> {
    encode_payload_header(device, token, name, size, Kind::File)
}

fn encode_payload_header(
    device: &str,
    token: &str,
    name: &str,
    size: u64,
    kind: Kind,
) -> Result<Zeroizing<Vec<u8>>, String> {
    if kind == Kind::File && size > MAXIMUM_BYTES {
        return Err("每个文件最大为 2 GiB。".into());
    }
    let invalid = || "文件名或传输授权无效。".to_owned();
    let mut fixed = [0; HEADER_BYTES];
    let header = Header {
        device: device.len().try_into().map_err(|_| invalid())?,
        token: token.len().try_into().map_err(|_| invalid())?,
        name: name.len().try_into().map_err(|_| invalid())?,
        size,
    };
    if !kind.write_header(header, &mut fixed) {
        return Err(invalid());
    }
    let mut encoded = Zeroizing::new(Vec::with_capacity(
        fixed.len() + device.len() + token.len() + name.len(),
    ));
    encoded.extend_from_slice(&fixed);
    encoded.extend_from_slice(device.as_bytes());
    encoded.extend_from_slice(token.as_bytes());
    encoded.extend_from_slice(name.as_bytes());
    Ok(encoded)
}

fn read_header(
    input: &mut impl Read,
    device: &str,
    authenticate: impl FnOnce(&[u8]) -> io::Result<()>,
) -> io::Result<(String, u64, Kind)> {
    let mut fixed = [0; HEADER_BYTES];
    input.read_exact(&mut fixed)?;
    let (kind, header) = Kind::read_header(fixed).ok_or(io::ErrorKind::InvalidData)?;
    let device_end = usize::from(header.device);
    let token_end = device_end + usize::from(header.token);
    let mut fields = Zeroizing::new(vec![0; token_end + usize::from(header.name)]);
    input.read_exact(&mut fields)?;
    if &fields[..device_end] != device.as_bytes() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let name = std::str::from_utf8(&fields[token_end..]).map_err(|_| io::ErrorKind::InvalidData)?;
    authenticate(&fields[device_end..token_end])?;
    Ok((name.to_owned(), header.size, kind))
}

fn require_token(wire: &[u8], authorized: &str) -> io::Result<()> {
    if bool::from(wire.ct_eq(authorized.as_bytes())) {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

fn send_file(
    mut output: impl Read + Write,
    input: &mut impl Read,
    header: &[u8],
    size: u64,
    timing: &TransferTiming<'_>,
    mut progress: impl FnMut(u64, bool),
) -> Result<(), String> {
    let transfer = (|| -> io::Result<()> {
        timing.check_alive()?;
        output.write_all(header)?;
        progress(0, false);
        let mut block = [0; MAXIMUM_CHUNK];
        let mut sent = 0;
        let mut last_report = Instant::now();
        while sent < size {
            timing.set_idle(TRANSFER_IDLE);
            timing.check_alive()?;
            let length = (size - sent).min(block.len() as u64) as usize;
            let received = input.read(&mut block[..length])?;
            if received == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            output.write_all(&block[..received])?;
            sent += received as u64;
            if sent == size || last_report.elapsed() >= Duration::from_millis(200) {
                progress(sent, false);
                last_report = Instant::now();
            }
        }
        timing.set_idle(TRANSFER_IDLE);
        output.flush()
    })();
    transfer.map_err(|error| match error.kind() {
        _ if timing.stopped.load(Ordering::Acquire) => "文件传输已取消。".into(),
        io::ErrorKind::TimedOut => "传输连续两分钟没有进展，连接已中止。".into(),
        _ => format!("文件传输中断（{error}）。"),
    })?;

    let mut ack = [0];
    timing.set_idle(if is_directory_header(header) {
        DIRECTORY_COMMIT_TIMEOUT
    } else {
        Duration::from_secs(180)
    });
    if output.read_exact(&mut ack).is_err() {
        if timing.stopped.load(Ordering::Acquire) {
            return Err("文件传输已取消。".into());
        }
        return Err("主机未确认保存，请检查主机的下载文件夹后再决定是否重试。".into());
    }
    if ack[0] != 1 {
        return Err("主机拒绝或未能保存该文件。".into());
    }
    progress(size, true);
    Ok(())
}

fn receive_file(
    mut input: impl Read + Write,
    inbox: &Path,
    device: &str,
    authenticate: impl FnOnce(&[u8]) -> io::Result<()>,
    timing: &TransferTiming<'_>,
    saved: impl FnOnce(PathBuf),
) -> io::Result<()> {
    let received = (|| {
        timing.check_alive()?;
        let (name, size, kind) = read_header(&mut input, device, authenticate)?;
        timing.check_alive()?;
        match kind {
            Kind::File => {
                let mut file = Inbox::new(inbox.to_path_buf(), &name, size)?;
                read_payload(&mut input, size, timing, |data| file.write(data))?;
                timing.set_idle(TRANSFER_IDLE);
                timing.check_alive()?;
                file.commit(|| timing.check_alive().is_ok())
                    .map(|name| inbox.join(name))
            }
            Kind::Directory => {
                let archive = TemporaryArchive::create(inbox)?;
                {
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&archive.path)?;
                    read_payload(&mut input, size, timing, |data| file.write_all(data))?;
                    file.flush()?;
                }
                timing.set_idle(DIRECTORY_COMMIT_TIMEOUT);
                timing.check_alive()?;
                unpack_directory(&archive.path, inbox, &name, || timing.check_alive().is_ok())
            }
        }
    })();
    match received {
        Ok(path) => {
            timing.set_idle(Duration::from_secs(5));
            let ack = input.write_all(&[1]).and_then(|()| input.flush());
            saved(path);
            ack
        }
        Err(error) => {
            if !timing.stopped.load(Ordering::Acquire) {
                timing.set_idle(Duration::from_secs(2));
                let _ = input.write_all(&[0]).and_then(|()| input.flush());
            }
            Err(error)
        }
    }
}

fn read_payload(
    input: &mut impl Read,
    mut remaining: u64,
    timing: &TransferTiming<'_>,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut block = [0; MAXIMUM_CHUNK];
    while remaining > 0 {
        timing.set_idle(TRANSFER_IDLE);
        timing.check_alive()?;
        let length = remaining.min(block.len() as u64) as usize;
        let count = input.read(&mut block[..length])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        write(&block[..count])?;
        remaining -= count as u64;
    }
    Ok(())
}

struct ReceiverWorker<F> {
    tls: Arc<ServerConfig>,
    stopping: Arc<AtomicBool>,
    inbox: PathBuf,
    session: FileSession,
    companion_port: u16,
    port: u16,
    token: Mutex<Zeroizing<String>>,
    saved: F,
}

impl<F: Fn(PathBuf) + Send + Sync + 'static> ReceiverWorker<F> {
    fn listen(self, listener: TcpListener) {
        let worker = Arc::new(self);
        let mut active = Vec::<JoinHandle<()>>::with_capacity(MAX_RECEIVERS);
        while !worker.stopping.load(Ordering::Acquire) {
            active.retain(|task| !task.is_finished());
            if active.len() >= MAX_RECEIVERS {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            match listener.accept() {
                Ok((socket, _)) => {
                    let receiver = Arc::clone(&worker);
                    if let Ok(task) = thread::Builder::new()
                        .name("piulink-file-receiver".into())
                        .spawn(move || receiver.receive(socket))
                    {
                        active.push(task);
                    }
                }
                Err(error) if is_poll_timeout(&error) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        worker.stopping.store(true, Ordering::Release);
    }

    fn receive(&self, socket: TcpStream) {
        let timing = TransferTiming::new(&self.stopping, HANDSHAKE_TIMEOUT, Some(TRANSFER_LIMIT));
        let Ok(tls) = accept_tls(socket, Arc::clone(&self.tls), &timing) else {
            return;
        };
        timing.set_idle(HANDSHAKE_TIMEOUT);
        let _ = receive_file(
            tls,
            &self.inbox,
            &self.session.device_id,
            |wire| self.authenticate(wire, &timing),
            &timing,
            &self.saved,
        );
    }

    fn authenticate(&self, wire: &[u8], timing: &TransferTiming<'_>) -> io::Result<()> {
        let mut token = self.token.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        timing.check_alive()?;
        if require_token(wire, &token).is_ok() {
            return Ok(());
        }

        // Only the already pinned TLS peer can reach this step. Ask the same
        // Host for its current token, then require the incoming token to match it.
        timing.set_idle(AUTHORIZATION_TIMEOUT);
        *token = self
            .session
            .bind_receiver(self.companion_port, self.port, &self.stopping)
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        require_token(wire, &token)
    }
}

fn accept_tls<'timing, 'stop>(
    socket: TcpStream,
    config: Arc<ServerConfig>,
    timing: &'timing TransferTiming<'stop>,
) -> io::Result<StreamOwned<ServerConnection, TransferIo<'timing, 'stop, TcpStream>>> {
    configure_socket(&socket)?;
    let mut tls = StreamOwned::new(
        ServerConnection::new(config).map_err(io::Error::other)?,
        timing.wrap(socket),
    );
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(tls)
}

fn configure_socket(socket: &TcpStream) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(POLL_INTERVAL))?;
    socket.set_write_timeout(Some(POLL_INTERVAL))
}

fn listen_receiver(tunnel: bool) -> io::Result<TcpListener> {
    if tunnel {
        return listen(Ipv4Addr::LOCALHOST.into(), DESKTOP_PORT);
    }
    match listen(Ipv6Addr::UNSPECIFIED.into(), STANDARD_PORT) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
            ) =>
        {
            listen(Ipv6Addr::UNSPECIFIED.into(), DESKTOP_PORT)
        }
        result => result,
    }
}

fn listen(address: IpAddr, port: u16) -> io::Result<TcpListener> {
    let endpoint = SocketAddr::new(address, port);
    let socket = Socket::new(
        Domain::for_address(endpoint),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if address.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{
            setsockopt, WSAGetLastError, SOCKET_ERROR, SOL_SOCKET, SO_EXCLUSIVEADDRUSE,
        };
        let exclusive = 1_i32.to_ne_bytes();
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as usize,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                exclusive.as_ptr(),
                exclusive.len() as i32,
            )
        };
        if result == SOCKET_ERROR {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
    }
    socket.bind(&endpoint.into())?;
    socket.listen(MAX_RECEIVERS as i32)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

fn is_poll_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

struct TransferTiming<'a> {
    stopped: &'a AtomicBool,
    deadline: Cell<Instant>,
    end: Option<Instant>,
}

impl<'a> TransferTiming<'a> {
    fn new(stopped: &'a AtomicBool, idle: Duration, limit: Option<Duration>) -> Self {
        let now = Instant::now();
        Self {
            stopped,
            deadline: Cell::new(now + idle),
            end: limit.map(|duration| now + duration),
        }
    }

    fn wrap<S>(&self, stream: S) -> TransferIo<'_, 'a, S> {
        TransferIo {
            stream,
            timing: self,
        }
    }

    fn set_idle(&self, idle: Duration) {
        let deadline = Instant::now() + idle;
        self.deadline
            .set(deadline.min(self.end.unwrap_or(deadline)));
    }

    fn check_alive(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) {
            // read_exact and write_all retry Interrupted automatically.
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if Instant::now() >= self.deadline.get() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

struct TransferIo<'timing, 'stop, S> {
    stream: S,
    timing: &'timing TransferTiming<'stop>,
}

impl<S> TransferIo<'_, '_, S> {
    fn poll<T>(&mut self, mut operation: impl FnMut(&mut S) -> io::Result<T>) -> io::Result<T> {
        loop {
            self.timing.check_alive()?;
            match operation(&mut self.stream) {
                Err(error) if is_poll_timeout(&error) => continue,
                result => return result,
            }
        }
    }
}

impl<S: Read> Read for TransferIo<'_, '_, S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.poll(|stream| stream.read(buffer))
    }
}

impl<S: Write> Write for TransferIo<'_, '_, S> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.poll(|stream| stream.write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.poll(Write::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Cursor};

    const DEVICE: &str = "windows-test";
    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    const ROTATED_TOKEN: &str = "abcd0123456789efabcd0123456789ef";
    const FIXTURE_HOST: &str = "a3bb47a2-464f-42fe-9dba-f48db4cf151b";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            Self(env::temp_dir().join(format!("piulink-files-paired-{}", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn accept_tls_fixture(
        listener: &TcpListener,
        config: Arc<ServerConfig>,
    ) -> StreamOwned<ServerConnection, TcpStream> {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("bind fixture accept: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        StreamOwned::new(ServerConnection::new(config).unwrap(), socket)
    }

    fn read_bind_request(
        listener: &TcpListener,
        config: Arc<ServerConfig>,
    ) -> (StreamOwned<ServerConnection, TcpStream>, serde_json::Value) {
        let mut reader = BufReader::new(accept_tls_fixture(listener, config));
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST /v1/transfer/pair HTTP/1.1\r\n");
        let mut length = None;
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                if key.eq_ignore_ascii_case("Content-Length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
        }
        let mut request = vec![0; length.unwrap()];
        reader.read_exact(&mut request).unwrap();
        (
            reader.into_inner(),
            serde_json::from_slice(&request).unwrap(),
        )
    }

    fn reply_to_bind(mut stream: impl Write, reply: serde_json::Value) {
        let reply = reply.to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        )
        .unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn file_session_binds_with_paired_tls_and_receives_an_on_disk_save_ack() {
        let scratch = Scratch::new();
        let inbox = scratch.0.join("inbox");
        fs::create_dir_all(&inbox).unwrap();
        let name = "验证 文件.bin";
        let input = scratch.0.join(name);
        let bytes = (0..170_119)
            .map(|i| ((i * 313 + 11) % 251) as u8)
            .collect::<Vec<_>>();
        fs::write(&input, &bytes).unwrap();

        let authorization = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receiver = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let auth_addr = authorization.local_addr().unwrap();
        let receiver_port = receiver.local_addr().unwrap().port();
        let (peer, server) = crate::native_session::paired_fixture(auth_addr, FIXTURE_HOST);
        let client = FileSession::from_paired(peer, None).unwrap();
        let expected_id = client.device_id.clone();
        let destination = inbox.clone();
        let fixture = thread::spawn(move || {
            let (bind, request) = read_bind_request(&authorization, server.clone());
            assert_eq!(request["deviceId"], &*expected_id);
            assert_eq!(request["refreshOnly"], true);
            assert_eq!(request["transport"], "tls-v2");
            assert!(request.get("receiverPort").is_none());
            reply_to_bind(
                bind,
                serde_json::json!({"token":TOKEN,"port":receiver_port,"transport":"tls-v2"}),
            );
            let file_stream = accept_tls_fixture(&receiver, server);
            configure_socket(&file_stream.sock).unwrap();
            let stopped = AtomicBool::new(false);
            let timing = TransferTiming::new(
                &stopped,
                Duration::from_secs(4),
                Some(Duration::from_secs(8)),
            );
            let mut stream = StreamOwned::new(file_stream.conn, timing.wrap(file_stream.sock));
            receive_file(
                &mut stream,
                &destination,
                &expected_id,
                |wire| require_token(wire, TOKEN),
                &timing,
                |path| {
                    assert_eq!(path, destination.join(name));
                },
            )
            .unwrap();
        });
        let live = AtomicBool::new(false);
        let mut final_event = None;
        client
            .send(&[input], &live, |event| {
                final_event = Some(event)
            })
            .unwrap();
        fixture.join().unwrap();
        let result = final_event.unwrap();
        assert!(result.saved);
        assert!(!result.is_directory);
        assert_eq!(result.bytes_sent, bytes.len() as u64);
        assert_eq!(fs::read(inbox.join(name)).unwrap(), bytes);
    }

    #[test]
    fn negotiated_directory_upload_preserves_hierarchy_and_commits_before_the_save_ack() {
        let scratch = Scratch::new();
        let source = scratch.0.join("共享项目");
        let inbox = scratch.0.join("inbox");
        fs::create_dir_all(source.join("资料/空目录")).unwrap();
        fs::create_dir(source.join("另外")).unwrap();
        fs::create_dir_all(inbox.join("共享项目")).unwrap();
        fs::write(inbox.join("共享项目/原文件"), b"retain").unwrap();
        let content: Vec<_> = (0..170_119).map(|i| (i % 251) as u8).collect();
        fs::write(source.join("资料/同名.bin"), &content).unwrap();
        fs::write(source.join("另外/同名.bin"), b"second").unwrap();
        let companion = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receiver = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = companion.local_addr().unwrap();
        let transfer_port = receiver.local_addr().unwrap().port();
        let (peer, server) = crate::native_session::paired_fixture(address, FIXTURE_HOST);
        let session = FileSession::from_paired(peer, None).unwrap();
        let device = session.device_id.clone();
        let destination = inbox.clone();
        let host = thread::spawn(move || {
            let (bind, request) = read_bind_request(&companion, server.clone());
            assert!(request.get("directoryV1").is_none());
            reply_to_bind(
                bind,
                serde_json::json!({
                    "token":TOKEN, "port":transfer_port, "transport":"tls-v2", "directoryV1":true
                }),
            );
            let stream = accept_tls_fixture(&receiver, server);
            configure_socket(&stream.sock).unwrap();
            let stopped = AtomicBool::new(false);
            let timing = TransferTiming::new(&stopped, TRANSFER_IDLE, Some(Duration::from_secs(8)));
            let stream = StreamOwned::new(stream.conn, timing.wrap(stream.sock));
            receive_file(
                stream,
                &destination,
                &device,
                |wire| require_token(wire, TOKEN),
                &timing,
                |path| {
                    assert_ne!(path, destination.join("共享项目"));
                    assert_eq!(fs::read(path.join("资料/同名.bin")).unwrap(), content);
                    assert_eq!(fs::read(path.join("另外/同名.bin")).unwrap(), b"second");
                    assert!(path.join("资料/空目录").is_dir());
                },
            )
            .unwrap();
        });
        let stopped = AtomicBool::new(false);
        let mut events = Vec::new();
        session
            .send_via(address.port(), &[source], &stopped, |event| {
                events.push(event)
            })
            .unwrap();
        host.join().unwrap();
        assert!(events.iter().all(|event| event.is_directory));
        assert_eq!(events.first().unwrap().size, 0);
        assert!(events.last().unwrap().saved);
        assert_eq!(
            events.last().unwrap().bytes_sent,
            events.last().unwrap().size
        );
        assert_eq!(fs::read(inbox.join("共享项目/原文件")).unwrap(), b"retain");
        assert_eq!(fs::read_dir(inbox).unwrap().count(), 2);
    }

    #[test]
    fn legacy_host_rejects_mixed_selection_without_uploading_any_part() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("dir");
        fs::create_dir_all(&folder).unwrap();
        let file = scratch.0.join("plain.txt");
        fs::write(&file, b"legacy").unwrap();
        let companion = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let receiver = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver.set_nonblocking(true).unwrap();
        let address = companion.local_addr().unwrap();
        let port = receiver.local_addr().unwrap().port();
        let (peer, server) = crate::native_session::paired_fixture(address, FIXTURE_HOST);
        let session = FileSession::from_paired(peer, None).unwrap();
        let host = thread::spawn(move || {
            let (bind, _) = read_bind_request(&companion, server);
            reply_to_bind(
                bind,
                serde_json::json!({"token":TOKEN,"port":port,"transport":"tls-v2"}),
            );
        });
        let result = session.send_via(
            address.port(),
            &[file, folder],
            &AtomicBool::new(false),
            |_| panic!("legacy Host must not receive any part of a mixed transfer"),
        );
        host.join().unwrap();
        assert!(result.unwrap_err().contains("尚不支持整目录传输"));
        assert_eq!(
            receiver.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn active_receiver_recovers_the_rotated_token_from_its_paired_host() {
        let scratch = Scratch::new();
        let inbox = scratch.0.join("inbox");
        fs::create_dir_all(&inbox).unwrap();
        let listener = listen(Ipv4Addr::LOCALHOST.into(), 0).unwrap();
        let receiver = listener.local_addr().unwrap();
        let companion = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = companion.local_addr().unwrap();
        let (peer, outgoing_tls, [incoming_tls, unrelated_tls]) =
            crate::native_session::paired_fixture_bidirectional(address, FIXTURE_HOST);
        let session = FileSession::from_paired(peer, None).unwrap();
        let device = session.device_id.clone();
        let expected_id = device.clone();
        let tls = session.host.server_config().unwrap();
        let (bind_report, bind_events) = std::sync::mpsc::channel();
        let companion = thread::spawn(move || {
            for token in [TOKEN, ROTATED_TOKEN, ROTATED_TOKEN, ROTATED_TOKEN] {
                let (stream, request) = read_bind_request(&companion, Arc::clone(&outgoing_tls));
                assert_eq!(request["deviceId"], &*expected_id);
                assert_eq!(request["refreshOnly"], true);
                assert_eq!(request["transport"], "tls-v2");
                assert_eq!(request["receiverPort"], DESKTOP_PORT);
                assert_eq!(request["directoryV1"], true);
                bind_report.send(()).unwrap();
                reply_to_bind(
                    stream,
                    serde_json::json!({
                        "token": token, "port": STANDARD_PORT, "transport": "tls-v2",
                        "receiverPort": DESKTOP_PORT
                    }),
                );
            }
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let token = session
            .bind_receiver(address.port(), DESKTOP_PORT, &stopped)
            .unwrap();
        assert_eq!(&*token, TOKEN);
        bind_events.recv_timeout(Duration::from_secs(1)).unwrap();
        let (saved, callbacks) = std::sync::mpsc::channel();
        let worker = ReceiverWorker {
            tls,
            stopping: stopped.clone(),
            inbox: inbox.clone(),
            session,
            companion_port: address.port(),
            port: DESKTOP_PORT,
            token: Mutex::new(token),
            saved: move |path| saved.send(path).unwrap(),
        };
        let _receiver = FileReceiver {
            port: receiver.port(),
            stopping: stopped,
            listener: Some(thread::spawn(move || worker.listen(listener))),
        };

        let bytes = (0..170_119).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let send = |config: &Arc<rustls::ClientConfig>,
                    device: &str,
                    token: &str,
                    name: &str,
                    send_payload: bool| {
            let socket = TcpStream::connect_timeout(&receiver, Duration::from_secs(2))?;
            socket.set_read_timeout(Some(Duration::from_secs(4)))?;
            socket.set_write_timeout(Some(Duration::from_secs(4)))?;
            let tls =
                rustls::ClientConnection::new(config.clone(), "localhost".try_into().unwrap())
                    .map_err(io::Error::other)?;
            let mut stream = StreamOwned::new(tls, socket);
            let header = encode_header(device, token, name, bytes.len() as u64).unwrap();
            stream.write_all(&header)?;
            if send_payload {
                stream.write_all(&bytes)?;
            }
            stream.flush()?;
            let mut ack = [0];
            stream.read_exact(&mut ack)?;
            Ok::<_, io::Error>(ack[0])
        };
        let name = "轮转后的授权.bin";
        assert!(send(&unrelated_tls, &device, ROTATED_TOKEN, name, false).is_err());
        assert_eq!(
            send(&incoming_tls, DEVICE, ROTATED_TOKEN, name, false).unwrap(),
            0
        );
        assert!(bind_events.try_recv().is_err());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);

        assert_eq!(
            send(&incoming_tls, &device, ROTATED_TOKEN, name, true).unwrap(),
            1
        );
        bind_events.recv_timeout(Duration::from_secs(1)).unwrap();
        let path = callbacks.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(path, inbox.join(name));
        assert_eq!(fs::read(&path).unwrap(), bytes);

        assert_eq!(
            send(&incoming_tls, &device, ROTATED_TOKEN, name, true).unwrap(),
            1
        );
        assert_eq!(
            callbacks.recv_timeout(Duration::from_secs(1)).unwrap(),
            path
        );
        assert!(bind_events.try_recv().is_err());

        let wrong = "not-the-authorized-token-0123456789";
        assert_eq!(
            send(&incoming_tls, &device, wrong, "invalid.bin", false).unwrap(),
            0
        );
        bind_events.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            send(&incoming_tls, &device, TOKEN, "stale.bin", false).unwrap(),
            0
        );
        bind_events.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(callbacks.try_recv().is_err());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 1);
        let source = scratch.0.join("outgoing");
        fs::create_dir_all(source.join("子目录/空")).unwrap();
        fs::write(source.join("子目录/反向.bin"), b"from Host").unwrap();
        let payload = scratch.0.join("directory.payload");
        let size = piulink_file_transfer::pack_directory(&source, &payload, || true).unwrap();
        let header = encode_payload_header(
            &device,
            ROTATED_TOKEN,
            "主机发来的目录",
            size,
            Kind::Directory,
        )
        .unwrap();
        let socket = TcpStream::connect_timeout(&receiver, Duration::from_secs(2)).unwrap();
        configure_socket(&socket).unwrap();
        let tls =
            rustls::ClientConnection::new(incoming_tls, "localhost".try_into().unwrap()).unwrap();
        let active = AtomicBool::new(false);
        let timing = TransferTiming::new(&active, Duration::from_secs(5), None);
        send_file(
            StreamOwned::new(tls, timing.wrap(socket)),
            &mut File::open(payload).unwrap(),
            &header,
            size,
            &timing,
            |_, _| {},
        )
        .unwrap();
        let directory = callbacks.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(directory.join("子目录/空").is_dir());
        assert_eq!(
            fs::read(directory.join("子目录/反向.bin")).unwrap(),
            b"from Host"
        );
        assert!(bind_events.try_recv().is_err());
        companion.join().unwrap();
    }

    #[test]
    fn file_session_waiting_for_host_authorization_can_be_cancelled() {
        let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = endpoint.local_addr().unwrap();
        let (peer, tls) = crate::native_session::paired_fixture(address, FIXTURE_HOST);
        let session = FileSession::from_paired(peer, None).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let running = Arc::clone(&cancel);
        let (done, ended) = std::sync::mpsc::channel();
        let sender = thread::spawn(move || {
            let result = session.send_via(
                address.port(),
                &[PathBuf::from("unused-fixture.bin")],
                &running,
                |_| panic!("cancelled before opening a file"),
            );
            done.send(result).unwrap();
        });
        let (held, _) = read_bind_request(&endpoint, tls);
        cancel.store(true, Ordering::Release);
        // Keep the Host connection open so a quick return proves cancellation, not EOF.
        let result = ended.recv_timeout(Duration::from_secs(2));
        drop(held);
        sender.join().unwrap();
        assert_eq!(result.unwrap(), Err("文件传输已取消。".into()));
    }

    #[derive(Default)]
    struct MemoryConnection {
        read: Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    impl Read for MemoryConnection {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.read.read(bytes)
        }
    }

    impl Write for MemoryConnection {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.written.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn negotiates_legacy_and_desktop_ports_and_requires_tls_v2() {
        let reply = |receiver| {
            serde_json::to_vec(&serde_json::json!({
                "token": TOKEN, "port": 48012, "transport": "tls-v2", "receiverPort": receiver
            }))
            .unwrap()
        };
        assert_eq!(
            Authorization::from_reply(&reply(None)).unwrap().port,
            STANDARD_PORT
        );
        assert_eq!(
            Authorization::from_reply(&reply(Some(DESKTOP_PORT)))
                .unwrap()
                .receiver_port,
            Some(DESKTOP_PORT)
        );
        assert!(Authorization::from_reply(&reply(Some(22))).is_err());
        assert!(
            Authorization::from_reply(br#"{"token":"123","port":48012,"transport":"tcp"}"#)
                .is_err()
        );

        let request = BindRequest {
            device_id: DEVICE,
            device_name: "桌面电脑",
            refresh_only: true,
            transport: TRANSFER_MODE,
            receiver_port: None,
            directory_v1: None,
        };
        let json = serde_json::to_value(request).unwrap();
        assert_eq!(json.get("deviceName").unwrap(), "桌面电脑");
        assert_eq!(json.get("refreshOnly").unwrap(), true);
        assert!(json.get("receiverPort").is_none());
        assert!(json.get("directoryV1").is_none());
    }

    #[test]
    fn upload_requires_a_saved_ack_and_writes_the_android_compatible_frame() {
        let stopped = AtomicBool::new(false);
        let timing = TransferTiming::new(&stopped, TRANSFER_IDLE, None);
        let body = b"payload";
        let header = encode_header(DEVICE, TOKEN, "共享.txt", body.len() as u64).unwrap();
        for ack in [vec![1], vec![0], vec![]] {
            let mut connection = MemoryConnection {
                read: Cursor::new(ack.clone()),
                ..Default::default()
            };
            let mut events = Vec::new();
            let completed = send_file(
                &mut connection,
                &mut body.as_slice(),
                &header,
                body.len() as u64,
                &timing,
                |sent, saved| events.push((sent, saved)),
            )
            .is_ok();
            assert_eq!(completed, ack == [1]);
            assert_eq!(events.last(), Some(&(body.len() as u64, ack == [1])));
            let mut frame = connection.written.as_slice();
            assert_eq!(&frame[..8], b"PIULINK1");
            assert_eq!(
                read_header(&mut frame, DEVICE, |wire| require_token(wire, TOKEN)).unwrap(),
                ("共享.txt".to_owned(), 7, Kind::File)
            );
            assert_eq!(frame, body);
        }
        stopped.store(true, Ordering::Release);
        let result = send_file(
            MemoryConnection::default(),
            &mut body.as_slice(),
            &header,
            body.len() as u64,
            &timing,
            |_, _| panic!("cancelled transfer sent progress"),
        );
        assert_eq!(result.unwrap_err(), "文件传输已取消。");
    }

    #[test]
    fn interrupted_or_malformed_directory_never_leaves_a_visible_or_temporary_tree() {
        let scratch = Scratch::new();
        fs::create_dir_all(&scratch.0).unwrap();
        let stopped = AtomicBool::new(false);
        for (size, body) in [(40, b"incomplete".as_slice()), (8, b"bad-data".as_slice())] {
            let header =
                encode_payload_header(DEVICE, TOKEN, "项目", size, Kind::Directory).unwrap();
            let mut bytes = header.to_vec();
            bytes.extend_from_slice(body);
            let mut stream = MemoryConnection {
                read: Cursor::new(bytes),
                ..Default::default()
            };
            let timing = TransferTiming::new(&stopped, TRANSFER_IDLE, None);
            let result = receive_file(
                &mut stream,
                &scratch.0,
                DEVICE,
                |wire| require_token(wire, TOKEN),
                &timing,
                |_| panic!("an invalid directory must not be announced"),
            );
            assert!(result.is_err());
            assert_eq!(stream.written, [0]);
            assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
        }
    }

    #[test]
    fn receive_acks_only_complete_authorized_files_and_deduplicates() {
        struct TempInbox(PathBuf);
        impl Drop for TempInbox {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let inbox = TempInbox(
            env::temp_dir().join(format!("piulink-rust-files-{:016x}", rand::random::<u64>())),
        );
        fs::create_dir(&inbox.0).unwrap();
        let stopped = AtomicBool::new(false);
        let timing = TransferTiming::new(&stopped, HANDSHAKE_TIMEOUT, Some(TRANSFER_LIMIT));

        let file = "../报告.txt";
        let feed = |token: &str, body: &[u8], size| {
            let header = encode_header(DEVICE, token, file, size).unwrap();
            let mut wire = header.to_vec();
            wire.extend_from_slice(body);
            MemoryConnection {
                read: Cursor::new(wire),
                ..Default::default()
            }
        };
        for mut invalid in [
            feed(TOKEN, b"short", 10),
            feed("abcdef0123456789abcdef0123456789", b"payload", 7),
        ] {
            assert!(receive_file(
                &mut invalid,
                &inbox.0,
                DEVICE,
                |wire| require_token(wire, TOKEN),
                &timing,
                |_| panic!("invalid transfer reported as saved")
            )
            .is_err());
            assert_eq!(invalid.written, [0]);
            assert_eq!(fs::read_dir(&inbox.0).unwrap().count(), 0);
        }

        let mut saved = Vec::new();
        for payload in [b"first".as_slice(), b"first", b"second"] {
            let mut connection = feed(TOKEN, payload, payload.len() as u64);
            receive_file(
                &mut connection,
                &inbox.0,
                DEVICE,
                |wire| require_token(wire, TOKEN),
                &timing,
                |path| {
                    assert_eq!(fs::read(&path).unwrap(), payload);
                    assert_eq!(path.parent(), Some(inbox.0.as_path()));
                    saved.push(path);
                },
            )
            .unwrap();
            assert_eq!(connection.written, [1]);
        }
        assert_eq!(saved[0], saved[1]);
        assert_ne!(saved[0], saved[2]);
        assert_eq!(fs::read_dir(&inbox.0).unwrap().count(), 2);
    }

    #[test]
    fn direct_listener_accepts_ipv4_and_ipv6() {
        let listener = listen(Ipv6Addr::UNSPECIFIED.into(), 0).unwrap();
        let port = listener.local_addr().unwrap().port();
        for ip in [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()] {
            let target = SocketAddr::new(ip, port);
            let _connected = TcpStream::connect_timeout(&target, Duration::from_secs(2)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match listener.accept() {
                    Ok(_) => break,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("cannot accept {target}: {error}"),
                }
            }
        }
    }
}
