#[cfg(not(windows))]
fn main() {
    eprintln!("piulink-stream-service is only used by the Windows Host backend.");
    std::process::exit(1);
}

#[cfg(windows)]
use std::{
    ffi::{OsStr, OsString},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::*,
    Security::{
        Authorization::*, DuplicateTokenEx, SecurityImpersonation, SetTokenInformation,
        TokenPrimary, TokenSessionId, TokenUIAccess, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS,
    },
    System::{
        Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS},
        Environment::*,
        JobObjects::*,
        RemoteDesktop::*,
        Services::*,
        Threading::*,
    },
};

#[cfg(windows)]
#[path = "../owned_vdd_broker.rs"]
mod owned_vdd_broker;
#[cfg(windows)]
use owned_vdd_broker::{OwnedDisplayBroker, OwnedDisplayPipe};
#[cfg(windows)]
#[path = "../secure_input_wire.rs"]
mod secure_input_wire;
#[cfg(windows)]
#[path = "../secure_input_broker.rs"]
mod secure_input_broker;
#[cfg(windows)]
#[path = "../secure_capture_wire.rs"]
mod secure_capture_wire;
#[cfg(windows)]
#[path = "../secure_capture_broker.rs"]
mod secure_capture_broker;
#[cfg(windows)]
#[path = "../service_sunshine_conflict.rs"]
mod sunshine_conflict;

#[cfg(windows)]
static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static ALLOW_SINGLE_ACTIVE_WTS: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn select_session(
    console: u32,
    allow_single_active_wts: bool,
    fallback: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    match console {
        0 => None,
        u32::MAX if allow_single_active_wts => fallback(),
        u32::MAX => None,
        attached => Some(attached),
    }
}

#[cfg(windows)]
fn unique_active_session(sessions: &[WTS_SESSION_INFOW]) -> Option<u32> {
    let mut active = sessions.iter().filter(|session| {
        session.State == WTSActive && session.SessionId != 0 && session.SessionId != u32::MAX
    });
    let candidate = active.next()?;
    active.next().is_none().then_some(candidate.SessionId)
}

#[cfg(windows)]
fn enumerate_active_session() -> Option<u32> {
    let mut sessions = null_mut();
    let mut count = 0;
    let enumerated = unsafe {
        WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sessions, &mut count)
    };
    if enumerated == 0 || sessions.is_null() {
        return None;
    }
    // WTS owns the array until WTSFreeMemory. Selection only copies a session ID.
    let selected =
        unique_active_session(unsafe { std::slice::from_raw_parts(sessions, count as usize) });
    unsafe { WTSFreeMemory(sessions.cast()) };
    selected
}

#[cfg(windows)]
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
#[cfg(windows)]
fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(windows)]
struct Environment(*mut std::ffi::c_void);
#[cfg(windows)]
impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            DestroyEnvironmentBlock(self.0);
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if let Some(info) = unsafe { info.as_ref() } {
        if let Some(record) = unsafe { info.ExceptionRecord.as_ref() } {
            let program_data = std::env::var_os("ProgramData")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"));
            let dir = program_data.join("PiuLink");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(
                dir.join("service-crash.log"),
                format!(
                    "code=0x{:08X} addr={:p} flags=0x{:X}\n",
                    record.ExceptionCode, record.ExceptionAddress, record.ExceptionFlags
                ),
            );
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

#[cfg(windows)]
struct ProcThreadAttrList(Vec<usize>);

#[cfg(windows)]
impl ProcThreadAttrList {
    fn desktop_app_breakaway() -> Option<Self> {
        let mut size = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return None;
        }
        let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = buf.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return None;
        }
        // Win32 retains this pointer until DeleteProcThreadAttributeList.
        static POLICY: u32 = 0x01 | 0x04; // DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE | OVERRIDE
        if unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize,
                std::ptr::from_ref(&POLICY).cast_mut().cast(),
                size_of::<u32>(),
                null_mut(),
                null_mut(),
            )
        } == 0
        {
            unsafe { DeleteProcThreadAttributeList(list) };
            return None;
        }
        Some(Self(buf))
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

#[cfg(windows)]
impl Drop for ProcThreadAttrList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) };
    }
}

#[cfg(windows)]
fn extract_env_var(block: *const u16, key: &str) -> Option<OsString> {
    if block.is_null() {
        return None;
    }
    let mut offset = 0usize;
    loop {
        let mut len = 0usize;
        while unsafe { *block.add(offset + len) } != 0 {
            len += 1;
        }
        if len == 0 {
            break;
        }
        let slice = unsafe { std::slice::from_raw_parts(block.add(offset), len) };
        let entry = String::from_utf16_lossy(slice);
        if let Some((k, v)) = entry.split_once('=') {
            if k.eq_ignore_ascii_case(key) && !v.is_empty() {
                return Some(OsString::from(v));
            }
        }
        offset += len + 1;
    }
    None
}

#[cfg(windows)]
fn build_env_block_with_overrides(
    base_block: *const u16,
    overrides: &[(&str, &OsStr)],
) -> Vec<u16> {
    let mut entries: Vec<(String, String)> = Vec::new();
    if !base_block.is_null() {
        let mut offset = 0usize;
        loop {
            let mut len = 0usize;
            while unsafe { *base_block.add(offset + len) } != 0 {
                len += 1;
            }
            if len == 0 {
                break;
            }
            let slice = unsafe { std::slice::from_raw_parts(base_block.add(offset), len) };
            let entry = String::from_utf16_lossy(slice);
            if let Some((k, v)) = entry.split_once('=') {
                if !overrides.iter().any(|(ok, _)| ok.eq_ignore_ascii_case(k)) {
                    entries.push((k.to_string(), v.to_string()));
                }
            }
            offset += len + 1;
        }
    }
    for (k, v) in overrides {
        entries.push(((*k).to_string(), v.to_string_lossy().into_owned()));
    }
    entries.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let mut out = Vec::new();
    for (k, v) in entries {
        out.extend(k.encode_utf16());
        out.push(b'=' as u16);
        out.extend(v.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

#[cfg(windows)]
fn prelogin_profile_record_path() -> std::path::PathBuf {
    let program_data = std::env::var_os("ProgramData")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"));
    program_data.join("PiuLink").join("prelogin-profile.txt")
}

#[cfg(windows)]
fn save_prelogin_local_app_data(token: &OwnedHandle) {
    let mut env = null_mut();
    if unsafe { CreateEnvironmentBlock(&mut env, token.as_raw_handle(), 0) } == 0 || env.is_null() {
        return;
    }
    let _guard = Environment(env);
    let Some(local_app_data) = extract_env_var(env.cast(), "LOCALAPPDATA") else {
        return;
    };
    let path = std::path::PathBuf::from(&local_app_data);
    if !path.is_absolute() {
        return;
    }
    let record = prelogin_profile_record_path();
    if let Some(parent) = record.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(sid) = owned_vdd_broker::user_sid(token) {
        let _ = std::fs::write(&record, format!("{sid}\n{}", path.display()));
    }
}

#[cfg(windows)]
fn load_prelogin_local_app_data() -> Option<(std::path::PathBuf, Option<String>)> {
    let raw = std::fs::read_to_string(prelogin_profile_record_path()).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Older installations recorded the path alone. They can still start on the
    // lock screen, but must replace the worker at the next interactive sign-in.
    let (path, owner) = match trimmed.split_once('\n') {
        Some((sid, path)) => (path, Some(sid.trim().to_owned())),
        None => (trimmed, None),
    };
    let path = std::path::PathBuf::from(path);
    (path.is_absolute() && path.join("PiuLink").join("RustHost").is_dir()).then_some((path, owner))
}

#[cfg(windows)]
fn launch_in_session(
    token: &OwnedHandle,
    executable: &Path,
    arguments: &str,
    flags: u32,
) -> io::Result<(OwnedHandle, OwnedHandle)> {
    launch_in_session_ex(token, executable, arguments, flags, "winsta0\\default", &[])
}

#[cfg(windows)]
fn launch_in_session_ex(
    token: &OwnedHandle,
    executable: &Path,
    arguments: &str,
    flags: u32,
    desktop_name: &str,
    extra_env: &[(&str, &OsStr)],
) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let app = wide(executable.as_os_str());
    let cwd = wide(executable.parent().unwrap().as_os_str());
    let mut command = OsString::from("\"");
    command.push(executable.as_os_str());
    command.push("\" ");
    command.push(arguments);
    let mut args = wide(&command);
    let mut desktop = wide(OsStr::new(desktop_name));
    unsafe {
        let mut env = null_mut();
        checked(CreateEnvironmentBlock(&mut env, token.as_raw_handle(), 0))?;
        let environment = Environment(env);
        let mut custom_env = if extra_env.is_empty() {
            None
        } else {
            Some(build_env_block_with_overrides(environment.0.cast(), extra_env))
        };
        let env_ptr = custom_env
            .as_mut()
            .map(|buf| buf.as_mut_ptr().cast())
            .unwrap_or(environment.0);
        let mut info = PROCESS_INFORMATION::default();
        if let Some(mut attrs) = ProcThreadAttrList::desktop_app_breakaway() {
            let startup_ex = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW {
                    cb: size_of::<STARTUPINFOEXW>() as u32,
                    lpDesktop: desktop.as_mut_ptr(),
                    ..Default::default()
                },
                lpAttributeList: attrs.as_mut_ptr(),
            };
            let result = CreateProcessAsUserW(
                token.as_raw_handle(),
                app.as_ptr(),
                args.as_mut_ptr(),
                null(),
                null(),
                0,
                flags | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                env_ptr,
                cwd.as_ptr(),
                (&startup_ex as *const STARTUPINFOEXW).cast(),
                &mut info,
            );
            if result != 0 {
                return Ok((
                    OwnedHandle::from_raw_handle(info.hProcess),
                    OwnedHandle::from_raw_handle(info.hThread),
                ));
            }
        }

        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        checked(CreateProcessAsUserW(
            token.as_raw_handle(),
            app.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            flags | CREATE_UNICODE_ENVIRONMENT,
            env_ptr,
            cwd.as_ptr(),
            &startup,
            &mut info,
        ))?;
        Ok((
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
        ))
    }
}

#[cfg(windows)]
fn token_with_ui_access(token: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut duplicated = null_mut();
    checked(unsafe {
        DuplicateTokenEx(
            token.as_raw_handle(),
            TOKEN_ALL_ACCESS,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut duplicated,
        )
    })?;
    let duplicated = unsafe { OwnedHandle::from_raw_handle(duplicated) };
    let ui_access: u32 = 1;
    checked(unsafe {
        SetTokenInformation(
            duplicated.as_raw_handle(),
            TokenUIAccess,
            (&ui_access as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    })?;
    Ok(duplicated)
}

#[cfg(windows)]
fn system_session_token(session: u32) -> io::Result<OwnedHandle> {
    let mut current = null_mut();
    checked(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut current) })?;
    let current = unsafe { OwnedHandle::from_raw_handle(current) };
    let mut duplicated = null_mut();
    checked(unsafe {
        DuplicateTokenEx(
            current.as_raw_handle(),
            TOKEN_ALL_ACCESS,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut duplicated,
        )
    })?;
    let duplicated = unsafe { OwnedHandle::from_raw_handle(duplicated) };
    checked(unsafe {
        SetTokenInformation(
            duplicated.as_raw_handle(),
            TokenSessionId,
            (&session as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    })?;
    let ui_access: u32 = 1;
    let _ = unsafe {
        SetTokenInformation(
            duplicated.as_raw_handle(),
            TokenUIAccess,
            (&ui_access as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    Ok(duplicated)
}

#[cfg(windows)]
const GRACEFUL_STOP_MS: u32 = 20_000;

#[cfg(windows)]
fn await_graceful_exit(signal: impl FnOnce() -> bool, wait: impl FnOnce(u32) -> bool) -> bool {
    signal() && wait(GRACEFUL_STOP_MS)
}

#[cfg(windows)]
enum SignIn {
    Unchanged,
    Adopted,
    Restart,
}

#[cfg(windows)]
struct Worker {
    session: u32,
    token: OwnedHandle,
    prelogin: bool,
    user_signed_in: bool,
    prelogin_owner: Option<String>,
    stop_event: OwnedHandle,
    child: Option<Child>,
    display_broker: Option<OwnedDisplayBroker>,
    secure_input_helper: Option<Child>,
    prelogin_bridge: Option<Child>,
    prelogin_handoff_event: Option<OwnedHandle>,
}

#[cfg(windows)]
struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
}

#[cfg(windows)]
impl Child {
    fn start(token: &OwnedHandle, arguments: &str) -> io::Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("piulink-stream-host.exe");
        Self::start_executable(token, &executable, arguments)
    }

    fn start_executable(
        token: &OwnedHandle,
        executable: &Path,
        arguments: &str,
    ) -> io::Result<Self> {
        Self::start_ex(token, executable, arguments, "winsta0\\default", &[])
    }

    fn start_ex(
        token: &OwnedHandle,
        executable: &Path,
        arguments: &str,
        desktop_name: &str,
        extra_env: &[(&str, &OsStr)],
    ) -> io::Result<Self> {
        unsafe {
            let raw_job = CreateJobObjectW(null(), null());
            if raw_job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw_job);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            checked(SetInformationJobObject(
                raw_job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            ))?;
            let (process, thread) = launch_in_session_ex(
                token,
                executable,
                arguments,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                desktop_name,
                extra_env,
            )?;
            if let Err(e) = checked(AssignProcessToJobObject(raw_job, process.as_raw_handle())) {
                TerminateProcess(process.as_raw_handle(), 1);
                return Err(e);
            }
            if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { process, job })
        }
    }
}
#[cfg(windows)]
impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 0);
            WaitForSingleObject(self.process.as_raw_handle(), 5000);
        }
    }
}
#[cfg(windows)]
impl Worker {
    fn create_named_event(event_name: &str) -> io::Result<OwnedHandle> {
        let name = wide(OsStr::new(event_name));
        // Session 0 owns and signals the event. The worker/bridge can wait and verify its owner.
        let dacl = wide(OsStr::new("O:SYD:P(A;;GA;;;SY)(A;;0x00120000;;;IU)"));
        let mut descriptor = null_mut();
        checked(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                dacl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        unsafe { SetLastError(0) };
        let event = unsafe { CreateEventW(&attributes, 1, 0, name.as_ptr()) };
        let status = unsafe { GetLastError() };
        unsafe { LocalFree(descriptor) };
        if event.is_null() {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(event) };
        if status == ERROR_ALREADY_EXISTS {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        Ok(handle)
    }

    fn create_stop_event(id: &uuid::Uuid) -> io::Result<OwnedHandle> {
        Self::create_named_event(&format!("Global\\PiuLinkRustStop-{id}"))
    }

    fn start(session: u32) -> io::Result<Self> {
        let mut raw = null_mut();
        let user_token_res = checked(unsafe { WTSQueryUserToken(session, &mut raw) });
        if let Err(err) = user_token_res {
            if err.raw_os_error() == Some(ERROR_NO_TOKEN as i32) {
                return Self::start_prelogin(session);
            }
            return Err(err);
        }
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        save_prelogin_local_app_data(&token);
        let id = uuid::Uuid::new_v4();
        let stop_event = Self::create_stop_event(&id)?;
        // Create the first pipe instance before revealing the worker generation ID.
        let display_pipe = OwnedDisplayPipe::bind(&id.to_string(), &token);
        let ui_token = match token_with_ui_access(&token) {
            Ok(elevated_ui) => Some(elevated_ui),
            Err(error) => {
                eprintln!(
                    "PiuLink service: could not enable TokenUIAccess for interactive host worker ({error}); elevated prompts may block remote input"
                );
                None
            }
        };
        let child = match ui_token.as_ref() {
            Some(elevated_ui) => Child::start(elevated_ui, &format!("--installed --service-stop {id}"))
                .or_else(|_| Child::start(&token, &format!("--installed --service-stop {id}")))?,
            None => Child::start(&token, &format!("--installed --service-stop {id}"))?,
        };
        // A broker bind error disables device operations for this generation.
        let display_broker = display_pipe
            .and_then(|pipe| pipe.serve(&child.process))
            .ok();
        let secure_input_helper = Self::start_secure_input_helper(session, &id, &token, &child.process, None);
        Ok(Self {
            session,
            token,
            prelogin: false,
            user_signed_in: true,
            prelogin_owner: None,
            stop_event,
            child: Some(child),
            display_broker,
            secure_input_helper,
            prelogin_bridge: None,
            prelogin_handoff_event: None,
        })
    }

    fn start_prelogin(session: u32) -> io::Result<Self> {
        let (local_app_data, prelogin_owner) = load_prelogin_local_app_data()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no saved user profile for pre-login streaming"))?;
        let token = system_session_token(session)?;
        let id = uuid::Uuid::new_v4();
        let stop_event = Self::create_stop_event(&id)?;
        let handoff_event_name = format!("Global\\PiuLinkPreloginHandoff-{id}");
        let prelogin_handoff_event = Self::create_named_event(&handoff_event_name).ok();
        let display_pipe = OwnedDisplayPipe::bind(&id.to_string(), &token);
        let host_exe = std::env::current_exe()?.with_file_name("piulink-stream-host.exe");
        let prelogin_token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let extra_env = [
            ("LOCALAPPDATA", local_app_data.as_os_str()),
            ("PIULINK_PROFILE_LOCALAPPDATA", local_app_data.as_os_str()),
            ("PIULINK_PRELOGIN_ADMIN_TOKEN", OsStr::new(&prelogin_token)),
        ];
        let args = format!("--installed --service-stop {id}");
        let child = Child::start_ex(&token, &host_exe, &args, "winsta0\\Winlogon", &extra_env)
            .or_else(|_| Child::start_ex(&token, &host_exe, &args, "winsta0\\default", &extra_env))?;
        let display_broker = display_pipe
            .and_then(|pipe| pipe.serve(&child.process))
            .ok();
        let secure_input_helper =
            Self::start_secure_input_helper(session, &id, &token, &child.process, Some("S-1-5-18"));
        let prelogin_bridge = Self::start_prelogin_bridge(
            &token,
            &local_app_data,
            &prelogin_token,
            prelogin_handoff_event.as_ref().map(|_| handoff_event_name.as_str()),
        );
        Ok(Self {
            session,
            token,
            prelogin: true,
            user_signed_in: false,
            prelogin_owner,
            stop_event,
            child: Some(child),
            display_broker,
            secure_input_helper,
            prelogin_bridge,
            prelogin_handoff_event,
        })
    }

    fn start_prelogin_bridge(
        token: &OwnedHandle,
        local_app_data: &Path,
        prelogin_token: &str,
        handoff_event_name: Option<&str>,
    ) -> Option<Child> {
        let service = std::env::current_exe().ok()?;
        let install_root = service.parent().and_then(Path::parent)?;
        let host_ui = install_root.join("PiuLink.Host.exe");
        if !host_ui.is_file() {
            return None;
        }
        let mut extra_env: Vec<(&str, &OsStr)> = vec![
            ("LOCALAPPDATA", local_app_data.as_os_str()),
            ("PIULINK_PROFILE_LOCALAPPDATA", local_app_data.as_os_str()),
            ("PIULINK_PRELOGIN_ADMIN_TOKEN", OsStr::new(prelogin_token)),
        ];
        if let Some(event_name) = handoff_event_name {
            extra_env.push(("PIULINK_PRELOGIN_HANDOFF_EVENT", OsStr::new(event_name)));
        }
        match Child::start_ex(token, &host_ui, "--prelogin-bridge", "winsta0\\default", &extra_env) {
            Ok(bridge) => Some(bridge),
            Err(error) => {
                eprintln!("PiuLink service: could not start pre-login bridge ({error})");
                None
            }
        }
    }

    fn start_secure_input_helper(
        session: u32,
        id: &uuid::Uuid,
        user_token: &OwnedHandle,
        worker_process: &OwnedHandle,
        explicit_sid: Option<&str>,
    ) -> Option<Child> {
        let worker_pid = unsafe { GetProcessId(worker_process.as_raw_handle()) };
        if worker_pid == 0 {
            return None;
        }
        let sid = match explicit_sid {
            Some(s) => s.to_string(),
            None => match owned_vdd_broker::logon_sid(user_token) {
                Ok(sid) => sid,
                Err(error) => {
                    eprintln!("PiuLink service: could not read worker logon SID for secure input broker ({error})");
                    return None;
                }
            },
        };
        let sys_token = match system_session_token(session) {
            Ok(token) => token,
            Err(error) => {
                eprintln!("PiuLink service: could not create SYSTEM session token for secure input broker ({error})");
                return None;
            }
        };
        let service_exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                eprintln!("PiuLink service: could not locate service executable for secure input broker ({error})");
                return None;
            }
        };
        let args = format!("--secure-input-broker {id} {worker_pid} {sid}");
        match Child::start_executable(&sys_token, &service_exe, &args) {
            Ok(helper) => Some(helper),
            Err(error) => {
                eprintln!(
                    "PiuLink service: could not start SYSTEM secure input broker ({error}); UAC/Winlogon prompts may block remote input"
                );
                None
            }
        }
    }

    fn exited(&self) -> bool {
        let child = self.child.as_ref().unwrap();
        unsafe { WaitForSingleObject(child.process.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }

    fn launch_tray_with_token(token: &OwnedHandle) -> io::Result<()> {
        let service = std::env::current_exe()?;
        let install_root = service
            .parent()
            .and_then(Path::parent)
            .ok_or(io::ErrorKind::NotFound)?;
        // The UI runs with the signed-in user's token and owns its own lifetime.
        let executable = install_root.join("PiuLink.Host.exe");
        launch_in_session(token, &executable, "--sign-in", 0)?;
        Ok(())
    }

    fn launch_tray(&self) -> io::Result<()> {
        if self.prelogin {
            return Ok(());
        }
        Self::launch_tray_with_token(&self.token)
    }

    fn check_prelogin_sign_in(&mut self) -> SignIn {
        if !self.prelogin {
            return SignIn::Unchanged;
        }
        let mut raw = null_mut();
        if unsafe { WTSQueryUserToken(self.session, &mut raw) } == 0 || raw.is_null() {
            return if self.user_signed_in { SignIn::Restart } else { SignIn::Unchanged };
        }
        let user_token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let owner = owned_vdd_broker::user_sid(&user_token);
        if !owner.is_ok_and(|sid| self.prelogin_owner.as_ref() == Some(&sid)) {
            return SignIn::Restart;
        }
        if self.user_signed_in {
            return SignIn::Unchanged;
        }
        save_prelogin_local_app_data(&user_token);
        // Signal the pre-login WAN invite bridge to release TCP 48011 and stop polling
        // rendezvous for new offers, while keeping any active P2P tunnel alive across
        // the Winlogon -> user desktop sign-in transition so live streams do not freeze.
        if let Some(handoff) = self.prelogin_handoff_event.as_ref() {
            unsafe { SetEvent(handoff.as_raw_handle()) };
            if let Some(bridge) = self.prelogin_bridge.as_ref() {
                if unsafe { WaitForSingleObject(bridge.process.as_raw_handle(), 300) } == WAIT_OBJECT_0 {
                    drop(self.prelogin_bridge.take());
                }
            }
        } else {
            drop(self.prelogin_bridge.take());
        }
        let _ = Self::launch_tray_with_token(&user_token);
        self.user_signed_in = true;
        SignIn::Adopted
    }

    fn reap_exited_prelogin_bridge(&mut self) {
        let exited = self.prelogin_bridge.as_ref().is_some_and(|bridge| {
            unsafe { WaitForSingleObject(bridge.process.as_raw_handle(), 0) != WAIT_TIMEOUT }
        });
        if exited {
            drop(self.prelogin_bridge.take());
        }
    }
}

#[cfg(windows)]
impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.prelogin_bridge.take());
        drop(self.secure_input_helper.take());
        drop(self.display_broker.take());
        let Some(child) = self.child.take() else {
            return;
        };
        let mut code = 1;
        let exited = await_graceful_exit(
            || unsafe { SetEvent(self.stop_event.as_raw_handle()) != 0 },
            |ms| unsafe { WaitForSingleObject(child.process.as_raw_handle(), ms) == WAIT_OBJECT_0 },
        );
        let clean = exited
            && unsafe { GetExitCodeProcess(child.process.as_raw_handle(), &mut code) } != 0
            && code == 0;
        drop(child); // Reap the job, including any remaining capture or application processes.
        if !clean {
            // Use the original account even if another console user is now active.
            if let Ok(repair) = Child::start(&self.token, "--recover-worker-state") {
                unsafe { WaitForSingleObject(repair.process.as_raw_handle(), 4000) };
            }
        }
    }
}
#[cfg(windows)]
unsafe extern "system" fn control(
    code: u32,
    _: u32,
    _: *mut std::ffi::c_void,
    _: *mut std::ffi::c_void,
) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => STOP.store(true, Ordering::Release),
        SERVICE_CONTROL_INTERROGATE => {}
        _ => return ERROR_CALL_NOT_IMPLEMENTED,
    }
    NO_ERROR
}
#[cfg(windows)]
unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let name = wide(OsStr::new("PiuLinkRustStream"));
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), null_mut()) };
    if handle.is_null() {
        return;
    }
    let report = |state, controls, hint| {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls,
            dwWaitHint: hint,
            ..Default::default()
        };
        unsafe { SetServiceStatus(handle, &status) }
    };
    report(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
    );
    owned_vdd_broker::heal_failed_mttvdd_on_startup();
    let mut worker: Option<Worker> = None;
    let mut tray_session = None;
    let mut retry = std::time::Instant::now();
    let allow_single_active_wts = ALLOW_SINGLE_ACTIVE_WTS.load(Ordering::Acquire);
    while !STOP.load(Ordering::Acquire) {
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        let session = select_session(console, allow_single_active_wts, enumerate_active_session);
        if worker
            .as_ref()
            .is_some_and(|w| Some(w.session) != session || w.exited())
        {
            worker.take();
        }
        if let Some(session) =
            session.filter(|_| worker.is_none() && std::time::Instant::now() >= retry)
        {
            // PiuLink Rust Host uses its dedicated 48984-49010 port block and can run
            // side-by-side with an independent Sunshine installation on 47984-48010.
            worker = Worker::start(session).ok();
            retry = std::time::Instant::now() + Duration::from_secs(5);
        }
        if let Some(active) = worker.as_mut() {
            active.reap_exited_prelogin_bridge();
            match active.check_prelogin_sign_in() {
                SignIn::Restart => {
                    worker.take();
                    tray_session = None;
                    retry = std::time::Instant::now();
                    continue;
                }
                SignIn::Adopted => tray_session = Some(active.session),
                SignIn::Unchanged if !active.prelogin && Some(active.session) != tray_session => {
                    tray_session = Some(active.session);
                    let _ = active.launch_tray();
                }
                SignIn::Unchanged => {}
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
    report(SERVICE_STOP_PENDING, 0, GRACEFUL_STOP_MS + 15_000);
    drop(worker);
    report(SERVICE_STOPPED, 0, 0);
}
#[cfg(windows)]
fn main() -> io::Result<()> {
    unsafe { SetUnhandledExceptionFilter(Some(unhandled_exception_filter)) };
    let cli_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if cli_args.len() == 4 && cli_args[0] == "--secure-input-broker" {
        let id = cli_args[1].to_string_lossy();
        let worker_pid: u32 = cli_args[2]
            .to_string_lossy()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid worker pid"))?;
        let logon_sid = cli_args[3].to_string_lossy();
        return secure_input_broker::run_broker(&id, worker_pid, &logon_sid);
    }
    if cli_args
        .first()
        .is_some_and(|arg| arg == "--check-sunshine-conflict")
    {
        println!("clear");
        return Ok(());
    }
    ALLOW_SINGLE_ACTIVE_WTS.store(
        std::env::args_os()
            .skip(1)
            .any(|arg| arg == "--allow-single-active-wts"),
        Ordering::Release,
    );
    let mut name = wide(OsStr::new("PiuLinkRustStream"));
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    checked(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) })
}

#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: u32, state: WTS_CONNECTSTATE_CLASS) -> WTS_SESSION_INFOW {
        WTS_SESSION_INFOW {
            SessionId: id,
            pWinStationName: null_mut(),
            State: state,
        }
    }

    #[test]
    fn desktop_policy_list_can_launch_a_child_after_the_builder_returns() {
        let mut attributes = ProcThreadAttrList::desktop_app_breakaway().expect("desktop policy");
        let app = std::env::current_exe().unwrap();
        let app_name = wide(app.as_os_str());
        let mut args = wide(OsStr::new(&format!("\"{}\" --help", app.display())));
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW { cb: size_of::<STARTUPINFOEXW>() as u32, ..Default::default() },
            lpAttributeList: attributes.as_mut_ptr(),
        };
        let mut info = PROCESS_INFORMATION::default();
        unsafe {
            checked(CreateProcessW(app_name.as_ptr(), args.as_mut_ptr(), null(), null(), 0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, null(), null(),
                (&startup as *const STARTUPINFOEXW).cast(), &mut info)).unwrap();
            let process = OwnedHandle::from_raw_handle(info.hProcess);
            let _thread = OwnedHandle::from_raw_handle(info.hThread);
            assert_eq!(WaitForSingleObject(process.as_raw_handle(), 5000), WAIT_OBJECT_0);
            let mut code = 1;
            checked(GetExitCodeProcess(process.as_raw_handle(), &mut code)).unwrap();
            assert_eq!(code, 0);
        }
    }

    #[test]
    fn attached_console_never_uses_the_fallback() {
        assert_eq!(
            select_session(3, true, || panic!("WTS fallback used")),
            Some(3)
        );
        assert_eq!(
            select_session(3, false, || panic!("WTS fallback used")),
            Some(3)
        );
    }

    #[test]
    fn no_console_requires_opt_in_and_zero_is_never_interactive() {
        assert_eq!(
            select_session(u32::MAX, false, || panic!("WTS fallback used")),
            None
        );
        assert_eq!(
            select_session(0, true, || panic!("WTS fallback used")),
            None
        );
    }

    #[test]
    fn fallback_uses_only_the_unique_active_nonzero_session() {
        let sessions = [
            session(0, WTSActive),
            session(u32::MAX, WTSActive),
            session(2, WTSDisconnected),
            session(3, WTSConnected),
            session(4, WTSListen),
            session(1, WTSActive),
        ];
        assert_eq!(
            select_session(u32::MAX, true, || unique_active_session(&sessions)),
            Some(1)
        );
        assert_eq!(unique_active_session(&sessions[..5]), None);
    }

    #[test]
    fn fallback_refuses_ambiguous_or_unavailable_sessions() {
        let sessions = [session(2, WTSActive), session(1, WTSActive)];
        assert_eq!(
            select_session(u32::MAX, true, || unique_active_session(&sessions)),
            None
        );
        assert_eq!(select_session(u32::MAX, true, || None), None);
    }
}
