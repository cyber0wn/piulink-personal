#![cfg(windows)]

use std::{
    ffi::c_void,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::Mutex,
    thread,
};

use windows_sys::Win32::{
    Foundation::*,
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        },
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_WRITE_DATA, PIPE_ACCESS_DUPLEX, READ_CONTROL,
        SYNCHRONIZE,
    },
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        },
        StationsAndDesktops::{
            CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS,
            UOI_NAME,
        },
        Threading::{
            CreateEventW, CreateProcessW, GetCurrentProcess, OpenProcess, ResetEvent,
            ResumeThread, TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, INFINITE,
            PROCESS_DUP_HANDLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
        },
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

use crate::secure_capture_wire::{
    validate_request, CaptureSpawnRequest, CAPTURE_PIPE_PREFIX, CAPTURE_STATUS_ERROR,
    CAPTURE_STATUS_OK, MAX_CAPTURE_REQUEST_BYTES,
};

const IO_TIMEOUT_MS: u32 = 2_000;
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn win_check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn create_event() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    if raw.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

fn worker_alive(worker: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(worker.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn bind_pipe(id: &str, logon_sid: &str, first: bool) -> io::Result<OwnedHandle> {
    let name = wide(&format!("{CAPTURE_PIPE_PREFIX}{id}"));
    let access =
        FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;
    let sddl = wide(&format!(
        "O:SYG:SYD:P(A;;GA;;;SY)(A;;0x{access:08x};;;{logon_sid})"
    ));
    let mut descriptor = null_mut();
    win_check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let _allocation = LocalAllocation(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let flags = PIPE_ACCESS_DUPLEX
        | FILE_FLAG_OVERLAPPED
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            flags,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64,
            MAX_CAPTURE_REQUEST_BYTES as u32,
            IO_TIMEOUT_MS,
            &attributes,
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe) })
}

fn wait_overlapped(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    worker: &OwnedHandle,
    operation: &mut OVERLAPPED,
    timeout_ms: u32,
) -> io::Result<u32> {
    let handles = [io_event.as_raw_handle(), worker.as_raw_handle()];
    let wait = unsafe {
        WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout_ms)
    };
    if wait != WAIT_OBJECT_0 {
        unsafe {
            CancelIoEx(pipe.as_raw_handle(), operation);
            let mut discarded = 0;
            GetOverlappedResult(pipe.as_raw_handle(), operation, &mut discarded, 1);
        }
        return Err(io::Error::from(if wait == WAIT_TIMEOUT {
            io::ErrorKind::TimedOut
        } else {
            io::ErrorKind::BrokenPipe
        }));
    }
    let mut bytes = 0;
    win_check(unsafe {
        GetOverlappedResult(pipe.as_raw_handle(), operation, &mut bytes, 0)
    })?;
    Ok(bytes)
}

fn accept_client(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    worker: &OwnedHandle,
    worker_pid: u32,
) -> io::Result<bool> {
    unsafe { ResetEvent(io_event.as_raw_handle()) };
    let mut operation = OVERLAPPED {
        hEvent: io_event.as_raw_handle(),
        ..Default::default()
    };
    let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), &mut operation) };
    if connected == 0 {
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => {}
            ERROR_IO_PENDING => {
                wait_overlapped(pipe, io_event, worker, &mut operation, INFINITE)?;
            }
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
    let mut client_pid = 0;
    let known = unsafe {
        GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut client_pid) != 0
    };
    Ok(known && worker_alive(worker) && worker_pid != 0 && client_pid == worker_pid)
}

fn read_line_overlapped(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    worker: &OwnedHandle,
) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        unsafe { ResetEvent(io_event.as_raw_handle()) };
        let mut operation = OVERLAPPED {
            hEvent: io_event.as_raw_handle(),
            ..Default::default()
        };
        let mut read = 0;
        let ok = unsafe {
            ReadFile(
                pipe.as_raw_handle(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                &mut operation,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            read = wait_overlapped(pipe, io_event, worker, &mut operation, IO_TIMEOUT_MS)?;
        }
        if read == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        let slice = &chunk[..read as usize];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            if out.len() + pos > MAX_CAPTURE_REQUEST_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "capture request exceeds limit",
                ));
            }
            out.extend_from_slice(&slice[..pos]);
            return Ok(out);
        }
        if out.len() + slice.len() > MAX_CAPTURE_REQUEST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "capture request exceeds limit",
            ));
        }
        out.extend_from_slice(slice);
    }
}

fn write_reply(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    worker: &OwnedHandle,
    reply: [u8; 2],
) -> io::Result<()> {
    unsafe { ResetEvent(io_event.as_raw_handle()) };
    let mut operation = OVERLAPPED {
        hEvent: io_event.as_raw_handle(),
        ..Default::default()
    };
    let mut written = 0;
    let ok = unsafe {
        WriteFile(
            pipe.as_raw_handle(),
            reply.as_ptr(),
            reply.len() as u32,
            &mut written,
            &mut operation,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_IO_PENDING {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        written = wait_overlapped(pipe, io_event, worker, &mut operation, IO_TIMEOUT_MS)?;
    }
    if written as usize != reply.len() {
        return Err(io::Error::from(io::ErrorKind::WriteZero));
    }
    Ok(())
}

fn build_env_block(overrides: &[(String, String)]) -> Vec<u16> {
    let mut entries: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            !overrides
                .iter()
                .any(|(ok, _)| ok.eq_ignore_ascii_case(k))
        })
        .collect();
    for (k, v) in overrides {
        entries.push((k.clone(), v.clone()));
    }
    entries.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let mut block = Vec::new();
    for (k, v) in entries {
        block.extend(k.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v.encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn quote_command_line(exe: &Path, args: &[String]) -> Vec<u16> {
    let mut line = format!("\"{}\"", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line.encode_utf16().chain(Some(0)).collect()
}

struct BrokeredChild {
    process: OwnedHandle,
    job: OwnedHandle,
}

impl Drop for BrokeredChild {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 0);
            WaitForSingleObject(self.process.as_raw_handle(), 2_000);
        }
    }
}

fn resolve_capture_helper(current_exe: &Path) -> std::path::PathBuf {
    let packaged = current_exe
        .with_file_name("codecs")
        .join("piulink-dxgi-sdr.exe");
    if packaged.is_file() {
        packaged
    } else {
        current_exe.with_file_name("piulink-dxgi-sdr.exe")
    }
}

fn active_input_desktop_name() -> Option<String> {
    unsafe {
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if hdesk.is_null() {
            return None;
        }
        let mut bytes = 0u32;
        GetUserObjectInformationW(hdesk, UOI_NAME, null_mut(), 0, &mut bytes);
        let mut name = None;
        if bytes > 0 {
            let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
            if GetUserObjectInformationW(
                hdesk,
                UOI_NAME,
                buf.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            ) != 0
            {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                name = Some(String::from_utf16_lossy(&buf[..len]));
            }
        }
        CloseDesktop(hdesk);
        name
    }
}

fn spawn_capture_helper(
    worker_dup_handle: &OwnedHandle,
    req: &CaptureSpawnRequest,
) -> io::Result<BrokeredChild> {
    let helper = resolve_capture_helper(&std::env::current_exe()?);
    let helper_wide: Vec<u16> = helper.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut cmd_wide = quote_command_line(&helper, &req.args);
    let env_block = if req.env.is_empty() {
        None
    } else {
        Some(build_env_block(&req.env))
    };

    let _guard = SPAWN_LOCK
        .lock()
        .map_err(|_| io::Error::other("capture spawn lock poisoned"))?;

    let dup_from_worker = |remote_handle: u64| -> io::Result<OwnedHandle> {
        let mut local: HANDLE = null_mut();
        win_check(unsafe {
            DuplicateHandle(
                worker_dup_handle.as_raw_handle(),
                remote_handle as HANDLE,
                GetCurrentProcess(),
                &mut local,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        Ok(unsafe { OwnedHandle::from_raw_handle(local) })
    };

    let stdin_read = dup_from_worker(req.stdin_read)?;
    let stdout_write = dup_from_worker(req.stdout_write)?;
    let stderr_write = dup_from_worker(req.stderr_write)?;

    unsafe {
        let raw_job = CreateJobObjectW(null(), null());
        if raw_job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw_job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        win_check(SetInformationJobObject(
            raw_job,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ))?;

        let mut launch_on = |desktop_name: &str| -> io::Result<(OwnedHandle, OwnedHandle)> {
            let mut desktop_wide = wide(desktop_name);
            let mut si = STARTUPINFOW::default();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = desktop_wide.as_mut_ptr();
            si.dwFlags = STARTF_USESTDHANDLES;
            si.hStdInput = stdin_read.as_raw_handle();
            si.hStdOutput = stdout_write.as_raw_handle();
            si.hStdError = stderr_write.as_raw_handle();

            let mut pi = PROCESS_INFORMATION::default();
            let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
            win_check(CreateProcessW(
                helper_wide.as_ptr(),
                cmd_wide.as_mut_ptr(),
                null(),
                null(),
                1,
                flags,
                env_block
                    .as_ref()
                    .map_or(null(), |buf| buf.as_ptr().cast()),
                null(),
                &si,
                &mut pi,
            ))?;
            Ok((
                OwnedHandle::from_raw_handle(pi.hProcess),
                OwnedHandle::from_raw_handle(pi.hThread),
            ))
        };

        let prefer_default = active_input_desktop_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Default"));
        let (process, thread) = if prefer_default {
            launch_on("winsta0\\default").or_else(|_| launch_on("winsta0\\Winlogon"))?
        } else {
            launch_on("winsta0\\Winlogon").or_else(|_| launch_on("winsta0\\default"))?
        };
        drop(stdin_read);
        drop(stdout_write);
        drop(stderr_write);

        if let Err(err) = win_check(AssignProcessToJobObject(raw_job, process.as_raw_handle())) {
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(err);
        }
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            let err = io::Error::last_os_error();
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(err);
        }
        Ok(BrokeredChild { process, job })
    }
}

fn wait_for_pipe_close_or_exit(
    pipe: &OwnedHandle,
    io_event: &OwnedHandle,
    worker: &OwnedHandle,
    child: &BrokeredChild,
) {
    let mut byte = [0u8; 1];
    loop {
        unsafe { ResetEvent(io_event.as_raw_handle()) };
        let mut operation = OVERLAPPED {
            hEvent: io_event.as_raw_handle(),
            ..Default::default()
        };
        let mut read = 0;
        let ok = unsafe {
            ReadFile(
                pipe.as_raw_handle(),
                byte.as_mut_ptr(),
                1,
                &mut read,
                &mut operation,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                break;
            }
            let handles = [
                io_event.as_raw_handle(),
                child.process.as_raw_handle(),
                worker.as_raw_handle(),
            ];
            let wait = unsafe {
                WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE)
            };
            if wait != WAIT_OBJECT_0 {
                unsafe {
                    CancelIoEx(pipe.as_raw_handle(), &operation);
                    let mut discarded = 0;
                    GetOverlappedResult(pipe.as_raw_handle(), &operation, &mut discarded, 1);
                }
                break;
            }
            let mut bytes = 0;
            if unsafe { GetOverlappedResult(pipe.as_raw_handle(), &operation, &mut bytes, 0) } == 0
                || bytes == 0
            {
                break;
            }
        } else if read == 0 {
            break;
        }
    }
}

fn handle_client(pipe: OwnedHandle, worker_pid: u32) {
    let Ok(io_event) = create_event() else {
        return;
    };
    let raw_worker = unsafe { OpenProcess(PROCESS_DUP_HANDLE | SYNCHRONIZE, 0, worker_pid) };
    if raw_worker.is_null() {
        return;
    }
    let worker = unsafe { OwnedHandle::from_raw_handle(raw_worker) };

    let Ok(raw_line) = read_line_overlapped(&pipe, &io_event, &worker) else {
        unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
        return;
    };
    let req: Option<CaptureSpawnRequest> = serde_json::from_slice(&raw_line)
        .ok()
        .filter(validate_request);
    let Some(req) = req else {
        let _ = write_reply(&pipe, &io_event, &worker, [CAPTURE_STATUS_ERROR, 0]);
        unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
        return;
    };

    let child = match spawn_capture_helper(&worker, &req) {
        Ok(child) => child,
        Err(error) => {
            eprintln!("PiuLink secure capture broker could not start helper: {error}");
            let _ = write_reply(&pipe, &io_event, &worker, [CAPTURE_STATUS_ERROR, 0]);
            unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
            return;
        }
    };

    if write_reply(&pipe, &io_event, &worker, [CAPTURE_STATUS_OK, 1]).is_ok() {
        wait_for_pipe_close_or_exit(&pipe, &io_event, &worker, &child);
    }
    drop(child);
    unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
}

pub(crate) fn run_broker(id: &str, worker_pid: u32, logon_sid: &str) -> io::Result<()> {
    let parsed_id = uuid::Uuid::parse_str(id)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid capture broker id"))?;
    if worker_pid == 0 || !logon_sid.starts_with("S-1-") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid capture broker worker parameters",
        ));
    }
    let raw_worker = unsafe { OpenProcess(SYNCHRONIZE, 0, worker_pid) };
    if raw_worker.is_null() {
        return Err(io::Error::last_os_error());
    }
    let worker = unsafe { OwnedHandle::from_raw_handle(raw_worker) };
    let io_event = create_event()?;
    let id_str = parsed_id.to_string();
    let mut pipe = bind_pipe(&id_str, logon_sid, true)?;
    while worker_alive(&worker) {
        match accept_client(&pipe, &io_event, &worker, worker_pid) {
            Ok(true) => {
                let connected = pipe;
                pipe = bind_pipe(&id_str, logon_sid, false)?;
                thread::spawn(move || handle_client(connected, worker_pid));
            }
            Ok(false) => {
                let _ = write_reply(&pipe, &io_event, &worker, [CAPTURE_STATUS_ERROR, 0]);
                unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
            }
            Err(_) => {
                if !worker_alive(&worker) {
                    break;
                }
            }
        }
    }
    Ok(())
}
