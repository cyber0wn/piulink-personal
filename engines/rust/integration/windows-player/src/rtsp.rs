use crate::{rtsp_record, sdp, Codec, Packed444Format};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

mod enet;

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(8);
const POLL: Duration = Duration::from_millis(250);
const MAX_MESSAGE: usize = 128 * 1024;
const DATE: (&str, &str) = ("If-Modified-Since", "Thu, 01 Jan 1970 00:00:00 GMT");

pub struct SetupRequest<'a> {
    pub peer: SocketAddr,
    pub session_url: &'a str,
    pub key: &'a [u8; 16],
    pub key_id: u32,
    pub version: [i32; 4],
    pub width: u32,
    pub height: u32,
    pub fps: u16,
    pub bitrate_kbps: u32,
    pub channels: u8,
    pub codec: Codec,
    pub hdr: bool,
    pub yuv444: bool,
    pub server_codec_modes: Option<u32>,
    pub local: bool,
    pub full_color_range: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoProfile {
    H264,
    HevcMain,
    HevcMain10,
    Av1Main,
    Av1Main10,
    Hevc444,
    Hevc44410,
    Av1444,
    Av144410,
}

impl VideoProfile {
    pub fn codec(self) -> Codec {
        match self {
            Self::H264 => Codec::H264,
            Self::HevcMain | Self::HevcMain10 | Self::Hevc444 | Self::Hevc44410 => Codec::Hevc,
            Self::Av1Main | Self::Av1Main10 | Self::Av1444 | Self::Av144410 => Codec::Av1,
        }
    }

    pub fn bit_depth(self) -> u8 {
        match self {
            Self::HevcMain10 | Self::Av1Main10 | Self::Hevc44410 | Self::Av144410 => 10,
            _ => 8,
        }
    }

    pub fn packed_444(self) -> Option<Packed444Format> {
        match self {
            Self::Hevc444 | Self::Av1444 => Some(Packed444Format::Ayuv),
            Self::Hevc44410 | Self::Av144410 => Some(Packed444Format::Y410),
            _ => None,
        }
    }

    pub fn preferred_444_codec(server_modes: u32, hdr: bool) -> Option<Codec> {
        let profiles = if hdr {
            [Self::Hevc44410, Self::Av144410]
        } else {
            [Self::Hevc444, Self::Av1444]
        };
        profiles
            .into_iter()
            .find(|profile| {
                profile
                    .host_capability()
                    .is_some_and(|(mask, _)| server_modes & mask != 0)
            })
            .map(Self::codec)
    }

    fn client_format(self) -> u32 {
        match self {
            Self::H264 => 1,
            Self::HevcMain => 0x0100,
            Self::HevcMain10 => 0x0200,
            Self::Av1Main => 0x1000,
            Self::Av1Main10 => 0x2000,
            Self::Hevc444 => 0x0400,
            Self::Hevc44410 => 0x0800,
            Self::Av1444 => 0x4000,
            Self::Av144410 => 0x8000,
        }
    }

    fn host_capability(self) -> Option<(u32, &'static str)> {
        match self {
            Self::HevcMain10 => Some((0x0200, "sprop-parameter-sets=AAAAAU")),
            Self::Av1Main => Some((0x010000, "AV1/90000")),
            Self::Av1Main10 => Some((0x020000, "AV1/90000")),
            Self::Hevc444 => Some((0x080000, "sprop-parameter-sets=AAAAAU")),
            Self::Hevc44410 => Some((0x100000, "sprop-parameter-sets=AAAAAU")),
            Self::Av1444 => Some((0x200000, "AV1/90000")),
            Self::Av144410 => Some((0x400000, "AV1/90000")),
            _ => None,
        }
    }

    fn validate_description(self, description: &str) -> io::Result<()> {
        if self
            .host_capability()
            .is_some_and(|(_, marker)| !description.contains(marker))
        {
            return Err(unsupported(
                "The RTSP peer did not confirm the requested video codec",
            ));
        }
        Ok(())
    }
}

impl SetupRequest<'_> {
    pub(crate) fn video_profile(&self) -> io::Result<VideoProfile> {
        let profile = match (self.codec, self.hdr, self.yuv444) {
            (Codec::H264, false, false) => VideoProfile::H264,
            (Codec::Hevc, false, false) => VideoProfile::HevcMain,
            (Codec::Hevc, true, false) => VideoProfile::HevcMain10,
            (Codec::Av1, false, false) => VideoProfile::Av1Main,
            (Codec::Av1, true, false) => VideoProfile::Av1Main10,
            (Codec::Hevc, false, true) => VideoProfile::Hevc444,
            (Codec::Hevc, true, true) => VideoProfile::Hevc44410,
            (Codec::Av1, false, true) => VideoProfile::Av1444,
            (Codec::Av1, true, true) => VideoProfile::Av144410,
            (Codec::H264, _, true) => {
                return Err(unsupported("Windows 4:4:4 requires HEVC RExt or AV1 High"))
            }
            (Codec::H264, true, false) => {
                return Err(unsupported("HDR requires HEVC Main 10 or AV1 Main 10"))
            }
        };
        if let Some((capability, _)) = profile.host_capability() {
            let [major, minor, patch, build] = self.version;
            if (major, minor, patch) < (7, 1, 431) || (self.yuv444 && build >= 0) {
                return Err(unsupported(if self.yuv444 {
                    "This host cannot negotiate YUV 4:4:4"
                } else {
                    "The host version cannot confirm the HDR display state"
                }));
            }
            if !self
                .server_codec_modes
                .is_some_and(|modes| modes & capability != 0)
            {
                return Err(unsupported(if self.yuv444 {
                    "The host did not advertise the selected 4:4:4 video profile"
                } else if self.hdr {
                    "The host did not advertise the selected Main 10 codec"
                } else {
                    "The host did not advertise the selected video codec"
                }));
            }
        }
        Ok(profile)
    }
}

#[derive(Debug)]
pub struct Channel {
    pub peer: SocketAddr,
    pub ping: Option<[u8; 16]>,
}

#[derive(Debug)]
pub struct MediaSetup {
    pub video: Channel,
    pub audio: Channel,
    pub microphone_port: Option<u16>,
    pub control: SocketAddr,
    pub control_data: u32,
    pub packet_size: u32,
    pub audio_duration: u32,
    pub encryption: u32,
    pub audio_payload: String,
    pub video_profile: VideoProfile,
}

/// Negotiate the channels with the same peer that completed authenticated GameStream launch.
/// A host name in the returned RTSP URL is never used to select a separate network peer.
pub fn negotiate(request: &SetupRequest<'_>, stopped: &AtomicBool) -> io::Result<MediaSetup> {
    negotiate_with_microphone(request, stopped, false)
}

pub(crate) fn negotiate_with_microphone(request: &SetupRequest<'_>, stopped: &AtomicBool, foundation: bool) -> io::Result<MediaSetup> {
    let video_profile = request.video_profile()?;
    let [major, minor, patch, _] = request.version;
    if major < 5 {
        return Err(unsupported(
            "GameStream versions before generation 5 are unsupported",
        ));
    }
    let legacy_enet = (5..=7).contains(&major) && patch < 404;
    if request.width == 0
        || request.width > 8192
        || request.height == 0
        || request.height > 8192
        || request.fps == 0
        || !(500..=500_000).contains(&request.bitrate_kbps)
    {
        return Err(invalid("Invalid stream geometry or bitrate"));
    }
    let channel_mask = match request.channels {
        2 => 0x03,
        6 => 0x3f,
        8 => 0x63f,
        _ => return Err(invalid("Invalid audio channel count")),
    };
    let (peer, encrypted) = session_peer(request.peer, request.session_url, legacy_enet)?;
    let authority = peer.to_string();
    let base_target = if legacy_enet {
        if request.bitrate_kbps >= 15_000 && (request.local || request.channels == 2) {
            format!("rtspru://{authority}")
        } else {
            // GFE uses the advertised target to decide whether to send high-bitrate audio.
            format!("rtspru://0.0.0.0:{}", peer.port())
        }
    } else {
        format!(
            "{}://{authority}",
            if encrypted { "rtspenc" } else { "rtsp" }
        )
    };
    let client_version = match major {
        5 => 12,
        6 => 13,
        _ => 14,
    };
    let mut rtsp = Rtsp {
        peer,
        authority: &authority,
        enet: if legacy_enet {
            Some(enet::Enet::connect(peer, stopped)?)
        } else {
            None
        },
        key: encrypted.then_some(request.key),
        client_version,
        major,
        stopped,
        request_seq: 0,
        server_seq: 0,
    };
    rtsp.exchange("OPTIONS", &base_target, &[], &[])?;
    let description = rtsp.exchange(
        "DESCRIBE",
        &base_target,
        &[("Accept", "application/sdp"), DATE],
        &[],
    )?;
    let description =
        std::str::from_utf8(&description.body).map_err(|_| invalid("Invalid SDP response"))?;
    video_profile.validate_description(description)?;
    let supported = sdp_value(description, "x-ss-general.encryptionSupported").unwrap_or(0);
    let required = sdp_value(description, "x-ss-general.encryptionRequested").unwrap_or(0);
    let ref_frames = sdp_value(description, "x-nv-video[0].refPicInvalidation") == Some(1);
    let modern = (major, minor, patch) >= (7, 1, 431);
    let control_target = if modern {
        "streamid=control/13/0"
    } else {
        "streamid=control/1/0"
    };

    let audio = rtsp.setup("streamid=audio/0/0", None)?;
    let session = audio
        .get("session")
        .and_then(|field| field.split(';').next())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| invalid("Host did not return a valid session identifier"))?;
    let microphone_port = if foundation && supported & 8 != 0 && offers_microphone(description) {
        let reply = rtsp.setup("streamid=mic/0/0", Some(session));
        reply.ok().filter(|response| response.get("session").and_then(|s| s.split(';').next()) == Some(session))
            .and_then(|reply| server_address(peer, &reply, None).ok()).map(|address| address.port())
    } else {
        None
    };
    let video = rtsp.setup("streamid=video/0/0", Some(session))?;
    let control = rtsp.setup(control_target, Some(session))?;
    for other in [&video, &control] {
        let other_session = other
            .get("session")
            .and_then(|field| field.split(';').next())
            .map(str::trim);
        if other_session != Some(session) && !(legacy_enet && other_session.is_none()) {
            return Err(invalid("RTSP setup replied for a different session"));
        }
    }
    let video_channel = media_channel(peer, &video, legacy_enet.then_some(47998))?;
    let audio_channel = media_channel(peer, &audio, legacy_enet.then_some(48000))?;
    let control = (
        server_address(peer, &control, legacy_enet.then_some(47999))?,
        control
            .get("x-ss-connect-data")
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0),
    );

    let offer = sdp::Configuration {
        version: request.version,
        client_version,
        width: request.width as i32,
        height: request.height as i32,
        fps: i32::from(request.fps),
        bitrate: request.bitrate_kbps as i32,
        packet_size: if request.local { 1392 } else { 1024 },
        encryption_header: 32,
        refresh_rate: i32::from(request.fps) * 100,
        color_space: if request.hdr { 2 } else { 1 },
        color_range: i32::from(!request.hdr && request.full_color_range),
        channels: i32::from(request.channels),
        channel_mask,
        rtsp_port: peer.port(),
        video_port: video_channel.peer.port(),
        video_format: video_profile.client_format(),
        video_capabilities: 0,
        audio_capabilities: 0,
        encryption_supported: supported,
        encryption_requested: required,
        encryption_enabled: if foundation { supported & 8 } else { 0 },
        client_encryption: 3,
        ipv4: peer.is_ipv4(),
        local: request.local,
        high_quality_surround: false,
        decoder_invalidation: ref_frames,
    };
    let (offer, effects) = sdp::desktop_offer(&offer, &peer.ip().to_string())?;
    if required & !effects.encryption_enabled != 0 {
        return Err(unsupported(
            "The RTSP peer requires an unsupported encryption mode",
        ));
    }
    let announce = if modern {
        control_target
    } else {
        "streamid=video"
    };
    rtsp.exchange(
        "ANNOUNCE",
        announce,
        &[("Session", session), ("Content-Type", "application/sdp")],
        &offer,
    )?;
    for target in if modern {
        &["/"][..]
    } else {
        &["streamid=video", "streamid=audio"][..]
    } {
        rtsp.exchange("PLAY", target, &[("Session", session)], &[])?;
    }
    Ok(MediaSetup {
        video: video_channel,
        audio: audio_channel,
        microphone_port,
        control: control.0,
        control_data: control.1,
        packet_size: effects.packet_size as u32,
        audio_duration: effects.audio_duration as u32,
        encryption: effects.encryption_enabled,
        audio_payload: description.to_owned(),
        video_profile,
    })
}

struct Rtsp<'a> {
    peer: SocketAddr,
    authority: &'a str,
    enet: Option<enet::Enet>,
    key: Option<&'a [u8; 16]>,
    client_version: i32,
    major: i32,
    stopped: &'a AtomicBool,
    request_seq: u32,
    server_seq: u32,
}

impl Rtsp<'_> {
    fn setup(&mut self, target: &str, session: Option<&str>) -> io::Result<Response> {
        let transport = if self.enet.is_some() && self.major < 6 {
            " "
        } else {
            "unicast;X-GS-ClientPort=50000-50001"
        };
        let mut headers = vec![("Transport", transport), DATE];
        if let Some(session) = session {
            headers.push(("Session", session));
        }
        self.exchange("SETUP", target, &headers, &[])
    }

    fn exchange(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> io::Result<Response> {
        self.request_seq = self
            .request_seq
            .checked_add(1)
            .ok_or_else(|| invalid("RTSP sequence exhausted"))?;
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
        }
        for (name, value) in headers {
            write!(message, "{name}: {value}\r\n")?;
        }
        if self.enet.is_none() || !body.is_empty() {
            write!(message, "Content-Length: {}\r\n", body.len())?;
        }
        message.extend_from_slice(b"\r\n");
        let response = if let Some(enet) = &mut self.enet {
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
        if response.status != 200 {
            return Err(io::Error::other(format!(
                "RTSP {method} returned status {}",
                response.status
            )));
        }
        Ok(response)
    }

    fn exchange_tcp(&mut self, mut message: Vec<u8>, body: &[u8]) -> io::Result<Response> {
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        message.extend_from_slice(body);
        if let Some(key) = self.key {
            if !rtsp_record::seal(key, false, self.request_seq, &mut message) {
                return Err(invalid("Could not seal RTSP message"));
            }
        }
        let mut stream = self.connect(deadline)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(POLL))?;
        stream.set_write_timeout(Some(POLL))?;
        for chunk in message.chunks(536) {
            write_all_before(&mut stream, chunk, deadline, self.stopped)?;
        }
        let mut reply = Vec::new();
        let mut block = [0; 4096];
        loop {
            check_deadline(self.stopped, deadline)?;
            match stream.read(&mut block) {
                Ok(0) => break,
                Ok(size) if size <= MAX_MESSAGE - reply.len() => {
                    reply.extend_from_slice(&block[..size])
                }
                Ok(_) => return Err(invalid("RTSP response exceeds the message limit")),
                Err(error) if retryable(&error) => continue,
                Err(error) => return Err(error),
            }
            if self.key.is_some() && reply.len() >= 4 {
                let size = rtsp_record::encrypted_payload_length(reply[..4].try_into().unwrap())
                    .ok_or_else(|| invalid("The host sent a cleartext RTSP response"))?
                    as usize;
                if size > MAX_MESSAGE - rtsp_record::HEADER
                    || reply.len() > size + rtsp_record::HEADER
                {
                    return Err(invalid("RTSP record length does not match its header"));
                }
                if reply.len() == size + rtsp_record::HEADER {
                    break;
                }
            }
        }
        let clear = if let Some(key) = self.key {
            if !rtsp_record::open(key, true, &mut reply) {
                return Err(invalid("RTSP response authentication failed"));
            }
            let sequence = u32::from_be_bytes(reply[4..8].try_into().unwrap());
            if sequence <= self.server_seq {
                return Err(invalid("Repeated or out-of-order RTSP response"));
            }
            self.server_seq = sequence;
            &reply[rtsp_record::HEADER..]
        } else {
            reply.as_slice()
        };
        Response::parse(clear, self.request_seq)
    }

    fn connect(&self, deadline: Instant) -> io::Result<TcpStream> {
        loop {
            check_deadline(self.stopped, deadline)?;
            let attempt_timeout = tcp_connect_attempt_timeout(deadline, Instant::now());
            match TcpStream::connect_timeout(&self.peer, attempt_timeout) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Err(error)
                    if retryable(&error) || error.kind() == io::ErrorKind::ConnectionRefused =>
                {
                    thread::sleep(Duration::from_millis(25))
                }
                Err(error) => return Err(error),
            }
        }
    }
}

fn check_deadline(stopped: &AtomicBool, deadline: Instant) -> io::Result<()> {
    if stopped.load(Ordering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Stream setup cancelled",
        ))
    } else if Instant::now() >= deadline {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "RTSP exchange timed out",
        ))
    } else {
        Ok(())
    }
}

struct Response {
    status: u16,
    fields: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn parse(message: &[u8], sequence: u32) -> io::Result<Self> {
        let (mut response, body) = Self::parse_header(message, sequence)?;
        if body.len() != response.body_length()?.unwrap_or(0) {
            return Err(invalid("RTSP body length does not match its header"));
        }
        response.body.extend_from_slice(body);
        Ok(response)
    }

    fn parse_header(message: &[u8], sequence: u32) -> io::Result<(Self, &[u8])> {
        let end = message
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .ok_or_else(|| invalid("Incomplete RTSP response"))?;
        let headers =
            std::str::from_utf8(&message[..end]).map_err(|_| invalid("Invalid RTSP header"))?;
        let mut lines = headers.split("\r\n");
        let mut status_line = lines.next().unwrap_or_default().split_ascii_whitespace();
        if status_line.next() != Some("RTSP/1.0") {
            return Err(invalid("Unexpected RTSP version"));
        }
        let status = status_line
            .next()
            .and_then(|value| value.parse().ok())
            .filter(|value| (100..=599).contains(value))
            .ok_or_else(|| invalid("Invalid RTSP result code"))?;
        let mut response = Self {
            status,
            fields: Vec::new(),
            body: Vec::new(),
        };
        for field in lines {
            let (name, value) = field
                .split_once(':')
                .ok_or_else(|| invalid("Invalid RTSP header field"))?;
            let name = name.to_ascii_lowercase();
            if response.get(&name).is_some() || response.fields.len() >= 64 {
                return Err(invalid("Unexpected duplicate or too many RTSP fields"));
            }
            response.fields.push((name, value.trim().to_owned()));
        }
        if response
            .get("cseq")
            .and_then(|value| value.parse::<u32>().ok())
            != Some(sequence)
        {
            return Err(invalid("RTSP response sequence does not match the request"));
        }
        Ok((response, &message[end + 4..]))
    }

    fn body_length(&self) -> io::Result<Option<usize>> {
        self.get("content-length")
            .map(|value| {
                value
                    .parse::<usize>()
                    .map_err(|_| invalid("Invalid RTSP content length"))
            })
            .transpose()
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn offers_microphone(description: &str) -> bool {
    let mut in_mic_section = false;
    for line in description.lines().map(str::trim) {
        if line.starts_with("m=") {
            let fields: Vec<_> = line.split_ascii_whitespace().collect();
            in_mic_section = fields.len() == 4 && fields[0] == "m=audio"
                && fields[1].parse::<u16>().is_ok_and(|port| port != 0)
                && fields[2] == "RTP/AVP" && fields[3] == "96";
        } else if in_mic_section && line.eq_ignore_ascii_case("a=rtpmap:96 opus/48000/2") {
            return true;
        }
    }
    false
}

fn server_address(
    mut peer: SocketAddr,
    response: &Response,
    fallback: Option<u16>,
) -> io::Result<SocketAddr> {
    let port = response
        .get("transport")
        .and_then(|value| {
            value
                .split(';')
                .find_map(|part| part.trim().strip_prefix("server_port="))
        })
        .and_then(|value| value.split('-').next()?.parse::<u16>().ok())
        .filter(|&port| port != 0)
        .or(fallback)
        .ok_or_else(|| invalid("Host did not provide a media port"))?;
    peer.set_port(port);
    Ok(peer)
}

fn media_channel(
    peer: SocketAddr,
    response: &Response,
    fallback: Option<u16>,
) -> io::Result<Channel> {
    let ping = response
        .get("x-ss-ping-payload")
        .map(|value| {
            value
                .as_bytes()
                .try_into()
                .map_err(|_| invalid("Invalid media probe payload length"))
        })
        .transpose()?;
    Ok(Channel {
        peer: server_address(peer, response, fallback)?,
        ping,
    })
}

fn sdp_value(description: &str, name: &str) -> Option<u32> {
    description
        .lines()
        .filter_map(|line| line.strip_prefix("a=")?.split_once(':'))
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value.trim().parse().ok())
}

fn session_peer(
    mut peer: SocketAddr,
    url: &str,
    legacy_enet: bool,
) -> io::Result<(SocketAddr, bool)> {
    if url.len() > 1024 || !url.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid("Invalid RTSP session URL"));
    }
    let (scheme, value) = url
        .split_once("://")
        .ok_or_else(|| invalid("Invalid RTSP scheme"))?;
    let encrypted = match scheme {
        "rtspenc" if !legacy_enet => true,
        "rtspenc" => return Err(unsupported("Encrypted RTSP requires TCP")),
        "rtsp" => false,
        "rtspru" if legacy_enet => false,
        _ => return Err(invalid("Invalid RTSP scheme")),
    };
    let authority = value.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains(['@', '?', '#']) {
        return Err(invalid("Invalid RTSP authority"));
    }
    let port = if let Some(remainder) = authority.strip_prefix('[') {
        let (_, suffix) = remainder
            .split_once(']')
            .ok_or_else(|| invalid("Invalid RTSP authority"))?;
        if suffix.is_empty() {
            None
        } else {
            Some(
                suffix
                    .strip_prefix(':')
                    .ok_or_else(|| invalid("Invalid RTSP authority"))?,
            )
        }
    } else {
        authority.split_once(':').map(|(_, port)| port)
    };
    let port = match port {
        Some(port) => port
            .parse::<u16>()
            .ok()
            .filter(|&port| port != 0)
            .ok_or_else(|| invalid("Invalid RTSP port"))?,
        None if legacy_enet => 48010,
        None => return Err(invalid("The launch response did not provide an RTSP port")),
    };
    peer.set_port(port);
    Ok((peer, encrypted))
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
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
            Err(error) if retryable(&error) => thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod playback_444;

    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn performs_the_real_encrypted_setup_sequence_and_keeps_the_paired_peer() {
        encrypted_setup(VideoProfile::H264, 0, 0, 3);
    }

    #[test]
    fn shared_sdp_announces_exact_hevc_and_av1_main10_profiles() {
        encrypted_setup(VideoProfile::HevcMain10, 1, 1, 4);
        encrypted_setup(VideoProfile::Av1Main10, 2, 1, 4);
    }

    #[test]
    fn encrypted_sdp_announces_exact_hevc_and_av1_444_profiles() {
        for (profile, codec, hdr, csc) in [
            (VideoProfile::Hevc444, 1, 0, 3),
            (VideoProfile::Hevc44410, 1, 1, 4),
            (VideoProfile::Av1444, 2, 0, 3),
            (VideoProfile::Av144410, 2, 1, 4),
        ] {
            encrypted_setup(profile, codec, hdr, csc);
        }
    }

    #[test]
    fn yuv444_uses_only_the_exact_host_codec_depth_and_wire_dialect() {
        let peer = (Ipv4Addr::LOCALHOST, 9).into();
        let mut request = fixture_request(
            peer,
            "rtspenc://127.0.0.1:9",
            &[0; 16],
            VideoProfile::Hevc444,
        );
        for host_modes in [None, Some(0x0200), Some(0x100000), Some(0x200000)] {
            request.server_codec_modes = host_modes;
            assert_eq!(
                request.video_profile().unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }
        request.server_codec_modes = Some(0x080000);
        request.version[3] = 0;
        assert_eq!(
            request.video_profile().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        request.version[3] = -1;
        request.codec = Codec::H264;
        assert_eq!(
            request.video_profile().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            VideoProfile::preferred_444_codec(0x280000, false),
            Some(Codec::Hevc)
        );
        assert_eq!(
            VideoProfile::preferred_444_codec(0x480000, true),
            Some(Codec::Av1)
        );
        assert_eq!(VideoProfile::preferred_444_codec(0x280000, true), None);
    }

    #[test]
    fn high_rtt_connect_timeout_and_retryable_writes_work() {
        let now = Instant::now();
        assert_eq!(
            tcp_connect_attempt_timeout(now + Duration::from_secs(10), now),
            Duration::from_secs(3)
        );
        assert_eq!(
            tcp_connect_attempt_timeout(now + Duration::from_millis(750), now),
            Duration::from_millis(750)
        );

        struct FlakyWriter(usize, Vec<u8>);
        impl Write for FlakyWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if self.0 > 0 {
                    self.0 -= 1;
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                let n = buf.len().min(4);
                self.1.extend_from_slice(&buf[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writer = FlakyWriter(2, Vec::new());
        write_all_before(
            &mut writer,
            b"DESCRIBE rtspenc://127.0.0.1:48998 RTSP/1.0",
            Instant::now() + Duration::from_secs(2),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(writer.1, b"DESCRIBE rtspenc://127.0.0.1:48998 RTSP/1.0");
    }

    fn fixture_request<'a>(
        address: SocketAddr,
        url: &'a str,
        key: &'a [u8; 16],
        profile: VideoProfile,
    ) -> SetupRequest<'a> {
        SetupRequest {
            peer: address,
            session_url: url,
            key,
            key_id: 0,
            version: [7, 1, 450, -1],
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 6500,
            channels: 2,
            codec: profile.codec(),
            hdr: profile.bit_depth() == 10,
            yuv444: profile.packed_444().is_some(),
            server_codec_modes: profile.host_capability().map(|(mask, _)| mask),
            local: true,
            full_color_range: true,
        }
    }

    #[test]
    fn rejects_unsupported_hdr_profiles_and_hosts_before_starting_media() {
        let peer = (Ipv4Addr::LOCALHOST, 9).into();
        let mut setup =
            fixture_request(peer, "rtspenc://127.0.0.1:9", &[0; 16], VideoProfile::H264);
        setup.hdr = true;
        assert_eq!(
            negotiate(&setup, &AtomicBool::default())
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        setup.codec = Codec::Hevc;
        for caps in [None, Some(0x0100), Some(0x020000)] {
            setup.server_codec_modes = caps;
            assert_eq!(
                negotiate(&setup, &AtomicBool::default())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported
            );
        }
        setup.server_codec_modes = Some(0x0200);
        setup.version = [7, 1, 430, -1];
        assert_eq!(
            negotiate(&setup, &AtomicBool::default())
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            VideoProfile::HevcMain10
                .validate_description("a=rtpmap:98 AV1/90000")
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            VideoProfile::Av1Main10
                .validate_description("sprop-parameter-sets=AAAAAU")
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
    }

    fn encrypted_setup(profile: VideoProfile, format: u32, hdr: u32, csc: u32) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let key = [0x54; 16];
        let worker = encrypted_host(
            listener,
            key,
            [47998, 47996, 47999],
            profile,
            [format, hdr, csc, 1280],
            None,
        );
        let url = format!("rtspenc://203.0.113.10:{}", address.port());
        let setup = negotiate(
            &fixture_request(address, &url, &key, profile),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(setup.video.peer, (Ipv4Addr::LOCALHOST, 47996).into());
        assert_eq!(setup.audio.peer, (Ipv4Addr::LOCALHOST, 47998).into());
        assert_eq!(setup.control_data, 395);
        assert_eq!(setup.encryption, 7);
        assert_eq!(setup.video.ping, Some(*b"abcdef0123456789"));
        assert_eq!(setup.video_profile, profile);
        worker.join().unwrap();
    }

    #[test]
    fn foundation_microphone_uses_negotiated_port_and_session_encryption() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer = listener.local_addr().unwrap();
        let key = [0x54; 16];
        let worker = encrypted_host(listener, key, [47998, 47996, 47999], VideoProfile::H264,
            [0, 0, 3, 1280], Some(49555));
        let url = format!("rtspenc://127.0.0.1:{}", peer.port());
        let setup = negotiate_with_microphone(&fixture_request(peer, &url, &key, VideoProfile::H264),
            &AtomicBool::new(false), true).unwrap();
        assert_eq!(setup.microphone_port, Some(49555));
        assert_eq!(setup.encryption, 15);
        worker.join().unwrap();
    }

    fn encrypted_host(
        listener: TcpListener,
        key: [u8; 16],
        [audio, video, control]: [u16; 3],
        profile: VideoProfile,
        [format, hdr, csc, width]: [u32; 4],
        microphone: Option<u16>,
    ) -> thread::JoinHandle<()> {
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let mut sequence = vec!["OPTIONS", "DESCRIBE", "SETUP", "SETUP", "SETUP", "ANNOUNCE", "PLAY"];
            if microphone.is_some() { sequence.insert(3, "SETUP"); }
            for (index, method) in sequence.into_iter().enumerate() {
                let sequence = index as u32 + 1;
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut header = [0; rtsp_record::HEADER];
                stream.read_exact(&mut header).unwrap();
                let length = rtsp_record::encrypted_payload_length(header[..4].try_into().unwrap())
                    .unwrap() as usize;
                let mut record = header.to_vec();
                record.resize(rtsp_record::HEADER + length, 0);
                stream
                    .read_exact(&mut record[rtsp_record::HEADER..])
                    .unwrap();
                assert!(rtsp_record::open(&key, false, &mut record));
                let request = std::str::from_utf8(&record[rtsp_record::HEADER..]).unwrap();
                assert!(request.starts_with(method));
                assert!(request.contains(&format!("\r\nCSeq: {sequence}\r\n")));
                assert!(request.contains(&format!("\r\nHost: {address}\r\n")));
                let body = if method == "DESCRIBE" {
                    // Sunshine and the Rust Host use these same codec markers.
                    if microphone.is_some() {
                        "a=x-ss-general.encryptionSupported:15\na=x-ss-general.encryptionRequested:15\nm=audio 49123 RTP/AVP 96\na=rtpmap:96 opus/48000/2\n"
                    } else {
                        "a=x-ss-general.encryptionSupported:7\na=x-ss-general.encryptionRequested:7\nsprop-parameter-sets=AAAAAU\na=rtpmap:98 AV1/90000\n"
                    }
                } else {
                    ""
                };
                let setup_index = if microphone.is_some() && index > 3 { index - 1 } else { index };
                let fields = if let Some(port) = microphone.filter(|_| index == 3) {
                    assert!(request.starts_with("SETUP streamid=mic/0/0 "));
                    assert!(request.contains("\r\nSession: live\r\n"));
                    format!("Session: live;timeout=90\r\nTransport: server_port={port}\r\n")
                } else { match setup_index {
                    2 => format!("Session: live;timeout=90\r\nTransport: unicast;server_port={audio}\r\nX-SS-Ping-Payload: abcdef0123456789\r\n"),
                    3 => format!("Session: live;timeout=90\r\nTransport: server_port={video}\r\nX-SS-Ping-Payload: abcdef0123456789\r\n"),
                    4 => format!("Session: live;timeout=90\r\nTransport: server_port={control}\r\nX-SS-Connect-Data: 395\r\n"),
                    _ => String::new(),
                }};
                if method == "ANNOUNCE" {
                    let mask = if microphone.is_some() { 15 } else { 7 };
                    assert!(request.contains(&format!("a=x-ss-general.encryptionEnabled:{mask}")));
                    let (_, offer) = request.split_once("\r\n\r\n").unwrap();
                    assert_eq!(
                        sdp_value(offer, "x-nv-video[0].clientViewportWd"),
                        Some(width)
                    );
                    assert_eq!(sdp_value(offer, "x-nv-video[0].encoderCscMode"), Some(csc));
                    assert_eq!(
                        sdp_value(offer, "x-nv-video[0].dynamicRangeMode"),
                        Some(hdr)
                    );
                    assert_eq!(
                        sdp_value(offer, "x-nv-vqos[0].bitStreamFormat"),
                        Some(format)
                    );
                    assert_eq!(
                        sdp_value(offer, "x-ss-video[0].chromaSamplingType"),
                        Some(u32::from(profile.packed_444().is_some()))
                    );
                }
                let mut record = vec![0; rtsp_record::HEADER];
                write!(record, "RTSP/1.0 200 OK\r\nCSeq: {sequence}\r\n{fields}Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                assert!(rtsp_record::seal(&key, true, sequence, &mut record));
                stream.write_all(&record[..3]).unwrap();
                stream.write_all(&record[3..]).unwrap();
            }
        })
    }
}
