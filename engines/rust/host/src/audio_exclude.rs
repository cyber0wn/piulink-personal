use anyhow::{bail, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::Mutex,
};
use windows::{
    core::{implement, Interface, Owned, Ref, HRESULT},
    Win32::{
        Foundation::{ERROR_NO_MORE_FILES, HANDLE, WAIT_OBJECT_0},
        Media::Audio::{
            ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
            IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
            IAudioClient, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
            AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        },
        System::{
            Com::{
                BLOB, IAgileObject, IAgileObject_Impl,
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
            Variant::VT_BLOB,
        },
    },
};

fn config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        paths.push(
            PathBuf::from(dir)
                .join("PiuLink")
                .join("Host")
                .join("audio-exclude-processes.txt"),
        );
    }
    if let Some(dir) = std::env::var_os("PROGRAMDATA") {
        paths.push(
            PathBuf::from(dir)
                .join("PiuLink")
                .join("Host")
                .join("audio-exclude-processes.txt"),
        );
    }
    paths
}

fn parse_process_list(raw: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in raw.split([',', ';', '\n', '\r']) {
        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let normalized = if lower.ends_with(".exe") {
            lower
        } else {
            format!("{lower}.exe")
        };
        if !names.contains(&normalized) {
            names.push(normalized);
        }
    }
    names
}

pub fn configured_excluded_processes() -> Vec<String> {
    if let Ok(env_val) = std::env::var("PIULINK_AUDIO_EXCLUDE_PROCESSES") {
        let parsed = parse_process_list(&env_val);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    for path in config_paths() {
        if let Ok(text) = fs::read_to_string(&path) {
            let parsed = parse_process_list(&text);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    Vec::new()
}

/// A WASAPI process-loopback stream can exclude one process tree.
pub fn resolve_excluded_pid(targets: &[String]) -> Result<Option<u32>> {
    if targets.is_empty() {
        return Ok(None);
    }
    let snapshot = unsafe { Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = HashMap::new();
    let mut matches = HashSet::new();
    unsafe { Process32FirstW(*snapshot, &mut entry)?; }
    loop {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        if targets.iter().any(|target| name.eq_ignore_ascii_case(target)) {
            matches.insert(entry.th32ProcessID);
        }
        match unsafe { Process32NextW(*snapshot, &mut entry) } {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(error) => return Err(error.into()),
        }
    }
    excluded_tree(&parents, &matches)
}

fn excluded_tree(parents: &HashMap<u32, u32>, matches: &HashSet<u32>) -> Result<Option<u32>> {
    let mut root = None;
    for &pid in matches {
        let mut ancestor = pid;
        let mut seen = HashSet::from([pid]);
        let mut covered = false;
        while let Some(&parent) = parents.get(&ancestor) {
            if parent == 0 { break; }
            anyhow::ensure!(seen.insert(parent), "ambiguous process ancestry");
            if matches.contains(&parent) {
                covered = true;
                break;
            }
            ancestor = parent;
        }
        if !covered {
            anyhow::ensure!(root.is_none(), "separate process trees require muted capture");
            root = Some(pid);
        }
    }
    anyhow::ensure!(matches.is_empty() || root.is_some(), "ambiguous process ancestry");
    Ok(root)
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct CompletionHandler {
    event: Owned<HANDLE>,
    result: Mutex<Option<Result<IAudioClient>>>,
}

unsafe impl Send for CompletionHandler {}
unsafe impl Sync for CompletionHandler {}

impl IAgileObject_Impl for CompletionHandler_Impl {}

#[allow(non_snake_case)]
impl IActivateAudioInterfaceCompletionHandler_Impl for CompletionHandler_Impl {
    fn ActivateCompleted(
        &self,
        operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let outcome = (|| -> Result<IAudioClient> {
            let op = operation
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing async audio operation"))?;
            let mut hr = HRESULT(0);
            let mut unknown = None;
            unsafe { op.GetActivateResult(&mut hr, &mut unknown) }
                .context("GetActivateResult")?;
            hr.ok().context("process loopback activation HRESULT")?;
            let unknown = unknown.ok_or_else(|| anyhow::anyhow!("null activated audio client"))?;
            unknown
                .cast::<IAudioClient>()
                .context("cast activated interface to IAudioClient")
        })();
        if let Ok(mut slot) = self.result.lock() {
            *slot = Some(outcome);
        }
        unsafe {
            let _ = SetEvent(*self.event);
        }
        Ok(())
    }
}

/// Activates a Windows 10 2004+ / Windows 11 WASAPI process loopback client
/// that captures all system audio EXCEPT the target PID's process tree.
pub fn activate_excluding_pid(pid: u32) -> Result<IAudioClient> {
    let event = unsafe { Owned::new(CreateEventW(None, false, false, None)?) };
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // The blob borrows stack storage and must never be cleared as a COM-owned allocation.
    let prop = std::mem::ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast(),
                    },
                },
            }),
        },
    });
    let wait_handle = *event;
    let handler_impl = CompletionHandler {
        event,
        result: Mutex::new(None),
    };
    let handler: IActivateAudioInterfaceCompletionHandler = handler_impl.into();
    let _op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )
    }
    .context("ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)")?;
    // The completion object owns the event even if the operation outlives our wait.
    let wait = unsafe { WaitForSingleObject(wait_handle, 3000) };
    if wait != WAIT_OBJECT_0 {
        bail!("timed out waiting for process loopback activation");
    }
    let impl_ref: &CompletionHandler =
        unsafe { windows::core::AsImpl::as_impl(&handler) };
    let outcome = impl_ref
        .result
        .lock()
        .map_err(|_| anyhow::anyhow!("completion lock poisoned"))?
        .take()
        .ok_or_else(|| anyhow::anyhow!("missing process loopback completion result"))?;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusion_requires_every_matching_process_to_belong_to_one_target_tree() {
        let parents = HashMap::from([(10, 0), (11, 10), (12, 11), (20, 0)]);
        assert_eq!(excluded_tree(&parents, &HashSet::new()).unwrap(), None);
        assert_eq!(excluded_tree(&parents, &HashSet::from([10, 12])).unwrap(), Some(10));
        assert!(excluded_tree(&parents, &HashSet::from([10, 12, 20])).is_err());
    }

    #[test]
    fn audio_completion_keeps_its_own_event_until_the_last_reference_is_released() {
        let event = unsafe { Owned::new(CreateEventW(None, false, false, None).unwrap()) };
        let raw = *event;
        let local: IActivateAudioInterfaceCompletionHandler = CompletionHandler {
            event, result: Mutex::new(None),
        }.into();
        let completion = local.clone();
        drop(local);
        unsafe {
            completion.ActivateCompleted(None).unwrap();
            assert_eq!(WaitForSingleObject(raw, 0), WAIT_OBJECT_0);
        }
    }

    #[test]
    #[ignore = "requires Windows process-loopback activation"]
    fn opens_process_loopback_excluding_the_test_process_without_changing_defaults() {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap(); }
        let result = activate_excluding_pid(std::process::id());
        drop(result.unwrap());
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn parses_and_normalizes_process_exclusion_list() {
        let parsed = parse_process_list(" QQ, Discord.exe ; WeChat\n# comment\nqq.exe ");
        assert_eq!(parsed, vec!["qq.exe", "discord.exe", "wechat.exe"]);
    }
}
