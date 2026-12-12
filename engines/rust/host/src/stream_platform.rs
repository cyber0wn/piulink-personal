use std::{
    ffi::c_void,
    io, ptr,
    sync::{mpsc, Arc, Mutex},
    thread,
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{FreeLibrary, HANDLE, HMODULE},
        Graphics::Dwm::DwmEnableMMCSS,
        Media::{timeBeginPeriod, timeEndPeriod},
        NetworkManagement::WiFi::{
            wlan_interface_state_connected, wlan_intf_opcode_media_streaming_mode,
            WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE,
        },
        System::{
            LibraryLoader::{
                GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
            },
            Threading::{
                GetCurrentProcess, GetPriorityClass, SetPriorityClass, HIGH_PRIORITY_CLASS,
                REALTIME_PRIORITY_CLASS,
            },
        },
    },
};

#[derive(Default)]
pub(crate) struct StreamPlatform {
    priority: Option<u32>,
    timer: Option<TimerRequest>,
    dwm_mmcss: bool,
    _wlan: Option<Wlan>,
}

/// Process-wide stream tuning shared by overlapping stream sessions.
///
/// The owner thread keeps the Win32 resources on one thread and releases them
/// only after the final session lease ends.
#[derive(Clone, Default)]
pub(crate) struct Shared {
    owner: Arc<Mutex<Option<mpsc::Sender<Request>>>>,
}

enum Request {
    Acquire(mpsc::SyncSender<io::Result<()>>),
    Release(mpsc::SyncSender<()>),
}

/// A reference to the process-wide stream tuning and Mouse Keys leases.
pub(crate) struct Lease {
    owner: mpsc::Sender<Request>,
}

#[derive(Default)]
struct Users(usize);

impl Users {
    fn acquire(&mut self) -> io::Result<bool> {
        self.0 = self
            .0
            .checked_add(1)
            .ok_or_else(|| io::Error::other("stream platform lease count overflow"))?;
        Ok(self.0 == 1)
    }

    fn release(&mut self) -> bool {
        if self.0 == 0 {
            return false;
        }
        self.0 -= 1;
        self.0 == 0
    }
}

impl Shared {
    pub(crate) fn acquire(&self) -> io::Result<Lease> {
        let owner = {
            let mut owner = self.owner.lock().unwrap();
            if owner.is_none() {
                let (send, receive) = mpsc::channel();
                thread::Builder::new()
                    .name("piulink-stream-platform".into())
                    .spawn(move || own_stream_platform(receive))?;
                *owner = Some(send);
            }
            owner.as_ref().unwrap().clone()
        };
        let (reply, response) = mpsc::sync_channel(1);
        owner.send(Request::Acquire(reply)).map_err(|_| {
            io::Error::new(io::ErrorKind::BrokenPipe, "stream platform owner stopped")
        })?;
        response.recv().map_err(|_| {
            io::Error::new(io::ErrorKind::BrokenPipe, "stream platform owner stopped")
        })??;
        Ok(Lease { owner })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let (reply, response) = mpsc::sync_channel(1);
        if self.owner.send(Request::Release(reply)).is_ok() {
            let _ = response.recv();
        }
    }
}

fn own_stream_platform(requests: mpsc::Receiver<Request>) {
    let mut users = Users::default();
    let mut tuning = None;
    let mut mouse_keys = None;
    while let Ok(request) = requests.recv() {
        match request {
            Request::Acquire(reply) => match users.acquire() {
                Ok(first) => {
                    if first {
                        tuning = Some(StreamPlatform::start());
                        mouse_keys =
                            crate::stream_mouse_keys::Lease::acquire().unwrap_or_else(|error| {
                                eprintln!("Session Mouse Keys: {error:#}");
                                None
                            });
                    }
                    if reply.send(Ok(())).is_err() && users.release() {
                        drop(mouse_keys.take());
                        drop(tuning.take());
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            Request::Release(reply) => {
                if users.release() {
                    drop(mouse_keys.take());
                    drop(tuning.take());
                }
                let _ = reply.send(());
            }
        }
    }
    drop(mouse_keys);
    drop(tuning);
}

impl StreamPlatform {
    pub(crate) fn start() -> Self {
        let dwm = unsafe { DwmEnableMMCSS(1) };
        if dwm < 0 {
            eprintln!("Session DWM MMCSS unavailable: HRESULT {dwm:#x}");
        }
        let timer = TimerRequest::start();
        let process = unsafe { GetCurrentProcess() };
        let current = unsafe { GetPriorityClass(process) };
        let priority = match current {
            0 => {
                eprintln!(
                    "Reading session process priority: {}",
                    io::Error::last_os_error()
                );
                None
            }
            HIGH_PRIORITY_CLASS | REALTIME_PRIORITY_CLASS => None,
            previous if unsafe { SetPriorityClass(process, HIGH_PRIORITY_CLASS) } != 0 => {
                Some(previous)
            }
            _ => {
                eprintln!(
                    "Raising session process priority: {}",
                    io::Error::last_os_error()
                );
                None
            }
        };
        let wlan = Wlan::start().unwrap_or_else(|error| {
            eprintln!("Session WLAN latency mode unavailable: {error}");
            None
        });
        Self {
            priority,
            timer,
            dwm_mmcss: dwm >= 0,
            _wlan: wlan,
        }
    }
}

impl Drop for StreamPlatform {
    fn drop(&mut self) {
        if let Some(previous) = self.priority.take() {
            let process = unsafe { GetCurrentProcess() };
            if unsafe { GetPriorityClass(process) } == HIGH_PRIORITY_CLASS
                && unsafe { SetPriorityClass(process, previous) } == 0
            {
                eprintln!(
                    "Restoring session process priority: {}",
                    io::Error::last_os_error()
                );
            }
        }
        drop(self.timer.take());
        if self.dwm_mmcss {
            let result = unsafe { DwmEnableMMCSS(0) };
            if result < 0 {
                eprintln!("Releasing session DWM MMCSS: HRESULT {result:#x}");
            }
        }
    }
}

type QueryTimer = unsafe extern "system" fn(*mut u32, *mut u32, *mut u32) -> i32;
type SetTimer = unsafe extern "system" fn(u32, u8, *mut u32) -> i32;

enum TimerRequest {
    Nt { set: SetTimer, period: u32 },
    Winmm,
}

fn fastest_period(a: u32, b: u32) -> Option<u32> {
    Some(a.min(b)).filter(|value| *value > 0)
}

impl TimerRequest {
    fn native() -> Option<Self> {
        // The image remains loaded for the process lifetime.
        let ntdll = unsafe { GetModuleHandleW(windows_sys::w!("ntdll.dll")) };
        if ntdll.is_null() {
            return None;
        }
        let query: QueryTimer = unsafe {
            std::mem::transmute(GetProcAddress(
                ntdll,
                windows_sys::s!("NtQueryTimerResolution"),
            )?)
        };
        let set: SetTimer = unsafe {
            std::mem::transmute(GetProcAddress(
                ntdll,
                windows_sys::s!("NtSetTimerResolution"),
            )?)
        };
        let (mut minimum, mut maximum, mut current) = (0, 0, 0);
        if unsafe { query(&mut minimum, &mut maximum, &mut current) } < 0 {
            return None;
        }
        let period = fastest_period(minimum, maximum)?;
        Self::request_native_period(set, period)
    }

    fn request_native_period(set: SetTimer, period: u32) -> Option<Self> {
        let status = unsafe { set(period, 1, &mut 0) };
        (status >= 0).then(|| Self::Nt { set, period })
    }

    fn start() -> Option<Self> {
        Self::native().or_else(|| {
            let result = unsafe { timeBeginPeriod(1) };
            if result != 0 {
                eprintln!("Requesting 1 ms session timer resolution: {result}");
            }
            (result == 0).then(|| Self::Winmm)
        })
    }
}

impl Drop for TimerRequest {
    fn drop(&mut self) {
        match *self {
            Self::Nt { set, period } => {
                let status = unsafe { set(period, 0, &mut 0) };
                if status < 0 {
                    eprintln!("Releasing session timer resolution: NTSTATUS {status:#x}");
                }
            }
            Self::Winmm => {
                let result = unsafe { timeEndPeriod(1) };
                if result != 0 {
                    eprintln!("Releasing 1 ms session timer resolution: {result}");
                }
            }
        }
    }
}

type WlanOpen = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
type WlanClose = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
type WlanEnum =
    unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32;
type WlanFree = unsafe extern "system" fn(*const c_void);
type WlanSet = unsafe extern "system" fn(
    HANDLE,
    *const GUID,
    WLAN_INTF_OPCODE,
    u32,
    *const c_void,
    *const c_void,
) -> u32;

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

struct Wlan {
    _library: Library,
    client: HANDLE,
    close: WlanClose,
}

impl Wlan {
    fn start() -> io::Result<Option<Self>> {
        // Wireless LAN Service is an optional Windows Server feature.
        let module = unsafe {
            LoadLibraryExW(
                windows_sys::w!("wlanapi.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        let library = Library(module);
        let symbol =
            |name| unsafe { GetProcAddress(module, name) }.ok_or_else(io::Error::last_os_error);
        let open: WlanOpen =
            unsafe { std::mem::transmute(symbol(windows_sys::s!("WlanOpenHandle"))?) };
        let close: WlanClose =
            unsafe { std::mem::transmute(symbol(windows_sys::s!("WlanCloseHandle"))?) };
        let list: WlanEnum =
            unsafe { std::mem::transmute(symbol(windows_sys::s!("WlanEnumInterfaces"))?) };
        let free: WlanFree =
            unsafe { std::mem::transmute(symbol(windows_sys::s!("WlanFreeMemory"))?) };
        let set: WlanSet =
            unsafe { std::mem::transmute(symbol(windows_sys::s!("WlanSetInterface"))?) };
        let mut client = ptr::null_mut();
        let status = unsafe { open(2, ptr::null(), &mut 0, &mut client) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let lease = Self {
            _library: library,
            client,
            close,
        };
        let mut interfaces = ptr::null_mut();
        let status = unsafe { list(client, ptr::null(), &mut interfaces) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if interfaces.is_null() {
            return Err(io::Error::other("missing WLAN interface list"));
        }
        let mut enabled = false;
        let count = unsafe { (*interfaces).dwNumberOfItems };
        let items =
            unsafe { ptr::addr_of!((*interfaces).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>() };
        for index in 0..count as usize {
            let info = unsafe { &*items.add(index) };
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            let flag = 1_i32;
            let result = unsafe {
                set(
                    client,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_media_streaming_mode,
                    size_of::<i32>() as u32,
                    ptr::from_ref(&flag).cast(),
                    ptr::null(),
                )
            };
            if result == 0 {
                enabled = true;
            } else {
                eprintln!(
                    "Setting WLAN session latency mode on interface {index}: {}",
                    io::Error::from_raw_os_error(result as i32)
                );
            }
        }
        unsafe { free(interfaces.cast()) };
        Ok(enabled.then_some(lease))
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        let status = unsafe { (self.close)(self.client, ptr::null()) };
        if status != 0 {
            eprintln!(
                "Closing the session WLAN handle: {}",
                io::Error::from_raw_os_error(status as i32)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_stream_leases_start_once_and_release_after_the_last_owner() {
        let mut users = Users::default();
        assert!(users.acquire().unwrap());
        assert!(!users.acquire().unwrap());
        assert!(!users.release());
        assert!(users.release());
        assert!(users.acquire().unwrap());
        assert!(users.release());
        assert!(!users.release());
    }

    #[test]
    fn failed_timer_request_does_not_release_a_timer() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RELEASES: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn decline(_: u32, enable: u8, _: *mut u32) -> i32 {
            if enable == 0 { RELEASES.fetch_add(1, Ordering::Relaxed); }
            -1
        }
        assert!(TimerRequest::request_native_period(decline, 5000).is_none());
        assert_eq!(RELEASES.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn timer_resolution_uses_the_shortest_nonzero_period() {
        assert_eq!(fastest_period(156_250, 5_000), Some(5_000));
        assert_eq!(fastest_period(5_000, 156_250), Some(5_000));
        assert_eq!(fastest_period(0, 5_000), None);
    }
}
