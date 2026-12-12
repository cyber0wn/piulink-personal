use piulink_windows_player::{play, Codec, Nv12Frame, PlaybackHooks, SetupRequest};
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

struct Viewer(usize);

impl PlaybackHooks for Viewer {
    fn frame(&mut self, frame: Nv12Frame) -> io::Result<()> {
        if (frame.width, frame.height) != (640, 360) {
            return Err(io::Error::other("Unexpected decoded dimensions"));
        }
        let center = frame.bytes[180 * 640 + 320];
        let timestamp = frame
            .timestamp
            .ok_or_else(|| io::Error::other("No timestamp"))?;
        println!("{center} {timestamp}");
        self.0 += 1;
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port = std::env::args()
        .nth(1)
        .ok_or("Missing fixture RTSP port")?
        .parse()?;
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let url = format!("rtspenc://{peer}");
    let stopped = Arc::new(AtomicBool::new(false));
    let eof = stopped.clone();
    thread::spawn(move || {
        let _ = io::stdin().lock().read(&mut [0u8]);
        eof.store(true, Ordering::Release);
    });
    let mut viewer = Viewer(0);
    play(
        &SetupRequest {
            peer,
            session_url: &url,
            key: &[0x59; 16],
            key_id: 1,
            version: [7, 1, 431, -1],
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 3500,
            channels: 2,
            codec: Codec::H264,
            hdr: false,
            yuv444: false,
            server_codec_modes: Some(1),
            local: false,
            full_color_range: false,
        },
        &stopped,
        &mut viewer,
    )?;
    if !stopped.load(Ordering::Acquire) || viewer.0 < 12 {
        return Err("Fixture session ended early".into());
    }
    Ok(())
}
