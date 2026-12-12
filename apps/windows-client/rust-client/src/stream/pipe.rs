use serde::Serialize;
use std::{
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{
        GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING, HANDLE, INVALID_HANDLE_VALUE,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
            PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

use super::{cancelled, wait};

const LIMIT: usize = 64 * 1024;
const TICK: Duration = Duration::from_millis(10);

pub(super) struct EnginePipe {
    handle: OwnedHandle,
    pub name: String,
    pending: Vec<u8>,
}

pub(super) enum ReadStatus {
    Line(Vec<u8>),
    Pending,
    Closed,
}

impl EnginePipe {
    pub fn new() -> Result<Self, String> {
        let name = format!(
            "piulink-engine-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        );
        let path = wide(&format!(r"\\.\pipe\{name}"));
        let dacl = user_dacl()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: dacl.0,
            bInheritHandle: 0,
        };
        let handle = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS | PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT,
                1,
                LIMIT as u32,
                LIMIT as u32,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(win_error("无法创建串流控制通道"));
        }
        Ok(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(handle) },
            name,
            pending: Vec::new(),
        })
    }

    pub fn poll_connection(&self, expected_pid: u32) -> Result<bool, String> {
        let connected = unsafe { ConnectNamedPipe(self.handle.as_raw_handle(), null_mut()) } != 0;
        if !connected {
            match unsafe { GetLastError() } {
                ERROR_PIPE_LISTENING => return Ok(false),
                ERROR_NO_DATA => {
                    unsafe {
                        DisconnectNamedPipe(self.handle.as_raw_handle());
                    }
                    return Ok(false);
                }
                ERROR_PIPE_CONNECTED => {}
                _ => return Err(win_error("无法打开串流控制通道")),
            }
        }
        let mut peer = 0;
        if unsafe { GetNamedPipeClientProcessId(self.handle.as_raw_handle(), &mut peer) } == 0
            || peer != expected_pid
        {
            unsafe {
                DisconnectNamedPipe(self.handle.as_raw_handle());
            }
            return Ok(false);
        }
        Ok(true)
    }

    pub fn read(&mut self) -> Result<ReadStatus, String> {
        if let Some(line) = self.line()? {
            return Ok(ReadStatus::Line(line));
        }
        let mut data = [0u8; 8192];
        let mut count = 0;
        if unsafe {
            ReadFile(
                self.handle.as_raw_handle(),
                data.as_mut_ptr(),
                data.len() as u32,
                &mut count,
                null_mut(),
            )
        } == 0
        {
            return match unsafe { GetLastError() } {
                ERROR_NO_DATA => Ok(ReadStatus::Pending),
                ERROR_BROKEN_PIPE => Ok(ReadStatus::Closed),
                _ => Err(win_error("无法读取串流事件")),
            };
        }
        if count == 0 {
            return Ok(ReadStatus::Pending);
        }
        self.pending.extend_from_slice(&data[..count as usize]);
        Ok(self.line()?.map_or(ReadStatus::Pending, ReadStatus::Line))
    }

    fn line(&mut self) -> Result<Option<Vec<u8>>, String> {
        let newline = self.pending.iter().position(|byte| *byte == b'\n');
        if newline.unwrap_or(self.pending.len()) > LIMIT {
            return Err("串流事件超出控制通道的长度限制。".into());
        }
        Ok(newline.map(|index| {
            let mut line: Vec<_> = self.pending.drain(..=index).collect();
            line.pop();
            line
        }))
    }

    pub fn send(&mut self, payload: &impl Serialize, cancel: &AtomicBool) -> Result<(), String> {
        let mut payload = serde_json::to_vec(payload).map_err(|_| "无法编码串流控制指令。")?;
        if payload.len() >= LIMIT {
            return Err("串流指令超出控制通道的长度限制。".into());
        }
        payload.push(b'\n');
        let mut remaining = payload.as_slice();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !remaining.is_empty() {
            cancelled(cancel)?;
            if Instant::now() >= deadline {
                return Err("等待播放器接收串流指令超时。".into());
            }
            let mut count = 0;
            if unsafe {
                WriteFile(
                    self.handle.as_raw_handle(),
                    remaining.as_ptr(),
                    remaining.len() as u32,
                    &mut count,
                    null_mut(),
                )
            } == 0
            {
                return Err(win_error("无法发送串流控制指令"));
            }
            if count == 0 {
                wait(cancel, TICK)?;
            } else {
                remaining = &remaining[count as usize..];
            }
        }
        Ok(())
    }
}

struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

fn user_dacl() -> Result<Local, String> {
    let mut handle: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(win_error("无法读取当前用户身份"));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut bytes = 0;
    unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes);
    }
    if bytes == 0 || bytes > 65536 {
        return Err(win_error("无法读取当前用户身份"));
    }
    // Use a pointer-aligned allocation for TOKEN_USER and the SID it points into.
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(win_error("无法读取当前用户身份"));
    }
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } == 0 {
        return Err(win_error("无法转换当前用户身份"));
    }
    let _sid_memory = Local(sid.cast());
    let len = (0..256)
        .find(|offset| unsafe { *sid.add(*offset) == 0 })
        .ok_or("当前用户身份长度无效。")?;
    let sid = String::from_utf16(unsafe { std::slice::from_raw_parts(sid, len) })
        .map_err(|_| "当前用户身份格式无效。")?;
    let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(win_error("无法为串流控制通道设置访问限制"));
    }
    Ok(Local(descriptor))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn win_error(context: &str) -> String {
    let error = io::Error::last_os_error();
    format!(
        "{context}（Windows {}）。",
        error.raw_os_error().unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::OpenOptions, io::Write};

    #[test]
    fn local_control_pipe_validates_peer_then_buffers_complete_lines() {
        let mut pipe = EnginePipe::new().unwrap();
        assert!(!pipe.poll_connection(std::process::id()).unwrap());
        let path = format!(r"\\.\pipe\{}", pipe.name);
        let mut unexpected = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(!pipe
            .poll_connection(std::process::id().wrapping_add(1))
            .unwrap());
        assert!(unexpected.write_all(b"ignored").is_err());
        drop(unexpected);
        assert!(!pipe.poll_connection(std::process::id()).unwrap());
        let mut client = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        assert!(pipe.poll_connection(std::process::id()).unwrap());
        client.write_all(b"fir").unwrap();
        assert!(matches!(pipe.read().unwrap(), ReadStatus::Pending));
        client.write_all(b"st\nsecond\n").unwrap();
        let ReadStatus::Line(line) = pipe.read().unwrap() else {
            panic!("first line missing")
        };
        assert_eq!(line, b"first");
        let ReadStatus::Line(line) = pipe.read().unwrap() else {
            panic!("second line missing")
        };
        assert_eq!(line, b"second");
    }
}
