use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const PROBE_TIMEOUT: Duration = Duration::from_millis(1200);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(600);
const READ_INTERVAL: Duration = Duration::from_millis(25);
const RESPONSE_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DisplayKind {
    Physical,
    Virtual,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeMode {
    id: i32,
    width: u32,
    height: u32,
    pixel_width: u32,
    pixel_height: u32,
    refresh_rate: Option<f64>,
}

impl NativeMode {
    fn valid(self) -> bool {
        [self.width, self.height, self.pixel_width, self.pixel_height]
            .into_iter()
            .all(|size| (100..=99_999).contains(&size))
            && self
                .refresh_rate
                .is_none_or(|rate| (1.0..=240.0).contains(&rate))
    }

    fn wire_mode(self) -> DesktopMode {
        DesktopMode {
            width: self.width,
            height: self.height,
            fps: self.refresh_rate.map_or(0, |rate| rate.round() as u32),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct DesktopMode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Serialize)]
pub(crate) struct CaptureDesktop {
    pub key: String,
    pub current: DesktopMode,
    pub modes: Vec<DesktopMode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Inventory {
    display_id: u32,
    current: NativeMode,
    modes: Vec<NativeMode>,
}

impl Inventory {
    pub(crate) fn read(path: &Path, id: u32) -> Option<Self> {
        let process = Helper::start(path, &["--display-modes", &id.to_string()], false).ok()?;
        let deadline = Instant::now() + PROBE_TIMEOUT;
        let value: Self = process.response(deadline, None).ok()?;
        let result = (value.display_id == id
            && value.current.valid()
            && value.modes.len() <= 512
            && value.modes.iter().all(|mode| mode.valid())
            && value.modes.iter().any(|mode| *mode == value.current))
        .then_some(value);
        // The query helper is one-shot; require a successful exit after its reply.
        process.success(deadline).then_some(result).flatten()
    }

    pub(crate) fn describe(&self, key: String) -> Option<CaptureDesktop> {
        let current = self.current.wire_mode();
        let mut modes: Vec<_> = self.available_modes().map(NativeMode::wire_mode).collect();
        modes.push(current);
        modes.sort_unstable_by_key(|mode| (mode.width, mode.height, mode.fps));
        modes.dedup();
        modes
            .iter()
            .any(|mode| *mode != current)
            .then_some(CaptureDesktop {
                key,
                current,
                modes,
            })
    }

    pub(crate) fn select(
        &self,
        width: u32,
        height: u32,
        kind: DisplayKind,
    ) -> Option<DesktopChange> {
        let target = self
            .available_modes()
            .filter(|mode| mode.width == width && mode.height == height)
            .min_by_key(|mode| {
                let ratio = |a, b| u64::from(a) * u64::from(b);
                let same_scale = ratio(self.current.pixel_width, mode.width)
                    == ratio(mode.pixel_width, self.current.width)
                    && ratio(self.current.pixel_height, mode.height)
                        == ratio(mode.pixel_height, self.current.height);
                (*mode != self.current, !same_scale, mode.id)
            })?;
        // The native mode ID is the compare-and-swap value sent to Quartz.
        if self
            .modes
            .iter()
            .any(|mode| mode.id == target.id && *mode != target)
        {
            return None;
        }
        Some(DesktopChange {
            display: self.display_id,
            kind,
            previous: self.current,
            target,
        })
    }

    fn available_modes(&self) -> impl Iterator<Item = NativeMode> + '_ {
        self.modes.iter().copied().filter(|mode| {
            (match (mode.refresh_rate, self.current.refresh_rate) {
                (Some(rate), Some(current)) => {
                    (rate - current).abs() < 0.001 && rate.round() == current.round()
                }
                (None, None) => true,
                _ => false,
            }) && (320..=8192).contains(&mode.width)
                && mode.width % 2 == 0
                && (240..=8192).contains(&mode.height)
                && mode.height % 2 == 0
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DesktopChange {
    pub display: u32,
    kind: DisplayKind,
    previous: NativeMode,
    target: NativeMode,
}

impl DesktopChange {
    pub(crate) fn target_fps(self) -> u32 {
        self.target.wire_mode().fps
    }

    pub(crate) fn changes_display(self) -> bool {
        self.previous != self.target
    }

    pub(crate) fn reversed(self) -> Self {
        Self {
            display: self.display,
            kind: self.kind,
            previous: self.target,
            target: self.previous,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    OutputsChanged,
    OutputProtected,
    Unavailable,
    RestorePending,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Reply {
    Ready {
        #[serde(rename = "displayId")]
        display_id: u32,
        previous: NativeMode,
        current: NativeMode,
    },
    Error {
        error: String,
    },
}

#[derive(Default)]
pub(crate) struct Leases {
    physical: Option<Lease>,
    virtual_output: Option<Lease>,
}

impl Leases {
    fn for_kind(&mut self, kind: DisplayKind) -> &mut Option<Lease> {
        match kind {
            DisplayKind::Physical => &mut self.physical,
            DisplayKind::Virtual => &mut self.virtual_output,
        }
    }

    pub(crate) fn apply(
        &mut self,
        path: &Path,
        change: DesktopChange,
        deadline: Instant,
        stop: &AtomicBool,
    ) -> Result<(), Error> {
        let lease = self.for_kind(change.kind);
        if lease.is_none() {
            *lease = Some(Lease::open(path)?);
        }
        let result = lease.as_mut().unwrap().apply(change, deadline, Some(stop));
        if result == Err(Error::RestorePending) {
            lease.take();
        }
        result
    }

    pub(crate) fn restore(
        &mut self,
        change: DesktopChange,
        deadline: Instant,
    ) -> Result<(), Error> {
        let lease = self.for_kind(change.kind);
        if lease
            .as_mut()
            .is_some_and(|lease| lease.apply(change.reversed(), deadline, None).is_ok())
        {
            return Ok(());
        }
        lease.take();
        Err(Error::RestorePending)
    }
}

struct Lease(Helper);

impl Lease {
    fn open(path: &Path) -> Result<Self, Error> {
        Helper::start(path, &["--display-mode-command"], true)
            .map(Self)
            .map_err(|_| Error::Unavailable)
    }

    fn apply(
        &mut self,
        change: DesktopChange,
        deadline: Instant,
        stop: Option<&AtomicBool>,
    ) -> Result<(), Error> {
        if Instant::now() >= deadline || stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(Error::Unavailable);
        }
        let send = self.0.stdin.as_mut().ok_or(Error::RestorePending)?;
        // The fixed fields keep every request well below the pipe capacity.
        writeln!(
            send,
            "{{\"displayId\":{},\"expectedCurrentId\":{},\"modeId\":{}}}",
            change.display, change.previous.id, change.target.id
        )
        .map_err(|_| Error::RestorePending)?;
        match self
            .0
            .response(deadline, stop)
            .map_err(|_| Error::RestorePending)?
        {
            Reply::Ready {
                display_id,
                previous,
                current,
            } if display_id == change.display
                && previous == change.previous
                && current == change.target =>
            {
                Ok(())
            }
            Reply::Error { error } => Err(match error.as_str() {
                "outputs_changed" => Error::OutputsChanged,
                "output_protected" => Error::OutputProtected,
                "display_mode_unavailable" => Error::Unavailable,
                _ => Error::RestorePending,
            }),
            _ => Err(Error::RestorePending),
        }
    }
}

struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: mpsc::Receiver<Vec<u8>>,
}

impl Helper {
    fn start(path: &Path, args: &[&str], hold: bool) -> io::Result<Self> {
        let mut child = Command::new(path)
            .args(args)
            .stdin(if hold { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().expect("piped display mode stdout"));
        let (sender, replies) = mpsc::sync_channel(1);
        thread::spawn(move || loop {
            let mut line = Vec::new();
            let result = stdout
                .by_ref()
                .take(RESPONSE_LIMIT as u64 + 1)
                .read_until(b'\n', &mut line);
            if result.is_err()
                || !line.ends_with(b"\n")
                || line.len() > RESPONSE_LIMIT
                || sender.send(line).is_err()
            {
                break;
            }
        });
        Ok(Self {
            child,
            stdin,
            replies,
        })
    }

    fn response<T: serde::de::DeserializeOwned>(
        &self,
        deadline: Instant,
        stop: Option<&AtomicBool>,
    ) -> io::Result<T> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.replies.recv_timeout(remaining.min(READ_INTERVAL)) {
                Ok(line) => return serde_json::from_slice(&line).map_err(io::Error::other),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::BrokenPipe.into())
                }
            }
        }
    }

    fn success(mut self, deadline: Instant) -> bool {
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) => thread::sleep(READ_INTERVAL),
                Err(_) => break,
            }
        }
        false
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // The capture helper's app-only Quartz configuration follows this process.
        self.stdin.take();
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(READ_INTERVAL),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn mode(id: i32, width: u32, height: u32, scale: u32, refresh_rate: Option<f64>) -> NativeMode {
        NativeMode {
            id,
            width,
            height,
            pixel_width: width * scale,
            pixel_height: height * scale,
            refresh_rate,
        }
    }

    #[test]
    fn selects_logical_geometry_at_the_same_refresh_and_prefers_matching_hidpi_scale() {
        let original = mode(1, 1280, 720, 2, Some(59.94));
        let desired = mode(3, 1600, 900, 2, Some(59.94));
        let inventory = Inventory {
            display_id: 7,
            current: original,
            modes: vec![
                original,
                mode(2, 1600, 900, 1, Some(59.94)),
                desired,
                mode(4, 1920, 1080, 1, Some(60.0)),
                mode(5, 1920, 1080, 2, None),
            ],
        };
        assert_eq!(
            inventory
                .select(1600, 900, DisplayKind::Physical)
                .unwrap()
                .target,
            desired
        );
        assert!(inventory
            .select(1920, 1080, DisplayKind::Physical)
            .is_none());
        let desktop = inventory.describe("test".into()).unwrap();
        assert_eq!(
            desktop.current,
            DesktopMode {
                width: 1280,
                height: 720,
                fps: 60
            }
        );
        assert_eq!(desktop.modes.len(), 2);
        assert_eq!(
            desktop.modes[1],
            DesktopMode {
                width: 1600,
                height: 900,
                fps: 60
            }
        );
    }

    #[test]
    fn offers_only_system_managed_modes_when_refresh_is_unreported() {
        let original = mode(1, 1280, 720, 2, None);
        let desired = mode(2, 1600, 900, 2, None);
        let inventory = Inventory {
            display_id: 7,
            current: original,
            modes: vec![original, desired, mode(3, 1920, 1080, 2, Some(60.0))],
        };
        let desktop = inventory.describe("test".into()).unwrap();
        assert!(desktop.modes.iter().all(|mode| mode.fps == 0));
        assert_eq!(
            inventory
                .select(1600, 900, DisplayKind::Physical)
                .unwrap()
                .target,
            desired
        );
        assert!(inventory
            .select(1920, 1080, DisplayKind::Physical)
            .is_none());
    }

    #[test]
    fn virtual_helper_restore_failure_leaves_the_physical_helper_running() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("fixture");
        let ready = serde_json::json!({
            "status": "ready", "displayId": 7,
            "previous": {"id":1,"width":1280,"height":720,"pixelWidth":1280,"pixelHeight":720,"refreshRate":60},
            "current": {"id":2,"width":1600,"height":900,"pixelWidth":1600,"pixelHeight":900,"refreshRate":60},
        });
        fs::write(
            &helper,
            format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"displayId":7,'*) printf '%s\n' '{ready}';;
    *) printf '%s\n' '{{"status":"error","error":"output_restore_pending"}}'; exit 0;;
  esac
done
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let original = mode(1, 1280, 720, 1, Some(60.0));
        let target = mode(2, 1600, 900, 1, Some(60.0));
        let physical = DesktopChange {
            display: 7,
            kind: DisplayKind::Physical,
            previous: original,
            target,
        };
        let virtual_output = DesktopChange {
            display: 8,
            kind: DisplayKind::Virtual,
            ..physical
        };
        let mut leases = Leases::default();
        let stop = AtomicBool::new(false);
        let deadline = || Instant::now() + Duration::from_secs(2);
        leases.apply(&helper, physical, deadline(), &stop).unwrap();
        let physical_pid = leases.physical.as_ref().unwrap().0.child.id();
        assert_eq!(
            leases.apply(&helper, virtual_output, deadline(), &stop),
            Err(Error::RestorePending)
        );
        assert!(leases.virtual_output.is_none());
        let physical_lease = leases.physical.as_mut().unwrap();
        assert_eq!(physical_lease.0.child.id(), physical_pid);
        assert!(physical_lease.0.child.try_wait().unwrap().is_none());
    }
}
