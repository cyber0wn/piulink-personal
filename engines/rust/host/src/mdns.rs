use std::{
    cell::UnsafeCell,
    ffi::c_void,
    io, mem,
    net::{IpAddr, SocketAddr},
    ptr,
    sync::{mpsc, Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows_sys::core::PWSTR;
use windows_sys::Win32::{
    Foundation::{FreeLibrary, DNS_REQUEST_PENDING},
    NetworkManagement::{
        Dns::{
            DNS_QUERY_REQUEST_VERSION1, DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE,
            DNS_SERVICE_REGISTER_REQUEST, IP6_ADDRESS,
        },
    },
    Networking::WinSock::{GetHostNameW, AF_INET, AF_INET6, SOCKET_ERROR},
    System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
};

const SERVICE: &str = "_nvstream._tcp.local";
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(2);
const DEREGISTRATION_TIMEOUT: Duration = Duration::from_millis(500);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(650);

fn instance_label(name: &str) -> String {
    let mut label = String::new();
    for byte in name.bytes().take(63) {
        match byte {
            b' ' => label.push('-'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' => label.push(char::from(byte)),
            _ => break,
        }
    }
    if label.is_empty() {
        return "Sunshine".into();
    }
    label
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

fn machine_dns_name() -> String {
    let mut hostname = [0; 256];
    // Startup binds the HTTP listener before starting the DNS-SD worker.
    if unsafe { GetHostNameW(hostname.as_mut_ptr(), hostname.len() as i32) } == SOCKET_ERROR {
        return "Sunshine".into();
    }
    let len = hostname
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(hostname.len());
    String::from_utf16_lossy(&hostname[..len])
}

fn socket_ip(addr: SocketAddr) -> IpAddr {
    match addr.ip() {
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(ip.into(), Into::into),
        ip => ip,
    }
}

/// A wildcard preserves Sunshine's all-interface discovery. A concrete bind
/// advertises only the configured address and its Windows interface.
fn publication_address(addr: SocketAddr) -> io::Result<(Option<IpAddr>, u32)> {
    let ip = socket_ip(addr);
    if ip.is_unspecified() {
        return Ok((None, 0));
    }
    let family = if ip.is_ipv4() { AF_INET } else { AF_INET6 };
    let scope = match addr {
        SocketAddr::V6(addr) if ip.is_ipv6() => addr.scope_id(),
        _ => 0,
    };
    let mut indexes = Vec::new();
    for row in crate::windows_addresses::unicast_rows(family)? {
        let row_ip: IpAddr = unsafe {
            match row.Address.si_family {
                AF_INET => {
                    std::net::Ipv4Addr::from(row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes())
                        .into()
                }
                AF_INET6 => std::net::Ipv6Addr::from(row.Address.Ipv6.sin6_addr.u.Byte).into(),
                _ => continue,
            }
        };
        if row_ip == ip
            && row.InterfaceIndex != 0
            && (scope == 0 || row.InterfaceIndex == scope)
            && !indexes.contains(&row.InterfaceIndex)
        {
            indexes.push(row.InterfaceIndex);
        }
    }
    match indexes.as_slice() {
        [index] => Ok((Some(ip), *index)),
        _ => Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "no unique mDNS interface for the bind address",
        )),
    }
}

type Submit =
    unsafe extern "system" fn(*const DNS_SERVICE_REGISTER_REQUEST, *mut DNS_SERVICE_CANCEL) -> u32;
type Cancel = unsafe extern "system" fn(*const DNS_SERVICE_CANCEL) -> u32;
type Free = unsafe extern "system" fn(*const DNS_SERVICE_INSTANCE);

#[derive(Clone, Copy)]
struct Api {
    register: Submit,
    deregister: Submit,
    cancel: Cancel,
    free: Free,
}

fn system_api() -> io::Result<Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let library = LoadLibraryExW(
            windows_sys::w!("dnsapi.dll"),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return None;
        }
        let symbols = (
            GetProcAddress(library, windows_sys::s!("DnsServiceRegister")),
            GetProcAddress(library, windows_sys::s!("DnsServiceDeRegister")),
            GetProcAddress(library, windows_sys::s!("DnsServiceRegisterCancel")),
            GetProcAddress(library, windows_sys::s!("DnsServiceFreeInstance")),
        );
        match symbols {
            (Some(register), Some(deregister), Some(cancel), Some(free)) => {
                // Keep the system library loaded while an async callback can run.
                Some(Api {
                    register: mem::transmute::<_, Submit>(register),
                    deregister: mem::transmute::<_, Submit>(deregister),
                    cancel: mem::transmute::<_, Cancel>(cancel),
                    free: mem::transmute::<_, Free>(free),
                })
            }
            _ => {
                FreeLibrary(library);
                None
            }
        }
    })
    .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "Windows DNS-SD API unavailable"))
}

struct Description {
    raw: DNS_SERVICE_INSTANCE,
    name: Vec<u16>,
    host: Vec<u16>,
    keys: [PWSTR; 1],
    values: [PWSTR; 1],
    v4: u32,
    v6: IP6_ADDRESS,
}

struct OwnedDescription(*mut Description);

unsafe impl Send for OwnedDescription {}

impl Drop for OwnedDescription {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { drop(Box::from_raw(self.0)) };
        }
    }
}

impl Description {
    fn new(name: &str, hostname: &str, port: u16, ip: Option<IpAddr>) -> OwnedDescription {
        let raw_box = Box::into_raw(Box::new(Self {
            raw: DNS_SERVICE_INSTANCE::default(),
            name: wide(&format!("{}.{SERVICE}", instance_label(name))),
            host: wide(&format!("{hostname}.local")),
            keys: [ptr::null_mut()],
            values: [ptr::null_mut()],
            v4: 0,
            v6: IP6_ADDRESS::default(),
        }));
        unsafe {
            let (ip4, ip6) = match ip {
                Some(IpAddr::V4(ip)) => {
                    (*raw_box).v4 = u32::from_ne_bytes(ip.octets());
                    (ptr::addr_of_mut!((*raw_box).v4), ptr::null_mut())
                }
                Some(IpAddr::V6(ip)) => {
                    (*raw_box).v6 = IP6_ADDRESS {
                        IP6Byte: ip.octets(),
                    };
                    (ptr::null_mut(), ptr::addr_of_mut!((*raw_box).v6))
                }
                None => (ptr::null_mut(), ptr::null_mut()),
            };
            (*raw_box).raw = DNS_SERVICE_INSTANCE {
                pszInstanceName: (*raw_box).name.as_mut_ptr(),
                pszHostName: (*raw_box).host.as_mut_ptr(),
                ip4Address: ip4,
                ip6Address: ip6,
                wPort: port,
                // A single empty string makes the Windows TXT record valid on Apple resolvers.
                dwPropertyCount: 1,
                keys: (*raw_box).keys.as_mut_ptr(),
                values: (*raw_box).values.as_mut_ptr(),
                ..Default::default()
            };
        }
        OwnedDescription(raw_box)
    }
}

struct Registered {
    raw: *mut DNS_SERVICE_INSTANCE,
    free: Free,
}

// The SDK transfers ownership of the instance to the completion callback.
// Only the receiver can use it again, or free it.
unsafe impl Send for Registered {}

impl Drop for Registered {
    fn drop(&mut self) {
        unsafe { (self.free)(self.raw) };
    }
}

enum Input {
    New(OwnedDescription),
    Existing(Registered),
}

impl Input {
    fn pointer(&mut self) -> *mut DNS_SERVICE_INSTANCE {
        match self {
            Self::New(description) => unsafe { ptr::addr_of_mut!((*description.0).raw) },
            Self::Existing(instance) => instance.raw,
        }
    }
}

struct Completion {
    status: u32,
    instance: Option<Registered>,
    returned: bool,
}

struct Request {
    _input: Input,
    raw: DNS_SERVICE_REGISTER_REQUEST,
    cancel: UnsafeCell<DNS_SERVICE_CANCEL>,
    completion: mpsc::Sender<Completion>,
    free: Free,
}

// The callback only reads raw.pServiceInstance and sends Completion. The worker
// and Windows may use the cancel handle, which is separate from these fields.
// Heap backing for the request and inputs survives until both parties release it.
unsafe impl Send for Request {}
unsafe impl Sync for Request {}

unsafe extern "system" fn registered(
    status: u32,
    context: *const c_void,
    instance: *const DNS_SERVICE_INSTANCE,
) {
    // A pending API call transfers one strong reference to its one-shot callback.
    let request = unsafe { Arc::from_raw(context.cast::<Request>()) };
    let instance = instance.cast_mut();
    let owned =
        (!instance.is_null() && instance != request.raw.pServiceInstance).then(|| Registered {
            raw: instance,
            free: request.free,
        });
    let _ = request.completion.send(Completion {
        status,
        instance: owned,
        returned: !instance.is_null(),
    });
}

struct Pending {
    request: Arc<Request>,
    completion: mpsc::Receiver<Completion>,
}

fn submit(api: Api, mut input: Input, index: u32) -> io::Result<Pending> {
    let registration = matches!(input, Input::New(_));
    let (sender, completion) = mpsc::channel();
    let instance = input.pointer();
    let request = Arc::new_cyclic(|context| Request {
        _input: input,
        raw: DNS_SERVICE_REGISTER_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1,
            InterfaceIndex: index,
            pServiceInstance: instance,
            pRegisterCompletionCallback: Some(registered),
            pQueryContext: (context.as_ptr() as *mut Request).cast(),
            ..Default::default()
        },
        cancel: UnsafeCell::new(DNS_SERVICE_CANCEL::default()),
        completion: sender,
        free: api.free,
    });
    let token = Arc::into_raw(request.clone());
    let status = unsafe {
        if registration {
            (api.register)(&request.raw, request.cancel.get())
        } else {
            (api.deregister)(&request.raw, ptr::null_mut())
        }
    };
    if status != DNS_REQUEST_PENDING as u32 {
        // A synchronous error has no callback. Recover the reference supplied to it.
        unsafe { drop(Arc::from_raw(token)) };
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(Pending {
        request,
        completion,
    })
}

fn wait_registration(
    api: Api,
    pending: Pending,
    stop: &mpsc::Receiver<()>,
) -> io::Result<Option<Registered>> {
    let deadline = Instant::now() + REGISTRATION_TIMEOUT;
    loop {
        match pending.completion.recv_timeout(Duration::from_millis(20)) {
            Ok(completion) => {
                if completion.status != 0 {
                    return Err(io::Error::from_raw_os_error(completion.status as i32));
                }
                return completion
                    .instance
                    .map(Some)
                    .ok_or_else(|| io::Error::other("DNS-SD returned no registered instance"));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other(
                    "DNS-SD registration completion was disconnected",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let stopping = !matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty));
        if stopping || Instant::now() >= deadline {
            unsafe { (api.cancel)(pending.request.cancel.get()) };
            // A late callback still owns its reference. If Windows never
            // delivers it, this one request lives until the Host process exits.
            if stopping {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "DNS-SD registration timed out",
            ));
        }
    }
}

fn remove(api: Api, instance: Registered, index: u32) -> io::Result<()> {
    let pending = submit(api, Input::Existing(instance), index)?;
    let completion = pending
        .completion
        .recv_timeout(DEREGISTRATION_TIMEOUT)
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DNS-SD deregistration timed out"))?;
    if completion.status != 0 {
        return Err(io::Error::from_raw_os_error(completion.status as i32));
    }
    if !completion.returned {
        return Err(io::Error::other("DNS-SD returned no deregistered instance"));
    }
    Ok(())
}

pub struct Publisher {
    stop: mpsc::Sender<()>,
    done: mpsc::Receiver<()>,
}

impl Publisher {
    pub fn request_stop(&self) {
        let _ = self.stop.send(());
    }

    pub fn start(name: String, local: SocketAddr) -> io::Result<Option<Self>> {
        if socket_ip(local).is_loopback() {
            return Ok(None);
        }
        let (stop, stopped) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        thread::Builder::new()
            .name("piulink-mdns".into())
            .spawn(move || {
                let result = (|| -> io::Result<()> {
                    let api = system_api()?;
                    let (ip, index) = publication_address(local)?;
                    let description =
                        Description::new(&name, &machine_dns_name(), local.port(), ip);
                    let pending = submit(api, Input::New(description), index)?;
                    if let Some(instance) = wait_registration(api, pending, &stopped)? {
                        let _ = stopped.recv();
                        remove(api, instance, index)?;
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    eprintln!("Windows mDNS discovery: {error}");
                }
                let _ = finished.send(());
            })?;
        Ok(Some(Self { stop, done }))
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        // Cancels an in-flight registration or removes a completed one.
        self.request_stop();
        let _ = self.done.recv_timeout(SHUTDOWN_TIMEOUT);
    }
}

#[cfg(test)]
#[path = "tests/mdns_wire.rs"]
mod tests;
