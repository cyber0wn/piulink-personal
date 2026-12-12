use super::hdr_windows::{active_target_by_monitor_path, ActiveTarget};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

const SCHEMA: u32 = 1;

pub(crate) struct HdrLease {
    recovery: Recovery,
    generation: String,
    targets: Vec<ActiveTarget>,
    desired: bool,
}

impl HdrLease {
    pub(crate) fn apply(targets: Vec<ActiveTarget>, desired: bool) -> Result<Option<Self>> {
        if targets.is_empty() {
            return Ok(None);
        }
        Self::apply_with(
            Recovery::lock(Recovery::path()?)?,
            targets,
            desired,
            &WindowsHdr,
        )
    }

    pub(crate) fn still_applied(&self) -> bool {
        self.still_applied_with(&WindowsHdr)
    }

    pub(crate) fn restore(self) -> Result<()> {
        self.recovery.restore(Some(&self.generation), &WindowsHdr)
    }

    pub(crate) fn recover_pending() -> Result<()> {
        let path = Recovery::path()?;
        if path.try_exists()? {
            Recovery::lock(path)?.restore(None, &WindowsHdr)?;
        }
        Ok(())
    }

    fn still_applied_with(&self, devices: &impl Display) -> bool {
        let owns_record = self
            .recovery
            .read()
            .is_ok_and(|record| record.is_some_and(|record| record.generation == self.generation));
        owns_record
            && self.targets.iter().all(|target| {
                devices
                    .state(target)
                    .is_ok_and(|state| state == Some(self.desired))
            })
    }

    fn apply_with(
        recovery: Recovery,
        targets: Vec<ActiveTarget>,
        desired: bool,
        devices: &impl Display,
    ) -> Result<Option<Self>> {
        recovery.restore(None, devices)?;
        let mut identities = HashSet::new();
        let mut baseline = Vec::with_capacity(targets.len());
        for target in targets {
            ensure!(
                !target.monitor_path.is_empty()
                    && identities.insert(target.monitor_path.to_ascii_lowercase()),
                "ambiguous HDR monitor identity"
            );
            let state = devices.state(&target)?;
            baseline.push((target, state));
        }
        let (changes, entries): (Vec<_>, Vec<_>) = baseline
            .iter()
            .filter_map(|(target, current)| {
                current
                    .filter(|&original| original != desired)
                    .map(|original| (target, Entry::new(target, original, desired)))
            })
            .unzip();
        if changes.is_empty() {
            return Ok(None);
        }

        let mut record = Journal {
            schema: SCHEMA,
            generation: uuid::Uuid::new_v4().to_string(),
            entries,
        };
        if let Some(deferred) = recovery.read()? {
            ensure!(deferred.entries.iter().all(|entry| !identities.contains(&entry.monitor_path.to_ascii_lowercase())),
                "a selected HDR display still requires recovery");
            // Keep unplugged targets in the durable journal through this lease.
            record.entries.extend(deferred.entries);
        }
        recovery.record(&record)?;
        let apply = (|| {
            for (target, original) in &baseline {
                ensure!(
                    devices.state(target)? == *original,
                    "a display HDR baseline changed during preparation"
                );
            }
            for (index, target) in changes.into_iter().enumerate() {
                let original = record.entries[index].original;
                let (entered_setter, result) = devices.set(target, original, desired, || {
                    record.entries[index].attempted = true;
                    recovery.record(&record)
                });
                if !entered_setter && record.entries[index].attempted {
                    record.entries[index].attempted = false;
                    // The final comparison may reject the operation after
                    // publishing the marker. Withdraw it before recovering
                    // any previously changed targets.
                    recovery.record(&record)?;
                }
                result?;
                ensure!(
                    entered_setter,
                    "the HDR setting did not enter the Windows setter"
                );
            }
            for (target, original) in &baseline {
                if original.is_some() {
                    ensure!(
                        devices.state(target)? == Some(desired),
                        "a display HDR setting changed before the lease completed"
                    );
                }
            }
            Ok::<(), anyhow::Error>(())
        })();
        if let Err(error) = apply {
            return match recovery.restore_record(record, devices, true) {
                Ok(()) => Err(error),
                Err(recovery_error) => {
                    Err(error.context(format!("HDR rollback remains pending: {recovery_error:#}")))
                }
            };
        }
        Ok(Some(Self {
            recovery,
            generation: record.generation,
            targets: baseline
                .into_iter()
                .filter_map(|(target, state)| state.map(|_| target))
                .collect(),
            desired,
        }))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    schema: u32,
    generation: String,
    entries: Vec<Entry>,
}

impl Journal {
    fn validate(&self) -> Result<()> {
        ensure!(self.schema == SCHEMA, "unsupported HDR recovery schema");
        uuid::Uuid::parse_str(&self.generation).context("invalid HDR recovery generation")?;
        let mut seen = HashSet::new();
        for entry in &self.entries {
            ensure!(
                !entry.monitor_path.is_empty()
                    && seen.insert(entry.monitor_path.to_ascii_lowercase())
                    && entry.original != entry.desired,
                "invalid HDR recovery target"
            );
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    monitor_path: String,
    source_name: String,
    source: [u32; 3],
    target: [u32; 3],
    original: bool,
    desired: bool,
    attempted: bool,
}

impl Entry {
    fn new(target: &ActiveTarget, original: bool, desired: bool) -> Self {
        Self {
            monitor_path: target.monitor_path.clone(),
            source_name: target.source_name.clone(),
            source: target.source,
            target: target.target,
            original,
            desired,
            attempted: false,
        }
    }

    fn restore(&self, devices: &impl Display) -> Result<bool> {
        // CCD IDs and source names can change across restarts. Only rebind
        // through the unique saved monitor interface path.
        let Some(target) = devices.find(&self.monitor_path)? else { return Ok(false); };
        ensure!(
            target.monitor_path.eq_ignore_ascii_case(&self.monitor_path),
            "the recorded HDR display was replaced"
        );
        let current = devices
            .state(&target)?
            .context("the recorded display no longer reports HDR support")?;
        if current == self.desired {
            devices
                .set(&target, self.desired, self.original, || Ok(()))
                .1?;
        }
        Ok(true)
    }
}

struct Recovery {
    _lock: fs::File,
    path: PathBuf,
}

impl Recovery {
    fn path() -> Result<PathBuf> {
        Ok(
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LocalAppData")?)
                .join("PiuLink")
                .join("DisplayRecovery")
                .join("hdr.json"),
        )
    }

    fn lock(path: PathBuf) -> Result<Self> {
        let directory = path.parent().context("missing HDR recovery directory")?;
        fs::create_dir_all(directory)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("hdr.lock"))?;
        FileExt::try_lock_exclusive(&lock).context("display HDR is owned by another Host")?;
        Ok(Self { _lock: lock, path })
    }

    fn read(&self) -> Result<Option<Journal>> {
        let file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let journal: Journal =
            serde_json::from_reader(file).context("reading HDR recovery record")?;
        journal.validate()?;
        Ok(Some(journal))
    }

    fn record(&self, journal: &Journal) -> Result<()> {
        let mut staged = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut staged, journal)?;
        staged.flush()?;
        staged.as_file().sync_all()?;
        let staged = staged.into_temp_path();
        ensure_rename(&staged, &self.path)
    }

    fn restore(&self, owner: Option<&str>, devices: &impl Display) -> Result<()> {
        let Some(record) = self.read()? else {
            ensure!(owner.is_none(), "the active HDR recovery record is missing");
            return Ok(());
        };
        ensure!(
            owner.is_none_or(|expected| expected == record.generation),
            "the active HDR recovery generation changed"
        );
        self.restore_record(record, devices, owner.is_none())
    }

    fn restore_record(&self, mut record: Journal, devices: &impl Display, defer_missing: bool) -> Result<()> {
        let mut unresolved = Vec::new();
        let mut failure = None;
        for entry in record
            .entries
            .into_iter()
            .rev()
            .filter(|entry| entry.attempted)
        {
            match entry.restore(devices) {
                Ok(true) => {}
                Ok(false) => {
                    if !defer_missing { failure.get_or_insert_with(|| anyhow::anyhow!("the recorded HDR display is unavailable")); }
                    unresolved.push(entry);
                }
                Err(error) => { failure.get_or_insert(error); unresolved.push(entry); }
            }
        }
        unresolved.reverse();
        record.entries = unresolved;
        self.record(&record)?;
        if let Some(error) = failure {
            return Err(error).context("preserving unresolved HDR recovery");
        }
        if !record.entries.is_empty() { return Ok(()); }
        // Storing an empty record before cleanup keeps the operation idempotent
        // if the deletion itself is interrupted.
        fs::remove_file(&self.path)?;
        Ok(())
    }
}

fn ensure_rename(source: &Path, destination: &Path) -> Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let source = wide(source);
    let destination = wide(destination);
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("publishing HDR recovery record");
    }
    Ok(())
}

trait Display {
    fn find(&self, monitor_path: &str) -> Result<Option<ActiveTarget>>;
    fn state(&self, target: &ActiveTarget) -> Result<Option<bool>>;
    fn set(
        &self,
        target: &ActiveTarget,
        expected: bool,
        desired: bool,
        record_attempt: impl FnOnce() -> Result<()>,
    ) -> (bool, Result<()>);
}

struct WindowsHdr;

impl Display for WindowsHdr {
    fn find(&self, monitor_path: &str) -> Result<Option<ActiveTarget>> {
        active_target_by_monitor_path(monitor_path)
    }

    fn state(&self, target: &ActiveTarget) -> Result<Option<bool>> {
        target.state()
    }

    fn set(
        &self,
        target: &ActiveTarget,
        expected: bool,
        desired: bool,
        record_attempt: impl FnOnce() -> Result<()>,
    ) -> (bool, Result<()>) {
        target.set_state_with(expected, desired, record_attempt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
    };

    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
        devices: RefCell<BTreeMap<String, (ActiveTarget, Option<bool>)>>,
        writes: RefCell<Vec<(String, bool, u32)>>,
        fail_after_write: Cell<Option<&'static str>>,
        drift_after_record: Cell<Option<&'static str>>,
        drift_on_read: Cell<Option<(&'static str, u32)>>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("hdr.json");
            let fixture = Self {
                _dir: dir,
                path,
                devices: RefCell::default(),
                writes: RefCell::default(),
                fail_after_write: Cell::new(None),
                drift_after_record: Cell::new(None),
                drift_on_read: Cell::new(None),
            };
            fixture.attach("A", 73, Some(false));
            fixture.attach("B", 74, Some(false));
            fixture
        }

        fn attach(&self, name: &str, id: u32, state: Option<bool>) {
            self.devices.borrow_mut().insert(
                name.into(),
                (
                    ActiveTarget {
                        source_name: format!("display-{id}"),
                        source: [1, 0, id],
                        target: [1, 0, id],
                        monitor_path: name.into(),
                    },
                    state,
                ),
            );
        }

        fn targets(&self) -> Vec<ActiveTarget> {
            self.devices
                .borrow()
                .values()
                .map(|(target, _)| target.clone())
                .collect()
        }

        fn lock(&self) -> Recovery {
            Recovery::lock(self.path.clone()).unwrap()
        }

        fn load(&self) -> Journal {
            serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap()
        }

        fn stored(&self, monitor: &str) -> Option<bool> {
            self.devices.borrow()[monitor].1
        }
    }

    impl Display for Fixture {
        fn find(&self, monitor_path: &str) -> Result<Option<ActiveTarget>> {
            Ok(self
                .devices
                .borrow()
                .get(monitor_path)
                .map(|(target, _)| target.clone()))
        }

        fn state(&self, target: &ActiveTarget) -> Result<Option<bool>> {
            let mut devices = self.devices.borrow_mut();
            let (live, state) = devices
                .get_mut(&target.monitor_path)
                .context("missing test monitor")?;
            ensure!(live.target == target.target, "test monitor was rebound");
            if let Some((monitor, reads)) = self.drift_on_read.get() {
                if target.monitor_path == monitor {
                    if reads == 1 {
                        *state = Some(true);
                        self.drift_on_read.set(None);
                    } else {
                        self.drift_on_read.set(Some((monitor, reads - 1)));
                    }
                }
            }
            Ok(*state)
        }

        fn set(
            &self,
            target: &ActiveTarget,
            expected: bool,
            desired: bool,
            record_attempt: impl FnOnce() -> Result<()>,
        ) -> (bool, Result<()>) {
            let prepare = (|| {
                ensure!(
                    self.state(target)? == Some(expected),
                    "test baseline changed"
                );
                record_attempt()?;
                let journal = self.load();
                assert!(
                    journal.entries.iter().any(|entry| {
                        entry.monitor_path == target.monitor_path && entry.attempted
                    }),
                    "journal must cover this write"
                );
                if let Some(drifted) = self.drift_after_record.get().filter(|_| !desired) {
                    assert!(
                        journal
                            .entries
                            .iter()
                            .any(|entry| { entry.monitor_path == drifted && !entry.attempted }),
                        "withdraw the stale marker before rolling back earlier writes"
                    );
                }
                if self.drift_after_record.get() == Some(target.monitor_path.as_str()) && desired {
                    self.devices
                        .borrow_mut()
                        .get_mut(&target.monitor_path)
                        .unwrap()
                        .1 = Some(desired);
                }
                ensure!(
                    self.state(target)? == Some(expected),
                    "test value changed during record"
                );
                Ok(())
            })();
            if let Err(error) = prepare {
                return (false, Err(error));
            }
            self.devices
                .borrow_mut()
                .get_mut(&target.monitor_path)
                .unwrap()
                .1 = Some(desired);
            self.writes
                .borrow_mut()
                .push((target.monitor_path.clone(), desired, target.target[2]));
            let failed =
                desired && self.fail_after_write.get() == Some(target.monitor_path.as_str());
            (
                true,
                if failed {
                    Err(anyhow::anyhow!("failed after test SDK mutation"))
                } else {
                    Ok(())
                },
            )
        }
    }

    #[test]
    fn lock_remains_owned_until_the_lease_releases() {
        let display = Fixture::new();
        let lease = HdrLease::apply_with(display.lock(), display.targets(), true, &display)
            .unwrap()
            .unwrap();
        assert!(lease.still_applied_with(&display));
        assert!(Recovery::lock(display.path.clone()).is_err());
        drop(lease); // Model process exit before restoring.
        let recovery = display.lock();
        recovery.restore(None, &display).unwrap();
        assert_eq!(display.stored("A"), Some(false));
        assert_eq!(display.stored("B"), Some(false));
        assert!(!display.path.exists());
    }

    #[test]
    fn changed_baseline_aborts_all_writes_before_the_first_target() {
        let display = Fixture::new();
        display.drift_on_read.set(Some(("B", 2)));
        assert!(HdrLease::apply_with(display.lock(), display.targets(), true, &display).is_err());
        assert!(display.writes.borrow().is_empty());
        assert_eq!(display.stored("B"), Some(true));
        assert!(!display.path.exists());
    }

    #[test]
    fn drift_during_write_ahead_record_does_not_claim_the_external_value() {
        let display = Fixture::new();
        display.drift_after_record.set(Some("B"));
        assert!(HdrLease::apply_with(display.lock(), display.targets(), true, &display).is_err());
        assert_eq!(
            *display.writes.borrow(),
            [("A".into(), true, 73), ("A".into(), false, 73)]
        );
        assert_eq!(display.stored("B"), Some(true));
        assert!(!display.path.exists());
    }

    #[test]
    fn failed_write_that_changed_the_device_rolls_back_in_reverse_order() {
        let display = Fixture::new();
        display.fail_after_write.set(Some("B"));
        assert!(HdrLease::apply_with(display.lock(), display.targets(), true, &display).is_err());
        assert_eq!(
            *display.writes.borrow(),
            [
                ("A".into(), true, 73),
                ("B".into(), true, 74),
                ("B".into(), false, 74),
                ("A".into(), false, 73),
            ]
        );
        assert!(!display.path.exists());
    }

    #[test]
    fn missing_monitor_is_retained_and_only_its_unique_path_can_resume_recovery() {
        let display = Fixture::new();
        let lease = HdrLease::apply_with(display.lock(), display.targets(), true, &display)
            .unwrap()
            .unwrap();
        display.devices.borrow_mut().remove("B");
        display.attach("B-replacement", 74, Some(true));
        assert!(!lease.still_applied_with(&display));
        let lease_generation = lease.generation.clone();
        assert!(lease
            .recovery
            .restore(Some(&lease_generation), &display)
            .is_err());
        assert_eq!(display.stored("A"), Some(false));
        assert_eq!(display.stored("B-replacement"), Some(true));
        drop(lease);
        let pending = display.load();
        assert_eq!(pending.entries.len(), 1);
        assert_eq!(pending.entries[0].monitor_path, "B");
        assert_eq!(pending.entries[0].target[2], 74);
        let next = HdrLease::apply_with(display.lock(), vec![display.find("A").unwrap().unwrap()], true, &display)
            .unwrap().unwrap();
        assert!(next.still_applied_with(&display));
        assert!(display.load().entries.iter().any(|e| e.monitor_path == "B"));
        drop(next);
        display.attach("B", 41, Some(true)); // Same interface after the CCD IDs changed.
        display.lock().restore(None, &display).unwrap();
        assert_eq!(display.stored("B"), Some(false));
        assert_eq!(display.stored("B-replacement"), Some(true));
        assert!(display.writes.borrow().contains(&("B".into(), false, 41)));
        assert_eq!(display.stored("A"), Some(false));
        assert!(!display.path.exists());
    }

    #[test]
    fn unaffected_or_unsupported_targets_make_no_writes() {
        let display = Fixture::new();
        display.attach("A", 73, Some(true));
        display.attach("B", 74, None);
        assert!(
            HdrLease::apply_with(display.lock(), display.targets(), true, &display)
                .unwrap()
                .is_none()
        );
        assert!(display.writes.borrow().is_empty());
        assert!(!display.path.exists());
    }

    #[test]
    fn a_new_session_does_not_replace_an_unreadable_journal() {
        let display = Fixture::new();
        let original = b"{\"schema\":2,\"unknown\":true}";
        fs::write(&display.path, original).unwrap();
        assert!(HdrLease::apply_with(display.lock(), display.targets(), true, &display).is_err());
        assert_eq!(fs::read(&display.path).unwrap(), original);
        assert!(display.writes.borrow().is_empty());
    }
}
