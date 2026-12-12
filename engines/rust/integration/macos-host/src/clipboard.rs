//! Session clipboard wire exchange and bounded invocation of the packaged helper.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub(crate) const PATH: &str = "/v1/displays/clipboard";
const MAX_TEXT: usize = 32 * 1024;
pub(crate) const MAX_JSON: usize = MAX_TEXT * 6 + 256;
const HELPER_LIFETIME: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRequest {
    session_id: String,
    sequence: Option<u32>,
    text: Option<ZeroizingText>,
}

pub(crate) struct Request {
    pub id: Uuid,
    sequence: Option<u32>,
    text: Option<ZeroizingText>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Snapshot {
    sequence: u32,
    text: Option<ZeroizingText>,
    applied: bool,
}

// Clipboard strings should be cleared even when a later field of the JSON
// message fails to parse.
#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct ZeroizingText(String);

impl Drop for ZeroizingText {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl Request {
    pub fn parse(body: &[u8]) -> Option<Self> {
        if !(2..=MAX_JSON).contains(&body.len()) {
            return None;
        }
        let wire: WireRequest = serde_json::from_slice(body).ok()?;
        if wire.session_id.len() != 36
            || wire
                .text
                .as_ref()
                .is_some_and(|text| wire.sequence.is_none() || !valid_text(&text.0))
        {
            return None;
        }
        Some(Self {
            id: Uuid::parse_str(&wire.session_id).ok()?,
            sequence: wire.sequence,
            text: wire.text,
        })
    }

    fn validate_snapshot(&self, snapshot: &Snapshot) -> bool {
        if snapshot.applied {
            return self.text.is_some() && snapshot.text.is_none();
        }
        snapshot.text.as_ref().is_none_or(|text| {
            self.sequence
                .is_some_and(|previous| previous != snapshot.sequence)
                && valid_text(&text.0)
        })
    }
}

fn valid_text(text: &str) -> bool {
    !text.contains('\0') && text.encode_utf16().count() <= MAX_TEXT
}

pub(crate) fn helper(capture: &Path) -> Option<PathBuf> {
    let path = capture.with_file_name("PiuLinkClipboard");
    let metadata = fs::metadata(&path).ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(path)
}

pub(crate) fn exchange(
    helper: &Path,
    request: &Request,
    stop: &AtomicBool,
) -> Result<Option<Snapshot>> {
    #[derive(Serialize)]
    struct HelperRequest<'a> {
        sequence: Option<u32>,
        text: Option<&'a str>,
    }
    ensure!(!stop.load(Ordering::Acquire), "clipboard session ended");
    let payload = Zeroizing::new(serde_json::to_vec(&HelperRequest {
        sequence: request.sequence,
        text: request.text.as_ref().map(|text| text.0.as_str()),
    })?);
    ensure!(payload.len() <= MAX_JSON, "clipboard request too large");
    let mut child = Command::new(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("clipboard helper unavailable")?;
    let received = exchange_child(&mut child, &payload, stop);
    // Reap the helper even when the session ends or a pipe times out.
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
    let result: Option<Snapshot> = serde_json::from_slice(&received?)
        .map_err(|_| anyhow::anyhow!("invalid clipboard snapshot"))?;
    ensure!(
        result
            .as_ref()
            .is_none_or(|snapshot| request.validate_snapshot(snapshot)),
        "invalid clipboard snapshot"
    );
    Ok(result)
}

fn exchange_child(
    child: &mut Child,
    payload: &[u8],
    stop: &AtomicBool,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    set_nonblocking(stdin.as_ref().context("missing clipboard stdin")?)?;
    set_nonblocking(stdout.as_ref().context("missing clipboard stdout")?)?;
    let mut written = 0;
    let mut response = Zeroizing::new(Vec::new());
    let mut bytes = Zeroizing::new([0; 4096]);
    let deadline = Instant::now() + HELPER_LIFETIME;
    loop {
        ensure!(!stop.load(Ordering::Acquire), "clipboard session ended");
        ensure!(Instant::now() < deadline, "clipboard helper timed out");
        if let Some(input) = &mut stdin {
            match input.write(&payload[written..]) {
                Ok(0) => bail!("clipboard helper stopped reading"),
                Ok(length) => written += length,
                Err(error) if retryable(&error) => {}
                Err(error) => return Err(error.into()),
            }
            if written == payload.len() {
                // The helper reads exactly one JSON document through EOF.
                stdin = None;
            }
        }
        if let Some(output) = &mut stdout {
            match output.read(&mut bytes[..]) {
                Ok(0) => stdout = None,
                Ok(length) => {
                    ensure!(
                        response.len() + length <= MAX_JSON,
                        "clipboard helper output too large"
                    );
                    response.extend_from_slice(&bytes[..length]);
                }
                Err(error) if retryable(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success() && stdin.is_none(),
                "clipboard helper failed"
            );
            if stdout.is_none() {
                return Ok(response);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn set_nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(sequence: Option<u32>, text: Option<&str>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "sessionId": "dfde0b58-6180-4f0f-898a-5b6a132f76bb",
            "sequence": sequence,
            "text": text
        }))
        .unwrap()
    }

    fn fixture(directory: &Path, contents: &str) -> PathBuf {
        let path = directory.join("PiuLinkClipboard");
        fs::write(&path, format!("#!/bin/sh\n{contents}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn clipboard_payload_bounds_match_windows_utf16() {
        assert!(Request::parse(&request(None, None)).is_some());
        assert!(Request::parse(&request(None, Some("fixture"))).is_none());
        assert!(Request::parse(&request(Some(12), Some("bad\0text"))).is_none());
        let emoji = "😀".repeat(MAX_TEXT / 2);
        assert!(Request::parse(&request(Some(12), Some(&emoji))).is_some());
        assert!(Request::parse(&request(Some(12), Some(&(emoji + "x")))).is_none());
        assert!(Request::parse(&vec![b'a'; MAX_JSON + 1]).is_none());
        assert!(Request::parse(br#"{"sessionId":"dfde0b5861804f0f898a5b6a132f76bb"}"#).is_none());
    }

    #[test]
    fn fake_helper_respects_snapshot_privacy_revision_and_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let initial = Request::parse(&request(None, None)).unwrap();
        let read = Request::parse(&request(Some(12), None)).unwrap();
        let write = Request::parse(&request(Some(12), Some("fixture"))).unwrap();
        let helper = fixture(
            directory.path(),
            r#"cat >/dev/null; printf '{"sequence":13,"text":"fixture changed","applied":false}'"#,
        );
        assert!(exchange(&helper, &initial, &stop).is_err());
        assert_eq!(
            exchange(&helper, &read, &stop)
                .unwrap()
                .unwrap()
                .text
                .unwrap()
                .0
                .as_str(),
            "fixture changed"
        );
        assert!(!exchange(&helper, &write, &stop).unwrap().unwrap().applied);
        let helper = fixture(
            directory.path(),
            r#"cat >/dev/null; printf '{"sequence":13,"text":null,"applied":true}'"#,
        );
        assert!(exchange(&helper, &read, &stop).is_err());
        assert!(exchange(&helper, &write, &stop).unwrap().unwrap().applied);
        let helper = fixture(directory.path(), r#"cat >/dev/null; printf 'null'"#);
        assert!(exchange(&helper, &write, &stop).unwrap().is_none());
    }

    #[test]
    fn stalled_fixture_is_reaped_without_blocking_the_host() {
        let directory = tempfile::tempdir().unwrap();
        let helper = fixture(directory.path(), "exec /bin/sleep 30");
        let request = Request::parse(&request(None, None)).unwrap();
        let started = Instant::now();
        assert!(exchange(&helper, &request, &AtomicBool::new(false)).is_err());
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
