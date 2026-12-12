use super::*;
use crate::Input;

const KEY: [u8; 16] = [0x61; 16];
const KEY_ID: u32 = 0x82010203;
const CONNECT_DATA: u32 = 0x50050021;
const RUMBLE: [u8; 10] = [0, 0, 0, 0, 1, 0, 0x80, 0, 0x81, 0];

// Independent OpenSSL vectors generated with node:crypto. The middle mouse
// position message advances the Gen 7 IV, while shorter messages leave it as-is.
const CBC_RECORDS: &[&str] = &[
    "00000010c64c1feca83d692ef74d50a10e4356b4",
    "000000206001ef5994c305787af4eaa034613c6f1ae2a1423f81757e30f0b6fea1fa51df",
    "000000105c9840d43867638d1d97195ce28ba9b4",
];
const GCM_RECORDS: &[&str] = &[
    "0000001a9f70be9551db126a801dd16bc2e71b3c68bc4df16ff9fb57cdb6",
    "0000001eab60021479af2bc56f0ff97e88cc17da68bc4dfd61f9fb57ccf7921b3130",
    "000000228553e6cae004f52c5090de89867b7e2b68bc4df967f9fb57cca2121c3130d1d78059",
    "0000001e1e01d7d9f9755465961a80461c676238934cd7fb592a942f5182bf3ae729",
];

#[test]
fn explicitly_negotiated_legacy_cannot_be_selected_by_downgrading_modern_control() {
    for version in [[5, 1, 400, 0], [6, 0, 404, 1], [7, 1, 430, 3]] {
        assert!(matches!(
            NegotiatedControl::select(version, 0).unwrap().0,
            Mode::V1(_)
        ));
        assert!(NegotiatedControl::select(version, 1).is_err());
    }
    for version in [
        [4, 0, 0, 0],
        [7, -1, 403, 1],
        [7, 1, 403, -1],
        [7, 1, 431, 0],
        [7, 1, 450, -1],
    ] {
        assert!(NegotiatedControl::select(version, 0).is_err());
    }
    assert!(matches!(
        NegotiatedControl::select([7, 1, 431, 0], 1).unwrap().0,
        Mode::V2 { sunshine: false }
    ));
    assert!(matches!(
        NegotiatedControl::select([7, 1, 450, -1], 7).unwrap().0,
        Mode::V2 { sunshine: true }
    ));
}

#[test]
fn legacy_loopback_sends_input_with_the_pinned_cipher_and_control_records() {
    for version in [
        [5, 1, 403, 0],
        [6, 0, 403, 1],
        [7, 1, 403, 0],
        [7, 1, 420, 0],
    ] {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let major = version[0];
        let worker = thread::spawn(move || {
            let (mut host, peer) = fixture(socket, 1);
            assert_eq!(read(&mut host, peer), (0, vec![0x05, 0x03, 0, 0]));
            assert_eq!(read(&mut host, peer), (0, vec![0x07, 0x03, 0]));
            let expected_kind = if major == 5 {
                [0x07, 0x02]
            } else {
                [0x06, 0x02]
            };
            let vectors = if major >= 7 { GCM_RECORDS } else { CBC_RECORDS };
            for expected in vectors {
                let (channel, bytes) = read(&mut host, peer);
                assert_eq!(channel, 0);
                assert_eq!(&bytes[..2], &expected_kind);
                assert_eq!(hex(&bytes[2..]), *expected);
            }
            let (channel, recovery) = read(&mut host, peer);
            assert_eq!(channel, 0);
            assert_eq!(
                hex(&recovery),
                "0103100000000000000030000000000000000000000000000000"
            );
            let (channel, report) = read(&mut host, peer);
            assert_eq!(channel, 0);
            if version >= [7, 1, 415, 0] {
                assert_eq!(report, [0, 2, 4, 0, 0, 0, 0, 0, 0, 0]);
            } else {
                assert_eq!(
                    hex(&report),
                    "01020000000032000000e80300002800000000000000000000000000000014000000"
                );
            }
            if major < 6 {
                host.peer_mut(peer).disconnect_now(0);
                host.flush();
            } else {
                send(&mut host, peer, [0xa1, 0x55, 0, 1, 2]);
                send(&mut host, peer, legacy::record(0x010b, &RUMBLE));
                send(&mut host, peer, [0x00, 0x01, 0x00, 0x01]);
                assert!(
                    matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer)
                );
            }
        });
        let negotiated = NegotiatedControl::select(version, 0).unwrap();
        let mut control = Control::connect(
            address,
            CONNECT_DATA,
            &KEY,
            KEY_ID,
            negotiated,
            &AtomicBool::default(),
        )
        .unwrap();
        control.enable_haptics().unwrap();
        control.enable_haptics().unwrap();
        Input::Extension {
            operation: 1,
            value: 2,
        }
        .send(&mut control, false, major)
        .unwrap();
        Input::Key {
            code: 0x41,
            released: false,
            modifiers: 2,
            flags: 7,
        }
        .send(&mut control, false, major)
        .unwrap();
        Input::Position {
            x: 20,
            y: 5,
            width: 1280,
            height: 720,
        }
        .send(&mut control, false, major)
        .unwrap();
        Input::Key {
            code: 0x41,
            released: true,
            modifiers: 0,
            flags: 7,
        }
        .send(&mut control, false, major)
        .unwrap();
        control.observe_video(Some(48), Some(40));
        control.request_keyframe().unwrap();
        let mut feedback = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match control.service(|kind, body| feedback.push((kind, body.to_vec()))) {
                Ok(true) => {}
                Ok(false) if major >= 6 => break,
                Err(error) if major < 6 && error.kind() == io::ErrorKind::ConnectionAborted => {
                    break
                }
                outcome => panic!("Unexpected legacy close outcome: {outcome:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "Legacy fixture did not close the control connection"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            feedback,
            if major >= 6 {
                vec![(0x010b, RUMBLE.to_vec())]
            } else {
                vec![]
            }
        );
        drop(control);
        worker.join().unwrap();
    }
}

#[test]
fn modern_loopback_authenticates_control_rejects_plaintext_and_ignores_replay() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut host, peer) = fixture(socket, CHANNEL_LIMIT);
        assert_eq!(
            read_encrypted(&mut host, peer),
            (0, REQUEST_IDR, vec![0, 0])
        );
        assert_eq!(read_encrypted(&mut host, peer), (0, START_B, vec![0]));
        assert_eq!(
            read_encrypted(&mut host, peer),
            (
                2,
                INPUT_DATA,
                [0, 0, 0, 10, 3, 0, 0, 0, 7, 0x41, 0x80, 2, 0, 0].to_vec()
            )
        );
        send(&mut host, peer, legacy::record(0x010b, &[0xff; 10]));
        let record = seal(8, 0x010b, &RUMBLE);
        send(&mut host, peer, record.clone());
        send(&mut host, peer, record);
        send(&mut host, peer, seal(9, 0x55a1, &[1]));
        assert!(matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer));
    });
    let negotiated = NegotiatedControl::select([7, 1, 450, -1], 7).unwrap();
    let mut control = Control::connect(
        address,
        CONNECT_DATA,
        &KEY,
        KEY_ID,
        negotiated,
        &AtomicBool::default(),
    )
    .unwrap();
    Input::Key {
        code: 0x41,
        released: false,
        modifiers: 2,
        flags: 7,
    }
    .send(&mut control, true, 7)
    .unwrap();
    let mut feedback = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while feedback.last().map(|(kind, _)| *kind) != Some(0x55a1) {
        assert!(control
            .service(|kind, body| feedback.push((kind, body.to_vec())))
            .unwrap());
        assert!(
            Instant::now() < deadline,
            "The fixture did not receive the authenticated marker"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(feedback, vec![(0x010b, RUMBLE.to_vec()), (0x55a1, vec![1])]);
    drop(control);
    worker.join().unwrap();
}

#[test]
fn encrypted_end_reason_distinguishes_an_intended_stop_from_network_loss() {
    let graceful = 0x80030023_u32.to_be_bytes();
    let protected_content = 0x800e9302_u32.to_be_bytes();
    for (termination, has_video, expected) in [
        (None, true, Err(io::ErrorKind::ConnectionAborted)),
        (Some(&graceful[..]), true, Ok(false)),
        (Some(&[0x00, 0x01][..]), true, Ok(false)),
        (
            Some(&graceful[..]),
            false,
            Err(io::ErrorKind::ConnectionAborted),
        ),
        (
            Some(&protected_content[..]),
            true,
            Err(io::ErrorKind::Unsupported),
        ),
    ] {
        let termination = termination.map(<[u8]>::to_vec);
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut host, peer) = fixture(socket, CHANNEL_LIMIT);
            assert_eq!(read_encrypted(&mut host, peer).1, REQUEST_IDR);
            assert_eq!(read_encrypted(&mut host, peer).1, START_B);
            if let Some(data) = termination {
                send(&mut host, peer, seal(1, TERMINATION, &[0x23]));
                send(&mut host, peer, seal(2, TERMINATION, &data));
                assert!(
                    matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer)
                );
            } else {
                // A plaintext claim of grace must not turn an ENet disconnect into success.
                send(
                    &mut host,
                    peer,
                    legacy::record(TERMINATION, &0x80030023_u32.to_be_bytes()),
                );
                host.peer_mut(peer).disconnect_now(0);
                host.flush();
            }
        });
        let mut control = Control::connect(
            address,
            CONNECT_DATA,
            &KEY,
            KEY_ID,
            NegotiatedControl::select([7, 1, 450, -1], 7).unwrap(),
            &AtomicBool::default(),
        )
        .unwrap();
        if has_video {
            control.mark_video_decoded();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let outcome = control.service(|kind, _| panic!("Unexpected feedback {kind:#x}"));
            if !matches!(outcome, Ok(true)) {
                assert_eq!(outcome.map_err(|error| error.kind()), expected);
                break;
            }
            assert!(Instant::now() < deadline, "Control connection did not end");
            thread::sleep(Duration::from_millis(2));
        }
        drop(control);
        worker.join().unwrap();
    }
}

#[test]
fn text_waits_for_modifier_release_and_delivers_utf8_on_reliable_encrypted_control() {
    use crate::input::{TextTransfer, UTF8_TEXT};

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let text = "A¢鹊😀\n".to_owned() + &"x".repeat(155);
    let expected = text.clone();
    let worker = thread::spawn(move || {
        let (mut host, peer) = fixture(socket, CHANNEL_LIMIT);
        assert_eq!(read_encrypted(&mut host, peer).1, REQUEST_IDR);
        assert_eq!(read_encrypted(&mut host, peer).1, START_B);
        assert_eq!(
            read_encrypted(&mut host, peer),
            (
                2,
                INPUT_DATA,
                vec![0, 0, 0, 10, 4, 0, 0, 0, 0, 0x11, 0x80, 0, 0, 0],
            )
        );
        for character in expected.chars() {
            loop {
                let (channel, kind, record) = read_encrypted(&mut host, peer);
                if kind != INPUT_DATA {
                    assert_eq!(kind, 0x0200);
                    continue;
                }
                assert_eq!(channel, UTF8_TEXT);
                assert_eq!(record[..4], (4 + character.len_utf8() as u32).to_be_bytes());
                assert_eq!(record[4..8], [0x17, 0, 0, 0]);
                assert_eq!(
                    std::str::from_utf8(&record[8..])
                        .unwrap()
                        .chars()
                        .collect::<Vec<_>>(),
                    [character]
                );
                break;
            }
        }
        assert!(matches!(event(&mut host), EventNoRef::Disconnect { peer: id, .. } if id == peer));
    });
    let mut control = Control::connect(
        address,
        CONNECT_DATA,
        &KEY,
        KEY_ID,
        NegotiatedControl::select([7, 1, 450, -1], 7).unwrap(),
        &AtomicBool::default(),
    )
    .unwrap();
    Input::Key {
        code: 0x11,
        released: true,
        modifiers: 0,
        flags: 0,
    }
    .send(&mut control, true, 7)
    .unwrap();
    let mut transfer = TextTransfer::new(Zeroizing::new(text));

    assert_eq!(control.keys_in_flight(), 1);
    assert!(!transfer.pump(&mut control, Instant::now()).unwrap());
    assert_eq!(control.text_in_flight(), 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    while control.keys_in_flight() > 0 {
        assert!(control.service(|_, _| {}).unwrap());
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }

    let start = Instant::now();
    assert!(!transfer.pump(&mut control, start).unwrap());
    assert_eq!(control.text_in_flight(), 0);
    let ready = start + Duration::from_millis(50);
    for budget in [64, 128, 128] {
        assert!(!transfer.pump(&mut control, ready).unwrap());
        assert_eq!(control.text_in_flight(), budget);
    }
    loop {
        assert!(control.service(|_, _| {}).unwrap());
        if transfer
            .pump(&mut control, Instant::now().max(ready))
            .unwrap()
        {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    drop(control);
    worker.join().unwrap();
}

fn fixture(socket: UdpSocket, channels: usize) -> (Host<UdpSocket>, PeerID) {
    let mut host = Host::new(
        socket,
        HostSettings {
            peer_limit: 1,
            channel_limit: channels,
            ..Default::default()
        },
    )
    .unwrap();
    let EventNoRef::Connect {
        peer,
        data: CONNECT_DATA,
    } = event(&mut host)
    else {
        panic!("Missing negotiated ENet control connection")
    };
    (host, peer)
}

fn event(host: &mut Host<UdpSocket>) -> EventNoRef {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(event) = host.service().unwrap() {
            return event.no_ref();
        }
        assert!(
            Instant::now() < deadline,
            "Control fixture timed out waiting for ENet"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn read(host: &mut Host<UdpSocket>, expected: PeerID) -> (u8, Vec<u8>) {
    let EventNoRef::Receive {
        peer,
        channel_id,
        packet,
    } = event(host)
    else {
        panic!("Expected a control message")
    };
    assert_eq!(peer, expected);
    (channel_id, packet.data().to_vec())
}

fn read_encrypted(host: &mut Host<UdpSocket>, peer: PeerID) -> (u8, u16, Vec<u8>) {
    let (channel, mut record) = read(host, peer);
    assert!(media_crypto::control_packet(
        &KEY,
        true,
        false,
        false,
        0,
        &mut record
    ));
    let kind = u16::from_le_bytes(record[24..26].try_into().unwrap());
    (channel, kind, record.split_off(28))
}

fn seal(sequence: u32, kind: u16, data: &[u8]) -> Vec<u8> {
    let mut record = vec![0; 24];
    record.extend_from_slice(&kind.to_le_bytes());
    record.extend_from_slice(&(data.len() as u16).to_le_bytes());
    record.extend_from_slice(data);
    assert!(media_crypto::control_packet(
        &KEY,
        true,
        true,
        true,
        sequence,
        &mut record
    ));
    record
}

fn send(host: &mut Host<UdpSocket>, peer: PeerID, body: impl Into<Vec<u8>>) {
    host.peer_mut(peer)
        .send(0, &Packet::reliable(body.into()))
        .unwrap();
    host.flush();
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
