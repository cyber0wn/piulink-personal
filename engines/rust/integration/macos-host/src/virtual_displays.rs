//! Owner-managed virtual displays live only as long as their helper's stdin.

use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind, Read},
    os::fd::{AsRawFd, RawFd},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{atomic::AtomicBool, Arc},
    thread,
    time::{Duration, Instant},
};

const CAPACITY: usize = 4;
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const PROBE_TTL: Duration = Duration::from_secs(2);
const CREATE_TIMEOUT: Duration = Duration::from_secs(4);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);
const RESPONSE_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Display {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Deserialize)]
struct Capability {
    available: bool,
    reason: Option<UnavailableReason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum UnavailableReason {
    DesktopLocked,
    DesktopUnavailable,
    VirtualDisplayUnsupported,
}

impl UnavailableReason {
    fn code(self) -> &'static str {
        match self {
            Self::DesktopLocked => "desktop_locked",
            Self::DesktopUnavailable => "desktop_unavailable",
            Self::VirtualDisplayUnsupported => "virtual_display_unsupported",
        }
    }
}

type CommandResult<T> = Result<T, &'static str>;

pub(crate) struct VirtualDisplays {
    helper: Option<PathBuf>,
    capability: Option<(Instant, Option<&'static str>)>,
    displays: Vec<Owned>,
}

struct Owned {
    display: Display,
    helper: Helper,
    session: Option<Arc<AtomicBool>>,
    multi_mode: bool,
}

impl VirtualDisplays {
    pub(crate) fn new(capture: &Path, enabled: bool) -> Self {
        Self {
            helper: enabled.then(|| capture.with_file_name("PiuLinkVirtualDisplay")),
            capability: None,
            displays: Vec::new(),
        }
    }

    pub(crate) fn available(&mut self) -> bool {
        self.unavailable_reason().is_none()
    }

    pub(crate) fn unavailable_reason(&mut self) -> Option<&'static str> {
        let Some(helper) = self.helper.as_ref() else {
            return Some("unsupported");
        };
        if let Some((cached, reason)) = self.capability {
            if cached.elapsed() < PROBE_TTL {
                return reason;
            }
        }
        let reason = match check(helper) {
            Ok(Capability { available: true, .. }) => None,
            Ok(Capability { reason: Some(reason), .. }) => Some(reason.code()),
            _ => Some("driver_unavailable"),
        };
        self.capability = Some((Instant::now(), reason));
        reason
    }

    pub(crate) fn displays(&mut self) -> Vec<Display> {
        self.reap();
        self.displays.iter().map(|entry| entry.display).collect()
    }

    fn reap(&mut self) {
        self.displays
            .retain_mut(|entry| matches!(entry.helper.child.try_wait(), Ok(None)));
    }

    pub(crate) fn contains(&mut self, id: u32) -> bool {
        self.reap();
        self.displays.iter().any(|entry| entry.display.id == id)
    }

    pub(crate) fn session_ids(&mut self, session: &Arc<AtomicBool>) -> Vec<u32> {
        self.reap();
        self.displays
            .iter()
            .filter(|entry| {
                entry
                    .session
                    .as_ref()
                    .is_some_and(|owner| Arc::ptr_eq(owner, session))
            })
            .map(|entry| entry.display.id)
            .collect()
    }

    pub(crate) fn session_supports_resize(&mut self, id: u32, session: &Arc<AtomicBool>) -> bool {
        self.reap();
        self.displays.iter().any(|entry| {
            entry.display.id == id
                && entry.multi_mode
                && entry
                    .session
                    .as_ref()
                    .is_some_and(|owner| Arc::ptr_eq(owner, session))
        })
    }

    pub(crate) fn record_session_size(
        &mut self,
        id: u32,
        session: &Arc<AtomicBool>,
        width: u32,
        height: u32,
    ) {
        if let Some(entry) = self.displays.iter_mut().find(|entry| {
            entry.display.id == id
                && entry
                    .session
                    .as_ref()
                    .is_some_and(|owner| Arc::ptr_eq(owner, session))
        }) {
            entry.display.width = width;
            entry.display.height = height;
        }
    }

    pub(crate) fn creation_capability(
        &mut self,
        physical_capture: bool,
    ) -> (Option<usize>, &'static str) {
        self.reap();
        if let Some(reason) = self.unavailable_reason() {
            (None, reason)
        } else if !physical_capture {
            (None, "physical_capture_required")
        } else if self.displays.len() >= CAPACITY {
            (None, "limit_reached")
        } else {
            (Some(self.displays.len()), "available")
        }
    }

    pub(crate) fn create(&mut self, width: u32, height: u32, fps: u32) -> CommandResult<()> {
        self.create_owned(width, height, fps, None).map(|_| ())
    }

    pub(crate) fn create_session(
        &mut self,
        width: u32,
        height: u32,
        fps: u32,
        session: Arc<AtomicBool>,
    ) -> CommandResult<u32> {
        let (width, height) = if supported_dimensions(width, height) {
            (width, height)
        } else {
            (1920, 1080)
        };
        self.create_owned(width, height, fps.clamp(24, 240), Some(session))
    }

    fn create_owned(
        &mut self,
        width: u32,
        height: u32,
        fps: u32,
        session: Option<Arc<AtomicBool>>,
    ) -> CommandResult<u32> {
        if !supported_dimensions(width, height) || !(24..=240).contains(&fps) {
            return Err("invalid_display_mode");
        }
        let existing = self.displays();
        if existing.len() >= CAPACITY {
            return Err("virtual_display_limit");
        }
        if !self.available() {
            return Err("virtual_displays_unavailable");
        }
        let helper = self.helper.as_ref().expect("Available helper");
        let multi = session
            .is_some()
            .then(|| create(helper, "--create-multi", width, height, fps).ok())
            .flatten();
        let multi_mode = multi.is_some();
        let (id, process) = match multi {
            Some(ready) => ready,
            None => create(helper, "--create", width, height, fps)
                .map_err(|_| "virtual_display_failed")?,
        };
        if existing.iter().any(|display| display.id == id) {
            return Err("virtual_display_failed");
        }
        self.displays.push(Owned {
            display: Display {
                id,
                width,
                height,
                fps,
            },
            helper: process,
            session,
            multi_mode,
        });
        Ok(id)
    }

    pub(crate) fn remove(&mut self, id: u32) -> CommandResult<()> {
        self.reap();
        let index = self
            .displays
            .iter()
            .position(|entry| entry.display.id == id)
            .ok_or("virtual_display_not_found")?;
        self.displays.remove(index);
        Ok(())
    }

    pub(crate) fn clear_session(&mut self, session: &Arc<AtomicBool>) {
        self.displays.retain(|entry| {
            entry
                .session
                .as_ref()
                .is_none_or(|owner| !Arc::ptr_eq(owner, session))
        });
    }

    pub(crate) fn clear(&mut self) {
        self.displays.clear();
    }
}

fn supported_dimensions(width: u32, height: u32) -> bool {
    (320..=3840).contains(&width)
        && width % 2 == 0
        && (240..=2160).contains(&height)
        && height % 2 == 0
}

struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Helper {
    fn launch(path: &Path, arguments: &[&str], hold: bool) -> io::Result<Self> {
        let mut child = Command::new(path)
            .args(arguments)
            .stdin(if hold { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take();
        Ok(Self { child, stdin })
    }

    fn read(&mut self, deadline: Instant, stop_at_line: bool) -> io::Result<Vec<u8>> {
        let mut stdout = self.child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
        set_nonblocking(stdout.as_raw_fd())?;
        let mut output = Vec::with_capacity(RESPONSE_LIMIT);
        let mut bytes = [0; RESPONSE_LIMIT + 1];
        loop {
            if Instant::now() >= deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            let capacity = bytes.len().min(RESPONSE_LIMIT + 1 - output.len());
            match stdout.read(&mut bytes[..capacity]) {
                Ok(0) => return Ok(output),
                Ok(count) => {
                    output.extend_from_slice(&bytes[..count]);
                    if output.len() > RESPONSE_LIMIT {
                        return Err(ErrorKind::InvalidData.into());
                    }
                    if stop_at_line && output.contains(&b'\n') {
                        return Ok(output);
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(error) if error.kind() == ErrorKind::Interrupted => (),
                Err(error) => return Err(error),
            }
        }
    }

    fn wait_success(&mut self, deadline: Instant) -> io::Result<()> {
        loop {
            match self.child.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(_) => return Err(io::Error::other("virtual display helper failed")),
                None if Instant::now() >= deadline => return Err(ErrorKind::TimedOut.into()),
                None => thread::sleep(POLL),
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.stdin.take();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check(path: &Path) -> io::Result<Capability> {
    let mut helper = Helper::launch(path, &["--check"], false)?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let output = helper.read(deadline, false)?;
    helper.wait_success(deadline)?;
    Ok(serde_json::from_slice(&output)?)
}

fn create(
    path: &Path,
    action: &str,
    width: u32,
    height: u32,
    fps: u32,
) -> io::Result<(u32, Helper)> {
    let mut helper = Helper::launch(
        path,
        &[
            action,
            &width.to_string(),
            &height.to_string(),
            &fps.to_string(),
        ],
        true,
    )?;
    let output = helper.read(Instant::now() + CREATE_TIMEOUT, true)?;
    let id = std::str::from_utf8(&output)
        .ok()
        .and_then(|line| line.strip_prefix("READY ")?.strip_suffix('\n'))
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|id| id.parse::<u32>().ok())
        .filter(|id| *id != 0)
        .ok_or(ErrorKind::InvalidData)?;
    if helper.child.try_wait()?.is_some() {
        return Err(ErrorKind::BrokenPipe.into());
    }
    Ok((id, helper))
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn reports_locked_or_unavailable_preview_without_enabling_creation() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("PiuLinkVirtualDisplay");
        for (json, expected) in [
            (r#"{"available":false,"reason":"desktop_locked"}"#, "desktop_locked"),
            (r#"{"available":false,"reason":"desktop_unavailable"}"#, "desktop_unavailable"),
            (r#"{"available":false,"reason":"virtual_display_unsupported"}"#, "virtual_display_unsupported"),
            (r#"{"available":false}"#, "driver_unavailable"),
        ] {
            fs::write(&helper, format!("#!/bin/sh\nprintf '%s\\n' '{json}'\n")).unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
            let mut displays = VirtualDisplays::new(&root.path().join("PiuLinkCapture"), true);
            assert_eq!(displays.creation_capability(true), (None, expected));
            assert_eq!(displays.create(1920, 1080, 60), Err("virtual_displays_unavailable"));
        }
    }

    pub(crate) fn fixture(root: &Path, enabled: bool) -> VirtualDisplays {
        let helper = root.join("PiuLinkVirtualDisplay");
        fs::write(
            &helper,
            concat!(
                "#!/bin/sh\n",
                "case \"$1\" in\n",
                "--check) printf '%s\\n' '{\"available\":true}';;\n",
                "--create) printf 'READY %s\\n' \"$2\"; IFS= read -r ignored; ",
                "printf 'released' > \"${0%/*}/released-$2\";;\n",
                "*) exit 1;;\nesac\n",
            ),
        )
        .unwrap();
        fs::set_permissions(helper, fs::Permissions::from_mode(0o700)).unwrap();
        VirtualDisplays::new(&root.join("PiuLinkCapture"), enabled)
    }

    #[test]
    fn lifecycle_is_local_opt_in_bounded_and_releases_only_owned_displays() {
        let root = tempfile::tempdir().unwrap();
        let mut disabled = fixture(root.path(), false);
        assert!(!disabled.available());
        assert_eq!(
            disabled.create(1280, 720, 60),
            Err("virtual_displays_unavailable")
        );
        let mut displays = fixture(root.path(), true);
        assert!(displays.available());
        for (w, h, fps) in [
            (1281, 720, 60),
            (1280, 721, 60),
            (1280, 720, 241),
            (1280, 720, 10),
        ] {
            assert_eq!(displays.create(w, h, fps), Err("invalid_display_mode"));
        }
        for width in [1280, 1360, 1440, 1920] {
            displays.create(width, 720, 60).unwrap();
        }
        assert_eq!(
            displays.create(2560, 1440, 60),
            Err("virtual_display_limit")
        );
        assert_eq!(
            displays.displays()[0],
            Display {
                id: 1280,
                width: 1280,
                height: 720,
                fps: 60
            }
        );
        assert_eq!(displays.remove(33), Err("virtual_display_not_found"));
        assert!(!root.path().join("released-1280").exists());
        displays.remove(1280).unwrap();
        assert!(!displays.displays().iter().any(|display| display.id == 1280));
        assert!(root.path().join("released-1280").is_file());
        drop(displays);
        for width in [1360, 1440, 1920] {
            assert!(root.path().join(format!("released-{width}")).is_file());
        }
    }

    #[test]
    fn session_release_preserves_local_outputs_and_another_instances_ownership() {
        let root = tempfile::tempdir().unwrap();
        let mut displays = fixture(root.path(), true);
        let session = Arc::new(AtomicBool::new(false));
        let next_session = Arc::new(AtomicBool::new(false));
        displays.create(1280, 720, 60).unwrap();
        assert_eq!(displays.creation_capability(true), (Some(1), "available"));
        assert_eq!(
            displays.creation_capability(false),
            (None, "physical_capture_required")
        );
        let remote = displays
            .create_session(1360, 720, 60, session.clone())
            .unwrap();
        let next = displays
            .create_session(1440, 720, 60, next_session.clone())
            .unwrap();
        assert_eq!(displays.session_ids(&session), [remote]);
        assert_eq!(displays.session_ids(&next_session), [next]);
        assert!(displays
            .session_ids(&Arc::new(AtomicBool::new(false)))
            .is_empty());
        displays.clear_session(&session);
        assert!(!displays.contains(remote));
        assert!(displays.contains(next) && displays.contains(1280));
        assert!(root.path().join(format!("released-{remote}")).is_file());
        assert!(!root.path().join(format!("released-{next}")).exists());
        assert!(!root.path().join("released-1280").exists());
    }

    #[test]
    fn verified_multi_mode_is_bound_to_its_session_with_single_mode_fallback() {
        let root = tempfile::tempdir().unwrap();
        let mut displays = fixture(root.path(), true);
        let helper = root.path().join("PiuLinkVirtualDisplay");
        let original = fs::read_to_string(&helper).unwrap();
        let script = original.replace(
            "--create)",
            "--create-multi) [ \"$2\" = 1280 ] || exit 1; printf 'READY %s\\n' \"$2\"; IFS= read -r ignored;;\n--create)",
        );
        fs::write(&helper, script).unwrap();
        let session = Arc::new(AtomicBool::new(false));
        let other = Arc::new(AtomicBool::new(false));
        displays.create(1024, 768, 60).unwrap();
        let multi = displays
            .create_session(1280, 720, 60, session.clone())
            .unwrap();
        let fallback = displays
            .create_session(1360, 720, 60, session.clone())
            .unwrap();
        assert!(displays.session_supports_resize(multi, &session));
        assert!(!displays.session_supports_resize(multi, &other));
        assert!(!displays.session_supports_resize(fallback, &session));
        assert!(!displays.session_supports_resize(1024, &session));
        assert_eq!(displays.session_ids(&session), [multi, fallback]);
    }

    #[test]
    fn duplicate_or_invalid_helper_output_cannot_register_a_display() {
        let root = tempfile::tempdir().unwrap();
        let mut displays = fixture(root.path(), true);
        displays.create(1280, 720, 60).unwrap();
        assert_eq!(
            displays.create(1280, 720, 60),
            Err("virtual_display_failed")
        );
        assert_eq!(displays.displays().len(), 1);

        let helper = root.path().join("PiuLinkVirtualDisplay");
        for response in [
            "READY +2\\n",
            "READY 0\\n",
            "READY 4294967297\\n",
            "READY 2\\nexcess",
        ] {
            fs::write(
                &helper,
                format!("#!/bin/sh\nprintf '{response}'\nIFS= read -r ignored\n"),
            )
            .unwrap();
            assert!(create(&helper, "--create", 1280, 720, 60).is_err());
        }
    }
}
