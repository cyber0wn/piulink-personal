use super::{check_deadline, invalid, Response, MAX_MESSAGE};
use crate::control::wildcard;
use rusty_enet::{Event, EventNoRef, Host, HostSettings, Packet, PeerID};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const SERVICE_INTERVAL: Duration = Duration::from_millis(3);

pub(super) struct Enet {
    host: Host<UdpSocket>,
    peer: PeerID,
}

impl Enet {
    pub(super) fn connect(address: SocketAddr, stopped: &AtomicBool) -> io::Result<Self> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        check_deadline(stopped, deadline)?;
        let mut host = Host::new(
            UdpSocket::bind(wildcard(address))?,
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
        let peer = host.connect(address, 1, 0).map_err(io::Error::other)?.id();
        let mut link = Self { host, peer };
        loop {
            check_deadline(stopped, deadline)?;
            match link.host.service()?.map(Event::no_ref) {
                Some(EventNoRef::Connect { peer: id, .. }) if id == peer => {
                    link.host.flush();
                    return Ok(link);
                }
                Some(EventNoRef::Disconnect { peer: id, .. }) if id == peer => {
                    return Err(disconnected())
                }
                _ => thread::sleep(SERVICE_INTERVAL),
            }
        }
    }

    pub(super) fn exchange(
        &mut self,
        stopped: &AtomicBool,
        seq: u32,
        header: Vec<u8>,
        body: &[u8],
        expect_description: bool,
    ) -> io::Result<Response> {
        check_deadline(stopped, Instant::now() + RESPONSE_TIMEOUT)?;
        self.send(Packet::reliable(header))?;
        if !body.is_empty() {
            self.send(Packet::reliable(body))?;
        }
        let header_packet = self.receive(stopped, MAX_MESSAGE)?;
        let (mut response, trailing) = Response::parse_header(&header_packet, seq)?;
        if !trailing.is_empty() {
            return Err(invalid(
                "ENet RTSP header contains an unexpected inline body",
            ));
        }
        let limit = MAX_MESSAGE - header_packet.len();
        let length = response.body_length()?;
        if length.is_some_and(|length| length > limit) {
            return Err(invalid("RTSP response exceeds the message limit"));
        }
        let needs_description = expect_description && response.status == 200;
        if needs_description && length == Some(0) {
            return Err(invalid("Legacy RTSP DESCRIBE did not provide an SDP body"));
        }
        if needs_description || length.is_some_and(|length| length > 0) {
            let body = self.receive(stopped, limit)?;
            if body.is_empty() || length.is_some_and(|length| length != body.len()) {
                return Err(invalid("RTSP body length does not match its header"));
            }
            response.body = body;
        }
        Ok(response)
    }

    fn send(&mut self, packet: Packet) -> io::Result<()> {
        self.host
            .peer_mut(self.peer)
            .send(0, &packet)
            .map_err(io::Error::other)?;
        self.host.flush();
        Ok(())
    }

    fn receive(&mut self, stopped: &AtomicBool, limit: usize) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            check_deadline(stopped, deadline)?;
            match self.host.service()?.map(Event::no_ref) {
                Some(EventNoRef::Receive {
                    peer,
                    channel_id: 0,
                    packet,
                }) if peer == self.peer => {
                    if packet.data().len() > limit {
                        return Err(invalid("RTSP response exceeds the message limit"));
                    }
                    return Ok(packet.data().to_vec());
                }
                Some(EventNoRef::Disconnect { peer, .. }) if peer == self.peer => {
                    return Err(disconnected())
                }
                _ => thread::sleep(SERVICE_INTERVAL),
            }
        }
    }
}

impl Drop for Enet {
    fn drop(&mut self) {
        self.host.peer_mut(self.peer).disconnect_now(0);
        self.host.flush();
    }
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "Legacy RTSP peer disconnected",
    )
}

#[cfg(test)]
mod tests {
    use super::super::{negotiate, SetupRequest, VideoProfile};
    use super::*;
    use crate::{play, receive::tests::legacy_packet, Codec, Input, Nv12Frame, PlaybackHooks};
    use std::sync::atomic::Ordering;

    #[test]
    fn legacy_negotiates_ipv4_gen5_and_ipv6_gen7_over_real_enet() {
        legacy_setup("127.0.0.1:0", "203.0.113.7", [5, 1, 403, 0], 12, 6500);
        legacy_setup("[::1]:0", "[2001:db8::7]", [7, 1, 403, 0], 14, 20000);
    }

    #[test]
    fn legacy_gen5_and_gen7_playback_decode_a_frame_after_rtsp_and_encrypted_input() {
        legacy_playback([5, 1, 403, 0]);
        legacy_playback([7, 1, 403, 0]);
    }

    fn legacy_playback(version: [i32; 4]) {
        let bind = || UdpSocket::bind("127.0.0.1:0").unwrap();
        let rtsp = bind();
        let audio = bind();
        let video = bind();
        let control = bind();
        let peer = rtsp.local_addr().unwrap();
        let audio_port = audio.local_addr().unwrap().port();
        let video_port = video.local_addr().unwrap().port();
        let control_port = control.local_addr().unwrap().port();

        let worker = thread::spawn(move || {
            let mut rtsp = fixture_host(rtsp);
            let enet = connect_peer(&mut rtsp);
            for (index, method) in [
                "OPTIONS", "DESCRIBE", "SETUP", "SETUP", "SETUP", "ANNOUNCE", "PLAY", "PLAY",
            ]
            .into_iter()
            .enumerate()
            {
                let header = receive_request(&mut rtsp, enet);
                assert!(header.starts_with(method.as_bytes()));
                if method == "ANNOUNCE" {
                    assert!(receive_request(&mut rtsp, enet).starts_with(b"v=0\r\n"));
                }
                let fields = match index {
                    2 => {
                        format!("Session: playback-test\r\nTransport: server_port={audio_port}\r\n")
                    }
                    3 => format!("Transport: server_port={video_port}\r\n"),
                    4 => format!("Transport: server_port={control_port}\r\n"),
                    _ => String::new(),
                };
                reply(
                    &mut rtsp,
                    enet,
                    format!("RTSP/1.0 200 OK\r\nCSeq: {}\r\n{fields}\r\n", index + 1),
                );
                if method == "DESCRIBE" {
                    reply(&mut rtsp, enet, "v=0\r\n");
                }
            }
            assert!(
                matches!(event(&mut rtsp), EventNoRef::Disconnect { peer: id, .. } if id == enet)
            );

            let mut control = fixture_host(control);
            let enet = connect_peer(&mut control);
            assert_eq!(receive_request(&mut control, enet), [0x05, 0x03, 0, 0]);
            assert_eq!(receive_request(&mut control, enet), [0x07, 0x03, 0]);
            let legacy_gcm = version[0] == 7;
            let expected = if legacy_gcm {
                let haptics = receive_request(&mut control, enet);
                assert_eq!(&haptics[..6], &[0x06, 0x02, 0, 0, 0, 26]);
                "06020000001eab60021479af2bc56f0ff97e88cc17da68bc4dfd61f9fb57ccf7921b3130"
            } else {
                "070200000010c64c1feca83d692ef74d50a10e4356b4"
            };
            let record: String = receive_request(&mut control, enet)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(record, expected);

            let mut probe = [0; 16];
            video
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let (count, viewer) = video.recv_from(&mut probe).unwrap();
            assert_eq!(&probe[..count], b"PING");
            let picture = include_bytes!("../../test-data/white-640x360.h264");
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut number = 1;
            loop {
                let packet = legacy_packet(number, 8, if legacy_gcm { 2 } else { 0 }, picture);
                video.send_to(&packet, viewer).unwrap();
                number += 1;
                if matches!(control.service().unwrap().map(Event::no_ref), Some(EventNoRef::Disconnect { peer: id, .. }) if id == enet)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Legacy client did not finish the playback fixture"
                );
                thread::sleep(Duration::from_millis(20));
            }
            drop(audio);
        });

        struct Viewer<'a> {
            stopped: &'a AtomicBool,
            input: Option<Input>,
            frames: u32,
        }

        impl PlaybackHooks for Viewer<'_> {
            fn input(&mut self) -> Option<Input> {
                self.input.take()
            }
            fn frame(&mut self, frame: Nv12Frame) -> io::Result<()> {
                assert_eq!((frame.width, frame.height), (640, 360));
                assert!(frame.bytes[..640 * 360].iter().all(|&luma| luma >= 230));
                self.frames += 1;
                self.stopped.store(true, Ordering::Release);
                Ok(())
            }
        }

        let url = format!("rtspru://203.0.113.7:{}", peer.port());
        let request = SetupRequest {
            peer,
            session_url: &url,
            key: &[0x61; 16],
            key_id: 0x82010203,
            version,
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 6500,
            channels: 2,
            codec: Codec::H264,
            hdr: false,
            yuv444: false,
            server_codec_modes: None,
            local: true,
            full_color_range: false,
        };
        let stopped = AtomicBool::new(false);
        let mut viewer = Viewer {
            stopped: &stopped,
            frames: 0,
            input: Some(Input::Key {
                code: 0x41,
                released: false,
                modifiers: 2,
                flags: 0,
            }),
        };
        play(&request, &stopped, &mut viewer).unwrap();
        assert!(viewer.frames > 0);
        worker.join().unwrap();
    }

    fn legacy_setup(
        bind: &str,
        misleading_host: &str,
        version: [i32; 4],
        client: u32,
        bitrate: u32,
    ) {
        let socket = UdpSocket::bind(bind).unwrap();
        let exact_peer = socket.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let mut host = fixture_host(socket);
            let peer = connect_peer(&mut host);
            let path = if bitrate < 15_000 {
                format!("rtspru://0.0.0.0:{}", exact_peer.port())
            } else {
                format!("rtspru://{exact_peer}")
            };
            let methods = [
                ("OPTIONS", path.as_str()),
                ("DESCRIBE", path.as_str()),
                ("SETUP", "streamid=audio/0/0"),
                ("SETUP", "streamid=video/0/0"),
                ("SETUP", "streamid=control/1/0"),
                ("ANNOUNCE", "streamid=video"),
                ("PLAY", "streamid=video"),
                ("PLAY", "streamid=audio"),
            ];
            for (index, (method, target)) in methods.into_iter().enumerate() {
                let seq = index + 1;
                let packet = receive_request(&mut host, peer);
                let head = std::str::from_utf8(&packet).unwrap();
                assert!(head.starts_with(&format!("{method} {target} RTSP/1.0\r\n")));
                let (fields, inline) = head.split_once("\r\n\r\n").unwrap();
                assert!(inline.is_empty());
                assert!(fields.contains(&format!("CSeq: {seq}")));
                assert!(fields.contains(&format!("X-GS-ClientVersion: {client}")));
                assert!(!fields.contains("Host:"));
                assert_eq!(fields.contains("Session: old-session"), index >= 3);
                if method == "SETUP" {
                    let transport = fields
                        .lines()
                        .find(|field| field.starts_with("Transport:"))
                        .unwrap();
                    assert_eq!(
                        transport,
                        if version[0] < 6 {
                            "Transport:  "
                        } else {
                            "Transport: unicast;X-GS-ClientPort=50000-50001"
                        }
                    );
                }
                if method == "ANNOUNCE" {
                    let length = fields
                        .lines()
                        .find_map(|f| f.strip_prefix("Content-Length: "))
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    let body_packet = receive_request(&mut host, peer);
                    let sdp = std::str::from_utf8(&body_packet).unwrap();
                    assert_eq!(sdp.len(), length);
                    assert!(sdp.len() > 576);
                    assert!(sdp.contains("a=x-nv-general.useReliableUdp:1 "));
                    assert!(sdp.contains("a=x-nv-vqos[0].bitStreamFormat:0 "));
                } else {
                    assert!(!fields.contains("Content-Length:"));
                }
                let fields = match index {
                    2 => "Session: old-session;timeout=90\r\nTransport: unicast;server_port=50065-50066;source=203.0.113.14\r\n",
                    3 => "Transport: unicast\r\n",
                    _ => "",
                };
                reply(
                    &mut host,
                    peer,
                    format!("RTSP/1.0 200 OK\r\nCSeq: {seq}\r\n{fields}\r\n"),
                );
                if method == "DESCRIBE" {
                    // Older RTSP servers use the packet boundary for the SDP body.
                    let sdp = format!("v=0\r\na=x-fixture-padding:{}\r\n", "x".repeat(4096));
                    reply(&mut host, peer, sdp);
                }
            }
            assert!(
                matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer)
            );
        });

        let launch = format!("rtspru://{misleading_host}:{}", exact_peer.port());
        let request = SetupRequest {
            peer: exact_peer,
            session_url: &launch,
            key: &[0; 16],
            key_id: 0,
            version,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: bitrate,
            channels: 2,
            codec: Codec::H264,
            hdr: false,
            yuv444: false,
            server_codec_modes: None,
            local: true,
            full_color_range: false,
        };
        let setup = negotiate(&request, &AtomicBool::new(false)).unwrap();
        assert_eq!(setup.audio.peer, SocketAddr::new(exact_peer.ip(), 50065));
        assert_eq!(setup.video.peer, SocketAddr::new(exact_peer.ip(), 47998));
        assert_eq!(setup.control, SocketAddr::new(exact_peer.ip(), 47999));
        assert_eq!(setup.control_data, 0);
        assert_eq!(setup.encryption, 0);
        assert_eq!(setup.video_profile, VideoProfile::H264);
        assert!(setup.audio_payload.len() > 4096);
        worker.join().unwrap();
    }

    #[test]
    fn legacy_receive_can_cancel_or_disconnect_between_response_packets() {
        for cancel in [false, true] {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            let address = socket.local_addr().unwrap();
            let stopped = AtomicBool::new(false);
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let mut host = fixture_host(socket);
                    let peer = connect_peer(&mut host);
                    assert!(receive_request(&mut host, peer).starts_with(b"DESCRIBE "));
                    reply(&mut host, peer, "RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 1024\r\n\r\n");
                    if cancel {
                        stopped.store(true, Ordering::Release);
                    } else {
                        host.peer_mut(peer).disconnect_later(0);
                    }
                    assert!(matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer));
                });
                let mut enet = Enet::connect(address, &stopped).unwrap();
                let sent = b"DESCRIBE rtspru://0.0.0.0:48010 RTSP/1.0\r\nCSeq: 1\r\n\r\n".to_vec();
                let error = enet.exchange(&stopped, 1, sent, &[], true).err().unwrap();
                assert_eq!(
                    error.kind(),
                    if cancel {
                        io::ErrorKind::Interrupted
                    } else {
                        io::ErrorKind::ConnectionAborted
                    }
                );
                drop(enet);
                server.join().unwrap();
            });
        }
    }

    #[test]
    fn encrypted_legacy_and_udp_scheme_on_modern_tcp_are_rejected() {
        let paired = "127.0.0.1:47989".parse().unwrap();
        let error =
            super::super::session_peer(paired, "rtspenc://203.0.113.7:48010", true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(super::super::session_peer(paired, "rtspru://203.0.113.7:48010", false).is_err());
        assert_eq!(
            super::super::session_peer(paired, "rtspru://[2001:db8::7]/", true).unwrap(),
            ("127.0.0.1:48010".parse().unwrap(), false)
        );
        assert!(
            super::super::session_peer(paired, "rtspru://203.0.113.7:nonnumeric", true).is_err()
        );
    }

    #[test]
    fn legacy_rejects_an_oversized_response_before_waiting_for_its_body() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let mut host = fixture_host(socket);
            let peer = connect_peer(&mut host);
            receive_request(&mut host, peer);
            reply(
                &mut host,
                peer,
                format!("RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: {MAX_MESSAGE}\r\n\r\n"),
            );
            assert!(
                matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer)
            );
        });
        let stopped = AtomicBool::new(false);
        let mut enet = Enet::connect(address, &stopped).unwrap();
        let sent = b"DESCRIBE rtspru://0.0.0.0:48010 RTSP/1.0\r\nCSeq: 1\r\n\r\n".to_vec();
        let error = enet.exchange(&stopped, 1, sent, &[], true).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        drop(enet);
        worker.join().unwrap();
    }

    fn fixture_host(socket: UdpSocket) -> Host<UdpSocket> {
        let mut host = Host::new(
            socket,
            HostSettings {
                peer_limit: 1,
                channel_limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
        host.set_mtu(576).unwrap();
        host
    }

    fn event(host: &mut Host<UdpSocket>) -> EventNoRef {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(event) = host.service().unwrap() {
                return event.no_ref();
            }
            assert!(
                Instant::now() < deadline,
                "Legacy test peer timed out waiting for an event"
            );
            thread::sleep(SERVICE_INTERVAL);
        }
    }

    fn connect_peer(host: &mut Host<UdpSocket>) -> PeerID {
        let EventNoRef::Connect { peer, data: 0 } = event(host) else {
            panic!("Expected legacy RTSP to connect with no extension data")
        };
        peer
    }

    fn receive_request(host: &mut Host<UdpSocket>, expected: PeerID) -> Vec<u8> {
        let EventNoRef::Receive {
            peer,
            channel_id: 0,
            packet,
        } = event(host)
        else {
            panic!("Expected a legacy RTSP packet on channel zero")
        };
        assert_eq!(peer, expected);
        packet.data().to_vec()
    }

    fn reply(host: &mut Host<UdpSocket>, peer: PeerID, body: impl Into<Vec<u8>>) {
        host.peer_mut(peer)
            .send(0, &Packet::reliable(body.into()))
            .unwrap();
        host.flush();
    }
}
