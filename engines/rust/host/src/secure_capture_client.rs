#![cfg(windows)]

use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicU32, Ordering},
        OnceLock,
    },
};

use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_SUCCESS, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        IsWellKnownSid, WinLocalSystemSid, OWNER_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_READ_DATA, FILE_WRITE_DATA, OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE,
    },
    System::Pipes::{CreatePipe, WaitNamedPipeW},
};

use crate::secure_capture_wire::{
    validate_request, CaptureSpawnRequest, CAPTURE_PIPE_PREFIX, CAPTURE_STATUS_OK,
};

const CONNECT_WAIT_MS: u32 = 500;
static CAPTURE_BROKER_ID: OnceLock<uuid::Uuid> = OnceLock::new();
static NEXT_BROKER_PID: AtomicU32 = AtomicU32::new(1);

pub(crate) fn configure(stop_id: uuid::Uuid) {
    let _ = CAPTURE_BROKER_ID.set(stop_id);
}

pub(crate) fn configured() -> bool {
    CAPTURE_BROKER_ID.get().is_some()
}

pub(crate) struct BrokeredProcess {
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
    control_pipe: Option<OwnedHandle>,
    pid: u32,
}

impl BrokeredProcess {
    pub(crate) fn id(&self) -> u32 {
        self.pid
    }

    pub(crate) fn kill(&mut self) -> io::Result<()> {
        drop(self.stdin.take());
        drop(self.control_pipe.take());
        Ok(())
    }

    pub(crate) fn wait(&mut self) -> io::Result<()> {
        drop(self.control_pipe.take());
        Ok(())
    }
}

impl Drop for BrokeredProcess {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

fn anonymous_pipe() -> io::Result<(File, File)> {
    let mut read_raw = null_mut();
    let mut write_raw = null_mut();
    if unsafe { CreatePipe(&mut read_raw, &mut write_raw, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    unsafe { Ok((File::from_raw_handle(read_raw), File::from_raw_handle(write_raw))) }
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

fn connect_pipe(id: uuid::Uuid) -> io::Result<OwnedHandle> {
    let name: Vec<u16> = format!("{CAPTURE_PIPE_PREFIX}{id}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut pipe_handle = None;
    for attempt in 0..5 {
        let _ = unsafe { WaitNamedPipeW(name.as_ptr(), CONNECT_WAIT_MS) };
        let raw = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL | SYNCHRONIZE,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if raw != INVALID_HANDLE_VALUE {
            pipe_handle = Some(unsafe { OwnedHandle::from_raw_handle(raw) });
            break;
        }
        let err = io::Error::last_os_error();
        if attempt == 4 {
            return Err(err);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let handle = pipe_handle.unwrap();
    if !system_owned(&handle) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(handle)
}

pub(crate) fn spawn(args: &[String], env: &[(&str, &str)]) -> Result<BrokeredProcess> {
    let id = *CAPTURE_BROKER_ID
        .get()
        .context("secure capture broker is unavailable")?;
    let (stdin_read, stdin_write) = anonymous_pipe().context("creating brokered stdin pipe")?;
    let (stdout_read, stdout_write) = anonymous_pipe().context("creating brokered stdout pipe")?;
    let (stderr_read, stderr_write) = anonymous_pipe().context("creating brokered stderr pipe")?;

    let req = CaptureSpawnRequest {
        stdin_read: stdin_read.as_raw_handle() as usize as u64,
        stdout_write: stdout_write.as_raw_handle() as usize as u64,
        stderr_write: stderr_write.as_raw_handle() as usize as u64,
        args: args.to_vec(),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    };
    ensure!(validate_request(&req), "invalid brokered capture request");

    let payload = serde_json::to_string(&req)?;
    let control = connect_pipe(id).context("connecting to secure capture broker")?;
    let mut pipe_file = unsafe { File::from_raw_handle(control.as_raw_handle()) };
    let write_res = (|| -> io::Result<()> {
        pipe_file.write_all(payload.as_bytes())?;
        pipe_file.write_all(b"\n")?;
        pipe_file.flush()?;
        let mut reply = [0u8; 2];
        pipe_file.read_exact(&mut reply)?;
        if reply[0] != CAPTURE_STATUS_OK {
            return Err(io::Error::other("broker declined capture launch"));
        }
        Ok(())
    })();
    // Retain ownership via OwnedHandle; avoid double-close on File drop.
    let _ = std::mem::ManuallyDrop::new(pipe_file);
    write_res?;

    // Drop our local copies of the child's pipe ends so reads hit EOF on child exit.
    drop(stdin_read);
    drop(stdout_write);
    drop(stderr_write);

    Ok(BrokeredProcess {
        stdin: Some(stdin_write),
        stdout: Some(stdout_read),
        stderr: Some(stderr_read),
        control_pipe: Some(control),
        pid: 0x8000_0000 | NEXT_BROKER_PID.fetch_add(1, Ordering::Relaxed),
    })
}
