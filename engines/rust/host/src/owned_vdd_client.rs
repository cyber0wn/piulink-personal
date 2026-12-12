use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0,
    },
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        IsWellKnownSid, WinLocalSystemSid, OWNER_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_READ_DATA, FILE_WRITE_DATA,
        OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE,
    },
    System::{
        Pipes::WaitNamedPipeW,
        Threading::{CreateEventW, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Status = 0,
    Enable = 1,
    Disable = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Absent,
    Disabled,
    Started,
    Unhealthy,
}

impl State {
    pub(crate) fn available(self) -> bool {
        matches!(self, Self::Disabled | Self::Started)
    }

    pub(crate) fn enabled(self) -> bool {
        self == Self::Started
    }

    fn parse(reply: [u8; 2]) -> io::Result<Self> {
        match reply {
            [0, 0] => Ok(Self::Absent),
            [0, 1] => Ok(Self::Disabled),
            [0, 2] => Ok(Self::Started),
            [0, 3] => Ok(Self::Unhealthy),
            _ => Err(io::Error::other(
                "owned virtual display command was rejected",
            )),
        }
    }
}

pub(crate) struct Client {
    name: Vec<u16>,
    transaction: Mutex<()>,
}

impl Client {
    pub(crate) fn new(stop_id: uuid::Uuid) -> Self {
        Self {
            name: format!(r"\\.\pipe\PiuLinkOwnedDisplay-{stop_id}")
                .encode_utf16()
                .chain(Some(0))
                .collect(),
            transaction: Mutex::new(()),
        }
    }

    pub(crate) fn request(&self, action: Action) -> io::Result<State> {
        let _transaction = self
            .transaction
            .lock()
            .map_err(|_| io::Error::other("owned virtual display transaction failed"))?;
        let initial = match self.exchange(action) {
            Err(error)
                if action == Action::Status
                    && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) =>
            {
                return Ok(State::Absent)
            }
            result => result?,
        };
        let target = match action {
            Action::Status => return Ok(initial),
            Action::Enable => State::Started,
            Action::Disable => State::Disabled,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = initial;
        loop {
            if state == target {
                return Ok(state);
            }
            if state == State::Absent || Instant::now() >= deadline {
                return Err(io::Error::other(
                    "Windows did not confirm the owned virtual display state",
                ));
            }
            thread::sleep(Duration::from_millis(120));
            state = self.exchange(Action::Status)?;
        }
    }

    fn exchange(&self, action: Action) -> io::Result<State> {
        if unsafe { WaitNamedPipeW(self.name.as_ptr(), 1200) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let raw = unsafe {
            CreateFileW(
                self.name.as_ptr(),
                FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL | SYNCHRONIZE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
        if !system_owned(&pipe) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let command = [action as u8];
        if transfer(&pipe, |op, bytes| unsafe {
            WriteFile(raw, command.as_ptr(), 1, bytes, op)
        })? != 1
        {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }

        let mut reply = [0u8; 2];
        let mut received = 0;
        while received < reply.len() {
            let bytes = &mut reply[received..];
            let read = transfer(&pipe, |op, count| unsafe {
                ReadFile(raw, bytes.as_mut_ptr(), bytes.len() as u32, count, op)
            })?;
            if read == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            received += read as usize;
        }
        State::parse(reply)
    }
}

fn transfer(
    pipe: &OwnedHandle,
    start: impl FnOnce(&mut OVERLAPPED, &mut u32) -> i32,
) -> io::Result<u32> {
    let raw = pipe.as_raw_handle();
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    let mut operation = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..Default::default()
    };
    let mut bytes = 0;
    if start(&mut operation, &mut bytes) != 0 {
        return Ok(bytes);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
        return Err(error);
    }
    unsafe {
        if WaitForSingleObject(event.as_raw_handle(), 3000) != WAIT_OBJECT_0 {
            // The I/O must finish or be cancelled before releasing its buffer and OVERLAPPED.
            CancelIoEx(raw, &operation);
            GetOverlappedResult(raw, &operation, &mut bytes, 1);
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        if GetOverlappedResult(raw, &operation, &mut bytes, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(bytes)
}

fn system_owned(pipe: &OwnedHandle) -> bool {
    unsafe {
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        let result = GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        let verified = result == ERROR_SUCCESS
            && !owner.is_null()
            && IsWellKnownSid(owner, WinLocalSystemSid) != 0;
        if !descriptor.is_null() {
            LocalFree(descriptor);
        }
        verified
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_fixed_broker_states() {
        assert_eq!(State::parse([0, 0]).unwrap(), State::Absent);
        assert!(State::parse([0, 1]).unwrap().available());
        assert!(State::parse([0, 2]).unwrap().enabled());
        assert!(!State::parse([0, 3]).unwrap().available());
        assert!(State::parse([1, 0]).is_err());
        assert!(State::parse([0, 4]).is_err());
    }
}
