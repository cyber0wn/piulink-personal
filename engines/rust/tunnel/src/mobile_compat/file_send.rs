use super::{certificate_pin, connect_tcp, hex_upper, pinned_http_call, pinned_tls_config};
use crate::{DEFAULT_TCP_PORTS, DESKTOP_FILE_RECEIVE_PORT, FILE_TRANSFER_PORT};
use rustls::{pki_types::ServerName, ClientConnection, StreamOwned};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    net::{IpAddr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const TRANSPORT: &str = "tls-v2";
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(300);
const IDLE: Duration = Duration::from_secs(120);
const SAVE_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileGrantRequest<'a> {
    device_id: &'a str,
    device_name: &'a str,
    transport: &'static str,
    refresh_only: bool,
}

#[derive(Deserialize)]
struct FileGrant {
    status: String,
    transport: String,
    port: u16,
    token: String,
}

impl Drop for FileGrant {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.token);
    }
}

pub(crate) struct FileSend<'a> {
    pub host: &'a str,
    pub companion_port: u16,
    pub tunnel_file_port: u16,
    pub host_certificate: &'a [u8],
    pub client_certificate_pem: &'a [u8],
    pub client_key_pem: &'a [u8],
    pub device_name: &'a str,
    pub path: &'a Path,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileSendError {
    Failed(String),
    SaveUnconfirmed,
}

impl From<String> for FileSendError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for FileSendError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

fn send_active(active: &impl Fn() -> bool) -> Result<(), String> {
    if active() {
        Ok(())
    } else {
        Err("File transfer cancelled.".into())
    }
}

pub(crate) fn send(
    request: FileSend<'_>,
    active: impl Fn() -> bool,
    mut progress: impl FnMut(u64, u64),
) -> Result<(), FileSendError> {
    send_active(&active)?;
    let is_loopback = request
        .host
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    let tunnel_port = match (request.tunnel_file_port, is_loopback) {
        (0, false) => None,
        (port, true)
            if port >= 1024
                && port != FILE_TRANSFER_PORT
                && port != DESKTOP_FILE_RECEIVE_PORT
                && !DEFAULT_TCP_PORTS.contains(&port) =>
        {
            Some(port)
        }
        _ => return Err("The selected invitation has no verified file route.".into()),
    };
    if request.companion_port == 0 {
        return Err("The paired host did not advertise a companion service.".into());
    }
    let name = request
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| (1..=512).contains(&name.len()) && !name.chars().any(char::is_control))
        .ok_or("The selected file name is invalid.")?;
    let mut file = File::open(request.path).map_err(|_| "The selected file cannot be read.")?;
    let metadata = file
        .metadata()
        .map_err(|_| "The selected file cannot be read.")?;
    let size = metadata.len();
    if !metadata.is_file() || size > MAX_FILE_BYTES {
        return Err("Choose a single file no larger than 2 GiB.".into());
    }
    if size > 0 {
        progress(0, size);
    }

    let pin = certificate_pin(request.host_certificate)?;
    let (config, client_der) =
        pinned_tls_config(&pin, request.client_certificate_pem, request.client_key_pem)?;
    let device_id = format!("ios-{}", hex_upper(&Sha256::digest(client_der)));
    let device_name: String = request
        .device_name
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect();
    let body = serde_json::to_vec(&FileGrantRequest {
        device_id: &device_id,
        device_name: if device_name.trim().is_empty() {
            "PiuLink iOS"
        } else {
            device_name.trim()
        },
        transport: TRANSPORT,
        refresh_only: true,
    })
    .map_err(|_| "Could not prepare the file transfer request.")?;
    let response = pinned_http_call(
        request.host,
        request.companion_port,
        &pin,
        request.client_certificate_pem,
        request.client_key_pem,
        "/v1/transfer/pair",
        "application/json",
        Some(&body),
        Duration::from_secs(8),
        4096,
    );
    send_active(&active)?;
    let (status, raw) = response.map_err(|_| "Could not connect to the paired host.")?;
    let raw = Zeroizing::new(raw);
    match status {
        200..=299 => {}
        401 | 403 => {
            return Err("The host did not authorize file transfers for this device.".into())
        }
        404 | 409 => return Err("This host does not support authenticated file transfers.".into()),
        _ => return Err(format!("The host file service returned HTTP {status}.").into()),
    }
    let grant: FileGrant = serde_json::from_slice(&raw)
        .map_err(|_| "The host returned invalid file authorization.")?;
    if grant.status != "ready"
        || grant.transport != TRANSPORT
        || grant.port < 1024
        || !(32..=128).contains(&grant.token.len())
        || !grant
            .token
            .bytes()
            .all(|byte| (b'!'..=b'~').contains(&byte))
        || (tunnel_port.is_some() && grant.port != FILE_TRANSFER_PORT)
    {
        return Err("The host returned invalid file authorization.".into());
    }

    let socket = connect_tcp(
        request.host,
        tunnel_port.unwrap_or(grant.port),
        Duration::from_secs(4),
    )
    .map_err(|_| "Could not reach the host file receiver.")?;
    socket
        .set_read_timeout(Some(POLL))
        .and_then(|()| socket.set_write_timeout(Some(POLL)))
        .map_err(|_| "Could not configure the file connection.")?;
    let connection = ClientConnection::new(config, ServerName::try_from("piulink").unwrap())
        .map_err(|_| "Could not start the secure file connection.")?;
    let mut stream = StreamOwned::new(
        connection,
        TransferSocket {
            socket,
            active: &active,
            deadline: Instant::now() + Duration::from_secs(10),
        },
    );
    let handshake = stream.conn.complete_io(&mut stream.sock);
    send_active(&active)?;
    handshake.map_err(|_| "Could not verify the paired file receiver.")?;
    if !stream
        .conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .is_some_and(|cert| bool::from(cert.as_ref().ct_eq(request.host_certificate)))
    {
        return Err("The file receiver certificate differs from the saved pairing.".into());
    }

    let payload = write_payload(
        &mut stream,
        &mut file,
        &device_id,
        &grant.token,
        name,
        size,
        &mut progress,
    );
    if payload.is_err() {
        send_active(&active)?;
        return Err("The file transfer stopped before sending the complete file.".into());
    }
    // The TLS writer has accepted every byte. A flush failure can leave the receiver
    // with the whole file and no way to return the receipt.
    stream.flush().map_err(|_| FileSendError::SaveUnconfirmed)?;
    progress(size, size);

    stream.sock.deadline = Instant::now() + SAVE_TIMEOUT;
    let mut ack = [0];
    let receipt = stream.read_exact(&mut ack).or_else(|error| {
        if error.kind() != io::ErrorKind::ConnectionAborted || active() {
            return Err(error);
        }
        // The payload is already sent. Give an in-flight receipt one polling interval
        // to arrive before reporting that cancellation left the save status unknown.
        stream.sock.active = &|| true;
        stream.sock.deadline = Instant::now() + POLL;
        stream.read_exact(&mut ack)
    });
    match (receipt, ack) {
        (Ok(()), [1]) => Ok(()),
        (Ok(()), [0]) => Err("The host did not save the selected file.".into()),
        _ => Err(FileSendError::SaveUnconfirmed),
    }
}

fn write_payload(
    stream: &mut StreamOwned<ClientConnection, TransferSocket<'_>>,
    file: &mut File,
    device: &str,
    token: &str,
    name: &str,
    size: u64,
    progress: &mut impl FnMut(u64, u64),
) -> io::Result<()> {
    let mut header = [0; 22];
    header[..8].copy_from_slice(b"PIULINK1");
    header[8..10].copy_from_slice(&(device.len() as u16).to_be_bytes());
    header[10..12].copy_from_slice(&(token.len() as u16).to_be_bytes());
    header[12..14].copy_from_slice(&(name.len() as u16).to_be_bytes());
    header[14..22].copy_from_slice(&size.to_be_bytes());
    stream.sock.deadline = Instant::now() + IDLE;
    stream.write_all(&header)?;
    stream.write_all(device.as_bytes())?;
    stream.write_all(token.as_bytes())?;
    stream.write_all(name.as_bytes())?;
    let mut chunk = [0; 65536];
    let mut sent = 0;
    let mut reported = Instant::now();
    while sent < size {
        let length = (size - sent).min(chunk.len() as u64) as usize;
        file.read_exact(&mut chunk[..length])?;
        stream.sock.deadline = Instant::now() + IDLE;
        stream.write_all(&chunk[..length])?;
        sent += length as u64;
        if sent < size && reported.elapsed() >= POLL {
            progress(sent, size);
            reported = Instant::now();
        }
    }
    Ok(())
}

struct TransferSocket<'a> {
    socket: TcpStream,
    active: &'a dyn Fn() -> bool,
    deadline: Instant,
}

impl TransferSocket<'_> {
    fn poll<T>(&mut self, mut io: impl FnMut(&mut TcpStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            if !(self.active)() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match io(&mut self.socket) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for TransferSocket<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.poll(|socket| socket.read(buffer))
    }
}

impl Write for TransferSocket<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.poll(|socket| socket.write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.poll(TcpStream::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{
        pki_types::PrivateKeyDer, server::WebPkiClientVerifier, RootCertStore, ServerConfig,
        ServerConnection,
    };
    use std::{
        cell::Cell,
        fs,
        io::{BufRead, BufReader},
        net::TcpListener,
        path::PathBuf,
        sync::{mpsc, Arc},
        thread,
    };

    struct FixtureFile(PathBuf);

    impl Drop for FixtureFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn accept(
        listener: TcpListener,
        config: Arc<ServerConfig>,
    ) -> StreamOwned<ServerConnection, TcpStream> {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match listener.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    return StreamOwned::new(ServerConnection::new(config).unwrap(), socket);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("File fixture did not accept a connection: {error}"),
            }
        }
    }

    fn exercise_receipt(
        file: &'static [u8],
        ack: Option<u8>,
        cancel_after_payload: bool,
    ) -> Result<(), FileSendError> {
        let host = rcgen::generate_simple_self_signed(vec!["piulink".into()]).unwrap();
        let client = rcgen::generate_simple_self_signed(vec!["client".into()]).unwrap();
        let mut client_roots = RootCertStore::empty();
        client_roots.add(client.cert.der().clone()).unwrap();
        let authenticator = WebPkiClientVerifier::builder(Arc::new(client_roots))
            .build()
            .unwrap();
        let config = Arc::new(
            ServerConfig::builder()
                .with_client_cert_verifier(authenticator)
                .with_single_cert(
                    vec![host.cert.der().clone()],
                    PrivateKeyDer::try_from(host.signing_key.serialize_der()).unwrap(),
                )
                .unwrap(),
        );
        let companion = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let companion_port = companion.local_addr().unwrap().port();
        let data = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let tunnel_file_port = data.local_addr().unwrap().port();
        let client_id = format!(
            "ios-{}",
            hex_upper(&Sha256::digest(client.cert.der().as_ref()))
        );
        let config2 = config.clone();
        let client_id2 = client_id.clone();
        let auth_peer = thread::spawn(move || {
            let mut connection = BufReader::new(accept(companion, config2));
            let mut line = String::new();
            connection.read_line(&mut line).unwrap();
            assert_eq!(line, "POST /v1/transfer/pair HTTP/1.1\r\n");
            let mut bytes = 0;
            loop {
                line.clear();
                assert_ne!(connection.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    bytes = value.trim().parse().unwrap();
                }
            }
            assert!(bytes < 4096);
            let mut request = vec![0; bytes];
            connection.read_exact(&mut request).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["deviceId"], client_id2);
            assert_eq!(request["transport"], TRANSPORT);
            assert_eq!(request["refreshOnly"], true);
            assert!(request.get("receiverPort").is_none());
            let body = serde_json::json!({
                "status": "ready", "token": "T".repeat(64),
                "port": FILE_TRANSFER_PORT, "transport": TRANSPORT
            })
            .to_string();
            let stream = connection.get_mut();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
            stream.flush().unwrap();
            stream.conn.send_close_notify();
            stream.flush().unwrap();
        });

        let fixture = FixtureFile(
            std::env::temp_dir().join(format!("piulink-send-{}.txt", uuid::Uuid::new_v4())),
        );
        let expected_name = fixture.0.file_name().unwrap().as_encoded_bytes().to_vec();
        fs::write(&fixture.0, file).unwrap();
        let (ack_sent, ack_ready) = mpsc::channel();
        let data_peer = thread::spawn(move || {
            let mut connection = accept(data, config);
            let mut header = [0; 22];
            connection.read_exact(&mut header).unwrap();
            assert_eq!(&header[..8], b"PIULINK1");
            assert_eq!(
                u16::from_be_bytes(header[8..10].try_into().unwrap()) as usize,
                client_id.len()
            );
            assert_eq!(u16::from_be_bytes(header[10..12].try_into().unwrap()), 64);
            assert_eq!(
                u16::from_be_bytes(header[12..14].try_into().unwrap()) as usize,
                expected_name.len()
            );
            assert_eq!(
                u64::from_be_bytes(header[14..22].try_into().unwrap()),
                file.len() as u64
            );
            let mut payload = vec![0; client_id.len() + 64 + expected_name.len() + file.len()];
            connection.read_exact(&mut payload).unwrap();
            assert_eq!(
                payload,
                [
                    client_id.into_bytes(),
                    vec![b'T'; 64],
                    expected_name,
                    file.to_vec()
                ]
                .concat(),
            );
            if let Some(ack) = ack {
                connection.write_all(&[ack]).unwrap();
                connection.flush().unwrap();
                ack_sent.send(()).unwrap();
            } else if cancel_after_payload {
                // Keep the connection open until cancellation is handled by the sender.
                assert!(matches!(connection.read(&mut [0]), Ok(0) | Err(_)));
            }
        });

        let mut updates = Vec::new();
        let active = Cell::new(true);
        let result = send(
            FileSend {
                host: "127.0.0.1",
                companion_port,
                tunnel_file_port,
                host_certificate: host.cert.der().as_ref(),
                client_certificate_pem: client.cert.pem().as_bytes(),
                client_key_pem: client.signing_key.serialize_pem().as_bytes(),
                device_name: "iPhone",
                path: &fixture.0,
            },
            || active.get(),
            |count, size| {
                updates.push((count, size));
                if cancel_after_payload && count == size {
                    if ack.is_some() {
                        // Make the concurrent receipt deterministic even on a busy test machine.
                        ack_ready.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    active.set(false);
                }
            },
        );
        auth_peer.join().unwrap();
        data_peer.join().unwrap();
        if file.is_empty() {
            assert_eq!(updates, [(0, 0)]);
        } else {
            assert_eq!(
                updates,
                [
                    (0, file.len() as u64),
                    (file.len() as u64, file.len() as u64)
                ]
            );
        }
        result
    }

    #[test]
    fn paired_receiver_requires_a_saved_receipt() {
        assert_eq!(exercise_receipt(b"fixture", Some(1), false), Ok(()));
        assert_eq!(
            exercise_receipt(b"fixture", Some(0), false),
            Err("The host did not save the selected file.".into())
        );
        assert_eq!(
            exercise_receipt(b"fixture", Some(2), false),
            Err(FileSendError::SaveUnconfirmed)
        );
    }

    #[test]
    fn empty_file_reports_completion_and_requires_a_saved_receipt() {
        assert_eq!(exercise_receipt(b"", Some(1), false), Ok(()));
        assert_eq!(
            exercise_receipt(b"", None, false),
            Err(FileSendError::SaveUnconfirmed)
        );
    }

    #[test]
    fn cancellation_after_payload_preserves_confirmed_and_unconfirmed_saves() {
        assert_eq!(exercise_receipt(b"", Some(1), true), Ok(()));
        assert_eq!(
            exercise_receipt(b"", None, true),
            Err(FileSendError::SaveUnconfirmed)
        );
        assert_eq!(
            exercise_receipt(b"fixture", None, true),
            Err(FileSendError::SaveUnconfirmed)
        );
    }
}
