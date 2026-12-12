use super::*;
use crate::{
    control::media_crypto,
    input::{decode_packet, InputReport},
};
use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes128Gcm, Nonce, Tag,
};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use rusty_enet::{Event, Host, HostSettings, Packet};
use std::{
    fmt::Write as _,
    fs,
    net::{Shutdown, UdpSocket},
    os::unix::fs::PermissionsExt,
};

const KEY: [u8; 16] = [0x35; 16];
const KEY_ID: u32 = 0xa41c7780;
const COOKIE: &[u8; 16] = b"MAC_FIXTURE_2026";
const SESSION_ID: &str = "02345678901234567890123456789012";
const ACCESS_UNIT: &[u8] = b"\0\0\0\x01\x67\x42\0\0\0\x01\x68\xce\0\0\0\x01\x65BASE";
const RECOVERY_UNIT: &[u8] = b"\0\0\0\x01\x67\x42\0\0\0\x01\x68\xce\0\0\0\x01\x65NEXT";
const RESIZED_UNIT: &[u8] = b"\0\0\0\x01\x67\x4d\0\0\0\x01\x68\xcf\0\0\0\x01\x65MODE";
const OPUS_PACKET: [u8; 80] = [0xa5; 80];
const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn headless_encrypted_session_switches_mode_without_restarting_media_or_control() -> Result<()> {
    encrypted_session_switches_mode("127.0.0.1:0".parse()?)
}

#[test]
fn ipv6_encrypted_session_carries_rtsp_media_and_control_on_loopback() -> Result<()> {
    encrypted_session_switches_mode("[::1]:0".parse()?)
}

fn encrypted_session_switches_mode(bind: SocketAddr) -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let capture = fixture.path().join("PiuLinkCapture");
    write_helper(
        &capture,
        &format!(
            "case \"$*\" in\n\
             '--display-id 123 --request-access --framed --width 1280 --height 720 --fps 30 --bitrate-kbps 5708')\n\
             emit_recovery() {{ {} ; }}\ntrap emit_recovery USR1\n{};;\n\
             '--display-id 123 --framed --width 1600 --height 900 --fps 58 --bitrate-kbps 5708') exit 1;;\n\
             '--display-id 123 --framed --width 1920 --height 1080 --fps 60 --bitrate-kbps 5708') {};;\n\
             '--display-id 456 --framed --width 1920 --height 1080 --fps 60 --bitrate-kbps 5708') {};;\n\
             *) exit 2;;\nesac\nwhile [ ! -f \"$0.fail\" ]; do /bin/sleep 0.05; done\nexit 1\n",
            emit_frame(RECOVERY_UNIT),
            emit_frame(ACCESS_UNIT),
            emit_frame(RESIZED_UNIT),
            emit_frame(RESIZED_UNIT)
        ),
    )?;
    write_helper(
        &capture.with_file_name("PiuLinkAudioCapture"),
        &format!(
            "[ \"$*\" = '--packet-ms 5' ] || exit 1\n{}\n\
             while [ ! -f \"$0.more\" ]; do /bin/sleep 0.05; done\n{}\nexec /bin/sleep 10\n",
            emit_frame(&OPUS_PACKET),
            emit_frame(&OPUS_PACKET)
        ),
    )?;

    let remote = HostAddress::from(bind);
    let rtsp = network::listen(bind, 16)?;
    rtsp.set_nonblocking(true)?;
    let address = rtsp.local_addr()?;
    let media = MediaUdp::default();
    let video = media.subscribe(bind, bind.into(), *COOKIE, true)?;
    let audio = media.subscribe(bind, bind.into(), *COOKIE, false)?;
    let stop = Arc::new(AtomicBool::new(false));
    let original = Mode::parse("1280x720x30")?.session_display(123);
    let capture_state = CaptureState::new(original);
    let (input, input_events) = mpsc::channel();
    let (completion, finished) = mpsc::channel();
    let (power, power_events) = mpsc::channel();
    let display_awake = AtomicBool::new(true);
    let token = 0x73126184;
    let control = Control::start_with_input(
        bind,
        remote,
        token,
        KEY,
        stop.clone(),
        Default::default(),
        || {
            Ok(move |_, packet: &[u8]| {
                let Some(event) = decode_packet(packet) else {
                    return Ok(false);
                };
                input.send(event).map_err(io::Error::other)?;
                Ok(true)
            })
        },
    )?;
    let (switches, switch_requests) = mpsc::sync_channel(1);
    let session = Session {
        rtsp,
        audio: Some(audio),
        video,
        control,
        application: None,
        resumable: Arc::new(AtomicBool::new(true)),
        codecs: CodecSupport::AVC_ONLY,
        hdr: None,
        audio_channels: 2,
        capture_state: capture_state.clone(),
        switch_requests,
        key: Zeroizing::new(KEY),
        key_id: KEY_ID,
        remote,
        token,
        ping: std::str::from_utf8(COOKIE)?.into(),
        id: SESSION_ID.into(),
        stop: stop.clone(),
        capture,
        headless: false,
    };

    thread::scope(|scope| {
        let eligible = &display_awake;
        struct MockPower(mpsc::Sender<bool>);
        impl Drop for MockPower {
            fn drop(&mut self) {
                let _ = self.0.send(false);
            }
        }
        scope.spawn(move || {
            let _ = completion.send(session.run_with_display_probe(
                |display| matches!(display, 123 | 456),
                |display| display == 123 && eligible.load(Ordering::Acquire),
                || {
                    power.send(true).unwrap();
                    Some(MockPower(power.clone()))
                },
            ));
        });
        // Signal stop before the scope joins when any client assertion fails.
        struct StopOnExit(Arc<AtomicBool>);
        impl Drop for StopOnExit {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _cleanup = StopOnExit(stop.clone());

        let mut unauthorized = TcpStream::connect(address)?;
        unauthorized.set_read_timeout(Some(TIMEOUT))?;
        unauthorized.write_all(&rtsp_request(&[0x99; 16], 1, "OPTIONS", "/", ""))?;
        unauthorized.shutdown(Shutdown::Write)?;
        assert_eq!(
            unauthorized.read(&mut [0])?,
            0,
            "wrong RTSP key was answered"
        );

        let mut client = RtspClient { address, seq: 0 };
        client.request("OPTIONS", "/", "", 200)?;
        client.request("PLAY", "/", "", 455)?;
        let description = client.request("DESCRIBE", "/", "", 200)?;
        assert!(description.contains("a=x-ss-general.encryptionRequested:7"));
        let audio = client.request("SETUP", "streamid=audio/0", "", 200)?;
        let video = client.request("SETUP", "streamid=video/0", "", 200)?;
        let control = client.request("SETUP", "streamid=control/13", "", 200)?;
        let connect_data = field(&control, "X-SS-Connect-Data")?.parse::<u32>()?;
        assert_eq!(connect_data, token);
        assert!(!capture_state.lock().unwrap().streaming);
        client.request("ANNOUNCE", "/", OFFER, 200)?;
        client.request("PLAY", "/", "", 200)?;

        let wrong_cookie = UdpSocket::bind(bind)?;
        wrong_cookie.connect(media_address(bind, &video)?)?;
        wrong_cookie.set_read_timeout(Some(Duration::from_millis(75)))?;
        wrong_cookie.send(&[0; 20])?;
        let error = wrong_cookie.recv(&mut [0; 2048]).unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));

        let audio_udp = media_receiver(bind, &audio)?;
        let video_udp = media_receiver(bind, &video)?;
        let first_video = video_packet(&video_udp, 1, ACCESS_UNIT)?;
        compare_audio(&audio_udp, 0)?;
        assert!(
            capture_state.lock().unwrap().streaming,
            "the first video packet did not activate the session"
        );
        assert!(
            power_events.try_recv().is_err(),
            "no power assertion before authenticated control"
        );

        let mut enet = Host::new(
            UdpSocket::bind(bind)?,
            HostSettings {
                peer_limit: 1,
                ..HostSettings::default()
            },
        )?;
        let peer = enet
            .connect(media_address(bind, &control)?, 1, connect_data)
            .map_err(|error| anyhow!("control connect: {error}"))?
            .id();
        let next_power_event = |enet: &mut Host<UdpSocket>| -> Result<bool> {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                match power_events.try_recv() {
                    Ok(state) => return Ok(state),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        bail!("session stopped before power event")
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                ensure!(Instant::now() < deadline, "capture power event timed out");
                enet.service()?;
                thread::sleep(Duration::from_millis(5));
            }
        };
        let key_down = [0, 0, 0, 10, 3, 0, 0, 0, 0, b'A', 0x80, 1, 0, 0];
        let accepted = control_record(&KEY, 0, 0x0206, &key_down);
        let rejected = control_record(&[0xff; 16], 1, 0x0206, &key_down);
        let idr = control_record(&KEY, 2, 0x0302, b"");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            ensure!(Instant::now() < deadline, "ENet handshake timed out");
            if let Some(Event::Connect { peer, .. }) = enet.service()? {
                for record in [&rejected, &accepted, &accepted, &idr] {
                    peer.send(0, &Packet::reliable(record.as_slice()))
                        .map_err(|error| anyhow!("control send: {error}"))?;
                }
                enet.flush();
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let recovery_video = video_packet(&video_udp, 2, RECOVERY_UNIT)?;
        assert!(
            recovery_video > first_video,
            "IDR recovery reused a video nonce"
        );
        assert_eq!(
            input_events.try_iter().collect::<Vec<_>>(),
            [InputReport::Key {
                code: 0,
                modifiers: 1,
                pressed: true
            }]
        );
        assert!(
            next_power_event(&mut enet).context("initial assertion")?,
            "power assertion acquired for authenticated playback"
        );

        let stage_mode = |target| -> Result<_> {
            let (reply, result) = mpsc::sync_channel(1);
            switches.send(SwitchRequest {
                target,
                desktop: None,
                deadline: Instant::now() + DISPLAY_SWITCH_TIMEOUT,
                reply,
                reservation: SwitchReservation(Arc::new(AtomicBool::new(true))),
            })?;
            result
                .recv_timeout(TIMEOUT)
                .context("capture mode acknowledgement")
        };
        let refused = Mode::parse("1600x900x58")?.session_display(123);
        assert_eq!(
            stage_mode(refused)?,
            Err(DisplaySwitchError::OutputUnavailable)
        );
        assert_eq!(capture_state.lock().unwrap().output, original);
        let rollback_video = video_packet(&video_udp, 3, RECOVERY_UNIT)?;
        assert!(rollback_video > recovery_video);

        let target = Mode::parse("1920x1080x60")?.session_display(123);
        assert_eq!(stage_mode(target)?, Ok(target));
        assert_eq!(capture_state.lock().unwrap().output, target);
        let resized_video = video_packet(&video_udp, 4, RESIZED_UNIT)?;
        assert!(resized_video > rollback_video);
        assert!(
            power_events.try_recv().is_err(),
            "power assertion stays held during successful and failed capture changes"
        );
        fs::write(fixture.path().join("PiuLinkAudioCapture.more"), [])?;
        compare_audio(&audio_udp, 1)?;

        let key_up = [0, 0, 0, 10, 4, 0, 0, 0, 0, b'A', 0x80, 1, 0, 0];
        enet.peer_mut(peer)
            .send(
                0,
                &Packet::reliable(control_record(&KEY, 3, 0x0206, &key_up)),
            )
            .map_err(|error| anyhow!("control send after resize: {error}"))?;
        enet.flush();
        assert_eq!(
            input_events.recv_timeout(TIMEOUT)?,
            InputReport::Key {
                code: 0,
                modifiers: 1,
                pressed: false
            }
        );

        display_awake.store(false, Ordering::Release);
        assert!(
            !next_power_event(&mut enet).context("temporarily ineligible display")?,
            "a display becoming ineligible releases the assertion"
        );
        display_awake.store(true, Ordering::Release);
        assert!(
            next_power_event(&mut enet).context("physical display again eligible")?,
            "eligible authenticated playback can resume holding the assertion"
        );

        let virtual_target = Mode::parse("1920x1080x60")?.session_display(456);
        assert_eq!(stage_mode(virtual_target)?, Ok(virtual_target));
        assert!(
            !next_power_event(&mut enet).context("virtual display switch")?,
            "switching to a virtual output releases the physical display power assertion"
        );
        let unavailable_target = Mode::parse("1920x1080x60")?.session_display(789);
        assert_eq!(
            stage_mode(unavailable_target)?,
            Err(DisplaySwitchError::OutputsChanged)
        );
        assert!(
            power_events.try_recv().is_err(),
            "an unavailable output never takes a power assertion"
        );
        assert_eq!(stage_mode(target)?, Ok(target));
        assert!(
            next_power_event(&mut enet).context("physical display switch")?,
            "switching back to the physical display resumes the assertion"
        );

        if bind.is_ipv6() {
            fs::write(fixture.path().join("PiuLinkCapture.fail"), [])?;
            assert!(
                finished.recv_timeout(TIMEOUT)?.is_err(),
                "capture failure ends the session"
            );
        } else {
            enet.peer_mut(peer).disconnect_now(0);
            finished
                .recv_timeout(TIMEOUT)
                .context("authenticated disconnect did not stop the session")??;
        }
        assert!(stop.load(Ordering::Acquire));
        assert!(!capture_state.lock().unwrap().streaming);
        assert!(
            !power_events.recv_timeout(TIMEOUT)?,
            "session teardown releases the assertion"
        );
        Ok(())
    })
}

const OFFER: &str = concat!(
    "a=x-nv-audio.surround.numChannels:2\n",
    "a=x-nv-audio.surround.channelMask:3\n",
    "a=x-nv-audio.surround.AudioQuality:0\n",
    "a=x-nv-general.useReliableUdp:13\n",
    "a=x-nv-video[0].packetSize:1024\n",
    "a=x-ss-general.encryptionEnabled:7\n",
    "a=x-nv-video[0].clientViewportWd:1280\n",
    "a=x-nv-video[0].clientViewportHt:720\n",
    "a=x-nv-video[0].maxFPS:30\n",
    "a=x-nv-vqos[0].bw.maximumBitrateKbps:4500\n",
    "a=x-ml-video.configuredBitrateKbps:8000\n",
    "a=x-nv-video[0].videoEncoderSlicesPerFrame:1\n",
    "a=x-nv-video[0].maxNumReferenceFrames:1\n",
);

fn write_helper(path: &Path, script: &str) -> io::Result<()> {
    fs::write(path, format!("#!/bin/sh\n{script}"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn emit_frame(payload: &[u8]) -> String {
    let mut command = String::from("printf '");
    for byte in (payload.len() as u32).to_be_bytes().iter().chain(payload) {
        write!(command, "\\{byte:03o}").unwrap();
    }
    command.push('\'');
    command
}

fn field<'a>(response: &'a str, name: &str) -> Result<&'a str> {
    response
        .split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim())
        .with_context(|| format!("missing {name} in RTSP reply"))
}

struct RtspClient {
    address: SocketAddr,
    seq: u32,
}

impl RtspClient {
    fn request(&mut self, method: &str, target: &str, body: &str, expected: u16) -> Result<String> {
        self.seq += 1;
        let mut socket = TcpStream::connect(self.address)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.write_all(&rtsp_request(&KEY, self.seq, method, target, body))?;
        let mut response = Vec::new();
        socket
            .read_to_end(&mut response)
            .with_context(|| format!("RTSP {method}"))?;
        ensure!(
            rtsp_record::open(&KEY, true, &mut response),
            "invalid encrypted RTSP {method} reply"
        );
        assert_eq!(&response[4..8], &self.seq.to_be_bytes());
        let plaintext = String::from_utf8(response.split_off(rtsp_record::HEADER))?;
        assert!(
            plaintext.starts_with(&format!("RTSP/1.0 {expected} ")),
            "{method}: {plaintext}"
        );
        assert_eq!(field(&plaintext, "CSeq")?.parse::<u32>()?, self.seq);
        Ok(plaintext)
    }
}

fn rtsp_request(key: &[u8; 16], seq: u32, method: &str, target: &str, body: &str) -> Vec<u8> {
    let mut record = vec![0; rtsp_record::HEADER];
    write!(
        record,
        "{method} {target} RTSP/1.0\r\nCSeq: {seq}\r\nSession: {SESSION_ID}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    )
    .unwrap();
    assert!(rtsp_record::seal(key, false, seq, &mut record));
    record
}

fn media_address(mut bind: SocketAddr, setup: &str) -> Result<SocketAddr> {
    let server_port = field(setup, "Transport")?
        .strip_prefix("server_port=")
        .context("missing server port")?;
    bind.set_port(server_port.parse()?);
    Ok(bind)
}

fn media_receiver(bind: SocketAddr, setup: &str) -> Result<UdpSocket> {
    let socket = UdpSocket::bind(bind)?;
    socket.connect(media_address(bind, setup)?)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    let mut ping = [0; 20];
    let cookie = field(setup, "X-SS-Ping-Payload")?.as_bytes();
    assert_eq!(cookie, COOKIE);
    ping[..16].copy_from_slice(cookie);
    socket.send(&ping)?;
    Ok(socket)
}

fn video_packet(socket: &UdpSocket, frame_id: u32, expected: &[u8]) -> Result<u64> {
    let cipher = Aes128Gcm::new_from_slice(&KEY).unwrap();
    let mut buffer = [0; 2048];
    // A one-packet frame also emits a repair shard. Skip the incumbent repair
    // while checking the next frame, opening both kinds with AES-GCM.
    for _ in 0..3 {
        let length = socket
            .recv(&mut buffer)
            .context("encrypted video datagram")?;
        ensure!(length >= 72, "video datagram too short");
        let (header, body) = buffer[..length].split_at_mut(32);
        assert_eq!(header[11], b'V');
        cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&header[..12]),
                b"",
                body,
                Tag::from_slice(&header[16..]),
            )
            .map_err(|_| anyhow!("video packet did not authenticate"))?;
        if u32::from_le_bytes(header[12..16].try_into()?) == frame_id
            && body[40..].starts_with(expected)
        {
            let nonce = u64::from_le_bytes(header[..8].try_into()?);
            assert_eq!(u16::from_be_bytes(body[2..4].try_into()?), nonce as u16);
            return Ok(nonce);
        }
    }
    bail!("video frame {frame_id} did not carry the expected capture payload")
}

fn compare_audio(socket: &UdpSocket, seq: u16) -> Result<()> {
    let mut packet = [0; 2048];
    let length = socket
        .recv(&mut packet)
        .context("encrypted audio datagram")?;
    ensure!(length > 12, "audio datagram too short");
    assert_eq!(&packet[..2], &[128, 97]);
    assert_eq!(&packet[2..4], &seq.to_be_bytes());
    assert_eq!(&packet[4..8], &(u32::from(seq) * 5).to_be_bytes());
    let mut iv = [0; 16];
    iv[..4].copy_from_slice(&KEY_ID.wrapping_add(u32::from(seq)).to_be_bytes());
    let clear = cbc::Decryptor::<aes_gcm::aes::Aes128>::new(&KEY.into(), &iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut packet[12..length])
        .map_err(|_| anyhow!("audio packet did not decrypt"))?;
    assert_eq!(clear, OPUS_PACKET);
    Ok(())
}

fn control_record(key: &[u8; 16], seq: u32, kind: u16, body: &[u8]) -> Vec<u8> {
    let mut record = vec![0; 24];
    record.extend_from_slice(&kind.to_le_bytes());
    record.extend_from_slice(&(body.len() as u16).to_le_bytes());
    record.extend_from_slice(body);
    assert!(media_crypto::control(key, false, true, seq, &mut record));
    record
}
