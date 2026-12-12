use super::{
    drs::{Drs, Profile, Setting},
    global_policy::{global_change, PRESENT_PREFER_ENABLED},
    recovery::{legacy_undo_path, restore_record, UndoJournal, OPENGL_PRESENT},
    undo::UndoData,
};
use anyhow::{ensure, Context, Result};
use std::path::Path;

pub(crate) struct GlobalProfile(Option<UndoJournal>);

impl GlobalProfile {
    pub(crate) fn start(enabled: bool) -> Result<Option<Self>> {
        Ok(
            begin_driver(&legacy_undo_path()?, enabled, Drs::base_profile)?
                .map(|journal| Self(Some(journal))),
        )
    }

    /// Reconcile the process-wide NVIDIA setting at the start of a new stream.
    /// Keep the first snapshot while our desired value is still live. If another
    /// program changed it, conditionally restore/retire our prior journal first,
    /// then take a fresh write-ahead snapshot before applying the setting again.
    pub(crate) fn refresh(slot: &mut Option<Self>, enabled: bool) -> Result<()> {
        if slot.is_some() {
            let observed = {
                let drs = Drs::open()?;
                drs.setting(drs.base_profile()?, OPENGL_PRESENT)?
            };
            if still_ours(enabled, observed) {
                return Ok(());
            }

            // A live non-owned value signals an external edit. The old journal's
            // RestorePlan keeps that edit, and only then can its record be retired.
            // Move the lease out so a failed restoration remains recoverable on disk.
            let mut old = slot.take().expect("slot was observed as occupied");
            old.finish()?;
        }
        *slot = GlobalProfile::start(enabled)?;
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> Result<()> {
        self.0
            .take()
            .map_or(Ok(()), |journal| finish(journal, restore))
    }
}

fn still_ours(enabled: bool, observed: Option<Setting>) -> bool {
    enabled
        && observed
            == Some(Setting {
                value: PRESENT_PREFER_ENABLED,
                local: true,
            })
}

impl Drop for GlobalProfile {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("NVIDIA global profile restoration: {error:#}");
        }
    }
}

fn restore(record: &UndoData) -> Result<()> {
    restore_record(record, OPENGL_PRESENT, Drs::base_profile)
}

fn begin_driver(
    path: &Path,
    enabled: bool,
    locate: impl Fn(&Drs) -> Result<Profile>,
) -> Result<Option<UndoJournal>> {
    begin(
        path,
        enabled,
        || {
            let drs = Drs::open()?;
            drs.setting(locate(&drs)?, OPENGL_PRESENT)
        },
        |observed| {
            let drs = Drs::open()?;
            let profile = locate(&drs)?;
            // Another program can change DRS before the journal is acquired.
            if drs.setting(profile, OPENGL_PRESENT)? != observed {
                return Ok(false);
            }
            drs.set_dword(profile, OPENGL_PRESENT, PRESENT_PREFER_ENABLED)?;
            drs.save()?;
            drop(drs);
            let saved = Drs::open()?;
            ensure!(
                saved.setting(locate(&saved)?, OPENGL_PRESENT)?
                    == Some(Setting {
                        value: PRESENT_PREFER_ENABLED,
                        local: true
                    }),
                "NVIDIA profile change did not persist"
            );
            Ok(true)
        },
        |record| restore_record(record, OPENGL_PRESENT, &locate),
    )
}

fn begin(
    path: &Path,
    enabled: bool,
    read: impl FnOnce() -> Result<Option<Setting>>,
    apply: impl FnOnce(Option<Setting>) -> Result<bool>,
    restore: impl FnOnce(&UndoData) -> Result<()>,
) -> Result<Option<UndoJournal>> {
    if let Some(pending) = UndoJournal::open(path)? {
        finish(pending, restore)?;
    }
    if !enabled {
        return Ok(None);
    }
    let current = read()?;
    let Some(change) = global_change(true, current) else {
        return Ok(None);
    };
    std::fs::create_dir_all(path.parent().context("missing NVIDIA journal directory")?)?;
    let record = UndoData {
        opengl_swapchain: Some(change),
    };
    let journal = UndoJournal::publish(path, &record)?;
    if apply(current)? {
        return Ok(Some(journal));
    }
    // The readback changed before the write. Retire the unused snapshot.
    journal.retire()?;
    Ok(None)
}

fn finish(journal: UndoJournal, restore: impl FnOnce(&UndoData) -> Result<()>) -> Result<()> {
    restore(journal.data())?;
    journal.retire()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvprefs::undo::RestorePlan;
    use std::{cell::Cell, env, fs, process::Command};

    const APPLIED: Setting = Setting {
        value: 1,
        local: true,
    };
    const ORIGINAL: Setting = Setting {
        value: 0,
        local: true,
    };

    fn simulate_restore(record: &UndoData, value: &Cell<Option<Setting>>) -> Result<()> {
        if let Some(snapshot) = &record.opengl_swapchain {
            match snapshot.plan(value.get()) {
                RestorePlan::Keep => {}
                RestorePlan::Set(previous) => value.set(Some(Setting {
                    value: previous,
                    local: true,
                })),
                RestorePlan::Remove => value.set(None),
            }
        }
        Ok(())
    }

    #[test]
    fn write_ahead_then_restore_and_keep_external_changes() {
        for (original, external) in [
            (Some(ORIGINAL), None),
            (
                Some(Setting {
                    value: 2,
                    local: false,
                }),
                None,
            ),
            (
                None,
                Some(Setting {
                    value: 7,
                    local: true,
                }),
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("undo.json");
            let value = Cell::new(original);
            let apply = |observed| {
                assert_eq!(observed, original);
                assert!(UndoJournal::open(&path).is_err(), "journal was not held");
                value.set(Some(APPLIED));
                Ok(true)
            };
            let lease = begin(&path, true, || Ok(value.get()), apply, |_| unreachable!())
                .unwrap()
                .unwrap();
            if external.is_some() {
                value.set(external);
            }
            finish(lease, |data| simulate_restore(data, &value)).unwrap();
            assert_eq!(
                value.get(),
                external.or(original.filter(|setting| setting.local))
            );
            assert!(!path.exists());
            if let Some(external) = external {
                let next = begin(
                    &path,
                    true,
                    || Ok(value.get()),
                    |_| {
                        value.set(Some(APPLIED));
                        Ok(true)
                    },
                    |_| unreachable!(),
                )
                .unwrap()
                .unwrap();
                finish(next, |data| simulate_restore(data, &value)).unwrap();
                assert_eq!(value.get(), Some(external));
            }
        }
    }

    #[test]
    fn failures_and_concurrent_writers_preserve_recovery_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("undo.json");
        let read = || Ok(Some(ORIGINAL));
        assert!(begin(
            &path,
            true,
            read,
            |_| anyhow::bail!("save failed"),
            |_| unreachable!()
        )
        .is_err());
        let lease = UndoJournal::open(&path).unwrap().unwrap();
        assert!(begin(&path, true, read, |_| unreachable!(), |_| unreachable!()).is_err());
        assert!(finish(lease, |_| anyhow::bail!("restore failed")).is_err());
        let value = Cell::new(Some(APPLIED));
        assert!(begin(
            &path,
            false,
            || unreachable!(),
            |_| unreachable!(),
            |data| simulate_restore(data, &value)
        )
        .unwrap()
        .is_none());
        assert_eq!(value.get(), Some(ORIGINAL));
        assert!(!path.exists());

        // The backend observed a changed setting before committing anything.
        assert!(begin(&path, true, read, |_| Ok(false), |_| unreachable!())
            .unwrap()
            .is_none());
        assert!(!path.exists());
    }

    #[test]
    fn refresh_recheck_keeps_live_journal_and_new_snapshot_tracks_external_revision() {
        assert!(still_ours(true, Some(APPLIED)));
        assert!(!still_ours(false, Some(APPLIED)));
        assert!(!still_ours(true, Some(ORIGINAL)));

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("undo.json");
        let external = Setting { value: 2, local: true };
        let value = Cell::new(Some(ORIGINAL));
        let first = begin(
            &path,
            true,
            || Ok(value.get()),
            |_| { value.set(Some(APPLIED)); Ok(true) },
            |_| unreachable!(),
        ).unwrap().unwrap();
        assert!(UndoJournal::open(&path).is_err());
        assert!(still_ours(true, value.get())); // recheck makes no journal/write change

        value.set(Some(external));
        finish(first, |data| simulate_restore(data, &value)).unwrap();
        assert_eq!(value.get(), Some(external));
        let second = begin(
            &path,
            true,
            || Ok(value.get()),
            |observed| {
                assert_eq!(observed, Some(external));
                value.set(Some(APPLIED));
                Ok(true)
            },
            |_| unreachable!(),
        ).unwrap().unwrap();
        assert_eq!(second.data().opengl_swapchain.as_ref().unwrap().undo_value, Some(external.value));
        finish(second, |data| simulate_restore(data, &value)).unwrap();
        assert_eq!(value.get(), Some(external));
    }

    #[test]
    fn unfinished_worker_releases_the_journal_for_recovery() {
        const CHILD_PATH: &str = "PIULINK_TEST_NVIDIA_CRASH_JOURNAL";
        if let Some(path) = env::var_os(CHILD_PATH) {
            let path = std::path::PathBuf::from(path);
            let lease = begin(
                &path,
                true,
                || Ok(Some(ORIGINAL)),
                |_| {
                    // The isolated driver surrogate retains the saved value across processes.
                    fs::write(path.with_extension("driver"), b"1")?;
                    Ok(true)
                },
                |_| unreachable!(),
            )
            .unwrap();
            assert!(lease.is_some());
            std::process::exit(29);
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("undo.json");
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "nvprefs::global::tests::unfinished_worker_releases_the_journal_for_recovery",
                "--exact",
            ])
            .env(CHILD_PATH, &path)
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(29),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert_eq!(fs::read(path.with_extension("driver")).unwrap(), b"1");
        let value = Cell::new(Some(APPLIED));
        assert!(begin(
            &path,
            false,
            || unreachable!(),
            |_| unreachable!(),
            |data| simulate_restore(data, &value)
        )
        .unwrap()
        .is_none());
        assert_eq!(value.get(), Some(ORIGINAL));
        assert!(!path.exists());
    }

    #[test]
    #[ignore = "uses and deletes an isolated NVIDIA driver profile"]
    fn nvidia_native_dxgi_transaction_recovers_an_exited_worker() -> Result<()> {
        const CHILD_NAME: &str = "PIULINK_TEST_DXGI_PROFILE";
        const CHILD_PATH: &str = "PIULINK_TEST_DXGI_JOURNAL";
        if let Ok(name) = env::var(CHILD_NAME) {
            ensure!(
                name.starts_with("PiuLink Test DXGI "),
                "expected an isolated profile"
            );
            let path = std::path::PathBuf::from(env::var_os(CHILD_PATH).context("missing path")?);
            let locate = |drs: &Drs| drs.find_profile(&name)?.context("missing test profile");
            let lease = begin_driver(&path, true, locate)?.context("no test lease")?;
            assert_eq!(
                lease.data().opengl_swapchain.as_ref().unwrap().undo_value,
                Some(0)
            );
            std::process::exit(43);
        }
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("undo.json");
        let name = format!("PiuLink Test DXGI {}", uuid::Uuid::new_v4());
        let base_before = {
            let drs = Drs::open()?;
            assert!(drs.find_profile(&name)?.is_none());
            drs.setting(drs.base_profile()?, OPENGL_PRESENT)?
        };
        let guard = crate::nvprefs::tests::TemporaryProfile(name);
        let locate = |drs: &Drs| drs.find_profile(&guard.0)?.context("missing test profile");
        {
            let drs = Drs::open()?;
            let profile = drs.create_profile(&guard.0)?;
            drs.set_dword(profile, OPENGL_PRESENT, ORIGINAL.value)?;
            drs.save()?;
        }
        let read_setting = || -> Result<Option<Setting>> {
            let drs = Drs::open()?;
            drs.setting(locate(&drs)?, OPENGL_PRESENT)
        };
        assert_eq!(read_setting()?, Some(ORIGINAL));
        let lease = begin_driver(&path, true, locate)?.context("missing test lease")?;
        assert_eq!(read_setting()?, Some(APPLIED));
        finish(lease, |record| {
            restore_record(record, OPENGL_PRESENT, locate)
        })?;
        assert_eq!(read_setting()?, Some(ORIGINAL));

        let child = Command::new(env::current_exe()?)
            .args([
                "nvprefs::global::tests::nvidia_native_dxgi_transaction_recovers_an_exited_worker",
                "--ignored",
                "--exact",
            ])
            .env(CHILD_PATH, &path)
            .env(CHILD_NAME, &guard.0)
            .output()?;
        assert_eq!(
            child.status.code(),
            Some(43),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert_eq!(read_setting()?, Some(APPLIED));
        assert!(begin_driver(&path, false, locate)?.is_none());
        assert_eq!(read_setting()?, Some(ORIGINAL));
        assert!(!path.exists());
        guard.remove()?;
        let drs = Drs::open()?;
        assert!(drs.find_profile(&guard.0)?.is_none());
        assert_eq!(
            drs.setting(drs.base_profile()?, OPENGL_PRESENT)?,
            base_before
        );
        Ok(())
    }
}
