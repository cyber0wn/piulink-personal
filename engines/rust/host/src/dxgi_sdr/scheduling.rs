use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows::{
    core::Interface,
    Win32::Graphics::{
        Direct3D11::ID3D11Device,
        Dxgi::{IDXGIAdapter1, IDXGIDevice, IDXGIDevice1},
    },
};
use windows_sys::{
    Wdk::Graphics::Direct3D::{
        D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
        D3DKMTSetProcessSchedulingPriorityClass, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID,
        D3DKMT_QUERYADAPTERINFO, D3DKMT_SCHEDULINGPRIORITYCLASS,
        D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH, D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME,
        D3DKMT_WDDM_2_7_CAPS, KMTQAITYPE_WDDM_2_7_CAPS,
    },
    Win32::{
        Foundation::{GetLastError, ERROR_SUCCESS, LUID},
        Security::{
            AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES,
            SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn process_priority(
    vendor: u32,
    hags: Option<bool>,
    allow_nvidia_realtime: bool,
) -> D3DKMT_SCHEDULINGPRIORITYCLASS {
    if vendor == 0x10de && (hags.is_none() || (hags == Some(true) && !allow_nvidia_realtime)) {
        D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH
    } else {
        D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME
    }
}

fn hardware_scheduling(luid: LUID) -> Option<bool> {
    let mut open = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter: 0,
    };
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } < 0 {
        return None;
    }
    let mut caps = D3DKMT_WDDM_2_7_CAPS::default();
    let mut query = D3DKMT_QUERYADAPTERINFO {
        hAdapter: open.hAdapter,
        Type: KMTQAITYPE_WDDM_2_7_CAPS,
        pPrivateDriverData: ptr::from_mut(&mut caps).cast(),
        PrivateDriverDataSize: size_of::<D3DKMT_WDDM_2_7_CAPS>() as u32,
    };
    let status = unsafe { D3DKMTQueryAdapterInfo(&mut query) };
    let closed = unsafe {
        D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        })
    };
    if closed < 0 {
        eprintln!("Closing capture scheduling adapter: NTSTATUS {closed:#x}");
    }
    // HwSchEnabled is the second bit in the SDK's D3DKMT_WDDM_2_7_CAPS.
    (status >= 0).then(|| unsafe { caps.Anonymous.Value & (1 << 1) != 0 })
}

struct PriorityPrivilege {
    token: OwnedHandle,
    before: TOKEN_PRIVILEGES,
}

impl PriorityPrivilege {
    fn enable() -> Option<Self> {
        let mut token = ptr::null_mut();
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut token,
            )
        } == 0
        {
            return None;
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut luid = LUID::default();
        if unsafe {
            LookupPrivilegeValueW(
                ptr::null(),
                windows_sys::w!("SeIncreaseBasePriorityPrivilege"),
                &mut luid,
            )
        } == 0
        {
            return None;
        }
        let request = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let mut before = TOKEN_PRIVILEGES::default();
        let mut returned = 0;
        let ok = unsafe {
            AdjustTokenPrivileges(
                token.as_raw_handle(),
                0,
                &request,
                size_of::<TOKEN_PRIVILEGES>() as u32,
                &mut before,
                &mut returned,
            ) != 0
                && GetLastError() == ERROR_SUCCESS
        };
        ok.then_some(Self { token, before })
    }
}

impl Drop for PriorityPrivilege {
    fn drop(&mut self) {
        if self.before.PrivilegeCount != 0 {
            let result = unsafe {
                AdjustTokenPrivileges(
                    self.token.as_raw_handle(),
                    0,
                    &self.before,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if result == 0 {
                eprintln!("Restoring capture scheduling privilege failed");
            }
        }
    }
}

pub(super) fn tune(adapter: &IDXGIAdapter1, device: &ID3D11Device) {
    let privilege = PriorityPrivilege::enable();
    if let Ok(desc) = unsafe { adapter.GetDesc1() } {
        let hags = hardware_scheduling(LUID {
            LowPart: desc.AdapterLuid.LowPart,
            HighPart: desc.AdapterLuid.HighPart,
        });
        let allow_realtime = std::env::var("PIULINK_NVENC_REALTIME_HAGS").as_deref() == Ok("1");
        let priority = process_priority(desc.VendorId, hags, allow_realtime);
        let status =
            unsafe { D3DKMTSetProcessSchedulingPriorityClass(GetCurrentProcess(), priority) };
        eprintln!("Capture GPU scheduling: HAGS {hags:?}, priority {priority}, status {status:#x}");
    }
    match device.cast::<IDXGIDevice>() {
        Ok(dxgi) => {
            if let Err(error) = unsafe { dxgi.SetGPUThreadPriority(7) } {
                eprintln!("Capture GPU thread priority unavailable: {error}");
            }
        }
        Err(error) => eprintln!("Capture DXGI device unavailable for scheduling: {error}"),
    }
    drop(privilege);
    match device.cast::<IDXGIDevice1>() {
        Ok(dxgi) => match unsafe { dxgi.SetMaximumFrameLatency(1) } {
            Ok(()) => eprintln!("Capture DXGI maximum frame latency: 1"),
            Err(error) => eprintln!("Capture DXGI maximum frame latency unavailable: {error}"),
        },
        Err(error) => eprintln!("Capture DXGI 1.1 device unavailable for frame latency: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_uses_high_priority_with_hags_unless_explicitly_enabled() {
        for allow in [false, true] {
            assert_eq!(
                process_priority(0x10de, None, allow),
                D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH
            );
            assert_eq!(
                process_priority(0x10de, Some(false), allow),
                D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME
            );
            assert_eq!(
                process_priority(0x1002, Some(true), allow),
                D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME
            );
        }
        assert_eq!(
            process_priority(0x10de, Some(true), false),
            D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH
        );
        assert_eq!(
            process_priority(0x10de, Some(true), true),
            D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME
        );
    }
}
