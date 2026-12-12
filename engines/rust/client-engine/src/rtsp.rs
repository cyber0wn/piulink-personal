use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use piulink_wire::{client_sdp_offer as sdp, rtsp_record, session as wire_session};
use rusty_enet::{Event, EventNoRef, Host, HostSettings, Packet, PeerID};
use socket2::{Domain, Protocol, Socket, Type};

use crate::Codec;

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);
const MAX_MESSAGE: usize = 128 * 1024;
const DATE: (&str, &str) = ("If-Modified-Since", "Thu, 01 Jan 1970 00:00:00 GMT");

pub struct AndroidRtspRequest<'a> {
    pub peer_addr: SocketAddr,
    pub session_url: Option<&'a str>,
    pub key: &'a [u8; 16],
    pub version: [i32; 4],
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bitrate_kbps: i32,
    pub packet_size: i32,
    pub streaming_remotely: i32,
    pub audio_configuration: i32,
    pub supported_video_formats: u32,
    pub server_codec_modes: u32,
    pub client_refresh_rate_x100: i32,
    pub video_capabilities: i32,
    pub color_space: i32,
    pub color_range: i32,
    pub client_encryption_flags: u32,
    pub network_handle: u64,
}

#[derive(Debug, Clone)]
pub struct Channel {
    pub peer: SocketAddr,
    pub ping: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
pub struct NegotiatedOpus {
    pub sample_rate: u32,
    pub channels: usize,
    pub streams: usize,
    pub coupled: usize,
    pub samples_per_frame: usize,
    pub mapping: [u8; 8],
}

#[derive(Debug)]
pub struct AndroidMediaSetup {
    pub video: Channel,
    pub audio: Channel,
    pub control: SocketAddr,
    pub control_data: u32,
    pub packet_size: u32,
    pub audio_duration_ms: u32,
    pub encryption_enabled: u32,
    pub sunshine_feature_flags: u32,
    pub negotiated_video_format: i32,
    pub codec: Codec,
    pub opus: NegotiatedOpus,
}

fn is_private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

pub fn negotiate(
    req: &AndroidRtspRequest<'_>,
    stopped: &AtomicBool,
) -> io::Result<AndroidMediaSetup> {
    let [major, minor, patch, _] = req.version;
    if major < 5 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "GameStream versions before generation 5 are unsupported",
        ));
    }
    let legacy_enet = (5..=7).contains(&major) && patch < 404;
    let channels = ((req.audio_configuration >> 8) & 0xFF) as usize;
    let channel_mask = (req.audio_configuration >> 16) & 0xFFFF;
    if !matches!(channels, 2 | 6 | 8) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid audio channel count",
        ));
    }

    let local_route = match req.streaming_remotely {
        0 => true,
        1 => false,
        _ => is_private_ip(req.peer_addr.ip()),
    };
    let mut packet_size = (req.packet_size & !15).max(512);
    if !local_route && packet_size > 1024 {
        packet_size = 1024;
    }

    let (rtsp_peer, encrypted_rtsp) = resolve_rtsp_peer(req.peer_addr, req.session_url, legacy_enet)?;
    let authority = rtsp_peer.to_string();
    let base_target = if legacy_enet {
        if req.bitrate_kbps >= 15_000 && (local_route || channels == 2) {
            format!("rtspru://{authority}")
        } else {
            format!("rtspru://0.0.0.0:{}", rtsp_peer.port())
        }
    } else {
        format!(
            "{}://{authority}",
            if encrypted_rtsp { "rtspenc" } else { "rtsp" }
        )
    };
    let client_version = match major {
        5 => 12,
        6 => 13,
        _ => 14,
    };

    let mut rtsp = RtspClient {
        peer: rtsp_peer,
        authority: &authority,
        enet: if legacy_enet {
            Some(LegacyEnet::connect(rtsp_peer, req.network_handle, stopped)?)
        } else {
            None
        },
        tcp_stream: None,
        key: encrypted_rtsp.then_some(req.key),
        client_version,
        major,
        network_handle: req.network_handle,
        stopped,
        request_seq: 0,
        server_seq: 0,
    };

    rtsp.exchange("OPTIONS", &base_target, &[], &[])?;
    let desc_resp = rtsp.exchange(
        "DESCRIBE",
        &base_target,
        &[("Accept", "application/sdp"), DATE],
        &[],
    )?;
    let desc_str = std::str::from_utf8(&desc_resp.body)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid SDP response"))?;

    let negotiated_format = select_video_format(
        desc_str,
        req.supported_video_formats,
        req.server_codec_modes,
    );
    let codec = if negotiated_format & 0xF000 != 0 {
        Codec::Av1
    } else if negotiated_format & 0x0F00 != 0 {
        Codec::Hevc
    } else {
        Codec::H264
    };

    let enc_supported = sdp_value(desc_str, "x-ss-general.encryptionSupported").unwrap_or(0);
    let enc_requested = sdp_value(desc_str, "x-ss-general.encryptionRequested").unwrap_or(0);
    let feature_flags = sdp_value(desc_str, "x-ss-general.featureFlags").unwrap_or(0);
    let host_rfi = sdp_value(desc_str, "x-nv-video[0].refPicInvalidation") == Some(1);
    let decoder_rfi = host_rfi
        && match codec {
            Codec::H264 => (req.video_capabilities & 0x2) != 0,
            Codec::Hevc => (req.video_capabilities & 0x4) != 0,
            Codec::Av1 => (req.video_capabilities & 0x40) != 0,
        };

    let modern = (major, minor, patch) >= (7, 1, 431);
    let control_target = if modern {
        "streamid=control/13/0"
    } else {
        "streamid=control/1/0"
    };

    let audio_resp = rtsp.setup("streamid=audio/0/0", None)?;
    let session_id = audio_resp
        .get("session")
        .and_then(|f| f.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing RTSP Session ID"))?;
    let video_resp = rtsp.setup("streamid=video/0/0", Some(session_id))?;
    let control_resp = rtsp.setup(control_target, Some(session_id))?;

    let video_channel = media_channel(rtsp_peer, &video_resp, legacy_enet.then_some(47998))?;
    let audio_channel = media_channel(rtsp_peer, &audio_resp, legacy_enet.then_some(48000))?;
    let control_addr = server_address(rtsp_peer, &control_resp, legacy_enet.then_some(47999))?;
    let control_data = control_resp
        .get("x-ss-connect-data")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);

    let (hq_surround, normal_opus, hq_opus) = parse_opus_layouts(desc_str, channels)?;
    let use_hq_surround = hq_surround && req.bitrate_kbps >= 15_000 && local_route;

    // Pass Limelight ENCFLG_AUDIO (1) | ENCFLG_VIDEO (2) to Android SDP builder
    let client_wire_enc = req.client_encryption_flags & 0x03;

    let offer_cfg = sdp::Configuration {
        version: req.version,
        client_version,
        width: req.width,
        height: req.height,
        fps: req.fps,
        bitrate: req.bitrate_kbps,
        packet_size,
        encryption_header: 32,
        refresh_rate: if req.client_refresh_rate_x100 > 0 {
            req.client_refresh_rate_x100
        } else {
            req.fps * 100
        },
        color_space: req.color_space,
        color_range: req.color_range,
        channels: channels as i32,
        channel_mask,
        rtsp_port: rtsp_peer.port(),
        video_port: video_channel.peer.port(),
        video_format: negotiated_format as u32,
        video_capabilities: req.video_capabilities as u32,
        audio_capabilities: 0x10, // CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION
        encryption_supported: enc_supported,
        encryption_requested: enc_requested,
        encryption_enabled: 0,
        client_encryption: client_wire_enc,
        ipv4: rtsp_peer.is_ipv4(),
        local: local_route,
        high_quality_surround: use_hq_surround,
        decoder_invalidation: decoder_rfi,
    };
    let (offer_bytes, effects) = sdp::android_offer(&offer_cfg, &rtsp_peer.ip().to_string())?;

    let announce_target = if modern {
        control_target
    } else {
        "streamid=video"
    };
    rtsp.exchange(
        "ANNOUNCE",
        announce_target,
        &[("Session", session_id), ("Content-Type", "application/sdp")],
        &offer_bytes,
    )?;

    for play_target in if modern {
        &["/"][..]
    } else {
        &["streamid=video", "streamid=audio"][..]
    } {
        rtsp.exchange("PLAY", play_target, &[("Session", session_id)], &[])?;
    }

    let audio_duration_ms = (effects.audio_duration as u32).max(5);
    let samples_per_frame = (48 * audio_duration_ms) as usize;
    let chosen_opus = if use_hq_surround { hq_opus } else { normal_opus };

    Ok(AndroidMediaSetup {
        video: video_channel,
        audio: audio_channel,
        control: control_addr,
        control_data,
        packet_size: effects.packet_size as u32,
        audio_duration_ms,
        encryption_enabled: effects.encryption_enabled,
        sunshine_feature_flags: feature_flags,
        negotiated_video_format: negotiated_format,
        codec,
        opus: NegotiatedOpus {
            samples_per_frame,
            ..chosen_opus
        },
    })
}

fn select_video_format(sdp: &str, client: u32, host: u32) -> i32 {
    let mut fmt = 1i32;
    let mut normal = wire_session::Opus::default();
    let mut high = wire_session::Opus::default();
    let mut hq = false;
    let mut rfi = false;
    let rc = unsafe {
        wire_session::pl_rtsp_describe(
            sdp.as_ptr(),
            sdp.len() as i32,
            client,
            host,
            2,
            &mut fmt,
            &mut normal,
            &mut high,
            &mut hq,
            &mut rfi,
        )
    };
    if rc == 0 {
        fmt
    } else {
        1
    }
}

fn parse_opus_layouts(
    sdp: &str,
    channels: usize,
) -> io::Result<(bool, NegotiatedOpus, NegotiatedOpus)> {
    let base = NegotiatedOpus {
        sample_rate: 48_000,
        channels,
        streams: 1,
        coupled: 1,
        samples_per_frame: 240,
        mapping: [0, 1, 0, 0, 0, 0, 0, 0],
    };
    if channels == 2 {
        return Ok((false, base.clone(), base));
    }
    let prefix = format!("a=fmtp:97 surround-params={channels}");
    let mut parsed = Vec::new();
    for line in sdp.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            if let Some(bytes) = rest.as_bytes().get(..channels + 2) {
                if bytes.iter().all(u8::is_ascii_digit) {
                    let streams = usize::from(bytes[0] - b'0');
                    let coupled = usize::from(bytes[1] - b'0');
                    let mut map = [0u8; 8];
                    for i in 0..channels {
                        map[i] = bytes[i + 2] - b'0';
                    }
                    if streams > 0 && coupled <= streams && streams + coupled == channels {
                        if parsed.is_empty() && matches!(channels, 6 | 8) {
                            map[3..channels].rotate_right(1);
                        }
                        parsed.push(NegotiatedOpus {
                            sample_rate: 48_000,
                            channels,
                            streams,
                            coupled,
                            samples_per_frame: 240,
                            mapping: map,
                        });
                    }
                }
            }
        }
    }
    if let Some(first) = parsed.first().cloned() {
        let second = parsed.get(1).cloned().unwrap_or_else(|| first.clone());
        return Ok((parsed.len() >= 2, first, second));
    }
    if channels == 6 {
        let fallback = NegotiatedOpus {
            sample_rate: 48_000,
            channels: 6,
            streams: 4,
            coupled: 2,
            samples_per_frame: 240,
            mapping: [0, 4, 1, 5, 2, 3, 0, 0],
        };
        return Ok((false, fallback.clone(), fallback));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Unsupported Opus surround layout",
    ))
}

// This policy is narrower than the general decoder transport. Apple clients
// select it only for a direct, certificate-verified GameStream connection.
pub(crate) fn direct_lan_route(address: &str, http_port: u16, https_port: u16) -> bool {
    http_port > 5
        && http_port.checked_add(21).is_some()
        && https_port == http_port - 5
        && address
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_private())
}

pub(crate) fn verified_lan_route(
    address: &str,
    http_port: u16,
    https_port: u16,
    session_url: &str,
) -> bool {
    if !direct_lan_route(address, http_port, https_port)
        || session_url.bytes().any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        || session_url.contains(['?', '#', '\\'])
    {
        return false;
    }

    let Some(authority_and_path) = session_url.strip_prefix("rtspenc://") else {
        return false;
    };
    let authority = authority_and_path.split('/').next().unwrap_or_default();
    let Some((host, port)) = authority.split_once(':') else {
        return false;
    };
    host == address
        && !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().ok() == http_port.checked_add(21)
}

fn resolve_rtsp_peer(
    mut peer_addr: SocketAddr,
    url: Option<&str>,
    legacy_enet: bool,
) -> io::Result<(SocketAddr, bool)> {
    let Some(url) = url.filter(|s| !s.trim().is_empty()) else {
        peer_addr.set_port(48010);
        return Ok((peer_addr, false));
    };
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid RTSP URL"))?;
    let encrypted = match scheme {
        "rtspenc" if !legacy_enet => true,
        "rtsp" | "rtspru" => false,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported RTSP scheme")),
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let port = if let Some(v6) = authority.strip_prefix('[') {
        let (_, suffix) = v6
            .split_once(']')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid IPv6 RTSP URL"))?;
        suffix
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(48010)
    } else {
        authority
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .unwrap_or(48010)
    };
    peer_addr.set_port(port.max(1));
    Ok((peer_addr, encrypted))
}

fn cleartext_rtsp_message_len(reply: &[u8]) -> io::Result<Option<usize>> {
    let Some(pos) = reply.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let header_end = pos + 4;
    let headers = std::str::from_utf8(&reply[..pos])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid RTSP header"))?;
    let mut content_length = 0usize;
    for line in headers.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = value.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid RTSP Content-Length")
                })?;
                break;
            }
        }
    }
    let total = header_end
        .checked_add(content_length)
        .filter(|&len| len <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "RTSP reply too large"))?;
    Ok((reply.len() >= total).then_some(total))
}

struct RtspClient<'a> {
    peer: SocketAddr,
    authority: &'a str,
    enet: Option<LegacyEnet>,
    tcp_stream: Option<TcpStream>,
    key: Option<&'a [u8; 16]>,
    client_version: i32,
    major: i32,
    network_handle: u64,
    stopped: &'a AtomicBool,
    request_seq: u32,
    server_seq: u32,
}

impl RtspClient<'_> {
    fn setup(&mut self, target: &str, session: Option<&str>) -> io::Result<RtspResponse> {
        let transport = if self.enet.is_some() && self.major < 6 {
            " "
        } else {
            "unicast;X-GS-ClientPort=50000-50001"
        };
        let mut headers = vec![("Transport", transport), DATE];
        if let Some(s) = session {
            headers.push(("Session", s));
        }
        self.exchange("SETUP", target, &headers, &[])
    }

    fn exchange(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> io::Result<RtspResponse> {
        self.request_seq = self.request_seq.saturating_add(1);
        let mut message = vec![
            0;
            if self.key.is_some() {
                rtsp_record::HEADER
            } else {
                0
            }
        ];
        write!(
            message,
            "{method} {target} RTSP/1.0\r\nCSeq: {}\r\nX-GS-ClientVersion: {}\r\n",
            self.request_seq, self.client_version
        )?;
        if self.enet.is_none() {
            write!(message, "Host: {}\r\n", self.authority)?;
            if self.key.is_some() && method != "PLAY" {
                write!(message, "Connection: keep-alive\r\n")?;
            }
        }
        for (k, v) in headers {
            write!(message, "{k}: {v}\r\n")?;
        }
        if self.enet.is_none() || !body.is_empty() {
            write!(message, "Content-Length: {}\r\n", body.len())?;
        }
        message.extend_from_slice(b"\r\n");

        let resp = if let Some(ref mut enet) = self.enet {
            enet.exchange(
                self.stopped,
                self.request_seq,
                message,
                body,
                method == "DESCRIBE",
            )?
        } else {
            self.exchange_tcp(message, body)?
        };
        if resp.status != 200 {
            return Err(io::Error::other(format!(
                "RTSP {method} failed with status {}",
                resp.status
            )));
        }
        Ok(resp)
    }

    fn exchange_tcp(&mut self, mut message: Vec<u8>, body: &[u8]) -> io::Result<RtspResponse> {
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        message.extend_from_slice(body);
        if let Some(key) = self.key {
            if !rtsp_record::seal(key, false, self.request_seq, &mut message) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "RTSP seal failed"));
            }
        }
        let stream = loop {
            let reused = self.tcp_stream.is_some();
            let mut stream = match self.tcp_stream.take() {
                Some(s) => s,
                None => self.connect_tcp(deadline)?,
            };
            stream.set_nodelay(true)?;
            stream.set_read_timeout(Some(POLL))?;
            stream.set_write_timeout(Some(POLL))?;
            let mut stale = false;
            for chunk in message.chunks(536) {
                match write_all_before(&mut stream, chunk, deadline, self.stopped) {
                    Ok(()) => {}
                    Err(e)
                        if reused
                            && matches!(
                                e.kind(),
                                io::ErrorKind::BrokenPipe
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionAborted
                                    | io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::WriteZero
                            ) =>
                    {
                        stale = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if stale {
                continue;
            }
            let mut reply = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                check_deadline(self.stopped, deadline)?;
                match stream.read(&mut buf) {
                    Ok(0) => {
                        if reply.is_empty() && !reused {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "Empty RTSP reply",
                            ));
                        }
                        break;
                    }
                    Ok(n) if n <= MAX_MESSAGE - reply.len() => reply.extend_from_slice(&buf[..n]),
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "RTSP reply too large",
                        ))
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::WouldBlock
                        ) =>
                    {
                        continue
                    }
                    Err(e)
                        if reused
                            && reply.is_empty()
                            && matches!(
                                e.kind(),
                                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                            ) =>
                    {
                        stale = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
                if self.key.is_some() && reply.len() >= 4 {
                    let size = rtsp_record::encrypted_payload_length(reply[..4].try_into().unwrap())
                        .ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidData, "Cleartext RTSP reply")
                        })? as usize;
                    if size > MAX_MESSAGE - rtsp_record::HEADER {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Oversized RTSP record",
                        ));
                    }
                    if reply.len() >= size + rtsp_record::HEADER {
                        reply.truncate(size + rtsp_record::HEADER);
                        break;
                    }
                } else if self.key.is_none() {
                    if let Some(total) = cleartext_rtsp_message_len(&reply)? {
                        reply.truncate(total);
                        break;
                    }
                }
            }
            if stale || (reused && reply.is_empty()) {
                continue;
            }
            break (stream, reply);
        };
        let (stream, mut reply) = stream;
        let clear = if let Some(key) = self.key {
            if !rtsp_record::open(key, true, &mut reply) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RTSP auth failed",
                ));
            }
            let seq = u32::from_be_bytes(reply[4..8].try_into().unwrap());
            if seq <= self.server_seq {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "RTSP replay"));
            }
            self.server_seq = seq;
            &reply[rtsp_record::HEADER..]
        } else {
            reply.as_slice()
        };
        let resp = RtspResponse::parse(clear, self.request_seq)?;
        let keep_alive = self.key.is_some()
            && resp.get("connection").is_some_and(|v| {
                v.split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("keep-alive"))
            });
        if keep_alive {
            self.tcp_stream = Some(stream);
        }
        Ok(resp)
    }

    fn connect_tcp(&self, deadline: Instant) -> io::Result<TcpStream> {
        let domain = if self.peer.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        loop {
            check_deadline(self.stopped, deadline)?;
            let attempt_timeout = tcp_connect_attempt_timeout(deadline, Instant::now());
            let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
            let _ = crate::bind_socket_to_network(&sock, self.network_handle);
            match sock.connect_timeout(&self.peer.into(), attempt_timeout) {
                Ok(()) => {
                    let stream: TcpStream = sock.into();
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

struct LegacyEnet {
    host: Host<UdpSocket>,
    peer: PeerID,
}

impl LegacyEnet {
    fn connect(peer_addr: SocketAddr, network_handle: u64, stopped: &AtomicBool) -> io::Result<Self> {
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        let domain = if peer_addr.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        let _ = crate::bind_socket_to_network(&sock, network_handle);
        let bind_addr = if peer_addr.is_ipv4() {
            SocketAddr::from(([0, 0, 0, 0], 0))
        } else {
            SocketAddr::from(([0u16; 8], 0))
        };
        sock.bind(&bind_addr.into())?;
        let udp: UdpSocket = sock.into();
        let mut host = Host::new(
            udp,
            HostSettings {
                peer_limit: 1,
                channel_limit: 1,
                ..Default::default()
            },
        )
        .map_err(io::Error::other)?;
        host.set_maximum_packet_size(MAX_MESSAGE)
            .map_err(io::Error::other)?;
        host.set_maximum_waiting_data(MAX_MESSAGE * 2)
            .map_err(io::Error::other)?;
        let peer = host.connect(peer_addr, 1, 0).map_err(io::Error::other)?.id();
        let mut link = Self { host, peer };
        loop {
            check_deadline(stopped, deadline)?;
            match link.host.service()?.map(Event::no_ref) {
                Some(EventNoRef::Connect { peer: id, .. }) if id == peer => {
                    link.host.flush();
                    return Ok(link);
                }
                Some(EventNoRef::Disconnect { peer: id, .. }) if id == peer => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Legacy RTSP ENet disconnected",
                    ))
                }
                _ => thread::sleep(Duration::from_millis(3)),
            }
        }
    }

    fn exchange(
        &mut self,
        stopped: &AtomicBool,
        seq: u32,
        header: Vec<u8>,
        body: &[u8],
        expect_desc: bool,
    ) -> io::Result<RtspResponse> {
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        self.host
            .peer_mut(self.peer)
            .send(0, &Packet::reliable(header))
            .map_err(io::Error::other)?;
        if !body.is_empty() {
            self.host
                .peer_mut(self.peer)
                .send(0, &Packet::reliable(body))
                .map_err(io::Error::other)?;
        }
        self.host.flush();
        let hdr_pkt = self.recv_pkt(stopped, deadline)?;
        let (mut resp, _) = RtspResponse::parse_header(&hdr_pkt, seq)?;
        let len = resp.body_length()?;
        if expect_desc || len.is_some_and(|l| l > 0) {
            resp.body = self.recv_pkt(stopped, deadline)?;
        }
        Ok(resp)
    }

    fn recv_pkt(&mut self, stopped: &AtomicBool, deadline: Instant) -> io::Result<Vec<u8>> {
        loop {
            check_deadline(stopped, deadline)?;
            match self.host.service()?.map(Event::no_ref) {
                Some(EventNoRef::Receive {
                    peer,
                    channel_id: 0,
                    packet,
                }) if peer == self.peer => return Ok(packet.data().to_vec()),
                Some(EventNoRef::Disconnect { peer, .. }) if peer == self.peer => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Legacy RTSP ENet closed",
                    ))
                }
                _ => thread::sleep(Duration::from_millis(3)),
            }
        }
    }
}

impl Drop for LegacyEnet {
    fn drop(&mut self) {
        self.host.peer_mut(self.peer).disconnect_now(0);
        self.host.flush();
    }
}

fn check_deadline(stopped: &AtomicBool, deadline: Instant) -> io::Result<()> {
    if stopped.load(Ordering::Acquire) {
        Err(io::Error::new(io::ErrorKind::Interrupted, "RTSP interrupted"))
    } else if Instant::now() >= deadline {
        Err(io::Error::new(io::ErrorKind::TimedOut, "RTSP timed out"))
    } else {
        Ok(())
    }
}

struct RtspResponse {
    status: u16,
    fields: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RtspResponse {
    fn parse(msg: &[u8], seq: u32) -> io::Result<Self> {
        let (mut r, body) = Self::parse_header(msg, seq)?;
        if let Some(expected) = r.body_length()? {
            if body.len() < expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Incomplete RTSP body",
                ));
            }
            r.body.extend_from_slice(&body[..expected]);
        } else {
            r.body.extend_from_slice(body);
        }
        Ok(r)
    }

    fn parse_header(msg: &[u8], seq: u32) -> io::Result<(Self, &[u8])> {
        let end = msg
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Incomplete RTSP header"))?;
        let hdr = std::str::from_utf8(&msg[..end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid RTSP UTF-8"))?;
        let mut lines = hdr.split("\r\n");
        let mut status_parts = lines.next().unwrap_or_default().split_ascii_whitespace();
        if status_parts.next() != Some("RTSP/1.0") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected RTSP version",
            ));
        }
        let status: u16 = status_parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid RTSP status"))?;
        let mut fields = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                fields.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        let r = Self {
            status,
            fields,
            body: Vec::new(),
        };
        if let Some(raw_cseq) = r.get("cseq") {
            if raw_cseq.parse::<u32>().ok() != Some(seq) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "RTSP CSeq mismatch"));
            }
        } else if status == 200 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "RTSP CSeq mismatch"));
        }
        Ok((r, &msg[end + 4..]))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn body_length(&self) -> io::Result<Option<usize>> {
        self.get("content-length")
            .map(|v| {
                v.parse::<usize>()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Bad Content-Length"))
            })
            .transpose()
    }
}

fn server_address(
    mut peer: SocketAddr,
    resp: &RtspResponse,
    fallback: Option<u16>,
) -> io::Result<SocketAddr> {
    let port = resp
        .get("transport")
        .and_then(|t| {
            t.split(';')
                .find_map(|p| p.trim().strip_prefix("server_port="))
        })
        .and_then(|v| v.split('-').next()?.parse::<u16>().ok())
        .filter(|&p| p != 0)
        .or(fallback)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing server_port"))?;
    peer.set_port(port);
    Ok(peer)
}

fn media_channel(
    peer: SocketAddr,
    resp: &RtspResponse,
    fallback: Option<u16>,
) -> io::Result<Channel> {
    let ping = resp
        .get("x-ss-ping-payload")
        .and_then(|v| <[u8; 16]>::try_from(v.as_bytes()).ok());
    Ok(Channel {
        peer: server_address(peer, resp, fallback)?,
        ping,
    })
}

fn sdp_value(sdp: &str, name: &str) -> Option<u32> {
    sdp.lines()
        .filter_map(|l| l.strip_prefix("a=")?.split_once(':'))
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| v.trim().parse().ok())
}

fn tcp_connect_attempt_timeout(deadline: Instant, now: Instant) -> Duration {
    deadline
        .saturating_duration_since(now)
        .min(Duration::from_secs(3))
        .max(POLL)
}

fn write_all_before<W: Write>(
    writer: &mut W,
    mut data: &[u8],
    deadline: Instant,
    stopped: &AtomicBool,
) -> io::Result<()> {
    while !data.is_empty() {
        check_deadline(stopped, deadline)?;
        match writer.write(data) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "RTSP socket closed during write",
                ))
            }
            Ok(n) => data = &data[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    struct FlakyWriter {
        remaining_would_block: usize,
        written: Vec<u8>,
    }

    impl Write for FlakyWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.remaining_would_block > 0 {
                self.remaining_would_block -= 1;
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            let n = buf.len().min(3);
            self.written.extend_from_slice(&buf[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cgnat_100_64_addresses_are_not_treated_as_local_lan() {
        assert!(!is_private_ip(IpAddr::V4(Ipv4Addr::new(100, 69, 75, 127))));
        assert!(!is_private_ip(IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254))));
        assert!(is_private_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(is_private_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    }

    #[test]
    fn write_all_before_retries_transient_timeouts() {
        let mut writer = FlakyWriter {
            remaining_would_block: 3,
            written: Vec::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        write_all_before(&mut writer, b"OPTIONS / RTSP/1.0", deadline, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(writer.written, b"OPTIONS / RTSP/1.0");
    }

    #[test]
    fn connect_attempt_timeout_allows_high_rtt_without_exceeding_3s() {
        let now = Instant::now();
        assert_eq!(
            tcp_connect_attempt_timeout(now + Duration::from_secs(10), now),
            Duration::from_secs(3)
        );
        assert_eq!(
            tcp_connect_attempt_timeout(now + Duration::from_millis(800), now),
            Duration::from_millis(800)
        );
        assert_eq!(
            tcp_connect_attempt_timeout(now + Duration::from_millis(50), now),
            POLL
        );
    }

    fn read_encrypted_request(stream: &mut TcpStream, key: &[u8; 16]) -> io::Result<(u32, String)> {
        let mut header = [0u8; rtsp_record::HEADER];
        stream.read_exact(&mut header)?;
        let size = rtsp_record::encrypted_payload_length(header[..4].try_into().unwrap())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad record"))?
            as usize;
        let mut record = vec![0u8; rtsp_record::HEADER + size];
        record[..rtsp_record::HEADER].copy_from_slice(&header);
        stream.read_exact(&mut record[rtsp_record::HEADER..])?;
        if !rtsp_record::open(key, false, &mut record) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "auth failed"));
        }
        let seq = u32::from_be_bytes(record[4..8].try_into().unwrap());
        let text = String::from_utf8(record[rtsp_record::HEADER..].to_vec())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((seq, text))
    }

    fn send_encrypted_reply(
        stream: &mut TcpStream,
        key: &[u8; 16],
        outgoing: u32,
        cseq: u32,
        keep_alive: bool,
    ) -> io::Result<()> {
        let ka = if keep_alive { "Connection: keep-alive\r\n" } else { "" };
        let body = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{ka}Content-Length: 0\r\n\r\n");
        let mut record = vec![0u8; rtsp_record::HEADER];
        record.extend_from_slice(body.as_bytes());
        assert!(rtsp_record::seal(key, true, outgoing, &mut record));
        stream.write_all(&record)?;
        stream.flush()
    }

    #[test]
    fn encrypted_rtsp_client_reuses_single_tcp_connection_with_keep_alive_host() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering as AtomicOrdering},
            Arc,
        };

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let key = [0x44; 16];
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_srv = Arc::clone(&accepts);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            accepts_srv.fetch_add(1, AtomicOrdering::SeqCst);
            for outgoing in 1u32..=3 {
                let (_seq, msg) = read_encrypted_request(&mut stream, &key).unwrap();
                assert!(msg.contains("Connection: keep-alive\r\n") || msg.starts_with("PLAY "));
                let cseq: u32 = msg
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let keep_alive = !msg.starts_with("PLAY ");
                send_encrypted_reply(&mut stream, &key, outgoing, cseq, keep_alive).unwrap();
            }
        });

        let authority = addr.to_string();
        let stopped = AtomicBool::new(false);
        let mut client = RtspClient {
            peer: addr,
            authority: &authority,
            enet: None,
            tcp_stream: None,
            key: Some(&key),
            client_version: 14,
            major: 7,
            network_handle: 0,
            stopped: &stopped,
            request_seq: 0,
            server_seq: 0,
        };
        let target = format!("rtspenc://{authority}");
        client.exchange("OPTIONS", &target, &[], &[]).unwrap();
        assert!(client.tcp_stream.is_some());
        client.exchange("DESCRIBE", &target, &[], &[]).unwrap();
        assert!(client.tcp_stream.is_some());
        client.exchange("PLAY", "/", &[], &[]).unwrap();
        assert!(client.tcp_stream.is_none());
        server.join().unwrap();
        assert_eq!(accepts.load(AtomicOrdering::SeqCst), 1);
    }

    #[test]
    fn encrypted_rtsp_client_falls_back_when_host_omits_keep_alive() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering as AtomicOrdering},
            Arc,
        };

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let key = [0x45; 16];
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_srv = Arc::clone(&accepts);
        let server = thread::spawn(move || {
            for outgoing in 1u32..=3 {
                let (mut stream, _) = listener.accept().unwrap();
                accepts_srv.fetch_add(1, AtomicOrdering::SeqCst);
                let (_seq, msg) = read_encrypted_request(&mut stream, &key).unwrap();
                let cseq: u32 = msg
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                send_encrypted_reply(&mut stream, &key, outgoing, cseq, false).unwrap();
            }
        });

        let authority = addr.to_string();
        let stopped = AtomicBool::new(false);
        let mut client = RtspClient {
            peer: addr,
            authority: &authority,
            enet: None,
            tcp_stream: None,
            key: Some(&key),
            client_version: 14,
            major: 7,
            network_handle: 0,
            stopped: &stopped,
            request_seq: 0,
            server_seq: 0,
        };
        let target = format!("rtspenc://{authority}");
        client.exchange("OPTIONS", &target, &[], &[]).unwrap();
        assert!(client.tcp_stream.is_none());
        client.exchange("DESCRIBE", &target, &[], &[]).unwrap();
        assert!(client.tcp_stream.is_none());
        client.exchange("PLAY", "/", &[], &[]).unwrap();
        server.join().unwrap();
        assert_eq!(accepts.load(AtomicOrdering::SeqCst), 3);
    }
}
