use super::*;
use anyhow::bail;
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader},
    net::Ipv4Addr,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
};

const LEASE: &str = "3e2ab024-4958-4134-b281-3de1fc3251f4";
const ABSENT: &str = "00000000-0000-0000-0000-000000000000";
const KEY: [u8; 16] = [0x59; 16];

#[test]
#[ignore = "requires two active outputs and the guarded synthetic capture fixture"]
fn original_session_delivers_a_b_a_when_capture_outputs_change() -> Result<()> {
    let Some(fixture) = std::env::var_os("PIULINK_LIVE_CAPTURE_FIXTURE_DIR") else {
        eprintln!("Set the fixture directory with Test-LiveCaptureSwitch.ps1");
        return Ok(());
    };
    let fixture = PathBuf::from(fixture).canonicalize()?;
    let ffmpeg = media::encoder_path()?.canonicalize()?;
    let codec_dir = fixture.join("codecs").canonicalize()?;
    ensure!(
        ffmpeg.parent() == Some(&codec_dir),
        "Expected an isolated FFmpeg copy"
    );
    let helper = codec_dir.join("piulink-dxgi-sdr.exe");
    let marker = Command::new(&helper)
        .creation_flags(0x08000000)
        .arg("--piulink-live-capture-fixture-id")
        .output()?;
    ensure!(
        marker.status.success() && marker.stdout == b"piulink-synthetic-nv12-v1\n",
        "The fixture requires the synthetic capture helper"
    );

    let mut outputs = crate::display::active_displays()
        .into_iter()
        .filter_map(|display| {
            let id = display["device_id"].as_str()?.to_owned();
            let index = crate::display::output_index(&id).ok()?;
            Some((id, index))
        });
    let (a, a_index) = outputs.next().context("No usable first output")?;
    let (b, b_index) = outputs
        .find(|(_, index)| *index != a_index)
        .context("Two different usable DXGI outputs are required")?;
    let block = fixture.join("block-output");
    ensure!(!block.exists(), "Fixture directory was already used");
    std::env::set_var(
        "PIULINK_FIXTURE_MARKERS",
        format!("{a_index}:48,{b_index}:192"),
    );
    std::env::set_var("PIULINK_FIXTURE_BLOCK_FILE", &block);

    let address: HostAddress = "127.0.0.1".parse()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let selection = Selection {
        backend: crate::encoder_policy::Backend::Software,
        support: crate::codec_support::CodecSupport::AVC_ONLY,
    };
    let stop = Arc::new(SessionStop::default());
    let media_udp = crate::media_udp::MediaUdp::default();
    let control_host = crate::control_transport::ControlHost::default();
    let mut transport = Transport::new(
        &media_udp,
        &control_host,
        address,
        address,
        None,
        selection,
        Arc::downgrade(&stop),
    )?;
    transport.output = Some(a.clone());
    transport.capture = Some("ddx".into());
    transport.prepared_display = true;
    transport.input = crate::input::Settings::read(
        "keyboard=disabled\nmouse=disabled\ncontroller=disabled\nnative_pen_touch=disabled",
    );
    let owner = b"synthetic fixture certificate identity".to_vec();
    let fingerprint: [u8; 32] = Sha256::digest(&owner).into();
    let playing = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let registry = Arc::new(Mutex::new(Registry {
        active: vec![Active {
            lease: Some(LEASE.into()),
            encoder: selection,
            live: transport.live.clone(),
            app_id: 1,
            playing: playing.clone(),
            owner,
            stop: stop.clone(),
            done: done.clone(),
            desktop: None,
        }],
        ..Registry::default()
    }));
    let sessions = Sessions {
        registry,
        diagnostics: Arc::default(),
        media_udp,
        control_host,
        base: 0,
        audio_sinks: None,
        audio_route: Arc::default(),
        display_modes: DisplayModes::default(),
        fec_percentage: crate::stream_budget::DEFAULT_FEC_PERCENT,
        ping_timeout: Duration::from_secs(10),
        input: transport.input,
        windows: Arc::default(),
        teardown_watchdog: None,
    };
    let select = |id: &str, owner: &[u8; 32], output: &str| {
        sessions.with_live_capture(id, owner, |live| {
            crate::display::output_index(output)?;
            live.select(output)
        })
    };

    let complete = thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| {
            let result = transport.run(
                listener,
                address,
                &KEY,
                1,
                &stop,
                &playing,
                &sessions.diagnostics,
            );
            finish_active_session(&Arc::downgrade(&sessions.registry), &done);
            result
        });
        let result = (|| -> Result<()> {
            let mut viewer = Viewer::start(&fixture.join("capture-switch-viewer.exe"), port)?;
            viewer.wait_for(48)?;
            ensure!(
                sessions.status() == (Some(1), 1),
                "Initial video is not in a live session"
            );
            eprintln!("A: first encoded marker decoded on the active session");

            ensure!(
                select(ABSENT, &fingerprint, &b).is_err(),
                "Stale lease was accepted"
            );
            ensure!(
                select(LEASE, &[0; 32], &b).is_err(),
                "Different owner was accepted"
            );
            ensure!(
                select(LEASE, &fingerprint, ABSENT).is_err(),
                "Missing output was accepted"
            );
            viewer.continues(48)?;
            eprintln!("Stale lease, different owner and missing output retained A");

            std::fs::write(&block, b_index.to_string())?;
            let refused = select(LEASE, &fingerprint, &b);
            std::fs::remove_file(&block)?;
            ensure!(refused.is_err(), "Failed capture worker was committed");
            viewer.continues(48)?;
            eprintln!("Failed replacement retained continuous A video");

            let started = Instant::now();
            select(LEASE, &fingerprint, &b)?;
            viewer.wait_for(192)?;
            let to_b = started.elapsed().as_millis();
            ensure!(
                sessions.status() == (Some(1), 1),
                "Session changed on A to B"
            );

            let started = Instant::now();
            select(LEASE, &fingerprint, &a)?;
            viewer.wait_for(48)?;
            let to_a = started.elapsed().as_millis();
            ensure!(
                sessions.status() == (Some(1), 1),
                "Session changed on B to A"
            );
            eprintln!("A -> B -> A: decoded marker after {to_b} ms and {to_a} ms");
            viewer.finish()?;
            Ok(())
        })();
        if result.is_err() {
            stop.request();
        }
        let ended = worker
            .join()
            .map_err(|_| anyhow!("isolated Host worker panicked"))?;
        result?;
        ended
    });
    complete?;
    ensure!(
        sessions.status() == (None, 0),
        "Fixture session remained registered"
    );
    eprintln!("One RTSP/control session ended cleanly and Host returned to idle");
    Ok(())
}

struct Viewer {
    child: Child,
    frames: mpsc::Receiver<(u8, i64)>,
    time: Option<i64>,
}

impl Viewer {
    fn start(executable: &Path, port: u16) -> Result<Self> {
        let mut child = Command::new(executable)
            .creation_flags(0x08000000)
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().context("Missing test viewer output")?;
        let (tx, frames) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|line| line.ok()) {
                if let Some((y, pts)) = line.split_once(' ') {
                    if let (Ok(y), Ok(pts)) = (y.parse(), pts.parse()) {
                        if tx.send((y, pts)).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(Self {
            child,
            frames,
            time: None,
        })
    }

    fn next(&mut self) -> Result<u8> {
        let observation = self.frames.recv_timeout(Duration::from_secs(4))?;
        self.verify(observation)
    }

    fn verify(&mut self, (value, timestamp): (u8, i64)) -> Result<u8> {
        ensure!(
            self.time.is_none_or(|last| timestamp > last),
            "Viewer timeline failed to advance"
        );
        self.time = Some(timestamp);
        ensure!(
            value.abs_diff(48) <= 5 || value.abs_diff(192) <= 5,
            "Unexpected encoded luma {value}"
        );
        Ok(value)
    }

    fn wait_for(&mut self, expected: u8) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut consecutive = 0;
        while Instant::now() < deadline {
            if self.next()?.abs_diff(expected) <= 5 {
                consecutive += 1;
                if consecutive == 3 {
                    return Ok(());
                }
            } else {
                consecutive = 0;
            }
        }
        bail!("Viewer did not decode the expected output");
    }

    fn continues(&mut self, expected: u8) -> Result<()> {
        for observation in self.frames.try_iter().collect::<Vec<_>>() {
            ensure!(
                self.verify(observation)?.abs_diff(expected) <= 5,
                "Rejected switch changed the buffered picture"
            );
        }
        for _ in 0..6 {
            ensure!(
                self.next()?.abs_diff(expected) <= 5,
                "Rejected switch changed the picture"
            );
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "Fixture viewer did not exit successfully");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        bail!("Fixture viewer did not disconnect");
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
