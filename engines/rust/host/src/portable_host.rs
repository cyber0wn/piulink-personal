use std::{
    collections::{HashMap, HashSet},
    env,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use rustls::{ServerConnection, StreamOwned};

use crate::{
    app_id,
    codec_support::CodecSupport,
    identity::Identity,
    media_udp::MediaUdp,
    platform::{self, HostPlatformBackend},
    portable_stream::PortableStream,
    rtsp_record, Query,
};

const UDP_VIDEO_BATCH_SIZE: usize = 24;
const UDP_VIDEO_BATCH_SLEEP: Duration = Duration::from_micros(100);
const UDP_VIDEO_WOULD_BLOCK_RETRIES: usize = 32;
const UDP_VIDEO_WOULD_BLOCK_SLEEP: Duration = Duration::from_micros(150);

#[derive(Default)]
pub(super) struct UdpVideoPacer {
    packets_in_batch: usize,
}

impl UdpVideoPacer {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn send_packet(
        &mut self,
        packet: &[u8],
        stopped: &AtomicBool,
        send: impl FnMut(&[u8]) -> io::Result<usize>,
    ) -> io::Result<bool> {
        self.send_packet_with_sleep(packet, stopped, send, thread::sleep)
    }

    fn send_packet_with_sleep(
        &mut self,
        packet: &[u8],
        stopped: &AtomicBool,
        mut send: impl FnMut(&[u8]) -> io::Result<usize>,
        mut sleep: impl FnMut(Duration),
    ) -> io::Result<bool> {
        if stopped.load(Ordering::Acquire) {
            return Ok(false);
        }
        if self.packets_in_batch >= UDP_VIDEO_BATCH_SIZE {
            sleep(UDP_VIDEO_BATCH_SLEEP);
            self.packets_in_batch = 0;
            if stopped.load(Ordering::Acquire) {
                return Ok(false);
            }
        }
        let mut attempts = 0usize;
        loop {
            if stopped.load(Ordering::Acquire) {
                return Ok(false);
            }
            match send(packet) {
                Ok(bytes) if bytes == packet.len() => {
                    self.packets_in_batch += 1;
                    return Ok(true);
                }
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "partial video datagram",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    attempts += 1;
                    if attempts >= UDP_VIDEO_WOULD_BLOCK_RETRIES || stopped.load(Ordering::Acquire)
                    {
                        return Ok(false);
                    }
                    sleep(UDP_VIDEO_WOULD_BLOCK_SLEEP);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

struct PortableSession {
    owner: Vec<u8>,
    stream: PortableStream,
}

struct PortableHost {
    identity: Identity,
    platform: Box<dyn HostPlatformBackend>,
    name: String,
    port: u16,
    connections: AtomicUsize,
    network: MediaUdp,
    used_keys: Mutex<HashSet<[u8; 32]>>,
    pending_session: Mutex<Option<PortableSession>>,
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn parse_query(uri: &str) -> (&str, Query) {
    let (path, raw_q) = uri.split_once('?').unwrap_or((uri, ""));
    let q = form_urlencoded::parse(raw_q.as_bytes())
        .into_owned()
        .collect::<HashMap<_, _>>();
    (path, q)
}

fn session_key(q: &Query) -> Option<([u8; 16], u32)> {
    let mut key = [0; 16];
    hex::decode_to_slice(q.get("rikey")?, &mut key).ok()?;
    let id = q.get("rikeyid")?.parse::<i64>().ok()?;
    (i64::from(i32::MIN)..=i64::from(u32::MAX))
        .contains(&id)
        .then_some((key, id as u32))
}

impl PortableHost {
    fn reserve_session_key(&self, key: &[u8; 16]) -> bool {
        use sha2::{Digest, Sha256};
        let fingerprint: [u8; 32] = Sha256::digest(key).into();
        let mut used = self.used_keys.lock().unwrap();
        used.len() < 65_536 && used.insert(fingerprint)
    }

    fn desktop_id() -> i32 {
        app_id::application_ids(b"Desktop", 0)[0]
    }

    fn server_info(&self, local_ip: IpAddr, authenticated: bool) -> String {
        let busy = self
            .pending_session
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| !s.stream.stopped.load(Ordering::Acquire));
        let current = if busy { Self::desktop_id() } else { 0 };
        let state = if busy {
            "SUNSHINE_SERVER_BUSY"
        } else {
            "SUNSHINE_SERVER_FREE"
        };
        let pair_status = i32::from(authenticated);
        let https_port = self.port.saturating_sub(5);
        let codecs = CodecSupport {
            hevc: 2,
            av1: 1,
            yuv444: [false; 3],
            yuv444_10: [false; 3],
            invalidate: false,
        };
        let displays = self.platform.enumerate_displays();
        let (dw, dh) = displays
            .first()
            .map_or((1920, 1080), |d| (d.width, d.height));
        let locked_tag = if authenticated {
            format!(
                "<PiuLinkLocked>{}</PiuLinkLocked>",
                u8::from(self.platform.is_screen_locked())
            )
        } else {
            String::new()
        };
        let mac = authenticated
            .then(|| self.platform.wake_mac(local_ip))
            .flatten()
            .unwrap_or_else(|| "00:00:00:00:00:00".into());
        format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
                "<root status_code=\"200\">",
                "<hostname>{}</hostname>",
                "<appversion>7.1.431.-1</appversion>",
                "<GfeVersion>3.23.0.74</GfeVersion>",
                "<uniqueid>{}</uniqueid>",
                "<HttpsPort>{}</HttpsPort>",
                "<ExternalPort>{}</ExternalPort>",
                "<MaxLumaPixelsHEVC>{}</MaxLumaPixelsHEVC>",
                "<mac>{}</mac>",
                "<LocalIP>{}</LocalIP>",
                "<ServerCodecModeSupport>{}</ServerCodecModeSupport>",
                "<PairStatus>{}</PairStatus>",
                "<currentgame>{}</currentgame>",
                "<state>{}</state>",
                "<SupportedDisplayMode><DisplayMode><Width>{}</Width><Height>{}</Height><RefreshRate>60</RefreshRate></DisplayMode></SupportedDisplayMode>",
                "{}",
                "</root>"
            ),
            escape_xml(&self.name),
            escape_xml(&self.identity.id),
            https_port,
            self.port,
            codecs.max_hevc_luma(),
            mac,
            local_ip,
            codecs.flags(),
            pair_status,
            current,
            state,
            dw,
            dh,
            locked_tag,
        )
    }

    fn serve_http_request(
        &self,
        stream: &mut dyn ReadWrite,
        peer: SocketAddr,
        local: SocketAddr,
        owner_der: Option<&[u8]>,
    ) -> Result<()> {
        let mut buf = [0u8; 16384];
        let mut used = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let header_end = loop {
            ensure!(
                std::time::Instant::now() < deadline,
                "HTTP header read timed out"
            );
            let n = stream.read(&mut buf[used..])?;
            if n == 0 {
                return Ok(());
            }
            used += n;
            if let Some(pos) = buf[..used].windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            ensure!(used < buf.len(), "HTTP header too large");
        };

        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        req.parse(&buf[..header_end])?;
        let method = req.method.unwrap_or("GET");
        let uri = req.path.unwrap_or("/");
        let (path, q) = parse_query(uri);
        let content_length = req
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .and_then(|s| s.trim().parse::<usize>().ok());
        let authenticated = match owner_der {
            Some(der) => self.identity.authorized(der).unwrap_or(false),
            None => false,
        };

        let (code, xml) = match path {
            "/piulink/auto-unlock" if method == "POST" => {
                if !authenticated {
                    buf.fill(0);
                    (
                        403,
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"403\"/>"
                            .into(),
                    )
                } else {
                    const MAX_UNLOCK_BODY: usize = 1024;
                    let total_len = content_length.unwrap_or(0);
                    if total_len == 0 || total_len > MAX_UNLOCK_BODY {
                        buf.fill(0);
                        (
                            400,
                            "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"400\"><auto_unlock>invalid</auto_unlock></root>"
                                .into(),
                        )
                    } else {
                        let mut raw_body =
                            zeroize::Zeroizing::new(Vec::with_capacity(total_len));
                        let already = &buf[header_end..used];
                        let take_now = already.len().min(total_len);
                        raw_body.extend_from_slice(&already[..take_now]);
                        if raw_body.len() < total_len {
                            let start = raw_body.len();
                            raw_body.resize(total_len, 0);
                            stream.read_exact(&mut raw_body[start..])?;
                        }
                        buf.fill(0);
                        #[derive(serde::Deserialize)]
                        struct AutoUnlockBody {
                            credential: String,
                        }
                        match serde_json::from_slice::<AutoUnlockBody>(&raw_body) {
                            Ok(payload)
                                if !payload.credential.is_empty()
                                    && payload.credential.encode_utf16().count() <= 128
                                    && !payload.credential.contains('\0') =>
                            {
                                let outcome = self.platform.trigger_auto_unlock(
                                    zeroize::Zeroizing::new(payload.credential),
                                );
                                (
                                    200,
                                    format!(
                                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><auto_unlock>{outcome}</auto_unlock></root>"
                                    ),
                                )
                            }
                            _ => (
                                400,
                                "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"400\"><auto_unlock>invalid</auto_unlock></root>"
                                    .into(),
                            ),
                        }
                    }
                }
            }
            "/serverinfo" => (200, self.server_info(local.ip(), authenticated)),
            "/pair" if authenticated && q.get("phrase").map(String::as_str) == Some("pairchallenge") => {
                (200, "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><paired>1</paired></root>".into())
            }
            "/pair" => (
                403,
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"403\"><paired>0</paired></root>".into(),
            ),
            "/unpair" => (
                200,
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"/>".into(),
            ),
            "/applist" if authenticated => {
                let id = Self::desktop_id();
                (
                    200,
                    format!(
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><App><IsHdrSupported>0</IsHdrSupported><AppTitle>Desktop</AppTitle><ID>{id}</ID></App></root>"
                    ),
                )
            }
            "/launch" | "/resume" if authenticated && session_key(&q).is_none() => (
                400,
                "<root status_code=\"400\" status_message=\"invalid session key\"/>".into(),
            ),
            "/launch" | "/resume" if authenticated => {
                let (ri_key, ri_key_id) = session_key(&q).context("invalid session key")?;
                let mut pending = self.pending_session.lock().unwrap();
                let owner = owner_der.context("missing authenticated owner")?;
                if pending.as_ref().is_some_and(|p| !p.stream.stopped.load(Ordering::Acquire)
                    && p.owner != owner) {
                    (409, "<root status_code=\"409\" status_message=\"session busy\"/>".into())
                } else if !self.reserve_session_key(&ri_key) {
                    (400, "<root status_code=\"400\" status_message=\"new session key required\"/>".into())
                } else {
                drop(pending.take());
                let stream = PortableStream::new(&self.network, local, peer, self.port, ri_key, ri_key_id)?;
                *pending = Some(PortableSession { owner: owner.to_vec(), stream });
                let rtsp_port = self.port + 21;
                let field = if path == "/resume" { "resume" } else { "gamesession" };
                let host_fmt = match local.ip() {
                    IpAddr::V4(v4) => format!("{v4}:{rtsp_port}"),
                    IpAddr::V6(v6) => format!("[{v6}]:{rtsp_port}"),
                };
                (
                    200,
                    format!(
                        "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><sessionUrl0>rtspenc://{host_fmt}</sessionUrl0><{field}>1</{field}></root>"
                    ),
                )
            }
            }
            "/cancel" if authenticated => {
                let mut pending = self.pending_session.lock().unwrap();
                if pending.as_ref().is_some_and(|p| p.owner.as_slice() != owner_der.unwrap_or_default()
                    && !p.stream.stopped.load(Ordering::Acquire)) {
                    (403, String::new())
                } else {
                    drop(pending.take());
                    (200, "<root status_code=\"200\"><cancel>1</cancel></root>".into())
                }
            }
            "/applist" | "/launch" | "/resume" | "/cancel" => (403, String::new()),
            _ => (404, String::new()),
        };

        let status_text = match code {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            409 => "Conflict",
            _ => "Not Found",
        };
        let response = format!(
            "HTTP/1.1 {code} {status_text}\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            xml.len(),
            xml
        );
        stream.write_all(response.as_bytes())?;
        stream.flush()?;
        Ok(())
    }

    fn serve_socket(self: &Arc<Self>, socket: TcpStream, secure: bool) -> Result<()> {
        let _ = socket.set_nodelay(true);
        socket.set_read_timeout(Some(Duration::from_secs(10)))?;
        socket.set_write_timeout(Some(Duration::from_secs(10)))?;
        let peer = socket.peer_addr()?;
        let local = socket.local_addr()?;
        if !secure {
            let mut s = socket;
            let res = self.serve_http_request(&mut s, peer, local, None);
            let _ = s.shutdown(std::net::Shutdown::Write);
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.read(&mut [0u8; 64]);
            return res;
        }
        let (tls_cfg, _) = self.identity.tls()?;
        let conn = ServerConnection::new(tls_cfg)?;
        let mut tls_stream = StreamOwned::new(conn, socket);
        let hs_deadline = std::time::Instant::now() + Duration::from_secs(10);
        while tls_stream.conn.is_handshaking() {
            ensure!(
                std::time::Instant::now() < hs_deadline,
                "TLS handshake timed out"
            );
            let (rd, wr) = tls_stream.conn.complete_io(&mut tls_stream.sock)?;
            if rd == 0 && wr == 0 && tls_stream.conn.is_handshaking() {
                anyhow::bail!("TLS handshake EOF");
            }
        }
        let peer_cert = tls_stream
            .conn
            .peer_certificates()
            .and_then(|c| c.first())
            .map(|c| c.as_ref().to_vec());
        self.serve_http_request(&mut tls_stream, peer, local, peer_cert.as_deref())?;
        tls_stream.conn.send_close_notify();
        tls_stream.flush()?;
        let _ = tls_stream.sock.shutdown(std::net::Shutdown::Write);
        let _ = tls_stream
            .sock
            .set_read_timeout(Some(Duration::from_secs(2)));
        let _ = tls_stream.sock.read(&mut [0u8; 64]);
        Ok(())
    }

    fn serve_rtsp_loop(self: Arc<Self>, listener: TcpListener) {
        for incoming in listener.incoming().flatten() {
            if self.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
                self.connections.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let host = Arc::clone(&self);
            thread::spawn(move || {
                let _ = host.handle_rtsp_client(incoming);
                host.connections.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    fn handle_rtsp_client(&self, mut stream: TcpStream) -> Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let peer = stream.peer_addr()?;
        let key = self
            .pending_session
            .lock()
            .unwrap()
            .as_ref()
            .filter(|p| p.stream.permits(peer))
            .context("no pending RTSP session")?
            .stream
            .key;
        {
            let mut hdr = [0; rtsp_record::HEADER];
            if stream.read_exact(&mut hdr).is_err() {
                return Ok(());
            }
            let (seq, request) = crate::rtsp_request::decode(hdr, &key, |dst| {
                stream.read_exact(dst)?;
                Ok(())
            })?;
            let (outgoing, reply) = {
                let mut sessions = self.pending_session.lock().unwrap();
                let session = sessions
                    .as_mut()
                    .filter(|p| p.stream.key == key && p.stream.permits(peer))
                    .context("session closed")?;
                session
                    .stream
                    .request(seq, &request, self.platform.as_ref())?
            };
            let mut record = vec![0; rtsp_record::HEADER];
            record.extend_from_slice(reply.as_bytes());
            ensure!(
                rtsp_record::seal(&key, true, outgoing, &mut record),
                "RTSP seal failed"
            );
            stream.write_all(&record)?;
            stream.flush()?;
            stream.shutdown(std::net::Shutdown::Write)?;
            Ok(())
        }
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

pub fn run() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    ensure!(
        args.len() >= 4,
        "usage: piulink-stream-host PROFILE HTTP_PORT HOST_NAME"
    );
    let profile = PathBuf::from(&args[1]);
    let port: u16 = args[2].parse()?;
    ensure!(port > 5 && port <= u16::MAX - 21, "invalid base port");
    let name = args[3].clone();

    let bind_ip: IpAddr = env::var("PIULINK_BIND_ADDRESS")
        .unwrap_or_else(|_| "0.0.0.0".into())
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));

    let identity = Identity::open_or_create(&profile)?;
    let platform = platform::active_backend();
    println!(
        "PiuLink Unified Host ({}) initialized profile {}",
        platform.os_name(),
        profile.display()
    );

    let http = TcpListener::bind((bind_ip, port))?;
    let https = TcpListener::bind((bind_ip, port - 5))?;
    let rtsp = TcpListener::bind((bind_ip, port + 21))?;

    let host = Arc::new(PortableHost {
        identity,
        platform,
        name,
        port,
        connections: AtomicUsize::new(0),
        network: MediaUdp::default(),
        used_keys: Mutex::default(),
        pending_session: Mutex::new(None),
    });

    let rtsp_host = Arc::clone(&host);
    thread::spawn(move || rtsp_host.serve_rtsp_loop(rtsp));

    let https_host = Arc::clone(&host);
    thread::spawn(move || {
        for sock in https.incoming().flatten() {
            if https_host.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
                https_host.connections.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let h = Arc::clone(&https_host);
            thread::spawn(move || {
                let _ = h.serve_socket(sock, true);
                h.connections.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });

    println!("PiuLink Rust Host listening on {bind_ip} port {port}");
    for sock in http.incoming().flatten() {
        if host.connections.fetch_add(1, Ordering::Relaxed) >= 32 {
            host.connections.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let h = Arc::clone(&host);
        thread::spawn(move || {
            let _ = h.serve_socket(sock, false);
            h.connections.fetch_sub(1, Ordering::Relaxed);
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_pacer_sleeps_between_batches() {
        let mut pacer = UdpVideoPacer::new();
        let stopped = AtomicBool::new(false);
        let pkt = [0xABu8; 64];
        let mut sleeps = Vec::new();
        let mut sent = 0usize;
        let total = UDP_VIDEO_BATCH_SIZE * 2 + 1;

        for _ in 0..total {
            let ok = pacer
                .send_packet_with_sleep(
                    &pkt,
                    &stopped,
                    |buf| {
                        sent += 1;
                        Ok(buf.len())
                    },
                    |d| sleeps.push(d),
                )
                .unwrap();
            assert!(ok);
        }

        assert_eq!(sent, total);
        assert_eq!(sleeps, vec![UDP_VIDEO_BATCH_SLEEP, UDP_VIDEO_BATCH_SLEEP]);
    }

    #[test]
    fn udp_pacer_retries_would_block_until_success() {
        let mut pacer = UdpVideoPacer::new();
        let stopped = AtomicBool::new(false);
        let pkt = [0xCDu8; 32];
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();

        let ok = pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |buf| {
                    attempts += 1;
                    if attempts <= 3 {
                        Err(io::Error::from(io::ErrorKind::WouldBlock))
                    } else {
                        Ok(buf.len())
                    }
                },
                |d| sleeps.push(d),
            )
            .unwrap();

        assert!(ok);
        assert_eq!(attempts, 4);
        assert_eq!(sleeps, vec![UDP_VIDEO_WOULD_BLOCK_SLEEP; 3]);
    }

    #[test]
    fn udp_pacer_caps_would_block_retries_at_limit() {
        let mut pacer = UdpVideoPacer::new();
        let stopped = AtomicBool::new(false);
        let pkt = [0xEFu8; 32];
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();

        let ok = pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |_| {
                    attempts += 1;
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                },
                |d| sleeps.push(d),
            )
            .unwrap();

        assert!(!ok);
        assert_eq!(attempts, UDP_VIDEO_WOULD_BLOCK_RETRIES);
        assert_eq!(sleeps.len(), UDP_VIDEO_WOULD_BLOCK_RETRIES - 1);
        assert!(sleeps.iter().all(|&d| d == UDP_VIDEO_WOULD_BLOCK_SLEEP));
    }

    #[test]
    fn udp_pacer_aborts_immediately_when_stopped() {
        let mut pacer = UdpVideoPacer::new();
        let stopped = AtomicBool::new(true);
        let pkt = [0x11u8; 16];
        let mut calls = 0usize;
        let mut sleeps = 0usize;

        let ok = pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |buf| {
                    calls += 1;
                    Ok(buf.len())
                },
                |_| sleeps += 1,
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(calls, 0);
        assert_eq!(sleeps, 0);

        // Stop triggered mid-retry aborts before further retries.
        stopped.store(false, Ordering::Release);
        let ok = pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |_| {
                    calls += 1;
                    if calls == 2 {
                        stopped.store(true, Ordering::Release);
                    }
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                },
                |_| sleeps += 1,
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(calls, 2);
        assert_eq!(sleeps, 1);

        // Stop triggered during inter-batch sleep aborts before sending packet 7.
        let mut batch_pacer = UdpVideoPacer::new();
        stopped.store(false, Ordering::Release);
        for _ in 0..UDP_VIDEO_BATCH_SIZE {
            assert!(batch_pacer
                .send_packet_with_sleep(&pkt, &stopped, |buf| Ok(buf.len()), |_| {})
                .unwrap());
        }
        let mut post_sleep_calls = 0usize;
        let ok = batch_pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |buf| {
                    post_sleep_calls += 1;
                    Ok(buf.len())
                },
                |_| stopped.store(true, Ordering::Release),
            )
            .unwrap();
        assert!(!ok);
        assert_eq!(post_sleep_calls, 0);
    }

    #[test]
    fn udp_pacer_propagates_partial_and_fatal_errors() {
        let mut pacer = UdpVideoPacer::new();
        let stopped = AtomicBool::new(false);
        let pkt = [0x22u8; 16];

        let partial = pacer
            .send_packet_with_sleep(&pkt, &stopped, |buf| Ok(buf.len() - 1), |_| {})
            .unwrap_err();
        assert_eq!(partial.kind(), io::ErrorKind::WriteZero);

        let mut attempts = 0usize;
        let fatal = pacer
            .send_packet_with_sleep(
                &pkt,
                &stopped,
                |_| {
                    attempts += 1;
                    Err(io::Error::from(io::ErrorKind::BrokenPipe))
                },
                |_| {},
            )
            .unwrap_err();
        assert_eq!(fatal.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(attempts, 1);
    }
}
