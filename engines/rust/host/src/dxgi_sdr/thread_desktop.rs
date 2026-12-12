use std::{io, ptr};
use windows_sys::Win32::System::{
    StationsAndDesktops::{
        CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
        SetThreadDesktop, DESKTOP_CREATEWINDOW, DESKTOP_JOURNALPLAYBACK, DESKTOP_READOBJECTS,
        DESKTOP_WRITEOBJECTS, HDESK, UOI_NAME,
    },
    Threading::GetCurrentThreadId,
};

const CAPTURE_DESKTOP_ACCESS: u32 = DESKTOP_READOBJECTS | DESKTOP_CREATEWINDOW;
#[allow(dead_code)]
pub(crate) const INPUT_DESKTOP_ACCESS: u32 = DESKTOP_READOBJECTS
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_CREATEWINDOW
    | DESKTOP_JOURNALPLAYBACK;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncStatus {
    Same,
    Switched,
    AccessDenied,
    Error,
}

struct DesktopHandle(HDESK);

impl DesktopHandle {
    fn from_open(handle: HDESK) -> io::Result<Self> {
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Drop for DesktopHandle {
    fn drop(&mut self) {
        if unsafe { CloseDesktop(self.0) } == 0 {
            eprintln!(
                "Closing the capture desktop: {}",
                io::Error::last_os_error()
            );
        }
    }
}

fn current() -> HDESK {
    unsafe { GetThreadDesktop(GetCurrentThreadId()) }
}

fn name(handle: HDESK) -> io::Result<Vec<u16>> {
    let mut bytes = 0;
    unsafe { GetUserObjectInformationW(handle, UOI_NAME, ptr::null_mut(), 0, &mut bytes) };
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = vec![0u16; (bytes as usize).div_ceil(2)];
    if unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    name.truncate(
        name.iter()
            .position(|&unit| unit == 0)
            .unwrap_or(name.len()),
    );
    Ok(name)
}

/// Holds a desktop assigned to the current user capture thread. The borrowed
/// original handle comes from GetThreadDesktop and is never closed here.
pub(crate) struct Binding {
    original: HDESK,
    attached: Option<DesktopHandle>,
}

impl Binding {
    pub(crate) fn new() -> Self {
        Self {
            original: current(),
            attached: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn follow_input(&mut self) {
        if self.sync_input_with_access(CAPTURE_DESKTOP_ACCESS) == SyncStatus::AccessDenied {
            let _ = self.sync_input_with_access(DESKTOP_READOBJECTS);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn follow_input_with_access(&mut self, access: u32) -> bool {
        matches!(self.sync_input_with_access(access), SyncStatus::Switched)
    }

    #[allow(dead_code)]
    pub(crate) fn sync_input_with_access(&mut self, access: u32) -> SyncStatus {
        // Use the caller's own desktop access and leave hook and
        // inheritance flags clear.
        let input = DesktopHandle::from_open(unsafe { OpenInputDesktop(0, 0, access) });
        match input {
            Ok(desktop) => match self.attach(desktop) {
                Ok(true) => SyncStatus::Switched,
                Ok(false) => SyncStatus::Same,
                Err(error) => {
                    eprintln!("Synchronizing the thread desktop: {error}");
                    SyncStatus::Error
                }
            },
            Err(error) if error.raw_os_error() == Some(5) => SyncStatus::AccessDenied,
            Err(error) => {
                eprintln!("Synchronizing the thread desktop: {error}");
                SyncStatus::Error
            }
        }
    }

    fn attach(&mut self, desktop: DesktopHandle) -> io::Result<bool> {
        if self.original.is_null() {
            return Err(io::Error::other("capture thread has no original desktop"));
        }
        // Desktop names are scoped to this process's window station. Retain
        // the current association when the freshly opened handle is equivalent.
        if name(current())? == name(desktop.0)? {
            return Ok(false);
        }
        if unsafe { SetThreadDesktop(desktop.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // The previous owned handle is only dropped after switching away.
        self.attached = Some(desktop);
        Ok(true)
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        if self.attached.is_some() && unsafe { SetThreadDesktop(self.original) } == 0 {
            eprintln!(
                "Restoring the capture thread's desktop: {}",
                io::Error::last_os_error()
            );
        }
    }
}

#[allow(dead_code)]
pub(crate) fn is_running_as_system() -> bool {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Security::{
        GetTokenInformation, IsWellKnownSid, TokenUser, WinLocalSystemSid, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut raw_token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) == 0 || raw_token.is_null() {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(raw_token);
        let mut needed = 0u32;
        GetTokenInformation(
            std::os::windows::io::AsRawHandle::as_raw_handle(&token),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 {
            return false;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            std::os::windows::io::AsRawHandle::as_raw_handle(&token),
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            return false;
        }
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        !user.User.Sid.is_null() && IsWellKnownSid(user.User.Sid, WinLocalSystemSid) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::CreateDesktopW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

    fn private_desktop() -> (DesktopHandle, Vec<u16>) {
        let unique = format!("PiuLinkDdaTest-{}-{}", std::process::id(), unsafe {
            GetCurrentThreadId()
        });
        let label: Vec<u16> = unique.encode_utf16().chain([0]).collect();
        let target = DesktopHandle::from_open(unsafe {
            CreateDesktopW(
                label.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CAPTURE_DESKTOP_ACCESS,
                ptr::null(),
            )
        })
        .unwrap();
        (target, label)
    }

    #[test]
    #[ignore = "requires an interactive Windows session with desktop creation access"]
    fn input_binding_restores_the_previous_thread_desktop() {
        let original = name(current()).unwrap();
        let expected_input = {
            let input =
                DesktopHandle::from_open(unsafe { OpenInputDesktop(0, 0, CAPTURE_DESKTOP_ACCESS) })
                    .unwrap();
            name(input.0).unwrap()
        };
        let mut binding = Binding::new();
        let (target, label) = private_desktop();
        let owned_handle = target.0;
        assert!(binding.attach(target).unwrap());
        assert_eq!(name(current()).unwrap(), label[..label.len() - 1]);
        // A second request for the active input desktop detaches from the
        // private thread desktop while preserving the system input desktop.
        binding.follow_input();
        assert_eq!(name(current()).unwrap(), expected_input);
        assert!(name(owned_handle).is_err());
        let (target, label) = private_desktop();
        let owned_handle = target.0;
        assert!(binding.attach(target).unwrap());
        assert_eq!(name(current()).unwrap(), label[..label.len() - 1]);
        drop(binding);
        assert_eq!(name(current()).unwrap(), original);
        assert!(name(owned_handle).is_err());
    }

    #[test]
    #[ignore = "requires an interactive Windows session with desktop creation access"]
    fn refused_thread_switch_closes_the_candidate_handle() {
        let original = name(current()).unwrap();
        let mut binding = Binding::new();
        let (target, _) = private_desktop();
        let owned_handle = target.0;
        let window = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!window.is_null(), "{}", io::Error::last_os_error());
        let attached = binding.attach(target);
        assert_ne!(unsafe { DestroyWindow(window) }, 0);
        assert!(attached.is_err());
        assert_eq!(name(current()).unwrap(), original);
        assert!(name(owned_handle).is_err());
    }
}
