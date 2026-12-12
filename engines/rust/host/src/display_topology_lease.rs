use super::{
    ccd,
    topology_paths::{self, DATABASE, SUPPLIED},
    topology_snapshot::Snapshot,
};
use crate::{
    audio_route::DisplayAudioContext,
    engine_config::display_preparation::{loses_output, prepare, Preparation},
};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io, io::Write, path::PathBuf};
use windows_sys::Win32::{
    Devices::Display::{SDC_APPLY, SDC_VALIDATE},
    Foundation::ERROR_GEN_FAILURE,
};

pub(crate) struct TopologyLease {
    journal: Journal,
    pending: Pending,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    before: Snapshot,
    desired: Vec<Vec<String>>,
    applied: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio: Option<DisplayAudioContext>,
}

struct Journal {
    _lock: fs::File,
    path: PathBuf,
}

impl TopologyLease {
    pub(crate) fn apply(choice: Preparation, output: Option<&str>) -> Result<Option<Self>> {
        let journal = Journal::lock(Journal::path()?)?;
        journal.recover()?;
        let before = Snapshot::read()?;
        let original = before.groups();
        let primary: BTreeSet<_> = before.primary().collect();
        ensure!(!primary.is_empty(), "Windows has no primary display");
        let requested = output.map(str::to_owned);
        let (desired, _, _) = prepare(choice, requested.as_ref(), &primary, original.clone())
            .context("no display selected for the requested layout")?;
        if same_groups(&original, &desired) {
            return Ok(None);
        }
        before
            .validate_recovery()
            .context("validating recovery before the topology change")?;
        let groups: Vec<_> = desired
            .iter()
            .map(|group| group.iter().map(String::as_str).collect())
            .collect();
        let paths = topology_paths::build(&groups)?;
        let via_database = topology_paths::set_status(&paths, SDC_VALIDATE | DATABASE)?;
        let via_supplied = topology_paths::set_status(&paths, SDC_VALIDATE | SUPPLIED)?;
        if via_database != 0 {
            ccd::sdk(via_supplied).context("validating the requested display topology")?;
        }

        let audio = loses_output(&original, &desired)
            .then(DisplayAudioContext::capture)
            .and_then(|result| match result {
                Ok(context) => Some(context),
                Err(error) => {
                    eprintln!("Audio: could not capture the display output defaults: {error:#}");
                    None
                }
            });
        let mut pending = Pending {
            before,
            desired,
            applied: None,
            audio,
        };
        journal.record(&pending)?;
        if !pending.before.same_layout(&Snapshot::read()?) {
            journal.archive()?;
            anyhow::bail!("display layout changed while preparing the requested topology");
        }

        let status = if via_database == 0 {
            let initial = topology_paths::set_status(&paths, SDC_APPLY | DATABASE)?;
            if initial == ERROR_GEN_FAILURE as i32
                && via_supplied == 0
                && pending.before.same_layout(&Snapshot::read()?)
            {
                topology_paths::set_status(&paths, SDC_APPLY | SUPPLIED)?
            } else {
                initial
            }
        } else {
            topology_paths::set_status(&paths, SDC_APPLY | SUPPLIED)?
        };

        let observed = Snapshot::read()?;
        if status != 0 || !same_groups(&observed.groups(), &pending.desired) {
            journal.rollback(&mut pending, &observed)?;
            ccd::sdk(status).context("applying the requested display topology")?;
            anyhow::bail!("Windows did not apply the requested display topology");
        }
        pending.observe_audio();
        pending.applied = Some(observed);
        journal.record(&pending)?;
        eprintln!("Display topology applied");
        Ok(Some(Self { journal, pending }))
    }

    pub(crate) fn still_applied(&self) -> bool {
        Snapshot::read().is_ok_and(|current| same_groups(&current.groups(), &self.pending.desired))
    }

    pub(crate) fn restore(mut self) -> Result<()> {
        self.journal.restore(&mut self.pending)
    }

    pub(crate) fn recover_pending() -> Result<()> {
        let path = Journal::path()?;
        if path.try_exists()? {
            Journal::lock(path)?.recover()?;
        }
        Ok(())
    }
}

impl Pending {
    fn observe_audio(&mut self) {
        if let Some(context) = self.audio.as_mut() {
            if let Err(error) = context.observe() {
                eprintln!("Audio: could not read the display output fallback: {error:#}");
            }
        }
    }
}

fn same_groups(before: &[Vec<String>], after: &[Vec<String>]) -> bool {
    fn membership(groups: &[Vec<String>]) -> BTreeSet<BTreeSet<&str>> {
        groups
            .iter()
            .map(|group| group.iter().map(String::as_str).collect())
            .collect()
    }
    before.len() == after.len() && membership(before) == membership(after)
}

impl Journal {
    fn path() -> Result<PathBuf> {
        Ok(
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LocalAppData")?)
                .join("PiuLink")
                .join("RustDisplayModeRecovery")
                .join("topology.json"),
        )
    }

    fn lock(path: PathBuf) -> Result<Self> {
        let directory = path
            .parent()
            .context("missing display topology recovery directory")?;
        fs::create_dir_all(directory)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("topology.lock"))?;
        lock.try_lock_exclusive()
            .context("display topology is owned by another Host")?;
        Ok(Self { _lock: lock, path })
    }

    fn record(&self, pending: &Pending) -> Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut temporary, pending)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path)?;
        Ok(())
    }

    fn archive(&self) -> Result<()> {
        let name = format!("topology-superseded-{}.json", uuid::Uuid::new_v4().simple());
        fs::rename(&self.path, self.path.with_file_name(name))?;
        eprintln!("Display recovery left the externally changed topology in place");
        Ok(())
    }

    fn recover(&self) -> Result<()> {
        match fs::read(&self.path) {
            Ok(bytes) => self.restore(&mut serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn restore(&self, pending: &mut Pending) -> Result<()> {
        let current = Snapshot::read()?;
        if !pending.before.same_layout(&current) {
            // Live resolution/refresh changes during a stream alter mode metadata while keeping
            // the same active display group (e.g. an exclusive virtual display). Treat matching
            // active groups as still owned by this lease so physical monitors are always restored.
            let owned = match &pending.applied {
                Some(applied) => applied.same_positions(&current),
                None => same_groups(&current.groups(), &pending.desired),
            };
            if !owned {
                ensure!(
                    pending.before.available()?,
                    "waiting for a recorded display path to return"
                );
                return self.archive();
            }
        }
        self.rollback(pending, &current)
    }

    fn rollback(&self, pending: &mut Pending, observed: &Snapshot) -> Result<()> {
        if !pending.before.same_layout(observed) {
            pending.observe_audio();
            self.record(pending)?;
            pending.before.restore(observed)?;
            eprintln!("Display topology recovered the previous layout");
        }
        if let Some(audio) = pending.audio.take() {
            audio.release()?;
        }
        fs::remove_file(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        mem::size_of,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Devices::Display::{
            SetDisplayConfig, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE,
            SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VIRTUAL_MODE_AWARE,
        },
        Graphics::Gdi::{
            ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, DEVMODEW,
            DISP_CHANGE_SUCCESSFUL, ENUM_CURRENT_SETTINGS,
        },
    };

    #[test]
    fn layout_membership_is_independent_of_enumeration_order() {
        let topology = |groups: &[&[&str]]| {
            groups
                .iter()
                .map(|group| {
                    group
                        .iter()
                        .map(|device| (*device).to_owned())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let original = topology(&[&["A", "B"], &["C"]]);
        assert!(same_groups(&original, &topology(&[&["C"], &["B", "A"]])));
        assert!(!same_groups(&original, &topology(&[&["C", "A"], &["B"]])));
        assert!(!same_groups(&original, &topology(&[&["A", "B"]])));
    }

    #[test]
    #[ignore = "requires an isolated Windows Sandbox; temporarily changes its single output"]
    fn sandbox_recovers_topology_journal_across_processes() {
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        let path = Journal::path().unwrap();
        match std::env::var("PIULINK_QA_TOPOLOGY_STEP").as_deref() {
            Ok("probe") => {
                for (query, apply) in [(0, 0), (QDC_VIRTUAL_MODE_AWARE, SDC_VIRTUAL_MODE_AWARE)] {
                    let (paths, modes) = ccd::query(QDC_ONLY_ACTIVE_PATHS | query).unwrap();
                    let status = unsafe {
                        SetDisplayConfig(
                            paths.len() as u32,
                            paths.as_ptr(),
                            modes.len() as u32,
                            modes.as_ptr(),
                            SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | apply,
                        )
                    };
                    println!(
                        "Raw query flags {query:#x}: {} paths {} modes, validation={status}",
                        paths.len(),
                        modes.len()
                    );
                    for path in paths {
                        println!(
                            "raw flags {:x} source {:08x} target {:08x}",
                            path.flags,
                            unsafe { path.sourceInfo.Anonymous.modeInfoIdx },
                            unsafe { path.targetInfo.Anonymous.modeInfoIdx }
                        );
                    }
                    for mode in modes {
                        println!("mode {} type {}", mode.id, mode.infoType);
                    }
                }
            }
            Ok("prepare") => {
                let journal = Journal::lock(path).unwrap();
                assert!(!journal.path.exists());
                let before = Snapshot::read().unwrap();
                let desired = before.groups();
                assert_eq!(desired.len(), 1);
                assert_eq!(desired[0].len(), 1);
                let active = ccd::query(QDC_ONLY_ACTIVE_PATHS).unwrap().0;
                let source = ccd::source_name(&active[0]).unwrap();
                let source: Vec<u16> = source.encode_utf16().chain([0]).collect();
                let mode = |index| {
                    let mut mode = DEVMODEW {
                        dmSize: size_of::<DEVMODEW>() as u16,
                        ..Default::default()
                    };
                    (unsafe { EnumDisplaySettingsW(source.as_ptr(), index, &mut mode) } != 0)
                        .then_some(mode)
                };
                let signature = |mode: &DEVMODEW| {
                    (mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency)
                };
                let original = mode(ENUM_CURRENT_SETTINGS).unwrap();
                let sdk_call = |mode: &DEVMODEW, flags| unsafe {
                    ChangeDisplaySettingsExW(source.as_ptr(), mode, null_mut(), flags, null())
                };
                let candidate = (0..)
                    .map_while(mode)
                    .filter(|candidate| signature(candidate) != signature(&original))
                    .find(|candidate| sdk_call(candidate, CDS_TEST) == DISP_CHANGE_SUCCESSFUL);
                let mut pending = Pending {
                    before,
                    desired,
                    applied: None,
                    audio: None,
                };
                journal.record(&pending).unwrap();
                fs::write(
                    journal.path.with_file_name("fixture-baseline.json"),
                    serde_json::to_vec(&pending.before).unwrap(),
                )
                .unwrap();
                if let Some(candidate) = candidate {
                    assert_eq!(sdk_call(&candidate, 0), DISP_CHANGE_SUCCESSFUL);
                    println!(
                        "Temporarily changed output mode from {:?} to {:?}",
                        signature(&original),
                        signature(&candidate)
                    );
                } else {
                    let groups = pending
                        .desired
                        .iter()
                        .map(|group| group.iter().map(String::as_str).collect())
                        .collect::<Vec<_>>();
                    let paths = topology_paths::build(&groups).unwrap();
                    ccd::sdk(topology_paths::set_status(&paths, SDC_VALIDATE | DATABASE).unwrap())
                        .unwrap();
                    ccd::sdk(topology_paths::set_status(&paths, SDC_APPLY | DATABASE).unwrap())
                        .unwrap();
                    println!(
                        "The driver exposes one usable mode; reapplied its actual path through CCD"
                    );
                }
                let after = Snapshot::read().unwrap();
                if candidate.is_some() {
                    assert!(!pending.before.same_layout(&after));
                }
                println!("Layout changed: {}", !pending.before.same_layout(&after));
                pending.applied = Some(after);
                journal.record(&pending).unwrap();
            }
            Ok("recover") => {
                let before: Snapshot = serde_json::from_slice(
                    &fs::read(path.with_file_name("fixture-baseline.json")).unwrap(),
                )
                .unwrap();
                assert!(path.exists());
                let current = Snapshot::read().unwrap();
                if before.same_layout(&current) {
                    // A single-mode guest can still verify the durable record and the write gate.
                    match before.validate_recovery() {
                        Ok(()) => {
                            before.restore(&current).unwrap();
                            println!(
                                "Reapplied the recorded full CCD configuration on a new process"
                            );
                        }
                        Err(error) => {
                            println!("Additional layout changes blocked by recovery validation: {error:#}");
                        }
                    }
                }
                crate::display_modes::recover_pending().unwrap();
                assert!(!path.exists());
                assert!(before.same_layout(&Snapshot::read().unwrap()));
                println!("A new process confirmed the exact baseline and removed the journal");
            }
            _ => panic!("expected explicit topology test phase"),
        }
    }
}
