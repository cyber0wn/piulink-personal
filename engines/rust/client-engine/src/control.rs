use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use aes_gcm::{
    aead::{consts::U16, AeadInPlace, KeyInit},
    aes::{
        cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit},
        Aes128,
    },
    AesGcm,
};
use piulink_wire::media_crypto;
use rusty_enet::{Event, EventNoRef, Host, HostSettings, Packet, PeerID};
use socket2::{Domain, Protocol, Socket, Type};
use zeroize::Zeroizing;

const CHANNEL_LIMIT: usize = 0x30;
const KEEP_ALIVE: Duration = Duration::from_millis(100);
const REQUEST_IDR: u16 = 0x0302;
const START_A: u16 = 0x0305;
const START_B: u16 = 0x0307;
const INPUT_DATA: u16 = 0x0206;
const TERMINATION_EXT: u16 = 0x0109;
const TERMINATION_LEGACY: u16 = 0x0100;
const UTF8_CHANNEL: u8 = 6;

fn is_transient_udp_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::Interrupted
    ) || matches!(err.raw_os_error(), Some(10054 | 10061 | 111))
}

pub enum IncomingControl {
    Rumble {
        controller: u16,
        low: u16,
        high: u16,
    },
    RumbleTriggers {
        controller: u16,
        left: u16,
        right: u16,
    },
    MotionState {
        controller: u16,
        motion_type: u8,
        rate_hz: u16,
    },
    ControllerLed {
        controller: u16,
        r: u8,
        g: u8,
        b: u8,
    },
    HdrMode {
        enabled: bool,
        metadata: Option<[u8; 26]>,
    },
    PiuLinkAck {
        op: u32,
        value: i32,
    },
    Terminated(i32),
}

enum ControlMode {
    V2 {
        sunshine: bool,
        sequence: u32,
        server_sequence: Option<u32>,
    },
    V1 {
        version: (i32, i32, i32),
        iv: Zeroizing<[u8; 16]>,
        last_seen: Option<u32>,
        last_good: u32,
    },
}

pub struct ControlStream {
    host: Host<UdpSocket>,
    peer: PeerID,
    key: Zeroizing<[u8; 16]>,
    mode: ControlMode,
    last_ping: Instant,
    video_decoded: bool,
}

impl ControlStream {
    pub fn connect(
        address: SocketAddr,
        connect_data: u32,
        key: &[u8; 16],
        key_id: u32,
        version: [i32; 4],
        encryption_enabled: u32,
        network_handle: u64,
        stopped: &AtomicBool,
    ) -> io::Result<Self> {
        let [major, minor, patch, build] = version;
        let release = (major, minor, patch);
        let encrypted = (encryption_enabled & 1 != 0) && release >= (7, 1, 431);
        let sunshine = build < 0;

        let domain = if address.is_ipv4() {
            Domain::IPV4
        } else {
            Domain::IPV6
        };
        let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        let _ = crate::bind_socket_to_network(&sock, network_handle);
        let bind_addr = if address.is_ipv4() {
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
                channel_limit: CHANNEL_LIMIT,
                ..Default::default()
            },
        )
        .map_err(io::Error::other)?;
        let peer = host
            .connect(address, CHANNEL_LIMIT, connect_data)
            .map_err(io::Error::other)?
            .id();

        let deadline = Instant::now() + Duration::from_secs(10);
        while !stopped.load(Ordering::Acquire) && Instant::now() < deadline {
            let event = match host.service() {
                Ok(ev) => ev.map(Event::no_ref),
                Err(ref err) if is_transient_udp_error(err) => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(err) => return Err(err),
            };
            match event {
                Some(EventNoRef::Connect { peer: p, .. }) if p == peer => {
                    let mode = if encrypted {
                        ControlMode::V2 {
                            sunshine,
                            sequence: 0,
                            server_sequence: None,
                        }
                    } else {
                        host.flush();
                        host.peer_mut(peer).set_timeout(2, 10_000, 10_000);
                        let mut iv = Zeroizing::new([0u8; 16]);
                        iv[..4].copy_from_slice(&key_id.to_be_bytes());
                        ControlMode::V1 {
                            version: release,
                            iv,
                            last_seen: None,
                            last_good: 0,
                        }
                    };
                    let mut stream = Self {
                        host,
                        peer,
                        key: Zeroizing::new(*key),
                        mode,
                        last_ping: Instant::now(),
                        video_decoded: false,
                    };
                    stream.send_startup()?;
                    stream.host.flush();
                    return Ok(stream);
                }
                Some(EventNoRef::Disconnect { .. }) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "Control peer disconnected during startup",
                    ))
                }
                _ => thread::sleep(Duration::from_millis(3)),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Control stream connect timed out",
        ))
    }

    fn send_startup(&mut self) -> io::Result<()> {
        match self.mode {
            ControlMode::V2 { .. } => {
                self.request_idr()?;
                self.send_v2(START_B, &[0], 0, true)
            }
            ControlMode::V1 { version, .. } => {
                self.queue_raw(&v1_record(START_A, &[0, 0]), 0, true)?;
                self.queue_raw(&v1_record(START_B, &[0]), 0, true)?;
                if version >= (7, 1, 0) {
                    self.send_input(&[0, 0, 0, 6, 13, 0, 0, 0, 1, 0], 0, true)?;
                }
                Ok(())
            }
        }
    }

    pub fn mark_video_decoded(&mut self) {
        self.video_decoded = true;
    }

    pub fn observe_video(&mut self, latest_seen: Option<u32>, complete: Option<u32>) {
        if let ControlMode::V1 {
            ref mut last_seen,
            ref mut last_good,
            ..
        } = self.mode
        {
            if latest_seen.is_some() {
                *last_seen = latest_seen;
            }
            if let Some(c) = complete {
                *last_good = c;
            }
        }
    }

    pub fn request_idr(&mut self) -> io::Result<()> {
        match &self.mode {
            ControlMode::V2 { .. } => self.send_v2(REQUEST_IDR, &[0, 0], 0, true),
            ControlMode::V1 { last_seen, .. } => {
                let last = last_seen.unwrap_or(0);
                let mut data = [0u8; 24];
                data[..8].copy_from_slice(&u64::from(last.saturating_sub(32)).to_le_bytes());
                data[8..16].copy_from_slice(&u64::from(last).to_le_bytes());
                self.queue_raw(&v1_record(0x0301, &data), 0, true)
            }
        }
    }

    pub fn send_piulink_control(&mut self, op: i32, val: i32) -> io::Result<()> {
        if matches!(self.mode, ControlMode::V2 { .. }) {
            let mut body = [0u8; 8];
            body[..4].copy_from_slice(&(op as u32).to_le_bytes());
            body[4..].copy_from_slice(&val.to_le_bytes());
            self.send_v2(0x55a0, &body, 0, true)?;
            self.host.flush();
        }
        Ok(())
    }

    pub fn send_input(&mut self, body: &[u8], channel: u8, reliable: bool) -> io::Result<()> {
        match &mut self.mode {
            ControlMode::V2 { .. } => self.send_v2(INPUT_DATA, body, channel, reliable),
            ControlMode::V1 { version, iv, .. } => {
                let pkt = encrypt_v1_input(*version, &self.key, iv, body)?;
                self.queue_raw(&pkt, 0, reliable)
            }
        }
    }

    pub fn flush(&mut self) {
        self.host.flush();
    }

    pub fn rtt_info(&self) -> Option<(u32, u32)> {
        let peer = self.host.peer(self.peer);
        let rtt = u32::try_from(peer.round_trip_time().as_millis()).ok()?;
        let var = u32::try_from(peer.round_trip_time_variance().as_millis()).ok()?;
        let default = rusty_enet::consts::PEER_DEFAULT_ROUND_TRIP_TIME;
        (rtt != 0 && (rtt != default || var != 0)).then_some((rtt, var))
    }

    pub fn service(&mut self, mut on_event: impl FnMut(IncomingControl)) -> io::Result<()> {
        let ping_period = match &self.mode {
            ControlMode::V1 { version, .. } if *version < (7, 1, 415) => Duration::from_millis(50),
            _ => KEEP_ALIVE,
        };
        if self.last_ping.elapsed() >= ping_period {
            match &self.mode {
                ControlMode::V2 { .. } => {
                    self.send_v2(0x0200, &[4, 0, 0, 0, 0, 0, 0, 0], 0, true)?;
                }
                ControlMode::V1 {
                    version, last_good, ..
                } => {
                    if *version >= (7, 1, 415) {
                        self.queue_raw(&v1_record(0x0200, &[4, 0, 0, 0, 0, 0, 0, 0]), 0, true)?;
                    } else {
                        let mut body = [0u8; 32];
                        body[4..8].copy_from_slice(&50u32.to_le_bytes());
                        body[8..12].copy_from_slice(&1000u32.to_le_bytes());
                        body[12..20].copy_from_slice(&u64::from(*last_good).to_le_bytes());
                        body[28..32].copy_from_slice(&0x14u32.to_le_bytes());
                        self.queue_raw(&v1_record(0x0201, &body), 0, false)?;
                    }
                }
            }
            self.last_ping = Instant::now();
        }

        for _ in 0..32 {
            let event = match self.host.service() {
                Ok(ev) => ev.map(Event::no_ref),
                Err(ref err) if is_transient_udp_error(err) => break,
                Err(err) => return Err(err),
            };
            match event {
                Some(EventNoRef::Disconnect { peer, .. }) if peer == self.peer => {
                    on_event(IncomingControl::Terminated(-1));
                    return Ok(());
                }
                Some(EventNoRef::Receive { peer, packet, .. }) if peer == self.peer => {
                    if let Some((kind, body)) = self.decode_incoming(packet.data()) {
                        if let Some(ev) = self.parse_control_event(kind, &body) {
                            on_event(ev);
                        }
                    }
                }
                None => break,
                _ => {}
            }
        }
        Ok(())
    }

    fn decode_incoming(&mut self, bytes: &[u8]) -> Option<(u16, Vec<u8>)> {
        match &mut self.mode {
            ControlMode::V2 {
                sunshine,
                server_sequence,
                ..
            } => {
                if !(28..=(32_768 + 28)).contains(&bytes.len()) {
                    return None;
                }
                let mut data = bytes.to_vec();
                if !media_crypto::control_packet(&self.key[..], *sunshine, true, false, 0, &mut data)
                {
                    return None;
                }
                let seq = u32::from_le_bytes(data[4..8].try_into().ok()?);
                if server_sequence.is_some_and(|prev| seq <= prev) {
                    return None;
                }
                *server_sequence = Some(seq);
                let kind = u16::from_le_bytes(data[24..26].try_into().ok()?);
                Some((kind, data.split_off(28)))
            }
            ControlMode::V1 { .. } => {
                if bytes.len() < 2 {
                    return None;
                }
                let kind = u16::from_le_bytes([bytes[0], bytes[1]]);
                Some((kind, bytes[2..].to_vec()))
            }
        }
    }

    fn parse_control_event(&self, kind: u16, body: &[u8]) -> Option<IncomingControl> {
        match kind {
            0x010b => {
                let p = body.get(4..10)?;
                Some(IncomingControl::Rumble {
                    controller: u16::from_le_bytes([p[0], p[1]]),
                    low: u16::from_le_bytes([p[2], p[3]]),
                    high: u16::from_le_bytes([p[4], p[5]]),
                })
            }
            0x5500 => {
                let p = body.get(..6)?;
                Some(IncomingControl::RumbleTriggers {
                    controller: u16::from_le_bytes([p[0], p[1]]),
                    left: u16::from_le_bytes([p[2], p[3]]),
                    right: u16::from_le_bytes([p[4], p[5]]),
                })
            }
            0x5501 => {
                let p = body.get(..5)?;
                Some(IncomingControl::MotionState {
                    controller: u16::from_le_bytes([p[0], p[1]]),
                    rate_hz: u16::from_le_bytes([p[2], p[3]]),
                    motion_type: p[4],
                })
            }
            0x5502 => {
                let p = body.get(..5)?;
                Some(IncomingControl::ControllerLed {
                    controller: u16::from_le_bytes([p[0], p[1]]),
                    r: p[2],
                    g: p[3],
                    b: p[4],
                })
            }
            0x010e => {
                let enabled = *body.first()? != 0;
                let meta = if enabled && body.len() >= 1 + 26 {
                    let mut m = [0u8; 26];
                    m.copy_from_slice(&body[1..27]);
                    Some(m)
                } else {
                    None
                };
                Some(IncomingControl::HdrMode {
                    enabled,
                    metadata: meta,
                })
            }
            0x55a1 if body.len() >= 8 => {
                let op = u32::from_le_bytes(body[0..4].try_into().ok()?);
                let val = i32::from_le_bytes(body[4..8].try_into().ok()?);
                (op <= 4).then_some(IncomingControl::PiuLinkAck { op, value: val })
            }
            TERMINATION_EXT | TERMINATION_LEGACY => {
                let (reason, ext) = match body {
                    [a, b, c, d, ..] => (u32::from_be_bytes([*a, *b, *c, *d]), true),
                    [a, b] => (u32::from(u16::from_le_bytes([*a, *b])), false),
                    _ => return None,
                };
                let code = match (ext, reason) {
                    (true, 0x800e9403) => -104,
                    (true, 0x800e9302) => -103,
                    (true, 0x80030023) | (false, 0x0100) if !self.video_decoded => -102,
                    (true, 0x80030023) | (false, 0x0100) => 0,
                    _ => reason as i32,
                };
                Some(IncomingControl::Terminated(code))
            }
            _ => None,
        }
    }

    fn send_v2(&mut self, kind: u16, body: &[u8], channel: u8, reliable: bool) -> io::Result<()> {
        let ControlMode::V2 {
            sunshine, sequence, ..
        } = &mut self.mode
        else {
            return Err(io::Error::other("V2 unavailable"));
        };
        let len = u16::try_from(body.len()).map_err(|_| io::Error::other("Control msg too big"))?;
        let seq = *sequence;
        *sequence = seq.wrapping_add(1);
        let mut record = vec![0u8; 24];
        record.extend_from_slice(&kind.to_le_bytes());
        record.extend_from_slice(&len.to_le_bytes());
        record.extend_from_slice(body);
        if !media_crypto::control_packet(&self.key[..], *sunshine, false, true, seq, &mut record) {
            return Err(io::Error::other("Control encrypt failed"));
        }
        let wire_ch = if channel == UTF8_CHANNEL && !*sunshine {
            0
        } else {
            channel
        };
        self.queue_raw(&record, wire_ch, reliable)
    }

    fn queue_raw(&mut self, data: &[u8], channel: u8, reliable: bool) -> io::Result<()> {
        let pkt = if reliable {
            Packet::reliable(data)
        } else {
            Packet::unreliable(data)
        };
        self.host
            .peer_mut(self.peer)
            .send(channel, &pkt)
            .map_err(io::Error::other)
    }
}

impl Drop for ControlStream {
    fn drop(&mut self) {
        self.host.peer_mut(self.peer).disconnect_now(0);
        self.host.flush();
    }
}

fn v1_record(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(2 + body.len());
    v.extend_from_slice(&kind.to_le_bytes());
    v.extend_from_slice(body);
    v
}

fn encrypt_v1_input(
    version: (i32, i32, i32),
    key: &[u8; 16],
    iv: &mut Zeroizing<[u8; 16]>,
    clear: &[u8],
) -> io::Result<Vec<u8>> {
    let input_type: u16 = if version.0 == 5 { 0x0207 } else { 0x0206 };
    let mut pkt = input_type.to_le_bytes().to_vec();
    if version.0 >= 7 {
        let sealed_len = (16 + clear.len()) as u32;
        pkt.extend_from_slice(&sealed_len.to_be_bytes());
        pkt.extend_from_slice(&[0u8; 16]);
        pkt.extend_from_slice(clear);
        let (prefix, ct) = pkt.split_at_mut(22);
        let cipher = AesGcm::<Aes128, U16>::new(key.into());
        let tag = cipher
            .encrypt_in_place_detached((&**iv).into(), b"", ct)
            .map_err(|_| io::Error::other("Legacy GCM encrypt failed"))?;
        prefix[6..].copy_from_slice(&tag);
        if ct.len() >= 16 {
            iv.copy_from_slice(&ct[ct.len() - 16..]);
        }
    } else {
        let sealed_len = (clear.len() / 16 + 1) * 16;
        pkt.extend_from_slice(&(sealed_len as u32).to_be_bytes());
        pkt.extend_from_slice(clear);
        pkt.resize(6 + sealed_len, 0);
        let ct = cbc::Encryptor::<Aes128>::new(key.into(), (&**iv).into())
            .encrypt_padded_mut::<Pkcs7>(&mut pkt[6..], clear.len())
            .map_err(|_| io::Error::other("Legacy CBC encrypt failed"))?;
        iv.copy_from_slice(&ct[ct.len() - 16..]);
    }
    Ok(pkt)
}
