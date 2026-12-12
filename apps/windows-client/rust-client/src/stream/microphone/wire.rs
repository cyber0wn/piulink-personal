use super::{Failure, FRAME_BYTES};
use crate::native_session::PairedHost;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rustls::ClientConnection;
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PROTOCOL: &str = "piulink-microphone-v1";
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);
// Allow for the Host’s first USB device enumeration and post-attach session check.
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(25);
const ACK_TIMEOUT: Duration = Duration::from_secs(5);
const HEADER_LIMIT: usize = 8 * 1024;
const MAX_IN_FLIGHT: u64 = 20;
const ACK_INTERVAL: u64 = 5;

pub(super) struct Transport {
    socket: TcpStream,
    connection: ClientConnection,
    device_name: String,
    sent: u64,
    acknowledged: u64,
    ack_deadline: Option<Instant>,
}

impl Transport {
    pub(super) fn open(
        host: &PairedHost,
        port: u16,
        session_id: &str,
        backend: &str,
        cancel: &AtomicBool,
    ) -> Result<Self, Failure> {
        let session = Uuid::parse_str(session_id).map_err(|_| Failure::InactiveSession)?;
        if !session.to_string().eq_ignore_ascii_case(session_id) {
            return Err(Failure::InactiveSession);
        }
        let mut peer = host.peer_addr();
        peer.set_port(port);
        let mut stream = host
            .connect_tls(port, Instant::now() + OPEN_TIMEOUT, Some(cancel))
            .map_err(|_| Failure::SecureConnection)?;
        stream.sock.set_deadline(Instant::now() + UPGRADE_TIMEOUT);
        let selection = match backend {
            "" => String::new(),
            "usbip" | "wasapi" => format!("X-PiuLink-Microphone-Backend: {backend}\r\n"),
            _ => return Err(Failure::UnsupportedBackend),
        };
        let request = format!(
            "GET /v1/microphone HTTP/1.1\r\nHost: {peer}\r\nConnection: Upgrade\r\n\
             Upgrade: {PROTOCOL}\r\nX-PiuLink-Session: {session}\r\n{selection}\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.flush())
            .map_err(disconnected)?;
        let device_name = read_upgrade(&mut stream, backend)?;
        let (mut connection, socket) = stream.into_parts();
        let socket = socket.into_inner();
        socket.set_nodelay(true).map_err(disconnected)?;
        socket.set_nonblocking(true).map_err(disconnected)?;
        connection.set_buffer_limit(Some(FRAME_BYTES * 2));
        Ok(Self {
            socket,
            connection,
            device_name,
            sent: 0,
            acknowledged: 0,
            ack_deadline: None,
        })
    }

    pub(super) fn started(&self) -> bool {
        self.acknowledged > 0
    }

    pub(super) fn take_device_name(&mut self) -> String {
        std::mem::take(&mut self.device_name)
    }

    pub(super) fn send(&mut self, frame: &[u8]) -> Result<(), Failure> {
        // Drop current speech when the peer falls behind. Only a fully accepted TLS frame
        // may enter the bounded send buffer, so no truncated PCM can reach the Host.
        if self.sent - self.acknowledged >= MAX_IN_FLIGHT || self.connection.wants_write() {
            return Ok(());
        }
        self.connection
            .writer()
            .write_all(frame)
            .map_err(disconnected)?;
        self.sent += 1;
        self.ack_deadline
            .get_or_insert_with(|| Instant::now() + ACK_TIMEOUT);
        self.flush()
    }

    pub(super) fn pump(&mut self) -> Result<(), Failure> {
        self.flush()?;
        if self.connection.wants_read() {
            match self.connection.read_tls(&mut self.socket) {
                Ok(0) => return Err(Failure::Disconnected),
                Ok(_) => self
                    .connection
                    .process_new_packets()
                    .map(|_| ())
                    .map_err(|_| Failure::Disconnected)?,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(disconnected(error)),
            }
        }
        let mut bytes = [0; 32];
        match self.connection.reader().read(&mut bytes) {
            Ok(0) => return Err(Failure::Disconnected),
            Ok(length) => {
                for &byte in &bytes[..length] {
                    self.accept_ack(byte)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(disconnected(error)),
        }
        if self.ack_deadline.is_some_and(|at| Instant::now() >= at) {
            return Err(Failure::Disconnected);
        }
        Ok(())
    }

    fn accept_ack(&mut self, byte: u8) -> Result<(), Failure> {
        let received = if self.acknowledged == 0 {
            1
        } else {
            ACK_INTERVAL
        };
        if byte != 1 || self.sent - self.acknowledged < received {
            return Err(Failure::Disconnected);
        }
        self.acknowledged += received;
        self.ack_deadline = (self.sent != self.acknowledged).then(|| Instant::now() + ACK_TIMEOUT);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Failure> {
        if self.connection.wants_write() {
            match self.connection.write_tls(&mut self.socket) {
                Ok(0) => return Err(Failure::Disconnected),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(disconnected(error)),
            }
        }
        Ok(())
    }
}

fn read_upgrade(input: &mut impl Read, backend: &str) -> Result<String, Failure> {
    let mut header = Vec::with_capacity(256);
    while header.len() < HEADER_LIMIT {
        let mut byte = [0];
        input.read_exact(&mut byte).map_err(disconnected)?;
        if !matches!(byte[0], b'\r' | b'\n' | b' '..=b'~') {
            return Err(Failure::Disconnected);
        }
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            return parse_upgrade(&header, backend);
        }
    }
    Err(Failure::Disconnected)
}

fn parse_upgrade(header: &[u8], backend: &str) -> Result<String, Failure> {
    let mut fields = [httparse::EMPTY_HEADER; 16];
    let mut response = httparse::Response::new(&mut fields);
    if !response
        .parse(header)
        .map_err(|_| Failure::Disconnected)?
        .is_complete()
    {
        return Err(Failure::Disconnected);
    }
    match response.code {
        Some(101) => {}
        Some(400 | 403) => return Err(Failure::InactiveSession),
        Some(404) => return Err(Failure::UpdateHost),
        Some(409) => return Err(Failure::HostBusy),
        Some(503) => return Err(Failure::VirtualInput),
        _ => return Err(Failure::Disconnected),
    }
    let field = |name: &str| {
        let mut values = response
            .headers
            .iter()
            .filter(|field| field.name.eq_ignore_ascii_case(name));
        let value = values.next().ok_or(Failure::Disconnected)?;
        if values.next().is_some() {
            return Err(Failure::Disconnected);
        }
        Ok(value.value)
    };
    if !field("Connection")?.eq_ignore_ascii_case(b"Upgrade")
        || field("Upgrade")? != PROTOCOL.as_bytes()
    {
        return Err(Failure::Disconnected);
    }
    let acknowledged = field("X-PiuLink-Microphone-Backend").ok();
    if !backend.is_empty() && acknowledged != Some(backend.as_bytes()) {
        return Err(Failure::UnsupportedBackend);
    }
    let name = STANDARD
        .decode(field("X-PiuLink-Input")?)
        .map_err(|_| Failure::Disconnected)?;
    let name = String::from_utf8(name).map_err(|_| Failure::Disconnected)?;
    if name.trim().is_empty()
        || name.encode_utf16().count() > 256
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(Failure::Disconnected);
    }
    Ok(if acknowledged == Some(b"usbip") { format!("{name}（USB/IP）") } else { name })
}

fn disconnected(_: io::Error) -> Failure {
    Failure::Disconnected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_session::paired_fixture;
    use rustls::{ServerConnection, StreamOwned};
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::mpsc,
        thread,
    };

    const ID: &str = "6440a733-0212-492d-a919-7682f25bcb48";

    fn fixture_response(name: &str) -> String {
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: {PROTOCOL}\r\nX-PiuLink-Input: {}\r\n\r\n",
            STANDARD.encode(name),
        )
    }

    #[test]
    fn upgrade_requires_a_single_valid_device_name_and_matching_protocol() {
        let text = fixture_response("PiuLink 虚拟麦克风");
        assert_eq!(
            read_upgrade(&mut text.as_bytes(), "").unwrap(),
            "PiuLink 虚拟麦克风"
        );
        assert_eq!(read_upgrade(&mut text.as_bytes(), "usbip"), Err(Failure::UnsupportedBackend));
        let usb = text.replace("X-PiuLink-Input:", "X-PiuLink-Microphone-Backend: usbip\r\nX-PiuLink-Input:");
        assert_eq!(read_upgrade(&mut usb.as_bytes(), "usbip").unwrap(), "PiuLink 虚拟麦克风（USB/IP）");
        assert_eq!(read_upgrade(&mut usb.as_bytes(), "wasapi"), Err(Failure::UnsupportedBackend));
        let invalid = fixture_response("name\nforged status");
        assert_eq!(
            read_upgrade(&mut invalid.as_bytes(), ""),
            Err(Failure::Disconnected)
        );
        let duplicate = text.replace(
            "Connection: Upgrade",
            "Connection: Upgrade\r\nConnection: Upgrade",
        );
        assert_eq!(
            read_upgrade(&mut duplicate.as_bytes(), ""),
            Err(Failure::Disconnected)
        );
        assert_eq!(
            read_upgrade(&mut b"HTTP/1.1 404 Not Found\r\n\r\n".as_slice(), ""),
            Err(Failure::UpdateHost)
        );
        assert_eq!(
            read_upgrade(&mut b"HTTP/1.1 503 Unavailable\r\n\r\n".as_slice(), ""),
            Err(Failure::VirtualInput)
        );
    }

    #[test]
    fn pinned_tls_uses_host_upgrade_and_exchanges_android_pcm_frames() {
        loopback_roundtrip("", Duration::ZERO);
    }

    #[test]
    #[ignore = "includes a simulated slow Windows USB enumeration"]
    fn slow_usb_attachment_survives_the_network_connect_deadline() {
        loopback_roundtrip("usbip", OPEN_TIMEOUT + Duration::from_millis(500));
    }

    fn loopback_roundtrip(backend: &'static str, attach_delay: Duration) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let (host, config) = paired_fixture(addr, ID);
        let (confirmed, received) = mpsc::channel();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let tls = StreamOwned::new(ServerConnection::new(config).unwrap(), socket);
            let mut tls = BufReader::new(tls);
            let mut header = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(tls.read_line(&mut line).unwrap(), 0);
                header.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            assert!(header.starts_with("GET /v1/microphone HTTP/1.1\r\n"));
            assert!(header.contains(&format!(
                "Upgrade: {PROTOCOL}\r\nX-PiuLink-Session: {ID}\r\n"
            )));
            let mut response = fixture_response("Fixture virtual input");
            if !backend.is_empty() {
                assert!(header.contains(&format!("X-PiuLink-Microphone-Backend: {backend}\r\n")));
                thread::sleep(attach_delay);
                response = response.replace("X-PiuLink-Input:", &format!("X-PiuLink-Microphone-Backend: {backend}\r\nX-PiuLink-Input:"));
            }
            tls.get_mut()
                .write_all(response.as_bytes())
                .unwrap();
            let mut frame = [0; FRAME_BYTES];
            for index in 0..6u8 {
                tls.read_exact(&mut frame).unwrap();
                assert_eq!(frame, [index; FRAME_BYTES]);
                if index == 0 || index == 5 {
                    tls.get_mut().write_all(&[1]).unwrap();
                    tls.get_mut().flush().unwrap();
                }
            }
            confirmed.send(()).unwrap();
            assert_eq!(
                tls.read(&mut [0]).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        });
        let mut transport =
            Transport::open(&host, addr.port(), ID, backend, &AtomicBool::new(false)).unwrap();
        assert_eq!(transport.take_device_name(), if backend == "usbip" { "Fixture virtual input（USB/IP）" } else { "Fixture virtual input" });
        assert!(!transport.started());
        for index in 0..6u8 {
            transport.send(&[index; FRAME_BYTES]).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while transport.connection.wants_write() || (index == 0 && !transport.started()) {
                assert!(Instant::now() < deadline);
                transport.pump().unwrap();
                thread::sleep(Duration::from_millis(2));
            }
        }
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while transport.acknowledged != 6 {
            assert!(Instant::now() < deadline);
            transport.pump().unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        drop(transport);
        server.join().unwrap();
    }
}
