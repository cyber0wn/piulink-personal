use std::{ffi::OsStr, ptr::null};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_SERVICE_DOES_NOT_EXIST},
    System::Services::*,
};

struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

pub(super) fn present() -> bool {
    let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return true;
    }
    let manager = Service(manager);
    ["SunshineService", "sunshinesvc"]
        .into_iter()
        .any(|name| reserves_ports(&manager, name))
}

fn reserves_ports(manager: &Service, name: &str) -> bool {
    let name = super::wide(OsStr::new(name));
    let handle = unsafe { OpenServiceW(manager.0, name.as_ptr(), SERVICE_QUERY_STATUS) };
    if handle.is_null() {
        return unsafe { GetLastError() } != ERROR_SERVICE_DOES_NOT_EXIST;
    }
    let service = Service(handle);
    let mut status = SERVICE_STATUS::default();
    if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
        return true;
    }
    service_state_conflicts(status.dwCurrentState)
}

const fn service_state_conflicts(current_state: u32) -> bool {
    // A stopped legacy Sunshine service (even when configured as Automatic or Manual
    // with its binary still installed on disk) is not running and does not hold ports.
    current_state != SERVICE_STOPPED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_legacy_sunshine_service_never_blocks_piulink_host() {
        assert!(!service_state_conflicts(SERVICE_STOPPED));
    }

    #[test]
    fn active_or_transitioning_sunshine_service_blocks_port_takeover() {
        for active_state in [
            SERVICE_START_PENDING,
            SERVICE_RUNNING,
            SERVICE_CONTINUE_PENDING,
            SERVICE_PAUSE_PENDING,
            SERVICE_PAUSED,
            SERVICE_STOP_PENDING,
        ] {
            assert!(service_state_conflicts(active_state));
        }
    }
}
