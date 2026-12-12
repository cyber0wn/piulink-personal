use std::{
    ffi::c_void,
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::Mutex,
    thread,
};

use windows_sys::Win32::{
    Devices::{DeviceAndDriverInstallation::*, Properties::*},
    Foundation::*,
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenLogonSid, TokenUser, SECURITY_ATTRIBUTES, TOKEN_GROUPS, TOKEN_USER,
    },
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_WRITE_DATA, PIPE_ACCESS_DUPLEX, READ_CONTROL,
        SYNCHRONIZE,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
            PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
        },
        Threading::{
            CreateEventW, GetProcessId, ResetEvent, SetEvent, WaitForMultipleObjects,
            WaitForSingleObject, INFINITE,
        },
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

const INSTANCE: &str = r"ROOT\DISPLAY\PIULINK";
const HARDWARE_ID: &str = r"ROOT\MttVDD";
const FRIENDLY_NAME: &str = "PiuLink Virtual Display";
const IO_TIMEOUT_MS: u32 = 1_000;
const REFUSED: [u8; 2] = [1, 0];

// An earlier worker may still be completing a system Configuration Manager
// call when the supervisor switches desktops or restarts that worker.
static DEVICE_OPERATION: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Status,
    Enable,
    Disable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum DeviceState {
    Absent = 0,
    Disabled = 1,
    Started = 2,
    Unhealthy = 3,
}

impl Command {
    fn parse(request: &[u8]) -> Option<Self> {
        match request {
            [0] => Some(Self::Status),
            [1] => Some(Self::Enable),
            [2] => Some(Self::Disable),
            _ => None,
        }
    }

    fn change_from(self, state: DeviceState) -> Result<Option<bool>, ()> {
        use Command::*;
        use DeviceState::*;
        match (self, state) {
            (Status, _) | (Enable, Started) | (Disable, Disabled) => Ok(None),
            (Enable, Disabled) => Ok(Some(true)),
            (Disable, Started) => Ok(Some(false)),
            _ => Err(()),
        }
    }
}

fn win_check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn owns_properties(ids: &[u16], name: &[u16]) -> bool {
    let Some(ids) = ids.strip_suffix(&[0, 0]) else {
        return false;
    };
    name.strip_suffix(&[0]).is_some_and(|name| {
        name.iter()
            .copied()
            .eq(FRIENDLY_NAME.bytes().map(u16::from))
    }) && ids
        .split(|&unit| unit == 0)
        .any(|id| String::from_utf16(id).is_ok_and(|id| id.eq_ignore_ascii_case(HARDWARE_ID)))
}

fn property<'a>(
    device: u32,
    key: &DEVPROPKEY,
    expected_type: DEVPROPTYPE,
    buffer: &'a mut [u16],
) -> Option<&'a [u16]> {
    let mut bytes = size_of_val(buffer) as u32;
    let mut value_type = 0;
    let result = unsafe {
        CM_Get_DevNode_PropertyW(
            device,
            key,
            &mut value_type,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    if result != CR_SUCCESS || value_type != expected_type || bytes % 2 != 0 {
        return None;
    }
    buffer.get(..bytes as usize / size_of::<u16>())
}

fn classify_status(flags: u32, problem: u32) -> DeviceState {
    match (flags & DN_STARTED != 0, problem) {
        (true, 0) => DeviceState::Started,
        (false, CM_PROB_DISABLED) => DeviceState::Disabled,
        _ => DeviceState::Unhealthy,
    }
}

fn inspect() -> (Option<u32>, DeviceState) {
    let mut device = 0;
    let instance = wide(INSTANCE);
    match unsafe { CM_Locate_DevNodeW(&mut device, instance.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } {
        CR_SUCCESS => {}
        CR_NO_SUCH_DEVNODE => return (None, DeviceState::Absent),
        _ => return (None, DeviceState::Unhealthy),
    }
    let mut ids = [0; 256];
    let mut name = [0; 128];
    let owned = property(
        device,
        &DEVPKEY_Device_HardwareIds,
        DEVPROP_TYPE_STRING_LIST,
        &mut ids,
    )
    .zip(property(
        device,
        &DEVPKEY_Device_FriendlyName,
        DEVPROP_TYPE_STRING,
        &mut name,
    ))
    .is_some_and(|(ids, name)| owns_properties(ids, name));
    if !owned {
        return (None, DeviceState::Unhealthy);
    }

    let mut flags = 0;
    let mut problem = 0;
    let result = unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, device, 0) };
    if result != CR_SUCCESS {
        return (None, DeviceState::Unhealthy);
    }
    (Some(device), classify_status(flags, problem))
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

pub(crate) fn user_sid(token: &OwnedHandle) -> io::Result<String> {
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes) };
    if bytes < size_of::<TOKEN_USER>() as u32 {
        return Err(io::Error::last_os_error());
    }
    let mut storage = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    win_check(unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, storage.as_mut_ptr().cast(), bytes, &mut bytes)
    })?;
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    sid_string(user.User.Sid)
}

pub(crate) fn logon_sid(token: &OwnedHandle) -> io::Result<String> {
    let mut bytes = 0;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenLogonSid,
            null_mut(),
            0,
            &mut bytes,
        )
    };
    if bytes < size_of::<TOKEN_GROUPS>() as u32 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "missing worker logon SID",
        ));
    }
    // Token information contains pointers and needs native pointer alignment.
    let mut storage = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    win_check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenLogonSid,
            storage.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    })?;
    let groups = unsafe { &*storage.as_ptr().cast::<TOKEN_GROUPS>() };
    if groups.GroupCount != 1 || groups.Groups[0].Sid.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "invalid worker logon SID",
        ));
    }
    sid_string(groups.Groups[0].Sid)
}

fn sid_string(value: *mut c_void) -> io::Result<String> {
    let mut sid = null_mut();
    win_check(unsafe { ConvertSidToStringSidW(value, &mut sid) })?;
    let _allocation = LocalAllocation(sid.cast());
    let length = (0..)
        .find(|&index| unsafe { *sid.add(index) } == 0)
        .unwrap();
    String::from_utf16(unsafe { std::slice::from_raw_parts(sid, length) })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn event() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
    if raw.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

pub(crate) struct OwnedDisplayPipe(OwnedHandle);

impl OwnedDisplayPipe {
    pub(crate) fn bind(id: &str, token: &OwnedHandle) -> io::Result<Self> {
        let name = wide(&format!(r"\\.\pipe\PiuLinkOwnedDisplay-{id}"));
        let sid = logon_sid(token)?;
        // CreateFileW also needs read-attributes access to open the client
        // handle. Use individual rights so the logon cannot create an
        // additional pipe instance or change the security descriptor.
        let access = FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE;
        let sddl = wide(&format!("O:SYG:SYD:P(A;;GA;;;SY)(A;;0x{access:08x};;;{sid})"));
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
                2,
                1,
                IO_TIMEOUT_MS,
                &attributes,
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(pipe) }))
    }

    pub(crate) fn serve(self, process: &OwnedHandle) -> io::Result<OwnedDisplayBroker> {
        let pid = unsafe { GetProcessId(process.as_raw_handle()) };
        if pid == 0 {
            return Err(io::Error::last_os_error());
        }
        let cancel = event()?;
        let server = Server {
            pipe: self.0,
            cancel: cancel.try_clone()?,
            process: process.try_clone()?,
            pid,
            io_event: event()?,
        };
        thread::Builder::new()
            .name("owned-display-broker".into())
            .spawn(move || server.run())?;
        Ok(OwnedDisplayBroker(cancel))
    }
}

pub(crate) struct OwnedDisplayBroker(OwnedHandle);

impl Drop for OwnedDisplayBroker {
    fn drop(&mut self) {
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
}

struct Server {
    pipe: OwnedHandle,
    cancel: OwnedHandle,
    process: OwnedHandle,
    pid: u32,
    io_event: OwnedHandle,
}

fn is_worker(connected_pid: u32, worker_pid: u32, worker_alive: bool) -> bool {
    worker_alive && worker_pid != 0 && connected_pid == worker_pid
}

// Device settings are provisioned from the bundled XML by the installer/UI.
// The service must not rewrite shared vendor configuration when it starts.
pub(crate) fn heal_failed_mttvdd_on_startup() {
    let (device, _) = inspect();
    let Some(device) = device else { return; };
    let mut flags = 0;
    let mut problem = 0;
    if unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, device, 0) } != CR_SUCCESS
        || !needs_startup_recovery(problem)
    {
        return;
    }
    unsafe {
        if CM_Disable_DevNode(device, CM_DISABLE_UI_NOT_OK) == CR_SUCCESS {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let _ = CM_Enable_DevNode(device, 0);
        }
    }
}

fn needs_startup_recovery(problem: u32) -> bool {
    problem == CM_PROB_FAILED_POST_START
}

impl Server {
    fn active(&self) -> bool {
        unsafe {
            WaitForSingleObject(self.cancel.as_raw_handle(), 0) == WAIT_TIMEOUT
                && WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT
        }
    }

    fn peer_is_worker(&self) -> bool {
        let mut pid = 0;
        let result = unsafe { GetNamedPipeClientProcessId(self.pipe.as_raw_handle(), &mut pid) };
        result != 0 && is_worker(pid, self.pid, self.active())
    }

    fn transfer(
        &self,
        timeout: u32,
        operation: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<u32> {
        if !self.active() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let handle = self.pipe.as_raw_handle();
        let event = self.io_event.as_raw_handle();
        win_check(unsafe { ResetEvent(event) })?;
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        if operation(handle, &mut overlapped) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            let handles = [
                self.cancel.as_raw_handle(),
                self.process.as_raw_handle(),
                event,
            ];
            let wait = unsafe {
                WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout)
            };
            if wait != WAIT_OBJECT_0 + 2 {
                let error = match wait {
                    WAIT_TIMEOUT => io::Error::from(io::ErrorKind::TimedOut),
                    WAIT_FAILED => io::Error::last_os_error(),
                    _ => io::Error::from(io::ErrorKind::Interrupted),
                };
                unsafe {
                    // Drop neither OVERLAPPED nor the operation's data buffer until cancellation completes.
                    CancelIoEx(handle, &overlapped);
                    let mut discarded = 0;
                    GetOverlappedResult(handle, &overlapped, &mut discarded, 1);
                }
                return Err(error);
            }
        }
        let mut bytes = 0;
        win_check(unsafe { GetOverlappedResult(handle, &overlapped, &mut bytes, 0) })?;
        Ok(bytes)
    }

    fn command(&self, request: Command) -> [u8; 2] {
        let Ok(_operation) = DEVICE_OPERATION.try_lock() else {
            return REFUSED;
        };
        if !self.peer_is_worker() {
            return REFUSED;
        }
        let (device, state) = inspect();
        match request.change_from(state) {
            Ok(None) => return [0, state as u8],
            Ok(Some(enable)) => {
                let Some(device) = device else { return REFUSED };
                if !self.peer_is_worker() {
                    return REFUSED;
                }
                let result = unsafe {
                    if enable {
                        CM_Enable_DevNode(device, 0)
                    } else {
                        CM_Disable_DevNode(device, CM_DISABLE_PERSIST | CM_DISABLE_UI_NOT_OK)
                    }
                };
                if result != CR_SUCCESS {
                    return REFUSED;
                }
            }
            Err(()) => return REFUSED,
        }
        // Accept the PnP result and return current observed state. The worker
        // verifies the final settled state independently.
        [0, inspect().1 as u8]
    }

    fn exchange(&self) {
        if !self.peer_is_worker() {
            return;
        }
        let mut request = [0; 2];
        let transfer = self.transfer(IO_TIMEOUT_MS, |handle, io| unsafe {
            ReadFile(
                handle,
                request.as_mut_ptr(),
                request.len() as u32,
                null_mut(),
                io,
            )
        });
        let response = match transfer {
            Ok(bytes) => Command::parse(&request[..bytes as usize])
                .map_or(REFUSED, |command| self.command(command)),
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => REFUSED,
            Err(_) => return,
        };
        let write = self.transfer(IO_TIMEOUT_MS, |handle, io| unsafe {
            WriteFile(
                handle,
                response.as_ptr(),
                response.len() as u32,
                null_mut(),
                io,
            )
        });
        if matches!(write, Ok(2)) {
            // DisconnectNamedPipe discards unread data. Give the client time
            // to read its response and close without using a blocking flush.
            let mut unexpected = 0;
            let _ = self.transfer(IO_TIMEOUT_MS, |handle, io| unsafe {
                ReadFile(handle, &mut unexpected, 1, null_mut(), io)
            });
        }
    }

    fn run(self) {
        while self.active() {
            let result = self.transfer(INFINITE, |handle, io| unsafe {
                ConnectNamedPipe(handle, io)
            });
            match result {
                Ok(_) => {}
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => {}
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
                    continue;
                }
                Err(_) => break,
            }
            self.exchange();
            unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_three_one_byte_commands_are_valid() {
        assert_eq!(Command::parse(&[0]), Some(Command::Status));
        assert_eq!(Command::parse(&[1]), Some(Command::Enable));
        assert_eq!(Command::parse(&[2]), Some(Command::Disable));
        assert_eq!(Command::parse(&[3]), None);
        assert_eq!(Command::parse(&[]), None);
        assert_eq!(Command::parse(&[2, 0]), None);
        assert_eq!(Command::parse(b"ROOT\\DISPLAY\\PIULINK"), None);
    }

    #[test]
    fn configured_hardware_id_and_exact_owned_marker_are_required() {
        let ids = wide("ROOT\\EXAMPLE\0root\\mttvdd\0");
        assert!(owns_properties(&ids, &wide(FRIENDLY_NAME)));
        assert!(!owns_properties(
            &wide("ROOT\\Example\0"),
            &wide(FRIENDLY_NAME)
        ));
        assert!(!owns_properties(&ids, &wide("Virtual Display Driver")));
        assert!(!owns_properties(&ids, &wide("piulink virtual display")));
        assert!(!owns_properties(&wide(HARDWARE_ID), &wide(FRIENDLY_NAME)));
        assert!(!owns_properties(
            &wide("ROOT\\MttVDD2\0"),
            &wide(FRIENDLY_NAME)
        ));
    }

    #[test]
    fn allows_only_change_from_a_known_device_state() {
        use Command::*;
        use DeviceState::*;
        assert_eq!(Enable.change_from(Disabled), Ok(Some(true)));
        assert_eq!(Disable.change_from(Started), Ok(Some(false)));
        assert_eq!(Enable.change_from(Started), Ok(None));
        assert_eq!(Disable.change_from(Disabled), Ok(None));
        for state in [Absent, Unhealthy] {
            assert_eq!(Status.change_from(state), Ok(None));
            assert!(Enable.change_from(state).is_err());
            assert!(Disable.change_from(state).is_err());
        }
        assert_eq!(classify_status(DN_STARTED, 0), Started);
        assert_eq!(classify_status(0, CM_PROB_DISABLED), Disabled);
        assert_eq!(classify_status(0, 0), Unhealthy);
        assert_eq!(classify_status(DN_STARTED, CM_PROB_DISABLED), Unhealthy);
    }

    #[test]
    fn only_living_exact_worker_pid_is_authorized() {
        assert!(is_worker(42, 42, true));
        assert!(!is_worker(41, 42, true));
        assert!(!is_worker(42, 42, false));
        assert!(!is_worker(0, 0, true));
    }

    #[test]
    fn only_post_start_failure_triggers_owned_adapter_recovery() {
        assert!(needs_startup_recovery(CM_PROB_FAILED_POST_START));
        assert!(!needs_startup_recovery(0));
        assert!(!needs_startup_recovery(CM_PROB_DISABLED));
    }
}
