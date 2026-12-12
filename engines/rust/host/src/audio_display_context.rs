use super::{
    recovery_path, retry_delayed, set_default, Devices, OutputLease, POLICY_CLIENT, ROLES,
};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{fs, io, io::Write, path::PathBuf, sync::Mutex, thread};
use windows::{
    core::{HRESULT, PCWSTR},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::Audio::{ERole, DEVICE_STATE, DEVICE_STATE_ACTIVE},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        },
    },
};

type Defaults = [Option<String>; 3];
const NO_ENDPOINT: HRESULT = HRESULT(0x8007_0490_u32 as i32);
static RETRYING: Mutex<Option<String>> = Mutex::new(None);

#[derive(Deserialize, Serialize)]
pub(crate) struct DisplayAudioContext {
    generation: String,
    before: Defaults,
    observed: Option<[Option<Change>; 3]>,
}

#[derive(Deserialize, Serialize)]
struct Change {
    before: String,
    fallback: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Recovery {
    generation: String,
    roles: [Option<Change>; 3],
}

struct Journal {
    _lock: fs::File,
    path: PathBuf,
}

impl DisplayAudioContext {
    pub(crate) fn capture() -> Result<Self> {
        // The prior release can still be waiting for a display endpoint.
        // A fresh layout owns the next audio snapshot.
        let journal = Journal::open()?;
        if journal.path.try_exists()? {
            let name = format!("display-superseded-{}.json", uuid::Uuid::new_v4().simple());
            fs::rename(&journal.path, journal.path.with_file_name(name))?;
        }
        let before = com(|| host_defaults(&Devices::open()?))?;
        Ok(Self {
            generation: uuid::Uuid::new_v4().to_string(),
            before,
            observed: None,
        })
    }

    pub(crate) fn observe(&mut self) -> Result<()> {
        let changes: [Option<Change>; 3] = com(|| {
            let devices = Devices::open()?;
            let after = host_defaults(&devices)?;
            observed_changes(&self.before, &after, |id| is_active(&devices, id))
        })?;
        let observed = self
            .observed
            .get_or_insert_with(|| std::array::from_fn(|_| None));
        for (known, change) in observed.iter_mut().zip(changes) {
            if known.is_none() {
                *known = change;
            }
        }
        Ok(())
    }

    pub(crate) fn release(self) -> Result<()> {
        let Some(roles) = self.observed else {
            return Ok(());
        };
        if roles.iter().all(Option::is_none) {
            return Ok(());
        }
        let journal = Journal::open()?;
        if let Some(existing) = journal.pending()? {
            ensure!(
                existing.generation == self.generation,
                "another display audio recovery is pending"
            );
        }
        let pending = Recovery {
            generation: self.generation,
            roles,
        };
        journal.record(&pending)?;
        drop(journal);
        retry_if_needed(&pending.generation);
        Ok(())
    }
}

impl Journal {
    fn open() -> Result<Self> {
        let path = recovery_path()?.with_file_name("display-context.json");
        let directory = path.parent().unwrap();
        fs::create_dir_all(directory)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("display-context.lock"))?;
        lock.try_lock_exclusive()
            .context("display audio recovery is already running")?;
        Ok(Self { _lock: lock, path })
    }

    fn pending(&self) -> Result<Option<Recovery>> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn record(&self, record: &Recovery) -> Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut temporary, record)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path)?;
        Ok(())
    }
}

pub(crate) fn recover_display_context() -> Result<()> {
    if !recovery_path()?
        .with_file_name("display-context.json")
        .try_exists()?
    {
        return Ok(());
    }
    let pending = Journal::open()?.pending()?;
    if let Some(pending) = pending {
        retry_if_needed(&pending.generation);
    }
    Ok(())
}

fn retry_if_needed(generation: &str) {
    if attempt(generation).is_ok() {
        return;
    }
    let generation = generation.to_owned();
    let mut retrying = RETRYING.lock().unwrap();
    if retrying.as_deref() == Some(&generation) {
        return;
    }
    *retrying = Some(generation.clone());
    if let Err(error) = thread::Builder::new()
        .name("display-audio-restore".into())
        .spawn(move || {
            if let Err(error) = retry_delayed(thread::sleep, || attempt(&generation)) {
                eprintln!("Audio: display output restoration still pending: {error:#}");
            }
            let mut retrying = RETRYING.lock().unwrap();
            if retrying.as_deref() == Some(&generation) {
                *retrying = None;
            }
        })
    {
        *retrying = None;
        eprintln!("Audio: could not start display output recovery: {error}");
    }
}

fn attempt(generation: &str) -> Result<()> {
    let journal = Journal::open()?;
    let Some(pending) = journal
        .pending()?
        .filter(|record| record.generation == generation)
    else {
        return Ok(());
    };
    com(|| {
        // The capture route was established after the layout changed. Retire it
        // before replacing the OS fallback with the pre-topology output.
        let mut stream = OutputLease::lock()?;
        stream.restore()?;
        let devices = Devices::open()?;
        let current = read_defaults(&devices)?;
        let desired = restoration(&pending.roles, &current, |endpoint| {
            is_active(&devices, endpoint)
        })?;
        if current != desired {
            let policy = unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL)? };
            for (role, id) in ROLES.into_iter().zip(&desired) {
                if let Some(id) = id {
                    if read_role(&devices, role)?.as_ref() != Some(id) {
                        set_default(&policy, id, role)?;
                    }
                }
            }
            ensure!(
                read_defaults(&devices)? == desired,
                "display audio role restoration incomplete"
            );
            eprintln!("Audio: display output defaults restored");
        }
        fs::remove_file(&journal.path)?;
        Ok(())
    })
}

fn restoration(
    changes: &[Option<Change>; 3],
    current: &Defaults,
    available: impl Fn(&str) -> Result<bool>,
) -> Result<Defaults> {
    let mut desired = current.clone();
    for (index, change) in changes.iter().enumerate() {
        if let Some(change) = change
            .as_ref()
            .filter(|change| current[index] == change.fallback)
        {
            ensure!(
                available(&change.before)?,
                "waiting for the pre-topology audio endpoint"
            );
            desired[index] = Some(change.before.clone());
        }
    }
    Ok(desired)
}

fn host_defaults(devices: &Devices) -> Result<Defaults> {
    let mut current = read_defaults(devices)?;
    let state = fs::read(recovery_path()?);
    match state {
        Ok(bytes) => {
            let stream: super::Pending = serde_json::from_slice(&bytes)?;
            for (now, previous) in current.iter_mut().zip(stream.previous) {
                if now.as_deref() == Some(stream.target.as_str()) && !previous.is_empty() {
                    *now = Some(previous);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(current)
}

pub(super) fn read_defaults(devices: &Devices) -> Result<Defaults> {
    Ok([
        read_role(devices, ROLES[0])?,
        read_role(devices, ROLES[1])?,
        read_role(devices, ROLES[2])?,
    ])
}

fn read_role(devices: &Devices, role: ERole) -> Result<Option<String>> {
    match devices.role(role) {
        Ok(id) => Ok(Some(id)),
        Err(error)
            if error
                .downcast_ref::<windows::core::Error>()
                .is_some_and(|e| e.code() == NO_ENDPOINT) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn observed_changes(
    before: &Defaults,
    after: &Defaults,
    active: impl Fn(&str) -> Result<bool>,
) -> Result<[Option<Change>; 3]> {
    let mut changes = std::array::from_fn(|_| None);
    for (i, previous) in before.iter().enumerate() {
        if let Some(id) = previous {
            if after[i].as_ref() != Some(id) && !active(id)? {
                changes[i] = Some(Change {
                    before: id.clone(),
                    fallback: after[i].clone(),
                });
            }
        }
    }
    Ok(changes)
}

fn is_active(devices: &Devices, id: &str) -> Result<bool> {
    let id = windows::core::HSTRING::from(id);
    endpoint_availability(unsafe {
        devices
            .0
            .GetDevice(PCWSTR(id.as_ptr()))
            .and_then(|device| device.GetState())
    })
}

fn endpoint_availability(state: windows::core::Result<DEVICE_STATE>) -> Result<bool> {
    match state {
        Ok(state) => Ok(state == DEVICE_STATE_ACTIVE),
        Err(error) if error.code() == NO_ENDPOINT => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn com<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    let status = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if status != RPC_E_CHANGED_MODE {
        status.ok()?;
    }
    let result = operation();
    if status.is_ok() {
        unsafe { CoUninitialize() };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults(values: [Option<&str>; 3]) -> Defaults {
        values.map(|value| value.map(str::to_owned))
    }

    #[test]
    fn observes_only_changed_defaults_and_preserves_endpoint_errors() {
        let before = defaults([Some("unchanged"), Some("detached"), Some("still-active")]);
        let after = defaults([Some("unchanged"), None, Some("new")]);
        let changes = observed_changes(&before, &after, |id| match id {
            "detached" => Ok(false),
            "still-active" => Ok(true),
            _ => panic!("unrelated or unchanged endpoint queried"),
        })
        .unwrap();
        assert!(changes[0].is_none() && changes[2].is_none());
        let changed = changes[1].as_ref().unwrap();
        assert_eq!(changed.before, "detached");
        assert!(changed.fallback.is_none());
        let failed_query = |_: &str| -> Result<bool> { anyhow::bail!("Core Audio unavailable") };
        assert!(observed_changes(&before, &after, failed_query).is_err());
        assert!(restoration(&changes, &after, failed_query).is_err());
    }

    #[test]
    fn endpoint_state_distinguishes_absence_from_a_failed_query() {
        use windows::Win32::Media::Audio::{
            DEVICE_STATE_DISABLED, DEVICE_STATE_NOTPRESENT, DEVICE_STATE_UNPLUGGED,
        };
        assert!(endpoint_availability(Ok(DEVICE_STATE_ACTIVE)).unwrap());
        for state in [DEVICE_STATE_DISABLED, DEVICE_STATE_NOTPRESENT, DEVICE_STATE_UNPLUGGED] {
            assert!(!endpoint_availability(Ok(state)).unwrap());
        }
        assert!(!endpoint_availability(Err(NO_ENDPOINT.into())).unwrap());
        let denied = HRESULT(0x8007_0005u32 as i32);
        let error = endpoint_availability(Err(denied.into())).unwrap_err();
        assert_eq!(error.downcast_ref::<windows::core::Error>().unwrap().code(), denied);
    }

    #[test]
    fn display_restoration_waits_for_its_endpoint_and_preserves_other_roles() {
        let changes = [
            Some(Change {
                before: "hdmi".into(),
                fallback: Some("fallback".into()),
            }),
            Some(Change {
                before: "hdmi".into(),
                fallback: Some("fallback".into()),
            }),
            Some(Change {
                before: "speaker".into(),
                fallback: None,
            }),
        ];
        let current = defaults([Some("fallback"), Some("user-selected"), None]);
        assert!(restoration(&changes, &current, |endpoint| Ok(endpoint != "hdmi")).is_err());
        assert_eq!(
            restoration(&changes, &current, |_| Ok(true)).unwrap(),
            defaults([Some("hdmi"), Some("user-selected"), Some("speaker")]),
        );
        let superseded = defaults([
            Some("headphones"),
            Some("user-selected"),
            Some("headphones"),
        ]);
        assert_eq!(
            restoration(&changes, &superseded, |_| Ok(false)).unwrap(),
            superseded
        );
    }

    #[test]
    #[ignore = "requires isolated Windows Sandbox and its real Core Audio enumerator"]
    fn sandbox_display_audio_waits_for_a_missing_endpoint_and_retires_stale_work() {
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        let captured = DisplayAudioContext::capture().unwrap();
        let (before, ids) = com(|| {
            let devices = Devices::open()?;
            let endpoints = devices.endpoints()?;
            assert!(!endpoints.is_empty());
            for fields in &endpoints {
                assert!(is_active(&devices, &fields[0])?);
                assert_eq!(
                    super::super::matched(&endpoints, &fields[0], false),
                    Some(fields[0].as_str())
                );
                for attribute in fields.iter().skip(1).filter(|value| !value.is_empty()) {
                    assert!(super::super::matched(&endpoints, attribute, false).is_some());
                }
            }
            let absent = format!("{{0.0.0.00000000}}.{{{}}}", uuid::Uuid::new_v4());
            assert!(!is_active(&devices, &absent)?);
            Ok((read_defaults(&devices)?, endpoints))
        })
        .unwrap();
        assert_eq!(captured.before, before);
        let old = Recovery {
            generation: "old-generation".to_owned(),
            roles: [
                Some(Change {
                    before: format!("{{0.0.0.00000000}}.{{{}}}", uuid::Uuid::new_v4()),
                    fallback: before[0].clone(),
                }),
                None,
                None,
            ],
        };
        let journal = Journal::open().unwrap();
        journal.record(&old).unwrap();
        drop(journal);
        assert!(attempt(&old.generation)
            .unwrap_err()
            .to_string()
            .contains("waiting"));
        assert!(attempt("stale-worker").is_ok());
        assert!(Journal::open().unwrap().path.exists());

        let mut replacement = DisplayAudioContext::capture().unwrap();
        assert!(attempt(&old.generation).is_ok());
        assert!(!Journal::open().unwrap().path.exists());
        replacement.observe().unwrap();
        replacement.release().unwrap();
        assert_eq!(com(|| read_defaults(&Devices::open()?)).unwrap(), before);
        println!("Queried {} real endpoints; preserved defaults, postponed missing output and superseded the previous generation", ids.len());
    }
}
