//! The Windows/mobile microphone-v1 PCM stream and a supervised local renderer.
use serde::Deserialize;
use std::{
    ffi::OsStr,
    io::{self, ErrorKind, Read, Write},
    os::fd::{AsRawFd, RawFd},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) const SUPPORTED_UID: &str = "BlackHole2ch_UID";
pub(crate) const ROUTE_JOURNAL: &str = "microphone-route.json";
pub(crate) const FRAME_BYTES: usize = 640; // 20 ms, 16 kHz mono signed PCM16 LE.
const FRAME_TIME: Duration = Duration::from_millis(20);
const MAX_BURST: Duration = Duration::from_millis(160);
const MAX_EXCESS_FRAMES: usize = 32;
const IDLE: Duration = Duration::from_secs(5);
const HELPER_STARTUP: Duration = Duration::from_secs(2);
const HELPER_POLL: Duration = Duration::from_millis(5);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(150);
const ROUTED_SHUTDOWN_GRACE: Duration = Duration::from_millis(700);
const READY: &[u8] = b"READY\n";
const DEVICE_LIST_LIMIT: usize = 8192;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    id: String,
    name: String,
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

pub(crate) fn device(helper: &Path, uid: &str) -> io::Result<Option<String>> {
    if uid != SUPPORTED_UID {
        return Ok(None);
    }
    let bytes = probe(helper, &["--list"], DEVICE_LIST_LIMIT, HELPER_STARTUP)?;
    let devices: Vec<Device> = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "invalid microphone device inventory",
        )
    })?;
    let mut matched = devices.into_iter().filter(|device| device.id == uid);
    let Some(device) = matched.next() else {
        return Ok(None);
    };
    if !valid_name(&device.name) || matched.next().is_some() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "ambiguous or invalid microphone device",
        ));
    }
    Ok(Some(device.name))
}

pub(crate) fn in_use(helper: &Path, uid: &str) -> io::Result<bool> {
    if uid != SUPPORTED_UID {
        return Ok(false);
    }
    let bytes = probe(helper, &["--in-use", uid], 6, Duration::from_millis(500))?;
    microphone_in_use(&bytes)
}

fn microphone_in_use(bytes: &[u8]) -> io::Result<bool> {
    match bytes {
        b"true" | b"true\n" => Ok(true),
        b"false" | b"false\n" => Ok(false),
        _ => Err(io::Error::new(
            ErrorKind::InvalidData,
            "invalid microphone use status",
        )),
    }
}

pub(crate) fn recover_default_input(helper: &Path, journal: &Path) -> io::Result<()> {
    probe(
        helper,
        [OsStr::new("--recover-default-input"), journal.as_os_str()],
        0,
        HELPER_STARTUP,
    )?;
    Ok(())
}

fn probe(
    helper: &Path,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    limit: usize,
    budget: Duration,
) -> io::Result<Vec<u8>> {
    let mut child = Helper(
        Command::new(helper)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + budget;
    let mut pipe = child.0.stdout.take().ok_or_else(missing_pipe)?;
    nonblocking(pipe.as_raw_fd())?;
    let result = read_helper(&mut pipe, limit, deadline, false)?;
    child.wait_success(deadline)?;
    Ok(result)
}

pub(crate) trait FrameSink {
    fn write_frame(&mut self, frame: &[u8; FRAME_BYTES]) -> io::Result<()>;
}

pub(crate) struct Output {
    name: String,
    input: Option<ChildStdin>,
    child: Helper,
    routed: bool,
}

impl Output {
    pub(crate) fn open(
        helper: &Path,
        uid: &str,
        name: &str,
        route: Option<&Path>,
    ) -> io::Result<Self> {
        if uid != SUPPORTED_UID || !valid_name(name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "unsupported microphone route",
            ));
        }
        let mut command = Command::new(helper);
        command.args(["--device", uid]);
        if let Some(route) = route {
            command.arg("--default-input-route").arg(route);
        }
        let mut child = Helper(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let mut status = child.0.stdout.take().ok_or_else(missing_pipe)?;
        nonblocking(status.as_raw_fd())?;
        let ready = read_helper(
            &mut status,
            READY.len(),
            Instant::now() + HELPER_STARTUP,
            true,
        )?;
        if ready != READY {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "microphone renderer did not confirm readiness",
            ));
        }
        let input = child.0.stdin.take().ok_or_else(missing_pipe)?;
        nonblocking(input.as_raw_fd())?;
        Ok(Self {
            name: name.to_owned(),
            input: Some(input),
            child,
            routed: route.is_some(),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl FrameSink for Output {
    fn write_frame(&mut self, frame: &[u8; FRAME_BYTES]) -> io::Result<()> {
        let input = self.input.as_mut().ok_or_else(missing_pipe)?;
        match input.write(frame) {
            Ok(written) if written == frame.len() => Ok(()),
            // A backed-up renderer drops the latest frame instead of blocking
            // the TLS worker or adding another queue of delayed speech.
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(()),
            // Do not split a PCM frame across writes after a partial write.
            Ok(_) => Err(io::Error::new(
                ErrorKind::WriteZero,
                "microphone renderer accepted a partial frame",
            )),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.input.take(); // EOF: release the render route and its queued PCM.
        let grace = if self.routed {
            ROUTED_SHUTDOWN_GRACE
        } else {
            SHUTDOWN_GRACE
        };
        let _ = self.child.wait_success(Instant::now() + grace);
    }
}

struct Helper(Child);

impl Helper {
    fn wait_success(&mut self, deadline: Instant) -> io::Result<()> {
        loop {
            match self.0.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(_) => return Err(io::Error::other("microphone helper failed")),
                None if Instant::now() >= deadline => {
                    return Err(timeout("microphone helper timed out"))
                }
                None => thread::sleep(HELPER_POLL),
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn missing_pipe() -> io::Error {
    io::Error::new(ErrorKind::BrokenPipe, "microphone helper pipe is closed")
}

fn timeout(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::TimedOut, message)
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_helper(
    pipe: &mut impl Read,
    max: usize,
    deadline: Instant,
    stop_at_line: bool,
) -> io::Result<Vec<u8>> {
    let mut result = Vec::with_capacity(max);
    let mut buffer = [0; 512];
    loop {
        if Instant::now() >= deadline {
            return Err(timeout("microphone helper did not respond"));
        }
        let capacity = buffer.len().min(max + 1 - result.len());
        match pipe.read(&mut buffer[..capacity]) {
            Ok(0) => return Ok(result),
            Ok(bytes) => {
                result.extend_from_slice(&buffer[..bytes]);
                if result.len() > max {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "microphone helper response is oversized",
                    ));
                }
                if stop_at_line && result.contains(&b'\n') {
                    return Ok(result);
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(HELPER_POLL),
            Err(error) if error.kind() == ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
}

struct RateLimit {
    last: Instant,
    credit: Duration,
    excess: usize,
}

impl RateLimit {
    fn new(now: Instant) -> Self {
        Self {
            last: now,
            credit: MAX_BURST,
            excess: 0,
        }
    }

    fn allow(&mut self, now: Instant) -> io::Result<bool> {
        self.credit = (self.credit + now.saturating_duration_since(self.last)).min(MAX_BURST);
        self.last = now;
        if self.credit >= FRAME_TIME {
            self.credit -= FRAME_TIME;
            self.excess = 0;
            return Ok(true);
        }
        // Legitimate jitter can deliver a burst of TCP frames. Acknowledge the
        // bounded burst, but never add excess speech to a delayed render queue.
        self.excess += 1;
        if self.excess >= MAX_EXCESS_FRAMES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "microphone frame rate exceeded",
            ));
        }
        Ok(false)
    }
}

pub(crate) fn stream(
    stream: &mut (impl Read + Write),
    output: &mut impl FrameSink,
    mut current: impl FnMut() -> bool,
) -> io::Result<()> {
    let mut frame = [0; FRAME_BYTES];
    let mut frames_until_ack = 1;
    let mut rate = RateLimit::new(Instant::now());
    loop {
        let deadline = Instant::now() + IDLE;
        let mut offset = 0;
        while offset < frame.len() {
            if !current() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(timeout("microphone frame timed out"));
            }
            match stream.read(&mut frame[offset..]) {
                Ok(0) if offset == 0 => return Ok(()),
                Ok(0) => {
                    return Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "short microphone frame",
                    ))
                }
                Ok(bytes) => offset += bytes,
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock
                        || error.kind() == ErrorKind::TimedOut
                        || error.kind() == ErrorKind::Interrupted =>
                {
                    ()
                }
                Err(error) => return Err(error),
            }
        }
        if !current() {
            return Ok(());
        }
        if rate.allow(Instant::now())? {
            output.write_frame(&frame)?;
        }
        frames_until_ack -= 1;
        if frames_until_ack == 0 {
            if !current() {
                return Ok(());
            }
            stream.write_all(&[1])?;
            stream.flush()?;
            frames_until_ack = 5;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, io::Cursor, os::unix::fs::PermissionsExt};

    struct Wire {
        input: Cursor<Vec<u8>>,
        acks: Vec<u8>,
    }

    impl Read for Wire {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let limit = bytes.len().min(17);
            self.input.read(&mut bytes[..limit])
        }
    }

    impl Write for Wire {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.acks.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Sink(Vec<[u8; FRAME_BYTES]>);

    impl FrameSink for Sink {
        fn write_frame(&mut self, frame: &[u8; FRAME_BYTES]) -> io::Result<()> {
            self.0.push(*frame);
            Ok(())
        }
    }

    #[test]
    fn windows_pcm_size_survives_fragmentation_and_acks_frames_one_and_six() {
        let frames: Vec<_> = (1..=6).map(|value| [value; FRAME_BYTES]).collect();
        let mut wire = Wire {
            input: Cursor::new(frames.concat()),
            acks: Vec::new(),
        };
        let mut sink = Sink::default();
        stream(&mut wire, &mut sink, || true).unwrap();
        assert_eq!(sink.0, frames);
        assert_eq!(wire.acks, [1, 1]);
    }

    #[test]
    fn incomplete_or_revoked_frames_never_reach_the_renderer() {
        let mut sink = Sink::default();
        let mut partial = Wire {
            input: Cursor::new(vec![7; FRAME_BYTES - 1]),
            acks: Vec::new(),
        };
        assert_eq!(
            stream(&mut partial, &mut sink, || true).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        assert!(sink.0.is_empty() && partial.acks.is_empty());

        let mut revoked = Wire {
            input: Cursor::new(vec![7; FRAME_BYTES]),
            acks: Vec::new(),
        };
        let checks = Cell::new(0usize);
        let reads = FRAME_BYTES.div_ceil(17);
        stream(&mut revoked, &mut sink, || {
            let checked = checks.get();
            checks.set(checked + 1);
            checked < reads // Stop just after the last fragment, before output.
        })
        .unwrap();
        assert!(sink.0.is_empty() && revoked.acks.is_empty());
    }

    #[test]
    fn rate_budget_accepts_bounded_tcp_jitter_and_rejects_persistent_overflow() {
        let now = Instant::now();
        let mut rate = RateLimit::new(now);
        for _ in 0..8 {
            assert!(rate.allow(now).unwrap());
        }
        assert!(!rate.allow(now).unwrap());
        assert!(!rate.allow(now + Duration::from_millis(19)).unwrap());
        let now = now + FRAME_TIME;
        assert!(rate.allow(now).unwrap());
        for _ in 0..MAX_EXCESS_FRAMES - 1 {
            assert!(!rate.allow(now).unwrap());
        }
        assert_eq!(rate.allow(now).unwrap_err().kind(), ErrorKind::InvalidData);
    }

    fn executable(directory: &Path, name: &str, content: &str) -> std::path::PathBuf {
        let path = directory.join(name);
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn helper_requires_verified_uid_readiness_and_closes_the_pcm_pipe_on_drop() {
        let temp = tempfile::tempdir().unwrap();
        let helper = executable(
            temp.path(),
            "microphone-fixture",
            r#"#!/bin/sh
case "$1" in
--list) printf '%s\n' '[{"id":"BlackHole2ch_UID","name":"Loopback Fixture"}]';;
--in-use) [ "$2" = BlackHole2ch_UID ] || exit 1; printf 'true\n';;
--device) [ "$2" = BlackHole2ch_UID ] || exit 1; printf 'READY\n'; exec /bin/cat > "$0.pcm";;
*) exit 1;;
esac
"#,
        );
        assert_eq!(device(&helper, "default").unwrap(), None);
        assert!(!in_use(&helper, "default").unwrap());
        let name = device(&helper, SUPPORTED_UID).unwrap().unwrap();
        assert!(in_use(&helper, SUPPORTED_UID).unwrap());
        assert!(Output::open(&helper, "default", &name, None).is_err());
        let mut output = Output::open(&helper, SUPPORTED_UID, &name, None).unwrap();
        assert_eq!(output.name(), "Loopback Fixture");
        output.write_frame(&[0x34; FRAME_BYTES]).unwrap();
        output.write_frame(&[0x72; FRAME_BYTES]).unwrap();
        drop(output);
        assert_eq!(
            fs::read(temp.path().join("microphone-fixture.pcm")).unwrap(),
            [[0x34; FRAME_BYTES], [0x72; FRAME_BYTES]].concat()
        );

        assert_eq!(
            microphone_in_use(b"true!\n").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let silent = executable(
            temp.path(),
            "silent-status",
            "#!/bin/sh\nexec /bin/sleep 5\n",
        );
        let started = Instant::now();
        assert_eq!(
            in_use(&silent, SUPPORTED_UID).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
