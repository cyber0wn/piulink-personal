use super::*;
use crate::{platform::linux::LinuxHostBackend, video_cipher::VideoCipher};
use rusty_enet::{Event, Host, HostSettings, Packet};
use std::net::UdpSocket;

#[test]
#[ignore = "requires an isolated Xvfb desktop, PulseAudio monitor and ffmpeg"]
fn linux_capture_control_and_encrypted_media() -> Result<()> {
    ensure!(
        std::env::var("PIULINK_TEST_XVFB").as_deref() == Ok("1"),
        "set PIULINK_TEST_XVFB only in an isolated desktop fixture"
    );
    let local: SocketAddr = "127.0.0.1:0".parse()?;
    let base = 52120;
    let key = [0x53; 16];
    let backend = LinuxHostBackend;
    let mut session =
        PortableStream::new(&MediaUdp::default(), local, local, base, key, 108)?;
    let mut seq = 1;
    let mut request = |method: &str, target: &str, body: &str| -> Result<()> {
        let (_, reply) = session.request(
            seq,
            &format!("{method} {target} RTSP/1.0\r\nCSeq: {seq}\r\n\r\n{body}"),
            &backend,
        )?;
        ensure!(reply.starts_with("RTSP/1.0 200"), "{reply}");
        seq += 1;
        Ok(())
    };
    request("DESCRIBE", "/", "")?;
    for channel in ["audio", "video", "control"] {
        request("SETUP", &format!("streamid={channel}"), "")?;
    }
    let offer = concat!("a=x-nv-audio.surround.numChannels:2\na=x-nv-audio.surround.channelMask:3\na=x-nv-audio.surround.AudioQuality:0\n",
        "a=x-nv-video[0].packetSize:1250\na=x-nv-video[0].clientViewportHt:360\na=x-nv-video[0].clientViewportWd:640\na=x-nv-video[0].maxFPS:30\n",
        "a=x-nv-vqos[0].bw.maximumBitrateKbps:4000\na=x-nv-video[0].videoEncoderSlicesPerFrame:1\na=x-nv-video[0].maxNumReferenceFrames:1\n",
        "a=x-nv-general.useReliableUdp:13\na=x-ss-general.encryptionEnabled:7\n");
    request("ANNOUNCE", "/", offer)?;
    request("PLAY", "/", "")?;

    let video = UdpSocket::bind(local)?;
    let audio = UdpSocket::bind(local)?;
    let mut ping = [0; 20];
    ping[..16].copy_from_slice(session.ping.as_bytes());
    for (socket, port) in [(&video, base + 9), (&audio, base + 11)] {
        socket.set_read_timeout(Some(Duration::from_secs(6)))?;
        socket.send_to(&ping, ("127.0.0.1", port))?;
    }
    let mut enet = Host::new(
        UdpSocket::bind(local)?,
        HostSettings {
            peer_limit: 1,
            ..Default::default()
        },
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    enet.connect(session.control.local_addr(), 1, session.token)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let until = Instant::now() + Duration::from_secs(3);
    let mut delivered = false;
    while !delivered {
        ensure!(Instant::now() < until, "control authentication timed out");
        if let Some(Event::Connect { peer, .. }) =
            enet.service().map_err(|e| anyhow::anyhow!("{e}"))?
        {
            let mut body = [0u8; 12];
            body[..4].copy_from_slice(&8u32.to_be_bytes());
            body[4..8].copy_from_slice(&7u32.to_le_bytes());
            body[8..10].copy_from_slice(&3i16.to_be_bytes());
            body[10..12].copy_from_slice(&2i16.to_be_bytes());
            let mut absolute = [0u8; 18];
            absolute[..4].copy_from_slice(&14u32.to_be_bytes());
            absolute[4..8].copy_from_slice(&5u32.to_le_bytes());
            for (offset, value) in [(8, 500i16), (10, 500), (14, 1000), (16, 1000)] {
                absolute[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
            }
            for (sequence, body) in [absolute.as_slice(), body.as_slice()].into_iter().enumerate() {
                let mut record = vec![0; 24];
                record.extend_from_slice(&0x0206u16.to_le_bytes());
                record.extend_from_slice(&(body.len() as u16).to_le_bytes());
                record.extend_from_slice(body);
                ensure!(crate::media_crypto::control(&key, false, true, sequence as u32, &mut record), "seal input");
                peer.send(0, &Packet::reliable(record)).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
        }
        let location = Command::new("xdotool").arg("getmouselocation").output()?;
        delivered = session.control.connected() && String::from_utf8_lossy(&location.stdout).starts_with("x:515 y:302 ");
        thread::sleep(Duration::from_millis(1));
    }
    let mut packet = [0u8; 2048];
    let n = video
        .recv(&mut packet)
        .context("waiting for the first encrypted video packet")?;
    ensure!(
        VideoCipher::new(&key).unwrap().open(&mut packet[..n]),
        "invalid encrypted video"
    );
    ensure!(
        packet[56] & 4 != 0 && packet[67] == 2,
        "first video packet has no keyframe"
    );
    let frame_index = packet[52..56].to_vec();
    let tail = u16::from_le_bytes(packet[68..70].try_into()?) as usize;
    let mut access_unit = Vec::new();
    let cipher = VideoCipher::new(&key).unwrap();
    let mut n = n;
    let mut first = true;
    loop {
        ensure!(
            frame_index == packet[52..56],
            "first frame changed before its last data shard"
        );
        let final_piece = packet[56] & 2 != 0;
        let end = if final_piece { 64 + tail } else { n };
        access_unit.extend_from_slice(&packet[if first { 72 } else { 64 }..end]);
        if final_piece {
            break;
        }
        n = video.recv(&mut packet)?;
        ensure!(
            cipher.open(&mut packet[..n]),
            "invalid encrypted video shard"
        );
        first = false;
    }
    let mut probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-f",
            "h264",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            "pipe:0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    {
        use std::io::Write;
        probe.stdin.take().unwrap().write_all(&access_unit)?;
    }
    let geometry = probe.wait_with_output()?;
    ensure!(
        geometry.status.success() && String::from_utf8_lossy(&geometry.stdout).trim() == "640,360",
        "wrong reconstructed capture geometry"
    );
    let n = audio
        .recv(&mut packet)
        .context("waiting for the first encrypted audio packet")?;
    ensure!(packet[1] & 127 == 97 && n > 12, "invalid audio RTP");
    let seq = u16::from_be_bytes(packet[2..4].try_into()?);
    let mut iv = [0; 16];
    crate::audio_sender::pl_audio_iv(&mut iv, 108, seq);
    let mut encoded = [0u8; 1400];
    let bytes = unsafe {
        crate::media_crypto::pl_opus_crypt(
            key.as_ptr(),
            key.len(),
            iv.as_ptr(),
            false,
            packet[12..n].as_ptr(),
            n - 12,
            encoded.as_mut_ptr(),
            encoded.len(),
        )
    };
    ensure!(bytes == 80, "unexpected five-millisecond Opus size {bytes}");
    Ok(())
}
