use super::{encrypted_host, fixture_request, TcpListener, VideoProfile};
use crate::{
    media_crypto, play,
    video_cipher::VideoCipher,
    video_header::pl_write_header,
    video_sender::{pl_video_shard, pl_video_source},
    Nv12Frame, Packed444Format, Packed444Frame, PlaybackHooks,
};
use rusty_enet::{Event, EventNoRef, Host, HostSettings, Packet};
use std::{
    io,
    net::UdpSocket,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const KEY: [u8; 16] = [0x54; 16];

#[test]
#[ignore = "requires the Windows HEVC RExt and AV1 High decoders"]
fn encrypted_stream_reaches_the_packed_callback_at_each_negotiated_depth() {
    for (profile, codec, hdr, csc, clip) in [
        (
            VideoProfile::Hevc444,
            1,
            0,
            3,
            &include_bytes!("../../../test-data/chroma444-8.hevc")[..],
        ),
        (
            VideoProfile::Hevc44410,
            1,
            1,
            4,
            &include_bytes!("../../../test-data/chroma444-10.hevc")[..],
        ),
        (
            VideoProfile::Av1444,
            2,
            0,
            3,
            &include_bytes!("../../../test-data/chroma444-8.obu")[..],
        ),
        (
            VideoProfile::Av144410,
            2,
            1,
            4,
            &include_bytes!("../../../test-data/chroma444-10.obu")[..],
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("rtspenc://127.0.0.1:{}", address.port());
        let bind = || UdpSocket::bind("127.0.0.1:0").unwrap();
        let audio = bind();
        let video = bind();
        let control = bind();
        let ports = [&audio, &video, &control].map(|socket| socket.local_addr().unwrap().port());
        let rtsp = encrypted_host(listener, KEY, ports, profile, [codec, hdr, csc, 640], None);
        let media = thread::spawn(move || send_fixture(audio, video, control, clip, hdr == 1));

        let mut request = fixture_request(address, &url, &KEY, profile);
        request.width = 640;
        request.height = 360;
        request.fps = 30;
        let stop = AtomicBool::new(false);
        let mut viewer = Viewer {
            stop: &stop,
            format: profile.packed_444().unwrap(),
            hdr_confirmed: false,
            frames: 0,
        };
        play(&request, &stop, &mut viewer).unwrap_or_else(|error| panic!("{profile:?}: {error}"));
        assert_eq!(viewer.frames, 1);
        rtsp.join().unwrap();
        media.join().unwrap();
    }
}

fn send_fixture(audio: UdpSocket, video: UdpSocket, control: UdpSocket, clip: &[u8], hdr: bool) {
    audio
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    video
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut ping = [0; 20];
    assert_eq!(audio.recv_from(&mut ping).unwrap().0, 20);
    let (length, viewer) = video.recv_from(&mut ping).unwrap();
    assert_eq!(length, 20);
    assert_eq!(&ping[..16], b"abcdef0123456789");
    let mut host = Host::new(
        control,
        HostSettings {
            peer_limit: 1,
            channel_limit: 48,
            ..Default::default()
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let peer = loop {
        if let Some(EventNoRef::Connect { peer, data: 395 }) =
            host.service().unwrap().map(Event::no_ref)
        {
            break peer;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    };

    let mut cipher = VideoCipher::new(&KEY).unwrap();
    for number in 1.. {
        if number == 4 && hdr {
            let mut status = vec![0; 24];
            status.extend_from_slice(&[0x0e, 0x01, 1, 0, 1]);
            assert!(media_crypto::control_packet(
                &KEY,
                true,
                true,
                true,
                1,
                &mut status
            ));
            host.peer_mut(peer)
                .send(0, &Packet::reliable(status))
                .unwrap();
            host.flush();
        }
        match host.service().map(|event| event.map(Event::no_ref)) {
            Ok(Some(EventNoRef::Disconnect { peer: id, .. })) if id == peer => return,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return,
            Err(error) => panic!("Could not service fixture control: {error}"),
        }
        match video.send_to(&packet(clip, number, &mut cipher), viewer) {
            Ok(_) => {}
            // Windows can report the viewer's closed UDP port before ENet is serviced.
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return,
            Err(error) => panic!("Could not send fixture video: {error}"),
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(25));
    }
}

fn packet(clip: &[u8], frame: u32, cipher: &mut VideoCipher) -> Vec<u8> {
    const PREFIX: usize = 32;
    const CAPACITY: usize = 1392 - 32 - 16;
    let mut shard = [0; PREFIX + CAPACITY];
    let seq = frame;
    pl_video_source(
        (&mut shard[..PREFIX]).try_into().unwrap(),
        seq,
        0,
        1,
        frame,
        0,
        0,
    );
    pl_video_shard(
        (&mut shard[..PREFIX]).try_into().unwrap(),
        seq,
        0,
        frame * 3000,
        frame,
        1,
        0,
        0,
        0,
    );
    assert!(pl_write_header(
        (&mut shard[PREFIX..PREFIX + 8]).try_into().unwrap(),
        clip.len(),
        CAPACITY as u32,
        true,
        false,
        0
    ));
    shard[PREFIX + 8..PREFIX + 8 + clip.len()].copy_from_slice(clip);
    let mut record = [0; 32];
    assert!(cipher.seal(frame, &mut record, &mut shard));
    [record.as_slice(), shard.as_slice()].concat()
}

struct Viewer<'a> {
    stop: &'a AtomicBool,
    format: Packed444Format,
    hdr_confirmed: bool,
    frames: usize,
}

impl PlaybackHooks for Viewer<'_> {
    fn frame(&mut self, _: Nv12Frame) -> io::Result<()> {
        panic!("A negotiated 4:4:4 frame reached the NV12 callback");
    }

    fn yuv444_supported(&self) -> bool {
        true
    }

    fn hdr_supported(&self) -> bool {
        true
    }

    fn control(&mut self, kind: u16, payload: &[u8]) {
        if kind == 0x010e && payload == [1] {
            self.hdr_confirmed = true;
        }
    }

    fn yuv444_frame(&mut self, frame: Packed444Frame) -> io::Result<()> {
        assert_eq!(frame.format, self.format);
        assert_eq!((frame.width, frame.height), (640, 360));
        assert_eq!(frame.bytes.len(), 640 * 360 * 4);
        assert!(frame.timestamp.is_some());
        let pixel = (32 * 640 + 32) * 4;
        let data = &frame.bytes[pixel..pixel + 4];
        match self.format {
            Packed444Format::Ayuv => assert_eq!(&data[..2], &[48, 32]),
            Packed444Format::Y410 => {
                assert!(self.hdr_confirmed);
                let word = u32::from_le_bytes(data.try_into().unwrap());
                assert_eq!((word & 1023, (word >> 20) & 1023), (128, 192));
            }
        }
        self.frames += 1;
        self.stop.store(true, Ordering::Release);
        Ok(())
    }
}
