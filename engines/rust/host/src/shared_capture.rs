use anyhow::{ensure, Context, Result};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex, RwLock, RwLockReadGuard, TryLockError, Weak},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) struct Output {
    pub method: &'static str,
    pub index: u32,
    pub monitor: usize,
}

#[derive(Default)]
pub(crate) struct CaptureFeeds {
    publishers: Mutex<HashMap<Output, Weak<Publisher>>>,
    display_generation: RwLock<u64>,
}

impl CaptureFeeds {
    /// Holding the read guard pins the display generation during capture work.
    pub(crate) fn try_display_generation(&self) -> Result<Option<RwLockReadGuard<'_, u64>>> {
        match self.display_generation.try_read() {
            Ok(generation) => Ok(Some(generation)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(_)) => {
                anyhow::bail!("shared capture display generation failed")
            }
        }
    }

    /// A changed display invalidates existing publishers before readers can resume.
    pub(crate) fn reconfigure<T>(&self, operation: impl FnOnce() -> (T, bool)) -> T {
        let mut generation = self.display_generation.write().unwrap();
        let (result, changed) = operation();
        if changed {
            self.publishers.lock().unwrap().clear();
            *generation = generation.wrapping_add(1);
        }
        result
    }

    pub(crate) fn acquire(
        &self,
        helper: &Path,
        output: Output,
        cursor: bool,
        wake: bool,
        deadline: Instant,
    ) -> Result<Arc<Publisher>> {
        let mut feeds = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "shared capture startup expired");
            match self.publishers.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::WouldBlock) => {
                    thread::sleep(Duration::from_millis(5).min(remaining));
                }
                Err(TryLockError::Poisoned(_)) => anyhow::bail!("shared capture registry failed"),
            }
        };
        if let Some(publisher) = feeds.get(&output).and_then(Weak::upgrade) {
            if publisher.running()? {
                return Ok(publisher);
            }
        }
        feeds.retain(|_, feed| feed.strong_count() != 0);
        let publisher = Arc::new(Publisher::start(helper, output, cursor, wake, deadline)?);
        feeds.insert(output, Arc::downgrade(&publisher));
        Ok(publisher)
    }
}

pub(crate) struct Publisher {
    child: Mutex<Child>,
    token: String,
}

impl Publisher {
    fn start(helper: &Path, output: Output, cursor: bool, wake: bool, deadline: Instant) -> Result<Self> {
        ensure!(Instant::now() < deadline, "shared capture startup expired");
        let child = Command::new(helper)
            .args([
                "--publish-capture",
                output.method,
                &output.index.to_string(),
                &output.monitor.to_string(),
            ])
            .creation_flags(0x08000000)
            .env("PIULINK_CAPTURE_CURSOR", if cursor { "1" } else { "0" })
            .env("PIULINK_CAPTURE_WAKE", if wake { "1" } else { "0" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting shared desktop capture")?;
        let mut publisher = Self { child: Mutex::new(child), token: String::new() };
        let child = publisher.child.get_mut().unwrap();
        let pid = child.id();
        let stdout = child.stdout.take().context("missing capture publisher reply")?;
        let (send, ready) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut line = String::new();
            let result = (|| {
                BufReader::new(stdout.take(128)).read_line(&mut line)?;
                ensure!(line.ends_with('\n'), "capture publisher did not produce handles");
                let mut handles = line.split_ascii_whitespace();
                for _ in 0..4 {
                    let handle = handles.next().context("missing capture publisher handle")?.parse::<usize>()?;
                    ensure!(handle != 0 && handle != usize::MAX, "invalid capture publisher handle");
                }
                ensure!(handles.next().is_none(), "unexpected capture publisher handle");
                Ok::<_, anyhow::Error>(line.trim().to_owned())
            })();
            let _ = send.send(result);
        });
        let handles = ready
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .context("shared capture startup")??;
        publisher.token = format!("{pid} {handles}");
        Ok(publisher)
    }

    fn running(&self) -> Result<bool> {
        Ok(self.child.lock().unwrap().try_wait()?.is_none())
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    pub(crate) fn set_cursor(&self, visible: bool) {
        if let Some(pipe) = self.child.lock().unwrap().stdin.as_mut() {
            let _ = writeln!(pipe, "cursor {}", u8::from(visible));
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        stop_worker(self.child.get_mut().unwrap());
    }
}

pub(crate) fn stop_worker(child: &mut Child) {
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_millis(150);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_for_another_publisher_counts_against_the_deadline() {
        let feeds = CaptureFeeds::default();
        let locked = feeds.publishers.lock().unwrap();
        let result = feeds.acquire(
            Path::new("unused.exe"),
            Output { method: "ddx", index: 0, monitor: 1 },
            true,
            false,
            Instant::now() + Duration::from_millis(10),
        );
        assert!(matches!(result, Err(error) if error.to_string() == "shared capture startup expired"));
        assert!(locked.is_empty());
    }

    #[test]
    fn display_reconfiguration_excludes_readers_and_only_invalidates_on_change() {
        let feeds = CaptureFeeds::default();
        let output = Output { method: "ddx", index: 0, monitor: 1 };
        feeds.publishers.lock().unwrap().insert(output, Weak::new());

        assert_eq!(feeds.reconfigure(|| ("unchanged", false)), "unchanged");
        assert_eq!(*feeds.try_display_generation().unwrap().unwrap(), 0);
        assert!(feeds.publishers.lock().unwrap().contains_key(&output));

        let feeds = &feeds;
        thread::scope(|scope| {
            let (send, received) = mpsc::channel();
            let blocked = feeds.reconfigure(|| {
                scope.spawn(move || {
                    let blocked = feeds
                        .try_display_generation()
                        .map(|generation| generation.is_none());
                    let _ = send.send(blocked);
                });
                (received.recv_timeout(Duration::from_secs(1)), true)
            });
            assert!(blocked.unwrap().unwrap());
        });

        assert_eq!(*feeds.try_display_generation().unwrap().unwrap(), 1);
        assert!(feeds.publishers.lock().unwrap().is_empty());
    }
}
