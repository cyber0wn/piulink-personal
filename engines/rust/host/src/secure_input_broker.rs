#![cfg(windows)]

use std::{
    ffi::c_void,
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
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
        LibraryLoader::{GetProcAddress, LoadLibraryW},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
            PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
        },
        Power::{SetThreadExecutionState, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED},
        StationsAndDesktops::{
            CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
            SetThreadDesktop, DESKTOP_CREATEWINDOW, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALPLAYBACK,
            DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS, HDESK, UOI_NAME,
        },
        Threading::{
            CreateEventW, GetCurrentThreadId, OpenProcess, ResetEvent, WaitForMultipleObjects,
            WaitForSingleObject, INFINITE,
        },
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
    UI::{
        HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
        WindowsAndMessaging::{SendNotifyMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND},
    },
};

use crate::secure_input_wire::{
    to_win32_input, LastReply, Request, MAX_REQUEST_BYTES, PIPE_PREFIX, REPLY_BYTES,
    STATUS_ERROR, STATUS_OK,
};

const IO_TIMEOUT_MS: u32 = 1_000;
const SECURE_DESKTOP_ACCESS: u32 = DESKTOP_READOBJECTS
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_CREATEWINDOW
    | DESKTOP_HOOKCONTROL
    | DESKTOP_SWITCHDESKTOP
    | DESKTOP_JOURNALPLAYBACK;
const FALLBACK_DESKTOP_ACCESS: u32 =
    DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_CREATEWINDOW | DESKTOP_JOURNALPLAYBACK;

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

fn event() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    if raw.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

struct DesktopGuard {
    attached: Option<HDESK>,
}

impl DesktopGuard {
    fn new() -> Self {
        Self { attached: None }
    }

    fn sync_to_input_desktop(&mut self, winlogon_only: bool) -> bool {
        let mut hdesk = unsafe { OpenInputDesktop(0, 0, SECURE_DESKTOP_ACCESS) };
        if hdesk.is_null() {
            hdesk = unsafe { OpenInputDesktop(0, 0, FALLBACK_DESKTOP_ACCESS) };
        }
        if hdesk.is_null() {
            return false;
        }
        if winlogon_only && !desktop_name(hdesk).is_some_and(|name| {
            String::from_utf16_lossy(&name).eq_ignore_ascii_case("Winlogon")
        }) {
            unsafe { CloseDesktop(hdesk) };
            return false;
        }
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if same_desktop_name(current, hdesk) {
            unsafe { CloseDesktop(hdesk) };
            return true;
        }
        if unsafe { SetThreadDesktop(hdesk) } == 0 {
            unsafe { CloseDesktop(hdesk) };
            return false;
        }
        if let Some(previous) = self.attached.replace(hdesk) {
            unsafe { CloseDesktop(previous) };
        }
        true
    }
}

impl Drop for DesktopGuard {
    fn drop(&mut self) {
        if let Some(hdesk) = self.attached.take() {
            unsafe { CloseDesktop(hdesk) };
        }
    }
}

fn desktop_name(handle: HDESK) -> Option<Vec<u16>> {
    if handle.is_null() {
        return None;
    }
    let mut bytes = 0;
    unsafe { GetUserObjectInformationW(handle, UOI_NAME, null_mut(), 0, &mut bytes) };
    if bytes == 0 {
        return None;
    }
    let mut name = vec![0u16; (bytes as usize).div_ceil(2)];
    if unsafe {
        GetUserObjectInformationW(handle, UOI_NAME, name.as_mut_ptr().cast(), bytes, &mut bytes)
    } == 0
    {
        return None;
    }
    if let Some(end) = name.iter().position(|&unit| unit == 0) {
        name.truncate(end);
    }
    Some(name)
}

fn same_desktop_name(a: HDESK, b: HDESK) -> bool {
    match (desktop_name(a), desktop_name(b)) {
        (Some(lhs), Some(rhs)) => lhs == rhs,
        _ => false,
    }
}

fn trigger_sas() -> bool {
    let lib_name = wide("sas.dll");
    let module = unsafe { LoadLibraryW(lib_name.as_ptr()) };
    if module.is_null() {
        return false;
    }
    let proc = unsafe { GetProcAddress(module, b"SendSAS\0".as_ptr()) };
    let Some(proc) = proc else {
        return false;
    };
    let send_sas: unsafe extern "system" fn(i32) = unsafe { std::mem::transmute(proc) };
    unsafe { send_sas(0) };
    true
}

fn wake_display_on_desktop() {
    unsafe {
        let _ = SetThreadExecutionState(ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER as usize, -1);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn bind_pipe(id: &str, logon_sid: &str) -> io::Result<OwnedHandle> {
    let name = wide(&format!("{PIPE_PREFIX}{id}"));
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
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            REPLY_BYTES as u32,
            MAX_REQUEST_BYTES as u32,
            IO_TIMEOUT_MS,
            &attributes,
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe) })
}

struct BrokerServer {
    pipe: OwnedHandle,
    worker_process: OwnedHandle,
    worker_pid: u32,
    io_event: OwnedHandle,
    desktop: DesktopGuard,
}

impl BrokerServer {
    fn worker_alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.worker_process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    fn wait_overlapped(&self, operation: &mut OVERLAPPED, timeout_ms: u32) -> io::Result<u32> {
        let handles = [
            self.io_event.as_raw_handle(),
            self.worker_process.as_raw_handle(),
        ];
        let wait = unsafe {
            WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout_ms)
        };
        if wait != WAIT_OBJECT_0 {
            unsafe {
                CancelIoEx(self.pipe.as_raw_handle(), operation);
                let mut discarded = 0;
                GetOverlappedResult(self.pipe.as_raw_handle(), operation, &mut discarded, 1);
            }
            return Err(io::Error::from(if wait == WAIT_TIMEOUT {
                io::ErrorKind::TimedOut
            } else {
                io::ErrorKind::BrokenPipe
            }));
        }
        let mut bytes = 0;
        win_check(unsafe {
            GetOverlappedResult(self.pipe.as_raw_handle(), operation, &mut bytes, 0)
        })?;
        Ok(bytes)
    }

    fn connect(&self) -> io::Result<bool> {
        unsafe { ResetEvent(self.io_event.as_raw_handle()) };
        let mut operation = OVERLAPPED {
            hEvent: self.io_event.as_raw_handle(),
            ..Default::default()
        };
        let connected = unsafe { ConnectNamedPipe(self.pipe.as_raw_handle(), &mut operation) };
        if connected == 0 {
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => {}
                ERROR_IO_PENDING => {
                    self.wait_overlapped(&mut operation, INFINITE)?;
                }
                code => return Err(io::Error::from_raw_os_error(code as i32)),
            }
        }
        let mut client_pid = 0;
        let known = unsafe {
            GetNamedPipeClientProcessId(self.pipe.as_raw_handle(), &mut client_pid) != 0
        };
        Ok(known && self.worker_alive() && self.worker_pid != 0 && client_pid == self.worker_pid)
    }

    fn read_message(&self, buf: &mut [u8]) -> io::Result<usize> {
        unsafe { ResetEvent(self.io_event.as_raw_handle()) };
        let mut operation = OVERLAPPED {
            hEvent: self.io_event.as_raw_handle(),
            ..Default::default()
        };
        let mut read = 0;
        let ok = unsafe {
            ReadFile(
                self.pipe.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                &mut operation,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            read = self.wait_overlapped(&mut operation, INFINITE)?;
        }
        Ok(read as usize)
    }

    fn write_reply(&self, reply: [u8; REPLY_BYTES]) -> io::Result<()> {
        unsafe { ResetEvent(self.io_event.as_raw_handle()) };
        let mut operation = OVERLAPPED {
            hEvent: self.io_event.as_raw_handle(),
            ..Default::default()
        };
        let mut written = 0;
        let ok = unsafe {
            WriteFile(
                self.pipe.as_raw_handle(),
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
            written = self.wait_overlapped(&mut operation, IO_TIMEOUT_MS)?;
        }
        if written as usize != reply.len() {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        Ok(())
    }

    fn handle_request(&mut self, request: Request) -> [u8; REPLY_BYTES] {
        match request {
            Request::Inject { events: wire_events, winlogon_only } => {
                let mut inputs = Vec::with_capacity(wire_events.len());
                for item in wire_events {
                    let Some(input) = to_win32_input(item) else {
                        return [STATUS_ERROR, 0];
                    };
                    inputs.push(input);
                }
                if !self.desktop.sync_to_input_desktop(winlogon_only) {
                    return [STATUS_ERROR, 0];
                }
                let delivered = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
                [STATUS_OK, delivered.min(u8::MAX as u32) as u8]
            }
            Request::SendSas => {
                if trigger_sas() {
                    [STATUS_OK, 1]
                } else {
                    [STATUS_ERROR, 0]
                }
            }
            Request::WakeDisplay => {
                let _ = self.desktop.sync_to_input_desktop(false);
                wake_display_on_desktop();
                [STATUS_OK, 1]
            }
        }
    }

    fn run(mut self) {
        let mut buf = vec![0u8; MAX_REQUEST_BYTES];
        let mut last_reply = LastReply::default();
        while self.worker_alive() {
            match self.connect() {
                Ok(true) => {
                    while self.worker_alive() {
                        match self.read_message(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                let reply = last_reply.dispatch(&buf[..n], |request| self.handle_request(request));
                                if self.write_reply(reply).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
                }
                Ok(false) => {
                    let _ = self.write_reply([STATUS_ERROR, 0]);
                    unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
                }
                Err(_) => {
                    if !self.worker_alive() {
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) fn run_broker(id: &str, worker_pid: u32, logon_sid: &str) -> io::Result<()> {
    // Validate id as UUID so the pipe name stays strictly constrained.
    let parsed_id = uuid::Uuid::parse_str(id)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid broker id"))?;
    if worker_pid == 0 || !logon_sid.starts_with("S-1-") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid broker worker parameters",
        ));
    }
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let raw_worker = unsafe { OpenProcess(SYNCHRONIZE, 0, worker_pid) };
    if raw_worker.is_null() {
        return Err(io::Error::last_os_error());
    }
    let worker_process = unsafe { OwnedHandle::from_raw_handle(raw_worker) };
    let capture_id = parsed_id.to_string();
    let capture_sid = logon_sid.to_owned();
    let _capture_thread = std::thread::Builder::new()
        .name("piulink-secure-capture".into())
        .spawn(move || {
            if let Err(error) = crate::secure_capture_broker::run_broker(&capture_id, worker_pid, &capture_sid) {
                eprintln!("PiuLink secure capture broker stopped: {error}");
            }
        });
    let pipe = bind_pipe(&parsed_id.to_string(), logon_sid)?;
    let server = BrokerServer {
        pipe,
        worker_process,
        worker_pid,
        io_event: event()?,
        desktop: DesktopGuard::new(),
    };
    server.run();
    Ok(())
}
